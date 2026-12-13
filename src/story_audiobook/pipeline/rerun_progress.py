"""Project-local checkpoints for an explicitly identified staged rerun."""
from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from hashlib import sha256
import json
from typing import Any

from ..chat.chat_client import ChatClient
from ..projects import volume_prescan
from ..projects.store import Project, table_exists


@dataclass(frozen=True)
class RerunProgress:
    project: Project
    production_id: str
    chapter: int
    version: str

    def install(self) -> None:
        # Chapter IDs belong to one volume run. Deleting that run's chapters also drops its checkpoints.
        self.project.db.execute('''CREATE TABLE IF NOT EXISTS rerun_progress (
            production_id TEXT NOT NULL,
            chapter INTEGER NOT NULL REFERENCES chapters(id) ON DELETE CASCADE,
            version TEXT NOT NULL,
            kind TEXT NOT NULL,
            unit INTEGER NOT NULL,
            fingerprint TEXT NOT NULL,
            result TEXT NOT NULL,
            PRIMARY KEY(production_id, chapter, version, kind, unit)
        )''')

    @property
    def scope(self) -> tuple[str, int, str]:
        return self.production_id, self.chapter, self.version

    def load(self, kind: str, unit: int, fingerprint: str) -> dict[str, Any] | None:
        if not table_exists(self.project.db, 'rerun_progress'):
            return None
        row = self.project.db.execute('''SELECT result FROM rerun_progress
            WHERE production_id=? AND chapter=? AND version=? AND kind=? AND unit=? AND fingerprint=?''',
            (*self.scope, kind, unit, fingerprint)).fetchone()
        return json.loads(row[0]) if row else None

    def save(self, kind: str, unit: int, fingerprint: str, result: dict[str, Any]) -> None:
        """Write inside the transaction that resolves the corresponding request or publishes output."""
        self.install()
        self.project.db.execute('INSERT OR REPLACE INTO rerun_progress VALUES (?,?,?,?,?,?,?)',
                                (*self.scope, kind, unit, fingerprint, json.dumps(result, ensure_ascii=False)))

    def finish(self, kind: str, fingerprint: str, *request_kinds: str) -> None:
        self.save(kind, 0, fingerprint, {})
        self.project.db.executemany('''DELETE FROM rerun_progress
            WHERE production_id=? AND chapter=? AND version=? AND kind=?''',
            [(*self.scope, key) for request_kind in request_kinds
             for key in (request_kind, f'{request_kind}:draft', f'{request_kind}:prior')])


def rerun_prescan(
    project: Project, volume_id: int, chat: ChatClient, production_id: str,
    retry_uncertain: bool | set[tuple[int, str, str, int]],
    pause: Callable[[], bool], progress: Callable[[str], None],
) -> bool:
    """Reuse a published prescan only if this production committed it for the current input."""
    run, source, chapters = volume_prescan._scope(project, volume_id)
    if not chapters:
        raise ValueError('Tập không có chương chứa nội dung để quét trước.')
    checkpoint = RerunProgress(project, production_id, chapters[0]['id'], '')
    config = [chat.config.base_url, chat.config.model, chat.config.mode]
    cache = volume_prescan._cache(config)  # pyright: ignore[reportPrivateUsage]
    fingerprint = volume_prescan._fingerprint(volume_id, run, source, chapters, cache)

    def receipt_fingerprint(result: str) -> str:
        inputs = (fingerprint, chat.config.streaming, chat.config.reasoning_effort, result)
        return sha256(json.dumps(inputs, ensure_ascii=False).encode('utf-8')).hexdigest()

    def published(_fingerprint: str, result: dict[str, Any]) -> None:
        checkpoint.finish('prescan', receipt_fingerprint(json.dumps(result, ensure_ascii=False)))

    receipt = volume_prescan._result(project, volume_id)
    already_published = (receipt is not None and receipt[:2] == (fingerprint, 'done')
                         and checkpoint.load('prescan', 0, receipt_fingerprint(receipt[2])) is not None)
    return volume_prescan.prescan_volume(
        project, volume_id, chat, retry_uncertain=retry_uncertain, pause=pause, progress=progress,
        force=not already_published, on_published=published,
    )
