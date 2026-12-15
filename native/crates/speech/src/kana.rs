//! Offline Japanese Kanji-to-kana reading preparation for eSpeak NG Japanese synthesis.
//!
//! Mirrors `src/story_audiobook/speech/espeak_japanese.py`:
//! - Non-CJK text (hiragana, katakana, ASCII, numbers, punctuation) never spawns Python
//!   and only folds eSpeak-unrecognized small kana (`ゕ`/`ヵ` -> `か`, `ゖ`/`ヶ` -> `け`).
//! - Text containing CJK/Kanji ideographs lazily uses a local Python `pykakasi`
//!   interpreter with full variant normalization, variation-selector stripping,
//!   one-pass coverage verification, and fail-closed error reporting.

use crate::discovery::discover_kana_python;
use crate::process::JsonlSubprocess;
use crate::types::clean_absolute;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DEFAULT_KANA_TIMEOUT: Duration = Duration::from_secs(30);

const KANA_WORKER_SCRIPT: &str = r#"
import contextlib, importlib, json, os, re, sys, unicodedata

_KANJI_EQUIVALENTS_TRANS = str.maketrans({
    "\U00020bb7": "\u5409",
    "\u9ad9": "\u9ad8",
    "\ufa11": "\u5d0e",
    "\U00020b9f": "\u53f1",
    "\u525d": "\u5265",
    "\u5861": "\u586b",
    "\U0002123d": "\u571f",
    "\u5721": "\u571f",
    "\u6801": "\u67f3",
    "\u6852": "\u6851",
    "\u7028": "\u702c",
    "\u5fb7": "\u5fb3",
    "\U0002000b": "\u4e08",
})
_IDEOGRAPHIC_FALLBACKS_TRANS = str.maketrans({
    "\u3006": "\u3057\u3081",
    "\u3007": "\u307e\u308b",
})
_ESPEAK_SMALL_KANA_TRANS = str.maketrans({
    "\u3095": "\u304b",
    "\u3096": "\u3051",
    "\u30f5": "\u304b",
    "\u30f6": "\u3051",
})
_CJK_CLASS = (
    r"\u3004-\u3007\u303b"
    r"\u3400-\u4dbf"
    r"\u4e00-\u9fff"
    r"\uf900-\ufaff"
    r"\U00020000-\U0002a6df"
    r"\U0002a700-\U0002ee5f"
    r"\U0002f800-\U0002fa1f"
    r"\U00030000-\U000323af"
)
_KANA_CLASS = r"\u3041-\u3096\u3099-\u309f\u30a0-\u30fa\u30fc"
_VS_CLASS = r"\ufe00-\ufe0f\U000e0100-\U000e01ef"
_CJK_RE = re.compile(rf"[{_CJK_CLASS}]")
_VS_RE = re.compile(rf"[{_VS_CLASS}]")
_JP_SEGMENT_RE = re.compile(rf"[{_CJK_CLASS}{_KANA_CLASS}][{_CJK_CLASS}{_KANA_CLASS}{_VS_CLASS}]*")
_converter = None

def _get_converter():
    global _converter
    if _converter is not None:
        return _converter
    try:
        mod = importlib.import_module("pykakasi")
    except ImportError as exc:
        raise RuntimeError(
            "Missing local 'pykakasi' library for offline Japanese Kanji-to-kana conversion (eSpeak NG)."
        ) from exc
    factory = getattr(mod, "kakasi", None)
    if not callable(factory):
        raise RuntimeError("Invalid 'pykakasi' installation (missing kakasi() factory).")
    _converter = factory()
    return _converter

def _unconvertible_error(segment, chars=(), detail=""):
    unique = list(dict.fromkeys(chars))
    if unique:
        formatted = ", ".join(f"{ch!r} (U+{ord(ch):04X})" for ch in unique)
        reason = f"Cannot convert Japanese Kanji {formatted} in {segment!r} to kana for eSpeak NG."
    else:
        suffix = f" ({detail})" if detail else ""
        reason = f"Cannot convert Japanese segment {segment!r} to full kana for eSpeak NG{suffix}."
    return ValueError(reason)

def _convert_cjk_segment(converter, segment):
    normalized = unicodedata.normalize("NFC", _VS_RE.sub("", segment)).translate(_KANJI_EQUIVALENTS_TRANS)
    if not _CJK_RE.search(normalized):
        return normalized.translate(_ESPEAK_SMALL_KANA_TRANS)
    raw_items = converter.convert(normalized)
    if not isinstance(raw_items, list):
        raise RuntimeError("pykakasi converter returned invalid non-list result.")
    items = []
    for item in raw_items:
        if not isinstance(item, dict):
            raise _unconvertible_error(segment, detail="invalid mapping item")
        orig = item.get("orig")
        hira = item.get("hira")
        if not isinstance(orig, str) or not isinstance(hira, str) or not orig:
            raise _unconvertible_error(segment, detail="missing orig or hira")
        items.append((orig, hira))
    covered = "".join(orig for orig, _ in items)
    if covered != normalized:
        bad = [ch for orig, hira in items if not hira for ch in _CJK_RE.findall(orig)]
        bad.extend(ch for ch in _CJK_RE.findall(normalized) if ch not in covered)
        raise _unconvertible_error(segment, bad, detail="dropped or mismatched characters")
    parts = []
    for orig, hira in items:
        if not _CJK_RE.search(orig):
            parts.append(orig.translate(_ESPEAK_SMALL_KANA_TRANS))
            continue
        if not hira:
            raise _unconvertible_error(segment, _CJK_RE.findall(orig))
        rendered = _VS_RE.sub("", hira).translate(_IDEOGRAPHIC_FALLBACKS_TRANS)
        leftover = _CJK_RE.findall(rendered)
        if leftover or not rendered.strip():
            raise _unconvertible_error(segment, leftover or _CJK_RE.findall(orig))
        parts.append(rendered.translate(_ESPEAK_SMALL_KANA_TRANS))
    return "".join(parts)

def _prepare_text(text):
    if not text or not _CJK_RE.search(text):
        return text.translate(_ESPEAK_SMALL_KANA_TRANS)
    converter = _get_converter()
    def _replace(match):
        seg = match.group(0)
        if not _CJK_RE.search(seg):
            return _VS_RE.sub("", seg).translate(_ESPEAK_SMALL_KANA_TRANS)
        return _convert_cjk_segment(converter, seg)
    return _JP_SEGMENT_RE.sub(_replace, text)

protocol = os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8", buffering=1)
os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
for line in sys.stdin:
    req = None
    try:
        req = json.loads(line)
        cmd = req.get("command")
        if cmd == "convert":
            with contextlib.redirect_stdout(sys.stderr):
                out = _prepare_text(req["text"])
            reply = {"ok": True, "result": {"text": out}}
        elif cmd == "close":
            reply = {"ok": True, "result": None}
        else:
            raise ValueError(f"Unknown kana command: {cmd!r}")
    except ValueError as exc:
        reply = {"ok": False, "error_type": "ValueError", "error": str(exc)}
    except Exception as exc:
        reply = {"ok": False, "error_type": type(exc).__name__, "error": str(exc)}
    protocol.write(json.dumps(reply, ensure_ascii=False) + "\n")
    protocol.flush()
    if isinstance(req, dict) and req.get("command") == "close":
        break
protocol.close()
"#;

#[derive(Debug, Deserialize)]
struct KanaReply {
    text: String,
}

/// Returns `true` if `ch` is a CJK/Kanji ideograph requiring `pykakasi` conversion for eSpeak NG.
pub fn is_japanese_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3004}'..='\u{3007}'
            | '\u{303B}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2A6DF}'
            | '\u{2A700}'..='\u{2EE5F}'
            | '\u{2F800}'..='\u{2FA1F}'
            | '\u{30000}'..='\u{323AF}'
    )
}

/// Returns `true` if `text` contains at least one CJK/Kanji ideograph needing `pykakasi`.
pub fn contains_japanese_kanji(text: &str) -> bool {
    text.chars().any(is_japanese_cjk_char)
}

/// Folds small archaic/katakana `ka`/`ke` characters that eSpeak NG `ja` does not pronounce natively.
pub fn fold_espeak_small_kana(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{3095}' | '\u{30F5}' => out.push('か'),
            '\u{3096}' | '\u{30F6}' => out.push('け'),
            other => out.push(other),
        }
    }
    out
}

/// Converts Japanese Kanji/CJK words in `text` to hiragana readings for eSpeak NG `ja`
/// using an auto-discovered local Python `pykakasi` environment.
///
/// Kana-only, ASCII, and punctuation-only text returns immediately without spawning Python.
pub fn prepare_espeak_japanese_text(text: &str, cancel: &AtomicBool) -> Result<String> {
    if cancel.load(Ordering::Acquire) {
        bail!("Speech operation cancelled");
    }
    if text.is_empty() || !contains_japanese_kanji(text) {
        return Ok(fold_espeak_small_kana(text));
    }
    let python = discover_kana_python()?;
    prepare_espeak_japanese_text_with_python(text, &python, &[], cancel)
}

/// Variant of [`prepare_espeak_japanese_text`] using an explicit Python interpreter and extra env.
pub fn prepare_espeak_japanese_text_with_python(
    text: &str,
    python: &Path,
    extra_env: &[(String, String)],
    cancel: &AtomicBool,
) -> Result<String> {
    if cancel.load(Ordering::Acquire) {
        bail!("Speech operation cancelled");
    }
    if text.is_empty() || !contains_japanese_kanji(text) {
        return Ok(fold_espeak_small_kana(text));
    }
    let mut converter =
        JapaneseKanaConverter::with_python(python.to_path_buf(), extra_env.to_vec())?;
    let converted = converter.prepare(text, cancel);
    converter.close();
    converted
}

/// Lazy persistent Python `pykakasi` helper for repeated eSpeak NG Japanese synthesis.
///
/// Never spawns a subprocess until text containing CJK/Kanji characters is supplied.
pub struct JapaneseKanaConverter {
    python: PathBuf,
    extra_env: Vec<(String, String)>,
    timeout: Duration,
    process: Option<JsonlSubprocess>,
}

impl JapaneseKanaConverter {
    /// Creates a lazy converter backed by an explicit Python interpreter.
    pub fn with_python(python: PathBuf, extra_env: Vec<(String, String)>) -> Result<Self> {
        let abs = clean_absolute(&python)?;
        ensure!(
            abs.is_file(),
            "Kana Python interpreter does not exist: {}",
            abs.display()
        );
        Ok(Self {
            python: abs,
            extra_env,
            timeout: DEFAULT_KANA_TIMEOUT,
            process: None,
        })
    }

    /// Creates a lazy converter using auto-discovered local `pykakasi` Python.
    pub fn discover() -> Result<Self> {
        let python = discover_kana_python()?;
        Self::with_python(python, Vec::new())
    }

    /// Sets the command timeout for `pykakasi` conversion requests.
    pub fn set_timeout(&mut self, timeout: Duration) {
        if timeout > Duration::ZERO {
            self.timeout = timeout;
        }
    }

    /// Returns the OS PID of the backing Python converter process if currently running.
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().and_then(JsonlSubprocess::pid)
    }

    /// Prepares `text` for eSpeak NG `ja`.
    ///
    /// - Returns immediately without spawning Python when `text` contains no CJK ideographs.
    /// - Lazily spawns the `pykakasi` Python helper only on first CJK input and reuses it.
    pub fn prepare(&mut self, text: &str, cancel: &AtomicBool) -> Result<String> {
        if cancel.load(Ordering::Acquire) {
            self.terminate_now();
            bail!("Speech operation cancelled");
        }
        if text.is_empty() || !contains_japanese_kanji(text) {
            return Ok(fold_espeak_small_kana(text));
        }

        if let Some(proc) = self.process.as_mut()
            && !proc.is_alive()
        {
            self.process = None;
        }
        if self.process.is_none() {
            let mut cmd = Command::new(&self.python);
            // Python -c normally imports from the working directory first. Only
            // the selected interpreter and explicitly configured paths are trusted.
            cmd.args(["-P", "-u", "-c", KANA_WORKER_SCRIPT])
                .env_remove("PYTHONPATH")
                .env_remove("PYTHONHOME");
            for (k, v) in &self.extra_env {
                cmd.env(k, v);
            }
            self.process = Some(JsonlSubprocess::spawn(cmd, "pykakasi converter")?);
        }

        let proc = self
            .process
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("pykakasi converter unexpectedly missing"))?;
        let payload = json!({ "command": "convert", "text": text });
        let value = match proc.send_request(&payload, self.timeout, cancel) {
            Ok(v) => v,
            Err(err) => {
                if let Some(mut dead) = self.process.take()
                    && dead.is_alive()
                {
                    // ValueError on unconvertible kanji keeps the process alive; protocol/cancel errors drop it.
                    self.process = Some(dead);
                }
                return Err(err);
            }
        };
        let parsed: KanaReply =
            serde_json::from_value(value).context("pykakasi converter returned malformed reply")?;
        Ok(parsed.text)
    }

    /// Terminates the backing Python helper immediately without waiting for graceful close.
    pub fn terminate_now(&mut self) {
        if let Some(mut proc) = self.process.take() {
            proc.terminate_now();
        }
    }

    /// Gracefully closes the backing Python helper if one was started.
    pub fn close(mut self) {
        if let Some(mut proc) = self.process.take() {
            proc.shutdown_graceful();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_kana_folding_and_cjk_detection_skip_python_for_kana_only() {
        assert!(!contains_japanese_kanji("こんにちは、せかい！"));
        assert!(!contains_japanese_kanji("あゕいゖ ヵヶ ABC-123"));
        assert!(contains_japanese_kanji("朝、小さな町"));
        assert!(contains_japanese_kanji("𠮷野家"));
        assert!(contains_japanese_kanji("日々、人々、時々"));
        assert!(contains_japanese_kanji("二〇二六年"));
        assert!(contains_japanese_kanji("〆切"));

        let cancel = AtomicBool::new(false);
        assert_eq!(
            prepare_espeak_japanese_text("あゕいゖ ヵヶ", &cancel).unwrap(),
            "あかいけ かけ"
        );
        assert_eq!(
            prepare_espeak_japanese_text("こんにちは、せかい！", &cancel).unwrap(),
            "こんにちは、せかい！"
        );
    }
}
