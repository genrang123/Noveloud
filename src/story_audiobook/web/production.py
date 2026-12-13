"""A production survives multiple Studio workers. Only an explicit resume may force work."""
from __future__ import annotations

import hashlib
import json
import re
from collections.abc import Sequence
from dataclasses import dataclass

from ..json_types import is_list
from ..pipeline.workflow import PHASE_IDS
from ..projects.editions import source_language_for_volume
from ..projects.store import Chapter, Project, table_exists


@dataclass(frozen=True)
class ProductionScope:
    key: str
    fingerprint: str

    @classmethod
    def for_target(cls, project: Project, run: int, language: str, volume: int | None,
                   chapter: int | None, chapters: Sequence[Chapter]) -> ProductionScope:
        # Pipeline state changes after each phase, so scope_revision cannot identify a production.
        key = f'studio.production.{run}.{language}.{volume or 0}.{chapter or 0}'
        sources = {c.volume_id for c in chapters}
        data = ([(v, source_language_for_volume(project, v)) for v in sorted(sources)],
                [(c.volume_id, c.id) for c in chapters])
        return cls(key, hashlib.sha256(json.dumps(data).encode()).hexdigest())

    def load(self, project: Project) -> Production | None:
        raw = project.setting(self.key)
        if not raw:
            return None
        try:
            fields: object = json.loads(raw)
        except ValueError:
            return None
        if not is_list(fields) or len(fields) != 5 or not all(isinstance(x, str) for x in fields):
            return None
        fingerprint, identifier, mode, phase, strategy = fields
        if (fingerprint != self.fingerprint
                or not re.fullmatch('[0-9a-f]{16}', identifier)
                or mode not in ('single', 'from_phase', 'rerun_all', 'continue')
                or phase not in PHASE_IDS or strategy not in ('ai', 'local')):
            return None
        return Production(self, identifier, mode, phase, strategy)

    def pending(self, project: Project) -> dict[str, str] | None:
        saved = self.load(project)
        if saved is None or saved.mode == 'continue':
            return None
        return {'production_id': saved.id, 'phase': saved.phase, 'mode': saved.mode}


@dataclass(frozen=True)
class Production:
    scope: ProductionScope
    id: str
    mode: str  # 'continue' for ordinary work, otherwise the original forced scope
    phase: str
    strategy: str

    def _discard_checkpoints(self, project: Project) -> None:
        # Published results and uncertain requests live in separate, canonical project tables.
        if self.mode != 'continue' and table_exists(project.db, 'rerun_progress'):
            project.db.execute('DELETE FROM rerun_progress WHERE production_id=?', (self.id,))

    def begin(self, project: Project) -> None:
        with project.script_transaction():
            prior = self.scope.load(project)
            if prior and prior.id != self.id:
                prior._discard_checkpoints(project)
            self._save(project, self.phase)

    def _save(self, project: Project, phase: str) -> None:
        project.set_setting(self.scope.key, json.dumps(
            [self.scope.fingerprint, self.id, self.mode, phase, self.strategy]))

    def completed_step(self, project: Project, phase: str) -> None:
        if self.mode == 'single' or phase == 'merge_export':
            with project.script_transaction():
                self._discard_checkpoints(project)
                project.set_setting(self.scope.key, '')
        elif self.mode != 'continue':
            self._save(project, PHASE_IDS[PHASE_IDS.index(phase) + 1])
