"""Add synthetic history and compare a disposable restored library with its source."""

from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import sys

from story_audiobook.chat.usage_history import UsageRun, run_detail
from story_audiobook.projects.store import Project

ACTIVE = Path("python_continue/.project-runs/run-000002/project.db")


def prepare(source: Path) -> None:
    path = source / "token-usage.db"
    expected_file = source / "expected.json"
    data = json.loads(expected_file.read_text(encoding="utf-8"))
    main = data["main"]
    assert not path.exists() and main["provider"]["model"] == "fixture-model"
    with Project(source / "python_continue") as book:
        with book.db:
            book.db.execute(
                "INSERT INTO voices VALUES ('omnivoice','vi','Nora','fixture','Mira',1)"
            )
        chapter = main["chapters"]["ch1"]
        spans = book.spans(chapter)
        assert spans
        # Real MP3 bytes, synthetic timeline. This checks media identity, not alignment.
        mp3 = book.audio_path(chapter, "en")
        mp3.parent.mkdir(parents=True, exist_ok=True)
        sample = Path(__file__).resolve().parents[3] / "test-support/the-letter.mp3"
        mp3.write_bytes(sample.read_bytes())
        book.save_chapter_audio_index(
            chapter,
            "en",
            audio_fingerprint="migration-test",
            file_size=mp3.stat().st_size,
            file_mtime_ns=mp3.stat().st_mtime_ns,
            file_sha256=hashlib.sha256(mp3.read_bytes()).hexdigest(),
            sample_rate=24000,
            frame_count=24000 * len(spans),
            peaks=b"abc",
            cues=[(i, s.id, 24000 * i, 24000 * (i + 1)) for i, s in enumerate(spans)],
        )
    run = UsageRun(
        path,
        "cross-check",
        "translate",
        "continue",
        project_id=main["novel_id"],
        run_number=2,
        target_language="vi",
        volume_id=2,
    )
    run.start(model="fixture-model")
    run.begin_phase("translate")
    run.record(
        "script_translation",
        73,
        22,
        {"chapter": 3, "cached_tokens": 17, "reasoning_tokens": 5},
    )
    run.record(
        "script_translation",
        None,
        None,
        {"chapter": 4, "status": "uncertain", "sent": True},
    )
    run.record(
        "script_translation",
        None,
        None,
        {"chapter": 4, "status": "error", "sent": False},
    )
    run.finish("uncertain")
    detail = run_detail(path, "cross-check")
    assert detail and len(detail["attempts"]) == 3
    assert [detail["run"][key] for key in ("total", "missing", "unsent")] == [95, 1, 1]
    main["usage"] = detail
    expected_file.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")


def rows(path: Path) -> dict:
    with closing(
        sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)
    ) as db:
        tables = db.execute("SELECT name FROM sqlite_master WHERE type='table'")
        return {
            table: db.execute(
                'SELECT * FROM "' + table.replace('"', '""') + '"'
            ).fetchall()
            for (table,) in tables
        }


def check(source: Path, copy: Path) -> None:
    assert copy.parent == source.parent and copy.name in {"upgraded", "rollback"}
    for path in source.rglob("*"):
        if path.suffix not in {".db", ".sqlite3"}:
            continue
        relative = path.relative_to(source)
        if path.name == "project.db" and relative.parts[0] in {
            "schema_v11",
            "legacy_v8",
        }:
            original = 11 if relative.parts[0] == "schema_v11" else 8
            upgraded = copy.name == "upgraded"
            uri = (copy / relative).as_uri() + "?mode=ro&immutable=1"
            with closing(sqlite3.connect(uri, uri=True)) as db:
                assert db.execute("PRAGMA user_version").fetchone() == (
                    12 if upgraded else original,
                )
            if upgraded:
                continue
        assert rows(path) == rows(copy / relative), relative
    expected = json.loads((source / "expected.json").read_text(encoding="utf-8"))[
        "main"
    ]
    assert run_detail(copy / "token-usage.db", "cross-check") == expected["usage"]
    with Project(copy / "python_continue") as book:
        assert book.database_path.resolve() == (copy / ACTIVE).resolve()
        assert len(list(book.chapters())) == 6
        chapter = expected["chapters"]["ch1"]
        assert len(book.get_chapter_audio_cues(chapter, "en")) == len(
            book.spans(chapter)
        )
        spans = book.spans(expected["chapters"]["ch2"], "vi")
        assert [s.translation for s in spans] == [
            s["translation"] for s in expected["ch2_spans"]
        ]
    for name in ("schema_v11", "legacy_v8"):
        with Project(copy / name) as book:
            assert book.db.execute("PRAGMA user_version").fetchone() == (12,)
            assert list(book.chapters())
        if copy.name == "rollback":
            # Compare Rust's upgrade with Python's independent upgrade of the exact backup.
            relative = Path(name) / "project.db"
            assert rows(copy / relative) == rows(copy.parent / "upgraded" / relative), (
                name
            )


if __name__ == "__main__":
    root = Path(sys.argv[1]).resolve()
    if (
        root.name != "Thư viện 日本"
        or root.parent.parent != Path(__file__).resolve().parents[3] / "target"
    ):
        raise ValueError("Expected a temporary migration fixture under native/target")
    if len(sys.argv) == 2:
        prepare(root)
    else:
        check(root, Path(sys.argv[2]).resolve())
