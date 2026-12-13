"""Per-request Vietnamese/English localization for StoryAudiobook's local web server."""

from __future__ import annotations

from collections.abc import Generator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
import re
from typing import Any, Literal

from ..pipeline.readiness import ComponentStatus, ReadinessReport
from ..projects.editions import primary_language_code

__all__ = [
    "DEFAULT_LOCALE",
    "LOCALE_HEADER",
    "Locale",
    "LocalizedText",
    "PhaseRef",
    "RawJobLog",
    "RawTtsInstallMessage",
    "consent_notices",
    "current_locale",
    "language_label",
    "locale_context",
    "localize_bundle_missing_part",
    "localize_ffmpeg_probe_message",
    "localize_known_core_error",
    "localize_pipeline_log",
    "localize_project_summary",
    "localize_readiness_component",
    "localize_readiness_detail",
    "localize_readiness_summary",
    "localize_tts_install_reason",
    "normalize_locale",
    "phase_label",
    "readiness_component_name",
    "readiness_section_label",
    "readiness_state_label",
    "system_role_label",
    "t",
    "tts_engine_guidance",
    "tts_install_stage_entry",
]

Locale = Literal["vi", "en"]
DEFAULT_LOCALE: Locale = "vi"
LOCALE_HEADER = "X-Studio-Locale"

_CURRENT_LOCALE: ContextVar[Locale] = ContextVar("story_audiobook_studio_locale", default=DEFAULT_LOCALE)


def normalize_locale(raw: object) -> Locale:
    """Normalize an explicit locale token to 'vi' or 'en'; defaults to 'vi'."""
    if not isinstance(raw, str):
        return DEFAULT_LOCALE
    cleaned = raw.strip().lower().replace("_", "-")
    if not cleaned:
        return DEFAULT_LOCALE
    if cleaned == "en" or cleaned.startswith("en-"):
        return "en"
    if cleaned == "vi" or cleaned.startswith("vi-"):
        return "vi"
    return DEFAULT_LOCALE


def current_locale() -> Locale:
    """Return the active locale for the current thread/task (defaults to 'vi')."""
    return _CURRENT_LOCALE.get()


@contextmanager
def locale_context(locale: str | None) -> Generator[Locale, None, None]:
    """Bind a per-request locale in ContextVar and restore the previous value on exit."""
    resolved = normalize_locale(locale)
    token = _CURRENT_LOCALE.set(resolved)
    try:
        yield resolved
    finally:
        _CURRENT_LOCALE.reset(token)


# ---------------------------------------------------------------------------
# Value markers for deferred rendering (used by background jobs polled in
# multiple locales concurrently without mutating shared state)
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class PhaseRef:
    """Deferred reference to a Studio pipeline phase label."""

    phase_id: str


@dataclass(frozen=True)
class LocalizedText:
    """Deferred producer-bound message rendered in the caller's request locale."""

    source: str
    params: tuple[tuple[str, Any], ...] = ()

    @classmethod
    def make(cls, source: str, **params: Any) -> LocalizedText:
        return cls(source=source, params=tuple(params.items()))

    def render(self, locale: Locale | None = None) -> str:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if not self.params:
            return t(self.source, locale=loc)
        resolved: dict[str, Any] = {}
        for key, value in self.params:
            if isinstance(value, PhaseRef):
                resolved[key] = phase_label(value.phase_id, locale=loc)
            elif isinstance(value, LocalizedText):
                resolved[key] = value.render(loc)
            else:
                resolved[key] = value
        return t(self.source, locale=loc, **resolved)


@dataclass(frozen=True)
class RawJobLog:
    """Job log line originating from core pipeline callbacks (localized only for known templates)."""

    raw: str

    def render(self, locale: Locale | None = None) -> str:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if loc == "vi":
            return self.raw
        return localize_pipeline_log(self.raw, locale=loc)


@dataclass(frozen=True)
class RawTtsInstallMessage:
    """Message originating from TTS installer status/progress callbacks."""

    raw: str

    def render(self, locale: Locale | None = None) -> str:
        loc = current_locale() if locale is None else normalize_locale(locale)
        if loc == "vi":
            return self.raw
        return localize_tts_install_reason(self.raw, locale=loc)


# ---------------------------------------------------------------------------
# Canonical Vietnamese -> English catalog
#
# Keys are canonical Vietnamese gettext-style source templates (matching the
# frontend StudioI18n contract). Plural-sensitive English entries use
# {"one": "...", "other": "..."} selected by the numeric `count` parameter.
# ---------------------------------------------------------------------------

CatalogEntry = str | dict[str, str]

_EN_CATALOG: dict[str, CatalogEntry] = {
    # --- HTTP server errors & transport guards ---
    "Mã tập phải là số nguyên dương.": "Volume ID must be a positive integer.",
    "Mã tập không hợp lệ.": "Invalid volume ID.",
    "Yêu cầu thay đổi dữ liệu bị chặn do nguồn Origin không phải máy cục bộ.": (
        "Data modification request blocked because Origin is not loopback."
    ),
    "Yêu cầu thay đổi dữ liệu bị chặn do Referer không hợp lệ.": (
        "Data modification request blocked because Referer is invalid."
    ),
    "Yêu cầu thay đổi dữ liệu từ trang bên ngoài bị chặn.": (
        "Data modification request from an external site was blocked."
    ),
    "Thiếu hoặc sai mã phiên bảo vệ CSRF cục bộ. Hãy tải lại trang.": (
        "Missing or invalid local CSRF protection token. Please reload the page."
    ),
    "Thiếu thông tin kích thước dữ liệu (Content-Length).": (
        "Missing Content-Length header."
    ),
    "Content-Length không hợp lệ.": "Invalid Content-Length header.",
    "Kích thước dữ liệu vượt quá giới hạn cho phép ({limit_mb} MB).": (
        "Payload size exceeds the allowed limit ({limit_mb} MB)."
    ),
    "Nội dung JSON không hợp lệ.": "Invalid JSON payload.",
    "Nội dung JSON phải là một đối tượng.": "JSON body must be an object.",
    "Dữ liệu multipart không hợp lệ.": "Invalid multipart form data.",
    "Không đọc được nội dung tệp tải lên.": "Could not read the uploaded file content.",
    "Tệp tải lên vượt quá giới hạn {limit_mb} MB.": (
        "Uploaded file exceeds the {limit_mb} MB limit."
    ),
    "Chưa chọn tệp EPUB hoặc PDF để tải lên.": "No EPUB or PDF file selected for upload.",
    "Tệp tải lên bị rỗng.": "Uploaded file is empty.",
    "Thiếu tên tệp tải lên (X-File-Name).": "Missing upload filename (X-File-Name).",
    "Kết nối tải lên bị ngắt giữa chừng trước khi nhận đủ dữ liệu.": (
        "Upload connection was interrupted before all data was received."
    ),
    "Tệp âm thanh không còn tồn tại trên đĩa.": "Audio file no longer exists on disk.",
    "Host không hợp lệ.": "Invalid Host header.",
    "Phương thức HTTP không được hỗ trợ.": "HTTP method is not supported.",
    "Chỉ cho phép truy cập qua địa chỉ cục bộ 127.0.0.1.": (
        "Access is only allowed via loopback address 127.0.0.1."
    ),
    "Không tìm thấy tài nguyên tĩnh.": "Static asset not found.",
    "Mã phiên bản (expected_run_number) không hợp lệ.": (
        "Invalid run number (expected_run_number)."
    ),
    "Yêu cầu nghe thử giọng từ trang bên ngoài bị chặn.": (
        "Voice preview request from an external site was blocked."
    ),
    "Đường dẫn không tồn tại.": "Endpoint not found.",
    "Lỗi máy chủ cục bộ: {detail}": "Local server error: {detail}",
    "Mã chương (chapter_id) không hợp lệ.": "Invalid chapter ID (chapter_id).",
    "Mã phiên bản phạm vi (scope_revision) không hợp lệ.": (
        "Invalid scope revision (scope_revision)."
    ),
    "Tham số chạy lại (rerun) phải là giá trị boolean (true hoặc false).": (
        "Rerun parameter (rerun) must be a boolean (true or false)."
    ),
    "Mã xác nhận gửi lại (retry_token) không hợp lệ.": (
        "Invalid retry confirmation token (retry_token)."
    ),
    "Phương thức HTTP không được hỗ trợ cho đường dẫn này.": (
        "HTTP method is not supported for this path."
    ),

    # --- Readiness & setup guidance ---
    "Mở mục Cài đặt trên giao diện web này để thiết lập kết nối AI, khóa API, thư mục bộ giọng đọc offline và kiểm tra FFmpeg.": (
        "Open Settings in this web UI to configure the AI connection, API key, "
        "offline voice bundle folder, and verify FFmpeg."
    ),
    "Mở Cài đặt AI": "Open AI settings",
    "Mở Cài đặt giọng đọc TTS": "Open TTS voice settings",
    "Mở Cài đặt FFmpeg": "Open FFmpeg settings",
    "kết nối AI": "AI connection",
    "bộ giọng đọc offline (TTS)": "offline voice engine (TTS)",
    "bộ giọng tiếng Việt": "Vietnamese voice engine",
    "FFmpeg (MP3)": "FFmpeg (MP3)",
    "Chưa thiết lập kết nối AI (địa chỉ máy chủ và tên mô hình). Mở Cài đặt → Kết nối AI để cấu hình trước khi chạy.": (
        "AI connection (server URL and model name) is not configured. "
        "Open Settings → AI connection to configure before running."
    ),
    "Chưa sẵn sàng bộ giọng đọc offline (TTS): {detail} Mở Cài đặt → Giọng đọc TTS để thiết lập.": (
        "Offline voice engine (TTS) is not ready: {detail} "
        "Open Settings → TTS voices to configure."
    ),
    "Chưa sẵn sàng FFmpeg để xuất MP3: {detail} Mở Cài đặt → FFmpeg để kiểm tra.": (
        "FFmpeg is not ready for MP3 export: {detail} "
        "Open Settings → FFmpeg to verify."
    ),
    "Cần hoàn tất cấu hình còn thiếu trong Cài đặt: {missing_names}.": (
        "Complete the missing configuration in Settings: {missing_names}."
    ),

    # --- Phase blockers & pipeline plan ---
    "Dự án đang chạy nền.": "Project is running in the background.",
    "Dự án đang chạy nền ở phiên bản khác.": "Project is running in the background on another run version.",
    "Dự án đang chạy nền ở Tập {volume_id}.": "Project is running in the background on Volume {volume_id}.",
    "Chưa có chương nào được bật trong phạm vi.": "No chapters are enabled in this scope.",
    "Studio web hiện chỉ hỗ trợ ngôn ngữ đích tiếng Việt (vi), chưa hỗ trợ '{target_lang}'.": (
        "Web Studio currently supports Vietnamese (vi) as the target language only; '{target_lang}' is not supported yet."
    ),
    "Ngôn ngữ đích '{target_lang}' chưa được Studio web hỗ trợ (các mã hỗ trợ: {supported}).": (
        "Target language '{target_lang}' is not supported by Web Studio yet (supported: {supported})."
    ),
    "Ngôn ngữ bản xuất bản không hợp lệ hoặc chưa được hỗ trợ (các mã hỗ trợ: {supported}).": (
        "Edition language is invalid or not supported yet (supported: {supported})."
    ),
    "Có yêu cầu AI trước đó chưa rõ kết quả và có thể đã tính phí. Cần xác nhận rõ trước khi gửi lại.": (
        "A previous AI request has an unknown outcome and may have already been billed. "
        "Explicit confirmation is required before retrying."
    ),
    "Có {count} đoạn thoại đang gắn vai người kể hệ thống (SYS_NARRATOR) tại {chapter_title}. Cần sửa người nói trước khi tiếp tục.": {
        "one": (
            "{count} dialogue line is assigned to the system narrator (SYS_NARRATOR) in {chapter_title}. "
            "Fix the speaker before continuing."
        ),
        "other": (
            "{count} dialogue lines are assigned to the system narrator (SYS_NARRATOR) in {chapter_title}. "
            "Fix the speakers before continuing."
        ),
    },
    "Có {count} đoạn thoại đang gắn SYS_NARRATOR.": {
        "one": "{count} dialogue line is assigned to SYS_NARRATOR.",
        "other": "{count} dialogue lines are assigned to SYS_NARRATOR.",
    },
    "Có yêu cầu AI chưa rõ kết quả cần xác nhận trước khi gửi lại.": (
        "An AI request has an unknown outcome and needs confirmation before retrying."
    ),
    "Cần hoàn tất bước 1. Phân tích trước khi dịch.": (
        "Complete step 1. Analyze before translating."
    ),
    "Cần hoàn tất bước 1. Phân tích để có danh sách nhân vật trước khi gán giọng.": (
        "Complete step 1. Analyze to build the character list before assigning voices."
    ),
    "Cần hoàn tất bước 2. Dịch trước khi tạo audio.": (
        "Complete step 2. Translate before synthesizing audio."
    ),
    "Cần hoàn tất bước 3. Gán giọng hợp lệ cho mọi vai trước khi tạo audio.": (
        "Complete step 3. Assign valid voices for all roles before synthesizing audio."
    ),
    "Cần tạo đủ MP3 cho mọi chương trong phạm vi trước khi ghép audio.": (
        "Synthesize MP3 files for every chapter in scope before merging audio."
    ),

    # --- Settings validation & probes ---
    "Địa chỉ máy chủ AI": "AI server URL",
    "Tên mô hình AI": "AI model name",
    "Định dạng phản hồi": "Response format",
    "Mức suy luận": "Reasoning effort",
    "Nhận phản hồi từng phần (streaming)": "Streaming responses",
    "Đơn giá vào / 1K token": "Input rate / 1K tokens",
    "Đơn giá ra / 1K token": "Output rate / 1K tokens",
    "Khóa API": "API key",
    "Xóa khóa API đã lưu": "Clear saved API key",
    "Đường dẫn Python bộ đọc": "TTS Python path",
    "Thư mục mô hình TTS": "TTS model folder",
    "Thiết bị xử lý": "Processing device",
    "Bộ nhớ đệm VieNeu": "VieNeu cache",
    "Bộ đọc TTS": "TTS engine",
    "Thư mục bộ giọng": "Voice bundle folder",
    "{label} phải là chuỗi ký tự.": "{label} must be a string.",
    "{label} không được chứa ký tự điều khiển hoặc xuống dòng.": (
        "{label} must not contain control characters or line breaks."
    ),
    "{label} không được để trống.": "{label} must not be empty.",
    "{label} phải là giá trị bật/tắt hợp lệ.": "{label} must be a valid boolean value.",
    "Số chương dịch đồng thời phải là số nguyên từ 1 đến 8.": (
        "Chapter concurrency must be an integer from 1 to 8."
    ),
    "Số chương dịch đồng thời phải nằm trong khoảng 1..8.": (
        "Chapter concurrency must be between 1 and 8."
    ),
    "{label} phải là số không âm.": "{label} must be a non-negative number.",
    "{label} phải là số hợp lệ.": "{label} must be a valid number.",
    "{label} phải nằm trong khoảng 0..1000.": "{label} must be between 0 and 1000.",
    "Cần nhập tên mô hình AI khi đã điền địa chỉ máy chủ.": (
        "Enter an AI model name when a server URL is provided."
    ),
    "Địa chỉ máy chủ AI không hợp lệ (ví dụ: https://api.example.com/v1 hoặc http://127.0.0.1:8080/v1).": (
        "Invalid AI server URL (for example https://api.example.com/v1 or http://127.0.0.1:8080/v1)."
    ),
    "Địa chỉ máy chủ AI không được chứa tham số truy vấn (?) hoặc neo (#).": (
        "AI server URL must not contain query parameters (?) or fragments (#)."
    ),
    "Địa chỉ máy chủ AI không được chứa tên đăng nhập hoặc mật khẩu trong URL.": (
        "AI server URL must not contain a username or password."
    ),
    "Địa chỉ máy chủ AI phải bắt đầu bằng https:// (hoặc http:// cho địa chỉ cục bộ 127.0.0.1 / localhost).": (
        "AI server URL must start with https:// (or http:// for loopback 127.0.0.1 / localhost)."
    ),
    "Chỉ cho phép http:// với địa chỉ cục bộ (127.0.0.1 / localhost); máy chủ từ xa bắt buộc dùng https://.": (
        "http:// is only allowed for loopback addresses (127.0.0.1 / localhost); remote servers require https://."
    ),
    "Địa chỉ http://localhost phải phân giải hoàn toàn về máy cục bộ.": (
        "http://localhost must resolve exclusively to a loopback address."
    ),
    "Cấu hình máy chủ AI không hợp lệ: {detail}": "Invalid AI server configuration: {detail}",
    "Định dạng phản hồi chỉ chấp nhận 'prompt' hoặc 'json_schema'.": (
        "Response format must be either 'prompt' or 'json_schema'."
    ),
    "Mức suy luận chỉ chấp nhận 'low', 'medium' hoặc 'high'.": (
        "Reasoning effort must be 'low', 'medium', or 'high'."
    ),
    "Không thể vừa nhập khóa API mới vừa chọn xóa khóa đã lưu.": (
        "Cannot enter a new API key and clear the saved key at the same time."
    ),
    "Khóa API vượt quá dung lượng tối đa của Windows Credential Manager.": (
        "API key exceeds the maximum size supported by Windows Credential Manager."
    ),
    "Cần nhập đầy đủ địa chỉ máy chủ AI và tên mô hình trước khi kiểm tra.": (
        "Enter both the AI server URL and model name before testing."
    ),
    "Cần nhập địa chỉ máy chủ AI hợp lệ để lưu hoặc xóa khóa API.": (
        "Enter a valid AI server URL to save or clear an API key."
    ),
    "Bộ đọc TTS chỉ chấp nhận 'vieneu', 'omnivoice' hoặc 'kokoro'.": (
        "TTS engine must be 'vieneu', 'omnivoice', or 'kokoro'."
    ),
    "Bộ đọc TTS chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic'.": (
        "TTS engine must be 'vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic'."
    ),
    "Trình cài đặt không trả về đường dẫn Python hợp lệ.": (
        "The installer did not return a valid Python path."
    ),
    "Trình cài đặt không trả về thư mục mô hình hợp lệ.": (
        "The installer did not return a valid model folder."
    ),
    "Trình cài đặt VieNeu không trả về thư mục bộ nhớ đệm (HF cache).": (
        "The VieNeu installer did not return a Hugging Face cache folder."
    ),
    "Thiết bị xử lý chỉ chấp nhận 'cpu' hoặc 'cuda'.": (
        "Processing device must be 'cpu' or 'cuda'."
    ),
    "Không tìm thấy tệp Python của bộ đọc ({engine}): {path}": (
        "TTS Python executable not found ({engine}): {path}"
    ),
    "Không tìm thấy thư mục mô hình ({engine}): {path}": (
        "TTS model folder not found ({engine}): {path}"
    ),
    "Không tìm thấy thư mục bộ nhớ đệm VieNeu: {path}": (
        "VieNeu cache folder not found: {path}"
    ),
    "Dữ liệu profiles TTS không hợp lệ.": "Invalid TTS profiles payload.",
    "Hồ sơ bộ đọc {engine} không hợp lệ.": "Invalid profile for voice engine {engine}.",
    "Chưa có đường dẫn tệp Python của bộ đọc.": "TTS Python executable path is missing.",
    "Chưa có đường dẫn thư mục mô hình.": "TTS model folder path is missing.",
    "VieNeu cần đường dẫn thư mục bộ nhớ đệm (HF cache).": (
        "VieNeu requires a Hugging Face cache folder path."
    ),
    "Thư mục không tồn tại trên máy: {folder}": "Folder does not exist on this machine: {folder}",
    "Không tìm thấy bộ giọng tương thích trong thư mục đã chọn. Thư mục cần chứa môi trường Python bộ đọc (ví dụ runtime/venv hoặc runtime/omnivoice) và thư mục mô hình.": (
        "No compatible voice bundle was found in the selected folder. "
        "The folder must contain a TTS Python runtime (for example runtime/venv or runtime/omnivoice) and a model folder."
    ),
    "Đã nhận diện đầy đủ bộ giọng {engine}. Bấm Kiểm tra bộ đọc để xác nhận hoạt động, rồi bấm Lưu cài đặt.": (
        "Detected complete {engine} voice bundle. Click Test voice engine to verify, then click Save settings."
    ),
    "Đã nhận diện một phần bộ giọng {engine}; vẫn còn thiếu: {missing}. Mở phần đường dẫn để bổ sung.": (
        "Partially detected {engine} voice bundle; still missing: {missing}. Expand the paths section to complete setup."
    ),
    "Đã nạp mô hình OmniVoice nhưng chưa có giọng tiếng Việt nào trong thư mục giọng.": (
        "Loaded the OmniVoice model, but no Vietnamese voices were found in the voice folder."
    ),
    "Mô hình TTS không trả về giọng đọc phù hợp.": "TTS model did not return any compatible voice.",
    "Bộ đọc không tạo được dữ liệu âm thanh mẫu hợp lệ.": (
        "Voice engine failed to synthesize valid sample audio."
    ),
    "Bộ đọc {engine} hoạt động tốt ({count} giọng). Mẫu thử: {sample_label}.": {
        "one": "Voice engine {engine} is working ({count} voice). Sample: {sample_label}.",
        "other": "Voice engine {engine} is working ({count} voices). Sample: {sample_label}.",
    },

    # --- Service: settings, probes, TTS install ---
    "Không đọc được bộ đếm token cục bộ.": "Could not read the local token usage counter.",
    "Không tìm thấy lần chạy này.": "This run was not found.",
    "Không đọc được cài đặt của dự án: {detail}": "Could not read project settings: {detail}",
    "Phạm vi cài đặt không hợp lệ (chỉ chấp nhận 'global' hoặc 'project').": (
        "Invalid settings scope (must be 'global' or 'project')."
    ),
    "Thiếu mã dự án khi lưu cấu hình riêng cho dự án.": (
        "Project ID is required when saving project-specific settings."
    ),
    "Không có mục cấu hình nào được gửi để lưu.": "No settings fields were provided to save.",
    "Dữ liệu cấu hình AI không hợp lệ.": "Invalid AI settings payload.",
    "Dữ liệu cấu hình bộ giọng đọc không hợp lệ.": "Invalid TTS voice settings payload.",
    "Đang cài đặt bộ đọc cục bộ. Hãy đợi quá trình cài đặt hoàn tất trước khi thay đổi cài đặt bộ đọc.": (
        "A local voice engine installation is in progress. Wait for it to finish before changing TTS settings."
    ),
    "Không lưu được khóa API vào Windows Credential Manager: {detail}": (
        "Could not save API key to Windows Credential Manager: {detail}"
    ),
    "Không lưu được tệp cấu hình máy web: {detail}": (
        "Could not save web machine settings file: {detail}"
    ),
    "Kiểm tra kết nối AI thất bại: {detail}": "AI connection test failed: {detail}",
    "Kết nối AI thành công tới {base_url} ({model}); máy chủ trả dữ liệu có cấu trúc (không gửi nội dung sách).": (
        "AI connection succeeded for {base_url} ({model}); "
        "the server returned structured data (no book content was sent)."
    ),
    "Đang cài đặt bộ đọc cục bộ này. Hãy đợi cài đặt hoàn tất trước khi kiểm tra bộ đọc.": (
        "This local voice engine is currently installing. Wait for installation to finish before testing it."
    ),
    "Kiểm tra bộ đọc thất bại: {detail}": "Voice engine test failed: {detail}",
    "Kiểm tra bộ đọc thành công.": "Voice engine test succeeded.",
    "Một tiến trình khác đang cài đặt bộ đọc cục bộ này. Hãy đợi tiến trình đó hoàn tất.": (
        "Another process is installing this local voice engine. Please wait for it to finish."
    ),
    "Hàm kiểm tra cài đặt bộ đọc trả dữ liệu không hợp lệ.": (
        "The TTS installation status checker returned invalid data."
    ),
    "Thiếu tên bộ đọc TTS cần cài đặt ('vieneu', 'omnivoice' hoặc 'kokoro').": (
        "Missing TTS engine name to install ('vieneu', 'omnivoice', or 'kokoro')."
    ),
    "Thiếu tên bộ đọc TTS cần cài đặt ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic').": (
        "Missing TTS engine name to install ('vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic')."
    ),
    "Tên bộ đọc TTS phải là chuỗi ký tự ('vieneu', 'omnivoice' hoặc 'kokoro').": (
        "TTS engine name must be a string ('vieneu', 'omnivoice', or 'kokoro')."
    ),
    "Tên bộ đọc TTS phải là chuỗi ký tự ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic').": (
        "TTS engine name must be a string ('vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic')."
    ),
    "Bộ đọc TTS không hợp lệ (chỉ chấp nhận 'vieneu', 'omnivoice' hoặc 'kokoro').": (
        "Invalid TTS engine (must be 'vieneu', 'omnivoice', or 'kokoro')."
    ),
    "Bộ đọc TTS không hợp lệ (chỉ chấp nhận 'vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic').": (
        "Invalid TTS engine (must be 'vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic')."
    ),
    "Bộ đọc '{engine}' không hỗ trợ ngôn ngữ bản '{language}'.": (
        "TTS engine '{engine}' does not support edition language '{language}'."
    ),
    "Mã ngôn ngữ gốc kỳ vọng (expected_source_language) không hợp lệ.": (
        "Invalid expected source language (expected_source_language)."
    ),
    "Tên bộ đọc kỳ vọng (expected_tts_engine) không hợp lệ.": (
        "Invalid expected TTS engine (expected_tts_engine)."
    ),
    "Ngôn ngữ gốc của tập đã thay đổi ở tab khác. Hãy tải lại dự án trước khi thao tác.": (
        "This volume's source language changed in another tab. Reload the project before continuing."
    ),
    "Bộ đọc TTS của bản này đã thay đổi ở tab khác. Hãy tải lại dự án trước khi thao tác.": (
        "This edition's TTS engine changed in another tab. Reload the project before continuing."
    ),
    "Không kiểm tra được trạng thái cài đặt của {engine}.": (
        "Could not check installation status for {engine}."
    ),
    "Bộ đọc {engine} đã sẵn sàng trên máy.": "Voice engine {engine} is ready locally.",
    "Cài đặt bộ đọc {engine} thất bại.": "Failed to install voice engine {engine}.",
    "Bộ đọc {engine} chưa được cài đặt trên máy.": "Voice engine {engine} is not installed locally yet.",
    "Bộ đọc {engine} hiện chưa hỗ trợ cài đặt tự động.": (
        "Automatic installation is not currently supported for voice engine {engine}."
    ),
    "Máy chủ web đang dừng, không thể bắt đầu cài đặt bộ đọc.": (
        "Web server is shutting down; cannot start voice engine installation."
    ),
    "Bộ đọc {engine} đang được cài đặt cho thiết bị '{device}'. Hãy đợi cài đặt hoàn tất trước khi đổi thiết bị.": (
        "Voice engine {engine} is currently installing for device '{device}'. "
        "Wait for installation to finish before switching devices."
    ),
    "Đang có dự án chạy nền sử dụng bộ giọng đọc cục bộ. Hãy tạm dừng hoặc đợi tác vụ hoàn tất trước khi cài đặt bộ đọc.": (
        "A background project job is currently using the local voice engine. "
        "Pause or wait for it to finish before installing a voice engine."
    ),
    "Không kiểm tra được trạng thái cài đặt bộ đọc: {detail}": (
        "Could not check voice engine installation status: {detail}"
    ),
    "Không thể tạo thư mục cài đặt bộ đọc cục bộ: {detail}": (
        "Could not create the local voice engine installation folder: {detail}"
    ),
    "Đang bắt đầu cài đặt bộ đọc {engine}…": "Starting installation of voice engine {engine}…",
    "Không thể khởi chạy luồng cài đặt bộ đọc: {detail}": (
        "Could not start the voice engine installation worker thread: {detail}"
    ),
    "Đã hủy cài đặt bộ đọc cục bộ.": "Local voice engine installation was cancelled.",
    "Trình cài đặt bộ đọc trả về kết quả không hợp lệ.": (
        "The voice engine installer returned an invalid result."
    ),
    "Cài đặt bộ đọc {engine} chưa hoàn tất hoặc còn thiếu tệp mô hình.": (
        "Installation of voice engine {engine} is incomplete or missing model files."
    ),
    "Đã cài đặt xong bộ đọc {engine}.": "Installed voice engine {engine}.",
    "Cài đặt bộ đọc {engine} gặp lỗi không mong muốn.": (
        "Voice engine {engine} installation encountered an unexpected error."
    ),
    "Đang cài đặt bộ đọc {engine}…": "Installing voice engine {engine}…",
    "Đang kiểm tra môi trường Python của bộ đọc…": "Checking the voice engine Python environment…",
    "Đang tạo và cài đặt môi trường Python riêng cho bộ đọc…": (
        "Creating and installing the isolated Python environment for the voice engine…"
    ),
    "Đang tải tệp mô hình bộ đọc cục bộ…": "Downloading local voice engine model files…",
    "Đang giải nén gói mô hình bộ đọc…": "Extracting voice engine model archive…",
    "Đang kiểm tra bộ đọc ở chế độ ngoại tuyến…": "Validating the voice engine offline…",
    "Đang hoàn tất lưu mô hình cục bộ…": "Finalizing local model installation…",
    "Đã hoàn tất cài đặt bộ đọc.": "Voice engine installation complete.",

    # --- Service: project lifecycle, uploads, runs, consent, uncertain, pause, delete ---
    "Tên tệp tải lên không hợp lệ.": "Invalid upload filename.",
    "Chỉ hỗ trợ tệp sách định dạng .epub hoặc .pdf.": "Only .epub and .pdf book files are supported.",
    "Đường dẫn tài nguyên nằm ngoài thư mục dự án.": "Resource path is outside the project folder.",
    "Đường dẫn thư mục âm thanh nằm ngoài dự án.": "Audio folder path is outside the project.",
    "Không cho phép mở thư mục âm thanh là liên kết ngoài (symlink/junction).": (
        "Opening an audio folder via an external link (symlink/junction) is not allowed."
    ),
    "Chưa có phiên bản đang dùng trong dự án.": "No active run version exists in this project.",
    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. Hãy tải lại trang để đồng bộ trước khi thao tác.": (
        "This tab is showing run #{expected_run_number}, but the project is currently on run #{active_run_number}. "
        "Reload the page to sync before continuing."
    ),
    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}.": (
        "This tab is showing run #{expected_run_number}, but the project is currently on run #{active_run_number}."
    ),
    "Địa chỉ máy chủ AI kỳ vọng (expected_endpoint) không hợp lệ.": (
        "Invalid expected AI server URL (expected_endpoint)."
    ),
    "Địa chỉ máy chủ AI kỳ vọng không hợp lệ: {detail}": (
        "Invalid expected AI server URL: {detail}"
    ),
    "Tên mô hình AI kỳ vọng (expected_model) không hợp lệ.": (
        "Invalid expected AI model name (expected_model)."
    ),
    "địa chỉ máy chủ AI đã đổi từ {expected_endpoint} sang {actual_endpoint} và mô hình đã đổi từ {expected_model} sang {actual_model}": (
        "AI server URL changed from {expected_endpoint} to {actual_endpoint} "
        "and model changed from {expected_model} to {actual_model}"
    ),
    "địa chỉ máy chủ AI đã đổi từ {expected_endpoint} sang {actual_endpoint}": (
        "AI server URL changed from {expected_endpoint} to {actual_endpoint}"
    ),
    "mô hình AI đã đổi từ {expected_model} sang {actual_model}": (
        "AI model changed from {expected_model} to {actual_model}"
    ),
    "Cấu hình AI của dự án đã thay đổi ({reason}). Hệ thống đã dừng để không gửi nhầm yêu cầu; hãy kiểm tra lại cấu hình hiện tại rồi bấm chạy lại.": (
        "The project's AI configuration has changed ({reason}). "
        "Execution stopped to avoid sending requests to the wrong target; "
        "review the current configuration and run again."
    ),
    "Tập đã chọn không tồn tại trong dự án.": "The selected volume does not exist in this project.",
    "Đang cài đặt bộ đọc cục bộ. Hãy đợi quá trình cài đặt hoàn tất trước khi chạy bước giọng đọc hoặc tạo audio.": (
        "A local voice engine installation is in progress. "
        "Wait for installation to finish before running voice assignment or audio synthesis."
    ),
    "Không thể khởi chạy luồng xử lý nền: {detail}": (
        "Could not start the background worker thread: {detail}"
    ),
    "Mã dự án không hợp lệ.": "Invalid project ID.",
    "Không tìm thấy dự án trong thư viện cục bộ.": "Project not found in the local library.",
    "Không thể kiểm tra thư mục dự án: {detail}": "Could not inspect project folder: {detail}",
    "Không cho phép truy cập liên kết (symlink/junction) hoặc thư mục bí danh.": (
        "Access to symlinks, junctions, or aliased folders is not allowed."
    ),
    "Mã dự án không phải thư mục con trực tiếp hợp lệ trong thư viện.": (
        "Project ID is not a valid direct subfolder of the library."
    ),
    "Tệp cơ sở dữ liệu dự án không được phép là liên kết ngoài.": (
        "Project database file must not be an external link."
    ),
    "Dự án đang được xóa. Không thể truy cập trong lúc thao tác đang diễn ra.": (
        "Project is being deleted and cannot be accessed while deletion is in progress."
    ),
    "Dự án đang có một tác vụ ghi, xử lý nền hoặc đang được xóa. Hãy đợi hoàn tất hoặc bấm Tạm dừng trước.": (
        "Project has an active write operation, background job, or deletion in progress. "
        "Wait for it to finish or click Pause first."
    ),
    "Dự án đang được một tiến trình StoryAudiobook khác giữ khóa ghi. Hãy đóng tiến trình kia hoặc đợi tác vụ hoàn tất trước khi chạy hoặc thay đổi.": (
        "Another StoryAudiobook process holds the write lock for this project. "
        "Close the other process or wait for its task to finish before running or making changes."
    ),
    "Không mở được cơ sở dữ liệu dự án: {detail}": "Could not open project database: {detail}",
    "Dự án có cấu trúc cũ hoặc chưa hoàn chỉnh.": "This project uses a legacy or incomplete schema.",
    "Không đọc được trạng thái tác vụ dự án: {detail}": "Could not read project job status: {detail}",
    "Toàn bộ truyện": "Entire book",
    "Tập {volume_id}": "Volume {volume_id}",
    "Không đọc được dữ liệu dự án: {detail}": "Could not read project data: {detail}",
    "Không đọc được tệp sách: {detail}": "Could not read book file: {detail}",
    "Không thể tạo dự án từ tệp tải lên: {detail}": "Could not create project from uploaded file: {detail}",
    "Địa chỉ máy chủ AI không hợp lệ: {detail}": "Invalid AI server URL: {detail}",
    "Trạng thái dự án đã thay đổi so với lúc hiển thị hộp thoại xác nhận. Hãy tải lại rồi xác nhận lại.": (
        "Project state changed after the confirmation dialog was shown. Reload and confirm again."
    ),
    "Dự án chưa có cấu hình máy chủ AI hợp lệ. Hãy mở Cài đặt để nhập địa chỉ máy chủ và tên mô hình trước.": (
        "This project does not have a valid AI server configuration yet. "
        "Open Settings to enter a server URL and model name first."
    ),
    "Địa chỉ xác nhận không khớp cấu hình máy chủ AI hiện tại của dự án.": (
        "The confirmed endpoint does not match the project's current AI server configuration."
    ),
    "Mã xác nhận gửi lại (retry_token) không hợp lệ, đã được sử dụng hoặc đã hết hạn.": (
        "The retry confirmation token (retry_token) is invalid, already used, or expired."
    ),
    "Ngữ cảnh dự án hoặc danh sách yêu cầu chưa rõ đã thay đổi kể từ khi tạo mã xác nhận. Hãy kiểm tra lại và xác nhận lại trước khi gửi lại.": (
        "Project context or the list of uncertain requests changed after the confirmation token was issued. "
        "Review and confirm again before retrying."
    ),
    "Chế độ chạy không hợp lệ.": "Invalid run mode.",
    "Mã lần sản xuất không hợp lệ.": "Invalid production ID.",
    "Phạm vi chạy lại không hợp lệ.": "Invalid rerun scope.",
    "Lần sản xuất đã thay đổi. Hãy tải lại dự án trước khi tiếp tục.": (
        "The production has changed. Reload the project before continuing."
    ),
    "Khi mode='single', cần chỉ định đúng một pha hợp lệ: {phases}": (
        "When mode='single', specify one valid phase: {phases}"
    ),
    "Tên pha không hợp lệ: {phases}": "Invalid phase name; expected one of: {phases}",
    "Chiến lược gán giọng (voice_strategy) phải là 'ai' hoặc 'local'.": (
        "Voice assignment strategy (voice_strategy) must be 'ai' or 'local'."
    ),
    "Bước 5. Ghép audio áp dụng cho toàn tập hoặc toàn truyện, không nhận chapter_id đơn lẻ.": (
        "Step 5. Merge audio applies to an entire volume or book and does not accept a single chapter_id."
    ),
    "Dự án đang chạy nền hoặc đang có tác vụ khác. Bạn có thể theo dõi tiến độ hoặc bấm Tạm dừng.": (
        "Project is already running in the background or busy with another action. "
        "You can follow its progress or click Pause."
    ),
    "Studio web hiện chỉ hỗ trợ ngôn ngữ đích tiếng Việt (vi).": (
        "Web Studio currently supports Vietnamese (vi) as the target language only."
    ),
    "Chưa có chương nào được bật trong phạm vi này.": "No chapters are enabled in this scope.",
    "Chương đã chọn không tồn tại, chưa bật hoặc không thuộc phạm vi tập đang chọn.": (
        "The selected chapter does not exist, is not enabled, or is outside the selected volume scope."
    ),
    "Trạng thái phạm vi của dự án đã thay đổi. Hãy tải lại dự án trước khi chạy.": (
        "The project's scope state has changed. Reload the project before running."
    ),
    "Có đoạn thoại đang gắn vai người kể hệ thống (SYS_NARRATOR) tại {chapter_title}. Hãy chạy sửa người nói (repair_speakers) ở bước 1. Phân tích trước khi tiếp tục.": (
        "Dialogue lines are assigned to the system narrator (SYS_NARRATOR) in {chapter_title}. "
        "Run speaker repair (repair_speakers) in step 1. Analyze before continuing."
    ),
    "Cần hoàn tất bước 1. Phân tích trước khi chạy bước này.": (
        "Complete step 1. Analyze before running this step."
    ),
    "Tất cả các vai trong phạm vi này đều đang khóa giọng thủ công. Hãy mở khóa ít nhất một vai trước khi chạy lại bước 3. Gán giọng.": (
        "All roles in this scope have manually locked voices. "
        "Unlock at least one role before rerunning step 3. Assign voices."
    ),
    "Cần hoàn tất bước 3. Gán giọng hợp lệ trước khi tạo audio.": (
        "Complete step 3. Assign valid voices before synthesizing audio."
    ),
    "Còn chương chưa có tệp MP3 riêng để ghép lại. Hãy chạy lại bước 4. Tạo audio trước.": (
        "Some chapters are missing individual MP3 files needed for merging. "
        "Run step 4. Synthesize audio first."
    ),
    "Yêu cầu AI trước đó chưa rõ kết quả và có thể đã tính phí. Hệ thống không tự gửi lại; hãy xác nhận gửi lại với mã retry_token nếu bạn muốn thử tiếp.": (
        "A previous AI request has an unknown outcome and may have already been billed. "
        "Automatic resend is disabled; confirm retry with retry_token if you want to proceed."
    ),
    "Cấu hình bộ giọng đọc chưa hợp lệ: {detail}": "Invalid voice engine configuration: {detail}",
    "Chưa có cấu hình kết nối AI (địa chỉ máy chủ và tên mô hình). Hãy mở Cài đặt để thiết lập rồi thử lại.": (
        "AI connection (server URL and model name) is not configured. Open Settings to configure it and try again."
    ),
    "Cần xác nhận gửi nội dung dự án tới máy chủ AI {endpoint} trước khi chạy.": (
        "Confirmation is required before sending project content to AI server {endpoint}."
    ),
    "Không đọc được khóa API từ Windows Credential Manager: {detail}": (
        "Could not read API key from Windows Credential Manager: {detail}"
    ),
    "Dự án hiện không có tác vụ nào đang chạy.": "This project has no active background job.",
    "Mã tác vụ (job_id) không khớp tác vụ đang chạy hiện tại.": (
        "Job ID (job_id) does not match the currently running job."
    ),

    # --- Job status, progress logs, recovery hints ---
    "Đang chạy lại {phase}…": "Rerunning {phase}…",
    "Đang khởi chạy {phase}…": "Starting {phase}…",
    "Đã tạm dừng trước bước {phase}.": "Paused before {phase}.",
    "Đã tạm dừng sau bước {phase}.": "Paused after {phase}.",
    "Đã tạm dừng tại bước {phase}.": "Paused during {phase}.",
    "1. Phân tích · Đang chạy lại phân tích nhân vật, phân đoạn và người nói…": (
        "1. Analyze · Rerunning character, segmentation, and speaker analysis…"
    ),
    "1. Phân tích · Đang phân tích nhân vật, phân đoạn và người nói…": (
        "1. Analyze · Analyzing characters, segmentation, and speakers…"
    ),
    "2. Dịch · Đang chạy lại dịch kịch bản tiếng Việt (giữ nguyên các đoạn đã sửa tay)…": (
        "2. Translate · Rerunning Vietnamese script translation (preserving manually edited lines)…"
    ),
    "2. Dịch · Đang dịch kịch bản tiếng Việt trên các phân đoạn đã lưu…": (
        "2. Translate · Translating Vietnamese script across saved segments…"
    ),
    "3. Gán giọng · Đang đồng bộ giọng giữa các tập và gán giọng cho các vai mới…": (
        "3. Assign voices · Syncing voices across volumes and assigning new roles…"
    ),
    "3. Gán giọng · Đang chạy lại gán giọng đọc cho các vai chưa khóa…": (
        "3. Assign voices · Rerunning voice assignment for unlocked roles…"
    ),
    "3. Gán giọng · Đang xác thực và gán giọng đọc cho các vai…": (
        "3. Assign voices · Validating and assigning voices for roles…"
    ),
    "4. Tạo audio · Đang tạo lại MP3 từng chương trên máy…": (
        "4. Synthesize audio · Resynthesizing chapter MP3 files locally…"
    ),
    "4. Tạo audio · Đang tổng hợp MP3 từng chương trên máy…": (
        "4. Synthesize audio · Synthesizing chapter MP3 files locally…"
    ),
    "5. Ghép audio · Đang ghép lại các tệp MP3 chương thành bản hoàn chỉnh…": (
        "5. Merge audio · Remerging chapter MP3 files into the complete audiobook…"
    ),
    "5. Ghép audio · Đang ghép các tệp MP3 chương thành bản hoàn chỉnh…": (
        "5. Merge audio · Merging chapter MP3 files into the complete audiobook…"
    ),
    "Hoàn tất chạy lại bước {phase}.": "Completed rerunning {phase}.",
    "Hoàn tất toàn bộ quy trình tạo sách nói.": "Completed the entire audiobook workflow.",
    "Hoàn tất bước {phase}.": "Completed {phase}.",
    "Bấm Tiếp tục để chạy tiếp từ checkpoint đã lưu.": (
        "Click Continue to resume from the saved checkpoint."
    ),
    "Đã tạm dừng tại điểm an toàn. Kết quả đã lưu được giữ nguyên.": (
        "Paused at a safe checkpoint. Saved progress has been preserved."
    ),
    "Đã tạm dừng khi đang chờ AI trả lời. Máy chủ có thể đã xử lý và tính phí cho yêu cầu này. Chọn “Xác nhận gửi lại” nếu bạn muốn gửi lại yêu cầu.": (
        "Paused while waiting for an AI response. The server may have already processed and billed this request. "
        "Choose “Confirm retry” if you want to resend it."
    ),
    "Đã tạm dừng nhưng yêu cầu AI đang gửi ở {phase} chưa rõ kết quả.": (
        "Paused, but the in-flight AI request in {phase} has an unknown outcome."
    ),
    "Chưa rõ kết quả. Máy chủ AI có thể đã xử lý và tính phí cho yêu cầu này. Chọn “Xác nhận gửi lại” nếu bạn muốn gửi lại yêu cầu.": (
        "Outcome unknown. The AI server may have already processed and billed this request. "
        "Choose “Confirm retry” if you want to resend it."
    ),
    "Dừng vì trạng thái chưa rõ ở {phase}: {detail}": (
        "Stopped due to an unknown outcome in {phase}: {detail}"
    ),
    "Kịch bản còn đoạn thoại gắn SYS_NARRATOR. Chạy sửa người nói trong bước 1. Phân tích.": (
        "The script still has dialogue lines assigned to SYS_NARRATOR. "
        "Run speaker repair in step 1. Analyze."
    ),
    "Cần sửa người nói: {detail}": "Speaker repair required: {detail}",
    "Đã ghi nhật ký lỗi ({filename}) trong thư mục dự án.": (
        "Saved error log ({filename}) in the project folder."
    ),
    "Không ghi được tệp nhật ký lỗi.": "Could not write the error log file.",
    "{log_hint} Mở Cài đặt để kiểm tra kết nối AI, bộ giọng đọc hoặc FFmpeg rồi thử lại.": (
        "{log_hint} Open Settings to check your AI connection, voice engine, or FFmpeg and try again."
    ),
    "Lỗi ở bước {phase}: {detail}": "Error in {phase}: {detail}",
    "Không thể giải phóng khóa dự án sau khi kết thúc tác vụ. Hãy tải lại hoặc kiểm tra tiến trình đang dùng dự án.": (
        "Could not release the project lock after the job ended. "
        "Reload or check processes using the project."
    ),
    "Lỗi khi đóng dự án: {detail}": "Error closing project: {detail}",
    "Đã nhận yêu cầu tạm dừng. Đang dừng yêu cầu hiện tại tại điểm an toàn…": (
        "Pause requested. Stopping the current request at a safe checkpoint…"
    ),

    # --- Project deletion & audio streaming/folder ---
    "Tệp khóa dự án không hợp lệ (liên kết ngoài).": "Invalid project lock file (external link).",
    "Tệp khóa dự án trỏ ra ngoài thư mục dự án.": "Project lock file points outside the project folder.",
    "Dự án đang được tiến trình StoryAudiobook hoặc chương trình khác mở/giữ khóa. Hãy đóng các cửa sổ đang dùng dự án rồi thử xóa lại.": (
        "This project is open or locked by another StoryAudiobook process or program. "
        "Close any windows using the project and try deleting again."
    ),
    "Thư mục tạm xóa không hợp lệ.": "Invalid staging deletion folder.",
    "Thư mục tạm xóa nằm ngoài vùng quản lý thư viện.": (
        "Staging deletion folder is outside the managed library area."
    ),
    "Dự án đang có tác vụ ghi, xử lý nền hoặc đang được xóa. Hãy đợi hoàn tất hoặc bấm Tạm dừng trước.": (
        "Project has an active write operation, background job, or deletion in progress. "
        "Wait for it to finish or click Pause first."
    ),
    "Dự án đang được đọc hoặc đang phát/tải tệp âm thanh MP3. Hãy dừng phát/tải rồi thử xóa lại.": (
        "Project is being read or streaming/downloading MP3 audio. "
        "Stop playback/downloads and try deleting again."
    ),
    "Đường dẫn dự án đã thay đổi ngoài dự kiến.": "Project path changed unexpectedly.",
    "Thư mục tạm xóa không an toàn.": "Staging deletion folder is unsafe.",
    "Không thể xóa vì thư mục hoặc tệp của dự án đang bị chương trình khác mở hoặc giữ khóa. Hãy đóng các cửa sổ/chương trình đang mở tệp của dự án rồi thử lại.": (
        "Cannot delete because project files or folders are open or locked by another program. "
        "Close any windows or programs using project files and try again."
    ),
    "Thư mục dự án sau khi tách không hợp lệ.": "Detached project folder failed validation.",
    "Danh tính thư mục dự án thay đổi ngay tại điểm tách.": (
        "Project folder identity changed at the detach point."
    ),
    'Đã gỡ dự án "{title}" khỏi thư viện, nhưng một số tệp trên đĩa đang tạm bị khóa và sẽ tự động được dọn sạch sau.': (
        'Removed project "{title}" from the library, but some files on disk are temporarily locked '
        "and will be cleaned up automatically later."
    ),
    'Đã xóa hoàn toàn dự án "{title}" khỏi thư viện.': (
        'Permanently deleted project "{title}" from the library.'
    ),
    "Mã chương không hợp lệ.": "Invalid chapter ID.",
    "Không tìm thấy chương.": "Chapter not found.",
    "Chương này không còn tệp MP3 riêng (dự án hiện chỉ lưu tệp MP3 gộp). Hãy nghe hoặc tải tệp MP3 gộp theo phạm vi.": (
        "This chapter no longer has an individual MP3 file (only a merged MP3 is stored). "
        "Listen to or download the merged MP3 for this scope."
    ),
    "Chương này chưa có tệp MP3 hiện hành.": "This chapter does not have a current MP3 file yet.",
    "Tập không tồn tại.": "Volume not found.",
    "Chưa có tệp MP3 gộp hiện hành cho phạm vi này.": (
        "No current merged MP3 file exists for this scope yet."
    ),
    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. Hãy tải lại trang để đồng bộ trước khi mở thư mục MP3.": (
        "This tab is showing run #{expected_run_number}, but the project is currently on run #{active_run_number}. "
        "Reload the page to sync before opening the MP3 folder."
    ),
    "Dự án hiện tại chưa có tệp MP3 nào trong phiên bản đang mở. Hãy hoàn tất bước 4 (Tạo audio) trước khi mở thư mục MP3.": (
        "This project has no MP3 files in the active run yet. "
        "Complete step 4 (Synthesize audio) before opening the MP3 folder."
    ),
    "Không thể mở thư mục MP3 trên hệ điều hành: {detail}": (
        "Could not open the MP3 folder in the OS file manager: {detail}"
    ),
    "Đã mở thư mục MP3 cục bộ ({count} tệp MP3).": {
        "one": "Opened local MP3 folder ({count} MP3 file).",
        "other": "Opened local MP3 folder ({count} MP3 files).",
    },

    # --- Studio: reader, translation compare, voices, runs, rename, inclusion ---
    "Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác.": (
        "Missing active run number (expected_run_number). Reload the project before continuing."
    ),
    "Tham số {field} phải là số nguyên không âm.": "Parameter {field} must be a non-negative integer.",
    "Tham số limit phải là số nguyên dương.": "Parameter limit must be a positive integer.",
    "Tham số {field} phải là số nguyên dương.": "Parameter {field} must be a positive integer.",
    "Mã phiên bản dữ liệu ({key}) không hợp lệ.": "Invalid data revision ({key}).",
    "Đường dẫn mẫu giọng đọc không hợp lệ.": "Invalid voice preview sample path.",
    "Không xác định được thư mục mẫu giọng tin cậy cho bộ đọc hiện tại.": (
        "Could not determine a trusted voice preview folder for the current voice engine."
    ),
    "Định dạng tệp mẫu giọng đọc không được hỗ trợ.": "Unsupported voice preview audio format.",
    "Từ chối đọc mẫu giọng qua liên kết hoặc đường dẫn không tin cậy.": (
        "Refused to read voice preview through an untrusted link or path."
    ),
    "Tệp mẫu giọng đọc nằm ngoài thư mục bộ đọc cục bộ được phép.": (
        "Voice preview file is outside the allowed local TTS directories."
    ),
    "Tệp mẫu giọng đọc không còn tồn tại trên đĩa. Hãy nạp lại danh mục giọng và thử lại.": (
        "Voice preview file no longer exists on disk. Refresh the voice catalog and try again."
    ),
    "Không thể mở tệp mẫu giọng đọc cục bộ.": "Could not open the local voice preview file.",
    "Tệp mẫu giọng đọc không hợp lệ hoặc nằm ngoài phạm vi tin cậy.": (
        "Voice preview file is invalid or outside the trusted directory."
    ),
    "Không thể đọc tệp mẫu giọng đọc cục bộ.": "Could not read the local voice preview file.",
    "Tệp mẫu giọng đọc rỗng hoặc vượt quá giới hạn dung lượng cho phép.": (
        "Voice preview file is empty or exceeds the maximum allowed size."
    ),
    "Nội dung tệp mẫu giọng đọc không phải tệp âm thanh hợp lệ.": (
        "Voice preview file does not contain valid audio data."
    ),
    "Giọng '{voice_id}' không có trong danh mục của mô hình hiện hành.": (
        "Voice '{voice_id}' is not in the active model's voice catalog."
    ),
    "Bộ đọc cục bộ không tạo được tệp âm thanh mẫu hợp lệ.": (
        "Local voice engine failed to synthesize a valid preview audio file."
    ),
    "Dữ liệu âm thanh mẫu tạo ra không phải định dạng WAV hợp lệ.": (
        "Synthesized preview audio is not valid WAV data."
    ),
    "Danh mục phiên bản dự án bị rỗng hoặc hỏng.": "Project runs catalog is empty or corrupted.",
    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. Hãy tải lại trang để đồng bộ trước khi lưu thay đổi.": (
        "This tab is showing run #{expected_run_number}, but the project is currently on run #{active_run_number}. "
        "Reload the page to sync before saving changes."
    ),
    "Chương không còn tồn tại trong phiên bản hiện hành.": (
        "Chapter no longer exists in the active run."
    ),
    "Không đọc được danh sách phiên bản: {detail}": "Could not read project runs list: {detail}",
    "Số phiên bản phải là số nguyên dương.": "Run number must be a positive integer.",
    "Không thể chuyển phiên bản dự án: {detail}": "Could not switch project run: {detail}",
    "Tham số offset phải là số nguyên không âm.": "Parameter offset must be a non-negative integer.",
    "Nội dung chương đã thay đổi so với trang trước. Hãy tải lại chương từ đầu.": (
        "Chapter content changed since the previous page. Reload the chapter from the beginning."
    ),
    "Chưa rõ": "Unknown",
    "Độc thoại nội tâm": "Inner monologue",
    "Không đọc được kịch bản chương: {detail}": "Could not read chapter script: {detail}",
    "Dữ liệu đang xem thuộc phiên bản #{expected_run_number}, nhưng dự án hiện ở phiên bản #{active_run_number}.": (
        "Viewed data belongs to run #{expected_run_number}, but the project is currently on run #{active_run_number}."
    ),
    "Chương đã chọn không thuộc tập đang xem.": (
        "The selected chapter does not belong to the currently viewed volume."
    ),
    "Không đọc được dữ liệu so sánh bản dịch của chương: {detail}": (
        "Could not read chapter translation comparison data: {detail}"
    ),
    "Không đọc được timeline âm thanh của chương: {detail}": (
        "Could not read chapter audio timeline: {detail}"
    ),
    "Không đọc được timeline âm thanh ghép: {detail}": (
        "Could not read merged audio timeline: {detail}"
    ),
    "Bộ giọng đọc cục bộ chưa sẵn sàng.": "Local voice engine is not ready.",
    "Vai này chưa được gán giọng đọc.": "No voice has been assigned to this role yet.",
    "Giọng đã gán thuộc mô hình bộ đọc khác với mô hình hiện hành.": (
        "The assigned voice belongs to a different TTS model than the current one."
    ),
    "Giọng đã gán không có trong danh mục giọng hiện hành.": (
        "The assigned voice is not in the current voice catalog."
    ),
    "Chưa tìm thấy mẫu giọng OmniVoice trong thư mục giọng cục bộ.": (
        "No OmniVoice voice presets were found in the local voice folder."
    ),
    "Không đọc được cấu hình giọng đọc: {detail}": "Could not read voice configuration: {detail}",
    "Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nạp danh mục giọng.": (
        "A local voice engine installation is in progress. Wait for it to finish before refreshing the voice catalog."
    ),
    "Không nạp được danh mục giọng đọc cục bộ: {detail}": (
        "Could not load the local voice catalog: {detail}"
    ),
    "Thiếu vai đọc cần gán giọng.": "Missing role to assign a voice to.",
    "Chọn một giọng thật từ danh mục trước khi lưu.": (
        "Select a valid voice from the catalog before saving."
    ),
    "Danh sách gán giọng đã thay đổi ở thao tác khác. Hãy tải lại trước khi lưu.": (
        "Voice assignments changed in another action. Reload before saving."
    ),
    "Chưa nạp danh mục giọng đọc cho model hiện tại. Hãy bấm 'Nạp danh mục giọng' trước khi đổi giọng.": (
        "The voice catalog has not been loaded for the current model yet. "
        "Click 'Refresh voice catalog' before changing voices."
    ),
    "Không thể lưu mã giọng không có trong danh mục giọng đang nạp.": (
        "Cannot save a voice ID that is not in the loaded voice catalog."
    ),
    "Giọng đọc này không hỗ trợ ngôn ngữ của bản sách đang chọn.": (
        "This voice does not support the language of the selected edition."
    ),
    "Giọng đọc này không tương thích với ngôn ngữ của bản sách đang chọn.": (
        "This voice is not compatible with the language of the selected edition."
    ),
    "Giọng này không nằm trong danh sách cho phép (whitelist) đã lưu.": (
        "This voice is not in the saved allowed voice list (whitelist)."
    ),
    "Giọng này đã được gán cho vai khác. Bật 'Cho phép dùng chung giọng' nếu muốn dùng chung.": (
        "This voice is already assigned to another role. Enable 'Allow shared voices' to share it."
    ),
    "Chính sách giọng đọc đã thay đổi ở thao tác khác. Hãy tải lại trước khi lưu.": (
        "Voice policy changed in another action. Reload before saving."
    ),
    "Danh sách whitelist giọng đọc không hợp lệ.": "Invalid voice whitelist.",
    "Danh sách giọng phải chứa các mã hợp lệ, không rỗng và không trùng lặp.": (
        "Voice list must contain valid, non-empty, unique voice IDs."
    ),
    "Cần nạp danh mục giọng trước khi lưu danh sách giọng cho phép (whitelist).": (
        "Load the voice catalog before saving an allowed voice list (whitelist)."
    ),
    "Có mã giọng không thuộc danh mục hiện hành trong whitelist.": (
        "The whitelist contains a voice ID that is not in the current voice catalog."
    ),
    "Vai đọc cần nghe thử không hợp lệ.": "Invalid role for voice preview.",
    "Mã ngôn ngữ không hợp lệ.": "Invalid language code.",
    "Không tìm thấy tệp danh mục giọng cục bộ hợp lệ cho bộ đọc {engine}.": (
        "Could not find a valid local voice catalog for {engine}."
    ),
    "Thiếu tên bộ đọc TTS ('vieneu', 'omnivoice' hoặc 'kokoro').": (
        "Choose a voice engine ('vieneu', 'omnivoice' or 'kokoro')."
    ),
    "Thiếu tên bộ đọc TTS ('vieneu', 'omnivoice', 'kokoro', 'espeak' hoặc 'supertonic').": (
        "Choose a voice engine ('vieneu', 'omnivoice', 'kokoro', 'espeak', or 'supertonic')."
    ),
    "Thiếu mã giọng đọc cần nghe thử.": "Choose a voice to preview.",
    "Mã giọng đọc không hợp lệ.": "Invalid voice ID.",
    "Giọng đọc không tồn tại trong danh mục cục bộ của bộ đọc này.": (
        "This voice is no longer in this engine's local catalog."
    ),
    "Tab này đang hiển thị phiên bản #{expected_run_number}, nhưng dự án hiện đang ở phiên bản #{active_run_number}. Hãy tải lại trang để đồng bộ trước khi nghe thử.": (
        "This tab is showing run #{expected_run_number}, but the project is currently on run #{active_run_number}. "
        "Reload the page to sync before previewing."
    ),
    "Bộ giọng đọc cục bộ chưa sẵn sàng để nghe thử: {detail}": (
        "Local voice engine is not ready for preview: {detail}"
    ),
    "Đang cài đặt bộ đọc cục bộ. Hãy đợi cài đặt hoàn tất trước khi nghe thử giọng.": (
        "A local voice engine installation is in progress. Wait for it to finish before previewing voices."
    ),
    "Danh sách gán giọng đã thay đổi. Đang đồng bộ lại trước khi nghe thử.": (
        "Voice assignments have changed. Syncing before previewing."
    ),
    "Vai đọc này không thuộc phạm vi tập hiện tại.": (
        "This role is not part of the current volume scope."
    ),
    "Vai này chưa được gán giọng đọc. Hãy chọn giọng trước khi nghe thử.": (
        "No voice is assigned to this role yet. Choose a voice before previewing."
    ),
    "Giọng đã gán thuộc mô hình bộ đọc khác với mô hình cục bộ hiện tại. Hãy chọn lại giọng trước khi nghe thử.": (
        "The assigned voice belongs to a different TTS model than the active local model. "
        "Select a new voice before previewing."
    ),
    "Giọng của vai này đã thay đổi so với giao diện đang hiển thị. Hãy thử lại sau khi danh sách cập nhật.": (
        "This role's voice changed since it was displayed. Try again after the list refreshes."
    ),
    "Giọng đã gán không tồn tại trong danh mục giọng đọc hiện hành. Hãy chọn lại giọng khác.": (
        "The assigned voice does not exist in the current voice catalog. Choose another voice."
    ),
    "Giọng đã gán không còn hỗ trợ ngôn ngữ của bản sách này.": (
        "The assigned voice no longer supports the language of this edition."
    ),
    "Không tìm thấy mẫu giọng OmniVoice đã gán trong thư mục giọng cục bộ.": (
        "The assigned OmniVoice voice preset was not found in the local voice folder."
    ),
    "Không thể chuẩn bị nghe thử giọng đọc: {detail}": "Could not prepare voice preview: {detail}",
    "Đang có tác vụ tạo audio cục bộ chạy nền. Vui lòng đợi hoàn tất hoặc tạm dừng rồi thử nghe mẫu lại.": (
        "Local audio synthesis is running in the background. "
        "Wait for it to finish or pause it before previewing voices."
    ),
    "Đang tạo mẫu giọng đọc khác trên máy. Vui lòng đợi giây lát rồi thử lại.": (
        "Another voice preview is currently being synthesized locally. Wait a moment and try again."
    ),
    "Bộ đọc cục bộ phản hồi quá chậm khi tạo mẫu nghe thử. Bạn có thể bấm Thử lại.": (
        "The local voice engine took too long to generate the preview sample. You can try again."
    ),
    "Giọng hoặc ngôn ngữ hiện tại không hỗ trợ nghe thử trực tiếp: {detail}": (
        "The current voice or language does not support direct preview: {detail}"
    ),
    "Không thể tạo mẫu nghe thử cục bộ: {detail}": (
        "Could not synthesize local voice preview: {detail}"
    ),
    "Dữ liệu âm thanh nghe thử không hợp lệ hoặc vượt quá giới hạn dung lượng.": (
        "Voice preview audio is invalid or exceeds the size limit."
    ),
    "Bộ đọc cục bộ trả về định dạng âm thanh mẫu không hợp lệ.": (
        "The local voice engine returned an invalid preview audio format."
    ),
    "Mẫu nghe thử không tồn tại hoặc đã hết hạn. Hãy bấm Nghe thử lại.": (
        "Voice preview sample does not exist or has expired. Click Preview again."
    ),
    "Mẫu nghe thử không khả dụng.": "Voice preview sample is unavailable.",
    "Tên dự án đã thay đổi ở thao tác khác. Hãy tải lại danh sách dự án trước khi đổi tên.": (
        "Project title changed in another action. Reload the project list before renaming."
    ),
    "Không thể lưu tên dự án: {detail}": "Could not save project title: {detail}",
    "Mã tập (volume_id) phải là số nguyên dương.": "Volume ID (volume_id) must be a positive integer.",
    "Trạng thái chọn chương (included) phải là boolean (true hoặc false).": (
        "Chapter inclusion flag (included) must be a boolean (true or false)."
    ),
    "Không thể cập nhật trạng thái chương: {detail}": "Could not update chapter status: {detail}",
    "Thiếu vai hoặc mã giọng hợp lệ.": "Missing valid role or voice ID.",
    "Trạng thái khóa giọng (locked) phải là boolean.": "Voice lock flag (locked) must be a boolean.",
    "Thiếu vai đọc cần nghe thử.": "Missing role for voice preview.",
    "Mã giọng kỳ vọng (expected_voice_id) không hợp lệ.": (
        "Invalid expected voice ID (expected_voice_id)."
    ),
    "Tham số chính sách giọng phải là boolean.": "Voice policy flags must be booleans.",
    "Danh sách voice_ids không hợp lệ.": "Invalid voice_ids list.",
    "Không cho phép chỉ định đường dẫn thư mục tuỳ ý từ trình duyệt.": (
        "Specifying an arbitrary folder path from the browser is not allowed."
    ),
    "Tên dự án (title) phải là chuỗi văn bản hợp lệ.": (
        "Project title (title) must be a valid text string."
    ),
    "Tên dự án kỳ vọng (expected_title) không hợp lệ.": (
        "Invalid expected project title (expected_title)."
    ),

    # --- OmniVoice grouped preset upload & validation ---
    "Bình thường (neutral)": "Neutral",
    "Vui vẻ (happy)": "Happy",
    "Buồn bã (sad)": "Sad",
    "Tức giận (angry)": "Angry",
    "Tên giọng OmniVoice không được để trống.": "OmniVoice voice name must not be empty.",
    "Tên giọng OmniVoice phải có từ 1 đến 80 ký tự.": (
        "OmniVoice voice name must be between 1 and 80 characters."
    ),
    "Tên giọng OmniVoice không được chứa ký tự điều khiển hoặc xuống dòng.": (
        "OmniVoice voice name must not contain control characters or line breaks."
    ),
    "Tên giọng OmniVoice không được bắt đầu hoặc kết thúc bằng dấu chấm.": (
        "OmniVoice voice name must not start or end with a period."
    ),
    'Tên giọng OmniVoice không được chứa ký tự đường dẫn hoặc ký tự cấm (<>:"/\\|?*).': (
        'OmniVoice voice name must not contain path separators or forbidden characters (<>:"/\\|?*).'
    ),
    "Tên giọng OmniVoice '{name}' trùng với tên hệ thống dành riêng của Windows.": (
        "OmniVoice voice name '{name}' conflicts with a Windows reserved device name."
    ),
    "Tên giọng OmniVoice không hợp lệ.": "Invalid OmniVoice voice name.",
    "Thư mục giọng OmniVoice đang bận xử lý yêu cầu khác. Hãy thử lại sau giây lát.": (
        "The OmniVoice voice folder is busy processing another request. Please try again shortly."
    ),
    "Yêu cầu tải giọng OmniVoice phải dùng định dạng multipart/form-data.": (
        "OmniVoice voice upload must use multipart/form-data."
    ),
    "Yêu cầu chứa quá nhiều trường tải lên.": "Upload request contains too many form fields.",
    "Thiếu tên trường trong dữ liệu multipart.": "Missing field name in multipart form data.",
    "Trường tải lên không được hỗ trợ: '{field}'.": "Unsupported upload field: '{field}'.",
    "Trường '{field}' bị gửi trùng lặp.": "Duplicate upload field: '{field}'.",
    "Không đọc được nội dung trường '{field}'.": "Could not read content of field '{field}'.",
    "Trường tên giọng (name) phải là văn bản, không phải tệp.": (
        "Voice name field ('name') must be text, not a file."
    ),
    "Tên giọng OmniVoice không phải văn bản UTF-8 hợp lệ.": (
        "OmniVoice voice name must be valid UTF-8 text."
    ),
    "Mẫu cảm xúc {emotion} vượt quá giới hạn {limit_mb} MB cho mỗi tệp.": (
        "Audio sample for {emotion} exceeds the {limit_mb} MB per-file limit."
    ),
    "Tệp âm thanh mẫu cho cảm xúc {emotion} bị rỗng.": (
        "Audio sample file for {emotion} is empty."
    ),
    "Thiếu đủ 4 tệp mẫu cảm xúc bắt buộc: {missing}.": (
        "Missing required emotion audio samples: {missing}."
    ),
    "Thiếu tệp âm thanh mẫu bắt buộc cho cảm xúc {emotion}.": (
        "Missing required audio sample for {emotion}."
    ),
    "Số tệp mẫu cảm xúc {emotion} vượt quá giới hạn tối đa ({max_count} tệp).": (
        "Too many audio samples for {emotion} (maximum {max_count} files)."
    ),
    "Trường '{field}' phải là văn bản, không phải tệp.": (
        "Field '{field}' must be text, not a file."
    ),
    "Trường '{field}' vượt quá độ dài cho phép.": (
        "Field '{field}' exceeds the maximum allowed length."
    ),
    "Trường '{field}' không phải văn bản UTF-8 hợp lệ.": (
        "Field '{field}' must be valid UTF-8 text."
    ),
    "Thiếu mã phiên bản giọng OmniVoice (revision). Hãy tải lại rồi thử lại.": (
        "Missing OmniVoice voice revision ('revision'). Please reload and try again."
    ),
    "Mã phiên bản giọng OmniVoice (revision) không hợp lệ.": (
        "Invalid OmniVoice voice revision ('revision')."
    ),
    "Trường xóa cảm xúc (remove) không hợp lệ.": (
        "Invalid emotion removal list ('remove')."
    ),
    "Không thể xóa mẫu cảm xúc Bình thường (neutral) bắt buộc.": (
        "Cannot remove the required Neutral audio sample."
    ),
    "Không thể vừa tải lên vừa xóa cùng một cảm xúc ({emotion}).": (
        "Cannot both upload and remove the same emotion ({emotion})."
    ),
    "Trường chọn mẫu chuẩn chính (primary_neutral) phải là số nguyên dương (tính từ 1).": (
        "Primary neutral selector ('primary_neutral') must be a 1-based positive integer."
    ),
    "Không thể dùng primary_neutral khi đang thay thế danh sách mẫu Bình thường (neutral).": (
        "Cannot specify primary_neutral while replacing the Neutral audio samples."
    ),
    "Chỉ số mẫu chuẩn chính (primary_neutral) vượt quá số lượng mẫu hiện có.": (
        "Primary neutral index ('primary_neutral') is out of range for the existing samples."
    ),
    "Không tìm thấy giọng OmniVoice trong thư viện.": (
        "OmniVoice voice not found in the local library."
    ),
    "Giọng OmniVoice đã thay đổi ở thao tác khác. Hãy tải lại trước khi lưu hoặc xóa.": (
        "This OmniVoice voice was modified by another action. Reload before saving or deleting."
    ),
    "Không thể xóa giọng OmniVoice vì đang được sử dụng trong dự án: {projects}. Hãy đổi giọng hoặc gỡ khỏi danh sách cho phép trước.": (
        "Cannot delete this OmniVoice voice because it is referenced by project(s): {projects}. "
        "Reassign or remove it from voice whitelists first."
    ),
    "Không thể xóa giọng OmniVoice vì không thể xác minh toàn bộ dự án đang dùng giọng này. Hãy kiểm tra lại thư viện rồi thử lại.": (
        "Cannot delete this OmniVoice voice because not all local projects could be verified safely. "
        "Check your library and try again."
    ),
    "Không thể chỉnh sửa hoặc xóa giọng OmniVoice khi đang có tác vụ nền sử dụng OmniVoice. Hãy tạm dừng hoặc đợi tác vụ hoàn tất trước.": (
        "Cannot edit or delete an OmniVoice voice while a background OmniVoice job is running. "
        "Pause or wait for the job to finish first."
    ),
    "Không thể đọc thông tin giọng OmniVoice từ thư viện cục bộ.": (
        "Could not read the OmniVoice voice preset from the local library."
    ),
    "Không thể xóa bộ giọng OmniVoice khỏi thư viện cục bộ.": (
        "Could not delete the OmniVoice voice preset from the local library."
    ),
    "Tệp WAV cho cảm xúc {emotion} bị nén hoặc không hợp lệ.": (
        "WAV file for {emotion} is compressed or invalid."
    ),
    "Mẫu cảm xúc {emotion} phải là âm thanh mono hoặc stereo (tối đa 2 kênh).": (
        "Audio sample for {emotion} must be mono or stereo (at most 2 channels)."
    ),
    "Tệp âm thanh cho cảm xúc {emotion} có độ sâu bit PCM không được hỗ trợ.": (
        "Audio file for {emotion} has an unsupported PCM bit depth."
    ),
    "Mẫu cảm xúc {emotion} phải có tần số lấy mẫu không vượt quá 96 kHz.": (
        "Audio sample for {emotion} must have a sample rate of at most 96 kHz."
    ),
    "Tệp âm thanh cho cảm xúc {emotion} bị hỏng hoặc bị cắt cụt dữ liệu.": (
        "Audio file for {emotion} is corrupted or truncated."
    ),
    "Mẫu cảm xúc {emotion} phải có thời lượng từ 1 đến 20 giây.": (
        "Audio sample for {emotion} must be between 1 and 20 seconds long."
    ),
    "Tệp âm thanh cho cảm xúc {emotion} bị hỏng hoặc không khớp thông số header.": (
        "Audio file for {emotion} is corrupted or does not match its header."
    ),
    "Không giải mã được tệp âm thanh WAV cho cảm xúc {emotion}.": (
        "Could not decode WAV audio file for {emotion}."
    ),
    "Cần cài FFmpeg trên máy để nhập tệp {fmt} cho cảm xúc {emotion}, hoặc hãy tải tệp WAV chuẩn.": (
        "Local FFmpeg is required to import {fmt} audio for {emotion}, or upload a standard WAV file."
    ),
    "Định dạng âm thanh cho cảm xúc {emotion} không được hỗ trợ. Hãy dùng WAV, MP3, M4A, FLAC hoặc OGG.": (
        "Unsupported audio format for {emotion}. Please use WAV, MP3, M4A, FLAC, or OGG."
    ),
    "Giải mã tệp âm thanh cho cảm xúc {emotion} vượt quá thời gian cho phép.": (
        "Decoding audio file for {emotion} timed out."
    ),
    "Không thể giải mã tệp âm thanh cho cảm xúc {emotion}.": (
        "Could not decode audio file for {emotion}."
    ),
    "Tệp âm thanh cho cảm xúc {emotion} bị hỏng hoặc không giải mã được.": (
        "Audio file for {emotion} is corrupted or could not be decoded."
    ),
    "Tệp âm thanh cho cảm xúc {emotion} vượt quá giới hạn giải mã hoặc thông số không hợp lệ.": (
        "Audio file for {emotion} exceeds decoding limits or has invalid parameters."
    ),
    "Giọng OmniVoice '{name}' đã tồn tại trong thư viện. Hãy đặt tên khác.": (
        "OmniVoice voice '{name}' already exists in the library. Please choose a different name."
    ),
    "Dữ liệu giọng OmniVoice không hợp lệ.": "Invalid OmniVoice voice data.",
    "Danh sách ngôn ngữ hỗ trợ (supported_languages) không hợp lệ: phải là mảng JSON không rỗng gồm các mã ngôn ngữ được hỗ trợ.": (
        "Invalid supported_languages: must be a non-empty JSON array of supported language codes."
    ),
    "Không thể lưu bộ giọng OmniVoice vào thư viện cục bộ.": (
        "Could not save the OmniVoice voice preset to the local library."
    ),

    # --- M4B audiobook export ---
    "Yêu cầu xuất M4B phải dùng định dạng multipart/form-data.": (
        "M4B export requests must use multipart/form-data."
    ),
    "Ảnh bìa vượt quá giới hạn tối đa {limit_mb} MB.": (
        "Cover image exceeds the {limit_mb} MB limit."
    ),
    "Tệp ảnh bìa bị rỗng.": "Cover image file is empty.",
    "Ảnh bìa phải là tệp PNG hoặc JPEG hợp lệ.": (
        "Cover image must be a valid PNG or JPEG file."
    ),
    "Ảnh bìa tải lên không hợp lệ hoặc không thể đọc được.": (
        "Uploaded cover image is invalid or unreadable."
    ),
    "Ảnh bìa tải lên không hợp lệ hoặc bị hỏng.": (
        "Uploaded cover image is invalid or corrupted."
    ),
    "Trường '{field}' chứa ký tự điều khiển hoặc vượt quá {max_chars} ký tự.": (
        "Field '{field}' contains control characters or exceeds {max_chars} characters."
    ),
    "Chưa có chương hợp lệ nào trong tệp MP3 gộp hiện hành.": (
        "No valid chapters were found in the current merged MP3."
    ),
    "Dữ liệu chương trong tệp MP3 gộp không khớp với danh sách chương hiện hành.": (
        "Chapter metadata in the merged MP3 does not match the current chapter list."
    ),
    "Chương {chapter_id}": "Chapter {chapter_id}",
    "Không thể dựng mục lục chương chính xác cho M4B vì tệp MP3 riêng của chương {chapter_id} không còn trên đĩa. Hãy tạo lại MP3 chương hoặc ghép lại âm thanh trước khi xuất M4B.": (
        "Cannot build accurate M4B chapter boundaries because the per-chapter MP3 for chapter {chapter_id} "
        "is no longer on disk. Regenerate chapter MP3s or re-merge audio before exporting M4B."
    ),
    "Quá trình đo thời lượng chương {chapter_id} bằng FFprobe vượt quá thời gian chờ.": (
        "Measuring chapter {chapter_id} duration with FFprobe timed out."
    ),
    "Không tìm thấy công cụ FFprobe đi kèm FFmpeg để đọc mốc thời gian chương.": (
        "FFprobe (bundled with FFmpeg) was not found to read chapter timestamps."
    ),
    "Không tìm thấy FFmpeg trong PATH. Hãy cài đặt FFmpeg rồi thử lại.": (
        "FFmpeg was not found in PATH. Install FFmpeg and try again."
    ),
    "Không đọc được thời lượng MP3 của chương {chapter_id} để dựng mục lục M4B: {detail}": (
        "Could not read MP3 duration for chapter {chapter_id} to build M4B chapters: {detail}"
    ),
    "Thời lượng MP3 của chương {chapter_id} không hợp lệ để dựng mục lục M4B.": (
        "Invalid MP3 duration for chapter {chapter_id} while building M4B chapters."
    ),
    "Máy chủ cục bộ đang tắt, không thể tạo tệp M4B.": (
        "Local server is shutting down; cannot generate M4B file."
    ),
    "Liên kết tải tệp M4B không tồn tại hoặc đã hết hạn.": (
        "M4B download link does not exist or has expired."
    ),
    "Tệp M4B không hợp lệ hoặc không an toàn.": "M4B file is invalid or unsafe.",
    "Tệp M4B không còn hợp lệ.": "M4B file is no longer valid.",
    "Quá trình xuất tệp M4B vượt quá thời gian chờ. Hãy thử lại hoặc xuất từng tập riêng lẻ.": (
        "M4B export timed out. Please retry or export individual volumes."
    ),
    "Dữ liệu xuất M4B không hợp lệ: {detail}": "Invalid M4B export parameters: {detail}",
    "Không thể xuất tệp M4B: {detail}": "Failed to export M4B: {detail}",
    "Tệp M4B đầu ra không hợp lệ sau khi xuất.": "Generated M4B output file is invalid.",
    "Tệp M4B đầu ra bị rỗng sau khi xuất.": "Generated M4B output file is empty.",
}


def t(source: str, /, *, locale: Locale | None = None, **params: Any) -> str:
    """Translate a canonical Vietnamese template into the active (or explicit) locale."""
    loc = current_locale() if locale is None else normalize_locale(locale)
    template = source
    if loc == "en":
        entry = _EN_CATALOG.get(source)
        if isinstance(entry, dict):
            count_val = params.get("count")
            is_one = isinstance(count_val, (int, float)) and not isinstance(count_val, bool) and abs(count_val) == 1
            template = entry["one"] if is_one and "one" in entry else entry.get("other", source)
        elif isinstance(entry, str):
            template = entry
    if not params:
        return template
    return template.format(**params)


# ---------------------------------------------------------------------------
# Domain-specific producer-bound tables & localizers
# ---------------------------------------------------------------------------

_PHASE_LABELS: dict[Locale, dict[str, str]] = {
    "vi": {
        "analyze": "1. Phân tích",
        "translate": "2. Dịch",
        "assign_voices": "3. Gán giọng",
        "synthesize_audio": "4. Tạo audio",
        "merge_export": "5. Ghép audio",
    },
    "en": {
        "analyze": "1. Analyze",
        "translate": "2. Translate",
        "assign_voices": "3. Assign voices",
        "synthesize_audio": "4. Synthesize audio",
        "merge_export": "5. Merge audio",
    },
}


def phase_label(phase_id: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _PHASE_LABELS[loc].get(phase_id, _PHASE_LABELS["vi"].get(phase_id, phase_id))


_SYSTEM_ROLE_LABELS: dict[Locale, dict[str, str]] = {
    "vi": {
        "narrator": "Người kể chuyện",
        "crowd": "Đám đông",
        "extra_male": "Vai phụ nam",
        "extra_female": "Vai phụ nữ",
    },
    "en": {
        "narrator": "Narrator",
        "crowd": "Crowd",
        "extra_male": "Male extra",
        "extra_female": "Female extra",
    },
}


def system_role_label(role_key: str, *, locale: Locale | None = None) -> str:
    """Return localized display label for a proven system role key (never for user characters)."""
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _SYSTEM_ROLE_LABELS[loc].get(role_key, _SYSTEM_ROLE_LABELS["vi"].get(role_key, role_key))


_LANGUAGE_LABELS: dict[Locale, dict[str, str]] = {
    "vi": {
        "vi": "Tiếng Việt",
        "en": "Tiếng Anh",
        "zh": "Tiếng Trung",
        "ja": "Tiếng Nhật",
        "ko": "Tiếng Hàn",
        "fr": "Tiếng Pháp",
        "de": "Tiếng Đức",
        "es": "Tiếng Tây Ban Nha",
        "it": "Tiếng Ý",
        "pt": "Tiếng Bồ Đào Nha",
        "ru": "Tiếng Nga",
        "hi": "Tiếng Hindi",
        "th": "Tiếng Thái",
        "id": "Tiếng Indonesia",
        "ar": "Tiếng Ả Rập",
        "uk": "Tiếng Ukraina",
        "pl": "Tiếng Ba Lan",
        "nl": "Tiếng Hà Lan",
        "tr": "Tiếng Thổ Nhĩ Kỳ",
        "sv": "Tiếng Thụy Điển",
    },
    "en": {
        "vi": "Vietnamese",
        "en": "English",
        "zh": "Chinese",
        "ja": "Japanese",
        "ko": "Korean",
        "fr": "French",
        "de": "German",
        "es": "Spanish",
        "it": "Italian",
        "pt": "Portuguese",
        "ru": "Russian",
        "hi": "Hindi",
        "th": "Thai",
        "id": "Indonesian",
        "ar": "Arabic",
        "uk": "Ukrainian",
        "pl": "Polish",
        "nl": "Dutch",
        "tr": "Turkish",
        "sv": "Swedish",
    },
}


def language_label(
    code: str,
    *,
    locale: Locale | None = None,
    default_if_empty: str | None = "vi",
) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    cleaned = code.strip()
    if not cleaned:
        if not default_if_empty:
            return ""
        return _LANGUAGE_LABELS[loc].get(default_if_empty, default_if_empty)
    normalized = cleaned.replace("_", "-").lower()
    base = normalized.split("-", 1)[0]
    primary = primary_language_code(normalized)
    table = _LANGUAGE_LABELS[loc]
    return table.get(normalized, table.get(base, table.get(primary, cleaned)))


_TTS_GUIDANCE: dict[Locale, dict[str, str]] = {
    "vi": {
        "vieneu": (
            "Chuẩn bị môi trường Python đã cài vieneu, thư mục snapshot VieNeu "
            "và bộ nhớ đệm Hugging Face chứa snapshot đó."
        ),
        "omnivoice": (
            "Chuẩn bị môi trường Python đã cài omnivoice và PyTorch; thư mục mô hình "
            "OmniVoice phải có audio_tokenizer. Không cần bộ nhớ đệm VieNeu."
        ),
        "kokoro": (
            "Chuẩn bị môi trường Python đã cài sherpa-onnx và bộ mô hình Kokoro ONNX "
            "có dữ liệu phát âm cho ngôn ngữ cần đọc."
        ),
        "espeak": (
            "Chuẩn bị thư mục eSpeak NG chứa tệp espeak-ng và dữ liệu espeak-ng-data "
            "(chạy CPU ngoại tuyến đa ngôn ngữ cho tiếng Anh, tiếng Trung, tiếng Nhật, tiếng Hàn, "
            "tiếng Pháp, tiếng Đức, tiếng Tây Ban Nha, tiếng Ý, tiếng Bồ Đào Nha, tiếng Nga, "
            "tiếng Hindi, tiếng Thái và tiếng Indonesia; không cần bộ nhớ đệm VieNeu)."
        ),
        "supertonic": (
            "Chọn Supertonic 3 để đọc tiếng Anh trên CPU với 10 giọng gốc F1–F5 và M1–M5. "
            "Khi phát hành, hãy ghi rõ bản thu sử dụng giọng tổng hợp."
        ),
    },
    "en": {
        "vieneu": (
            "Prepare a Python environment with vieneu installed, the VieNeu snapshot folder, "
            "and the Hugging Face cache folder containing that snapshot."
        ),
        "omnivoice": (
            "Prepare a Python environment with omnivoice and PyTorch installed; the OmniVoice "
            "model folder must include audio_tokenizer. No VieNeu cache is needed."
        ),
        "kokoro": (
            "Prepare a Python environment with sherpa-onnx installed and a Kokoro ONNX model "
            "bundle with pronunciation data for the target language."
        ),
        "espeak": (
            "Prepare an eSpeak NG folder containing the espeak-ng executable and espeak-ng-data "
            "(CPU-only offline multilingual synthesis for English, Mandarin, Japanese, Korean, "
            "French, German, Spanish, Italian, Portuguese, Russian, Hindi, Thai, and Indonesian; "
            "no VieNeu cache is needed)."
        ),
        "supertonic": (
            "Use Supertonic 3 for offline English narration on CPU with its ten stock F1–F5 and M1–M5 voices. "
            "When publishing, disclose that the narration is machine-generated."
        ),
    },
}


def tts_engine_guidance(*, locale: Locale | None = None) -> dict[str, str]:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return dict(_TTS_GUIDANCE[loc])


_CONSENT_NOTICES: dict[Locale, tuple[str, str, str]] = {
    "vi": (
        (
            "Văn bản các chương đã chọn sẽ được gửi tới máy chủ AI ở các bước có dùng AI "
            "(1. Phân tích, 2. Dịch và tuỳ chọn 3. Gán giọng bằng AI; bộ nhiều tập có kèm danh bạ nhân vật và tóm tắt tập trước). "
            "Các bước 4. Tạo audio và 5. Ghép audio chạy hoàn toàn cục bộ trên máy, không gửi tệp âm thanh ra ngoài."
        ),
        (
            "Lần phân tích đầu tiên cho chương trong tập này cần chạy rà soát toàn tập (volume prescan), "
            "do đó văn bản của cả tập sẽ được gửi tới máy chủ AI để nhận diện nhân vật và ngôi kể thống nhất."
        ),
        "Các yêu cầu gửi tới máy chủ AI có thể phát sinh chi phí theo biểu giá nhà cung cấp của bạn.",
    ),
    "en": (
        (
            "Selected chapter text will be sent to the AI server during AI-powered steps "
            "(1. Analyze, 2. Translate, and optional AI mode in 3. Assign voices; multi-volume series also include the character registry and prior volume summaries). "
            "Steps 4. Synthesize audio and 5. Merge audio run entirely locally on your machine and never upload audio files."
        ),
        (
            "The first analysis of a chapter in this volume requires a full-volume prescan, "
            "so the entire volume's text will be sent to the AI server to identify characters and narrative POV consistently."
        ),
        "Requests sent to the AI server may incur charges according to your provider's pricing.",
    ),
}


def consent_notices(*, locale: Locale | None = None) -> tuple[str, str, str]:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _CONSENT_NOTICES[loc]


_TTS_STAGE_VI: dict[str, str] = {
    "checking_runtime": "Đang kiểm tra môi trường Python của bộ đọc…",
    "installing_runtime": "Đang tạo và cài đặt môi trường Python riêng cho bộ đọc…",
    "downloading": "Đang tải tệp mô hình bộ đọc cục bộ…",
    "extracting": "Đang giải nén gói mô hình bộ đọc…",
    "validating": "Đang kiểm tra bộ đọc ở chế độ ngoại tuyến…",
    "publishing": "Đang hoàn tất lưu mô hình cục bộ…",
    "complete": "Đã hoàn tất cài đặt bộ đọc.",
}


def tts_install_stage_entry(raw_message: str, engine: str) -> LocalizedText | RawTtsInstallMessage:
    """Convert an installer progress callback string into a deferred localizable entry."""
    cleaned = raw_message.strip()
    if not cleaned:
        return LocalizedText.make("Đang cài đặt bộ đọc {engine}…", engine=engine)
    stage_vi = _TTS_STAGE_VI.get(cleaned)
    if stage_vi is not None:
        return LocalizedText(stage_vi)
    return RawTtsInstallMessage(cleaned)


# ---------------------------------------------------------------------------
# Readiness localization (producer-bound to pipeline/readiness.py)
# ---------------------------------------------------------------------------

_READINESS_STATE_LABELS: dict[Locale, dict[str, str]] = {
    "vi": {
        "missing": "Còn thiếu",
        "configured": "Đã tìm thấy cấu hình",
        "verified": "Đã kiểm tra hoạt động",
    },
    "en": {
        "missing": "Missing",
        "configured": "Configured",
        "verified": "Verified",
    },
}

_READINESS_COMPONENT_NAMES: dict[Locale, dict[str, str]] = {
    "vi": {
        "ai": "Kết nối AI",
        "tts": "Bộ giọng tiếng Việt",
        "ffmpeg": "FFmpeg (MP3)",
    },
    "en": {
        "ai": "AI connection",
        "tts": "Vietnamese voice engine",
        "ffmpeg": "FFmpeg (MP3)",
    },
}

_READINESS_SECTIONS: dict[Locale, dict[str, str]] = {
    "vi": {
        "Kết nối AI": "Kết nối AI",
        "Giọng đọc offline": "Giọng đọc offline",
    },
    "en": {
        "Kết nối AI": "AI connection",
        "Giọng đọc offline": "Offline voices",
    },
}

_READINESS_TTS_MISSING_PARTS_EN: dict[str, str] = {
    "Python của bộ đọc": "TTS Python runtime",
    "thư mục mô hình": "model folder",
    "bộ nhớ đệm VieNeu": "VieNeu cache",
}

_BUNDLE_MISSING_PARTS_EN: dict[str, str] = {
    "Python của bộ đọc (vieneu)": "TTS Python runtime (vieneu)",
    "Python của bộ đọc (omnivoice)": "TTS Python runtime (omnivoice)",
    "Python của bộ đọc (kokoro)": "TTS Python runtime (kokoro)",
    "thư mục mô hình VieNeu": "VieNeu model folder",
    "bộ nhớ đệm VieNeu": "VieNeu cache",
    "thư mục mô hình OmniVoice": "OmniVoice model folder",
    "thư mục mô hình Kokoro": "Kokoro model folder",
}

_READINESS_EXACT_EN: dict[str, str] = {
    "Chưa có địa chỉ máy chủ hoặc tên mô hình AI.": "AI server URL or model name is not configured.",
    "Mở Cài đặt → Kết nối AI để nhập thông tin và bấm Thử kết nối.": (
        "Open Settings → AI connection to enter details and click Test connection."
    ),
    "Mở Cài đặt → Kết nối AI → Thử kết nối để xác nhận.": (
        "Open Settings → AI connection → Test connection to verify."
    ),
    "Mở Cài đặt → Giọng đọc offline để chọn thư mục bộ giọng đã chuẩn bị.": (
        "Open Settings → Offline voices to select your prepared voice bundle folder."
    ),
    "Bấm Kiểm tra bộ đọc trong Cài đặt để thử đọc mẫu.": (
        "Click Test voice engine in Settings to synthesize a sample."
    ),
    "Chưa tìm thấy FFmpeg trong PATH để xuất tệp MP3.": (
        "FFmpeg was not found in PATH for MP3 export."
    ),
    "Cài FFmpeg có bộ mã hóa libmp3lame (ví dụ: winget install Gyan.FFmpeg) rồi kiểm tra lại.": (
        "Install FFmpeg with the libmp3lame encoder (e.g. winget install Gyan.FFmpeg) and test again."
    ),
    "Tìm thấy FFmpeg nhưng thiếu bộ mã hóa MP3 (libmp3lame).": (
        "FFmpeg was found, but it lacks the MP3 encoder (libmp3lame)."
    ),
    "Cài bản FFmpeg đầy đủ có libmp3lame rồi bấm Kiểm tra FFmpeg.": (
        "Install a full FFmpeg build with libmp3lame and click Test FFmpeg."
    ),
    "FFmpeg có bộ mã hóa MP3 (libmp3lame) đã kiểm tra hoạt động.": (
        "FFmpeg with MP3 encoder (libmp3lame) verified."
    ),
    "Đã tìm thấy FFmpeg trong PATH; chưa kiểm tra bộ mã hóa libmp3lame.": (
        "FFmpeg found in PATH; libmp3lame encoder not yet verified."
    ),
    "Mở Cài đặt → Giọng đọc offline → Kiểm tra FFmpeg để xác nhận.": (
        "Open Settings → Offline voices → Test FFmpeg to verify."
    ),
    "Mở Cài đặt → Giọng đọc offline để thiết lập bộ giọng cho ngôn ngữ này.": (
        "Open Settings → Offline voices to configure a voice engine for this language."
    ),
    "Mở Cài đặt → Giọng đọc offline để cài đặt hoặc chọn thư mục bộ giọng.": (
        "Open Settings → Offline voices to install or select a voice bundle folder."
    ),
    "Mở Cài đặt → Giọng đọc offline để thêm giọng mẫu cho ngôn ngữ này hoặc chọn bộ đọc phù hợp.": (
        "Open Settings → Offline voices to add voice presets for this language or choose a compatible voice engine."
    ),
    "Mở Cài đặt → Giọng đọc offline để cài đặt lại eSpeak NG hoặc chọn bộ đọc phù hợp.": (
        "Open Settings → Offline voices to reinstall eSpeak NG or choose a compatible voice engine."
    ),
}

_AI_VERIFIED_RE = re.compile(r"^Đã kiểm tra hoạt động \((.+)\)\.$")
_AI_CONFIGURED_RE = re.compile(r"^Đã tìm thấy cấu hình \((.+)\); chưa kiểm tra kết nối\.$")
_TTS_MISSING_LIST_RE = re.compile(r"^Chưa tìm thấy (.+)\.$")
_TTS_INVALID_RE = re.compile(r"^Cấu hình bộ giọng (\S+) chưa hợp lệ\.$")
_TTS_VERIFIED_RE = re.compile(r"^Bộ giọng (\S+) đã kiểm tra hoạt động\.$")
_TTS_CONFIGURED_RE = re.compile(r"^Đã tìm thấy cấu hình bộ giọng (\S+) \((tự nhận diện trên máy|đã lưu)\); chưa thử đọc\.$")
_TTS_EDITION_MISSING_RE = re.compile(
    r"^Cần cài đặt hoặc cấu hình bộ giọng (\S+) cho ngôn ngữ '([^']+)' \(chưa tìm thấy (.+)\)\.$"
)
_TTS_EDITION_UNSUPPORTED_RE = re.compile(
    r"^Bộ giọng (\S+) không hỗ trợ ngôn ngữ '([^']+)'\. Hãy cài đặt hoặc cấu hình bộ giọng phù hợp cho ngôn ngữ này\.$"
)
_TTS_OMNI_NO_PRESETS_RE = re.compile(
    r"^Mô hình OmniVoice đã có trên máy, nhưng chưa có giọng mẫu cho ngôn ngữ '([^']+)'\.$"
)
_TTS_ESPEAK_MISSING_LANG_RE = re.compile(
    r"^Bộ giọng eSpeak NG hiện thiếu dữ liệu giọng cho ngôn ngữ '([^']+)'\.$"
)
_TTS_ENGINE_NO_LANG_VOICES_RE = re.compile(
    r"^Bộ giọng (\S+) hiện chưa có giọng đọc cho ngôn ngữ '([^']+)'\.$"
)


def readiness_state_label(state: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _READINESS_STATE_LABELS[loc].get(state, _READINESS_STATE_LABELS["vi"].get(state, state))


def readiness_component_name(key: str, fallback: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _READINESS_COMPONENT_NAMES[loc].get(key, fallback)


def readiness_section_label(section: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    return _READINESS_SECTIONS[loc].get(section, section)


def localize_bundle_missing_part(part: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi":
        return part
    return _BUNDLE_MISSING_PARTS_EN.get(part, part)


def localize_readiness_detail(text: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not text:
        return text
    exact = _READINESS_EXACT_EN.get(text)
    if exact is not None:
        return exact
    match = _AI_VERIFIED_RE.fullmatch(text)
    if match is not None:
        return f"Verified ({match.group(1)})."
    match = _AI_CONFIGURED_RE.fullmatch(text)
    if match is not None:
        return f"Configuration found ({match.group(1)}); connection not yet tested."
    match = _TTS_MISSING_LIST_RE.fullmatch(text)
    if match is not None:
        parts = [item.strip() for item in match.group(1).split(",")]
        translated_parts = [_READINESS_TTS_MISSING_PARTS_EN.get(p, p) for p in parts]
        return "Not found: " + ", ".join(translated_parts) + "."
    match = _TTS_INVALID_RE.fullmatch(text)
    if match is not None:
        return f"Voice engine configuration for {match.group(1)} is invalid."
    match = _TTS_VERIFIED_RE.fullmatch(text)
    if match is not None:
        return f"Voice engine {match.group(1)} verified."
    match = _TTS_CONFIGURED_RE.fullmatch(text)
    if match is not None:
        origin = "auto-detected locally" if match.group(2) == "tự nhận diện trên máy" else "saved"
        return f"Voice engine {match.group(1)} configuration found ({origin}); not yet tested."
    match = _TTS_EDITION_MISSING_RE.fullmatch(text)
    if match is not None:
        parts = [item.strip() for item in match.group(3).split(",")]
        translated_parts = [_READINESS_TTS_MISSING_PARTS_EN.get(p, p) for p in parts]
        return (
            f"Install or configure voice engine {match.group(1)} for language '{match.group(2)}' "
            f"(missing {', '.join(translated_parts)})."
        )
    match = _TTS_EDITION_UNSUPPORTED_RE.fullmatch(text)
    if match is not None:
        return (
            f"Voice engine {match.group(1)} does not support language '{match.group(2)}'. "
            "Install or configure a compatible voice engine for this language."
        )
    match = _TTS_OMNI_NO_PRESETS_RE.fullmatch(text)
    if match is not None:
        return (
            f"OmniVoice model is installed locally, but no voice presets exist for language '{match.group(1)}' yet."
        )
    match = _TTS_ESPEAK_MISSING_LANG_RE.fullmatch(text)
    if match is not None:
        return f"eSpeak NG is missing voice data for language '{match.group(1)}'."
    match = _TTS_ENGINE_NO_LANG_VOICES_RE.fullmatch(text)
    if match is not None:
        return f"Voice engine {match.group(1)} has no voices available for language '{match.group(2)}'."
    return text


def localize_readiness_component(
    item: ComponentStatus,
    *,
    locale: Locale | None = None,
) -> dict[str, str]:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi":
        return {
            "key": item.key,
            "name": item.name,
            "state": item.state,
            "state_label": item.state_label,
            "detail": item.detail,
            "action_hint": item.action_hint,
            "settings_section": item.settings_section,
        }
    return {
        "key": item.key,
        "name": readiness_component_name(item.key, item.name, locale=loc),
        "state": item.state,
        "state_label": readiness_state_label(item.state, locale=loc),
        "detail": localize_readiness_detail(item.detail, locale=loc),
        "action_hint": localize_readiness_detail(item.action_hint, locale=loc),
        "settings_section": readiness_section_label(item.settings_section, locale=loc),
    }


def localize_readiness_summary(report: ReadinessReport, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi":
        return report.summary_text()

    def _phrase(item: ComponentStatus) -> str:
        return {
            "ai": "AI connection",
            "tts": "Vietnamese voice engine",
            "ffmpeg": "FFmpeg (MP3)",
        }.get(item.key, readiness_component_name(item.key, item.name, locale=loc))

    if report.missing_items:
        names = ", ".join(_phrase(item) for item in report.missing_items)
        return f"Setup needed: {names}."
    if report.all_verified:
        return "Verified: AI connection, Vietnamese voice engine, and FFmpeg (MP3)."
    verified = [_phrase(item) for item in report.components if item.state == "verified"]
    configured = [_phrase(item) for item in report.components if item.state == "configured"]
    parts: list[str] = []
    if verified:
        parts.append("Verified: " + ", ".join(verified))
    if configured:
        parts.append("Configured: " + ", ".join(configured))
    return ". ".join(parts) + "."


# ---------------------------------------------------------------------------
# FFmpeg probe message localization (producer-bound to pipeline/readiness.py)
# ---------------------------------------------------------------------------

_FFMPEG_PROBE_EXACT_EN: dict[str, str] = {
    "Chưa tìm thấy FFmpeg trong PATH. Cài FFmpeg có libmp3lame (ví dụ: winget install Gyan.FFmpeg) rồi thử lại.": (
        "FFmpeg was not found in PATH. Install FFmpeg with libmp3lame (e.g. winget install Gyan.FFmpeg) and try again."
    ),
    "Không chạy được FFmpeg. Kiểm tra đường dẫn FFmpeg trong PATH.": (
        "Could not run FFmpeg. Check the FFmpeg path in PATH."
    ),
    "Kiểm tra FFmpeg vượt quá thời gian chờ.": "FFmpeg verification timed out.",
    "Tìm thấy FFmpeg nhưng không có bộ mã hóa MP3 (libmp3lame). Hãy cài bản FFmpeg đầy đủ có libmp3lame.": (
        "FFmpeg was found, but it lacks the MP3 encoder (libmp3lame). Please install a full FFmpeg build with libmp3lame."
    ),
}
_FFMPEG_RUN_ERR_RE = re.compile(r"^Không chạy được FFmpeg: (.+)$", re.DOTALL)
_FFMPEG_EXIT_RE = re.compile(r"^FFmpeg trả mã lỗi (-?\d+)(?:\.|:\s*(.+))$", re.DOTALL)
_FFMPEG_OK_RE = re.compile(r"^FFmpeg có bộ mã hóa MP3 \(libmp3lame\) hoạt động tốt \((.+)\)\.$")


def localize_ffmpeg_probe_message(message: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not message:
        return message
    exact = _FFMPEG_PROBE_EXACT_EN.get(message)
    if exact is not None:
        return exact
    match = _FFMPEG_OK_RE.fullmatch(message)
    if match is not None:
        return f"FFmpeg with MP3 encoder (libmp3lame) is working ({match.group(1)})."
    match = _FFMPEG_RUN_ERR_RE.fullmatch(message)
    if match is not None:
        return f"Could not run FFmpeg: {match.group(1)}"
    match = _FFMPEG_EXIT_RE.fullmatch(message)
    if match is not None:
        code_str, detail = match.group(1), match.group(2)
        return f"FFmpeg exited with code {code_str}: {detail}" if detail else f"FFmpeg exited with code {code_str}."
    return message


# ---------------------------------------------------------------------------
# TTS installer description/reason localization (producer-bound to tts_installer.py)
# ---------------------------------------------------------------------------

_TTS_INSTALL_EXACT_EN: dict[str, str] = {
    "Gói cài tự động Kokoro hiện chỉ hỗ trợ thiết bị CPU. Hãy chọn thiết bị CPU để cài đặt tự động hoặc tự cấu hình môi trường sherpa-onnx CUDA có sẵn.": (
        "Automatic Kokoro installation currently supports CPU only. "
        "Select CPU for automatic installation or configure an existing sherpa-onnx CUDA environment manually."
    ),
    "Mô hình và môi trường OmniVoice đã cài đặt đầy đủ, nhưng thư mục giọng preset hiện chưa có giọng mẫu nào. Không cần tải lại mô hình; hãy thêm giọng mẫu vào omnivoice-voices/.": (
        "The OmniVoice model and runtime are fully installed, but the voice preset folder currently has no voice samples. "
        "No model redownload is needed; add preset voices to omnivoice-voices/."
    ),
    "Mô hình và môi trường OmniVoice đã có trên máy, nhưng thư mục giọng preset hiện chưa có giọng mẫu nào. Không cần tải lại mô hình; hãy thêm giọng mẫu vào omnivoice-voices/.": (
        "The OmniVoice model and runtime are fully installed, but the voice preset folder currently has no voice samples. "
        "No model redownload is needed; add preset voices to omnivoice-voices/."
    ),
    "Đã hủy quá trình cài đặt bộ đọc TTS.": "TTS voice engine installation was cancelled.",
    "Đã hủy cài đặt bộ đọc cục bộ.": "Local voice engine installation was cancelled.",
}

_TTS_INSTALL_MISSING_PART_EXACT_EN: dict[str, str] = {
    "thư mục mô hình VieNeu v3 Turbo": "VieNeu v3 Turbo model folder",
    "tệp ONNX CPU của VieNeu (onnx_update)": "VieNeu CPU ONNX files (onnx_update)",
    "bộ nhớ đệm Hugging Face (MOSS Audio Tokenizer)": "Hugging Face cache (MOSS Audio Tokenizer)",
    "thư mục mô hình Kokoro ONNX": "Kokoro ONNX model folder",
    "dữ liệu phát âm Kokoro (lexicon*.txt hoặc espeak-ng-data)": "Kokoro pronunciation data (lexicon*.txt or espeak-ng-data)",
    "metadata danh mục giọng (speaker_names hoặc voices.json) trong gói Kokoro": (
        "voice catalog metadata (speaker_names or voices.json) in Kokoro bundle"
    ),
    "tệp lexicon không khớp ngôn ngữ giọng trong gói Kokoro": (
        "lexicon files do not match voice languages in Kokoro bundle"
    ),
    "gói mô hình Kokoro ONNX đầy đủ (model.onnx, voices.bin, tokens.txt, lexicon*.txt)": (
        "complete Kokoro ONNX model bundle (model.onnx, voices.bin, tokens.txt, lexicon*.txt)"
    ),
    "thư mục mô hình OmniVoice (gồm audio_tokenizer/)": "OmniVoice model folder (including audio_tokenizer/)",
}

_TTS_PART_PY_RE = re.compile(r"^môi trường Python của bộ đọc \((.+)\)$")
_TTS_PART_PKGS_RE = re.compile(r"^thư viện Python cho (.+?) \((.+)\)$")
_TTS_PART_VIENEU_ONNX_RE = re.compile(r"^tệp ONNX VieNeu bị thiếu \((.+)\)$")
_TTS_PART_VIENEU_CUDA_RE = re.compile(r"^tệp PyTorch CUDA VieNeu bị thiếu \((.+)\)$")
_TTS_PART_MOSS_SNAP_RE = re.compile(r"^bộ mã hóa âm thanh (.+) trong HF cache$")
_TTS_PART_MOSS_INC_RE = re.compile(r"^tệp (.+) chưa đầy đủ$")
_TTS_PART_OMNI_MISSING_RE = re.compile(r"^tệp mô hình OmniVoice bị thiếu \((.+)\)$")


def _localize_tts_install_part_en(part: str) -> str:
    cleaned = part.strip()
    exact = _TTS_INSTALL_MISSING_PART_EXACT_EN.get(cleaned)
    if exact is not None:
        return exact
    match = _TTS_PART_PY_RE.fullmatch(cleaned)
    if match is not None:
        return f"Python runtime for {match.group(1)}"
    match = _TTS_PART_PKGS_RE.fullmatch(cleaned)
    if match is not None:
        return f"Python packages for {match.group(1)} ({match.group(2)})"
    match = _TTS_PART_VIENEU_ONNX_RE.fullmatch(cleaned)
    if match is not None:
        return f"missing VieNeu ONNX files ({match.group(1)})"
    match = _TTS_PART_VIENEU_CUDA_RE.fullmatch(cleaned)
    if match is not None:
        return f"missing VieNeu PyTorch CUDA files ({match.group(1)})"
    match = _TTS_PART_MOSS_SNAP_RE.fullmatch(cleaned)
    if match is not None:
        return f"audio tokenizer {match.group(1)} in HF cache"
    match = _TTS_PART_MOSS_INC_RE.fullmatch(cleaned)
    if match is not None:
        return f"incomplete {match.group(1)} files"
    match = _TTS_PART_OMNI_MISSING_RE.fullmatch(cleaned)
    if match is not None:
        return f"missing OmniVoice model files ({match.group(1)})"
    return cleaned


_TTS_UNSUPPORTED_ENGINE_RE = re.compile(r"^Bộ đọc '(.+)' không nằm trong danh sách hỗ trợ cài đặt tự động\.$")
_TTS_UNSUPPORTED_DEVICE_RE = re.compile(r"^Thiết bị xử lý '(.+)' không hợp lệ; chỉ hỗ trợ 'cpu' hoặc 'cuda'\.$")
_TTS_MISSING_BOTH_RE = re.compile(
    r"^Cần cài đặt (.+?) \((CPU|CUDA)\): thiếu (.+) \(kèm tạo môi trường Python riêng cho bộ đọc\)\.$"
)
_TTS_MISSING_RT_RE = re.compile(
    r"^Mô hình (.+?) đã có trên máy, nhưng thiếu (.+)\. Hệ thống sẽ tạo môi trường Python riêng mà không thay đổi Python hệ thống\.$"
)
_TTS_MISSING_MODEL_RE = re.compile(
    r"^(Bộ mô hình chưa đầy đủ|Chưa có mô hình trên máy) cho (.+?) \((CPU|CUDA)\): thiếu (.+)\.$"
)
_TTS_OMNI_NO_LANG_RE = re.compile(
    r"^Mô hình OmniVoice (?:đã sẵn sàng|đã có trên máy), nhưng thư mục giọng preset hiện chưa có giọng cho ngôn ngữ '(.+)'\. Không cần tải lại mô hình\.$"
)
_TTS_UNSUPPORTED_LANG_RE = re.compile(
    r"^Bộ đọc (.+?) đã cài đặt đầy đủ \((.+)\), nhưng không hỗ trợ ngôn ngữ đích '(.+)'\. Không cần tải lại (.+?); hãy chọn bộ đọc phù hợp hơn\.$"
)
_TTS_READY_RE = re.compile(r"^Bộ đọc (.+?) \((CPU|CUDA)\) đã cài đặt đầy đủ và sẵn sàng hoạt động\.$")
_TTS_LOCK_RE = re.compile(r"^Đang có tiến trình cài đặt khác cho bộ đọc (.+?)\. Hãy đợi tiến trình hiện tại hoàn tất\.$")


def localize_tts_install_reason(reason: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not reason:
        return reason
    if reason in _EN_CATALOG and isinstance(_EN_CATALOG[reason], str):
        return str(_EN_CATALOG[reason])
    exact = _TTS_INSTALL_EXACT_EN.get(reason)
    if exact is not None:
        return exact
    match = _TTS_UNSUPPORTED_ENGINE_RE.fullmatch(reason)
    if match is not None:
        return f"Voice engine '{match.group(1)}' does not support automatic installation."
    match = _TTS_UNSUPPORTED_DEVICE_RE.fullmatch(reason)
    if match is not None:
        return f"Invalid processing device '{match.group(1)}'; only 'cpu' or 'cuda' is supported."
    match = _TTS_MISSING_BOTH_RE.fullmatch(reason)
    if match is not None:
        label, dev, parts_str = match.group(1), match.group(2), match.group(3)
        parts = "; ".join(_localize_tts_install_part_en(p) for p in parts_str.split(";"))
        return f"{label} ({dev}) installation required: missing {parts} (includes creating an isolated Python environment)."
    match = _TTS_MISSING_RT_RE.fullmatch(reason)
    if match is not None:
        label, parts_str = match.group(1), match.group(2)
        parts = "; ".join(_localize_tts_install_part_en(p) for p in parts_str.split(";"))
        return (
            f"The {label} model is already present locally, but missing {parts}. "
            "An isolated Python environment will be created without modifying system Python."
        )
    match = _TTS_MISSING_MODEL_RE.fullmatch(reason)
    if match is not None:
        prefix_vi, label, dev, parts_str = match.group(1), match.group(2), match.group(3), match.group(4)
        prefix = "Incomplete model bundle" if prefix_vi == "Bộ mô hình chưa đầy đủ" else "Model not installed locally"
        parts = "; ".join(_localize_tts_install_part_en(p) for p in parts_str.split(";"))
        return f"{prefix} for {label} ({dev}): missing {parts}."
    match = _TTS_OMNI_NO_LANG_RE.fullmatch(reason)
    if match is not None:
        return (
            f"OmniVoice model is ready, but the voice preset folder has no voices for language '{match.group(1)}'. "
            "No model redownload is needed."
        )
    match = _TTS_UNSUPPORTED_LANG_RE.fullmatch(reason)
    if match is not None:
        label, langs, target_lang = match.group(1), match.group(2), match.group(3)
        return (
            f"{label} is fully installed ({langs}), but does not support target language '{target_lang}'. "
            f"No redownload of {label} is needed; choose a compatible voice engine."
        )
    match = _TTS_READY_RE.fullmatch(reason)
    if match is not None:
        return f"{match.group(1)} ({match.group(2)}) is fully installed and ready."
    match = _TTS_LOCK_RE.fullmatch(reason)
    if match is not None:
        return f"Another installation is already in progress for {match.group(1)}. Please wait for it to finish."
    return reason


# ---------------------------------------------------------------------------
# Project summary localization (producer-bound to projects/project_library.py)
# ---------------------------------------------------------------------------

_PROJECT_SUMMARY_RE = re.compile(
    r"^(\d+) tập · (\d+) chương · Audio đã ghi nhận (\d+)/(\d+) · Phiên bản (\d+)$"
)


def localize_project_summary(summary: str, *, locale: Locale | None = None) -> str:
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not summary:
        return summary
    if summary == "Mở dự án để xem tiến độ":
        return "Open project to view progress"
    match = _PROJECT_SUMMARY_RE.fullmatch(summary)
    if match is not None:
        vols = int(match.group(1))
        chaps = int(match.group(2))
        audio = int(match.group(3))
        included = int(match.group(4))
        run_num = int(match.group(5))
        vol_unit = "volume" if vols == 1 else "volumes"
        chap_unit = "chapter" if chaps == 1 else "chapters"
        return f"{vols} {vol_unit} · {chaps} {chap_unit} · Recorded audio {audio}/{included} · Run {run_num}"
    return summary


# ---------------------------------------------------------------------------
# Pipeline callback log localization (preserves chapter titles & filenames!)
# ---------------------------------------------------------------------------

_LOG_EXACT_EN: dict[str, str] = {
    "Đang nạp danh mục giọng đọc cục bộ…": "Loading local voice catalog…",
    "Đang gán giọng đọc cho các vai còn thiếu…": "Assigning voices for remaining roles…",
}

_LOG_SYNTH_CHAPTER_RE = re.compile(r"^(\d+/\d+) · (.+) · Tạo MP3$")
_LOG_EMOTION_SELECT_RE = re.compile(r"^(.+) · Cảm xúc: đang tự chọn mẫu cho hội thoại…$")
_LOG_MERGE_CLIPS_RE = re.compile(r"^(.+) · ghép (\d+) clip thành MP3$")
_LOG_MERGE_CHAPTERS_RE = re.compile(r"^Đang ghép (\d+) chương thành (.+)…$")
_LOG_EXPORTED_MP3_RE = re.compile(r"^Đã xuất MP3: (.+)$")
_LOG_EXISTING_MP3_RE = re.compile(r"^MP3 đã có: (.+)$")
_LOG_EXISTING_MERGED_RE = re.compile(r"^MP3 ghép đã có: (.+)$")
_LOG_KEEP_EDITED_RE = re.compile(r"^Giữ nguyên (.+) vì tệp đã được sửa tay\.$")


def localize_pipeline_log(text: str, *, locale: Locale | None = None) -> str:
    """Localize known producer-bound core workflow log templates while keeping user titles/paths verbatim."""
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not text:
        return text
    if text in _LOG_EXACT_EN:
        return _LOG_EXACT_EN[text]
    if text in _EN_CATALOG and isinstance(_EN_CATALOG[text], str):
        return str(_EN_CATALOG[text])
    match = _LOG_SYNTH_CHAPTER_RE.fullmatch(text)
    if match is not None:
        return f"{match.group(1)} · {match.group(2)} · Synthesize MP3"
    match = _LOG_EMOTION_SELECT_RE.fullmatch(text)
    if match is not None:
        return f"{match.group(1)} · Emotion: selecting voice samples for dialogue…"
    match = _LOG_MERGE_CLIPS_RE.fullmatch(text)
    if match is not None:
        count = int(match.group(2))
        unit = "clip" if count == 1 else "clips"
        return f"{match.group(1)} · merging {count} {unit} into MP3"
    match = _LOG_MERGE_CHAPTERS_RE.fullmatch(text)
    if match is not None:
        count = int(match.group(1))
        unit = "chapter" if count == 1 else "chapters"
        return f"Merging {count} {unit} into {match.group(2)}…"
    match = _LOG_EXPORTED_MP3_RE.fullmatch(text)
    if match is not None:
        return f"Exported MP3: {match.group(1)}"
    match = _LOG_EXISTING_MP3_RE.fullmatch(text)
    if match is not None:
        return f"Existing MP3 reused: {match.group(1)}"
    match = _LOG_EXISTING_MERGED_RE.fullmatch(text)
    if match is not None:
        return f"Existing merged MP3 reused: {match.group(1)}"
    match = _LOG_KEEP_EDITED_RE.fullmatch(text)
    if match is not None:
        return f"Keeping {match.group(1)} because the file was manually edited."
    return text


# ---------------------------------------------------------------------------
# Known core ValueError/domain messages bubbled into web API errors
# ---------------------------------------------------------------------------

_CORE_ERROR_EXACT_EN: dict[str, str] = {
    "Nhập tên bộ truyện từ 1 đến 160 ký tự trên một dòng.": (
        "Enter a project title between 1 and 160 characters on a single line."
    ),
    "Danh sách giọng phải chứa các ID không rỗng và không trùng lặp.": (
        "Voice list must contain non-empty, unique voice IDs."
    ),
    "Danh sách giọng đã lưu không hợp lệ. Hãy chọn lại giọng.": (
        "Saved voice list is invalid. Please select voices again."
    ),
    "Đường dẫn lượt chạy nằm ngoài dự án.": "Run path is outside the project folder.",
    "Số lượt chạy không hợp lệ.": "Invalid run number.",
    "Danh mục lượt chạy không hợp lệ.": "Invalid runs catalog.",
    "Lượt chạy không tồn tại trong dự án.": "The requested run does not exist in this project.",
    "Dữ liệu nguồn của dự án không hợp lệ.": "Project source metadata is invalid.",
    "Không thể xóa lượt chạy chính.": "Cannot delete the main run.",
    "Chưa có lượt chạy đang dùng.": "No active run exists in this project.",
    "Không tìm thấy project.db trong dự án.": "project.db was not found in the project.",
    "Tệp trùng nội dung với một tập đã có trong dự án.": (
        "This file has the same content as a volume already in the project."
    ),
    "Vai đọc không hợp lệ.": "Invalid voice role.",
    "Nhân vật không còn tồn tại.": "Character no longer exists.",
    "Chương không tồn tại.": "Chapter does not exist.",
    "Chương không thuộc tập đã chọn.": "Chapter does not belong to the selected volume.",
    "Không tìm thấy FFmpeg trong PATH. Cài FFmpeg có libmp3lame.": (
        "FFmpeg was not found in PATH. Install FFmpeg with libmp3lame."
    ),
    "OmniVoice cần thư mục lưu giọng.": "OmniVoice requires a voice preset folder.",
    "Chọn thư mục lưu giọng OmniVoice nằm ngoài snapshot model.": (
        "Choose an OmniVoice voice folder outside the model snapshot directory."
    ),
    "Chọn model và runtime TTS trước.": "Configure the TTS model and runtime first.",
    "Model này không có giọng đã khai báo cho ngôn ngữ đích.": (
        "This model has no declared voices for the target language."
    ),
    "Cần cấp quyền gửi nội dung đến đúng địa chỉ máy chủ trước.": (
        "Consent is required to send content to the configured AI server first."
    ),
}


def localize_known_core_error(message: str, *, locale: Locale | None = None) -> str:
    """Translate known producer-bound core exceptions while keeping technical details verbatim."""
    loc = current_locale() if locale is None else normalize_locale(locale)
    if loc == "vi" or not message:
        return message
    if message in _CORE_ERROR_EXACT_EN:
        return _CORE_ERROR_EXACT_EN[message]
    if message in _EN_CATALOG and isinstance(_EN_CATALOG[message], str):
        return str(_EN_CATALOG[message])
    translated_tts = localize_tts_install_reason(message, locale=loc)
    if translated_tts != message:
        return translated_tts
    return message
