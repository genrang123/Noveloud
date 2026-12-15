"""Exercise the shipping Python Project on disposable reader-versions fixtures."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import sys

from story_audiobook.projects import edition_exports, editions, project_library, project_runs, store, volume_runs
from story_audiobook.projects.importers import DraftChapter


def hold(root: Path) -> None:
    try:
        with store.Project(root):
            print('locked', flush=True)
            sys.stdin.readline()
    except ValueError as error:
        assert 'đang mở' in str(error), str(error)
        print('busy', flush=True)


def check_runs(root: Path) -> None:
    with store.Project(root) as project:
        assert [(r.number, r.active, r.main) for r in project_runs.list_runs(project)] == [
            (1, False, False), (2, True, False), (3, False, True),
        ]
        assert [(r.number, r.active, r.main) for r in volume_runs.list_runs(project, 1)] == [
            (1, False, False), (2, True, False), (3, False, True),
        ]
        chapter = next(c for c in project.chapters() if c.volume_id == 1)
        assert project.spans(chapter.id, 'vi')[2].translation == 'Vỏn vẹn một dòng.'
        assert project.db.execute('pragma integrity_check').fetchone() == ('ok',)
        assert not project.db.execute('pragma foreign_key_check').fetchall()
        project_runs.select_run(project, 3)
        assert project.db.execute('select count(*) from work').fetchone() == (0,)
        source_paths = project.db.execute('select source_path from volumes').fetchall()
        assert all(path.startswith('.project-runs/run-000003/source/') for path, in source_paths)
        volume_runs.select_run(project, 1, 1)
        project_runs.select_run(project, 2)
        volume_runs.set_main(project, 1, 2)


def check_append(root: Path, wanted: int) -> None:
    with store.Project(root) as project:
        assert len(project.volumes()) == wanted
        source = project.output_root / 'source' / 'volume-0003.txt'
        assert not (project.output_root / '.volume-append').exists()
        assert source.exists() == (wanted == 3)
        if wanted == 3:
            assert source.read_text(encoding='utf-8') == 'Bản thử thứ ba 🌊'
            assert (project.volumes()[-1].id, project.volumes()[-1].title) == (3, 'Tập 3')
            assert next(c for c in project.chapters() if c.volume_id == 3).text == 'Bản thử thứ ba 🌊'
            assert project.db.execute('pragma foreign_key_check').fetchall() == []


def interrupt_append(root: Path) -> None:
    source = root.parent / 'Tập 3.txt'
    source.write_text('Bản thử thứ ba 🌊', encoding='utf-8')
    real_write = store._write_append_manifest

    def interrupt(*args, **kwargs):
        path = real_write(*args, **kwargs)
        if kwargs['publish_method'] == 'link':
            os._exit(41)
        return path

    store._write_append_manifest = interrupt
    with store.Project(root) as project:
        project.append_volume(source, [DraftChapter('Chương 3', source.read_text(encoding='utf-8'))])
    raise AssertionError('Append did not use the expected hard-link publication')


def interrupt_wal(root: Path) -> None:
    path = root / '.project-runs' / 'run-000002' / 'project.db'
    with sqlite3.connect(path) as db:
        db.execute('pragma journal_mode=wal')
        db.execute('pragma wal_autocheckpoint=0')
        db.execute('pragma cache_size=2')
        db.execute("insert into settings values('fixture_test','committed')")
        db.commit()
        db.execute("update settings set value='uncommitted' where name='fixture_test'")
        db.execute("insert into settings values('uncommitted',zeroblob(600000))")
        os._exit(42)


def make_export(root: Path) -> None:
    with store.Project(root) as project:
        chapter = next(c for c in project.chapters() if c.volume_id == 1)
        source = project.audio_path(chapter.id, 'en')
        live = source.with_name('tap-0001.mp3')
        shutil.copyfile(source, live)
        stat = live.stat()
        project.set_setting('audio_export:en:1', json.dumps({
            'chapters': [[chapter.id, 'demo-audio']],
            'file': [stat.st_size, stat.st_mtime_ns],
            'sha256': hashlib.sha256(live.read_bytes()).hexdigest(),
        }))
        project.db.commit()


def check_archive(root: Path) -> None:
    with store.Project(root) as project:
        key = edition_exports.previous_setting_key('en', '1')
        receipt = edition_exports.parse_previous_export_receipt(project.setting(key), version='en', scope='1')
        assert receipt is not None
        archive = project.output_root / 'audio' / 'en' / '.previous' / receipt.archive_name
        assert archive.stat().st_mtime_ns == receipt.file_mtime_ns
        assert hashlib.sha256(archive.read_bytes()).hexdigest() == receipt.sha256
        assert project.setting('audio_export:en:1')


def make_native(root: Path) -> None:
    root.parent.mkdir(parents=True, exist_ok=True)
    vol1 = root.parent / 'vol1_seed.epub'
    vol1.write_bytes(b'PK\x03\x04\x00\x00native-seed-epub')
    with store.Project(root, create=True) as project:
        project.set_setting('project_title', 'Native Multi-Format')
        project_library.set_display_title(project, 'Native Multi-Format')
        project.append_volume(vol1, [DraftChapter('Chapter 1', 'First volume text.')])
        project.set_setting('native_workspace', 'import-v1')
        project.set_setting('target_language', 'vi')
        editions.record_volume_source_language(project, 1, 'en', origin='manual')
        (project.output_root / 'source' / 'cover.jpg').write_bytes(b'\xff\xd8\xff\xe0cover')
        project.db.commit()
        project.db.execute('PRAGMA wal_checkpoint(TRUNCATE)')
        project.run_catalog.execute('PRAGMA wal_checkpoint(TRUNCATE)')
    vol1.unlink()
    print(json.dumps({'novel_id': _read_novel_id(root)}))


def _read_novel_id(root: Path) -> str:
    with sqlite3.connect(root / 'project.db') as db:
        row = db.execute("SELECT value FROM settings WHERE name='novel_id'").fetchone()
        assert row is not None
        return str(row[0])


def check_native_reopen(root: Path) -> None:
    manifest = json.loads((root.parent / 'native_expect.json').read_text(encoding='utf-8'))
    with store.Project(root) as project:
        assert not (project.output_root / '.volume-append').exists()
        assert project.db.execute('pragma integrity_check').fetchone() == ('ok',)
        assert not project.db.execute('pragma foreign_key_check').fetchall()
        vols = project.volumes()
        vol_rows = project.db.execute(
            'SELECT id, title, source_name, source_path, source_sha256 FROM volumes ORDER BY id'
        ).fetchall()
        expected_vols = manifest['volumes']
        assert len(vols) == len(expected_vols), (vols, expected_vols)
        assert len(vol_rows) == len(expected_vols), (vol_rows, expected_vols)
        for vol, (vid, vtitle, source_name, source_path, source_sha256), exp in zip(
            vols, vol_rows, expected_vols, strict=True
        ):
            assert (vol.id, vol.title) == (vid, vtitle) == (exp['id'], exp['title'])
            assert source_name == exp['source_name']
            assert source_path == exp['source_path']
            assert source_sha256 == exp['source_sha256']
            disk_bytes = (project.root / exp['source_path']).read_bytes()
            assert hashlib.sha256(disk_bytes).hexdigest() == exp['source_sha256']
            info = editions.volume_source_info(project, vol.id)
            assert info.language == exp['language'], (vol.id, info, exp)
            assert info.origin == exp['origin'], (vol.id, info, exp)
        chapters = [
            {
                'volume_id': ch.volume_id,
                'title': ch.title,
                'text': ch.text,
                'included': bool(ch.included),
            }
            for ch in project.chapters()
        ]
        assert chapters == manifest['chapters'], (chapters, manifest['chapters'])
        assert project.setting('source_language', '') == manifest['source_language']
        project.db.execute('PRAGMA wal_checkpoint(TRUNCATE)')
        project.run_catalog.execute('PRAGMA wal_checkpoint(TRUNCATE)')


def native_interrupt_append(root: Path) -> None:
    source = root.parent / 'Interrupted.epub'
    source.write_bytes(b'PK\x03\x04\x00\x00interrupted-epub')
    real_write = store._write_append_manifest

    def interrupt(*args, **kwargs):
        path = real_write(*args, **kwargs)
        if kwargs['publish_method'] == 'link':
            os._exit(41)
        return path

    store._write_append_manifest = interrupt
    with store.Project(root) as project:
        project.append_volume(source, [DraftChapter('Chương EPUB', 'Nội dung EPUB.')])
    raise AssertionError('Append did not use the expected hard-link publication')


def check_native_recovery(root: Path, committed: bool) -> None:
    with store.Project(root) as project:
        assert not (project.output_root / '.volume-append').exists()
        assert project.db.execute('pragma integrity_check').fetchone() == ('ok',)
        assert not project.db.execute('pragma foreign_key_check').fetchall()
        source = project.output_root / 'source' / 'volume-0002.epub'
        if committed:
            assert len(project.volumes()) == 2
            assert source.is_file()
            expected_bytes = (root.parent / 'expected_vol2.epub').read_bytes()
            assert source.read_bytes() == expected_bytes
        else:
            assert len(project.volumes()) == 1
            assert not source.exists()
        project.db.execute('PRAGMA wal_checkpoint(TRUNCATE)')
        project.run_catalog.execute('PRAGMA wal_checkpoint(TRUNCATE)')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action')
    parser.add_argument('root', type=Path)
    args = parser.parse_args()
    if args.action in {'rolled-back', 'committed'}:
        check_append(args.root, 2 if args.action == 'rolled-back' else 3)
    elif args.action in {'native-rolled-back', 'native-committed'}:
        check_native_recovery(args.root, args.action == 'native-committed')
    else:
        {
            'hold': hold,
            'runs': check_runs,
            'interrupt-append': interrupt_append,
            'interrupt-wal': interrupt_wal,
            'make-export': make_export,
            'archive': check_archive,
            'make-native': make_native,
            'native-reopen': check_native_reopen,
            'native-interrupt-append': native_interrupt_append,
        }[args.action](args.root)
