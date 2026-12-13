"""Range and HEAD audio streaming routes for chapter and merged audiobook files."""

from __future__ import annotations

from http import HTTPStatus

import anyio
from fastapi import APIRouter, Depends, Request, Response

from ..dependencies import get_web_service
from ..i18n import t
from ..middleware import decode_path_segment, require_mutation_guards
from ..requests import (
    parse_optional_volume_id,
    parse_path_digits_or_404,
    query_dict,
    read_m4b_export_payload,
)
from ..responses import json_response, serve_managed_audio_stream
from ..service import (
    WebService,
    WebServiceError,
    parse_optional_media_language,
    parse_optional_media_pins,
)

__all__ = ["router"]

router = APIRouter()


@router.api_route("/api/projects/{project_id}/chapters/{chapter_id}/audio", methods=["GET", "HEAD"])
def get_chapter_audio(
    request: Request,
    project_id: str,
    chapter_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    cid = parse_path_digits_or_404(decode_path_segment(request, chapter_id))
    query = query_dict(request)
    download = query.get("download", ["0"])[0] in {"1", "true", "yes"}
    expected_run, expected_rev = parse_optional_media_pins(query)
    language = parse_optional_media_language(query)
    return serve_managed_audio_stream(
        request,
        lambda: service.open_chapter_audio_stream(
            pid,
            cid,
            language=language,
            download=download,
            expected_run_number=expected_run,
            expected_audio_revision=expected_rev,
        ),
        download=download,
    )


@router.api_route("/api/projects/{project_id}/audio/merged", methods=["GET", "HEAD"])
def get_merged_audio(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    vol_param = query.get("volume_id")
    vol_id = parse_optional_volume_id(vol_param[0])[0] if vol_param is not None else None
    download = query.get("download", ["0"])[0] in {"1", "true", "yes"}
    expected_run, expected_rev = parse_optional_media_pins(query)
    language = parse_optional_media_language(query)
    return serve_managed_audio_stream(
        request,
        lambda: service.open_merged_audio_stream(
            pid,
            volume_id=vol_id,
            language=language,
            download=download,
            expected_run_number=expected_run,
            expected_audio_revision=expected_rev,
        ),
        download=download,
    )


@router.api_route("/api/projects/{project_id}/audio/merged/previous", methods=["GET", "HEAD"])
def get_previous_merged_audio(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    vol_param = query.get("volume_id")
    vol_id = parse_optional_volume_id(vol_param[0])[0] if vol_param is not None else None
    download = query.get("download", ["0"])[0] in {"1", "true", "yes"}
    expected_run, expected_rev = parse_optional_media_pins(query)
    language = parse_optional_media_language(query)
    return serve_managed_audio_stream(
        request,
        lambda: service.open_previous_merged_audio_stream(
            pid,
            volume_id=vol_id,
            language=language,
            download=download,
            expected_run_number=expected_run,
            expected_audio_revision=expected_rev,
        ),
        download=download,
    )


@router.post(
    "/api/projects/{project_id}/audio/m4b",
    dependencies=[Depends(require_mutation_guards)],
)
async def post_project_m4b(
    request: Request,
    project_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    query = query_dict(request)
    vol_param = query.get("volume_id")
    if vol_param is not None and len(vol_param) != 1:
        raise WebServiceError(t("Mã tập không hợp lệ."), status=400, code="invalid_volume")
    vol_id = parse_optional_volume_id(vol_param[0])[0] if vol_param is not None else None
    expected_run, expected_rev = parse_optional_media_pins(query)
    language = parse_optional_media_language(query)
    payload = await read_m4b_export_payload(request)
    result = await anyio.to_thread.run_sync(
        lambda: service.export_m4b(
            pid,
            payload,
            volume_id=vol_id,
            language=language,
            expected_run_number=expected_run,
            expected_audio_revision=expected_rev,
        )
    )
    return json_response(HTTPStatus.OK, result)


@router.api_route(
    "/api/projects/{project_id}/audio/m4b/downloads/{download_id}",
    methods=["GET", "HEAD"],
)
def get_m4b_download(
    request: Request,
    project_id: str,
    download_id: str,
    service: WebService = Depends(get_web_service),
) -> Response:
    pid = decode_path_segment(request, project_id)
    dl_id = decode_path_segment(request, download_id)
    return serve_managed_audio_stream(
        request,
        lambda: service.open_m4b_download_stream(pid, dl_id),
        download=True,
        content_type="audio/mp4",
    )
