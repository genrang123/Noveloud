"""MCP integration against temporary Studio libraries, never the user's default port."""

import asyncio
from contextlib import contextmanager
import sys
import threading

import pytest

from test_phase_rerun import _DynamicChat, _build_service_and_server, _wait_for

pytest.importorskip(
    "mcp.server.fastmcp", reason="Install the optional mcp extra to run MCP integration tests"
)

from mcp import ClientSession, StdioServerParameters  # noqa: E402
from mcp.client.stdio import stdio_client  # noqa: E402
from mcp.server.fastmcp.exceptions import ToolError  # noqa: E402
from story_audiobook.mcp_server import Studio, build_server  # noqa: E402


@contextmanager
def studio(tmp_path, monkeypatch):
    svc, server, thread, state, _ = _build_service_and_server(tmp_path, monkeypatch)
    try:
        yield svc, server.server_address[1], state
    finally:
        server.shutdown()
        server.server_close()
        thread.join(5)


def test_read_only_stdio_with_real_mcp_client(tmp_path, monkeypatch):
    async def exercise(port):
        params = StdioServerParameters(
            command=sys.executable, args=["-m", "story_audiobook.mcp_server", "--port", str(port)]
        )
        async with stdio_client(params) as streams, ClientSession(*streams) as session:
            info = await session.initialize()
            assert info.serverInfo.name == "StoryAudiobook"
            tools = (await session.list_tools()).tools
            assert {t.name for t in tools} == {
                "list_projects",
                "get_project",
                "get_job",
                "list_productions",
                "get_production",
            }
            assert all(t.annotations.readOnlyHint for t in tools)
            result = await session.call_tool("list_projects", {})
            assert not result.isError and result.structuredContent["projects"][0]["id"] == "rerun-book"
            args = {"project_id": "rerun-book"}
            result = await session.call_tool("get_project", {**args, "volume_id": 1})
            assert not result.isError, result.content
            view = result.structuredContent
            assert view["selected_volume_id"] == 1 and view["chapters"][0]["title"] == "Vol 1 Ch 1"
            assert len(view["phases"]) == 5 and len(view["volumes"]) == 2
            assert all(
                secret not in str(view)
                for secret in ("Alice stepped", "test-key", "http://", "csrf", "scope_token")
            )
            assert not (await session.call_tool("get_job", args)).isError
            assert (await session.call_tool("list_productions", {})).structuredContent["total"] == 0
            assert (await session.call_tool("get_project", {"project_id": "../settings"})).isError
            assert (await session.call_tool("get_project", {**args, "limit": 51})).isError
            assert (await session.call_tool("run_project", args)).isError

    with studio(tmp_path, monkeypatch) as (_, port, state):
        asyncio.run(exercise(port))
        assert state["calls"] == []


def _caller(port):
    server = build_server(port, controls=True, text=True)

    def call(name, **args):
        _, structured = asyncio.run(server.call_tool(name, args))
        return structured

    return call


def test_controls_scope_text_usage_and_approval_guards(tmp_path, monkeypatch):
    with studio(tmp_path, monkeypatch) as (svc, port, state):
        call = _caller(port)
        base = {"project_id": "rerun-book", "volume_id": 1}

        view = call("get_project", **base)
        start = {**base, "phase": "analyze", "scope_token": view["scope_token"]}
        with pytest.raises(ToolError, match="approval"):
            call("run_project", **start)
        with pytest.raises(ToolError, match="Scope changed"):
            call("run_project", **{**start, "volume_id": 2}, confirm=True)
        with pytest.raises(ToolError):
            call("run_project", **start, confirm="false")
        assert not state["calls"]
        result = call("run_project", **start, confirm=True)
        assert result["status"] == "started"
        _wait_for(lambda: not svc.get_project_job("rerun-book")["job"]["active"])
        job = call("get_job", project_id="rerun-book")["job"]
        assert job["status"] == "completed" and job["job_id"] == result["job_id"]
        with pytest.raises(ToolError, match="Scope changed"):
            call("run_project", **start, confirm=True)
        with pytest.raises(ToolError, match="approval"):
            call("pause_job", project_id="rerun-book", expected_run_number=1, job_id=job["job_id"])
        row = call("list_productions")["productions"][0]
        detail = call("get_production", production_id=row["production_id"])
        assert detail["phases"][0]["phase"] == "analyze"
        page = call(
            "read_chapter", project_id="rerun-book", chapter_id=1, expected_run_number=1, language="vi"
        )
        assert "Alice stepped" in page["rows"][0]["source_text"]
        with pytest.raises(ToolError, match="reader_revision"):
            call(
                "read_chapter",
                project_id="rerun-book",
                chapter_id=1,
                expected_run_number=1,
                language="vi",
                offset=1,
            )
        with pytest.raises(ToolError, match="409"):
            call(
                "read_chapter",
                project_id="rerun-book",
                chapter_id=1,
                expected_run_number=1,
                language="vi",
                offset=1,
                reader_revision="stale",
            )

        state.update(fail_kind="script_translation", fail_uncertain=True)
        translate = {**base, "phase": "translate", "confirm": True}
        call("run_project", **translate, scope_token=call("get_project", **base)["scope_token"])
        _wait_for(lambda: not svc.get_project_job("rerun-book")["job"]["active"])
        assert call("get_job", project_id="rerun-book")["job"]["status"] == "uncertain"
        before = len(state["calls"])
        with pytest.raises(ToolError, match="uncertain_confirmation_required"):
            call("run_project", **translate, scope_token=call("get_project", **base)["scope_token"])
        assert len(state["calls"]) == before


def test_pause_is_bound_to_live_job_and_run(tmp_path, monkeypatch):
    started, release = threading.Event(), threading.Event()
    complete = _DynamicChat.complete

    def hold(self, *args, **kwargs):
        started.set()
        assert release.wait(30)
        return complete(self, *args, **kwargs)

    monkeypatch.setattr(_DynamicChat, "complete", hold)
    with studio(tmp_path, monkeypatch) as (svc, port, _):
        call = _caller(port)
        base = {"project_id": "rerun-book", "volume_id": 0}
        view = call("get_project", **base)
        assert view["selected_volume_id"] is None
        try:
            result = call(
                "run_project", **base, phase="continue", confirm=True, scope_token=view["scope_token"]
            )
            assert started.wait(10)
            pause = {"project_id": "rerun-book", "confirm": True}
            with pytest.raises(ToolError, match="stale_run"):
                call("pause_job", **pause, expected_run_number=2, job_id=result["job_id"])
            with pytest.raises(ToolError, match="stale_job"):
                call("pause_job", **pause, expected_run_number=1, job_id="wrong")
            job = call("pause_job", **pause, expected_run_number=1, job_id=result["job_id"])
            assert job["status"] == "pausing"
        finally:
            release.set()
            _wait_for(lambda: not svc.get_project_job("rerun-book")["job"]["active"])
        assert call("get_job", project_id="rerun-book")["job"]["status"] == "paused"


def test_errors_do_not_disclose_retry_tokens_or_repeat_writes(monkeypatch):
    client = Studio(8765)
    calls = []

    def response(path, headers, body=None):
        calls.append(path)
        if path == "/":
            return 200, b'<meta name="csrf-token" content="private">'
        assert headers["X-CSRF-Token"] == "private"
        return 409, b'{"code":"uncertain_confirmation_required","details":{"retry_token":"secret"}}'

    monkeypatch.setattr(client, "_http", response)
    with pytest.raises(ToolError) as err:
        client.api("/api/projects/sample/run", body={"mode": "continue"})
    assert "uncertain_confirmation_required" in str(err.value) and "secret" not in str(err.value)
    assert len(calls) == 2


def test_connection_lost_after_post_does_not_retry(monkeypatch):
    calls = []

    class Connection:
        def __init__(self, host, port, timeout):
            assert host == "127.0.0.1" and port == 8765

        def request(self, method, path, body, headers):
            calls.append(method)
            if method == "POST":
                raise ConnectionResetError("private diagnostics")

        def getresponse(self):
            return self

        status = 200

        def read(self):
            return b'<meta name="csrf-token" content="token">'

        def close(self):
            pass

    monkeypatch.setattr("story_audiobook.mcp_server.HTTPConnection", Connection)
    with pytest.raises(ToolError, match="Check get_job") as err:
        Studio(8765).api("/api/projects/sample/run", body={"mode": "continue"})
    assert "private" not in str(err.value)
    assert calls == ["GET", "POST"]
