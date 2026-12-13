export const PHASE_ORDER = Object.freeze([
  "analyze",
  "translate",
  "assign_voices",
  "synthesize_audio",
  "merge_export",
]);

const ORIGINAL_PHASE_ORDER = Object.freeze(PHASE_ORDER.filter((id) => id !== "translate"));
export const FROM_PHASE_ELIGIBLE_IDS = Object.freeze([
  "translate",
  "assign_voices",
  "synthesize_audio",
]);

export function visiblePhaseOrder(detail) {
  const original = detail?.edition?.mode === "original" || detail?.phases?.some(
    (phase) => phase?.id === "translate" && phase.skipped,
  );
  return original ? ORIGINAL_PHASE_ORDER : PHASE_ORDER;
}

export function isReadOnlyDetail(detail) {
  return Boolean(
    detail &&
    (detail.read_only ||
      detail.readonly ||
      detail.is_read_only ||
      (detail.edition && (detail.edition.read_only || detail.edition.readonly))),
  );
}

export function isSourceUnconfirmedDetail(detail) {
  const edition = detail && detail.edition && typeof detail.edition === "object" ? detail.edition : null;
  return Boolean(edition && (edition.source_confirmed === false || edition.source_confirmation_required === true));
}

export const DEFAULT_DATA_NOTICE =
  "Văn bản các chương đã chọn sẽ được gửi tới máy chủ AI ở các bước có dùng AI (1. Phân tích, 2. Dịch, và tuỳ chọn 3. Gán giọng bằng AI). Các bước 4. Tạo audio và 5. Ghép audio chạy hoàn toàn cục bộ trên máy.";

export const DEFAULT_COST_NOTICE =
  "Các yêu cầu gửi tới máy chủ AI có thể phát sinh chi phí theo biểu giá nhà cung cấp của bạn.";

export const PHASE_AUTO_STORAGE_KEY = "story_audiobook_phase_auto";
export const PROJECT_VOLUME_STORAGE_PREFIX = "story_audiobook_volume:";
export const NORMAL_POLL_MS = 800;
export const PAUSE_FAST_POLL_MS = 200;
export const PAUSE_FAST_POLL_WINDOW_MS = 3500;

export const TTS_INSTALL_ENGINES = ["vieneu", "kokoro", "omnivoice", "espeak", "supertonic"];
export const TTS_CPU_ONLY_ENGINES = new Set(["espeak", "supertonic"]);
export const TTS_ENGINE_LABELS = {
  vieneu: "VieNeu",
  kokoro: "Kokoro ONNX",
  omnivoice: "OmniVoice",
  espeak: "eSpeak NG",
  supertonic: "Supertonic 3",
};

export const SUPERTONIC_OPENRAIL_LICENSE_URL =
  "https://huggingface.co/Supertone/supertonic-3/blob/3cadd1ee6394adea1bd021217a0e650ede09a323/LICENSE";

export function isCpuOnlyTtsEngine(engine) {
  const cleaned = typeof engine === "string" ? engine.trim().toLowerCase() : "";
  return TTS_CPU_ONLY_ENGINES.has(cleaned);
}

export { CANONICAL_EDITION_LANGUAGES, SOURCE_PRESET_CODES } from "../../i18n/languages.js";
export const SOURCE_BCP47_RE = /^[a-zA-Z]{2,3}(?:-[a-zA-Z0-9]{2,8})*$/;
export const TTS_INSTALL_POLL_MS = 700;
export const TTS_INSTALL_ACTIVE_STORAGE_KEY = "story_audiobook_tts_install_active";
export const SETTINGS_VALID_TABS = new Set(["ai", "tts", "overview"]);
export const MAX_LOCALE_READ_REISSUES = 3;

export const DELEGATING_SHADOW_TAGS = new Set([
  "SAKUGA-BUTTON",
  "SAKUGA-TOGGLE",
  "SAKUGA-SELECT",
  "SAKUGA-INPUT",
  "SAKUGA-CHECKBOX",
  "SAKUGA-SLIDER",
  "SAKUGA-TABS",
]);

export const TTS_INSTALL_PHASE_LABELS = {
  downloading: "Đang tải mô hình giọng đọc về máy…",
  installing_runtime: "Đang chuẩn bị thành phần chạy cục bộ…",
  validating: "Đang kiểm tra tệp mô hình đã tải…",
  publishing: "Đang hoàn tất thiết lập mô hình…",
  complete: "Đã hoàn tất cài đặt mô hình giọng đọc.",
};

export const OMNI_OPTIONAL_EMOTIONS = ["happy", "sad", "angry"];
export const OMNI_MAX_NEUTRAL_SAMPLES = 8;

export function createNavPageToken() {
  return `sa_${Date.now()}_${Math.random().toString(36).slice(2, 10)}`;
}

export function createLocalizedLabels(t) {
  const PHASE_SHORT_LABELS = {
    get analyze() { return t("Phân tích"); },
    get translate() { return t("Dịch"); },
    get assign_voices() { return t("Gán giọng"); },
    get synthesize_audio() { return t("Tạo audio"); },
    get merge_export() { return t("Ghép"); },
  };

  const PHASE_PANEL_LABELS = {
    get analyze() { return t("1. Phân tích"); },
    get translate() { return t("2. Dịch"); },
    get assign_voices() { return t("3. Gán giọng"); },
    get synthesize_audio() { return t("4. Tạo audio"); },
    get merge_export() { return t("5. Ghép audio"); },
  };

  const PHASE_STATUS_LABELS = {
    get done() { return t("Đã xong"); },
    get running() { return t("Đang chạy"); },
    get partial() { return t("Đang dở"); },
    get uncertain() { return t("Chờ xác nhận"); },
    get blocked() { return t("Bị chặn"); },
    get pending() { return t("Chờ chạy"); },
  };

  const PHASE_PROGRESS_LABELS = {
    get analyze() { return t("Tiến độ bước 1: Phân tích"); },
    get translate() { return t("Tiến độ bước 2: Dịch kịch bản"); },
    get assign_voices() { return t("Tiến độ bước 3: Gán giọng đọc"); },
    get synthesize_audio() { return t("Tiến độ bước 4: Tạo audio chương"); },
    get merge_export() { return t("Tiến độ bước 5: Ghép và xuất MP3"); },
  };

  const OMNI_VOICE_EMOTIONS = [
    { key: "neutral", get label() { return t("Trung tính"); } },
    { key: "happy", get label() { return t("Vui"); } },
    { key: "sad", get label() { return t("Buồn"); } },
    { key: "angry", get label() { return t("Giận"); } },
  ];

  return {
    PHASE_SHORT_LABELS,
    PHASE_PANEL_LABELS,
    PHASE_STATUS_LABELS,
    PHASE_PROGRESS_LABELS,
    OMNI_VOICE_EMOTIONS,
  };
}
