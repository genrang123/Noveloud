import json
import sqlite3
from collections.abc import Generator
from contextlib import closing, contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict


class UsageContext(TypedDict, total=False):
    request_id: str | None
    chapter: int | None
    unit: int | None
    model: str | None
    host: str | None
    operation: str | None
    reasoning_tokens: int | None
    cached_tokens: int | None
    timings: dict[str, float] | None
    sent: bool
    status: str
    failure_code: str | None
    started_at: str | None
    http_status: int | None
    instruction_chars: int | None
    payload_chars: int | None
    schema_chars: int | None
    batch_index: int | None
    batch_count: int | None
    connection_attempt: int
    payload_sizes: dict[str, int]


@dataclass(frozen=True)
class UsageRow:
    kind: str
    requests: int | None
    incoming: int
    outgoing: int
    missing: int


@dataclass(frozen=True)
class RequestUsageRow:
    kind: str
    recorded_at: str
    incoming: int | None
    outgoing: int | None
    request_id: str | None
    chapter: int | None
    unit: int | None
    model: str | None
    host: str | None
    operation: str | None
    sent: bool | None
    reasoning_tokens: int | None
    cached_tokens: int | None
    timings: dict[str, float]

    @property
    def missing(self) -> bool:
        return self.incoming is None or self.outgoing is None

    @property
    def total(self) -> int | None:
        if self.incoming is None or self.outgoing is None:
            return None
        return self.incoming + self.outgoing


@contextmanager
def open_usage_db(path: Path) -> Generator[sqlite3.Connection]:
    path.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(path, timeout=30.0)) as db, db:
        # Keep the old schema so an older app can still read and increment these totals.
        db.execute("CREATE TABLE IF NOT EXISTS totals (id INTEGER PRIMARY KEY, "
                   "input INTEGER NOT NULL, output INTEGER NOT NULL, missing INTEGER NOT NULL)")
        db.execute("CREATE TABLE IF NOT EXISTS attempts (kind TEXT NOT NULL, "
                   "recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, "
                   "input INTEGER, output INTEGER)")
        columns = {row[1] for row in db.execute('PRAGMA table_info(attempts)')}
        for name, kind in (('request_id', 'TEXT'), ('chapter', 'INTEGER'), ('unit', 'INTEGER'),
                           ('model', 'TEXT'), ('host', 'TEXT'), ('operation', 'TEXT'),
                           ('reasoning_tokens', 'INTEGER'), ('cached_tokens', 'INTEGER'), ('timings', 'TEXT'),
                           ('sent', 'INTEGER'), ('job_id', 'TEXT'), ('phase', 'TEXT'),
                           ('volume_id', 'INTEGER'), ('chapter_title', 'TEXT'), ('status', 'TEXT'),
                           ('started_at', 'TEXT'), ('http_status', 'INTEGER'), ('batch_index', 'INTEGER'),
                           ('batch_count', 'INTEGER'), ('connection_attempt', 'INTEGER'),
                           ('instruction_chars', 'INTEGER'), ('payload_chars', 'INTEGER'),
                           ('schema_chars', 'INTEGER'), ('payload_sizes', 'TEXT'), ('failure_code', 'TEXT')):
            if name not in columns:
                try:
                    db.execute(f'ALTER TABLE attempts ADD COLUMN {name} {kind}')
                except sqlite3.OperationalError:
                    columns = {row[1] for row in db.execute('PRAGMA table_info(attempts)')}
                    if name not in columns:
                        raise
                else:
                    columns.add(name)
        db.execute('CREATE INDEX IF NOT EXISTS attempts_by_job ON attempts(job_id,phase)')
        db.execute('''CREATE TABLE IF NOT EXISTS usage_runs (
            job_id TEXT PRIMARY KEY, project_id TEXT, project_title TEXT, run_number INTEGER,
            volume_id INTEGER, chapter_id INTEGER, target_language TEXT, mode TEXT NOT NULL,
            rerun INTEGER NOT NULL, phase TEXT NOT NULL, status TEXT NOT NULL,
            started_at TEXT NOT NULL, finished_at TEXT, model TEXT, reasoning_effort TEXT,
            response_mode TEXT, streaming INTEGER, session_id TEXT NOT NULL)''')
        if not any(row[1] == 'production_id' for row in db.execute('PRAGMA table_info(usage_runs)')):
            try:
                db.execute('ALTER TABLE usage_runs ADD COLUMN production_id TEXT')
            except sqlite3.OperationalError:
                if not any(row[1] == 'production_id' for row in db.execute('PRAGMA table_info(usage_runs)')):
                    raise
        db.execute('''CREATE INDEX IF NOT EXISTS usage_by_production
                      ON usage_runs(COALESCE(production_id,job_id))''')
        db.execute('''CREATE TABLE IF NOT EXISTS usage_phases (
            job_id TEXT NOT NULL, phase TEXT NOT NULL, status TEXT NOT NULL,
            started_at TEXT NOT NULL, finished_at TEXT, PRIMARY KEY(job_id,phase))''')
        yield db


def record_usage(path: Path, kind: str, incoming: int | None,
                 outgoing: int | None, *, request_id: str | None = None,
                 chapter: int | None = None, unit: int | None = None,
                 model: str | None = None, host: str | None = None, operation: str | None = None,
                 reasoning_tokens: int | None = None, cached_tokens: int | None = None,
                 timings: dict[str, float] | None = None, sent: bool = True,
                 job_id: str | None = None, phase: str | None = None, volume_id: int | None = None,
                 chapter_title: str | None = None, status: str | None = None, started_at: str | None = None,
                 http_status: int | None = None, batch_index: int | None = None, batch_count: int | None = None,
                 connection_attempt: int | None = None, instruction_chars: int | None = None,
                 payload_chars: int | None = None, schema_chars: int | None = None,
                 payload_sizes: dict[str, int] | None = None, failure_code: str | None = None) -> tuple[int, int, int]:
    """Record one UTC-timestamped attempt with local request context and return library totals."""
    if kind == "legacy":
        raise ValueError("'legacy' is reserved for unclassified totals")

    with open_usage_db(path) as db:
        db.execute('''INSERT INTO attempts (
            kind,input,output,request_id,chapter,unit,model,host,operation,reasoning_tokens,cached_tokens,
            timings,sent,job_id,phase,volume_id,chapter_title,status,started_at,http_status,batch_index,
            batch_count,connection_attempt,instruction_chars,payload_chars,schema_chars,payload_sizes,failure_code)
            VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)''',
            (kind, incoming, outgoing, request_id, chapter, unit, model, host, operation,
             reasoning_tokens, cached_tokens, json.dumps(timings) if timings is not None else None, sent,
             job_id, phase, volume_id, chapter_title, status, started_at, http_status, batch_index, batch_count,
             connection_attempt, instruction_chars, payload_chars, schema_chars,
             json.dumps(payload_sizes) if payload_sizes is not None else None, failure_code))
        if sent:
            db.execute("INSERT INTO totals VALUES (1,?,?,?) ON CONFLICT(id) DO UPDATE SET "
                       "input=input+excluded.input, output=output+excluded.output, "
                       "missing=missing+excluded.missing",
                       (incoming or 0, outgoing or 0, int(incoming is None or outgoing is None)))
        return _read_totals(db) or (0, 0, 0)


def _read_totals(db: sqlite3.Connection) -> tuple[int, int, int] | None:
    return db.execute("SELECT input,output,missing FROM totals WHERE id=1").fetchone()


def usage_totals(path: Path) -> tuple[int, int, int]:
    """Return recorded input, output, and missing-usage counts without scanning attempts."""
    with open_usage_db(path) as db:
        return _read_totals(db) or (0, 0, 0)


def usage_rows(path: Path) -> list[UsageRow]:
    """Rank operations by known tokens and report requests with either count missing."""
    with open_usage_db(path) as db:
        db.execute("BEGIN")
        totals = _read_totals(db)
        rows = [UsageRow(*values) for values in db.execute(
            "SELECT kind,COUNT(*),COALESCE(SUM(input),0),COALESCE(SUM(output),0),"
            "SUM(input IS NULL OR output IS NULL) FROM attempts WHERE sent IS NOT 0 GROUP BY kind"
        )]

    if totals is not None:
        # Both versions increment totals, but only new writes create attempt rows.
        legacy = (totals[0] - sum(row.incoming for row in rows),
                  totals[1] - sum(row.outgoing for row in rows),
                  totals[2] - sum(row.missing for row in rows))
        if any(legacy) or not rows:
            rows.append(UsageRow("legacy", None, *legacy))
    return sorted(rows, key=lambda row: (-(row.incoming + row.outgoing), row.kind))


def request_usage_rows(path: Path, limit: int = 100) -> list[RequestUsageRow]:
    """Rank requests by known input plus output; missing counts never imply a known total."""
    if type(limit) is not int or limit < 0:
        raise ValueError('limit must be a non-negative integer')
    with open_usage_db(path) as db:
        values = db.execute(
            'SELECT kind,recorded_at,input,output,request_id,chapter,unit,model,host,operation,sent,'
            'reasoning_tokens,cached_tokens,timings FROM attempts '
            'ORDER BY COALESCE(input,0)+COALESCE(output,0) DESC, '
            '(input IS NULL OR output IS NULL), (sent IS 0), rowid DESC LIMIT ?', (limit,)
        ).fetchall()
    return [RequestUsageRow(row[0], row[1], row[2], row[3], row[4], row[5], row[6], row[7], row[8], row[9],
                            None if row[10] is None else bool(row[10]), row[11], row[12],
                            json.loads(row[13]) if row[13] is not None else {}) for row in values]
