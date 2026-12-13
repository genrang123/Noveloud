from __future__ import annotations

import ctypes
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from dataclasses import FrozenInstanceError
import http.client
import http.server
import io
import json
import socket
import sqlite3
import sys
import threading
import uuid
from typing import Any
from unittest.mock import ANY, Mock

import pytest

from story_audiobook.pipeline.backend import Runner
from story_audiobook.chat.chat_client import (
    ChatClient,
    ChatConfig,
    ChatError,
    ChatSchemaError,
    _InterruptibleRead,
    complete_unit,
    endpoint_url,
    get_secret,
    is_retryable_output,
    normalize_base_url,
    set_secret,
)
from story_audiobook.chat.token_usage import record_usage
from story_audiobook.chat.diagnostics import record_failure
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project


@pytest.mark.parametrize('fault', ['reset', 'timeout', 'tls', 'incomplete', 'eof', 'send', 'headers', 'connect'])
def test_transport_failure_log_preserves_safe_cause_and_stream_progress(monkeypatch, tmp_path, fault):
    import ssl
    import story_audiobook.chat.chat_client as chat_module

    secret = 'PRIVATE_API_KEY'
    body = (
        b'data: {"id":"chatcmpl-router-123","choices":[{"delta":{"reasoning_content":"private thought"}}]}\n\n'
        b'data: {"choices":[{"delta":{"content":"partial output"}}]}\n\n'
    )
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    original = conn.getresponse.side_effect
    error = ConnectionResetError(10054, secret)
    error.winerror = 10054
    if fault == 'timeout':
        error = TimeoutError(secret)
    elif fault == 'tls':
        error = ssl.SSLError(1, secret)
        error.library, error.reason = 'SSL', 'UNEXPECTED_EOF_WHILE_READING'
    elif fault == 'incomplete':
        error = http.client.IncompleteRead(secret.encode(), 42)
    monkeypatch.setattr(chat_module, '_CAPTURE_LIMIT', 32)
    monkeypatch.setattr(chat_module, '_MAX_CONNECTION_RETRIES', 0)

    def response():
        reply = original()
        reply.headers['X-Request-ID'] = 'router-123'
        reply.headers['X-Correlation-ID'] = secret
        reply.headers['CF-Ray'] = 'unsafe/value'
        if fault not in ('send', 'headers', 'connect', 'eof'):
            reply.readline = Mock(side_effect=[*body.splitlines(keepends=True), error])
        return reply

    conn.getresponse.side_effect = response
    if fault == 'send':
        conn.request.side_effect = error
    elif fault == 'headers':
        conn.getresponse.side_effect = error
    elif fault == 'connect':
        monkeypatch.undo()
        monkeypatch.setattr(chat_module, '_MAX_CONNECTION_RETRIES', 0)
        monkeypatch.setattr(ChatClient, '_connect', Mock(side_effect=error))
    client = ChatClient(ChatConfig('https://example.test/v1', 'm', streaming=True), api_key=secret)
    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Translate', {}, {}, kind='script_translation', chapter=3, unit=0)
    path = record_failure(tmp_path, failure.value, stage='script_translation')
    row = json.loads(path.read_text(encoding='utf-8'))
    metadata = row['transport']
    assert row['chapter'] == 3 and row['unit'] == 0
    assert row['uncertain'] is (fault != 'connect')
    assert metadata['phase'] == (fault if fault in ('connect', 'send', 'headers') else 'receive')
    assert metadata['streaming'] is True and metadata['timeout_seconds'] == 300
    assert metadata['started_utc'].endswith('+00:00')
    if fault in ('reset', 'timeout', 'tls', 'incomplete', 'eof'):
        assert metadata['http_status'] == 200 and metadata['response_format'] == 'sse'
        assert metadata['x-request-id'] == 'router-123'
        assert 'x-correlation-id' not in metadata and 'cf-ray' not in metadata
        assert metadata['server_response_id'] == 'chatcmpl-router-123'
        assert metadata['received_bytes'] == len(body)
        assert metadata['events'] == 2
        assert metadata['content_bytes'] == len('partial output')
        assert metadata['reasoning_chars'] == len('private thought')
        assert metadata['done'] is False and metadata['eof'] is (fault == 'eof')
        assert metadata['last_read_ms'] >= metadata['last_event_ms'] >= 0
        assert row['response_truncated'] is True
    if fault == 'eof':
        assert 'error' not in metadata
        assert row['reason'] == 'Chat stream ended before completion'
    else:
        assert metadata['error']['type'] == type(error).__name__
        if fault in ('reset', 'send', 'headers', 'connect'):
            assert metadata['error']['errno'] == metadata['error']['winerror'] == 10054
        elif fault == 'tls':
            assert metadata['error']['reason'] == 'UNEXPECTED_EOF_WHILE_READING'
            assert metadata['error']['library'] == 'SSL'
        elif fault == 'incomplete':
            assert metadata['error']['partial_bytes'] == len(secret)
            assert metadata['error']['expected_bytes'] == 42
    log = path.read_text(encoding='utf-8')
    assert all(value not in log for value in (secret, 'private thought', 'partial output', 'unsafe/value'))
    if fault != 'connect':
        conn.request.assert_called_once()


@pytest.mark.parametrize('terminator', [b'data: [DONE]\n\n', b''])
def test_stream_completion_metadata_distinguishes_done_from_eof(monkeypatch, terminator):
    body = b'data: {"choices":[{"delta":{"content":"{}"},"finish_reason":"stop"}]}\n\n' + terminator
    _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    client = ChatClient(ChatConfig('https://example.test/v1', 'm', streaming=True))
    result, capture = complete_unit(client, 'Translate', {}, {}, kind='script_translation')
    assert result == {}
    assert capture.transport['done'] is bool(terminator)
    assert capture.transport['eof'] is (not terminator)
    assert capture.transport['received_bytes'] == len(body) - int(bool(terminator))
    assert capture.finish_reason == 'stop'


def test_nonstream_incomplete_http_body_logs_counts_without_partial_payload(monkeypatch, tmp_path):
    conn = _mock_chat_reply(monkeypatch, 'application/json', b'{}')
    wire = (b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n'
            b'15\r\nPRIVATE_PARTIAL_CHUNK\r\n')
    reply = http.client.HTTPResponse(Mock(makefile=Mock(return_value=io.BytesIO(wire))))
    reply.begin()
    conn.getresponse.side_effect = None
    conn.getresponse.return_value = reply
    client = ChatClient(ChatConfig('https://example.test/v1', 'm', streaming=False))
    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Translate', {}, {}, kind='script_translation')
    path = record_failure(tmp_path, failure.value, stage='script_translation')
    metadata = json.loads(path.read_text(encoding='utf-8'))['transport']
    assert metadata['error'] == {'type': 'IncompleteRead', 'partial_bytes': 21}
    assert metadata['response_format'] == 'non_sse'
    assert 'PRIVATE_PARTIAL_CHUNK' not in path.read_text(encoding='utf-8')


class _LoopbackServer:
    def __init__(self, handler_cls: type[http.server.BaseHTTPRequestHandler]) -> None:
        self._server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
        self._server.daemon_threads = True
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    def url(self, path: str = "") -> str:
        return f"http://127.0.0.1:{self.port}{path}"

    def __enter__(self) -> _LoopbackServer:
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=2.0)


def _read_json_body(handler: http.server.BaseHTTPRequestHandler) -> dict[str, Any]:
    length = int(handler.headers.get("Content-Length", "0"))
    raw = handler.rfile.read(length)
    return json.loads(raw.decode("utf-8"))


def _write_json(handler: http.server.BaseHTTPRequestHandler, status: int, body: Any) -> None:
    encoded = json.dumps(body).encode("utf-8")
    handler.send_response(status)
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(encoded)))
    handler.end_headers()
    handler.wfile.write(encoded)


@pytest.fixture(autouse=True)
def _skip_connection_retry_delay(monkeypatch):
    monkeypatch.setattr('story_audiobook.chat.chat_client._CONNECTION_RETRY_DELAY', 0.0)


@pytest.mark.parametrize('status', [504, 200])
def test_failed_unit_preserves_gateway_body_outside_metadata(tmp_path, status):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            _read_json_body(self)
            _write_json(self, status, {'error': 'private body with secret-token'})

    with _LoopbackServer(Handler) as srv:
        on_usage = Mock()
        client = ChatClient(ChatConfig(srv.url(), 'm'), 'secret-token', on_usage=on_usage)
        with pytest.raises(ChatError) as failure:
            complete_unit(client, 'Analyze', {'text': 'request only'}, {}, kind='analyze')
    on_usage.assert_called_once_with('analyze', None, None, ANY)
    assert failure.value.uncertain == (status == 504)
    log = record_failure(tmp_path, failure.value, stage='analyze', chapter=9, unit=24970, attempt=1)
    metadata = log.read_text(encoding='utf-8')
    row = json.loads(metadata)
    assert 'private body' not in metadata and not row['response_truncated']
    assert (tmp_path / row['response_file']).read_bytes() == b'{"error": "private body with [REDACTED]"}'
    context = on_usage.call_args.args[3]
    assert row['request_id'] == context['request_id']
    assert uuid.UUID(hex=context['request_id']).hex == context['request_id']


@pytest.mark.parametrize('streaming', [False, True])
def test_output_limit_keeps_usage_and_response_with_one_request(monkeypatch, tmp_path, streaming):
    usage = {'prompt_tokens': 42, 'completion_tokens': 16}
    if streaming:
        events = [{'choices': [{'delta': {'content': '{"ok":true}'}, 'finish_reason': 'length'}]},
                  {'choices': [], 'usage': usage}]
        body = b''.join(b'data: ' + json.dumps(event).encode() + b'\n\n' for event in events) + b'data: [DONE]\n\n'
    else:
        body = json.dumps({'choices': [{'message': {'content': '{"ok":true}'}, 'finish_reason': 'length'}],
                           'usage': usage}).encode()
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream' if streaming else 'application/json', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig('https://9router.sondoan.dev/v1' if streaming else
                                   'http://127.0.0.1:8080', 'm'), on_usage=on_usage)
    with pytest.raises(ChatError, match='output token limit') as failure:
        complete_unit(client, 'Analyze', {'text': 'Private source'}, {}, kind='prescan', chapter=7, unit=0)
    assert not is_retryable_output(failure.value, True)
    assert failure.value._unit_response.finish_reason == 'length'
    conn.request.assert_called_once()
    on_usage.assert_called_once_with('prescan', 42, 16, ANY)
    log = record_failure(tmp_path, failure.value, stage='prescan', attempt=1)
    row = json.loads(log.read_text(encoding='utf-8'))
    context = on_usage.call_args.args[3]
    assert row['request_id'] == context['request_id']
    assert (row['chapter'], row['unit']) == (7, 0)
    assert (tmp_path / row['response_file']).read_bytes() == (body[:-1] if streaming else body)
    assert row['request_id'] not in conn.request.call_args.kwargs['body'].decode()


@pytest.mark.parametrize('effort', ['low', 'medium', 'high'])
@pytest.mark.parametrize('hostname', ['9router.sondoan.dev', 'api.example.test'])
@pytest.mark.parametrize('mode', ['prompt', 'json_schema'])
@pytest.mark.parametrize('streaming', [False, True])
def test_explicit_streaming_choice_overrides_endpoint_default(monkeypatch, hostname, mode, streaming, effort):
    usage = {'prompt_tokens': 5, 'completion_tokens': 2}
    if streaming:
        events = [{'choices': [{'delta': {'content': '{"ok":true}'}, 'finish_reason': 'stop'}]},
                  {'choices': [], 'usage': usage}]
        body = b''.join(b'data: ' + json.dumps(event).encode() + b'\n\n' for event in events) + b'data: [DONE]\n\n'
    else:
        body = json.dumps({'choices': [{'message': {'content': '{"ok":true}'}, 'finish_reason': 'stop'}],
                           'usage': usage}).encode()
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream' if streaming else 'application/json', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig(f'https://{hostname}/v1', 'm', mode, streaming=streaming,
                                 reasoning_effort=effort), on_usage=on_usage)
    schema = {'type': 'object', 'properties': {'ok': {'type': 'boolean'}}, 'required': ['ok']}
    assert client.complete('Classify', {}, schema, kind='scene') == {'ok': True}
    on_usage.assert_called_once_with('scene', 5, 2, ANY)
    request = json.loads(conn.request.call_args.kwargs['body'])
    assert request['stream'] is streaming
    assert request['reasoning_effort'] == effort
    assert conn.request.call_args.kwargs['headers']['Accept'] == (
        'text/event-stream' if streaming else 'application/json')
    if streaming:
        assert request['stream_options'] == {'include_usage': True}
    else:
        assert 'stream_options' not in request
    if hostname == '9router.sondoan.dev':
        assert json.dumps(schema, separators=(',', ':')) in request['messages'][0]['content']


@pytest.mark.parametrize('streaming', [0, 1, 'true', [], {}])
def test_chat_config_rejects_non_boolean_streaming(streaming):
    with pytest.raises(ValueError, match='Streaming must be a boolean'):
        ChatConfig('http://127.0.0.1:8080', 'm', streaming=streaming)


@pytest.mark.parametrize('effort', [None, '', 'minimal', 'HIGH', True, 1, [], {}])
def test_chat_config_rejects_invalid_reasoning_effort(effort):
    with pytest.raises(ValueError, match='Reasoning effort must be one of'):
        ChatConfig('http://127.0.0.1:8080', 'm', reasoning_effort=effort)


def test_normalize_base_url_valid_cases(monkeypatch: pytest.MonkeyPatch) -> None:
    assert normalize_base_url("https://api.openai.com/v1/") == "https://api.openai.com/v1"
    assert normalize_base_url("  https://API.Example.COM:8443/custom/v2/// ") == (
        "https://api.example.com:8443/custom/v2"
    )
    assert normalize_base_url("https://api.openai.com/") == "https://api.openai.com"
    assert normalize_base_url("http://127.0.0.1:8080/v1/") == "http://127.0.0.1:8080/v1"
    assert normalize_base_url("http://127.0.1.5:11434") == "http://127.0.1.5:11434"
    assert normalize_base_url("http://[::1]:8080/v1/") == "http://[::1]:8080/v1"

    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, port, type=0: [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", port))],
    )
    assert normalize_base_url("http://localhost:11434/v1/") == "http://localhost:11434/v1"


@pytest.mark.parametrize(
    "raw",
    [
        "",
        "   ",
        "not-a-url",
        "ftp://example.com/v1",
        "http://example.com/v1",
        "http://192.168.1.25:8080/v1",
        "http://0.0.0.0:8080/v1",
        "https://api.openai.com/v1?foo=bar",
        "https://api.openai.com/v1?",
        "https://api.openai.com/v1#section",
        "https://api.openai.com/v1#",
        "https://user:secret-token@api.openai.com/v1",
        "https://user@api.openai.com/v1",
        "https://api.openai.com:0/v1",
        "https://api.openai.com:99999/v1",
        "https://api.openai.com/v1\nHeader: bad",
    ],
)
def test_normalize_base_url_rejects_invalid(raw: str) -> None:
    with pytest.raises(ValueError) as exc_info:
        normalize_base_url(raw)
    assert "secret-token" not in str(exc_info.value)


def test_normalize_base_url_rejects_non_loopback_localhost(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, port, type=0: [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("10.20.30.40", port))],
    )
    with pytest.raises(ValueError):
        normalize_base_url("http://localhost:8080/v1")

    def _raise_gai(*_args: Any, **_kwargs: Any) -> list[Any]:
        raise socket.gaierror("name resolution failed")

    monkeypatch.setattr(socket, "getaddrinfo", _raise_gai)
    with pytest.raises(ValueError):
        normalize_base_url("http://localhost:8080/v1")


def test_endpoint_url_appends_chat_completions() -> None:
    assert endpoint_url("https://api.openai.com/v1/") == "https://api.openai.com/v1/chat/completions"
    assert endpoint_url("http://127.0.0.1:8080") == "http://127.0.0.1:8080/chat/completions"


def test_chat_config_is_frozen_and_validated() -> None:
    cfg = ChatConfig(base_url="http://127.0.0.1:8080/v1/", model="  qwen2.5  ")
    assert cfg.base_url == "http://127.0.0.1:8080/v1"
    assert cfg.model == "qwen2.5"
    assert cfg.mode == "prompt"
    assert cfg.reasoning_effort == 'medium'

    with pytest.raises(FrozenInstanceError):
        cfg.model = "other"  # type: ignore[misc]

    with pytest.raises(ValueError):
        ChatConfig(base_url="http://example.com/v1", model="gpt-4o-mini")
    with pytest.raises(ValueError):
        ChatConfig(base_url="http://127.0.0.1:8080", model="   ")
    with pytest.raises(ValueError):
        ChatConfig(base_url="http://127.0.0.1:8080", model="model", mode="invalid")


def test_usage_survives_invalid_content_and_missing_counts() -> None:
    replies = iter([{"prompt_tokens": 35, "completion_tokens": 9, "total_tokens": 44},
                    {"prompt_tokens": 0, "completion_tokens": True}, None])
    seen = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            _read_json_body(self)
            _write_json(self, 200, {"usage": next(replies), "choices": []})

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), "m"), on_usage=lambda *usage: seen.append(usage))
        for _ in range(3):
            with pytest.raises(ChatError, match="missing choices"):
                client.complete("Translate", {}, kind="translate")
    assert [usage[:3] for usage in seen] == [("translate", 35, 9), ("translate", 0, None), ("translate", None, None)]


def test_shared_client_attributes_overlapping_analysis_and_probe() -> None:
    responses_ready = threading.Barrier(2, timeout=5)
    on_usage = Mock()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            payload = json.loads(_read_json_body(self)["messages"][1]["content"])
            tokens = 2 if payload == {"probe": "connectivity"} else 19
            responses_ready.wait()
            _write_json(self, 200, {"choices": [{"message": {"content": '{"ok": true}'}}],
                                    "usage": {"prompt_tokens": tokens, "completion_tokens": 1}})

    with _LoopbackServer(Handler) as srv, ThreadPoolExecutor(max_workers=2) as pool:
        client = ChatClient(ChatConfig(srv.url(), "m"), on_usage=on_usage)
        analysis = pool.submit(complete_unit, client, "Analyze", {"text": "Story"}, {}, kind="analyze", chapter=9, unit=0)
        probe = pool.submit(client.probe)
        assert analysis.result()[0] == {"ok": True}
        assert probe.result() is None

    assert sorted(call.args[:3] for call in on_usage.call_args_list) == [("analyze", 19, 1), ("probe", 2, 1)]
    contexts = {call.args[0]: call.args[3] for call in on_usage.call_args_list}
    assert contexts['analyze']['request_id'] != contexts['probe']['request_id']
    assert (contexts['analyze']['chapter'], contexts['analyze']['unit']) == (9, 0)
    assert (contexts['probe']['chapter'], contexts['probe']['unit']) == (None, None)


@pytest.mark.parametrize('disconnects', [0, 1])
def test_script_retries_record_each_attempt_and_save_once(tmp_path, disconnects) -> None:
    text = "A short story."
    source = tmp_path / "source.txt"
    source.write_text(text, encoding="utf-8")
    generation_sent = False
    on_usage = Mock()
    usage_path = tmp_path / 'token-usage.db'

    def save_usage(kind, incoming, outgoing, context):
        on_usage(kind, incoming, outgoing, context)
        record_usage(usage_path, kind, incoming, outgoing, **context)

    remaining_disconnects = disconnects

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            nonlocal remaining_disconnects
            nonlocal generation_sent
            payload = json.loads(_read_json_body(self)["messages"][1]["content"])
            if remaining_disconnects:
                remaining_disconnects -= 1
                self.close_connection = True
                return
            repair = 'allowed_fields' in payload
            translation = 'segments' in payload
            if translation:
                result = {'translations': [{'id': row['id'], 'text_vi': 'Một câu chuyện ngắn.'}
                                            for row in payload['segments']]}
            elif repair:
                assert 'source_text' not in payload and 'text_vi' not in json.dumps(payload)
                result = {'patches': [{'path': '/segments/0/speaker_id', 'value': 'n'}]}
            else:
                assert not generation_sent, 'A paid candidate must not regenerate the chapter'
                generation_sent = True
                result = {
                    "pov_type": "third_person", "pov_character_id": None,
                    "segments": [{"first": 1, "last": len(payload["sentences"]),
                                  "type": "narration", "speaker_id": "BAD", "emotion": "neutral",
                                  "pov_type": "third_person", "pov_character_id": None,
                                  "addressee_kind": "unknown", "addressee_id": None}],
                    "temp_entities": [], "facts": [], "aliases": [], "pauses": [],
                }
            _write_json(self, 200, {"choices": [{"message": {"content": json.dumps(result)}}],
                                    "usage": {"prompt_tokens": 55 if repair else 31, "completion_tokens": 7}})

    with _LoopbackServer(Handler) as srv, Project(tmp_path / "book", create=True) as project:
        client = ChatClient(ChatConfig(srv.url(), "m"), on_usage=save_usage)
        project.import_book(source, [DraftChapter("Chapter 1", text)])
        project.allow_endpoint(client.config.base_url)
        runner = Runner(project)
        if disconnects:
            from story_audiobook.pipeline.backend import UncertainError
            with pytest.raises(UncertainError):
                runner.run("analyze", "", 1, chat=client)
            assert on_usage.call_count == 1
            runner.run("analyze", "", 1, chat=client, retry_uncertain=True)
        else:
            runner.run("analyze", "", 1, chat=client)
        assert project.status(1, "analyze", "") == "done"
        runner.run("translate", "vi", 1, chat=client)
        assert project.spans(1, "vi")[0].translation == "Một câu chuyện ngắn."
        rows = [json.loads(line) for line in (project.root / 'chat-errors.jsonl').read_text(encoding='utf-8').splitlines()]
        contexts = [call.args[3] for call in on_usage.call_args_list]
        assert len({context['request_id'] for context in contexts}) == 3 + disconnects
        assert [row['request_id'] for row in rows] == [context['request_id'] for context in contexts[:1 + disconnects]]
        assert all((context['chapter'], context['unit']) == (1, 0) for context in contexts)
        with closing(sqlite3.connect(usage_path)) as db:
            for row in rows:
                assert db.execute('SELECT kind,chapter,unit FROM attempts WHERE request_id=?',
                                  (row['request_id'],)).fetchone() == ('script', 1, 0)

    assert [call.args[:3] for call in on_usage.call_args_list] == (
        [("script", None, None)] * disconnects
        + [("script", 31, 7), ("script", 55, 7), ("script_translation", 31, 7)]
    )


def test_chat_client_prompt_and_json_schema_modes() -> None:
    captured: list[tuple[str, str | None, dict[str, Any]]] = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            body = _read_json_body(self)
            captured.append((self.path, self.headers.get("Authorization"), body))
            payload = json.loads(body["messages"][1]["content"])
            result = {"ok": True} if "probe" in payload else {"ok": True, "speaker": "narrator"}
            content = json.dumps(result)
            if "response_format" not in body:
                content = f"```json\n{content}\n```"
            _write_json(self, 200, {"choices": [{"message": {"content": content}}]})

    schema = {
        "type": "object",
        "properties": {"ok": {"type": "boolean"}, "speaker": {"type": "string"}},
        "required": ["ok", "speaker"],
        "additionalProperties": False,
    }

    with _LoopbackServer(Handler) as srv:
        prompt_client = ChatClient(
            ChatConfig(base_url=srv.url("/custom/v1/"), model="local-model", mode="prompt"),
            api_key="",
        )
        prompt_out = prompt_client.complete("Classify speaker", {"text": "Hello"}, schema=schema, kind="analyze")
        assert prompt_out == {"ok": True, "speaker": "narrator"}
        prompt_client.probe()

        schema_client = ChatClient(
            ChatConfig(base_url=srv.url("/custom/v1"), model="strict-model", mode="json_schema"),
            api_key="sk-test-secret",
        )
        assert "sk-test-secret" not in repr(schema_client)
        schema_out = schema_client.complete("Classify speaker", {"text": "Hello"}, schema=schema, kind="analyze")
        assert schema_out == {"ok": True, "speaker": "narrator"}
        schema_client.probe()

    assert all(body["max_tokens"] == 131072 for _, _, body in captured)
    assert all(body['reasoning_effort'] == 'medium' for _, _, body in captured)
    assert captured[0][0] == "/custom/v1/chat/completions"
    assert captured[0][1] is None
    assert "response_format" not in captured[0][2]
    assert "tools" not in captured[0][2]

    assert captured[2][0] == "/custom/v1/chat/completions"
    assert captured[2][1] == "Bearer sk-test-secret"
    assert captured[2][2]["response_format"] == {
        "type": "json_schema",
        "json_schema": {"name": "response", "strict": True, "schema": schema},
    }


@pytest.mark.parametrize("mode", ["prompt", "json_schema"])
def test_chat_client_selects_strict_only_for_all_required_schemas(mode: str) -> None:
    captured: list[dict[str, Any]] = []
    segment_schema = {
        "type": "object",
        "properties": {"text_vi": {"type": "string"}, "emotion": {"type": "string"}},
        "required": ["text_vi", "emotion"],
        "additionalProperties": False,
    }
    optional_schema = {**segment_schema, "required": ["text_vi"]}
    full_segment = {"text_vi": "Xin chào.", "emotion": "neutral"}
    compact_segment = {"text_vi": "Xin chào."}
    cases: list[tuple[dict[str, Any], dict[str, Any], bool]] = [
        (segment_schema, full_segment, True),
        (optional_schema, compact_segment, False),
        ({"type": "object", "properties": {"emotion": {"type": "string"}}}, {}, False),
        (
            {
                "type": "object", "properties": {"segment": optional_schema},
                "required": ["segment"], "additionalProperties": False,
            },
            {"segment": compact_segment}, False,
        ),
        (
            {
                "type": "object", "properties": {"segments": {"type": "array", "items": segment_schema}},
                "required": ["segments"], "additionalProperties": False,
            },
            {"segments": [full_segment]}, True,
        ),
        (
            {
                "type": "object", "properties": {"segments": {"type": "array", "items": optional_schema}},
                "required": ["segments"], "additionalProperties": False,
            },
            {"segments": [compact_segment]}, False,
        ),
        (
            {"type": "object", "additionalProperties": optional_schema},
            {"segment": compact_segment}, False,
        ),
        (
            {
                "type": "object", "properties": {"listener": {"type": ["string", "null"]}},
                "required": ["listener"], "additionalProperties": False,
            },
            {"listener": None}, True,
        ),
    ]
    replies = iter(result for _, result, _ in cases)

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            captured.append(_read_json_body(self))
            _write_json(self, 200, {"choices": [{"message": {"content": json.dumps(next(replies))}}]})

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), "local-model", mode=mode))
        for schema, result, _ in cases:
            assert client.complete("Return the script", {}, schema=schema, kind="script") == result

    assert len(captured) == len(cases)
    for body, (schema, _, strict) in zip(captured, cases):
        if mode == "prompt":
            assert "response_format" not in body
            assert body["messages"][0]["content"].endswith(
                "\nRequired JSON schema:\n" + json.dumps(schema, ensure_ascii=False, allow_nan=False, separators=(',', ':'))
            )
        else:
            assert body["response_format"] == {
                "type": "json_schema",
                "json_schema": {"name": "response", "strict": strict, "schema": schema},
            }


@pytest.mark.parametrize("mode", ["prompt", "json_schema"])
def test_chat_client_optional_fields_keep_local_schema_validation(mode: str) -> None:
    segment = {"text_vi": "Xin chào."}
    compact = {"segments": [segment], "temp_entities": []}
    expanded = {**compact, "segments": [{**segment, "emotion": "angry"}], "facts": ["Known listener"]}
    invalid: list[tuple[dict[str, Any], str]] = [
        ({**compact, "segments": [{**segment, "emotion": None}]},
         "at $.segments[0].emotion: expected string, got null"),
        ({**compact, "segments": [{**segment, "emotion": 7}]},
         "at $.segments[0].emotion: expected string, got integer"),
        ({**compact, "facts": None}, "at $.facts: expected array, got null"),
        ({**compact, "facts": "Known listener"}, "at $.facts: expected array, got string"),
        ({**compact, "segments": [{"text_vi": None}]},
         "at $.segments[0].text_vi: expected string, got null"),
        ({**compact, "segments": [{}]}, "at $.segments[0]: missing required keys: text_vi"),
        ({"segments": [segment]}, "at $: missing required keys: temp_entities"),
        ({**compact, "segments": [{**segment, "extra": True}]}, "at $.segments[0]: unexpected property"),
    ]
    schema = {
        "type": "object",
        "properties": {
            "segments": {
                "type": "array", "items": {
                    "type": "object",
                    "properties": {"text_vi": {"type": "string"}, "emotion": {"type": "string"}},
                    "required": ["text_vi"], "additionalProperties": False,
                },
            },
            "temp_entities": {"type": "array", "items": {"type": "string"}},
            "facts": {"type": "array", "items": {"type": "string"}},
        },
        "required": ["segments", "temp_entities"],
        "additionalProperties": False,
    }
    replies = iter([compact, expanded, *(result for result, _ in invalid)])
    captured: list[dict[str, Any]] = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            captured.append(_read_json_body(self))
            _write_json(self, 200, {"choices": [{"message": {"content": json.dumps(next(replies))}}]})

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), "local-model", mode=mode))
        for result in (compact, expanded):
            assert client.complete("Return the script", {}, schema=schema, kind="script") == result
        for _, detail in invalid:
            with pytest.raises(ChatSchemaError) as exc_info:
                client.complete("Return the script", {}, schema=schema, kind="script")
            assert exc_info.value.uncertain is False
            assert exc_info.value.schema_detail == detail

    assert len(captured) == 2 + len(invalid)
    if mode == "prompt":
        assert all("response_format" not in body for body in captured)
    else:
        assert all(body["response_format"]["json_schema"]["strict"] is False for body in captured)


def _mock_chat_reply(monkeypatch: pytest.MonkeyPatch, content_type: str, body: bytes) -> Mock:
    def getresponse() -> http.client.HTTPResponse:
        wire = (
            f"HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n"
            f"Content-Length: {len(body)}\r\n\r\n"
        ).encode("ascii") + body
        response = http.client.HTTPResponse(Mock(makefile=Mock(return_value=io.BytesIO(wire))))
        response.begin()
        return response

    conn = Mock(spec=http.client.HTTPConnection)
    conn.getresponse.side_effect = getresponse
    monkeypatch.setattr(ChatClient, "_open_connection", lambda self: (conn, "/v1/chat/completions"))
    return conn


@pytest.mark.parametrize('invalid_schema', [False, True])
def test_phase_timings_and_usage_follow_validation(monkeypatch, invalid_schema):
    import story_audiobook.chat.chat_client as chat_module

    content = '{"ok":true,"text":"' + 'private candidate ' * 30 + '"}'
    usage = {'prompt_tokens': 40, 'completion_tokens': 10,
             'completion_tokens_details': {'reasoning_tokens': 8},
             'prompt_tokens_details': {'cached_tokens': 30}}
    body = json.dumps({'choices': [{'message': {'content': content}}], 'usage': usage}).encode()
    conn = _mock_chat_reply(monkeypatch, 'application/json', body)
    now = [0.0]

    def advance(seconds):
        now[0] += seconds

    getresponse = conn.getresponse.side_effect

    def headers():
        advance(4)
        response = getresponse()
        read = response.read

        def receive(*args):
            advance(5)
            return read(*args)

        response.read = receive
        return response

    def connect(self):
        advance(2)  # Represents DNS, TCP connection and TLS handshake together.
        return conn, '/chat/completions'

    dumps = json.dumps
    loads = json.loads
    mismatch = chat_module._schema_mismatch

    def prepare(*args, **kwargs):
        advance(1)
        return dumps(*args, **kwargs)

    def decode(*args, **kwargs):
        advance(1)
        return loads(*args, **kwargs)

    def validate(*args):
        advance(6)
        return mismatch(*args)

    monkeypatch.setattr(chat_module.time, 'monotonic', lambda: now[0])
    monkeypatch.setattr(chat_module.json, 'dumps', prepare)
    monkeypatch.setattr(chat_module.json, 'loads', decode)
    monkeypatch.setattr(chat_module, '_schema_mismatch', validate)
    monkeypatch.setattr(chat_module, '_CAPTURE_LIMIT', 32)
    monkeypatch.setattr(ChatClient, '_open_connection', connect)
    conn.request.side_effect = lambda *args, **kwargs: advance(3)
    conn.getresponse.side_effect = headers
    calls = []

    def on_usage(*args):
        captured = chat_module._capture.get()
        assert captured.parsed == {'ok': True, 'text': 'private candidate ' * 30}
        assert captured.timings['decode'] == 8000
        calls.append(args)

    client = ChatClient(ChatConfig('https://example.test/v1', 'model', streaming=False), on_usage=on_usage)
    schema = {'type': 'array' if invalid_schema else 'object'}
    if invalid_schema:
        with pytest.raises(ChatSchemaError) as failure:
            complete_unit(client, 'Classify', {}, schema, kind='script', chapter=2, unit=4,
                          operation='field_repair')
        captured = failure.value._unit_response
    else:
        _, captured = complete_unit(client, 'Classify', {}, schema, kind='script', chapter=2, unit=4,
                                    operation='field_repair')
    assert captured.content == content
    assert captured.truncated and len(captured.body) == 32
    assert captured.timings == {'prepare': 3000, 'connect': 2000, 'send': 3000, 'headers': 4000,
                                'receive': 5000, 'decode': 8000, 'total': 25000}
    assert len(calls) == 1 and calls[0][:3] == ('script', 40, 10)
    context = calls[0][3]
    assert context['model'] == 'model' and context['host'] == 'example.test'
    assert (context['reasoning_tokens'], context['cached_tokens'], context['operation'], context['sent']) == (
        8, 30, 'field_repair', True)
    assert context['timings'] == captured.timings


def test_invalid_json_retains_full_candidate_and_unknown_subsets(monkeypatch):
    content = '{"text":' + 'private value ' * 30
    body = json.dumps({'choices': [{'message': {'content': content}}],
                       'usage': {'prompt_tokens': 5, 'completion_tokens': 7,
                                 'completion_tokens_details': {'reasoning_tokens': True},
                                 'prompt_tokens_details': {'cached_tokens': -1}}}).encode()
    _mock_chat_reply(monkeypatch, 'application/json', body)
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 16)
    usage = Mock()
    client = ChatClient(ChatConfig('https://example.test/v1', 'm'), on_usage=usage)
    with pytest.raises(ChatError, match='content was not valid JSON') as failure:
        complete_unit(client, 'Classify', {}, {}, kind='script')
    captured = failure.value._unit_response
    assert captured.content == content and captured.parsed is None
    assert len(captured.body) == 16 and captured.truncated
    usage.assert_called_once_with('script', 5, 7, ANY)
    context = usage.call_args.args[3]
    assert context['reasoning_tokens'] is None and context['cached_tokens'] is None
    assert 'decode' in context['timings'] and 'total' in context['timings']
    assert 'first_token' not in context['timings']


@pytest.mark.parametrize('reasoning', [False, True])
def test_first_token_means_first_content_or_reasoning_event_not_headers(monkeypatch, reasoning):
    import story_audiobook.chat.chat_client as chat_module

    events = [{'choices': [{'delta': {'role': 'assistant', 'content': ''}}]},
              {'choices': [{'index': 1, 'delta': {'content': 'ignored'}}]},
              {'choices': [{'delta': {'reasoning_content': 'thinking'} if reasoning else {'content': '{'}}]},
              {'choices': [{'delta': {'content': '{"ok":true}' if reasoning else '"ok":true}'},
                            'finish_reason': 'stop'}]},
              {'choices': [], 'usage': {'prompt_tokens': 4, 'completion_tokens': 2}}]
    body = b''.join(b'data: ' + json.dumps(event).encode() + b'\n' for event in events) + b'data: [DONE]\n'
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    now = [0.0]
    getresponse = conn.getresponse.side_effect

    def headers():
        now[0] += 2
        response = getresponse()
        readline = response.readline

        def receive(*args):
            now[0] += 1
            return readline(*args)

        response.readline = receive
        return response

    monkeypatch.setattr(chat_module.time, 'monotonic', lambda: now[0])
    conn.getresponse.side_effect = headers
    usage = Mock()
    client = ChatClient(ChatConfig('https://example.test/v1', 'm', streaming=True), on_usage=usage)
    _, captured = complete_unit(client, 'Classify', {}, {}, kind='script')
    assert captured.timings['headers'] == 2000
    assert captured.timings['first_token'] == 5000
    assert captured.timings['receive'] == 6000
    assert captured.timings['total'] == 8000
    usage.assert_called_once_with('script', 4, 2, ANY)


def test_stream_retains_usage_received_before_disconnect(monkeypatch):
    body = b'data: {"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":3}}\n'
    _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    usage = Mock()
    client = ChatClient(ChatConfig('https://example.test/v1', 'm', streaming=True), on_usage=usage)
    with pytest.raises(ChatError, match='stream ended'):
        client.complete('Classify', {}, {}, kind='script')
    usage.assert_called_once_with('script', 8, 3, ANY)
    assert 'first_token' not in usage.call_args.args[3]['timings']


def test_diagnostics_keeps_only_safe_timing_fields(tmp_path):
    from story_audiobook.chat.chat_client import RequestCapture

    captured = RequestCapture(content='private candidate', parsed={'private': 'chapter'}, timings={
        'total': 42.5, 'connect': 4, 'decode': -1, 'send': float('nan'), 'headers': True,
        'secret chapter': 12,
    })
    path = record_failure(tmp_path, ChatError('Chat response content was not valid JSON'),
                          stage='script', response=captured)
    metadata = path.read_text(encoding='utf-8')
    assert json.loads(metadata)['timings_ms'] == {'total': 42.5, 'connect': 4}
    assert 'private' not in metadata and 'secret chapter' not in metadata


@pytest.mark.parametrize('stage', ['connect', 'send', 'headers'])
def test_failed_stage_has_timing_and_exactly_one_usage_callback(monkeypatch, stage):
    import story_audiobook.chat.chat_client as chat_module

    conn = _mock_chat_reply(monkeypatch, 'application/json', b'{}')
    clock = [0.0]

    def fail(*args, **kwargs):
        clock[0] += 2
        if stage == 'connect':
            raise chat_module._ChatConnectionError('Failed to connect to chat server', uncertain=False)
        raise OSError('private transport details')

    monkeypatch.setattr(chat_module.time, 'monotonic', lambda: clock[0])
    monkeypatch.setattr(chat_module, '_MAX_CONNECTION_RETRIES', 0)
    if stage == 'connect':
        monkeypatch.setattr(ChatClient, '_open_connection', fail)
    elif stage == 'send':
        conn.request.side_effect = fail
    else:
        conn.getresponse.side_effect = fail
    usage = Mock()
    client = ChatClient(ChatConfig('https://example.test/v1', 'm'), on_usage=usage)
    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Classify', {}, {}, kind='script')
    usage.assert_called_once_with('script', None, None, ANY)
    context = usage.call_args.args[3]
    assert context['sent'] is (stage != 'connect')
    assert context['timings'][stage] == 2000
    assert context['timings']['total'] == 2000
    assert 'first_token' not in context['timings']
    assert failure.value.uncertain is (stage != 'connect')
    assert failure.value._unit_response.timings == context['timings']


@pytest.mark.parametrize('ensure_ascii', [False, True])
def test_stream_wire_overhead_does_not_count_as_content(monkeypatch, ensure_ascii):
    content = '{"text":"Việt 😀"}'
    usage = {'prompt_tokens': 42, 'completion_tokens': 16}
    events = [{
        'id': 'chatcmpl-reasoning-stream', 'object': 'chat.completion.chunk', 'created': 1732982400,
        'model': 'reasoning-model', 'system_fingerprint': None,
        'choices': [{'index': 0, 'delta': {'content': None, 'reasoning_content': 'Suy nghĩ'},
                     'logprobs': None, 'finish_reason': None}], 'usage': None,
    }] * 64
    events += [{'choices': [{'index': 1, 'delta': {'content': 'discarded ' * 64}}]}]
    events += [{'choices': [{'index': 0, 'delta': {'content': part}}]} for part in content]
    events += [{'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'stop'}]},
               {'choices': [], 'usage': usage}]
    body = b': keep-alive\n\n' + b''.join(
        b'data: ' + json.dumps(event, ensure_ascii=ensure_ascii).encode('utf-8') + b'\n\n'
        for event in events
    ) + b'data: [DONE]\n\n'
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', len(content.encode('utf-8')))
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_LINE_BYTES', 1024)
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_BYTES', 64 * 1024)
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 256)
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm', streaming=True), on_usage=on_usage)

    result, captured = complete_unit(client, 'Analyze', {}, {}, kind='script', chapter=99, unit=1)

    assert result == {'text': 'Việt 😀'}
    assert captured.body == body[:256]
    assert captured.truncated
    conn.request.assert_called_once()
    on_usage.assert_called_once_with('script', 42, 16, ANY)
    assert on_usage.call_args.args[3]['request_id'] == captured.request_id


@pytest.mark.parametrize('value', ['x' * 32, '😀' * 8])
def test_stream_content_size_is_bounded_across_chunks(monkeypatch, value):
    content = json.dumps({'text': value}, ensure_ascii=False, separators=(',', ':'))
    events = [{'choices': [{'delta': {'content': part}}]} for part in content]
    events += [{'choices': [{'delta': {}, 'finish_reason': 'stop'}]},
               {'choices': [], 'usage': {'prompt_tokens': 42, 'completion_tokens': 16}}]
    body = b''.join(b'data: ' + json.dumps(event).encode() + b'\n\n' for event in events) + b'data: [DONE]\n\n'
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', 24)
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_LINE_BYTES', 1024)
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_BYTES', 64 * 1024)
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 64)
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm', streaming=True), on_usage=on_usage)

    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Analyze', {'text': 'Private source'}, {}, kind='script', chapter=96, unit=2)

    assert str(failure.value) == 'Chat response exceeded maximum allowed size'
    assert not failure.value.uncertain
    assert not is_retryable_output(failure.value, True)
    captured = failure.value._unit_response
    assert captured.body == body[:64]
    assert captured.truncated
    conn.request.assert_called_once()
    on_usage.assert_called_once_with('script', None, None, ANY)
    assert on_usage.call_args.args[3]['request_id'] == captured.request_id


@pytest.mark.parametrize('limit', ['line', 'transport'])
@pytest.mark.parametrize('event_kind', ['content', 'reasoning', 'other_choice', 'keepalive'])
def test_stream_transport_limits_bound_discarded_data(monkeypatch, limit, event_kind):
    text = 'PRIVATE_STREAM_PAYLOAD' * (32 if limit == 'line' else 4)
    if event_kind == 'keepalive':
        event = b': ' + text.encode() + b'\n\n'
    else:
        delta = {'content': None, 'reasoning_content': text} if event_kind == 'reasoning' else {'content': text}
        event = b'data: ' + json.dumps({'choices': [{
            'index': 1 if event_kind == 'other_choice' else 0, 'delta': delta,
        }]}).encode() + b'\n\n'
    body = event * (1 if limit == 'line' else 8) + (
        b'data: {"choices":[{"delta":{"content":"{\\"ok\\":true}"},"finish_reason":"stop"}]}\n\n'
        b'data: {"choices":[],"usage":{"prompt_tokens":42,"completion_tokens":16}}\n\n'
        b'data: [DONE]\n\n'
    )
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', 4096)
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_LINE_BYTES', 256)
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_STREAM_BYTES', 8192 if limit == 'line' else 512)
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 64)
    conn = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm', streaming=True), on_usage=on_usage)

    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Analyze', {}, {}, kind='script', chapter=101, unit=3)

    assert str(failure.value) == 'Chat response exceeded maximum allowed size'
    assert not failure.value.uncertain
    assert not is_retryable_output(failure.value, True)
    captured = failure.value._unit_response
    assert captured.body == body[:64]
    assert captured.truncated
    conn.request.assert_called_once()
    on_usage.assert_called_once_with('script', None, None, ANY)
    assert on_usage.call_args.args[3]['request_id'] == captured.request_id


@pytest.mark.parametrize('overflow', [False, True])
def test_nonstream_response_size_limit_remains_bounded(monkeypatch, overflow):
    body = json.dumps({'choices': [{'message': {'content': '{"text":"😀"}'}, 'finish_reason': 'stop'}],
                       'usage': {'prompt_tokens': 42, 'completion_tokens': 16}}, ensure_ascii=False).encode('utf-8')
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', len(body) - int(overflow))
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 64)
    conn = _mock_chat_reply(monkeypatch, 'application/json', body)
    on_usage = Mock()
    client = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm', streaming=False), on_usage=on_usage)

    if overflow:
        with pytest.raises(ChatError) as failure:
            complete_unit(client, 'Analyze', {}, {}, kind='script')
        assert str(failure.value) == 'Chat response exceeded maximum allowed size'
        assert not failure.value.uncertain
        assert not is_retryable_output(failure.value, True)
        captured = failure.value._unit_response
        on_usage.assert_called_once_with('script', None, None, ANY)
    else:
        result, captured = complete_unit(client, 'Analyze', {}, {}, kind='script')
        assert result == {'text': '😀'}
        on_usage.assert_called_once_with('script', 42, 16, ANY)
    assert captured.body == body[:64]
    assert captured.truncated
    assert on_usage.call_args.args[3]['request_id'] == captured.request_id
    conn.request.assert_called_once()


def test_stream_read_tolerates_four_minute_idle_per_read(monkeypatch):
    now = 0.0

    class Transport:
        def gettimeout(self):
            return self.timeout

        def settimeout(self, timeout):
            self.timeout = timeout

        def recv_into(self, buffer):
            nonlocal now
            now += self.timeout
            if now < ready_at:
                raise TimeoutError
            buffer[:] = b'{}'
            return 2

    class StreamSocket(_InterruptibleRead, Transport):
        pass

    sock = StreamSocket()
    sock.timeout = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm', streaming=True))._timeout
    sock.cancelled = threading.Event()
    monkeypatch.setattr('story_audiobook.chat.chat_client.time', Mock(monotonic=lambda: now))
    buffer = bytearray(2)
    for ready_at in (240.0, 480.0):
        assert sock.recv_into(buffer) == 2
        assert buffer == b'{}'


@pytest.mark.parametrize(('finish_reason', 'terminator', 'accepted'), [
    ('stop', b'data: [DONE]\n\n', True), ('stop', b'', True),
    (None, b'', False), ('length', b'', False),
])
def test_9router_stream_completion(
    monkeypatch: pytest.MonkeyPatch, finish_reason: str | None, terminator: bytes, accepted: bool,
) -> None:
    body = (
        b': keep-alive\n\n'
        b'data: {"choices":[{"index":0,"delta":{"role":"assistant"}}],"usage":null}\n\n'
        b'data: {"choices":[{"index":0,"delta":{"reasoning_content":"not output"}}]}\n\n'
        b'data: {"choices":[{"index":0,"delta":{"content":"```json\\n{\\"ok\\":"}}]}\n\n'
        b': keep-alive between fragments\n\n'
        b'data: {"choices":[{"index":0,"delta":{"content":"true}\\n```"}}]}\n\n'
        + b'data: ' + json.dumps({'choices': [{'index': 0, 'delta': {}, 'finish_reason': finish_reason}]}).encode()
        + b'\n\n'
        b'data: {"choices":[],"usage":{"prompt_tokens":35,"completion_tokens":9,"total_tokens":44}}\n\n'
    ) + terminator
    conn = _mock_chat_reply(monkeypatch, "text/event-stream", body)
    on_usage = Mock()
    schema = {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]}
    client = ChatClient(
        ChatConfig("https://9router.sondoan.dev/v1", "m", mode="json_schema"),
        on_usage=on_usage,
    )

    if accepted:
        assert client.complete("Classify", {"text": "Hello"}, schema=schema, kind="scene") == {"ok": True}
        on_usage.assert_called_once_with("scene", 35, 9, ANY)
    else:
        with pytest.raises(ChatError) as failure:
            client.complete("Classify", {"text": "Hello"}, schema=schema, kind="scene")
        assert failure.value.uncertain is (finish_reason is None)
        if finish_reason == 'length':
            assert str(failure.value) == 'Chat response reached output token limit'
            on_usage.assert_called_once_with('scene', 35, 9, ANY)
        else:
            on_usage.assert_called_once_with('scene', 35, 9, ANY)

    conn.request.assert_called_once()
    request = json.loads(conn.request.call_args.kwargs["body"])
    assert request["stream"] is True
    assert request["max_tokens"] == 131072
    assert request["stream_options"] == {"include_usage": True}
    assert json.dumps(schema, separators=(',', ':')) in request['messages'][0]['content']
    assert request["response_format"] == {
        "type": "json_schema",
        "json_schema": {"name": "response", "strict": True, "schema": schema},
    }


def test_explicit_stream_retry_discards_partial_response(monkeypatch) -> None:
    partial = _mock_chat_reply(
        monkeypatch, 'text/event-stream',
        b'data: {"choices":[{"delta":{"content":"incomplete"}}]}\n\n',
    )
    body = (
        b'data: {"choices":[{"delta":{"content":"{\\"ok\\":true}"},"finish_reason":"stop"}]}\n\n'
        b'data: [DONE]\n\n'
    )
    finished = _mock_chat_reply(monkeypatch, 'text/event-stream', body)
    connections = iter([partial, finished])
    monkeypatch.setattr(ChatClient, '_open_connection', lambda self: (next(connections), '/v1/chat/completions'))
    on_usage = Mock()
    client = ChatClient(ChatConfig('https://9router.sondoan.dev/v1', 'm'), on_usage=on_usage)

    with pytest.raises(ChatError) as failure:
        complete_unit(client, 'Analyze', {}, {}, kind='analyze')
    assert failure.value.uncertain
    assert b'incomplete' in failure.value._unit_response.body
    assert finished.request.call_count == 0

    result, response = complete_unit(client, 'Analyze', {}, {}, kind='analyze')

    assert result == {'ok': True}
    assert b'[DONE]' in response.body
    assert b'incomplete' not in response.body
    assert [call.args[:3] for call in on_usage.call_args_list] == [('analyze', None, None)] * 2
    assert failure.value._unit_response.request_id != response.request_id


@pytest.mark.parametrize(('reason', 'content', 'can_retry'), [
    ('length', '{"ok":true}', False), ('stop', '{"ok":', True), ('stop', '', True),
    ('content_filter', '', False),
])
def test_goal_retries_only_correctable_completion(monkeypatch, reason, content, can_retry):
    envelope = {'choices': [{'finish_reason': reason, 'message': {'content': content}}]}
    _mock_chat_reply(monkeypatch, 'application/json', json.dumps(envelope).encode())
    client = ChatClient(ChatConfig('http://localhost/v1', 'm'))
    with pytest.raises(ChatError) as failure:
        client.complete('Analyze', {'text': 'Hello.'}, kind='analyze')
    assert is_retryable_output(failure.value, True) is can_retry
    assert not is_retryable_output(failure.value, False)


@pytest.mark.parametrize("hostname", ["sub.9router.sondoan.dev", "9router.sondoan.dev.example.com"])
def test_similar_hostname_keeps_non_streaming_completion(
    monkeypatch: pytest.MonkeyPatch, hostname: str,
) -> None:
    conn = _mock_chat_reply(
        monkeypatch,
        "application/json",
        b'{"choices":[{"message":{"content":"{\\"ok\\":true}"}}],'
        b'"usage":{"prompt_tokens":4,"completion_tokens":2}}',
    )
    on_usage = Mock()
    client = ChatClient(ChatConfig(f"https://{hostname}/v1", "m"), on_usage=on_usage)

    assert client.complete("Classify", {"text": "Hello"}, kind="scene") == {"ok": True}
    on_usage.assert_called_once_with("scene", 4, 2, ANY)
    assert conn.request.call_count == 1
    request = json.loads(conn.request.call_args.kwargs["body"])
    assert request["stream"] is False
    assert "kind" not in request
    assert "stream_options" not in request


def test_chat_client_rejects_redirects_without_following() -> None:
    target_hits: list[str] = []

    class TargetHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            target_hits.append(self.path)
            _write_json(self, 200, {"choices": [{"message": {"content": '{"ok": true}'}}]})

    with _LoopbackServer(TargetHandler) as target_srv:
        class RedirectHandler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:
                return

            def do_POST(self) -> None:
                _ = _read_json_body(self)
                self.send_response(302)
                self.send_header("Location", target_srv.url("/chat/completions"))
                self.send_header("Content-Length", "0")
                self.end_headers()

        with _LoopbackServer(RedirectHandler) as redirect_srv:
            on_usage = Mock()
            client = ChatClient(ChatConfig(base_url=redirect_srv.url(), model="m"), on_usage=on_usage)
            with pytest.raises(ChatError) as exc_info:
                client.probe()
            assert exc_info.value.uncertain is False
            on_usage.assert_called_once_with("probe", None, None, ANY)

    assert target_hits == []


def test_chat_client_ignores_local_proxy_and_verifies_localhost(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HTTP_PROXY", "http://127.0.0.1:9")
    monkeypatch.setenv("http_proxy", "http://127.0.0.1:9")
    monkeypatch.setenv("HTTPS_PROXY", "http://127.0.0.1:9")

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            _ = _read_json_body(self)
            _write_json(self, 200, {"choices": [{"message": {"content": '{"ok": true}'}}]})

    getaddrinfo = socket.getaddrinfo

    def resolve(host: str, port: int, *args: Any, **kwargs: Any) -> Any:
        return getaddrinfo("127.0.0.1" if host == "localhost" else host, port, *args, **kwargs)

    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        resolve,
    )

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(base_url=f"http://localhost:{srv.port}/v1", model="local"))
        client.probe()

        monkeypatch.setattr(
            socket,
            "getaddrinfo",
            lambda host, port, type=0: [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("203.0.113.10", port))],
        )
        with pytest.raises(ChatError) as exc_info:
            client.probe()
        assert exc_info.value.uncertain is False


def test_chat_client_connection_retry_limit_uncertainty_and_redaction() -> None:
    secret_key = "sk-do-not-leak-98765"
    secret_story = "CONFIDENTIAL_STORY_TEXT_XYZ"
    secret_instruction = "SECRET_PROMPT_INSTRUCTION_ABC"
    server_secret_body = "SERVER_INTERNAL_ECHO_LEAK"
    attempts = 0

    class ErrorHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            nonlocal attempts
            attempts += 1
            _ = _read_json_body(self)
            _write_json(self, 500, {"error": server_secret_body})

    with _LoopbackServer(ErrorHandler) as srv:
        client = ChatClient(ChatConfig(base_url=srv.url(), model="m"), api_key=secret_key)
        with pytest.raises(ChatError) as exc_info:
            client.complete(secret_instruction, {"text": secret_story}, kind="analyze")
        msg = str(exc_info.value)
        assert exc_info.value.uncertain is False
        assert attempts == 1
        assert secret_key not in msg
        assert secret_story not in msg
        assert secret_instruction not in msg
        assert server_secret_body not in msg

    # Connection refused -> uncertain=False
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    closed_port = sock.getsockname()[1]
    sock.close()
    refused_usage = Mock()
    refused_client = ChatClient(
        ChatConfig(base_url=f"http://127.0.0.1:{closed_port}", model="m"),
        api_key=secret_key,
        timeout=0.5,
        on_usage=refused_usage,
    )
    with pytest.raises(ChatError) as refused_exc:
        refused_client.complete(secret_instruction, {"text": secret_story}, kind="analyze")
    assert refused_exc.value.uncertain is False
    assert refused_usage.call_count == 4
    assert all(call.args[:3] == ('analyze', None, None) and call.args[3]['sent'] is False
               for call in refused_usage.call_args_list)
    assert secret_key not in str(refused_exc.value)
    assert secret_story not in str(refused_exc.value)

    # A sent request can be charged; never retry a read timeout automatically.
    stop_event = threading.Event()
    slow_attempts = 0

    class SlowHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            nonlocal slow_attempts
            slow_attempts += 1
            _ = _read_json_body(self)
            stop_event.wait(timeout=3.0)

    try:
        with _LoopbackServer(SlowHandler) as slow_srv:
            timeout_usage = Mock()
            slow_client = ChatClient(
                ChatConfig(base_url=slow_srv.url(), model="m"),
                api_key=secret_key,
                timeout=0.15,
                on_usage=timeout_usage,
            )
            with pytest.raises(ChatError) as timeout_exc:
                slow_client.complete(secret_instruction, {"text": secret_story}, kind="analyze")
            assert timeout_exc.value.uncertain is True
            assert slow_attempts == 1
            assert [call.args[:3] for call in timeout_usage.call_args_list] == [("analyze", None, None)]
            assert secret_key not in str(timeout_exc.value)
            assert secret_story not in str(timeout_exc.value)
    finally:
        stop_event.set()

    # Remote disconnect after request sent -> uncertain=True
    class DropHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            _ = _read_json_body(self)
            self.close_connection = True
            self.connection.close()

        def finish(self) -> None:
            return

    with _LoopbackServer(DropHandler) as drop_srv:
        drop_client = ChatClient(ChatConfig(base_url=drop_srv.url(), model="m"), timeout=1.0)
        with pytest.raises(ChatError) as drop_exc:
            drop_client.probe()
        assert drop_exc.value.uncertain is True


@pytest.mark.parametrize('error', [ConnectionRefusedError, socket.gaierror, TimeoutError])
def test_chat_client_retries_connect_failures_and_recovers(monkeypatch, error) -> None:
    connect = ChatClient._connect
    attempts = 0
    requests = []
    on_usage = Mock()

    def flaky_connect(self, conn, hosts):
        nonlocal attempts
        attempts += 1
        if attempts <= 3:
            raise error('private connection detail')
        return connect(self, conn, hosts)

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            requests.append(_read_json_body(self))
            _write_json(self, 200, {'choices': [{'message': {'content': '{"ok":true}'}}]})

    monkeypatch.setattr(ChatClient, '_connect', flaky_connect)
    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), 'm'), on_usage=on_usage)
        assert client.complete('Analyze', {'text': 'story'}, kind='analyze') == {'ok': True}

    assert attempts == 4
    assert len(requests) == 1
    assert [call.args[:3] for call in on_usage.call_args_list] == [('analyze', None, None)] * 4
    assert [call.args[3]['sent'] for call in on_usage.call_args_list] == [False, False, False, True]


def test_chat_client_never_reconnects_after_an_uncertain_send(monkeypatch) -> None:
    connect = ChatClient._connect
    attempts = 0
    on_usage = Mock()

    def failing_reconnect(self, conn, hosts):
        nonlocal attempts
        attempts += 1
        if attempts > 1:
            raise ConnectionRefusedError
        return connect(self, conn, hosts)

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            _read_json_body(self)
            self.close_connection = True

    monkeypatch.setattr(ChatClient, '_connect', failing_reconnect)
    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), 'm'), on_usage=on_usage)
        with pytest.raises(ChatError, match='Connection interrupted while awaiting chat response') as failure:
            client.complete('Analyze', {}, kind='analyze')

    assert failure.value.uncertain is True
    assert attempts == 1
    on_usage.assert_called_once_with('analyze', None, None, ANY)


def test_chat_client_cancellation_keeps_sent_request_uncertain(monkeypatch) -> None:
    conn = _mock_chat_reply(monkeypatch, 'application/json', b'')
    on_usage = Mock()
    client = ChatClient(ChatConfig('http://127.0.0.1:8080', 'm'), on_usage=on_usage)

    def cancel_during_response():
        client.cancel()
        raise http.client.RemoteDisconnected('private connection detail')

    conn.getresponse.side_effect = cancel_during_response
    with pytest.raises(ChatError, match='Chat request cancelled') as failure:
        client.complete('Analyze', {}, kind='analyze')

    assert failure.value.uncertain is True
    conn.request.assert_called_once()
    on_usage.assert_called_once_with('analyze', None, None, ANY)


def test_chat_client_rejects_malformed_json_and_schema_mismatch() -> None:
    responses: list[Any] = [
        {"choices": [{"message": {"content": "not json at all"}}]},
        {"choices": [{"message": {"content": "[1, 2, 3]"}}]},
        {"choices": [{"message": {"content": '{"wrong": true}'}}]},
        {"choices": [{"message": {"content": '{"wrong": true}'}}]},
        {"choices": [{"message": {"content": '{"wrong": true}'}}]},
        {"choices": [{"message": {"content": '{"wrong": true}'}}]},
    ]
    seen_requests: list[dict[str, Any]] = []
    usage_calls: list[tuple] = []

    class BadPayloadHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            seen_requests.append(_read_json_body(self))
            _write_json(self, 200, responses.pop(0))

    with _LoopbackServer(BadPayloadHandler) as srv:
        client = ChatClient(
            ChatConfig(base_url=srv.url(), model="m", mode="json_schema"),
            on_usage=lambda *args: usage_calls.append(args),
        )
        for _ in range(2):
            with pytest.raises(ChatError) as exc_info:
                client.probe()
            assert exc_info.value.uncertain is False
            assert not isinstance(exc_info.value, ChatSchemaError)
        with pytest.raises(ChatSchemaError) as exc_info:
            client.probe()
        assert exc_info.value.uncertain is False
        assert 'missing required keys: ok' in exc_info.value.schema_detail

    assert len(seen_requests) == 6
    assert not responses
    assert [usage[:3] for usage in usage_calls] == [("probe", None, None)] * 6
    assert "Required top-level keys: ok." in seen_requests[3]["messages"][0]["content"]


def test_probe_recovers_schema_but_requires_explicit_retry_after_connection_loss() -> None:
    secret_value = "SECRET_MODEL_TEXT"
    responses: list[Any] = [
        (200, {"choices": [{"message": {"content": json.dumps({"ok": secret_value})}}],
               "usage": {"prompt_tokens": 10, "completion_tokens": 2}}),
        (200, {"choices": [{"message": {"content": json.dumps({"extra": 1})}}],
               "usage": {"prompt_tokens": 14, "completion_tokens": 3}}),
        (200, {"choices": [{"message": {"content": json.dumps({"ok": True})}}],
               "usage": {"prompt_tokens": 16, "completion_tokens": 4}}),
    ]
    seen_requests: list[dict[str, Any]] = []
    usage_calls: list[tuple] = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            seen_requests.append(_read_json_body(self))
            item = responses.pop(0)
            if item == "drop":
                self.close_connection = True
                self.connection.close()
                return
            status, body = item
            _write_json(self, status, body)

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(
            ChatConfig(base_url=srv.url(), model="m", mode="prompt"),
            on_usage=lambda *args: usage_calls.append(args),
        )
        client.probe()
        assert len(seen_requests) == 3
        assert [usage[:3] for usage in usage_calls] == [("probe", 10, 2), ("probe", 14, 3), ("probe", 16, 4)]
        retry_prompt = seen_requests[1]["messages"][0]["content"]
        assert "at $.ok: expected boolean, got string" in retry_prompt
        assert secret_value not in retry_prompt
        assert "at $: missing required keys: ok" in seen_requests[2]["messages"][0]["content"]

        seen_requests.clear()
        responses.extend([
            (200, {"choices": [{"message": {"content": '{"wrong": true}'}}]}),
            "drop",
            (200, {"choices": [{"message": {"content": '{"ok": true}'}}]}),
        ])
        with pytest.raises(ChatError) as failure:
            client.probe()
        assert failure.value.uncertain
        assert len(seen_requests) == 2 and len(responses) == 1
        client.probe()
        assert len(seen_requests) == 3 and not responses
        assert [usage[:3] for usage in usage_calls[-3:]] == [("probe", None, None)] * 3


def test_chat_client_input_validation() -> None:
    cfg = ChatConfig(base_url="http://127.0.0.1:8080", model="m")
    with pytest.raises(ValueError):
        ChatClient(cfg, api_key="bad\nkey")
    with pytest.raises(ValueError):
        ChatClient(cfg, timeout=0)

    client = ChatClient(cfg)
    with pytest.raises(ValueError):
        client.complete("   ", {"a": 1}, kind="analyze")
    with pytest.raises(ValueError):
        client.complete("ok", {"bad": {1, 2}}, kind="analyze")


def test_secret_validation_and_win32_errors(monkeypatch: pytest.MonkeyPatch) -> None:
    with pytest.raises(ValueError):
        get_secret("")
    with pytest.raises(ValueError):
        get_secret("bad\x00acct")
    with pytest.raises(ValueError):
        set_secret("   ", "val")
    with pytest.raises(ValueError):
        set_secret("acct", "bad\x00key")
    with pytest.raises(ValueError):
        set_secret("acct", "x" * 2000)

    class _FakeAdvapi:
        def CredReadW(self, *_args: Any) -> int:
            ctypes.set_last_error(5)
            return 0

        def CredWriteW(self, *_args: Any) -> int:
            ctypes.set_last_error(5)
            return 0

        def CredDeleteW(self, *_args: Any) -> int:
            ctypes.set_last_error(5)
            return 0

    monkeypatch.setattr("story_audiobook.chat.chat_client._get_advapi32", lambda: _FakeAdvapi())
    with pytest.raises(ChatError):
        get_secret("acct")
    with pytest.raises(ChatError):
        set_secret("acct", "secret-val")
    with pytest.raises(ChatError):
        set_secret("acct", "")


@pytest.mark.skipif(sys.platform != "win32", reason="Windows Credential Manager requires Windows")
def test_windows_credential_roundtrip() -> None:
    account = f"test-account-{uuid.uuid4().hex}"
    try:
        assert get_secret(account) == ""
        set_secret(account, "first-secret-key")
        assert get_secret(account) == "first-secret-key"
        set_secret(account, "updated-secret-key-日本語")
        assert get_secret(account) == "updated-secret-key-日本語"
        set_secret(account, "")
        assert get_secret(account) == ""
        set_secret(account, "")  # idempotent delete when absent
    finally:
        set_secret(account, "")


@pytest.mark.parametrize('streaming', [False, True])
def test_truncated_failure_capture_retains_complete_redacted_output(monkeypatch, tmp_path, streaming):
    content = json.dumps({'text': 'private output secret-token ' * 40})
    if streaming:
        events = [{'choices': [{'delta': {'reasoning_content': 'reasoning ' * 100}}]},
                  {'choices': [{'delta': {'content': content}, 'finish_reason': 'stop'}]}]
        body = b''.join(b'data: ' + json.dumps(event).encode() + b'\n\n' for event in events) + b'data: [DONE]\n\n'
    else:
        body = json.dumps({'choices': [{'message': {'content': content}, 'finish_reason': 'stop'}]}).encode()
    _mock_chat_reply(monkeypatch, 'text/event-stream' if streaming else 'application/json', body)
    monkeypatch.setattr('story_audiobook.chat.chat_client._CAPTURE_LIMIT', 64)
    client = ChatClient(ChatConfig('https://9router.sondoan.dev/v1', 'm', streaming=streaming), 'secret-token')
    with pytest.raises(ChatSchemaError) as failure:
        complete_unit(client, 'Classify', {}, {'type': 'object', 'required': ['missing']}, kind='script')
    capture = failure.value._unit_response
    assert capture.content == content and capture.truncated
    log = record_failure(tmp_path, failure.value, stage='script')
    row = json.loads(log.read_text(encoding='utf-8'))
    assert (tmp_path / row['response_content_file']).read_text(encoding='utf-8') == content.replace('secret-token', '[REDACTED]')
    assert 'private output' not in str(row) and 'secret-token' not in str(row)


def test_stream_envelope_handles_usage_only_null_delta_and_empty_data() -> None:
    from story_audiobook.chat.chat_client import RequestCapture, _stream_envelope

    lines = [
        b'data:\n\n',
        b'data: ' + json.dumps({'choices': [{'index': 0, 'delta': {'content': '{"ok":'}}]}).encode() + b'\n\n',
        b'data: ' + json.dumps({'choices': [{'index': 0, 'delta': None, 'finish_reason': 'stop'}]}).encode() + b'\n\n',
        b'data: ' + json.dumps({'usage': {'prompt_tokens': 10, 'completion_tokens': 5}}).encode() + b'\n\n',
        b'data: ' + json.dumps({'choices': None, 'usage': {'prompt_tokens': 10, 'completion_tokens': 7}}).encode() + b'\n\n',
        b'data: ' + json.dumps({'choices': [{'index': 0, 'delta': {'content': 'true}'}}]}).encode() + b'\n\n',
        b'data: [DONE]\n\n',
    ]
    capture = RequestCapture()
    envelope = _stream_envelope(io.BytesIO(b''.join(lines)), bytearray(), capture, 0.0)  # type: ignore[arg-type]
    assert envelope['choices'][0]['message']['content'] == '{"ok":true}'
    assert envelope['choices'][0]['finish_reason'] == 'stop'
    assert envelope['usage'] == {'prompt_tokens': 10, 'completion_tokens': 7}
    assert capture.transport['done'] is True


@pytest.mark.parametrize(
    ('declared', 'sent_body', 'cap', 'expect_uncertain', 'expect_reason'),
    [
        (2000, b'{"choices":[', 1024, True, 'Connection interrupted while awaiting chat response'),
        (2000, b'', 1024, True, 'Connection interrupted while awaiting chat response'),
        (2000, b'{"choices":[]}', 1024, True, 'Connection interrupted while awaiting chat response'),
        (10000, b'{"choices":[', 64, True, 'Connection interrupted while awaiting chat response'),
        (10000, b'x' * 200, 64, False, 'Chat response exceeded maximum allowed size'),
    ],
)
def test_nonstream_truncated_content_length_is_uncertain_and_preserves_cap(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path,
    declared: int,
    sent_body: bytes,
    cap: int,
    expect_uncertain: bool,
    expect_reason: str,
) -> None:
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', cap)
    secret = 'sk-truncated-secret'
    posts = 0

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            nonlocal posts
            posts += 1
            _ = _read_json_body(self)
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(declared))
            self.send_header('Connection', 'close')
            self.end_headers()
            if sent_body:
                self.wfile.write(sent_body)
            self.close_connection = True

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), 'm', streaming=False), api_key=secret)
        with pytest.raises(ChatError) as failure:
            complete_unit(client, 'Analyze', {'text': 'hello'}, {}, kind='script', chapter=1, unit=0)

    assert posts == 1
    assert failure.value.uncertain is expect_uncertain
    assert str(failure.value) == expect_reason
    log = record_failure(tmp_path, failure.value, stage='script')
    assert log is not None
    row = json.loads(log.read_text(encoding='utf-8'))
    assert row['uncertain'] is expect_uncertain
    assert secret not in log.read_text(encoding='utf-8')
    if expect_uncertain:
        assert row['transport']['error'] == {
            'type': 'IncompleteRead',
            'partial_bytes': len(sent_body),
            'expected_bytes': declared - len(sent_body),
        }
    else:
        assert row['transport']['received_bytes'] == cap + 1


@pytest.mark.parametrize(
    ('sent_body', 'cap', 'expect_ok', 'expect_uncertain'),
    [
        (b'{"choices":[', 1024, False, True),
        (b'', 1024, False, True),
        (b'{"choices":[{"message":{"content":"{\\"ok\\":true}"}}]}', 1024, True, False),
        (b'x' * 200, 64, False, False),
    ],
)
def test_nonstream_close_delimited_truncation_is_uncertain_and_preserves_cap(
    monkeypatch: pytest.MonkeyPatch,
    sent_body: bytes,
    cap: int,
    expect_ok: bool,
    expect_uncertain: bool,
) -> None:
    monkeypatch.setattr('story_audiobook.chat.chat_client._MAX_RESPONSE_BYTES', cap)
    posts = 0

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def do_POST(self) -> None:
            nonlocal posts
            posts += 1
            _ = _read_json_body(self)
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Connection', 'close')
            self.end_headers()
            if sent_body:
                self.wfile.write(sent_body)
            self.close_connection = True

    with _LoopbackServer(Handler) as srv:
        client = ChatClient(ChatConfig(srv.url(), 'm', streaming=False))
        if expect_ok:
            assert client.complete('Analyze', {'text': 'hello'}, kind='script') == {'ok': True}
        else:
            with pytest.raises(ChatError) as failure:
                client.complete('Analyze', {'text': 'hello'}, kind='script')
            assert failure.value.uncertain is expect_uncertain
    assert posts == 1
