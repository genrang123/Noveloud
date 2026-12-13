"""Checks for transport deadlines, paid translation recovery and scoped Studio errors."""
import http.client
import http.server
import json
import socket
import ssl
import threading
from unittest.mock import Mock

import pytest

from story_audiobook.chat import chat_client as chat
from story_audiobook.chat.usage_history import UsageRun, request_issues, run_detail
from story_audiobook.pipeline import script_pipeline as sp
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project
from story_audiobook.web import WebService
from test_chat_client import _LoopbackServer, _mock_chat_reply, _read_json_body, _write_json
from test_script_pipeline import Endpoint, _batch_reply, _long_translation
from test_web_studio import _ready_machine


def test_dns_timeout_is_unsent_and_read_timeout_is_independent(monkeypatch):
    release = threading.Event()
    attempts = []

    def stalled_dns(*args, **kwargs):
        release.wait(2)
        return []

    config = chat.ChatConfig('https://host.invalid/v1', 'local')
    client = chat.ChatClient(config, on_usage=lambda *args: attempts.append(args[-1]))
    assert (client._connect_timeout, client._timeout) == (20, 300)
    assert chat.ChatClient(config, timeout=5)._connect_timeout == 5
    monkeypatch.setattr(client, '_connect_timeout', 0.04)
    monkeypatch.setattr(socket, 'getaddrinfo', stalled_dns)
    monkeypatch.setattr(chat, '_MAX_CONNECTION_RETRIES', 0)
    try:
        with pytest.raises(chat.ChatError) as failure:
            client.complete('Analyze', {}, kind='script')
        assert not failure.value.uncertain
        assert len(attempts) == 1 and not attempts[0]['sent']
        assert attempts[0]['failure_code'] == 'connect_timeout'
        assert 'send' not in attempts[0]['timings']
    finally:
        release.set()


def test_tls_uses_only_time_left_after_tcp(monkeypatch):
    now = 0.0
    client = chat.ChatClient(chat.ChatConfig('https://host.invalid/v1', 'fixture'))
    tls = Mock()
    tls.do_handshake.side_effect = ssl.SSLWantReadError()
    context = Mock()
    context.wrap_socket.return_value = tls

    def connect(conn, hosts):
        nonlocal now
        now += 19.95
        return Mock()

    def wait(read, write, errors, duration):
        nonlocal now
        assert duration <= 0.051
        now += duration
        return [], [], []

    monkeypatch.setattr(chat.time, 'monotonic', lambda: now)
    monkeypatch.setattr(ssl, 'create_default_context', lambda: context)
    monkeypatch.setattr(client, '_connect', connect)
    monkeypatch.setattr(chat.select, 'select', wait)
    with pytest.raises(chat.ChatError) as failure:
        client._open_connection()
    assert not failure.value.uncertain and now == pytest.approx(20)
    tls.close.assert_called_once()


def test_slow_response_after_connect_and_redundant_success_flag(monkeypatch):
    calls = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            calls.append(_read_json_body(self))
            threading.Event().wait(0.18)
            result = {'translations': [{'id': 1, 'text_vi': 'Trở về.'}], 'invalid': False}
            _write_json(self, 200, {'choices': [{'message': {'content': json.dumps(result)}}]})

    with _LoopbackServer(Handler) as server:
        client = chat.ChatClient(chat.ChatConfig(server.url(), 'fixture', mode='json_schema'), timeout=2)
        monkeypatch.setattr(client, '_connect_timeout', 0.1)
        reply, capture = chat.complete_unit(client, 'Translate', {}, sp._TRANSLATION_SCHEMA, kind='script_translation')
        assert reply == {'translations': [{'id': 1, 'text_vi': 'Trở về.'}]}
        assert capture.transport['connect_timeout_seconds'] == 0.1
        assert capture.transport['timeout_seconds'] == 2
        assert capture.timings['headers'] > 100 and len(calls) == 1


@pytest.mark.parametrize(('error', 'code'), [(TimeoutError(), 'response_timeout'),
                                             (http.client.RemoteDisconnected(), 'disconnected')])
def test_lost_headers_never_replayed(monkeypatch, error, code):
    conn = _mock_chat_reply(monkeypatch, 'application/json', b'')
    conn.getresponse.side_effect = error
    attempts = []
    client = chat.ChatClient(chat.ChatConfig('http://127.0.0.1', 'fixture'),
                             on_usage=lambda *args: attempts.append(args[-1]))
    with pytest.raises(chat.ChatError) as failure:
        client.complete('Translate', {}, kind='script_translation')
    assert failure.value.uncertain and len(attempts) == 1 and attempts[0]['sent']
    assert attempts[0]['failure_code'] == code
    assert 'headers' in attempts[0]['timings']
    conn.request.assert_called_once()


@pytest.mark.parametrize('extra', [{'invalid': True}, {'invalid': 0}, {'invalid': 'false'}, {'invalid': None},
                                   {'invalid': False, 'other': 1}, {'warning': False}])
def test_only_literal_false_marker_is_safe(extra):
    raw = {'translations': [{'id': 1, 'text_vi': 'Xin chào.'}], **extra}
    with pytest.raises(chat.ChatSchemaError):
        sp._translated_result(raw, {'segments': [{'first': 1, 'last': 1}]})


@pytest.mark.parametrize('rows', [[], [{'id': 1, 'text_vi': ''}], [{'id': 1, 'text_vi': 'a', 'other': 2}],
                                  [{'id': 2, 'text_vi': 'b'}], [{'id': 1, 'text_vi': 'a'}] * 2])
def test_invalid_false_cannot_override_translation_checks(rows):
    with pytest.raises((ValueError, chat.ChatSchemaError)):
        sp._translated_result({'translations': rows, 'invalid': False}, {'segments': [{'first': 1, 'last': 1}]})


def test_resume_old_failed_batch_without_paying_twice(tmp_path, monkeypatch):
    root = tmp_path / 'book'
    calls = []

    def translate(payload):
        calls.append(payload['sentences'][0]['text'])
        return {**_batch_reply(payload), 'invalid': False}

    with Project(root, create=True) as project:
        chapter = _long_translation(project)
        with monkeypatch.context() as old:
            old.setattr(sp, 'normalize_translation_envelope', lambda obj: obj)
            with pytest.raises(ValueError):
                sp.translate_chapter(project, chapter, Endpoint(translate=translate))
        assert len(calls) == 1
    with Project(root) as project:
        assert sp.translate_chapter(project, project.chapters()[0], Endpoint(translate=translate))
        assert len(calls) == len(set(calls)) == 3
        sp.validate_chapter(project, 1, 'vi')


def test_persisted_parallel_errors_have_scope_timings_and_no_recovered_failures(tmp_path):
    lib = tmp_path / 'library'
    source = tmp_path / 'source.txt'
    source.write_text('Intro. End.', encoding='utf8')
    with Project(lib / 'book', create=True) as project:
        project.append_volume(source, [DraftChapter('Harbor', 'Intro.'), DraftChapter('Pier', 'End.')])
        project.save_studio_job(job_id='test-job', intent={'mode': 'continue', 'volume_id': 1},
                                current_phase='translate', state='uncertain', updated_at='2026-12-12T20:09:10Z')
    svc = WebService(lib, machine=_ready_machine(tmp_path), which_fn=lambda _: 'ffmpeg')
    job = UsageRun(svc.usage_path, 'test-job', 'translate', 'continue', project_id='book', run_number=1,
                   chapters={1: (1, 'Harbor'), 2: (1, 'Pier')})
    job.start()
    job.begin_phase('translate')
    job.record('script_translation', None, None, {'chapter': 1, 'unit': 0, 'status': 'error', 'sent': False})
    job.record('script_translation', 1, 1, {'chapter': 1, 'unit': 0, 'status': 'ok'})
    job.record('script_translation', None, None, {'chapter': 1, 'unit': 25, 'status': 'uncertain',
               'request_id': 'old', 'batch_index': 3, 'batch_count': 4, 'timings': {'connect': 2156, 'headers': 15781}})
    job.record('script_translation', 2, 1, {'chapter': 2, 'unit': 0, 'status': 'invalid', 'failure_code': 'schema'})
    job.finish('uncertain')
    (lib / 'book' / 'chat-errors.jsonl').write_text('bad line\n' + json.dumps({
        'request_id': 'old', 'reason': 'private text', 'transport': {'error': {'type': 'RemoteDisconnected'}}}),
        encoding='utf8')
    issues = svc.get_project_job('book')['job']['request_issues']
    assert svc.get_project_detail('book')['job']['request_issues'] == issues
    assert [(i['chapter_title'], i['failure_code']) for i in issues] == [('Harbor', 'disconnected'), ('Pier', 'schema')]
    assert (issues[0]['batch_index'], issues[0]['batch_count']) == (3, 4)
    assert issues[0]['timings'] == {'connect': 2156, 'headers': 15781}
    assert 'private text' not in str(issues)
    assert run_detail(svc.usage_path, 'test-job')['attempts'][-1]['failure_code'] == 'schema'
    assert not request_issues(svc.usage_path, 'other', 1, 'test-job', 'translate')
    assert not request_issues(svc.usage_path, 'book', 2, 'test-job', 'translate')
    assert not request_issues(svc.usage_path, 'book', 1, 'test-job', 'analyze')
