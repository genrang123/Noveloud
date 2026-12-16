-- A closed library retains its last job even after the worker closes. Keep its receipt
-- (including uncertainty) without granting Native permission to resume it.
SELECT 1 FROM studio_job WHERE state NOT IN ('completed','paused','uncertain','error')
UNION ALL SELECT 1 FROM chapter_runs WHERE state='running'
UNION ALL SELECT 1 FROM work WHERE state='running'
UNION ALL SELECT 1 FROM script_chunks WHERE state='running'
UNION ALL SELECT 1 FROM volume_prescans WHERE state='running'
