"""Status, settings, bundle detection, and readiness probe routes."""

from __future__ import annotations

from http import HTTPStatus
from typing import Any

from fastapi import APIRouter, Depends, Query, Request, Response

from ..dependencies import get_web_service
from ..i18n import t
from ..middleware import require_mutation_guards
from ..requests import parse_optional_query_expected_run, query_dict, read_json_body
from ..responses import json_response
from ..service import WebService, WebServiceError, parse_optional_expected_run

__all__ = ["router"]

router = APIRouter()
_MUTATION_DEPS = [Depends(require_mutation_guards)]


@router.api_route("/api/status", methods=["GET", "HEAD"])
def get_status(service: WebService = Depends(get_web_service)) -> Response:
    return json_response(HTTPStatus.OK, service.get_status())


@router.api_route("/api/usage/productions", methods=["GET", "HEAD"])
def get_productions(
    offset: int = Query(0, ge=0, le=2**31 - 1),
    limit: int = Query(30, ge=1, le=100),
    service: WebService = Depends(get_web_service),
) -> Response:
    return json_response(HTTPStatus.OK, service.get_usage_runs(offset=offset, limit=limit, productions=True))


@router.api_route("/api/usage/productions/{production_id}", methods=["GET", "HEAD"])
def get_production(production_id: str, service: WebService = Depends(get_web_service)) -> Response:
    return json_response(HTTPStatus.OK, service.get_usage_run(production_id, production=True))


@router.api_route("/api/usage/runs", methods=["GET", "HEAD"])
def get_usage_runs(
    offset: int = Query(0, ge=0, le=2**31 - 1),
    limit: int = Query(30, ge=1, le=100),
    service: WebService = Depends(get_web_service),
) -> Response:
    return json_response(HTTPStatus.OK, service.get_usage_runs(offset=offset, limit=limit))


@router.api_route("/api/usage/runs/{job_id}", methods=["GET", "HEAD"])
def get_usage_run(job_id: str, service: WebService = Depends(get_web_service)) -> Response:
    return json_response(HTTPStatus.OK, service.get_usage_run(job_id))


@router.api_route("/api/settings", methods=["GET", "HEAD"])
def get_settings(
    request: Request,
    service: WebService = Depends(get_web_service),
) -> Response:
    query = query_dict(request)
    pid_param = query.get("project_id")
    project_id = pid_param[0].strip() if pid_param and pid_param[0].strip() else None
    return json_response(HTTPStatus.OK, service.get_settings(project_id=project_id))


@router.post("/api/settings", dependencies=_MUTATION_DEPS)
def post_settings(
    request: Request,
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    query = query_dict(request)
    query_expected_run = parse_optional_query_expected_run(query)
    if query_expected_run is not None:
        if "expected_run_number" in body:
            body_expected_run = parse_optional_expected_run(body)
            if body_expected_run is not None and body_expected_run != query_expected_run:
                raise WebServiceError(
                    t("Mã phiên bản (expected_run_number) không hợp lệ."),
                    status=400,
                    code="invalid_expected_run",
                )
        body["expected_run_number"] = query_expected_run
    return json_response(HTTPStatus.OK, service.save_settings(body))


@router.post("/api/settings/detect-bundle", dependencies=_MUTATION_DEPS)
def post_detect_bundle(
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    return json_response(HTTPStatus.OK, service.detect_voice_bundle(body))


@router.post("/api/settings/probe/ai", dependencies=_MUTATION_DEPS)
def post_probe_ai(
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    return json_response(HTTPStatus.OK, service.probe_ai_settings(body))


@router.post("/api/settings/probe/tts", dependencies=_MUTATION_DEPS)
def post_probe_tts(
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    return json_response(HTTPStatus.OK, service.probe_tts_settings(body))


@router.post("/api/settings/probe/ffmpeg", dependencies=_MUTATION_DEPS)
def post_probe_ffmpeg(
    body: dict[str, Any] = Depends(read_json_body),
    service: WebService = Depends(get_web_service),
) -> Response:
    raw_pid = body.get("project_id")
    project_id = raw_pid.strip() if isinstance(raw_pid, str) and raw_pid.strip() else None
    return json_response(HTTPStatus.OK, service.probe_ffmpeg_settings(project_id=project_id))
