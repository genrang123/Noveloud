import { normalizeCanonicalSupportedLanguages } from "../../i18n/languages.js";

export const MAX_VOICE_NAME_CHARS = 80;
export const MAX_NEUTRAL_SAMPLES = 8;
export const MAX_AUDIO_PART_BYTES = 16 * 1024 * 1024;
export const MAX_MULTIPART_REQUEST_BYTES = 4 * MAX_AUDIO_PART_BYTES + 1024 * 1024;
export const SUPPORTED_EXT_RE = /\.(wav|mp3|m4a|flac|ogg)$/i;
export const AUDIO_ACCEPT = ".wav,.mp3,.m4a,.flac,.ogg,audio/wav,audio/mpeg,audio/mp4,audio/flac,audio/ogg";
export const OPTIONAL_EMOTIONS = ["happy", "sad", "angry"];
export const WINDOWS_FORBIDDEN_RE = /[<>:"/\\|?*]/;
export const WINDOWS_RESERVED_NAMES = new Set([
  "CON",
  "PRN",
  "AUX",
  "NUL",
  "CONIN$",
  "CONOUT$",
  "COM1",
  "COM2",
  "COM3",
  "COM4",
  "COM5",
  "COM6",
  "COM7",
  "COM8",
  "COM9",
  "LPT1",
  "LPT2",
  "LPT3",
  "LPT4",
  "LPT5",
  "LPT6",
  "LPT7",
  "LPT8",
  "LPT9",
  "COM\u00b9",
  "COM\u00b2",
  "COM\u00b3",
  "LPT\u00b9",
  "LPT\u00b2",
  "LPT\u00b3",
]);
export const IGNORED_SYSTEM_FILES = new Set([
  "thumbs.db",
  "desktop.ini",
  "voice.json",
  "readme.txt",
  "readme.md",
]);

let UNICODE_CTRL_RE = null;
try {
  UNICODE_CTRL_RE = new RegExp("[\\u0000-\\u001F\\u007F\\p{Cc}\\p{Cf}]", "u");
} catch (_err) {
  UNICODE_CTRL_RE = /[\u0000-\u001F\u007F]/;
}

export function naturalCompare(a, b, collator) {
  const sa = String(a || "");
  const sb = String(b || "");
  const cmp = collator
    ? collator.compare(sa, sb)
    : sa.localeCompare(sb, undefined, { numeric: true, sensitivity: "base" });
  if (cmp !== 0) return cmp;
  return sa < sb ? -1 : (sa > sb ? 1 : 0);
}

export function getBaseName(rawName, cache) {
  const cached = cache?.get(rawName);
  if (cached !== undefined) return cached;
  const cleaned = String(rawName || "").replace(/\\/g, "/");
  const idx = cleaned.lastIndexOf("/");
  const baseName = idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
  cache?.set(rawName, baseName);
  return baseName;
}

export function splitFileName(baseName) {
  const clean = String(baseName || "");
  const dot = clean.lastIndexOf(".");
  if (dot <= 0) return { stem: clean, ext: "" };
  return {
    stem: clean.slice(0, dot),
    ext: clean.slice(dot + 1).toLowerCase(),
  };
}

export function isSupportedAudioName(baseName) {
  return SUPPORTED_EXT_RE.test(String(baseName || "").trim());
}

export function isIgnoredSystemFile(baseName) {
  const clean = String(baseName || "").trim();
  if (!clean) return true;
  if (clean.startsWith(".")) return true;
  return IGNORED_SYSTEM_FILES.has(clean.toLowerCase());
}

export function normalizeVoiceName(rawName) {
  const raw = String(rawName || "");
  const nfc = typeof raw.normalize === "function" ? raw.normalize("NFC") : raw;
  return nfc.trim();
}

export function voiceNameKey(rawName) {
  return normalizeVoiceName(rawName).toLocaleLowerCase();
}

export function foldForEmotionMatch(rawStem) {
  const raw = String(rawStem || "");
  const nfd = typeof raw.normalize === "function" ? raw.normalize("NFD") : raw;
  return nfd
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/đ/g, "d")
    .replace(/Đ/g, "d")
    .toLowerCase()
    .replace(/[\s_-]+/g, " ")
    .trim();
}

export function classifyEmotionFilename(baseName) {
  const { stem, ext } = splitFileName(baseName);
  if (!isSupportedAudioName(baseName)) return null;
  const compact = foldForEmotionMatch(stem);
  if (!compact) return null;

  if (
    compact === "neutral" ||
    compact === "trung tinh" ||
    compact === "trungtinh" ||
    compact === "binh thuong" ||
    compact === "binhthuong"
  ) {
    return {
      emotion: "neutral",
      isUnnumbered: true,
      numIndex: 0,
      isCanonicalEn: compact === "neutral",
      ext,
    };
  }

  const neutralNumMatch = /^(neutral|trung\s*tinh|binh\s*thuong)(?:[\s_-]*0*([1-9][0-9]*))$/.exec(compact);
  if (neutralNumMatch) {
    return {
      emotion: "neutral",
      isUnnumbered: false,
      numIndex: Number(neutralNumMatch[2]),
      isCanonicalEn: neutralNumMatch[1] === "neutral",
      ext,
    };
  }

  if (compact === "happy" || compact === "vui" || compact === "vui ve" || compact === "vuive") {
    return { emotion: "happy", isUnnumbered: true, numIndex: 0, isCanonicalEn: compact === "happy", ext };
  }
  if (compact === "sad" || compact === "buon" || compact === "buon ba" || compact === "buonba") {
    return { emotion: "sad", isUnnumbered: true, numIndex: 0, isCanonicalEn: compact === "sad", ext };
  }
  if (compact === "angry" || compact === "gian" || compact === "tuc gian" || compact === "tucgian") {
    return { emotion: "angry", isUnnumbered: true, numIndex: 0, isCanonicalEn: compact === "angry", ext };
  }

  return null;
}

export function sortNeutralEntries(entries) {
  return entries.slice().sort((a, b) => {
    const aUn = a.isUnnumbered ? 0 : 1;
    const bUn = b.isUnnumbered ? 0 : 1;
    if (aUn !== bUn) return aUn - bUn;

    const aIdx = Number.isFinite(a.numIndex) ? a.numIndex : 0;
    const bIdx = Number.isFinite(b.numIndex) ? b.numIndex : 0;
    if (aIdx !== bIdx) return aIdx - bIdx;

    const aEn = a.isCanonicalEn ? 0 : 1;
    const bEn = b.isCanonicalEn ? 0 : 1;
    if (aEn !== bEn) return aEn - bEn;

    const aWav = a.ext === "wav" ? 0 : 1;
    const bWav = b.ext === "wav" ? 0 : 1;
    if (aWav !== bWav) return aWav - bWav;

    return naturalCompare(a.baseName, b.baseName);
  });
}

export function validateVoiceName(rawName) {
  const cleaned = normalizeVoiceName(rawName);
  if (!cleaned) return { ok: false, kind: "empty_name", cleaned };
  if (cleaned.length > MAX_VOICE_NAME_CHARS) return { ok: false, kind: "name_too_long", cleaned };
  if (UNICODE_CTRL_RE.test(cleaned)) return { ok: false, kind: "name_control_chars", cleaned };
  if (cleaned.startsWith(".") || cleaned.endsWith(".")) return { ok: false, kind: "name_dots", cleaned };
  if (WINDOWS_FORBIDDEN_RE.test(cleaned)) return { ok: false, kind: "name_forbidden_chars", cleaned };
  const stem = cleaned.split(".")[0].replace(/ +$/, "").toUpperCase();
  if (WINDOWS_RESERVED_NAMES.has(stem)) {
    return { ok: false, kind: "name_windows_reserved", cleaned };
  }
  return { ok: true, kind: "", cleaned };
}

let nextRowSeq = 1;

export function createRow({
  sourceMode,
  sourceLabel,
  name,
  neutral = [],
  optional = null,
  unknownAudio = [],
  nestedAudio = [],
  unsupportedFiles = [],
  misplacedRootEmotion = false,
}) {
  return {
    id: `omni-batch-row-${nextRowSeq++}`,
    sourceMode,
    sourceLabel,
    name: normalizeVoiceName(name),
    included: true,
    neutral: sortNeutralEntries(neutral),
    optional: {
      happy: optional && Array.isArray(optional.happy)
        ? optional.happy.slice().sort((a, b) => naturalCompare(a.baseName, b.baseName))
        : [],
      sad: optional && Array.isArray(optional.sad)
        ? optional.sad.slice().sort((a, b) => naturalCompare(a.baseName, b.baseName))
        : [],
      angry: optional && Array.isArray(optional.angry)
        ? optional.angry.slice().sort((a, b) => naturalCompare(a.baseName, b.baseName))
        : [],
    },
    unknownAudio: unknownAudio.slice().sort(naturalCompare),
    nestedAudio: nestedAudio.slice().sort(naturalCompare),
    unsupportedFiles: unsupportedFiles.slice().sort(naturalCompare),
    misplacedRootEmotion: Boolean(misplacedRootEmotion),
    supportedLanguages: [],
    saveState: "pending",
    savedVoice: null,
    serverError: "",
    issues: [],
    warnings: [],
    eligible: false,
  };
}

export function parseFlatFiles(fileList) {
  const files = Array.from(fileList || []).filter(Boolean);
  const names = new Map();
  if (files.length > 1) {
    const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
    files.sort((a, b) => naturalCompare(getBaseName(a.name, names), getBaseName(b.name, names), collator));
  }
  const rows = [];
  for (const file of files) {
    const baseName = getBaseName(file.name, names);
    const { stem, ext } = splitFileName(baseName);
    if (isSupportedAudioName(baseName)) {
      rows.push(createRow({
        sourceMode: "flat",
        sourceLabel: baseName,
        name: stem,
        neutral: [{
          file,
          baseName,
          ext,
          isUnnumbered: true,
          numIndex: 0,
          isCanonicalEn: true,
        }],
      }));
    } else {
      rows.push(createRow({
        sourceMode: "flat",
        sourceLabel: baseName,
        name: stem || baseName,
        neutral: [],
        unsupportedFiles: [baseName],
      }));
    }
  }
  return rows;
}

function createFolderBucket(folderName) {
  return {
    folderName,
    neutral: [],
    optional: { happy: [], sad: [], angry: [] },
    unknownAudio: [],
    nestedAudio: [],
    unsupportedFiles: [],
  };
}

function classifyFileIntoBucket(bucket, file, baseName) {
  if (isSupportedAudioName(baseName)) {
    const match = classifyEmotionFilename(baseName);
    if (!match) {
      bucket.unknownAudio.push(baseName);
      return;
    }
    const entry = {
      file,
      baseName,
      ext: match.ext,
      isUnnumbered: match.isUnnumbered,
      numIndex: match.numIndex,
      isCanonicalEn: match.isCanonicalEn,
    };
    if (match.emotion === "neutral") {
      bucket.neutral.push(entry);
    } else {
      bucket.optional[match.emotion].push(entry);
    }
  } else {
    bucket.unsupportedFiles.push(baseName);
  }
}

export function parseDirectoryFiles(fileList) {
  const files = Array.from(fileList || []).filter(Boolean);
  const bucketsByKey = new Map();
  const rootFiles = [];
  let commonRootName = "";

  function ensureBucket(folderName) {
    if (!bucketsByKey.has(folderName)) {
      bucketsByKey.set(folderName, createFolderBucket(folderName));
    }
    return bucketsByKey.get(folderName);
  }

  for (const file of files) {
    const rel = String(file.webkitRelativePath || file.name || "").replace(/\\/g, "/").replace(/^\/+/, "");
    const parts = rel.split("/").filter(Boolean);
    if (parts.length === 0) continue;
    const baseName = parts[parts.length - 1];
    if (isIgnoredSystemFile(baseName)) continue;

    if (parts.length >= 3) {
      if (!commonRootName) commonRootName = parts[0];
      const speakerFolder = parts[1];
      if (speakerFolder.startsWith(".")) continue;
      const bucket = ensureBucket(speakerFolder);
      if (parts.length === 3) {
        classifyFileIntoBucket(bucket, file, baseName);
      } else if (isSupportedAudioName(baseName)) {
        bucket.nestedAudio.push(parts.slice(2).join("/"));
      }
    } else if (parts.length === 2) {
      if (!commonRootName) commonRootName = parts[0];
      rootFiles.push({ file, baseName });
    } else {
      rootFiles.push({ file, baseName });
    }
  }

  const rows = [];

  if (bucketsByKey.size === 0 && rootFiles.length > 0) {
    const anyEmotionRoot = rootFiles.some(
      (item) => isSupportedAudioName(item.baseName) && Boolean(classifyEmotionFilename(item.baseName)),
    );
    if (anyEmotionRoot && commonRootName) {
      const bucket = createFolderBucket(normalizeVoiceName(commonRootName));
      for (const item of rootFiles) {
        classifyFileIntoBucket(bucket, item.file, item.baseName);
      }
      rows.push(createRow({
        sourceMode: "folder",
        sourceLabel: `${bucket.folderName}/`,
        name: bucket.folderName,
        neutral: bucket.neutral,
        optional: bucket.optional,
        unknownAudio: bucket.unknownAudio,
        nestedAudio: bucket.nestedAudio,
        unsupportedFiles: bucket.unsupportedFiles,
      }));
    } else {
      const flatRows = parseFlatFiles(rootFiles.map((item) => item.file));
      for (const r of flatRows) rows.push(r);
    }
    return rows;
  }

  const sortedBuckets = Array.from(bucketsByKey.values()).sort((a, b) => naturalCompare(a.folderName, b.folderName));
  for (const bucket of sortedBuckets) {
    rows.push(createRow({
      sourceMode: "folder",
      sourceLabel: `${bucket.folderName}/`,
      name: bucket.folderName,
      neutral: bucket.neutral,
      optional: bucket.optional,
      unknownAudio: bucket.unknownAudio,
      nestedAudio: bucket.nestedAudio,
      unsupportedFiles: bucket.unsupportedFiles,
    }));
  }

  const sortedRoots = rootFiles
    .filter((item) => isSupportedAudioName(item.baseName))
    .sort((a, b) => naturalCompare(a.baseName, b.baseName));
  for (const item of sortedRoots) {
    const { stem, ext } = splitFileName(item.baseName);
    if (classifyEmotionFilename(item.baseName)) {
      rows.push(createRow({
        sourceMode: "folder",
        sourceLabel: item.baseName,
        name: stem,
        neutral: [],
        unknownAudio: [item.baseName],
        misplacedRootEmotion: true,
      }));
    } else {
      rows.push(createRow({
        sourceMode: "flat",
        sourceLabel: item.baseName,
        name: stem,
        neutral: [{
          file: item.file,
          baseName: item.baseName,
          ext,
          isUnnumbered: true,
          numIndex: 0,
          isCanonicalEn: true,
        }],
      }));
    }
  }

  return rows;
}

export function supportsDirectoryPicker(inputEl) {
  if (!inputEl) return false;
  return "webkitdirectory" in inputEl || "directory" in inputEl;
}

export function revalidateRows(rows, existingKeys) {
  const keys = existingKeys instanceof Set ? existingKeys : new Set();
  const batchNameCounts = new Map();

  for (const row of rows) {
    if (row.saveState === "saved" || !row.included) continue;
    const key = voiceNameKey(row.name);
    if (key) {
      batchNameCounts.set(key, (batchNameCounts.get(key) || 0) + 1);
    }
  }

  return rows.map((row) => {
    if (row.saveState === "saved") {
      return Object.assign({}, row, {
        issues: [],
        warnings: [],
        eligible: false,
      });
    }

    const issues = [];
    const warnings = [];

    const selectedLangs = normalizeCanonicalSupportedLanguages(row.supportedLanguages) || [];
    if (selectedLangs.length === 0) {
      issues.push({ kind: "missing_languages", params: {} });
    }

    if (row.misplacedRootEmotion) {
      issues.push({
        kind: "misplaced_root_emotion",
        params: { files: row.unknownAudio.join(", ") || row.sourceLabel },
      });
    }

    const nameCheck = validateVoiceName(row.name);
    if (!nameCheck.ok) {
      issues.push({ kind: nameCheck.kind, params: { name: nameCheck.cleaned } });
    } else {
      const key = voiceNameKey(nameCheck.cleaned);
      if (keys.has(key)) {
        issues.push({ kind: "duplicate_existing", params: { name: nameCheck.cleaned } });
      }
      if (row.included && (batchNameCounts.get(key) || 0) > 1) {
        issues.push({ kind: "duplicate_in_batch", params: { name: nameCheck.cleaned } });
      }
    }

    if (row.sourceMode === "flat" && row.unsupportedFiles.length > 0) {
      issues.push({
        kind: "unsupported_format",
        params: { files: row.unsupportedFiles.join(", ") },
      });
    } else if (!row.misplacedRootEmotion && row.neutral.length === 0) {
      const unmatched = row.unknownAudio.concat(row.unsupportedFiles).concat(row.nestedAudio);
      issues.push({
        kind: "missing_neutral",
        params: unmatched.length > 0 ? { unmatched: unmatched.join(", ") } : {},
      });
    } else if (row.neutral.length > MAX_NEUTRAL_SAMPLES) {
      issues.push({
        kind: "too_many_neutral",
        params: { count: row.neutral.length, max: MAX_NEUTRAL_SAMPLES },
      });
    }

    for (const emo of OPTIONAL_EMOTIONS) {
      const list = row.optional[emo] || [];
      if (list.length > 1) {
        issues.push({
          kind: "ambiguous_emotion",
          params: { emotion: emo, files: list.map((x) => x.baseName).join(", ") },
        });
      }
    }

    const mappedEntries = row.neutral.slice();
    for (const emo of OPTIONAL_EMOTIONS) {
      if (row.optional[emo] && row.optional[emo].length === 1) {
        mappedEntries.push(row.optional[emo][0]);
      }
    }
    let totalBytes = 0;
    for (const entry of mappedEntries) {
      const sz = entry && entry.file ? Number(entry.file.size) : 0;
      totalBytes += Number.isFinite(sz) ? sz : 0;
      if (sz === 0) {
        issues.push({ kind: "empty_audio", params: { file: entry.baseName } });
      } else if (sz > MAX_AUDIO_PART_BYTES) {
        issues.push({
          kind: "file_too_large",
          params: { file: entry.baseName, limit: Math.round(MAX_AUDIO_PART_BYTES / (1024 * 1024)) },
        });
      }
    }
    if (totalBytes > MAX_MULTIPART_REQUEST_BYTES) {
      issues.push({
        kind: "payload_too_large",
        params: { limit: Math.round(MAX_MULTIPART_REQUEST_BYTES / (1024 * 1024)) },
      });
    }

    if (row.neutral.length >= 1) {
      if (row.unknownAudio.length > 0) {
        warnings.push({ kind: "unknown_audio_ignored", params: { files: row.unknownAudio.join(", ") } });
      }
      if (row.nestedAudio.length > 0) {
        warnings.push({ kind: "nested_audio_ignored", params: { files: row.nestedAudio.join(", ") } });
      }
      if (row.sourceMode === "folder" && row.unsupportedFiles.length > 0) {
        warnings.push({ kind: "unsupported_files_ignored", params: { files: row.unsupportedFiles.join(", ") } });
      }
    }

    return Object.assign({}, row, {
      issues,
      warnings,
      eligible: Boolean(row.included && row.saveState !== "saved" && issues.length === 0),
    });
  });
}

export function computeSummaryCounts(rows) {
  let total = 0;
  let ready = 0;
  let invalid = 0;
  let excluded = 0;
  let saved = 0;
  let failed = 0;
  let uncertain = 0;
  let retryEligible = 0;
  let eligible = 0;

  for (const row of rows) {
    total += 1;
    if (row.saveState === "saved") {
      saved += 1;
      continue;
    }
    if (!row.included) {
      excluded += 1;
      continue;
    }
    if (row.issues.length > 0) {
      invalid += 1;
      continue;
    }
    eligible += 1;
    if (row.saveState === "failed") {
      failed += 1;
      retryEligible += 1;
    } else if (row.saveState === "uncertain") {
      uncertain += 1;
      retryEligible += 1;
    } else {
      ready += 1;
    }
  }
  return { total, ready, invalid, excluded, saved, failed, uncertain, retryEligible, eligible };
}

export function isAllSavedComplete(counts) {
  return (
    counts.total > 0 &&
    counts.saved > 0 &&
    counts.eligible === 0 &&
    counts.invalid === 0 &&
    counts.failed === 0 &&
    counts.uncertain === 0
  );
}

export function getEmotionLabel(key, t) {
  if (key === "neutral") return t("Trung tính");
  if (key === "happy") return t("Vui");
  if (key === "sad") return t("Buồn");
  if (key === "angry") return t("Giận");
  return key;
}

export function formatIssueMessage(issue, t) {
  const p = issue.params || {};
  switch (issue.kind) {
    case "missing_languages":
      return t("Chọn ít nhất 1 ngôn ngữ hỗ trợ.");
    case "empty_name":
      return t("Tên giọng không được để trống.");
    case "name_too_long":
      return t("Tên giọng phải có từ 1 đến 80 ký tự.");
    case "name_control_chars":
      return t("Tên giọng không được chứa ký tự điều khiển hoặc xuống dòng.");
    case "name_dots":
      return t("Tên giọng không được bắt đầu hoặc kết thúc bằng dấu chấm.");
    case "name_forbidden_chars":
      return t('Tên giọng không được chứa ký tự đường dẫn hoặc ký tự cấm (<>:"/\\|?*).');
    case "name_windows_reserved":
      return t("Tên giọng «{name}» trùng với tên hệ thống dành riêng của Windows.", { name: p.name || "" });
    case "duplicate_in_batch":
      return t("Trùng tên với dòng khác trong danh sách ({name}). Hãy đổi tên hoặc bỏ qua/xóa một dòng.", { name: p.name || "" });
    case "duplicate_existing":
      return t("Tên «{name}» đã tồn tại trong thư viện OmniVoice. Hãy đổi tên khác để không ghi đè.", { name: p.name || "" });
    case "missing_neutral":
      if (p.unmatched) {
        return t("Thiếu tệp Trung tính bắt buộc. Tệp chưa khớp nhãn: {files}", { files: p.unmatched });
      }
      return t("Thiếu tệp Trung tính bắt buộc (neutral.wav hoặc Trung tính.wav).");
    case "too_many_neutral":
      return t("Vượt quá giới hạn {max} tệp Trung tính (đang có {count} tệp).", {
        max: p.max || MAX_NEUTRAL_SAMPLES,
        count: p.count || 0,
      });
    case "ambiguous_emotion":
      return t("Trùng nhiều tệp cho cảm xúc {emotion}: {files}. Chỉ giữ 1 tệp cho mỗi cảm xúc tùy chọn.", {
        emotion: getEmotionLabel(p.emotion || "", t),
        files: p.files || "",
      });
    case "unsupported_format":
      return t("Định dạng không hỗ trợ: {files} (chỉ hỗ trợ WAV, MP3, M4A, FLAC, OGG).", { files: p.files || "" });
    case "empty_audio":
      return t("Tệp âm thanh bị rỗng: {file}.", { file: p.file || "" });
    case "file_too_large":
      return t("Tệp «{file}» vượt quá giới hạn {limit} MB.", { file: p.file || "", limit: p.limit || 16 });
    case "payload_too_large":
      return t("Tổng dung lượng tệp của giọng này vượt quá giới hạn {limit} MB.", { limit: p.limit || 65 });
    case "misplaced_root_emotion":
      return t("Tệp cảm xúc «{files}» nằm trực tiếp ngoài thư mục cha thay vì trong thư mục con của từng giọng.", {
        files: p.files || "",
      });
    default:
      return "";
  }
}

export function formatWarningMessage(warning, t) {
  const p = warning.params || {};
  switch (warning.kind) {
    case "unknown_audio_ignored":
      return t("Tệp âm thanh không khớp nhãn cảm xúc (sẽ bỏ qua): {files}", { files: p.files || "" });
    case "nested_audio_ignored":
      return t("Tệp âm thanh trong thư mục con lồng sâu (sẽ bỏ qua): {files}", { files: p.files || "" });
    case "unsupported_files_ignored":
      return t("Tệp khác trong thư mục (sẽ bỏ qua): {files}", { files: p.files || "" });
    default:
      return "";
  }
}

export function getRowVisualState(row, t) {
  if (row.saveState === "saved") return { cls: "is-saved", label: t("Đã lưu") };
  if (row.saveState === "saving") return { cls: "is-saving", label: t("Đang lưu…") };
  if (row.saveState === "queued") return { cls: "is-queued", label: t("Đang chờ…") };
  if (!row.included) return { cls: "is-excluded", label: t("Đã loại trừ") };
  if (row.saveState === "uncertain") return { cls: "is-uncertain", label: t("Chưa rõ kết quả") };
  if (row.saveState === "failed") return { cls: "is-failed", label: t("Lỗi") };
  if (row.issues.length > 0) return { cls: "is-invalid", label: t("Cần sửa") };
  return { cls: "is-ready", label: t("Sẵn sàng") };
}

export function buildRowViewModel(row, busy, t) {
  const visual = getRowVisualState(row, t);
  const locked = Boolean(busy || row.saveState === "saved");

  const emotionChips = [];
  if (row.neutral.length > 0) {
    emotionChips.push({
      key: "neutral",
      emotion: "neutral",
      count: row.neutral.length,
      cls: "omni-batch-emo-chip is-primary",
      text: t("Trung tính: {count} (chính: {primary})", {
        count: row.neutral.length,
        primary: row.neutral[0].baseName,
      }),
    });
  } else {
    emotionChips.push({
      key: "neutral",
      emotion: "neutral",
      count: 0,
      cls: "omni-batch-emo-chip is-missing",
      text: t("Trung tính: 0 (thiếu)"),
    });
  }

  for (const emo of OPTIONAL_EMOTIONS) {
    const list = row.optional[emo] || [];
    if (list.length === 0) continue;
    if (list.length > 1) {
      emotionChips.push({
        key: emo,
        emotion: emo,
        count: list.length,
        cls: "omni-batch-emo-chip is-ambiguous",
        text: t("{emotion}: {count} (trùng)", {
          emotion: getEmotionLabel(emo, t),
          count: list.length,
        }),
      });
    } else {
      emotionChips.push({
        key: emo,
        emotion: emo,
        count: list.length,
        cls: "omni-batch-emo-chip",
        text: t("{emotion}: {count} mẫu", {
          emotion: getEmotionLabel(emo, t),
          count: list.length,
        }),
      });
    }
  }

  const messages = [];
  let msgIdx = 0;
  const pushMsg = (keyPrefix, text, cls) => {
    if (!text) return;
    messages.push({ key: `${keyPrefix}-${msgIdx++}`, text, cls });
  };

  if (row.saveState === "saved") {
    pushMsg("saved", t("Đã tạo thành công trong thư viện OmniVoice."), "is-saved");
  } else if (row.saveState === "uncertain") {
    pushMsg(
      "uncertain",
      t(
        "Kết quả gửi chưa rõ (mất kết nối). Giọng có thể đã được tạo — hãy kiểm tra hoặc thử lại; nếu máy chủ báo trùng tên, giọng đã tồn tại và sẽ không bị ghi đè.",
      ),
      "is-warning",
    );
  } else if (row.saveState === "failed" && row.serverError) {
    pushMsg("server-error", row.serverError, "is-error");
  }

  if (row.saveState !== "saved") {
    for (const issue of row.issues) {
      pushMsg(`issue-${issue.kind}`, formatIssueMessage(issue, t), "is-error");
    }
    for (const warning of row.warnings) {
      pushMsg(`warn-${warning.kind}`, formatWarningMessage(warning, t), "is-warning");
    }
  }

  return {
    id: row.id,
    name: row.name,
    included: row.included,
    saveState: row.saveState,
    eligible: row.eligible,
    visualClass: visual.cls,
    visualLabel: visual.label,
    locked,
    maxNameChars: MAX_VOICE_NAME_CHARS,
    includeAriaLabel: t("Bao gồm giọng {name}", { name: row.name || row.sourceLabel }),
    nameAriaLabel: t("Tên giọng cho {source}", { source: row.sourceLabel }),
    removeLabel: t("Xóa"),
    removeAriaLabel: t("Xóa dòng {name}", { name: row.name || row.sourceLabel }),
    sourceText: t("Nguồn: {source}", { source: row.sourceLabel }),
    supportedLanguages: Array.isArray(row.supportedLanguages) ? row.supportedLanguages : [],
    languageGroupLabel: t("Ngôn ngữ hỗ trợ"),
    languageBadgeText: t("Bắt buộc"),
    languageGroupAriaLabel: t("Ngôn ngữ hỗ trợ cho {name}", { name: row.name || row.sourceLabel }),
    emotionChips,
    messages,
  };
}

export function buildBannerViewModel(banner, t) {
  if (!banner) {
    return { visible: false, tone: "info", text: "" };
  }
  let text = "";
  const p = banner.params || {};
  if (banner.kind === "empty_folder") {
    text = t("Không tìm thấy tệp âm thanh nào trong thư mục đã chọn.");
  } else if (banner.kind === "no_eligible") {
    text = t("Không có dòng hợp lệ nào để lưu. Hãy sửa lỗi ở danh sách xem trước trước khi lưu.");
  } else if (banner.kind === "all_saved") {
    text = t("Đã thêm xong {count} giọng vào thư viện OmniVoice.", { count: p.saved || 0 });
  } else if (banner.kind === "partial_saved") {
    text = t(
      "Đã thêm {saved} giọng; còn {failed} giọng gặp lỗi. Bạn có thể sửa tên hoặc bấm Thử lại để chỉ gửi các dòng lỗi.",
      { saved: p.saved || 0, failed: p.failed || 0 },
    );
  } else if (banner.kind === "all_failed") {
    text = t("Không thể tạo {count} giọng đã chọn. Kiểm tra lỗi ở từng dòng rồi thử lại.", {
      count: p.failed || 0,
    });
  } else if (banner.rawText) {
    text = banner.rawText;
  }
  return {
    visible: Boolean(text),
    tone: banner.tone || "info",
    text,
  };
}

export function buildProgressViewModel(busy, progress, t) {
  if (!busy) {
    return { visible: false, max: 1, value: 0, text: "" };
  }
  const total = Math.max(1, (progress && progress.total) || 1);
  const current = Math.min(total, Math.max(0, (progress && progress.current) || 0));
  return {
    visible: true,
    max: total,
    value: current,
    text: t("Đang lưu {current}/{total}: {name}…", {
      current: Math.min(total, current + 1),
      total,
      name: (progress && progress.activeName) || "",
    }),
  };
}

export function buildSummaryPills(counts, t) {
  if (counts.total === 0) return [];
  const pills = [];
  if (counts.ready > 0) pills.push({ key: "ready", text: t("Sẵn sàng: {count}", { count: counts.ready }), cls: "is-ready" });
  if (counts.saved > 0) pills.push({ key: "saved", text: t("Đã lưu: {count}", { count: counts.saved }), cls: "is-saved" });
  if (counts.invalid > 0) pills.push({ key: "invalid", text: t("Cần sửa: {count}", { count: counts.invalid }), cls: "is-error" });
  if (counts.failed > 0) pills.push({ key: "failed", text: t("Lỗi: {count}", { count: counts.failed }), cls: "is-error" });
  if (counts.uncertain > 0) pills.push({ key: "uncertain", text: t("Chưa rõ: {count}", { count: counts.uncertain }), cls: "is-error" });
  if (counts.excluded > 0) pills.push({ key: "excluded", text: t("Bỏ qua: {count}", { count: counts.excluded }), cls: "is-excluded" });
  return pills;
}

export function buildFooterViewModel(counts, busy, t) {
  const metaText = counts.invalid > 0 && counts.eligible > 0
    ? t("Có {count} dòng chưa hợp lệ sẽ không được lưu cho tới khi bạn sửa hoặc bỏ qua.", {
        count: counts.invalid,
      })
    : "";

  const cancelLabel = counts.saved > 0 ? t("Đóng") : t("Hủy");
  const cancelDisabled = Boolean(busy);

  const allDone = isAllSavedComplete(counts);
  let submitLabel;
  let submitDisabled;
  if (busy) {
    submitLabel = t("Đang lưu…");
    submitDisabled = true;
  } else if (allDone) {
    submitLabel = t("Xong");
    submitDisabled = false;
  } else if (counts.eligible > 0) {
    if (counts.retryEligible > 0 && counts.ready === 0) {
      submitLabel = t("Thử lại {count} giọng lỗi", { count: counts.retryEligible });
    } else if (counts.saved > 0) {
      submitLabel = t("Lưu {count} giọng còn lại", { count: counts.eligible });
    } else {
      submitLabel = t("Lưu {count} giọng", { count: counts.eligible });
    }
    submitDisabled = false;
  } else {
    submitLabel = t("Lưu hàng loạt");
    submitDisabled = true;
  }

  return {
    metaText,
    cancelLabel,
    cancelDisabled,
    submitLabel,
    submitDisabled,
  };
}

export function buildChromeViewModel(t) {
  return {
    title: t("Thêm nhiều giọng OmniVoice"),
    desc: t("Mỗi giọng cần 1–8 mẫu Trung tính. Mỗi tệp dài 1–20 giây. Vui, Buồn và Giận là tùy chọn."),
    step1: t("Nếu mỗi người có một bản thu, chọn các tệp cùng lúc. Tên tệp sẽ là tên giọng."),
    step2: t("Nếu mỗi người có nhiều bản thu, chọn thư mục cha chứa các thư mục mang tên từng người."),
    step3: t("Kiểm tra tên và các mẫu. Bỏ chọn giọng chưa sẵn sàng rồi bấm Lưu."),
    exampleSummary: t("Ví dụ cách đặt tên tệp và thư mục"),
    flatTitle: t("Mỗi người một tệp"),
    flatCode: t("Mai.wav\nNam.mp3"),
    dirTitle: t("Mỗi người một thư mục"),
    dirCode: t("Mai/neutral.wav\nMai/neutral-2.wav\nMai/happy.wav\nNam/Trung tính.wav"),
    pickFilesLabel: t("Chọn nhiều tệp âm thanh"),
    pickDirLabel: t("Chọn thư mục giọng"),
    clearLabel: t("Xóa danh sách"),
    dirFallbackNote: t(
      "Trình duyệt này chưa hỗ trợ chọn thư mục; hãy dùng «Chọn nhiều tệp âm thanh» để thêm từng giọng từ tên tệp.",
    ),
    reviewEmpty: t("Studio nhận tệp WAV. MP3, M4A, FLAC và OGG cần FFmpeg."),
    reviewListAriaLabel: t("Danh sách xem trước giọng OmniVoice"),
    progressAriaLabel: t("Tiến độ tạo nhiều giọng OmniVoice"),
  };
}

export const batchInternals = Object.freeze({
  classifyEmotionFilename,
  sortNeutralEntries,
  validateVoiceName,
  parseFlatFiles,
  parseDirectoryFiles,
  supportsDirectoryPicker,
});
