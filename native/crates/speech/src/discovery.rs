//! Local development runtime and model auto-discovery anchored to the workspace root.
//!
//! Resolves `tts_worker.py`, isolated Python environments, model directories,
//! Hugging Face caches, and OmniVoice preset folders to absolute paths.

use crate::types::{Device, Engine, SUPPORTED_ENGINES, WorkerConfig, clean_absolute};
use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

const NATIVE_MONOREPO_WORKER_REL_PATH: &str = "native/worker/tts_worker.py";
const NATIVE_STANDALONE_WORKER_REL_PATH: &str = "worker/tts_worker.py";
const LEGACY_WORKER_REL_PATH: &str = "src/story_audiobook/speech/tts_worker.py";
const WORKER_REL_PATHS: &[&str] = &[
    NATIVE_MONOREPO_WORKER_REL_PATH,
    NATIVE_STANDALONE_WORKER_REL_PATH,
    LEGACY_WORKER_REL_PATH,
];
const ESPEAK_REQUIRED_DATA: &[&str] = &["phondata", "phontab", "phonindex", "intonations"];

/// Automatic discovery is for a Native source checkout. A legacy worker is
/// accepted only in a root selected explicitly by the caller or operator.
pub fn discover_workspace_root() -> Result<PathBuf> {
    let configured = std::env::var_os("STORY_AUDIOBOOK_ROOT");
    workspace_root(configured.as_deref(), &std::env::current_exe()?)
}

fn workspace_root(configured: Option<&OsStr>, exe: &Path) -> Result<PathBuf> {
    if let Some(value) = configured.filter(|v| !v.is_empty()) {
        let dir = Path::new(value);
        ensure!(dir.is_absolute(), "STORY_AUDIOBOOK_ROOT must be absolute");
        discover_worker_script_in(dir)?;
        return clean_absolute(dir);
    }
    ensure!(exe.is_absolute(), "Expected an absolute executable path");
    for dir in exe.ancestors().skip(1) {
        if !dir.join("Cargo.toml").is_file()
            || !dir.join("crates/speech/Cargo.toml").is_file()
            || !dir.join(NATIVE_STANDALONE_WORKER_REL_PATH).is_file()
        {
            continue;
        }
        // In this repository the worker lives under native/, while the
        // existing environments and models live alongside native/.
        if let Some(parent) = dir.parent()
            && dir
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("native"))
            && !dir.join("runtime").is_dir()
            && (parent.join("runtime").is_dir()
                || (!dir.join(".venv").is_dir() && parent.join(".venv").is_dir()))
            && parent.join(NATIVE_MONOREPO_WORKER_REL_PATH).is_file()
        {
            return clean_absolute(parent);
        }
        return clean_absolute(dir);
    }
    bail!(
        "Native speech workspace unavailable. Set STORY_AUDIOBOOK_ROOT to a trusted runtime root."
    )
}

/// Resolve the worker from an explicit runtime root, never from the book or cwd.
pub fn discover_worker_script_in(root: &Path) -> Result<PathBuf> {
    ensure!(root.is_absolute(), "Expected an absolute runtime root");
    let root = clean_absolute(root)?;
    WORKER_REL_PATHS
        .iter()
        .map(|rel| root.join(rel))
        .find(|p| p.is_file())
        .context("Missing configured TTS worker")
}

/// Returns the list of local TTS engines whose runtime, worker script, and model assets
/// are auto-discovered and ready on this machine.
pub fn available_engines() -> Vec<String> {
    let Ok(root) = discover_workspace_root() else {
        return Vec::new();
    };
    available_engines_in(&root)
}

/// Variant of [`available_engines`] scoped to a specific workspace root.
pub fn available_engines_in(workspace_root: &Path) -> Vec<String> {
    SUPPORTED_ENGINES
        .iter()
        .filter_map(|&name| {
            let engine = name.parse::<Engine>().ok()?;
            discover_engine_config_in(workspace_root, engine)
                .ok()
                .map(|_| name.to_string())
        })
        .collect()
}

/// Auto-discovers a validated CPU [`WorkerConfig`] for `engine` from the workspace root.
pub fn discover_engine_config(engine: Engine) -> Result<WorkerConfig> {
    let root = discover_workspace_root()?;
    discover_engine_config_in(&root, engine)
}

/// Auto-discovers all ready local engine configurations from the workspace root.
pub fn discover_all_configs() -> Vec<WorkerConfig> {
    let Ok(root) = discover_workspace_root() else {
        return Vec::new();
    };
    SUPPORTED_ENGINES
        .iter()
        .filter_map(|name| {
            let engine = name.parse::<Engine>().ok()?;
            discover_engine_config_in(&root, engine).ok()
        })
        .collect()
}

/// Auto-discovers a validated CPU [`WorkerConfig`] for `engine` under `workspace_root`.
pub fn discover_engine_config_in(workspace_root: &Path, engine: Engine) -> Result<WorkerConfig> {
    let root = clean_absolute(workspace_root)?;
    let worker_script = discover_worker_script_in(&root)?;

    let runtime_dir = root.join("runtime");
    let models_dir = runtime_dir.join("models");

    let mut cfg = match engine {
        Engine::Espeak => {
            let model_path = find_espeak_model(&runtime_dir, &models_dir)?;
            let python = find_python_env(
                &root,
                &runtime_dir,
                &["espeak", "venv", "omnivoice"],
                true,
                &[],
            )
            .context("No Python interpreter found for eSpeak NG")?;
            let mut c = WorkerConfig::new(Engine::Espeak, python, &worker_script, model_path);
            c.kana_python = discover_kana_python_in(&root).ok();
            c
        }
        Engine::VieNeu => {
            let (model_path, hf_cache) = find_vieneu_model(&runtime_dir, &models_dir)?;
            let python = find_python_env(
                &root,
                &runtime_dir,
                &["venv", "vieneu"],
                false,
                &["vieneu", "onnxruntime"],
            )
            .context("No Python interpreter with vieneu + onnxruntime found")?;
            let mut c = WorkerConfig::new(Engine::VieNeu, python, &worker_script, model_path);
            c.hf_cache = Some(hf_cache);
            c
        }
        Engine::OmniVoice => {
            let model_path = find_omnivoice_model(&runtime_dir, &models_dir)?;
            let python = find_python_env(
                &root,
                &runtime_dir,
                &["omnivoice", "venv"],
                false,
                &["omnivoice"],
            )
            .context("No Python interpreter with omnivoice found")?;
            let voice_dir = find_omnivoice_voice_dir(&root, &runtime_dir, &model_path)
                .context("No OmniVoice custom voice directory found")?;
            let mut c = WorkerConfig::new(Engine::OmniVoice, python, &worker_script, model_path);
            c.voice_dir = Some(voice_dir);
            c
        }
        Engine::Kokoro => {
            let model_path = find_kokoro_model(&runtime_dir, &models_dir)?;
            let python = find_python_with_any_package(
                &root,
                &runtime_dir,
                &["kokoro", "venv"],
                &["sherpa_onnx", "kokoro"],
            )
            .context("No Python interpreter with sherpa_onnx or kokoro found")?;
            WorkerConfig::new(Engine::Kokoro, python, &worker_script, model_path)
        }
        Engine::Supertonic => {
            let model_path = find_supertonic_model(&runtime_dir, &models_dir)?;
            let python = find_python_env(
                &root,
                &runtime_dir,
                &["supertonic", "venv"],
                false,
                &["supertonic"],
            )
            .context("No Python interpreter with supertonic found")?;
            WorkerConfig::new(Engine::Supertonic, python, &worker_script, model_path)
        }
    };
    cfg.device = Device::Cpu;
    cfg.normalized_and_validated()
}

/// Auto-discovers a local Python interpreter with `pykakasi` installed for
/// eSpeak NG Japanese Kanji-to-kana reading preparation.
pub fn discover_kana_python() -> Result<PathBuf> {
    if let Some(override_py) = std::env::var_os("STORY_AUDIOBOOK_KANA_PYTHON")
        && !override_py.is_empty()
    {
        ensure!(
            Path::new(&override_py).is_absolute(),
            "STORY_AUDIOBOOK_KANA_PYTHON must be absolute"
        );
        let py = clean_absolute(Path::new(&override_py))?;
        ensure!(
            py.is_file(),
            "STORY_AUDIOBOOK_KANA_PYTHON does not exist: {}",
            py.display()
        );
        return Ok(py);
    }
    let root = discover_workspace_root()?;
    discover_kana_python_in(&root)
}

/// Variant of [`discover_kana_python`] scoped to a specific workspace root.
pub fn discover_kana_python_in(workspace_root: &Path) -> Result<PathBuf> {
    let root = clean_absolute(workspace_root)?;
    let runtime_dir = root.join("runtime");
    let candidates = [
        root.join(".venv"),
        runtime_dir.join("espeak"),
        runtime_dir.join("venv"),
        runtime_dir.join("omnivoice"),
    ];
    for env_dir in candidates {
        if let Some(py) = python_exe_in(&env_dir)
            && python_has_package(&env_dir, "pykakasi")
        {
            return clean_absolute(&py);
        }
    }
    bail!(
        "No local Python interpreter with 'pykakasi' found under {}",
        root.display()
    )
}

pub(crate) fn python_exe_has_package(python_exe: &Path, package: &str) -> bool {
    if let Some(parent) = python_exe.parent() {
        if python_has_package(parent, package) {
            return true;
        }
        if let Some(env_root) = parent.parent()
            && python_has_package(env_root, package)
        {
            return true;
        }
    }
    false
}

fn find_python_env(
    workspace_root: &Path,
    runtime_dir: &Path,
    env_names: &[&str],
    allow_root_venv: bool,
    required_packages: &[&str],
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for env in env_names {
        candidates.push(runtime_dir.join(env));
    }
    if allow_root_venv {
        candidates.push(workspace_root.join(".venv"));
    }

    for env_dir in candidates {
        if let Some(py) = python_exe_in(&env_dir)
            && (required_packages.is_empty()
                || required_packages
                    .iter()
                    .all(|pkg| python_has_package(&env_dir, pkg)))
        {
            return Some(py);
        }
    }
    None
}

fn find_python_with_any_package(
    workspace_root: &Path,
    runtime_dir: &Path,
    env_names: &[&str],
    any_packages: &[&str],
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = env_names.iter().map(|env| runtime_dir.join(env)).collect();
    candidates.push(workspace_root.join(".venv"));
    for env_dir in candidates {
        if let Some(py) = python_exe_in(&env_dir)
            && any_packages
                .iter()
                .any(|pkg| python_has_package(&env_dir, pkg))
        {
            return Some(py);
        }
    }
    None
}

fn python_exe_in(env_dir: &Path) -> Option<PathBuf> {
    let rels = if cfg!(windows) {
        [
            "Scripts/python.exe",
            "bin/python",
            "bin/python3",
            "python.exe",
        ]
    } else {
        [
            "bin/python",
            "bin/python3",
            "Scripts/python.exe",
            "python.exe",
        ]
    };
    rels.into_iter()
        .map(|rel| env_dir.join(rel))
        .find(|p| p.is_file())
}

fn python_has_package(env_dir: &Path, package: &str) -> bool {
    let mut site_dirs = Vec::new();
    let win_site = env_dir.join("Lib").join("site-packages");
    if win_site.is_dir() {
        site_dirs.push(win_site);
    }
    let posix_lib = env_dir.join("lib");
    if let Ok(entries) = fs::read_dir(&posix_lib) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("site-packages");
            if candidate.is_dir() {
                site_dirs.push(candidate);
            }
        }
    }

    site_dirs
        .into_iter()
        .any(|site| site.join(package).is_dir() || site.join(format!("{package}.py")).is_file())
}

fn find_espeak_model(runtime_dir: &Path, models_dir: &Path) -> Result<PathBuf> {
    let candidates = [
        models_dir.join("eSpeakNG"),
        models_dir.join("eSpeak NG"),
        runtime_dir.join("eSpeakNG"),
        runtime_dir.join("eSpeak NG"),
    ];
    for candidate in candidates {
        if is_valid_espeak_dir(&candidate) {
            return Ok(candidate);
        }
    }
    bail!(
        "eSpeak NG model directory not found under {}",
        models_dir.display()
    )
}

fn is_valid_espeak_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let data_candidates = [
        dir.join("espeak-ng-data"),
        dir.join("eSpeak NG").join("espeak-ng-data"),
    ];
    let has_data = data_candidates.iter().any(|data| {
        data.is_dir()
            && ESPEAK_REQUIRED_DATA.iter().all(|req| {
                let p = data.join(req);
                p.is_file() && p.metadata().is_ok_and(|m| m.len() > 0)
            })
    });
    if !has_data {
        return false;
    }
    let bin_bases = [
        dir.to_path_buf(),
        dir.join("bin"),
        dir.join("lib"),
        dir.join("eSpeak NG"),
        dir.join("eSpeak NG").join("bin"),
    ];
    let bin_names = [
        "espeak-ng.exe",
        "espeak-ng",
        "libespeak-ng.dll",
        "espeak-ng.dll",
        "libespeak-ng.so",
        "libespeak-ng.so.1",
        "libespeak-ng.dylib",
    ];
    bin_bases
        .iter()
        .any(|base| bin_names.iter().any(|name| base.join(name).is_file()))
}

fn find_vieneu_model(runtime_dir: &Path, models_dir: &Path) -> Result<(PathBuf, PathBuf)> {
    // 1. Check HF-snapshot layout inside runtime/models.
    let hf_repo = models_dir.join("models--pnnbao-ump--VieNeu-TTS-v3-Turbo");
    if let Some(snap) = find_hf_snapshot(&hf_repo)
        && is_valid_vieneu_cpu_dir(&snap)
    {
        return Ok((snap, models_dir.to_path_buf()));
    }

    // 2. Check direct VieNeu* directories under runtime/models or runtime/.
    for base in [models_dir, runtime_dir] {
        if let Ok(entries) = fs::read_dir(base) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("VieNeu"))
                })
                .collect();
            dirs.sort();
            for candidate in dirs {
                if is_valid_vieneu_cpu_dir(&candidate) {
                    let hf_cache = if models_dir.is_dir() {
                        models_dir.to_path_buf()
                    } else {
                        runtime_dir.to_path_buf()
                    };
                    return Ok((candidate, hf_cache));
                }
            }
        }
    }

    bail!(
        "VieNeu CPU ONNX model directory (with onnx_update or onnx_int8) not found under {}",
        models_dir.display()
    )
}

fn find_hf_snapshot(repo_dir: &Path) -> Option<PathBuf> {
    if !repo_dir.is_dir() {
        return None;
    }
    let main_ref = repo_dir.join("refs").join("main");
    if let Ok(rev) = fs::read_to_string(&main_ref) {
        let rev = rev.trim();
        if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            let snap = repo_dir.join("snapshots").join(rev);
            if snap.is_dir() {
                return Some(snap);
            }
        }
    }
    let snapshots = repo_dir.join("snapshots");
    if let Ok(entries) = fs::read_dir(snapshots) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        return dirs.into_iter().next();
    }
    None
}

fn is_valid_vieneu_cpu_dir(dir: &Path) -> bool {
    dir.is_dir() && (dir.join("onnx_update").is_dir() || dir.join("onnx_int8").is_dir())
}

fn find_omnivoice_model(runtime_dir: &Path, models_dir: &Path) -> Result<PathBuf> {
    for candidate in [models_dir.join("OmniVoice"), runtime_dir.join("OmniVoice")] {
        if candidate.is_dir()
            && candidate.join("config.json").is_file()
            && candidate.join("audio_tokenizer").is_dir()
        {
            return Ok(candidate);
        }
    }
    bail!(
        "OmniVoice model directory not found under {}",
        models_dir.display()
    )
}

fn find_omnivoice_voice_dir(
    workspace_root: &Path,
    runtime_dir: &Path,
    model_path: &Path,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_dir) = std::env::var_os("STORY_AUDIOBOOK_OMNI_VOICES")
        && !env_dir.is_empty()
    {
        candidates.push(PathBuf::from(env_dir));
    }
    candidates.push(runtime_dir.join("omnivoice-voices"));
    candidates.push(workspace_root.join("omnivoice-voices"));
    if let Some(docs_dir) = user_story_audiobook_dir() {
        candidates.push(docs_dir.join("omnivoice-voices"));
    }

    candidates
        .into_iter()
        .find(|dir| dir.is_dir() && !dir.starts_with(model_path) && has_any_subdir(dir))
}

fn has_any_subdir(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
    })
}

fn user_story_audiobook_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(home).join("Documents").join("StoryAudiobook"))
}

fn find_kokoro_model(runtime_dir: &Path, models_dir: &Path) -> Result<PathBuf> {
    for base in [models_dir, runtime_dir] {
        if let Ok(entries) = fs::read_dir(base) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.to_ascii_lowercase().starts_with("kokoro"))
                })
                .collect();
            dirs.sort();
            for candidate in dirs {
                if is_valid_kokoro_dir(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    bail!(
        "Kokoro model directory not found under {}",
        models_dir.display()
    )
}

fn is_valid_kokoro_dir(dir: &Path) -> bool {
    let has_sherpa = (dir.join("model.onnx").is_file() || dir.join("model.int8.onnx").is_file())
        && dir.join("voices.bin").is_file()
        && dir.join("tokens.txt").is_file();
    if has_sherpa {
        return true;
    }
    let has_native_pth = fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let p = e.path();
            p.is_file() && p.extension().is_some_and(|ext| ext == "pth")
        })
    });
    let has_pt_voices = fs::read_dir(dir.join("voices")).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let p = e.path();
            p.is_file() && p.extension().is_some_and(|ext| ext == "pt")
        })
    });
    dir.join("config.json").is_file() && has_native_pth && has_pt_voices
}

fn find_supertonic_model(runtime_dir: &Path, models_dir: &Path) -> Result<PathBuf> {
    let names = ["Supertonic3", "supertonic-3", "supertonic"];
    for base in [models_dir, runtime_dir] {
        for name in names {
            let candidate = base.join(name);
            if candidate.join("onnx").join("tts.json").is_file()
                && candidate.join("onnx").join("vocoder.onnx").is_file()
                && candidate.join("voice_styles").is_dir()
            {
                return Ok(candidate);
            }
        }
    }
    bail!(
        "Supertonic 3 model directory not found under {}",
        models_dir.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"placeholder").unwrap();
    }

    fn py_rel() -> &'static str {
        if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        }
    }

    fn create_synthetic_espeak_runtime(root: &Path) {
        touch(&root.join("runtime/venv").join(py_rel()));
        let espeak = root.join("runtime/models/eSpeakNG");
        touch(&espeak.join("espeak-ng.exe"));
        for req in ESPEAK_REQUIRED_DATA {
            touch(&espeak.join("espeak-ng-data").join(req));
        }
    }

    #[test]
    fn workspace_root_is_absolute_and_contains_worker() {
        let root = discover_workspace_root().unwrap();
        assert!(root.is_absolute());
        let worker = discover_worker_script_in(&root).unwrap();
        assert!(worker.is_absolute());
        assert!(worker.is_file());
        if std::env::var_os("STORY_AUDIOBOOK_ROOT").is_none_or(|v| v.is_empty()) {
            assert!(
                worker.ends_with(Path::new("worker/tts_worker.py")),
                "Expected Native worker in dev workspace, got {}",
                worker.display()
            );
        }
    }

    #[test]
    fn discovers_synthetic_espeak_and_vieneu_and_kokoro_layouts() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        touch(&root.join(NATIVE_MONOREPO_WORKER_REL_PATH));

        // Synthetic eSpeak NG bundle + .venv python
        touch(&root.join(".venv").join(py_rel()));
        let espeak = root.join("runtime/models/eSpeakNG");
        touch(&espeak.join("espeak-ng.exe"));
        for req in ESPEAK_REQUIRED_DATA {
            touch(&espeak.join("espeak-ng-data").join(req));
        }

        // Synthetic VieNeu bundle + runtime/venv
        touch(&root.join("runtime/venv").join(py_rel()));
        fs::create_dir_all(root.join("runtime/venv/Lib/site-packages/vieneu")).unwrap();
        fs::create_dir_all(root.join("runtime/venv/Lib/site-packages/onnxruntime")).unwrap();
        fs::create_dir_all(root.join("runtime/models/VieNeu-v3-Turbo/onnx_update")).unwrap();

        // Synthetic Kokoro sherpa bundle
        fs::create_dir_all(root.join("runtime/venv/Lib/site-packages/sherpa_onnx")).unwrap();
        let kokoro = root.join("runtime/models/kokoro-multi-lang-v1_0");
        touch(&kokoro.join("model.onnx"));
        touch(&kokoro.join("voices.bin"));
        touch(&kokoro.join("tokens.txt"));

        let engines = available_engines_in(root);
        assert_eq!(engines, vec!["vieneu", "kokoro", "espeak"]);

        let espeak_cfg = discover_engine_config_in(root, Engine::Espeak).unwrap();
        assert!(espeak_cfg.python.is_absolute());
        assert!(espeak_cfg.model_path.is_absolute());
        assert!(espeak_cfg.worker_script.is_absolute());
        assert_eq!(
            espeak_cfg.worker_script,
            clean_absolute(&root.join(NATIVE_MONOREPO_WORKER_REL_PATH)).unwrap()
        );

        let vieneu_cfg = discover_engine_config_in(root, Engine::VieNeu).unwrap();
        assert!(vieneu_cfg.hf_cache.is_some());
    }

    #[test]
    fn explicit_root_prefers_native_then_standalone_then_legacy() {
        let tmp = TempDir::new().unwrap();
        let root = clean_absolute(tmp.path()).unwrap();
        create_synthetic_espeak_runtime(&root);
        for path in WORKER_REL_PATHS {
            touch(&root.join(path));
        }
        for path in WORKER_REL_PATHS {
            let cfg = discover_engine_config_in(&root, Engine::Espeak).unwrap();
            assert_eq!(cfg.worker_script, root.join(path));
            fs::remove_file(cfg.worker_script).unwrap();
        }
        assert!(discover_worker_script_in(&root).is_err());
    }

    #[test]
    fn automatic_discovery_uses_only_the_native_checkout_and_its_runtime() {
        let tmp = TempDir::new().unwrap();
        let root = clean_absolute(tmp.path()).unwrap();
        let native = root.join("native");
        let exe = native.join("target/release/Noveloud.exe");
        touch(&root.join(LEGACY_WORKER_REL_PATH));
        touch(&native.join(NATIVE_STANDALONE_WORKER_REL_PATH));
        assert!(workspace_root(None, &exe).is_err());
        assert!(workspace_root(Some(OsStr::new("relative")), &exe).is_err());
        assert!(workspace_root(None, Path::new("relative")).is_err());
        touch(&native.join("Cargo.toml"));
        touch(&native.join("crates/speech/Cargo.toml"));
        assert_eq!(workspace_root(None, &exe).unwrap(), native);
        fs::create_dir(root.join(".venv")).unwrap();
        assert_eq!(workspace_root(None, &exe).unwrap(), root);
        create_synthetic_espeak_runtime(&root);
        assert_eq!(workspace_root(None, &exe).unwrap(), root);
        create_synthetic_espeak_runtime(&native);
        assert_eq!(workspace_root(None, &exe).unwrap(), native);
        let portable = root.join("Downloads/Noveloud.exe");
        assert!(workspace_root(None, &portable).is_err());
        assert_eq!(
            workspace_root(Some(root.as_os_str()), &portable).unwrap(),
            root
        );
    }
}
