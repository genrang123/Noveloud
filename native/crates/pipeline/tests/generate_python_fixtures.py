"""Generate synthetic offline Python Continue fixtures for reader-pipeline tests.

Runs entirely offline with an in-process fake ChatClient (zero network/paid API calls).
"""

from __future__ import annotations

from contextlib import closing
import json
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
from typing import Any

from story_audiobook.chat.chat_client import ChatConfig, ChatError
from story_audiobook.pipeline.backend import UncertainError
from story_audiobook.pipeline.script_pipeline import (
    analyze_chapter,
    translate_chapter,
    validate_chapter,
)
from story_audiobook.projects import address_rules, project_runs, volume_prescan
from story_audiobook.projects.importers import DraftChapter
from story_audiobook.projects.store import Project, _SCHEMA

CRATE = Path(__file__).resolve().parents[1]
FIXTURES = Path(sys.argv[1]) if len(sys.argv) == 2 else CRATE / "tests" / "fixtures"
PROVIDER_BASE = "http://127.0.0.1:8765/v1"
PROVIDER_MODEL = "fixture-model"
PROVIDER_MODE = "json_schema"


class OfflineFixtureClient:
    """Deterministic fake ChatClient matching Python's complete_unit interface."""

    def __init__(self, handler: Any) -> None:
        self.config = ChatConfig(PROVIDER_BASE, PROVIDER_MODEL, mode=PROVIDER_MODE)
        self._handler = handler
        self.calls: list[tuple[str, dict[str, Any]]] = []

    def complete(
        self,
        instruction: str,
        payload: dict[str, Any],
        schema: dict[str, Any],
        *,
        kind: str = "script",
    ) -> dict[str, Any]:
        self.calls.append((kind, payload))
        return self._handler(kind, payload, instruction, schema)


def _clean_fixture_dir(path: Path) -> None:
    # A caller-supplied output directory must never replace a previous project.
    path.mkdir(parents=True, exist_ok=False)


def _remove_wal_sidecars(root: Path) -> None:
    for db_path in root.rglob("*.db"):
        with closing(sqlite3.connect(db_path)) as conn:
            conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    for db_path in root.rglob("*.sqlite3"):
        with closing(sqlite3.connect(db_path)) as conn:
            conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    for suffix in ("-wal", "-shm", "-journal"):
        for sidecar in root.rglob(f"*{suffix}"):
            sidecar.unlink(missing_ok=True)


def _build_legacy_v8(out_dir: Path) -> None:
    _clean_fixture_dir(out_dir)
    with closing(sqlite3.connect(out_dir / "project.db")) as db:
        db.executescript(_SCHEMA)
        with db:
            db.execute("INSERT INTO volumes(id,title) VALUES (1,'Legacy')")
            db.execute(
                "INSERT INTO chapters(id,title,text,included) VALUES (1,'Ch 1','Old text.',1)"
            )
            db.execute(
                "INSERT INTO settings VALUES ('source_language','en'),('target_language','vi'),('novel_id','legacy-v8')"
            )
        assert db.execute("PRAGMA user_version").fetchone() == (8,)


def _build_schema_v11(out_dir: Path, scratch: Path) -> dict[str, Any]:
    _clean_fixture_dir(out_dir)
    src = scratch / "v11.txt"
    text = "Nora walked in. “Hello!”"
    src.write_text(text, encoding="utf-8")
    with Project(out_dir, create=True) as project:
        project.import_book(src, [DraftChapter("Ch 1", text)])
        project.set_setting("source_language", "en")
        project.set_setting("target_language", "vi")
        project.allow_endpoint(PROVIDER_BASE)

        def handle(
            kind: str, payload: dict[str, Any], _ins: str, _sch: dict[str, Any]
        ) -> dict[str, Any]:
            if kind == "script":
                return {
                    "pov_type": "third_person",
                    "pov_character_id": None,
                    "segments": [
                        {
                            "first": 1,
                            "last": 1,
                            "type": "narration",
                            "speaker_id": "n",
                            "emotion": "neutral",
                            "pov_type": "third_person",
                            "pov_character_id": None,
                            "addressee_kind": "unknown",
                            "addressee_id": None,
                        },
                        {
                            "first": 2,
                            "last": 2,
                            "type": "dialogue",
                            "speaker_id": "TEMP_1",
                            "emotion": "warm",
                            "pov_type": "third_person",
                            "pov_character_id": None,
                            "addressee_kind": "unknown",
                            "addressee_id": None,
                        },
                    ],
                    "temp_entities": [
                        {
                            "temp_id": "TEMP_1",
                            "description": "Nora",
                            "sample_context": "Nora walked in.",
                            "gender": "female",
                            "canonical_name": "Nora",
                        }
                    ],
                    "facts": [],
                    "aliases": [],
                    "pauses": [],
                }
            if kind == "reconcile":
                return {
                    "mappings": [
                        {
                            "temp_id": "TEMP_1",
                            "action": "fallback",
                            "speaker_id": "f",
                            "canonical_name": None,
                            "gender": "female",
                            "aliases": [],
                            "evidence": [{"quote": "Nora walked in."}],
                        }
                    ]
                }
            return {
                "translations": [
                    {"id": 1, "text_vi": "Nora bước vào."},
                    {"id": 2, "text_vi": "“Xin chào!”"},
                ]
            }

        client = OfflineFixtureClient(handle)
        ch = project.chapters()[0]
        assert analyze_chapter(project, ch, client)  # type: ignore[arg-type]
        assert translate_chapter(project, ch, client)  # type: ignore[arg-type]
        novel_id = project.setting("novel_id")
        meta_fp = project.db.execute(
            "SELECT fingerprint FROM script_chunks WHERE chapter=1 AND version='vi' AND unit=-2"
        ).fetchone()[0]
        trans_fp = project.db.execute(
            "SELECT fingerprint FROM script_chunks WHERE chapter=1 AND version='vi' AND unit=0"
        ).fetchone()[0]

    # Downgrade the copied DB to v11 (drop v12-only tables and set user_version=11).
    with closing(sqlite3.connect(out_dir / "project.db")) as db:
        with db:
            db.execute("DROP TABLE IF EXISTS chapter_audio_cues")
            db.execute("DROP TABLE IF EXISTS chapter_audio_index")
            db.execute("DROP TABLE IF EXISTS studio_job")
            db.execute("PRAGMA user_version = 11")
    _remove_wal_sidecars(out_dir)
    return {
        "novel_id": novel_id,
        "chapter_id": 1,
        "meta_fp": meta_fp,
        "trans_fp": trans_fp,
    }


def _build_main_continue_fixture(out_dir: Path, scratch: Path) -> dict[str, Any]:
    _clean_fixture_dir(out_dir)
    vol1_epub = scratch / "vol1.epub"
    vol2_epub = scratch / "vol2.epub"
    vol1_epub.write_bytes(b"synthetic-epub-vol1")
    vol2_epub.write_bytes(b"synthetic-epub-vol2")

    ch1_text = "I am Nora. She waved to the crowd. “Hello!”"
    # 66 sentences -> triggers multi-batch translation (> 50 passages).
    ch2_lines = ["Nora checked the beacon. 海辺の灯台 🌊"]
    for idx in range(2, 66):
        if idx == 10:
            ch2_lines.append("“Follow me,” said Ken.")
        elif idx == 20:
            ch2_lines.append("“Where are we going?” asked Ken.")
        else:
            ch2_lines.append(f"Sentence {idx} echoes across Hải đăng.")
    ch2_text = " ".join(ch2_lines)

    ch3_text = " ".join(f"Harbor line {idx} stands ready." for idx in range(1, 136))
    ch4_text = " ".join(
        f"Lighthouse beam {idx} sweeps the bay." for idx in range(1, 66)
    )
    ch5_text = "Nora paused at the pier. “Wait here.”"
    ch6_text = "The mist rolled in over the rocks."

    with Project(out_dir, create=True) as project:
        project.append_volume(vol1_epub, [DraftChapter("Volume 1 Opening", ch1_text)])
        # Create run 2 and make it active (main stays 1) to test .project-runs/catalog.sqlite3!
        project_runs.new_run(project)
        project.append_volume(
            vol2_epub,
            [
                DraftChapter("Chapter 2 Complete", ch2_text),
                DraftChapter("Chapter 3 Partial", ch3_text),
                DraftChapter("Chapter 4 Uncertain Trans", ch4_text),
                DraftChapter("Chapter 5 Phase1 Only", ch5_text),
                DraftChapter("Chapter 6 Uncertain P1", ch6_text),
            ],
        )
        project.set_setting("source_language", "en")
        project.set_setting("target_language", "vi")
        project.set_setting("translation_style", "Crisp literary Vietnamese.")
        project.replace_glossary("vi", {"beacon": "đèn hiệu"})
        project.allow_endpoint(PROVIDER_BASE)

        # Handler state for deterministic offline responses.
        state: dict[str, Any] = {
            "vol": 1,
            "pause_ch3_after_batch": False,
            "ch3_batches": 0,
            "fail_ch4_batch2_uncertain": False,
            "ch4_batches": 0,
            "fail_ch6_uncertain": False,
        }

        def handle(
            kind: str,
            payload: dict[str, Any],
            _ins: str,
            _sch: dict[str, Any],
        ) -> dict[str, Any]:
            if kind == "prescan":
                if state["vol"] == 1:
                    return {
                        "new_or_updated_characters": [
                            {
                                "id": "char_p_nora",
                                "canonical_name": "Nora",
                                "aliases": [],
                                "gender": "female",
                                "traits": "calm",
                                "evidence": [{"chapter": 1, "quote": "I am Nora."}],
                            }
                        ],
                        "chapter_povs": [
                            {
                                "chapter": 1,
                                "pov_type": "first_person",
                                "pov_character_id": "char_p_nora",
                            }
                        ],
                    }
                chapters = payload["chapters"]
                return {
                    "new_or_updated_characters": [],
                    "chapter_povs": [
                        {
                            "chapter": ch["id"],
                            "pov_type": "third_person",
                            "pov_character_id": None,
                        }
                        for ch in chapters
                    ],
                }

            if kind == "script":
                if state["fail_ch6_uncertain"]:
                    raise ChatError("Simulated read timeout", uncertain=True)
                sentences = payload["sentences"]
                ch_title = payload["chapter"]
                reg_map = {
                    row["canonical_name"]: row["id"] for row in payload["registry"]
                }
                nora_code = reg_map.get("Nora", "n")
                pov_type = payload.get("pov_type", "third_person")
                pov_char = payload.get("pov_character_id")

                segments = []
                temps = []
                facts = []
                for row in sentences:
                    sid = row["id"]
                    txt = row["text"]
                    if "Follow me" in txt or "Where are we going" in txt:
                        segments.append(
                            {
                                "first": sid,
                                "last": sid,
                                "type": "dialogue",
                                "speaker_id": "TEMP_ken",
                                "emotion": "curious",
                                "pov_type": pov_type,
                                "pov_character_id": pov_char,
                                "addressee_kind": "character"
                                if "Nora" in ch_title or nora_code != "n"
                                else "unknown",
                                "addressee_id": nora_code
                                if ("Nora" in ch_title or nora_code != "n")
                                else None,
                            }
                        )
                    elif "“Hello!”" in txt:
                        segments.append(
                            {
                                "first": sid,
                                "last": sid,
                                "type": "dialogue",
                                "speaker_id": nora_code,
                                "emotion": "warm",
                                "pov_type": pov_type,
                                "pov_character_id": pov_char,
                                "addressee_kind": "group",
                                "addressee_id": None,
                            }
                        )
                    else:
                        speaker = (
                            nora_code
                            if (pov_type == "first_person" and pov_char)
                            else "n"
                        )
                        segments.append(
                            {
                                "first": sid,
                                "last": sid,
                                "type": "narration",
                                "speaker_id": speaker,
                                "emotion": "neutral",
                                "pov_type": pov_type,
                                "pov_character_id": pov_char,
                                "addressee_kind": "unknown",
                                "addressee_id": None,
                            }
                        )
                if any(s["speaker_id"] == "TEMP_ken" for s in segments):
                    temps.append(
                        {
                            "temp_id": "TEMP_ken",
                            "description": "Ken",
                            "sample_context": "“Follow me,” said Ken.",
                            "gender": "male",
                            "canonical_name": "Ken",
                        }
                    )
                if ch_title == "Volume 1 Opening":
                    facts.append(
                        {
                            "sentence": 1,
                            "quote": "I am Nora.",
                            "kind": "diễn biến",
                            "claim": "Nora introduces herself.",
                            "provenance": "stated",
                        }
                    )
                return {
                    "pov_type": pov_type,
                    "pov_character_id": pov_char,
                    "segments": segments,
                    "temp_entities": temps,
                    "facts": facts,
                    "aliases": [],
                    "pauses": [],
                }

            if kind == "reconcile":
                return {
                    "mappings": [
                        {
                            "temp_id": "TEMP_ken",
                            "action": "promote",
                            "speaker_id": None,
                            "canonical_name": "Ken",
                            "gender": "male",
                            "aliases": [],
                            "evidence": [
                                {"quote": "“Follow me,” said Ken."},
                                {"quote": "“Where are we going?” asked Ken."},
                            ],
                        }
                    ]
                }

            if kind == "script_translation":
                if state["fail_ch4_batch2_uncertain"]:
                    state["ch4_batches"] += 1
                    if state["ch4_batches"] == 2:
                        raise ChatError("Lost HTTP response headers", uncertain=True)
                if state["pause_ch3_after_batch"]:
                    state["ch3_batches"] += 1
                return {
                    "translations": [
                        {
                            "id": row["id"],
                            "text_vi": f"Bản dịch {row['id']}: {row['text'].strip()}",
                        }
                        for row in payload["sentences"]
                    ]
                }

            raise AssertionError(f"Unexpected kind: {kind}")

        client = OfflineFixtureClient(handle)

        # 1. Volume 1: Prescan first (registers Nora), then add address_rule, then Analyze + Translate ch1.
        state["vol"] = 1
        assert volume_prescan.prescan_volume(project, 1, client)  # type: ignore[arg-type]
        nora_internal = project.db.execute(
            "SELECT id FROM characters WHERE name='Nora'"
        ).fetchone()[0]
        address_rules.upsert_address_rule(
            project,
            "vi",
            speaker_id=nora_internal,
            target_kind="group",
            target_id=None,
            scope="default",
            self_term="tôi",
            address_term="mọi người",
        )
        ch1 = next(c for c in project.chapters() if c.volume_id == 1)
        assert analyze_chapter(project, ch1, client)  # type: ignore[arg-type]
        assert translate_chapter(project, ch1, client)  # type: ignore[arg-type]
        validate_chapter(project, ch1.id, "vi")

        # 2. Volume 2 prescan.
        state["vol"] = 2
        assert volume_prescan.prescan_volume(project, 2, client)  # type: ignore[arg-type]

        v2_chapters = [c for c in project.chapters() if c.volume_id == 2]
        ch2, ch3, ch4, ch5, ch6 = v2_chapters

        # Chapter 2: Complete multi-batch + manual edit on span 3!
        assert analyze_chapter(project, ch2, client)  # type: ignore[arg-type]
        ch2_spans = project.spans(ch2.id)
        project.set_translation(ch2_spans[2].id, "vi", "Bản sửa tay cho đoạn 3.")
        assert translate_chapter(project, ch2, client)  # type: ignore[arg-type]
        validate_chapter(project, ch2.id, "vi")

        # Chapter 3: Analyze complete, translate batch 1 then pause!
        assert analyze_chapter(project, ch3, client)  # type: ignore[arg-type]
        spans = project.spans(ch3.id)
        for index, text in (
            (39, "Lối về bến cũ."),
            (79, "Gió biển 🌬️"),
            (-2, "Đèn trên cảng vẫn sáng. 🌊"),
        ):
            project.set_translation(spans[index].id, "vi", text)
        state["pause_ch3_after_batch"] = True
        assert not translate_chapter(
            project,
            ch3,
            client,
            pause=lambda: state["ch3_batches"] >= 1,
        )  # type: ignore[arg-type]
        state["pause_ch3_after_batch"] = False

        # Chapter 4: Analyze complete, batch 1 ok, batch 2 uncertain!
        assert analyze_chapter(project, ch4, client)  # type: ignore[arg-type]
        state["fail_ch4_batch2_uncertain"] = True
        try:
            translate_chapter(project, ch4, client)  # type: ignore[arg-type]
            raise AssertionError("Expected UncertainError on ch4")
        except UncertainError:
            pass
        state["fail_ch4_batch2_uncertain"] = False

        # Chapter 5: Analyze complete, translate not started.
        assert analyze_chapter(project, ch5, client)  # type: ignore[arg-type]

        # Chapter 6: Phase 1 uncertain!
        state["fail_ch6_uncertain"] = True
        try:
            analyze_chapter(project, ch6, client)  # type: ignore[arg-type]
            raise AssertionError("Expected UncertainError on ch6")
        except UncertainError:
            pass
        state["fail_ch6_uncertain"] = False

        # Capture ground-truth expectations directly from Python.
        ch2_final_spans = project.spans(ch2.id, "vi")
        ch4_uncertain = project.db.execute(
            "SELECT chapter, kind, version, unit FROM work WHERE chapter=? AND state='uncertain'",
            (ch4.id,),
        ).fetchall()
        ch6_uncertain = project.source_analysis_uncertain(ch6.id)
        vp1_row = volume_prescan._result(project, 1)
        vp2_row = volume_prescan._result(project, 2)
        assert vp1_row is not None and vp2_row is not None
        expected = {
            "active_run": 2,
            "main_run": 1,
            "novel_id": project.setting("novel_id"),
            "provider": {
                "base_url": PROVIDER_BASE,
                "model": PROVIDER_MODEL,
                "mode": PROVIDER_MODE,
            },
            "prescan_fingerprints": {"1": vp1_row[0], "2": vp2_row[0]},
            "chapters": {
                "ch1": ch1.id,
                "ch2": ch2.id,
                "ch3": ch3.id,
                "ch4": ch4.id,
                "ch5": ch5.id,
                "ch6": ch6.id,
            },
            "ch2_spans": [
                {
                    "start": s.start,
                    "end": s.end,
                    "source": s.text,
                    "speaker_id": s.speaker_id,
                    "translation": s.translation,
                    "protected": bool(
                        s.manual
                        or s.addressee_manual
                        or s.pov_manual
                        or s.id == ch2_spans[2].id
                    ),
                }
                for s in ch2_final_spans
            ],
            "ch2_edited_index": 2,
            "ch4_uncertain": [list(row) for row in ch4_uncertain],
            "ch6_uncertain": [list(row) for row in ch6_uncertain],
            "registry_names": [
                row[0]
                for row in project.db.execute(
                    "SELECT name FROM characters ORDER BY id"
                ).fetchall()
            ],
        }

    _remove_wal_sidecars(out_dir)

    # Continue only the disposable copy, retaining the interrupted original for Rust.
    resumed_root = shutil.copytree(out_dir, scratch / "resume")
    with Project(resumed_root) as resumed:
        chapter = next(c for c in resumed.chapters() if c.id == ch3.id)
        client.calls.clear()

        # Stop between each pair of requests, before Python folds the individual
        # receipts into its final chapter result. Each next fingerprint depends
        # on the effective text (including edits) in the preceding batch.
        replies = []
        for number in range(1, 4):
            assert not translate_chapter(
                resumed, chapter, client, pause=lambda: len(client.calls) >= number
            )  # type: ignore[arg-type]
            assert len(client.calls) == number
            kind, payload = client.calls[-1]
            assert kind == "script_translation"
            units = resumed.db.execute(
                "SELECT unit,end_offset,fingerprint FROM script_chunks WHERE chapter=? AND version='vi' AND unit>0 AND state='done' ORDER BY unit",
                (chapter.id,),
            ).fetchall()
            assert len(units) == number
            start, end, fingerprint = units[-1]
            replies.append(
                {
                    "response": handle(kind, payload, "", {}),
                    "fingerprint": fingerprint,
                    "unit": start,
                    "end_offset": end,
                }
            )
        assert translate_chapter(resumed, chapter, client)  # type: ignore[arg-type]
        assert len(client.calls) == len(replies)
        expected["ch3_replay"] = {
            "replies": replies,
            "translations": [s.translation for s in resumed.spans(chapter.id, "vi")],
        }
    return expected


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp)
        main_expected = _build_main_continue_fixture(
            FIXTURES / "python_continue", scratch
        )
        v11_expected = _build_schema_v11(FIXTURES / "schema_v11", scratch)
        _build_legacy_v8(FIXTURES / "legacy_v8")
        (FIXTURES / "expected.json").write_text(
            json.dumps(
                {"main": main_expected, "v11": v11_expected},
                ensure_ascii=False,
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
    print("Generated synthetic Python Continue fixtures at", FIXTURES)


if __name__ == "__main__":
    main()
