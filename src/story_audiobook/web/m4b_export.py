"""M4B export multipart validation, chapter boundary resolution, and bounded temp download store."""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from email.parser import BytesParser
from email.policy import default as email_default_policy
from fractions import Fraction
from functools import lru_cache
import os
from pathlib import Path
import re
import secrets
import shutil
import stat
import subprocess
import tempfile
import threading
from time import monotonic
from typing import Any, BinaryIO
from uuid import uuid4

from ..projects import importers
from ..projects.audio_integrity import open_regular_audio
from ..projects.edition_exports import is_reparse_or_symlink
from ..projects.store import Chapter, Project, table_exists
from ..speech import mp3_timing
from .i18n import t

__all__ = [
    "DEFAULT_MAX_M4B_CONCURRENCY",
    "DEFAULT_MAX_M4B_DOWNLOADS",
    "DEFAULT_M4B_DOWNLOAD_TTL_SECONDS",
    "M4B_EXPORT_FIELDS",
    "MAX_M4B_COVER_BYTES",
    "MAX_M4B_MULTIPART_BYTES",
    "MAX_M4B_MULTIPART_PARTS",
    "MAX_M4B_TEXT_BYTES",
    "MAX_M4B_TEXT_CHARS",
    "M4bDownloadStore",
    "M4bExportError",
    "M4bExportPayload",
    "parse_m4b_export_multipart",
    "resolve_m4b_chapter_boundaries",
]

MAX_M4B_COVER_BYTES = 5 * 1024 * 1024
MAX_M4B_MULTIPART_BYTES = MAX_M4B_COVER_BYTES + 256 * 1024
MAX_M4B_MULTIPART_PARTS = 8
MAX_M4B_TEXT_CHARS = 240
MAX_M4B_TEXT_BYTES = 4096

DEFAULT_M4B_DOWNLOAD_TTL_SECONDS = 1800.0
DEFAULT_MAX_M4B_DOWNLOADS = 8
DEFAULT_MAX_M4B_CONCURRENCY = 4

M4B_EXPORT_FIELDS: frozenset[str] = frozenset({"title", "author", "narrator", "cover"})

_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_JPEG_SIGNATURE = b"\xff\xd8\xff"
_PNG_MIME_TYPES: frozenset[str] = frozenset({"image/png", "application/octet-stream"})
_JPEG_MIME_TYPES: frozenset[str] = frozenset(
    {"image/jpeg", "image/jpg", "image/pjpeg", "application/octet-stream"}
)
_DOWNLOAD_TOKEN_RE = re.compile(r"^[A-Za-z0-9_-]{16,128}$")


def m4b_epub_sources(project: Project) -> dict[int, Path]:
    """Return this run's locally imported EPUB copies, including pre-volume projects."""
    folder = project.output_root / "source"
    if not folder.is_relative_to(project.root):
        return {}
    for parent in (folder, *folder.parents):
        if is_reparse_or_symlink(parent):
            return {}
        if parent == project.root:
            break
    if table_exists(project.db, "volumes"):
        rows = project.db.execute("SELECT id,source_path FROM volumes WHERE source_path IS NOT NULL")
        candidates = ((vid, project.root / relative) for vid, relative in rows if isinstance(relative, str))
    else:
        candidates = iter([(1, folder / "original.epub")])
    return {vid: path for vid, path in candidates if path.parent == folder
            and path.suffix.lower() == ".epub" and not is_reparse_or_symlink(path) and path.is_file()}


def _export_title(raw: str | None) -> str:
    return (raw or "")[:MAX_M4B_TEXT_CHARS].rstrip()


@lru_cache(maxsize=256)
def _cached_epub_title(path: Path, identity: tuple[int, int, int, int]) -> str:
    # Project detail is polled. Reopen the archive only when its file identity changes.
    return _export_title(importers.read_epub_m4b_metadata(path, include_cover=False).title)


def m4b_epub_title(path: Path) -> str:
    try:
        st = path.stat()
    except OSError:
        return ""
    return _cached_epub_title(path, (st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns))


def m4b_epub_defaults(path: Path, *, include_cover: bool) -> tuple[str, bytes | None]:
    if not include_cover:
        return m4b_epub_title(path), None
    metadata = importers.read_epub_m4b_metadata(path, include_cover=True)
    return _export_title(metadata.title), metadata.cover


class M4bExportError(Exception):
    """Structured domain error for M4B multipart parsing, boundaries, and download access."""

    def __init__(
        self,
        message: str,
        *,
        status: int = 400,
        code: str = "invalid_m4b_export",
        details: dict[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.status = status
        self.code = code
        self.details = details or {}


@dataclass(frozen=True)
class M4bExportPayload:
    """Validated multipart POST payload for generating an M4B audiobook."""

    title: str | None = None
    author: str = ""
    narrator: str = ""
    cover_bytes: bytes | None = None
    cover_ext: str | None = None


def _validate_text_field(part: Any, payload: bytes, field_name: str) -> str:
    if part.get_filename() is not None:
        raise M4bExportError(
            t("Trường '{field}' phải là văn bản, không phải tệp.", field=field_name),
            status=400,
            code=f"invalid_{field_name}",
            details={"field": field_name},
        )
    if len(payload) > MAX_M4B_TEXT_BYTES:
        raise M4bExportError(
            t("Trường '{field}' vượt quá độ dài cho phép.", field=field_name),
            status=400,
            code=f"invalid_{field_name}",
            details={"field": field_name},
        )
    try:
        decoded = payload.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise M4bExportError(
            t("Trường '{field}' không phải văn bản UTF-8 hợp lệ.", field=field_name),
            status=400,
            code=f"invalid_{field_name}",
            details={"field": field_name},
        ) from exc
    cleaned = decoded.strip()
    if len(cleaned) > MAX_M4B_TEXT_CHARS or any(ord(ch) < 32 or ord(ch) == 127 for ch in cleaned):
        raise M4bExportError(
            t(
                "Trường '{field}' chứa ký tự điều khiển hoặc vượt quá {max_chars} ký tự.",
                field=field_name,
                max_chars=MAX_M4B_TEXT_CHARS,
            ),
            status=400,
            code=f"invalid_{field_name}",
            details={"field": field_name},
        )
    return cleaned


def _validate_cover_part(part: Any, payload: bytes) -> tuple[bytes, str]:
    if len(payload) > MAX_M4B_COVER_BYTES:
        limit_mb = f"{MAX_M4B_COVER_BYTES // (1024 * 1024)}"
        raise M4bExportError(
            t("Ảnh bìa vượt quá giới hạn tối đa {limit_mb} MB.", limit_mb=limit_mb),
            status=413,
            code="payload_too_large",
            details={"field": "cover", "max_bytes": MAX_M4B_COVER_BYTES},
        )
    if not payload:
        raise M4bExportError(
            t("Tệp ảnh bìa bị rỗng."),
            status=400,
            code="invalid_cover",
            details={"field": "cover"},
        )
    raw_part_ct = part.get_content_type() if part.get("Content-Type") is not None else ""
    part_ct = raw_part_ct.strip().lower() if isinstance(raw_part_ct, str) else ""

    if payload.startswith(_PNG_SIGNATURE) and len(payload) > len(_PNG_SIGNATURE):
        if part_ct and part_ct not in _PNG_MIME_TYPES:
            raise M4bExportError(
                t("Ảnh bìa phải là tệp PNG hoặc JPEG hợp lệ."),
                status=400,
                code="invalid_cover",
                details={"field": "cover"},
            )
        return payload, ".png"
    if payload.startswith(_JPEG_SIGNATURE) and len(payload) >= 4:
        if part_ct and part_ct not in _JPEG_MIME_TYPES:
            raise M4bExportError(
                t("Ảnh bìa phải là tệp PNG hoặc JPEG hợp lệ."),
                status=400,
                code="invalid_cover",
                details={"field": "cover"},
            )
        return payload, ".jpg"
    raise M4bExportError(
        t("Ảnh bìa phải là tệp PNG hoặc JPEG hợp lệ."),
        status=400,
        code="invalid_cover",
        details={"field": "cover"},
    )


def parse_m4b_export_multipart(content_type: str, raw_body: bytes) -> M4bExportPayload:
    """Parse and strictly validate multipart/form-data for M4B export."""
    cleaned_ct = content_type.strip()
    if (
        not cleaned_ct
        or "\r" in cleaned_ct
        or "\n" in cleaned_ct
        or not cleaned_ct.lower().startswith("multipart/form-data")
    ):
        raise M4bExportError(
            t("Yêu cầu xuất M4B phải dùng định dạng multipart/form-data."),
            status=400,
            code="invalid_multipart",
        )
    if len(raw_body) > MAX_M4B_MULTIPART_BYTES:
        limit_mb = f"{MAX_M4B_MULTIPART_BYTES / (1024 * 1024):.0f}"
        raise M4bExportError(
            t("Kích thước dữ liệu vượt quá giới hạn cho phép ({limit_mb} MB).", limit_mb=limit_mb),
            status=413,
            code="payload_too_large",
        )
    header_prefix = f"Content-Type: {cleaned_ct}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8")
    message = BytesParser(policy=email_default_policy).parsebytes(header_prefix + raw_body)
    if (
        message.get_content_type() != "multipart/form-data"
        or not message.is_multipart()
        or not message.get_boundary()
    ):
        raise M4bExportError(
            t("Dữ liệu multipart không hợp lệ."),
            status=400,
            code="invalid_multipart",
        )

    seen_fields: set[str] = set()
    title: str | None = None
    author = ""
    narrator = ""
    cover_bytes: bytes | None = None
    cover_ext: str | None = None
    part_count = 0

    for part in message.iter_parts():
        part_count += 1
        if part_count > MAX_M4B_MULTIPART_PARTS:
            raise M4bExportError(
                t("Yêu cầu chứa quá nhiều trường tải lên."),
                status=400,
                code="unexpected_field",
            )
        if part.get_content_disposition() != "form-data":
            raise M4bExportError(
                t("Dữ liệu multipart không hợp lệ."),
                status=400,
                code="invalid_multipart",
            )
        field_name = part.get_param("name", header="content-disposition")
        if not isinstance(field_name, str) or not field_name:
            raise M4bExportError(
                t("Thiếu tên trường trong dữ liệu multipart."),
                status=400,
                code="invalid_multipart",
            )
        if field_name not in M4B_EXPORT_FIELDS:
            raise M4bExportError(
                t("Trường tải lên không được hỗ trợ: '{field}'.", field=field_name),
                status=400,
                code="unexpected_field",
                details={"field": field_name},
            )
        if field_name in seen_fields:
            raise M4bExportError(
                t("Trường '{field}' bị gửi trùng lặp.", field=field_name),
                status=400,
                code="duplicate_field",
                details={"field": field_name},
            )
        seen_fields.add(field_name)

        payload = part.get_payload(decode=True)
        if not isinstance(payload, bytes):
            raise M4bExportError(
                t("Không đọc được nội dung trường '{field}'.", field=field_name),
                status=400,
                code="invalid_multipart",
                details={"field": field_name},
            )

        if field_name == "title":
            cleaned = _validate_text_field(part, payload, "title")
            title = cleaned or None
        elif field_name == "author":
            author = _validate_text_field(part, payload, "author")
        elif field_name == "narrator":
            narrator = _validate_text_field(part, payload, "narrator")
        elif field_name == "cover":
            cover_bytes, cover_ext = _validate_cover_part(part, payload)

    return M4bExportPayload(
        title=title,
        author=author,
        narrator=narrator,
        cover_bytes=cover_bytes,
        cover_ext=cover_ext,
    )


def _is_ffprobe_error(exc: BaseException) -> bool:
    detail = f"{exc} {getattr(exc, 'filename', '') or ''}".lower()
    return "ffprobe" in detail


def resolve_m4b_chapter_boundaries(
    *,
    root: Path,
    project: Project,
    project_run_number: int,
    effective_lang: str,
    saved_chapters: Sequence[tuple[int, str]],
    chapter_by_id: Mapping[int, Chapter],
    ffmpeg_bin: str,
    open_verified_audio_handle_fn: Callable[..., tuple[BinaryIO, os.stat_result, str, str]],
    verify_opened_audio_unchanged_fn: Callable[..., None],
    ensure_media_path_within_fn: Callable[[Project, Path], Path],
) -> list[tuple[str, int]]:
    """Compute exact (title, start_ms) chapter boundaries using verified per-chapter MP3 packet spans."""
    if not saved_chapters:
        raise M4bExportError(
            t("Chưa có chương hợp lệ nào trong tệp MP3 gộp hiện hành."),
            status=404,
            code="merged_audio_not_available",
        )

    chapter_titles: list[str] = []
    for cid, _fp in saved_chapters:
        ch = chapter_by_id.get(cid)
        if ch is None:
            raise M4bExportError(
                t("Dữ liệu chương trong tệp MP3 gộp không khớp với danh sách chương hiện hành."),
                status=409,
                code="missing_chapter_boundaries",
                details={"chapter_id": cid},
            )
        ch_title = ch.title.strip() or t("Chương {chapter_id}", chapter_id=cid)
        chapter_titles.append(ch_title)

    if len(saved_chapters) == 1:
        return [(chapter_titles[0], 0)]

    boundaries: list[tuple[str, int]] = []
    cumulative_seconds = Fraction(0)

    for idx, (cid, expected_fp) in enumerate(saved_chapters):
        start_ms = max(0, int(round(cumulative_seconds * 1000)))
        if idx > 0 and start_ms < boundaries[-1][1]:
            start_ms = boundaries[-1][1]
        boundaries.append((chapter_titles[idx], start_ms))

        if idx >= len(saved_chapters) - 1:
            break

        own_path = project.audio_current_path(cid, effective_lang, allow_export=False)
        if own_path is None:
            raise M4bExportError(
                t(
                    "Không thể dựng mục lục chương chính xác cho M4B vì tệp MP3 riêng của chương {chapter_id} "
                    "không còn trên đĩa. Hãy tạo lại MP3 chương hoặc ghép lại âm thanh trước khi xuất M4B.",
                    chapter_id=cid,
                ),
                status=409,
                code="missing_chapter_boundaries",
                details={"missing_chapter_ids": [cid]},
            )

        safe_ch_path = ensure_media_path_within_fn(project, own_path)
        expected_sha256 = project.chapter_audio_digest(cid, effective_lang)
        ch_fp = f"{effective_lang}:{expected_fp}"
        ch_handle, ch_stat, ch_rev, ch_digest = open_verified_audio_handle_fn(
            root=root,
            safe_path=safe_ch_path,
            project_run_number=project_run_number,
            fingerprint=ch_fp,
            expected_run_number=project_run_number,
            expected_audio_revision=None,
            resource="m4b_chapter_audio",
            extra_details={"chapter_id": cid, "language": effective_lang},
            expected_sha256=expected_sha256,
        )
        try:
            ch_handle.seek(0)
            try:
                dur_s = mp3_timing.mp3_packet_duration(ch_handle, ffmpeg=ffmpeg_bin)
            except (TimeoutError, subprocess.TimeoutExpired) as exc:
                raise M4bExportError(
                    t("Quá trình đo thời lượng chương {chapter_id} bằng FFprobe vượt quá thời gian chờ.", chapter_id=cid),
                    status=504,
                    code="m4b_export_timeout",
                    details={"chapter_id": cid},
                ) from exc
            except FileNotFoundError as exc:
                if _is_ffprobe_error(exc):
                    raise M4bExportError(
                        t("Không tìm thấy công cụ FFprobe đi kèm FFmpeg để đọc mốc thời gian chương."),
                        status=422,
                        code="ffprobe_unavailable",
                        details={"chapter_id": cid},
                    ) from exc
                raise M4bExportError(
                    t("Không tìm thấy FFmpeg trong PATH. Hãy cài đặt FFmpeg rồi thử lại."),
                    status=422,
                    code="ffmpeg_unavailable",
                    details={"chapter_id": cid},
                ) from exc
            except (ValueError, RuntimeError, OSError) as exc:
                if _is_ffprobe_error(exc) and ("not found" in str(exc).lower() or "no such file" in str(exc).lower()):
                    raise M4bExportError(
                        t("Không tìm thấy công cụ FFprobe đi kèm FFmpeg để đọc mốc thời gian chương."),
                        status=422,
                        code="ffprobe_unavailable",
                        details={"chapter_id": cid},
                    ) from exc
                raise M4bExportError(
                    t(
                        "Không đọc được thời lượng MP3 của chương {chapter_id} để dựng mục lục M4B: {detail}",
                        chapter_id=cid,
                        detail=exc,
                    ),
                    status=422,
                    code="m4b_timing_failed",
                    details={"chapter_id": cid},
                ) from exc

            verify_opened_audio_unchanged_fn(
                root=root,
                safe_path=safe_ch_path,
                f_stat=ch_stat,
                project_run_number=project_run_number,
                fingerprint=f"{ch_fp}:{ch_digest}",
                audio_revision=ch_rev,
                expected_run_number=project_run_number,
                expected_audio_revision=None,
                resource="m4b_chapter_audio",
                extra_details={"chapter_id": cid, "language": effective_lang},
                handle=ch_handle,
                expected_sha256=ch_digest,
            )
        finally:
            ch_handle.close()

        if dur_s <= 0:
            raise M4bExportError(
                t(
                    "Thời lượng MP3 của chương {chapter_id} không hợp lệ để dựng mục lục M4B.",
                    chapter_id=cid,
                ),
                status=422,
                code="m4b_timing_failed",
                details={"chapter_id": cid},
            )
        cumulative_seconds += dur_s

    return boundaries


@dataclass
class _M4bDownloadEntry:
    download_id: str
    project_key: str
    slot_dir: Path
    file_path: Path
    download_name: str
    file_size: int
    created_at: float
    expires_at: float
    active_readers: int = 0
    retired: bool = False


class M4bDownloadStore:
    """Private temp directory and bounded-TTL download registry isolated per project."""

    def __init__(
        self,
        *,
        ttl_seconds: float = DEFAULT_M4B_DOWNLOAD_TTL_SECONDS,
        max_downloads: int = DEFAULT_MAX_M4B_DOWNLOADS,
    ) -> None:
        self._ttl_seconds = max(0.05, float(ttl_seconds))
        self._max_downloads = max(1, int(max_downloads))
        self._tmpdir: tempfile.TemporaryDirectory[str] | None = None
        self._lock = threading.Lock()
        self._entries: dict[str, _M4bDownloadEntry] = {}
        self._pending_slots: set[Path] = set()
        self._timer: threading.Timer | None = None
        self._closed = False

    @property
    def base_dir(self) -> Path:
        if self._tmpdir is None:
            raise RuntimeError("No M4B export directory has been allocated")
        return Path(self._tmpdir.name)

    def allocate_slot(self) -> tuple[str, Path]:
        with self._lock:
            if self._closed:
                raise M4bExportError(
                    t("Máy chủ cục bộ đang tắt, không thể tạo tệp M4B."),
                    status=503,
                    code="server_shutting_down",
                )
            if self._tmpdir is None:
                self._tmpdir = tempfile.TemporaryDirectory(prefix="story-audiobook-m4b-")
            download_id = secrets.token_urlsafe(24)
            slot_dir = (self.base_dir / uuid4().hex).resolve()
            self._pending_slots.add(slot_dir)
        try:
            slot_dir.mkdir(parents=True, exist_ok=True)
        except BaseException:
            self.discard_slot(slot_dir)
            raise
        return download_id, slot_dir

    def discard_slot(self, slot_dir: Path) -> None:
        resolved = slot_dir.resolve()
        cleanup_root = False
        with self._lock:
            self._pending_slots.discard(resolved)
            cleanup_root = self._closed and not self._entries and not self._pending_slots
        self._delete_dirs([resolved], cleanup_root=cleanup_root)

    def _delete_dirs(self, dirs: Sequence[Path], *, cleanup_root: bool = False) -> None:
        for slot_dir in dirs:
            shutil.rmtree(slot_dir, ignore_errors=True)
        if cleanup_root and self._tmpdir is not None:
            try:
                self._tmpdir.cleanup()
            except OSError:
                pass

    def _reschedule_timer_locked(self) -> None:
        if self._timer is not None:
            self._timer.cancel()
            self._timer = None
        if self._closed or not self._entries:
            return
        now = monotonic()
        next_expiry = min(
            (e.expires_at for e in self._entries.values() if not e.retired),
            default=None,
        )
        if next_expiry is None:
            return
        delay = max(0.05, next_expiry - now)
        timer = threading.Timer(delay, self.cleanup_expired)
        timer.daemon = True
        self._timer = timer
        timer.start()

    def _prune_locked(self, now: float) -> list[Path]:
        to_delete: list[Path] = []
        for did, entry in list(self._entries.items()):
            if entry.expires_at <= now or entry.retired:
                entry.retired = True
                if entry.active_readers == 0:
                    self._entries.pop(did, None)
                    to_delete.append(entry.slot_dir)
        return to_delete

    def register(
        self,
        *,
        download_id: str,
        project_key: str,
        slot_dir: Path,
        file_path: Path,
        download_name: str,
        file_size: int,
    ) -> None:
        resolved_slot = slot_dir.resolve()
        to_delete: list[Path] = []
        cleanup_root = False
        now = monotonic()
        with self._lock:
            self._pending_slots.discard(resolved_slot)
            if self._closed:
                to_delete.append(resolved_slot)
                cleanup_root = not self._entries and not self._pending_slots
            else:
                to_delete.extend(self._prune_locked(now))
                entry = _M4bDownloadEntry(
                    download_id=download_id,
                    project_key=project_key,
                    slot_dir=resolved_slot,
                    file_path=file_path.resolve(),
                    download_name=download_name,
                    file_size=int(file_size),
                    created_at=now,
                    expires_at=now + self._ttl_seconds,
                )
                self._entries[download_id] = entry

                live = sorted(
                    (e for e in self._entries.values() if not e.retired),
                    key=lambda e: e.created_at,
                )
                while len(live) > self._max_downloads:
                    oldest = live.pop(0)
                    if oldest.download_id == download_id:
                        continue
                    oldest.retired = True
                    if oldest.active_readers == 0:
                        self._entries.pop(oldest.download_id, None)
                        to_delete.append(oldest.slot_dir)

                self._reschedule_timer_locked()

        self._delete_dirs(to_delete, cleanup_root=cleanup_root)
        if self._closed:
            raise M4bExportError(
                t("Máy chủ cục bộ đang tắt, không thể tạo tệp M4B."),
                status=503,
                code="server_shutting_down",
            )

    def cleanup_expired(self) -> None:
        now = monotonic()
        with self._lock:
            to_delete = self._prune_locked(now)
            self._reschedule_timer_locked()
            cleanup_root = self._closed and not self._entries and not self._pending_slots
        self._delete_dirs(to_delete, cleanup_root=cleanup_root)

    def purge_project(self, project_key: str) -> None:
        to_delete: list[Path] = []
        with self._lock:
            for did, entry in list(self._entries.items()):
                if entry.project_key == project_key:
                    entry.retired = True
                    if entry.active_readers == 0:
                        self._entries.pop(did, None)
                        to_delete.append(entry.slot_dir)
            self._reschedule_timer_locked()
            cleanup_root = self._closed and not self._entries and not self._pending_slots
        self._delete_dirs(to_delete, cleanup_root=cleanup_root)

    def open_download(
        self,
        *,
        project_key: str,
        download_id: str,
    ) -> tuple[BinaryIO, int, int, str, Callable[[], None]]:
        if not download_id or _DOWNLOAD_TOKEN_RE.fullmatch(download_id) is None:
            raise M4bExportError(
                t("Liên kết tải tệp M4B không tồn tại hoặc đã hết hạn."),
                status=404,
                code="m4b_download_not_found",
            )

        now = monotonic()
        to_delete: list[Path] = []
        with self._lock:
            to_delete.extend(self._prune_locked(now))
            entry = self._entries.get(download_id)
            if (
                self._closed
                or entry is None
                or entry.retired
                or entry.expires_at <= now
                or entry.project_key != project_key
            ):
                if entry is not None and entry.expires_at <= now:
                    entry.retired = True
                    if entry.active_readers == 0:
                        self._entries.pop(download_id, None)
                        to_delete.append(entry.slot_dir)
                self._reschedule_timer_locked()
                entry = None
            else:
                entry.active_readers += 1
            cleanup_root = self._closed and not self._entries and not self._pending_slots

        self._delete_dirs(to_delete, cleanup_root=cleanup_root)
        if entry is None:
            raise M4bExportError(
                t("Liên kết tải tệp M4B không tồn tại hoặc đã hết hạn."),
                status=404,
                code="m4b_download_not_found",
            )

        released = False
        release_lock = threading.Lock()

        def _release() -> None:
            nonlocal released
            with release_lock:
                if released:
                    return
                released = True
            cleanup_dir: Path | None = None
            cleanup_all = False
            now_rel = monotonic()
            with self._lock:
                entry.active_readers = max(0, entry.active_readers - 1)
                if entry.active_readers == 0 and (
                    self._closed or entry.retired or entry.expires_at <= now_rel
                ):
                    self._entries.pop(entry.download_id, None)
                    cleanup_dir = entry.slot_dir
                self._reschedule_timer_locked()
                cleanup_all = self._closed and not self._entries and not self._pending_slots
            self._delete_dirs([cleanup_dir] if cleanup_dir is not None else (), cleanup_root=cleanup_all)

        try:
            if is_reparse_or_symlink(entry.file_path):
                raise M4bExportError(
                    t("Tệp M4B không hợp lệ hoặc không an toàn."),
                    status=404,
                    code="m4b_download_not_found",
                )
            resolved_file = entry.file_path.resolve()
            if not resolved_file.is_relative_to(entry.slot_dir) or not resolved_file.is_relative_to(
                self.base_dir
            ):
                raise M4bExportError(
                    t("Tệp M4B không hợp lệ hoặc không an toàn."),
                    status=404,
                    code="m4b_download_not_found",
                )
            handle = open_regular_audio(resolved_file)
            try:
                f_stat = os.fstat(handle.fileno())
                if not stat.S_ISREG(f_stat.st_mode) or f_stat.st_size <= 0 or f_stat.st_size != entry.file_size:
                    raise M4bExportError(
                        t("Tệp M4B không còn hợp lệ."),
                        status=404,
                        code="m4b_download_not_found",
                    )
            except BaseException:
                handle.close()
                raise
            return handle, int(f_stat.st_size), int(f_stat.st_mtime_ns), entry.download_name, _release
        except BaseException:
            _release()
            raise

    def close(self) -> None:
        to_delete: list[Path] = []
        with self._lock:
            self._closed = True
            if self._timer is not None:
                self._timer.cancel()
                self._timer = None
            for did, entry in list(self._entries.items()):
                entry.retired = True
                if entry.active_readers == 0:
                    self._entries.pop(did, None)
                    to_delete.append(entry.slot_dir)
            cleanup_root = not self._entries and not self._pending_slots
        self._delete_dirs(to_delete, cleanup_root=cleanup_root)
