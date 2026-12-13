"""Production history, rerun boundaries, and recovery using only local workers."""
from contextlib import closing
import sqlite3

import pytest

from story_audiobook.chat.usage_history import UsageRun, list_runs, run_detail
from story_audiobook.pipeline.workflow import PHASE_IDS
from story_audiobook.projects.editions import record_volume_source_language
from story_audiobook.projects.store import Project
from story_audiobook.web import WebService
from test_phase_rerun import _build_service_and_server, _http, _run_and_wait, _ready_machine


def test_production_sums_each_request_once_and_excludes_probes(tmp_path):
    path = tmp_path / 'token-usage.db'
    for i, status in enumerate(('paused', 'uncertain', 'completed')):
        job = UsageRun(path, f'job{i}', 'translate', 'continue', production_id='p')
        job.start()
        job.begin_phase('translate')
        job.record('script_translation', 12, 4, {'cached_tokens': 2, 'reasoning_tokens': 1})
        if i == 1:
            job.record('script_translation', None, None, {'status': 'uncertain'})
            job.record('script_translation', None, None, {'sent': False})
        if i == 2:
            job.end_phase()
            job.begin_phase('assign_voices')
        job.finish(status)
    for mode in ('probe', 'single'):
        job = UsageRun(path, mode, 'probe' if mode == 'probe' else 'translate', mode)
        job.start()
        job.finish('completed')
    with closing(sqlite3.connect(path)) as db, db:
        # One second per execution, a day apart. The wait between executions is excluded.
        db.execute("""UPDATE usage_runs SET started_at='2026-02-0'||rowid||'T00:00:00Z',
                      finished_at='2026-02-0'||rowid||'T00:00:01Z' WHERE production_id='p'""")
        db.execute("""UPDATE usage_phases SET started_at='2026-02-01T00:00:00Z',
                      finished_at='2026-02-01T00:00:01Z' WHERE phase='translate'""")
    assert list_runs(path, offset=0, limit=10)['total'] == 5
    page = list_runs(path, offset=1, limit=1, productions=True)
    assert page['total'] == 2 and len(page['runs']) == 1
    detail = run_detail(path, 'p', production=True)
    assert detail is not None
    assert page['runs'][0] == detail['run']
    assert detail['run']['duration_ms'] == 3000
    assert [j['status'] for j in detail['jobs']] == ['paused', 'uncertain', 'completed']
    assert [a['job_id'] for a in detail['attempts']] == ['job0', 'job1', 'job1', 'job1', 'job2']
    first, last = detail['phases']
    assert first['duration_ms'] == 3000 and first['status'] == 'completed' and last['total'] == 0
    for data in (first, detail['run']):
        assert (data['requests'], data['unsent'], data['missing']) == (4, 1, 1)
        assert (data['incoming'], data['outgoing'], data['total']) == (36, 12, 48)
        assert (data['cached_tokens'], data['reasoning_tokens']) == (6, 3)
    assert run_detail(path, 'probe', production=True) is None
    assert run_detail(path, 'single', production=True)['run']['job_count'] == 1


@pytest.fixture
def studio(tmp_path, monkeypatch):
    svc, server, thread, state, root = _build_service_and_server(tmp_path, monkeypatch)
    try:
        yield svc, server, state
    finally:
        server.shutdown()
        server.server_close()
        thread.join(5)


def _start(studio, mode='continue', volume=1, status='completed', **options):
    svc, server, _ = studio
    code, payload, job = _run_and_wait(svc, server, 'rerun-book', dict(mode=mode, volume_id=volume, **options))
    assert code == 202, payload
    assert job['status'] == status, job['error']
    assert job['production_id']
    return job


def _detail(studio, job):
    code, data = _http(studio[1], 'GET', '/api/usage/productions/' + job['production_id'])
    assert code == 200
    return data


def test_phase_only_from_phase_and_full_are_distinct(studio):
    _, server, state = studio
    a = _start(studio, 'single', phase='analyze')
    b = _start(studio, 'single', phase='analyze', volume=2)
    c = _start(studio)
    assert a['production_id'] == c['production_id'] != b['production_id']
    assert [x['job_id'] for x in _detail(studio, c)['jobs']] == [a['job_id'], c['job_id']]
    for mode, phase, expected in [('single', 'translate', ('translate',)),
                                  ('from_phase', 'translate', PHASE_IDS[1:]),
                                  ('rerun_all', None, PHASE_IDS)]:
        state['calls'].clear()
        state['merge_calls'].clear()
        job = _start(studio, mode, phase=phase, rerun=True)
        detail = _detail(studio, job)
        assert detail['run']['job_count'] == 1 and detail['run']['mode'] == mode
        assert tuple(p['phase'] for p in detail['phases']) == expected
        assert bool(state['merge_calls']) == ('merge_export' in expected)
        assert any(k == 'prescan' for k, _ in state['calls']) == ('analyze' in expected)
        assert any(k == 'script_translation' for k, _ in state['calls'])
    code, page = _http(server, 'GET', '/api/usage/productions?limit=2')
    assert code == 200 and page['total'] == 5 and len(page['runs']) == 2
    assert _http(server, 'HEAD', '/api/usage/productions')[0] == 200
    assert _http(server, 'GET', '/api/usage/productions/not-found')[0] == 404


def test_original_all_rerun_does_not_call_translation_or_reset_other_volumes(studio):
    svc, server, state = studio
    with Project(svc.library_dir / 'rerun-book', create=False) as book:
        record_volume_source_language(book, 1, 'vi', origin='manual')
    job = _start(studio, 'rerun_all', rerun=True)
    assert not any(kind == 'script_translation' for kind, _ in state['calls'])
    step = _detail(studio, job)['phases'][1]
    assert (step['phase'], step['status'], step['requests']) == ('translate', 'skipped', 0)
    assert svc.get_project_detail('rerun-book', volume_id=2)['stats']['analyzed_chapters'] == 0
    assert _http(server, 'POST', '/api/projects/rerun-book/run', auth=True, body={
        'volume_id': 1, 'mode': 'from_phase', 'phase': 'translate', 'rerun': True})[0] == 409
    with Project(svc.library_dir / 'rerun-book', create=False) as book:
        assert not book.db.execute('SELECT 1 FROM rerun_progress').fetchall()


def test_resume_stays_in_production_and_does_not_repeat_completed_steps(studio, tmp_path):
    svc, server, state = studio
    _start(studio)
    state['fail_tts'] = True
    failed = _start(studio, 'rerun_all', rerun=True, status='error')
    pid = failed['production_id']
    reopened = WebService(svc.library_dir, machine=_ready_machine(tmp_path), which_fn=lambda _: 'ffmpeg')
    assert reopened.get_project_detail('rerun-book', volume_id=1)['pending_rerun'] == {
        'mode': 'rerun_all', 'phase': 'synthesize_audio', 'production_id': pid,
    }
    assert reopened.get_project_detail('rerun-book', volume_id=2)['pending_rerun'] is None
    state['fail_tts'] = False
    state['calls'].clear()
    resume = {'mode': 'continue', 'resume_production_id': pid}
    assert _http(server, 'POST', '/api/projects/rerun-book/run', body={**resume, 'volume_id': 2}, auth=True)[0] == 409
    done = _start(studio, resume_production_id=pid)
    assert done['production_id'] == pid and done['job_id'] != failed['job_id']
    assert state['calls'] == []
    result = _detail(studio, done)
    assert [j['status'] for j in result['jobs']] == ['error', 'completed']
    assert [p['phase'] for p in result['phases']] == list(PHASE_IDS)
    assert result['jobs'][-1]['phase'] == 'synthesize_audio'
    assert svc.get_project_detail('rerun-book', volume_id=1)['pending_rerun'] is None
    assert _http(server, 'POST', '/api/projects/rerun-book/run', body={**resume, 'volume_id': 1}, auth=True)[0] == 409


def test_starting_a_new_rerun_replaces_only_the_selected_checkpoint(studio):
    svc, server, state = studio
    state['fail_tts'] = True
    first, second = [
        _start(studio, 'rerun_all', volume=volume, rerun=True, status='error')['production_id']
        for volume in (1, 2)
    ]
    state['fail_tts'] = False
    fresh = _start(studio, 'single', phase='translate', rerun=True)
    assert fresh['production_id'] not in (first, second)
    with Project(svc.library_dir / 'rerun-book', create=False) as book:
        assert book.db.execute('SELECT DISTINCT production_id FROM rerun_progress').fetchall() == [(second,)]
    assert _http(server, 'POST', '/api/projects/rerun-book/run', auth=True, body={
        'mode': 'continue', 'volume_id': 1, 'resume_production_id': first})[0] == 409
    assert _start(studio, volume=2, resume_production_id=second)['production_id'] == second
    assert _http(server, 'GET', f'/api/usage/productions/{first}')[1]['run']['status'] == 'error'


def test_uncertain_resume_cannot_be_used_for_a_fresh_rerun(studio):
    svc, server, state = studio
    _start(studio)
    state.update(fail_kind='script_translation', fail_uncertain=True)
    job = _start(studio, 'from_phase', phase='translate', rerun=True, status='uncertain')
    state.update(fail_kind=None, fail_uncertain=False)
    state['calls'].clear()
    pid = job['production_id']
    resume = {'mode': 'continue', 'volume_id': 1, 'resume_production_id': pid}

    def confirm():
        status, err = _http(server, 'POST', '/api/projects/rerun-book/run', body=resume, auth=True)
        assert status == 409 and err['code'] == 'uncertain_confirmation_required'
        return err['details']['retry_token']

    token = confirm()
    status, err = _http(server, 'POST', '/api/projects/rerun-book/run', auth=True, body={
        'volume_id': 1, 'phase': 'translate', 'mode': 'from_phase', 'rerun': True, 'retry_token': token})
    assert status == 409 and err['code'] == 'invalid_retry_token'
    assert state['calls'] == [] and svc.get_usage_runs(offset=0, limit=1)['total'] == 2
    done = _start(studio, resume_production_id=pid, retry_token=confirm())
    assert done['production_id'] == pid
    assert [j['status'] for j in _detail(studio, done)['jobs']] == ['uncertain', 'completed']
    assert [kind for kind, _ in state['calls']] == ['script_translation']


def test_single_rerun_resume_stops_after_one_phase(studio):
    svc, _, state = studio
    _start(studio)
    state.update(fail_kind='script_translation')
    failed = _start(studio, 'single', phase='translate', rerun=True, status='error')
    pid = failed['production_id']
    assert svc.get_project_detail('rerun-book', volume_id=1)['pending_rerun']['mode'] == 'single'
    state.update(fail_kind=None)
    state['merge_calls'].clear()
    state['tts_calls'].clear()
    done = _start(studio, resume_production_id=pid)
    assert done['production_id'] == pid
    assert not state['merge_calls'] and not state['tts_calls']
    assert [p['phase'] for p in _detail(studio, done)['phases']] == ['translate']


def test_invalid_rerun_boundaries_never_start_a_job(studio):
    svc, server, state = studio
    for body in ({'mode': 'from_phase', 'rerun': True}, {'mode': 'rerun_all'},
                 {'mode': 'rerun_all', 'rerun': True, 'phase': 'translate'},
                 {'mode': 'rerun_all', 'rerun': True, 'chapter_id': 1},
                 {'mode': 'from_phase', 'phase': 'translate'}, {'resume_production_id': False},
                 {'mode': 'single', 'phase': 'translate', 'resume_production_id': 'x'}):
        assert _http(server, 'POST', '/api/projects/rerun-book/run', body=body, auth=True)[0] == 400
    assert not state['calls'] and svc.get_usage_runs(offset=0, limit=1)['total'] == 0
