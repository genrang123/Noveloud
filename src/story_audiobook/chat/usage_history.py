"""Persistent Studio execution history, distinct from a book's numbered project runs."""
from __future__ import annotations

import json
import sqlite3
from contextlib import closing, suppress
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any
from uuid import uuid4

from ..json_types import is_dict
from .diagnostics import prior_failure_codes
from .token_usage import UsageContext, open_usage_db, record_usage

_SESSION = uuid4().hex


def _now() -> str:
    return datetime.now(UTC).isoformat(timespec='milliseconds')


@dataclass
class UsageRun:
    """One instance per worker or explicit connection probe, shared by its chapter threads."""
    path: Path
    job_id: str
    phase: str
    mode: str
    project_id: str | None = None
    project_title: str | None = None
    run_number: int | None = None
    target_language: str | None = None
    volume_id: int | None = None
    chapter_id: int | None = None
    rerun: bool = False
    production_id: str | None = None
    chapters: dict[int, tuple[int, str]] = field(default_factory=dict[int, tuple[int, str]])

    def start(self, *, model: str | None = None, reasoning_effort: str | None = None,
              response_mode: str | None = None, streaming: bool | None = None) -> None:
        # Failure of the auxiliary usage store must never trigger another paid call.
        with suppress(OSError, sqlite3.Error), open_usage_db(self.path) as db:
            db.execute('''INSERT INTO usage_runs (
                job_id,project_id,project_title,run_number,volume_id,chapter_id,target_language,
                mode,rerun,phase,status,started_at,model,reasoning_effort,response_mode,streaming,session_id,production_id)
                VALUES (?,?,?,?,?,?,?,?,?,?,'running',?,?,?,?,?,?,?)''',
                (self.job_id, self.project_id, self.project_title, self.run_number, self.volume_id,
                 self.chapter_id, self.target_language, self.mode, self.rerun, self.phase, _now(),
                 model, reasoning_effort, response_mode, streaming, _SESSION, self.production_id))

    def begin_phase(self, phase: str) -> None:
        # Phase dispatch is sequential. All parallel chapter workers join before the next phase.
        self.phase = phase
        with suppress(OSError, sqlite3.Error), open_usage_db(self.path) as db:
            db.execute('''INSERT INTO usage_phases(job_id,phase,status,started_at)
                          VALUES (?,?,'running',?)''', (self.job_id, phase, _now()))

    def end_phase(self, status: str = 'completed') -> None:
        with suppress(OSError, sqlite3.Error), open_usage_db(self.path) as db:
            db.execute("UPDATE usage_phases SET status=?,finished_at=? WHERE job_id=? AND phase=? AND status='running'",
                       (status, _now(), self.job_id, self.phase))

    def finish(self, status: str) -> None:
        with suppress(OSError, sqlite3.Error), open_usage_db(self.path) as db:
            args = (status, _now(), self.job_id)
            db.execute("UPDATE usage_phases SET status=?,finished_at=? WHERE job_id=? AND status='running'", args)
            db.execute('UPDATE usage_runs SET status=?,finished_at=? WHERE job_id=?', args)

    def reject(self, request_id: str) -> None:
        """A domain check rejected JSON that passed the transport's schema validation."""
        with suppress(OSError, sqlite3.Error), open_usage_db(self.path) as db:
            db.execute("UPDATE attempts SET status='invalid' WHERE job_id=? AND request_id=? AND status='ok'",
                       (self.job_id, request_id))

    def record(self, kind: str, incoming: int | None, outgoing: int | None, context: UsageContext) -> None:
        chapter = context.get('chapter')
        volume, title = self.chapters.get(chapter, (self.volume_id, None)) if chapter is not None else (self.volume_id, None)
        with suppress(OSError, sqlite3.Error):
            record_usage(self.path, kind, incoming, outgoing, **context, job_id=self.job_id,
                         phase=self.phase, volume_id=volume, chapter_title=title)


# Only requests actually sent contribute to totals. Reasoning/cache are subsets, never added again.
_METRICS = '''
    COUNT(a.kind) FILTER (WHERE a.sent IS NOT 0) AS requests,
    COUNT(a.kind) FILTER (WHERE a.sent=0) AS unsent,
    COUNT(a.kind) FILTER (WHERE a.sent IS NOT 0 AND (a.input IS NULL OR a.output IS NULL)) AS missing,
    COALESCE(SUM(a.input) FILTER (WHERE a.sent IS NOT 0),0) AS incoming,
    COALESCE(SUM(a.output) FILTER (WHERE a.sent IS NOT 0),0) AS outgoing,
    SUM(a.reasoning_tokens) FILTER (WHERE a.sent IS NOT 0) AS reasoning_tokens,
    SUM(a.cached_tokens) FILTER (WHERE a.sent IS NOT 0) AS cached_tokens,
    COUNT(a.reasoning_tokens) FILTER (WHERE a.sent IS NOT 0) AS reasoning_reported,
    COUNT(a.cached_tokens) FILTER (WHERE a.sent IS NOT 0) AS cached_reported
'''


def _summary(row: sqlite3.Row) -> dict[str, Any]:
    data = dict(row)
    data['total'] = data['incoming'] + data['outgoing']
    if data.pop('session_id') != _SESSION and data['status'] == 'running':
        data['status'] = 'interrupted'
    if 'rerun' in data:
        data['rerun'] = bool(data['rerun'])
        if data['streaming'] is not None:
            data['streaming'] = bool(data['streaming'])
    return data


# Old jobs have no trustworthy continuation link. Each remains its own production.
_PRODUCTIONS = '''SELECT COALESCE(production_id,job_id) AS id, MIN(rowid) AS first_job,
                         MAX(rowid) AS last_job, COUNT(*) AS job_count,
                         CASE WHEN COUNT(finished_at)=COUNT(*) THEN
                           CAST(ROUND(SUM((julianday(finished_at)-julianday(started_at))*86400000)) AS INTEGER)
                         END AS duration_ms
                  FROM usage_runs WHERE mode <> 'probe' '''
_PRODUCTION_ROWS = f'''
    SELECT p.id AS job_id, p.id AS production_id, p.job_count, p.duration_ms, r.project_id, r.project_title,
           r.run_number, r.volume_id, r.chapter_id, r.target_language, r.mode, r.rerun, r.phase,
           r.started_at, r.model, r.reasoning_effort, r.response_mode, r.streaming,
           last.status, last.finished_at, last.session_id, {_METRICS}
    FROM page p JOIN usage_runs r ON r.rowid=p.first_job JOIN usage_runs last ON last.rowid=p.last_job
    JOIN usage_runs m ON COALESCE(m.production_id,m.job_id)=p.id
    LEFT JOIN attempts a ON a.job_id=m.job_id GROUP BY p.id ORDER BY p.last_job DESC
'''


def list_runs(path: Path, *, offset: int, limit: int, productions: bool = False) -> dict[str, Any]:
    if not path.is_file():
        return {'runs': [], 'total': 0, 'unassigned': 0}
    with open_usage_db(path) as db:
        db.row_factory = sqlite3.Row
        db.execute('BEGIN')
        if productions:
            query = ('WITH page AS (' + _PRODUCTIONS + 'GROUP BY id ORDER BY last_job DESC LIMIT ? OFFSET ?)'
                     + _PRODUCTION_ROWS)
            count = "SELECT COUNT(DISTINCT COALESCE(production_id,job_id)) FROM usage_runs WHERE mode <> 'probe'"
        else:
            query = f'''WITH page AS (
                SELECT rowid AS seq,* FROM usage_runs ORDER BY rowid DESC LIMIT ? OFFSET ?)
                SELECT r.*, {_METRICS} FROM page r LEFT JOIN attempts a ON a.job_id=r.job_id
                GROUP BY r.job_id ORDER BY r.seq DESC'''
            count = 'SELECT COUNT(*) FROM usage_runs'
        return {
            'runs': [_summary(row) for row in db.execute(query, (limit, offset))],
            'total': db.execute(count).fetchone()[0],
            'unassigned': db.execute('SELECT COUNT(*) FROM attempts WHERE job_id IS NULL').fetchone()[0],
        }


def request_issues(path: Path, project_id: str, run_number: int, job_id: str, phase: str,
                   *, diagnostics_path: Path | None = None) -> list[dict[str, Any]]:
    """Read the last result per work unit, excluding connection retries that later succeeded."""
    if not path.is_file():
        return []
    with suppress(OSError, sqlite3.Error, ValueError), closing(sqlite3.connect(
            path.resolve().as_uri() + '?mode=ro', uri=True, timeout=0.2)) as db:
        db.row_factory = sqlite3.Row
        # Existing libraries may not have recorded a precise failure category yet.
        failure = 'failure_code' if any(r[1] == 'failure_code' for r in db.execute(
            'PRAGMA table_info(attempts)')) else 'NULL AS failure_code'
        rows = db.execute(f'''WITH latest AS (
            SELECT MAX(a.rowid) AS id FROM attempts a JOIN usage_runs r ON r.job_id=a.job_id
            WHERE a.job_id=? AND a.phase=? AND r.project_id=? AND r.run_number=?
            GROUP BY a.kind,a.chapter,a.unit)
            SELECT request_id,chapter,chapter_title,volume_id,batch_index,batch_count,status,sent,http_status,timings,{failure}
            FROM attempts WHERE rowid IN (SELECT id FROM latest) AND status IN ('uncertain','error','invalid')
            ORDER BY status='uncertain' DESC,rowid LIMIT 8''', (job_id, phase, project_id, run_number))
        issues: list[dict[str, Any]] = []
        missing: dict[str, dict[str, Any]] = {}
        for row in rows:
            item = dict(row)
            item['sent'] = row['sent'] != 0
            timings = json.loads(row['timings'] or '{}')
            item['timings'] = {key: timings[key] for key in ('connect', 'headers')
                               if is_dict(timings) and type(timings.get(key)) in (float, int)}
            rid = item.pop('request_id')
            if not item['failure_code'] and isinstance(rid, str) and rid:
                missing[rid] = item
            issues.append(item)
        if diagnostics_path is not None:
            for rid, code in prior_failure_codes(diagnostics_path, set(missing)).items():
                missing[rid]['failure_code'] = code
        return issues
    return []


def run_detail(path: Path, job_id: str, *, production: bool = False) -> dict[str, Any] | None:
    if not path.is_file():
        return None
    with open_usage_db(path) as db:
        db.row_factory = sqlite3.Row
        db.execute('BEGIN')
        condition = "COALESCE(production_id,job_id)=? AND mode <> 'probe'" if production else 'job_id=?'
        members = f'WITH members AS (SELECT rowid AS seq,* FROM usage_runs WHERE {condition}) '
        jobs = [_summary(row) for row in db.execute(members + f'''
            SELECT m.*, {_METRICS} FROM members m LEFT JOIN attempts a ON a.job_id=m.job_id
            GROUP BY m.job_id ORDER BY m.seq''', (job_id,))]
        if not jobs:
            return None
        run = jobs[0]
        if production:
            query = 'WITH page AS (' + _PRODUCTIONS + 'AND COALESCE(production_id,job_id)=? GROUP BY id)' + _PRODUCTION_ROWS
            run = _summary(db.execute(query, (job_id,)).fetchone())
        # Aggregate elapsed time before joining attempts, so gaps and request counts never inflate it.
        phases = db.execute(members + f''', steps AS (
            SELECT p.phase, MIN(p.rowid) AS first_step, MAX(p.rowid) AS last_step,
                   CAST(ROUND(SUM((julianday(p.finished_at)-julianday(p.started_at))*86400000)) AS INTEGER) AS elapsed
            FROM usage_phases p JOIN members m ON m.job_id=p.job_id GROUP BY p.phase)
            SELECT l.job_id, s.phase, f.started_at, l.finished_at, l.status, r.session_id,
                   CASE WHEN l.finished_at IS NOT NULL THEN s.elapsed END AS duration_ms, {_METRICS}
            FROM steps s JOIN usage_phases f ON f.rowid=s.first_step JOIN usage_phases l ON l.rowid=s.last_step
            JOIN members r ON r.job_id=l.job_id CROSS JOIN members m
            LEFT JOIN attempts a ON a.job_id=m.job_id AND a.phase=s.phase GROUP BY s.phase ORDER BY s.first_step''',
            (job_id,))
        attempts: list[dict[str, Any]] = []
        for row in db.execute(members + '''SELECT job_id,phase,kind,operation,chapter,chapter_title,volume_id,unit,batch_index,
                batch_count,model,status,recorded_at,started_at,sent,input AS incoming,output AS outgoing,
                input+output AS total,reasoning_tokens,cached_tokens,timings,payload_chars,instruction_chars,
                schema_chars,payload_sizes,request_id,http_status,connection_attempt,failure_code
                FROM attempts WHERE job_id IN (SELECT job_id FROM members)
                ORDER BY COALESCE(started_at,recorded_at),rowid''', (job_id,)):
            item = dict(row)
            item['sent'] = row['sent'] != 0
            item['recorded_at'] = row['recorded_at'].replace(' ', 'T') + 'Z'
            item['timings'] = json.loads(row['timings'] or '{}')
            item['duration_ms'] = item['timings'].get('total')
            item['payload_sizes'] = json.loads(row['payload_sizes'] or '{}')
            attempts.append(item)
        result = {'run': run, 'phases': [_summary(row) for row in phases], 'attempts': attempts}
        if production:
            result['jobs'] = jobs
        return result
