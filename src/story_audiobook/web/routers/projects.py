"""Project listing, import, deletion, edition, volume upload, consent, and job routes."""

from __future__ import annotations

from http import HTTPStatus
from typing import Any

import anyio
from fastapi import APIRouter, Depends, Request, Response

from ..dependencies import get_web_service
from ..i18n import t
from ..middleware import decode_path_segment, require_mutation_guards
from ..requests import (
    parse_optional_header_expected_language,
    parse_optional_header_expected_run,
    parse_optional_query_expected_language,
    parse_optional_query_expected_run,
    parse_optional_volume_id,
    query_dict,
    read_json_body,
    read_uploaded_file,
)
from ..responses import json_response
from ..service import (
    WebService,
    WebServiceError,
    parse_optional_expected_ai,
    parse_optional_expected_language,
    parse_optional_expected_run,
)

__all__ = ["router"]

router = APIRouter()
_MUTATION_DEPS = [Depends(require_mutation_guards)]


@router.api_route("/api/projects", methods=["GET", "HEAD"])
def get_projects(service: WebService = Depends(get_web_service)) -> Response:
    return json_response(HTTPStatus.OK, {"projects": service.list_projects()})


@router.post("/api/projects/import-preview", dependencies=_MUTATION_DEPS)
async def post_projects_import_preview(
    request: Request,
    service: WebService = Depends(get_web_service),
) -> Response:
    _, temp_path, _ = await read_uploaded_file(request, service)
    try:
        source_language = await anyio.to_thread.run_sync(service.preview_import_source_language, temp_path)
    finally:
        with anyio.CancelScope(shield=True):
            service.cleanup_temp_upload(temp_path)
    return json_response(HTTPStatus.OK, {"source_language": source_language})


@router.post("/api/projects", dependencies=_MUTATION_DEPS)
@router.post("/api/projects/import", dependencies=_MUTATION_DEPS)
async def post_projects_import(
    request: Request,
    service: WebService = Depends(get_web_service),
) -> Response:
    safe_filename, temp_path, title = await read_uploaded_file(request, service)
    try:
        detail = await anyio.to_thread.run_sync(
            lambda: service.create_project_from_upload(
                safe_filename,
                temp_path,
                title=title,
                source_language=request.headers.get("X-Source-Language"),
                audio_language=request.headers.get("X-Audio-Language"),
            )
        )
    finally:
        with anyio.CancelScope(shield=True):
            service.cleanup_temp_upload(temp_path)
    return json_response(HTTPStatus.CREATED, detail)


@router.patch("/api/projects/import")
@router.delete("/api/projects/import")
def reject_projects_import_method() -> Response:
    raise WebServiceError(
        t("Phương thức HTTP không được hỗ trợ cho đường dẫn này."),
        status=405,
        code="method_not_allowed",
    )


@router.api_route("/api/projects/{project_id}", methods=["GET", "HEAD"])
def get_project_detail(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    vol_param = query.get("volume_id")
    if vol_param is not None:
        vol_id, use_saved = parse_optional_volume_id(vol_param[0])
    else:
        vol_id, use_saved = None, True
    detail = service.get_project_detail(pid, volume_id=vol_id, use_saved_volume=use_saved)
    return json_response(HTTPStatus.OK, detail)


@router.delete("/api/projects/{project_id}", dependencies=_MUTATION_DEPS)
def delete_project(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    status, payload = service.delete_project(pid)
    return json_response(status, payload)


@router.patch("/api/projects/{project_id}/edition", dependencies=_MUTATION_DEPS)
def patch_project_edition(
    request: Request,
    project_id: str,
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    if "expected_run_number" not in body or body.get("expected_run_number") is None:
        raise WebServiceError(
            t("Thiếu mã phiên bản hiện hành (expected_run_number). Hãy tải lại dự án trước khi thao tác."),
            status=400,
            code="missing_expected_run",
        )
    expected_run = parse_optional_expected_run(body)
    if "expected_language" not in body or body.get("expected_language") is None:
        raise WebServiceError(
            t("Thiếu mã ngôn ngữ kỳ vọng (expected_language). Hãy tải lại dự án trước khi thao tác."),
            status=400,
            code="missing_expected_language",
        )
    raw_expected_lang = body.get("expected_language")
    if not isinstance(raw_expected_lang, str) or not raw_expected_lang.strip():
        raise WebServiceError(
            t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
            status=400,
            code="invalid_expected_language",
        )
    expected_lang = parse_optional_expected_language({"expected_language": raw_expected_lang})
    raw_expected_source = body.get("expected_source_language")
    if raw_expected_source is not None and not isinstance(raw_expected_source, str):
        raise WebServiceError(
            t("Mã ngôn ngữ gốc kỳ vọng (expected_source_language) không hợp lệ."),
            status=400,
            code="invalid_expected_source_language",
        )
    raw_expected_tts = body.get("expected_tts_engine")
    if raw_expected_tts is not None and not isinstance(raw_expected_tts, str):
        raise WebServiceError(
            t("Tên bộ đọc kỳ vọng (expected_tts_engine) không hợp lệ."),
            status=400,
            code="invalid_expected_tts_engine",
        )
    if "volume_id" in body:
        vol_id, use_saved = parse_optional_volume_id(body.get("volume_id"))
    else:
        vol_id, use_saved = None, True
    edition_kwargs: dict[str, Any] = {
        "language": body.get("language"),
        "source_language": body.get("source_language") if "source_language" in body else None,
        "source_confirmed": body.get("source_confirmed") if "source_confirmed" in body else None,
        "volume_id": vol_id,
        "use_saved_volume": use_saved,
        "expected_run_number": expected_run,
        "expected_language": expected_lang,
        "expected_source_language": raw_expected_source,
        "expected_tts_engine": raw_expected_tts,
    }
    if "tts_engine" in body:
        edition_kwargs["tts_engine"] = body.get("tts_engine")
    detail = service.update_project_edition(pid, **edition_kwargs)
    return json_response(HTTPStatus.OK, detail)


@router.post("/api/projects/{project_id}/volumes", dependencies=_MUTATION_DEPS)
async def post_project_volume(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    safe_filename, temp_path, _ = await read_uploaded_file(request, service)
    try:
        query_expected_run = parse_optional_query_expected_run(query)
        header_expected_run = parse_optional_header_expected_run(
            request.headers.get("x-expected-run-number")
        )
        if (
            query_expected_run is not None
            and header_expected_run is not None
            and query_expected_run != header_expected_run
        ):
            raise WebServiceError(
                t("Mã phiên bản (expected_run_number) không hợp lệ."),
                status=400,
                code="invalid_expected_run",
            )
        expected_run = query_expected_run if query_expected_run is not None else header_expected_run

        query_expected_lang = parse_optional_query_expected_language(query)
        header_expected_lang = parse_optional_header_expected_language(
            request.headers.get("x-expected-language")
        )
        if (
            query_expected_lang is not None
            and header_expected_lang is not None
            and query_expected_lang != header_expected_lang
        ):
            raise WebServiceError(
                t("Mã ngôn ngữ kỳ vọng (expected_language) không hợp lệ."),
                status=400,
                code="invalid_expected_language",
            )
        expected_lang = query_expected_lang if query_expected_lang is not None else header_expected_lang

        detail = await anyio.to_thread.run_sync(
            lambda: service.append_volume_from_upload(
                pid,
                safe_filename,
                temp_path,
                expected_run_number=expected_run,
                expected_language=expected_lang,
            )
        )
    finally:
        with anyio.CancelScope(shield=True):
            service.cleanup_temp_upload(temp_path)
    return json_response(HTTPStatus.CREATED, detail)


@router.post("/api/projects/{project_id}/consent", dependencies=_MUTATION_DEPS)
def post_project_consent(
    request: Request,
    project_id: str,
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    endpoint = str(body.get("endpoint", "")).strip()
    if "volume_id" in body:
        vol_id, use_saved = parse_optional_volume_id(body.get("volume_id"))
    else:
        vol_id, use_saved = None, True
    expected_run = parse_optional_expected_run(body)
    expected_lang = parse_optional_expected_language(body)
    raw_model = body.get("model") if "model" in body else body.get("expected_model")
    expected_model = raw_model if isinstance(raw_model, str) else None
    raw_scope_rev = (
        body.get("scope_revision")
        if "scope_revision" in body
        else body.get("expected_scope_revision")
    )
    scope_rev = raw_scope_rev.strip() if isinstance(raw_scope_rev, str) and raw_scope_rev.strip() else None
    detail = service.grant_consent(
        pid,
        endpoint,
        volume_id=vol_id,
        use_saved_volume=use_saved,
        expected_run_number=expected_run,
        expected_model=expected_model,
        expected_language=expected_lang,
        scope_revision=scope_rev,
    )
    return json_response(HTTPStatus.OK, detail)


@router.post("/api/projects/{project_id}/run", dependencies=_MUTATION_DEPS)
def post_project_run(
    request: Request,
    project_id: str,
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    raw_mode = body.get("mode", "continue")
    mode = str(raw_mode).strip() if isinstance(raw_mode, str) else ""
    raw_phase = body.get("phase")
    phase = raw_phase.strip() if isinstance(raw_phase, str) and raw_phase.strip() else None
    raw_vol = body.get("volume_id")
    vol_id = parse_optional_volume_id(raw_vol)[0] if "volume_id" in body else None
    raw_ch = body.get("chapter_id")
    chapter_id: int | None = None
    if raw_ch is not None:
        if not isinstance(raw_ch, int) or isinstance(raw_ch, bool) or raw_ch <= 0:
            raise WebServiceError(
                t("Mã chương (chapter_id) không hợp lệ."),
                status=400,
                code="invalid_chapter",
            )
        chapter_id = raw_ch
    expected_run = parse_optional_expected_run(body)
    expected_lang = parse_optional_expected_language(body)
    raw_scope_rev = (
        body.get("scope_revision")
        if "scope_revision" in body
        else body.get("expected_scope_revision")
    )
    if raw_scope_rev is not None and not isinstance(raw_scope_rev, str):
        raise WebServiceError(
            t("Mã phiên bản phạm vi (scope_revision) không hợp lệ."),
            status=400,
            code="invalid_revision",
        )
    scope_rev = raw_scope_rev.strip() if isinstance(raw_scope_rev, str) and raw_scope_rev.strip() else None
    expected_endpoint, expected_model = parse_optional_expected_ai(body)
    raw_strategy = body.get("voice_strategy", "ai")
    voice_strategy = str(raw_strategy).strip() if isinstance(raw_strategy, str) else ""
    repair_speakers = body.get("repair_speakers") is True
    if "rerun" in body:
        raw_rerun = body.get("rerun")
        if not isinstance(raw_rerun, bool):
            raise WebServiceError(
                t("Tham số chạy lại (rerun) phải là giá trị boolean (true hoặc false)."),
                status=400,
                code="invalid_rerun",
            )
        rerun = raw_rerun
    else:
        rerun = False
    resume_id = body.get("resume_production_id")
    if resume_id is not None and (not isinstance(resume_id, str) or not resume_id.strip()):
        raise WebServiceError(t("Mã lần sản xuất không hợp lệ."), status=400, code="invalid_production")
    raw_retry_token = body.get("retry_token")
    if raw_retry_token is not None and not isinstance(raw_retry_token, str):
        raise WebServiceError(
            t("Mã xác nhận gửi lại (retry_token) không hợp lệ."),
            status=400,
            code="invalid_retry_token",
        )
    retry_token = (
        raw_retry_token.strip()
        if isinstance(raw_retry_token, str) and raw_retry_token.strip()
        else None
    )
    status_code, payload = service.start_run(
        pid,
        mode=mode,
        phase=phase,
        volume_id=vol_id,
        chapter_id=chapter_id,
        expected_run_number=expected_run,
        expected_language=expected_lang,
        scope_revision=scope_rev,
        expected_endpoint=expected_endpoint,
        expected_model=expected_model,
        voice_strategy=voice_strategy,
        repair_speakers=repair_speakers,
        rerun=rerun,
        retry_token=retry_token,
        resume_production_id=resume_id,
    )
    return json_response(status_code, payload)


@router.post("/api/projects/{project_id}/pause", dependencies=_MUTATION_DEPS)
def post_project_pause(
    request: Request,
    project_id: str,
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    if "volume_id" in body:
        vol_id, use_saved = parse_optional_volume_id(body.get("volume_id"))
    else:
        vol_id, use_saved = None, True
    expected_run = parse_optional_expected_run(body)
    raw_job_id = body.get("job_id")
    job_id = raw_job_id.strip() if isinstance(raw_job_id, str) and raw_job_id.strip() else None
    detail = service.pause_run(
        pid,
        expected_run_number=expected_run,
        job_id=job_id,
        volume_id=vol_id,
        use_saved_volume=use_saved,
    )
    return json_response(HTTPStatus.OK, detail)


@router.api_route("/api/projects/{project_id}/job", methods=["GET", "HEAD"])
def get_project_job(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    run_param = query.get("expected_run_number")
    expected_job_run: int | None = None
    if run_param is not None and run_param[0].strip():
        raw_r = run_param[0].strip()
        if not raw_r.isdigit() or int(raw_r) <= 0:
            raise WebServiceError(
                t("Mã phiên bản (expected_run_number) không hợp lệ."),
                status=400,
                code="invalid_expected_run",
            )
        expected_job_run = int(raw_r)
    return json_response(HTTPStatus.OK, service.get_project_job(pid, expected_run_number=expected_job_run))
