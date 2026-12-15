"""Build a new native-reader fixture with the shipping Python storage code."""
import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile

from story_audiobook.pipeline.script_pipeline import _digest
from story_audiobook.projects import project_runs, registry, volume_prescan, volume_runs
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import AnalysisSpan, Project, _SCHEMA


SENTENCES = [
    ('At low tide, Nora found a green bottle wedged between two rocks. ',
     'Khi thủy triều xuống, Nora tìm thấy một chiếc chai xanh kẹt giữa hai tảng đá.'),
    ('Nora unfolded the letter. ', 'Nora mở lá thư ra.'),
    ('Just one line. ', 'Chỉ một dòng duy nhất.'),
    ('“Light the beacon tonight.” ', '“Đêm nay hãy thắp đèn hiệu.”'),
    ('Across the bay, the old lighthouse stood dark and silent.',
     'Bên kia vịnh, ngọn hải đăng cũ đứng im lìm trong bóng tối.'),
]


def make_legacy(library: Path, version: int, scratch: Path) -> None:
    """Use the actual Python v8 schema and migrations. Upgrade only a disposable backup."""
    root = library / 'legacy' / f'v{version}'
    root.mkdir(parents=True)
    restored = scratch / f'restored-v{version}'
    restored.mkdir()
    source = 'A light. A wave.'
    with closing(sqlite3.connect(root / 'project.db')) as db:
        db.executescript(_SCHEMA)
        with db:
            db.execute("INSERT INTO volumes(id,title) VALUES (1,'Coast')")
            db.execute("INSERT INTO chapters(id,title,text,included) VALUES (1,'Night',?,1)", (source,))
            db.execute("INSERT INTO settings VALUES ('source_language','en'),('target_language','vi')")
            db.execute("INSERT INTO characters(id,name) VALUES (1,'Nora')")
            db.execute("INSERT INTO spans(id,chapter,start,end,role,character) VALUES "
                       "(1,1,0,9,'character',1),(2,1,9,16,'narrator',NULL)")
            db.execute("INSERT INTO translations VALUES (1,'vi','Ánh sáng.','Ánh đèn.',0)")
            db.execute("INSERT INTO voices VALUES ('vieneu','vi','character:1','vieneu:demo','Nora',1)")
            db.execute("INSERT INTO audio VALUES (1,'vi','old-audio',0)")
            for unit, state in enumerate(('done', 'uncertain')):
                db.execute("INSERT INTO work VALUES (1,'translate','vi',?,?,?)",
                           (unit, _digest({'text': source, 'unit': unit}), state))
            if version == 11:
                registry.migrate(db)
                volume_prescan.migrate(db)
        assert db.execute('PRAGMA user_version').fetchone() == (version,)
        work = db.execute('SELECT * FROM work ORDER BY unit').fetchall()
        with closing(sqlite3.connect(restored / 'project.db')) as backup:
            db.backup(backup)
    with Project(restored) as upgraded:
        assert upgraded.db.execute('PRAGMA user_version').fetchone() == (12,)
        assert upgraded.db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
        assert not upgraded.db.execute('PRAGMA foreign_key_check').fetchall()
        assert upgraded.db.execute('SELECT * FROM work ORDER BY unit').fetchall() == work
        assert upgraded.voice_assignments('vi', 'vieneu')['character:1'] == ('vieneu:demo', 'Nora', True)
        spans = upgraded.spans(1, 'vi')
        expected = dict(source=[s.text for s in spans], vi=[s.translation for s in spans], work=work)
        assert expected['vi'][0] == 'Ánh đèn.'
        (root / 'expected.json').write_text(json.dumps(expected, ensure_ascii=False), encoding='utf-8')


def make_demo(library: Path) -> None:
    # Only create a new directory, never overwrite an existing library.
    library.mkdir(parents=True, exist_ok=False)
    root = library / 'lighthouse'
    with tempfile.TemporaryDirectory() as scratch, Project(root, create=True) as project:
        for version in (8, 11):
            make_legacy(library, version, Path(scratch))
        text = ''.join(source for source, _ in SENTENCES)
        for index, chapters in enumerate([
            [DraftChapter('The letter in the bottle', text),
             DraftChapter('Sóng và gió', 'Ha\u0309i đa\u0306ng 🌊\n海辺の灯台。')],
            [DraftChapter('A long crossing', ('The sea was calm. Mặt biển lặng sóng. 波。\n' * 9000)[:320000])],
        ], 1):
            source = Path(scratch) / f'Tập {index}.txt'
            source.write_text('\n'.join(c.text for c in chapters), encoding='utf-8')
            project.append_volume(source, chapters)
        project_runs.new_run(project)
        volume_runs.new_run(project, 1)
        project_runs.set_project_metadata(project, 'project_title', 'The Coastal Lighthouse')
        project.set_setting('native_demo', 'lighthouse-v1')
        project.set_setting('source_language', 'en')
        project.set_setting('target_language', 'en')
        chapter = next(c for c in project.chapters() if c.volume_id == 1)
        rows = []
        start = 0
        for i, (source, _) in enumerate(SENTENCES):
            end = start + len(source)
            role, name = ('character', 'Nora') if i == 3 else ('narrator', '')
            rows.append(AnalysisSpan(start, end, role, name))
            start = end
        project.apply_analysis(chapter.id, 0, len(text), rows, [], {})
        spans = project.spans(chapter.id)
        project.save_generated(chapter.id, 'vi', {s.id: line[1] for s, line in zip(spans, SENTENCES, strict=True)})
        project.set_translation(spans[2].id, 'vi', 'Vỏn vẹn một dòng.')
        project.db.execute("INSERT INTO voices VALUES ('vieneu','vi','narrator','vieneu:demo','Nora',1)")
        for unit, state in enumerate(('done', 'uncertain')):
            project.db.execute("INSERT INTO work VALUES (?,'translate','vi',?,?,?)",
                               (chapter.id, unit, _digest({'text': text, 'unit': unit}), state))
        path = project.audio_path(chapter.id, 'en')
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(Path(__file__).resolve().parents[1] / 'test-support/the-letter.mp3', path)
        pcm = subprocess.check_output(['ffmpeg', '-v', 'error', '-i', str(path), '-ar', '24000', '-ac', '1',
                                       '-f', 'u8', '-'])
        peaks = bytes(min(255, 2 * max(abs(b - 128) for b in pcm[i:i+300])) for i in range(0, len(pcm), 300))
        bounds = [(0, 3926), (4267, 5579), (6147, 6918), (7293, 8524), (8997, 12165)]
        project.save_chapter_audio_index(chapter.id, 'en', audio_fingerprint='demo-audio',
            file_size=path.stat().st_size, file_mtime_ns=path.stat().st_mtime_ns,
            sample_rate=24000, frame_count=len(pcm), peaks=peaks,
            cues=[(i, s.id, lo * 24, hi * 24) for i, (s, (lo, hi)) in enumerate(zip(spans, bounds, strict=True))],
            file_sha256=hashlib.sha256(path.read_bytes()).hexdigest())
        expected = dict(chapter=chapter.id, source=[s.text for s in spans],
                        vi=[s.translation for s in project.spans(chapter.id, 'vi')],
                        cues=project.get_chapter_audio_cues(chapter.id, 'en'))
        (library / 'expected.json').write_text(json.dumps(expected, ensure_ascii=False), encoding='utf-8')
        project.db.commit()
        with closing(sqlite3.connect(Path(scratch) / 'restore.db')) as backup:
            project.db.backup(backup)
            assert backup.execute('pragma integrity_check').fetchone() == ('ok',)
            assert not backup.execute('pragma foreign_key_check').fetchall()
            assert backup.execute('select count(*) from chapter_audio_cues').fetchone()[0] == len(spans)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    make_demo(parser.parse_args().folder)
