"""Shared FastAPI request query, path, header, JSON body, and bounded upload parsers."""

from __future__ import annotations

from email.parser import BytesParser
from email.policy import default as email_default_policy
import json
from pathlib import Path
from typing import Any, BinaryIO, cast
from urllib.parse import unquote

import anyio
from fastapi import Request
from starlette.requests import ClientDisconnect

from ..json_types import is_dict
from .i18n import t
from .m4b_export import (
    MAX_M4B_MULTIPART_BYTES,
    M4bExportError,
    M4bExportPayload,
    parse_m4b_export_multipart,
)
from .omni_upload import (
    MAX_MULTIPART_REQUEST_BYTES,
    OmniCreatePayload,
    OmniPatchPayload,
    OmniUploadError,
    parse_omni_create_multipart,
    parse_omni_patch_multipart,
)
from .service import (
    WebService,
    WebServiceError,
    parse_optional_expected_language,
    sanitize_upload_filename,
)

__all__ = [
    "parse_optional_header_expected_language",
    "parse_optional_header_expected_run",
    "parse_optional_query_expected_language",
    "parse_optional_query_expected_run",
    "parse_optional_volume_id",
    "parse_path_digits_or_404",
    "query_dict",
    "read_json_body",
    "read_m4b_export_payload",
    "read_omni_voice_patch",
    "read_omni_voice_upload",
    "read_uploaded_file",
]

_MAX_JSON_BYTES = 1 * 1024 * 1024


def query_dict(request: Request) -> dict[str, list[str]]:
    result: dict[str, list[str]] = {}
    for key, value in request.query_params.multi_items():
        result.setdefault(key, []).append(value)
    return result


def parse_path_digits_or_404(raw: str) -> int:
    if not raw or not raw.isascii() or not raw.isdigit():
        raise WebServiceError(t("Đường dẫn không tồn tại."), status=404, code="not_found")
    return int(raw)


def parse_optional_volume_id(raw: object) -> tuple[int | None, bool]:
    """Return (volume_id, use_saved_volume). 'all' or explicit None disables saved fallback."""
    if raw is None:
        return None, False
    if isinstance(raw, int) and not isinstance(raw, bool):
        if raw <= 0:
            raise WebServiceError(t("Mã tập phải là số nguyên dương."), status=400, code="invalid_volume")
        return raw, False
    if isinstance(raw, str):
        cleaned = raw.strip().lower()
        if not cleaned or cleaned == "all":
            return None, False
        if cleaned.isdigit() and int(cleaned) > 0:
            return int(cleaned), False
    raise WebServiceError(t("Mã tập không hợp lệ."), status=400, code="invalid_volume")


def parse_optional_query_expected_run(query: dict[str, list[str]]) -> int | None:
    raw_values = query.get("expected_run_number")
    if raw_values is None:
        return None
    if len(raw_values) != 1:
        raise WebServiceError(
            t("Mã phiên bản (expected_run_number) không hợp lệ."),
            status=400,
            code="invalid_expected_run",
        )
    cleaned = raw_values[0].strip()
    if not cleaned or not cleaned.isascii() or not cleaned.isdigit() or int(cleaned) <= 0:
        raise WebServiceError(
            t("Mã phiên bản (expected_run_number) không hợp lệ."),
            status=400,
            code="invalid_expected_run",
        )
    return int(cleaned)


def parse_optional_header_expected_run(raw_header: str | None) -> int | None:
    if raw_header is None:
        return None
    cleaned = raw_header.strip()
    if not cleaned or not cleaned.isascii() or not cleaned.isdigit() or int(cleaned) <= 0:
        raise WebServiceError(
            t("Mã phiên bản (expected_run_number) không hợp lệ."),
            status=400,
            code="invalid_expected_run",
        )
    return int(cleaned)


def parse_optional_query_expected_language(query: dict[str, list[str]]) -> str | None:
    raw_values = query.get("expected_language")
    if raw_values is None:
        return None
    if len(raw_values) != 1:
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    cleaned = raw_values[0].strip()
    if not cleaned:
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    return parse_optional_expected_language({"expected_language": cleaned})


def parse_optional_header_expected_language(raw_header: str | None) -> str | None:
    if raw_header is None:
        return None
    cleaned = raw_header.strip()
    if not cleaned:
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    return parse_optional_expected_language({"expected_language": cleaned})


def _parse_content_length_header(raw_len: str | None, max_bytes: int) -> int:
    if raw_len is None:
        raise WebServiceError(
            t("Thiếu thông tin kích thước dữ liệu (Content-Length)."),
            status=411,
            code="length_required",
        )
    try:
        length = int(raw_len.strip())
    except ValueError as exc:
        raise WebServiceError(t("Content-Length không hợp lệ."), status=400, code="bad_length") from exc
    if length < 0:
        raise WebServiceError(t("Content-Length không hợp lệ."), status=400, code="bad_length")
    if length > max_bytes:
        limit_mb = f"{max_bytes / (1024 * 1024):.0f}"
        raise WebServiceError(
            t("Kích thước dữ liệu vượt quá giới hạn cho phép ({limit_mb} MB).", limit_mb=limit_mb),
            status=413,
            code="payload_too_large",
        )
    return length


async def _read_bounded_body(
    request: Request,
    *,
    max_bytes: int,
    expected_length: int | None = None,
) -> bytes:
    chunks: list[bytes] = []
    total = 0
    try:
        async for chunk in request.stream():
            if not chunk:
                continue
            total += len(chunk)
            if total > max_bytes:
                limit_mb = f"{max_bytes / (1024 * 1024):.0f}"
                raise WebServiceError(
                    t("Kích thước dữ liệu vượt quá giới hạn cho phép ({limit_mb} MB).", limit_mb=limit_mb),
                    status=413,
                    code="payload_too_large",
                )
            chunks.append(chunk)
    except ClientDisconnect as exc:
        raise WebServiceError(
            t("Kết nối tải lên bị ngắt giữa chừng trước khi nhận đủ dữ liệu."),
            status=400,
            code="incomplete_upload",
        ) from exc

    body = b"".join(chunks)
    if expected_length is not None and len(body) != expected_length:
        raise WebServiceError(
            t("Kết nối tải lên bị ngắt giữa chừng trước khi nhận đủ dữ liệu."),
            status=400,
            code="incomplete_upload",
        )
    return body


async def read_json_body(request: Request) -> dict[str, Any]:
    raw_len = request.headers.get("content-length")
    if raw_len is not None:
        if raw_len.strip() == "0":
            return {}
        expected_len = _parse_content_length_header(raw_len, _MAX_JSON_BYTES)
        raw = await _read_bounded_body(request, max_bytes=_MAX_JSON_BYTES, expected_length=expected_len)
    else:
        transfer_encoding = (request.headers.get("transfer-encoding") or "").strip().lower()
        if "chunked" not in transfer_encoding:
            return {}
        raw = await _read_bounded_body(request, max_bytes=_MAX_JSON_BYTES)

    if not raw.strip():
        return {}
    try:
        parsed: object = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as exc:
        raise WebServiceError(t("Nội dung JSON không hợp lệ."), status=400, code="invalid_json") from exc
    if not is_dict(parsed):
        raise WebServiceError(t("Nội dung JSON phải là một đối tượng."), status=400, code="invalid_json")
    return dict(parsed)


def _write_multipart_upload_temp(
    service: WebService,
    content_type: str,
    raw_body: bytes,
    max_bytes: int,
) -> tuple[str, Path, str | None]:
    header_prefix = f"Content-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8")
    message = BytesParser(policy=email_default_policy).parsebytes(header_prefix + raw_body)
    if not message.is_multipart():
        raise WebServiceError(t("Dữ liệu multipart không hợp lệ."), status=400, code="invalid_multipart")
    file_bytes: bytes | None = None
    raw_filename = ""
    title: str | None = None
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if name == "file":
            raw_filename = str(part.get_filename() or "")
            payload = part.get_payload(decode=True)
            if not isinstance(payload, bytes):
                raise WebServiceError(
                    t("Không đọc được nội dung tệp tải lên."),
                    status=400,
                    code="empty_upload",
                )
            if len(payload) > max_bytes:
                raise WebServiceError(
                    t(
                        "Tệp tải lên vượt quá giới hạn {limit_mb} MB.",
                        limit_mb=f"{max_bytes / (1024 * 1024):.0f}",
                    ),
                    status=413,
                    code="payload_too_large",
                )
            file_bytes = payload
        elif name == "title":
            payload = part.get_payload(decode=True)
            if isinstance(payload, bytes):
                candidate = payload.decode("utf-8", errors="replace").strip()
                if candidate:
                    title = candidate
    if file_bytes is None or not raw_filename:
        raise WebServiceError(
            t("Chưa chọn tệp EPUB hoặc PDF để tải lên."),
            status=400,
            code="missing_file",
        )
    if not file_bytes:
        raise WebServiceError(t("Tệp tải lên bị rỗng."), status=400, code="empty_upload")
    safe_filename, _ = sanitize_upload_filename(raw_filename)
    temp_path = service.create_temp_upload_path(safe_filename)
    try:
        temp_path.write_bytes(file_bytes)
    except BaseException:
        service.cleanup_temp_upload(temp_path)
        raise
    return safe_filename, temp_path, title


async def read_uploaded_file(request: Request, service: WebService) -> tuple[str, Path, str | None]:
    """Stream an uploaded EPUB/PDF into the server's isolated temporary upload folder."""
    max_bytes = service.max_upload_bytes
    content_type = request.headers.get("content-type", "")
    content_type_lower = content_type.lower()

    if content_type_lower.startswith("multipart/form-data"):
        limit_with_overhead = max_bytes + 128 * 1024
        length = _parse_content_length_header(request.headers.get("content-length"), limit_with_overhead)
        raw_body = await _read_bounded_body(
            request,
            max_bytes=limit_with_overhead,
            expected_length=length,
        )
        return await anyio.to_thread.run_sync(
            _write_multipart_upload_temp,
            service,
            content_type,
            raw_body,
            max_bytes,
        )

    # Direct binary upload (used by browser fetch for low-memory streaming)
    raw_filename = unquote(request.headers.get("x-file-name", "")).strip()
    if not raw_filename:
        raise WebServiceError(
            t("Thiếu tên tệp tải lên (X-File-Name)."),
            status=400,
            code="missing_filename",
        )
    safe_filename, _ = sanitize_upload_filename(raw_filename)
    raw_title = unquote(request.headers.get("x-project-title", "")).strip()
    title = raw_title or None
    length = _parse_content_length_header(request.headers.get("content-length"), max_bytes)
    if length == 0:
        raise WebServiceError(t("Tệp tải lên bị rỗng."), status=400, code="empty_upload")

    temp_path = await anyio.to_thread.run_sync(service.create_temp_upload_path, safe_filename)
    written = 0
    handle: BinaryIO | None = None
    try:
        opened_handle = cast(BinaryIO, await anyio.to_thread.run_sync(temp_path.open, "wb"))
        handle = opened_handle
        try:
            async for chunk in request.stream():
                if not chunk:
                    continue
                written += len(chunk)
                if written > max_bytes:
                    raise WebServiceError(
                        t(
                            "Tệp tải lên vượt quá giới hạn {limit_mb} MB.",
                            limit_mb=f"{max_bytes / (1024 * 1024):.0f}",
                        ),
                        status=413,
                        code="payload_too_large",
                    )
                await anyio.to_thread.run_sync(opened_handle.write, chunk)
        except ClientDisconnect as exc:
            raise WebServiceError(
                t("Kết nối tải lên bị ngắt giữa chừng trước khi nhận đủ dữ liệu."),
                status=400,
                code="incomplete_upload",
            ) from exc
        finally:
            await anyio.to_thread.run_sync(opened_handle.close)
            handle = None
        if written != length:
            raise WebServiceError(
                t("Kết nối tải lên bị ngắt giữa chừng trước khi nhận đủ dữ liệu."),
                status=400,
                code="incomplete_upload",
            )
    except BaseException:
        with anyio.CancelScope(shield=True):
            if handle is not None:
                try:
                    handle.close()
                except OSError:
                    pass
            service.cleanup_temp_upload(temp_path)
        raise
    return safe_filename, temp_path, title


async def _read_multipart_raw(
    request: Request,
    *,
    max_bytes: int,
    invalid_ct_message: str,
    allow_chunked: bool = False,
) -> tuple[str, bytes]:
    content_type = request.headers.get("content-type", "")
    if (
        "\r" in content_type
        or "\n" in content_type
        or not content_type.strip().lower().startswith("multipart/form-data")
    ):
        raise WebServiceError(invalid_ct_message, status=400, code="invalid_multipart")
    raw_len = request.headers.get("content-length")
    expected_length: int | None = None
    if raw_len is not None or not allow_chunked:
        length = _parse_content_length_header(raw_len, max_bytes)
        if length == 0:
            raise WebServiceError(
                t("Dữ liệu multipart không hợp lệ."),
                status=400,
                code="invalid_multipart",
            )
        expected_length = length
    else:
        transfer_encoding = (request.headers.get("transfer-encoding") or "").strip().lower()
        if "chunked" not in transfer_encoding:
            _parse_content_length_header(None, max_bytes)

    raw_body = await _read_bounded_body(
        request,
        max_bytes=max_bytes,
        expected_length=expected_length,
    )
    if not raw_body:
        raise WebServiceError(
            t("Dữ liệu multipart không hợp lệ."),
            status=400,
            code="invalid_multipart",
        )
    return content_type, raw_body


async def read_omni_voice_upload(request: Request) -> OmniCreatePayload:
    content_type, raw_body = await _read_multipart_raw(
        request,
        max_bytes=MAX_MULTIPART_REQUEST_BYTES,
        invalid_ct_message=t("Yêu cầu tải giọng OmniVoice phải dùng định dạng multipart/form-data."),
    )
    try:
        return await anyio.to_thread.run_sync(parse_omni_create_multipart, content_type, raw_body)
    except OmniUploadError as exc:
        raise WebServiceError(
            exc.message,
            status=exc.status,
            code=exc.code,
            details=exc.details,
        ) from exc


async def read_omni_voice_patch(request: Request) -> OmniPatchPayload:
    content_type, raw_body = await _read_multipart_raw(
        request,
        max_bytes=MAX_MULTIPART_REQUEST_BYTES,
        invalid_ct_message=t("Yêu cầu tải giọng OmniVoice phải dùng định dạng multipart/form-data."),
    )
    try:
        return await anyio.to_thread.run_sync(parse_omni_patch_multipart, content_type, raw_body)
    except OmniUploadError as exc:
        raise WebServiceError(
            exc.message,
            status=exc.status,
            code=exc.code,
            details=exc.details,
        ) from exc


async def read_m4b_export_payload(request: Request) -> M4bExportPayload:
    content_type, raw_body = await _read_multipart_raw(
        request,
        max_bytes=MAX_M4B_MULTIPART_BYTES,
        invalid_ct_message=t("Yêu cầu xuất M4B phải dùng định dạng multipart/form-data."),
        allow_chunked=True,
    )
    try:
        return await anyio.to_thread.run_sync(parse_m4b_export_multipart, content_type, raw_body)
    except M4bExportError as exc:
        raise WebServiceError(
            exc.message,
            status=exc.status,
            code=exc.code,
            details=exc.details,
        ) from exc
