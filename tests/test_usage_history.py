from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sqlite3
from threading import Thread

from story_audiobook.chat.token_usage import record_usage, usage_totals
from story_audiobook.chat.usage_history import UsageRun, list_runs, run_detail
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project
from story_audiobook.web import WebService, create_server
from test_web_studio import _http, _ready_machine, _start_server, _wait_for


def test_concurrent_usage_history_survives_reopen_and_keeps_legacy_separate(tmp_path):
    path = tmp_path / 'usage.db'
    assert list_runs(path, offset=0, limit=5) == {'runs': [], 'total': 0, 'unassigned': 0}
    assert not path.exists()
    record_usage(path, 'old', 20, 4)
    jobs = [UsageRun(path, f'job-{i}', 'analyze', 'continue', project_id=f'book-{i}',
                     run_number=i, chapters={1: (i, f'Chapter {i}')}) for i in (1, 2)]
    for job in jobs:
        job.start(model='fixture')
        job.begin_phase('analyze')
    with ThreadPoolExecutor(max_workers=6) as pool:
        futures = [pool.submit(job.record, 'script', 10, 5, {
            'chapter': 1, 'request_id': f'{job.job_id}-{index}', 'cached_tokens': 7, 'reasoning_tokens': 1,
        }) for index in range(8) for job in jobs]
        for future in futures:
            future.result()
    for job in jobs:
        job.end_phase()
        job.begin_phase('translate')
        job.record('script_translation', 3, None, {'status': 'uncertain', 'sent': True})
        job.record('script_translation', None, None, {'status': 'error', 'sent': False})
        job.finish('uncertain')
    page = list_runs(path, offset=1, limit=1)
    assert page['total'] == 2 and page['unassigned'] == 1
    assert page['runs'][0]['job_id'] == 'job-1'
    for job in jobs:
        detail = run_detail(path, job.job_id)
        run = detail['run']
        assert (run['requests'], run['unsent'], run['missing']) == (9, 1, 1)
        assert (run['incoming'], run['outgoing'], run['total']) == (83, 40, 123)
        assert (run['cached_tokens'], run['reasoning_tokens'], run['cached_reported']) == (56, 8, 8)
        assert [(p['phase'], p['status'], p['total']) for p in detail['phases']] == [
            ('analyze', 'completed', 120), ('translate', 'uncertain', 3)]
        assert all(a['chapter_title'] == f'Chapter {job.run_number}' and a['volume_id'] == job.run_number
                   for a in detail['attempts'] if a['chapter'])
        assert len(detail['attempts']) == 10 and detail['attempts'][-1]['total'] is None
    assert usage_totals(path) == (186, 84, 2)
    assert run_detail(path, 'missing') is None


def test_local_and_interrupted_phases(tmp_path):
    path = tmp_path / 'usage.db'
    job = UsageRun(path, 'local', 'assign_voices', 'continue')
    job.start()
    job.begin_phase('assign_voices')
    job.end_phase()
    job.begin_phase('synthesize_audio')
    detail = run_detail(path, 'local')
    assert detail['run']['status'] == 'running' and detail['run']['requests'] == 0
    assert detail['phases'][0]['total'] == 0 and detail['phases'][0]['cached_tokens'] is None
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("UPDATE usage_runs SET session_id='old-session'")
    reopened = run_detail(path, 'local')
    assert reopened['run']['status'] == 'interrupted'
    assert [p['status'] for p in reopened['phases']] == ['completed', 'interrupted']


def test_web_job_history_real_transport_batches_rerun_and_probe(tmp_path):
    reject_translation = False

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            payload = json.loads(body['messages'][1]['content'])
            assert 'job_id' not in payload and 'batch_index' not in payload
            if 'probe' in payload:
                reply = {'ok': True}
            elif 'segments' in payload:
                assert 'sentences' not in payload and all(s['text'] for s in payload['segments'])
                reply = {'translations': [{'id': s['id'], 'text_vi': 'Bản dịch riêng tư.'}
                                          for s in payload['segments']]}
                if reject_translation:
                    reply['translations'][0]['text_vi'] = ''
            else:
                reply = {'pov_type': 'third_person', 'pov_character_id': None,
                         'segments': [{'first': s[0], 'last': s[0], 'type': 'narration',
                                       'speaker_id': 'n', 'pov_type': 'third_person', 'pov_character_id': None}
                                      for s in payload['sentences']], 'temp_entities': []}
            data = json.dumps({'choices': [{'message': {'content': json.dumps(reply)}, 'finish_reason': 'stop'}],
                               'usage': {'input_tokens': 42, 'output_tokens': 12,
                                         'input_tokens_details': {'cached_tokens': 13},
                                         'output_tokens_details': {'reasoning_tokens': 4}}}).encode()
            self.send_response(200)
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as stub:
        Thread(target=stub.serve_forever, daemon=True).start()
        endpoint = f'http://127.0.0.1:{stub.server_port}/v1'
        lib = tmp_path / 'library'
        source = tmp_path / 'source.txt'
        text = '\n'.join(f'Private manuscript {i}.' for i in range(85))
        source.write_text(text, encoding='utf8')
        with Project(lib / 'book', create=True) as project:
            project.set_setting('project_title', 'The lighthouse')
            project.append_volume(source, [DraftChapter('Harbor', text)])
            project.allow_endpoint(endpoint)
        svc = WebService(lib, machine=_ready_machine(tmp_path, endpoint=endpoint),
                         which_fn=lambda _: 'ffmpeg', get_secret_fn=lambda _: 'private-api-key')
        server = create_server(library_dir=lib, port=0, service=svc)
        _start_server(server)
        try:
            def get(path):
                status, _, data = _http(server, 'GET', '/api/usage/runs' + path)
                assert status == 200, data
                return json.loads(data)

            assert get('')['runs'] == []
            for phase, rerun in [('analyze', False), ('translate', False), ('translate', True)]:
                code, _, raw = _http(server, 'POST', '/api/projects/book/run', auth=True,
                                     body={'mode': 'single', 'phase': phase, 'rerun': rerun})
                assert code == 202, raw
                _wait_for(lambda: not svc.get_project_job('book')['job']['active'])
                detail = get('/' + json.loads(raw)['job_id'])
                run = detail['run']
                assert run['status'] == 'completed', svc.get_project_job('book')['job']['error']
                assert run['project_id'] == 'book' and run['project_title'] == 'The lighthouse'
                assert run['phase'] == phase and run['rerun'] is rerun and run['target_language'] == 'vi'
                assert run['total'] == detail['phases'][0]['total'] == len(detail['attempts']) * 54
                for request in detail['attempts']:
                    assert request['status'] == 'ok' and request['http_status'] == 200
                    field = 'segments' if phase == 'translate' else 'sentences'
                    assert request['payload_chars'] > request['payload_sizes'][field] > 0
                    assert request['duration_ms'] >= 0 and request['chapter_title'] == 'Harbor'
                    assert request['cached_tokens'] == 13 and request['reasoning_tokens'] == 4
                if phase == 'translate':
                    assert [(a['batch_index'], a['batch_count']) for a in detail['attempts']] == [(1, 2), (2, 2)]
            code, _, raw = _http(server, 'POST', '/api/settings/probe/ai', auth=True,
                                 body={'base_url': endpoint, 'model': 'test-probe', 'streaming': False})
            assert code == 200, raw
            page = get('?offset=0&limit=2')
            assert page['total'] == 4 and len(page['runs']) == 2
            assert page['runs'][0]['mode'] == 'probe' and page['runs'][0]['total'] == 54
            assert _http(server, 'GET', '/api/usage/runs/unknown')[0] == 404
            assert _http(server, 'GET', '/api/usage/runs?limit=999')[0] in (400, 422)
            assert usage_totals(svc.usage_path) == (252, 72, 0)
            # The HTTP envelope and JSON are valid, but a blank line cannot be published.
            reject_translation = True
            code, _, raw = _http(server, 'POST', '/api/projects/book/run', auth=True,
                                 body={'mode': 'single', 'phase': 'translate', 'rerun': True})
            assert code == 202, raw
            _wait_for(lambda: not svc.get_project_job('book')['job']['active'])
            rejected = get('/' + json.loads(raw)['job_id'])
            assert rejected['run']['status'] == 'error'
            assert rejected['phases'][0]['status'] == 'error'
            assert [(a['status'], a['total']) for a in rejected['attempts']] == [('invalid', 54)]
            assert usage_totals(svc.usage_path) == (294, 84, 0)
            # Continue the same single-step production even though the old translation is usable.
            reject_translation = False
            pid = rejected['run']['production_id']
            code, _, raw = _http(server, 'POST', '/api/projects/book/run', auth=True,
                                 body={'mode': 'continue', 'resume_production_id': pid})
            assert code == 202, raw
            _wait_for(lambda: not svc.get_project_job('book')['job']['active'])
            code, _, data = _http(server, 'GET', '/api/usage/productions/' + pid)
            group = json.loads(data)
            assert code == 200 and group['run']['status'] == 'completed'
            assert [j['mode'] for j in group['jobs']] == ['single', 'continue']
            assert [j['total'] for j in group['jobs']] == [54, 108]
            assert [a['batch_index'] for a in group['attempts']] == [1, 1, 2]
            assert [a['status'] for a in group['attempts']] == ['invalid', 'ok', 'ok']
            assert group['run']['total'] == group['phases'][0]['total'] == 162
            assert usage_totals(svc.usage_path) == (378, 108, 0)
            with closing(sqlite3.connect(svc.usage_path)) as db:
                stored = '\n'.join(db.iterdump())
                for private in ('private-api-key', 'Private manuscript', 'Bản dịch riêng tư', 'Translate the supplied'):
                    assert private not in stored
        finally:
            server.shutdown()
            server.server_close()
            stub.shutdown()
