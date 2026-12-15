#[path = "../../../test-support/reference.rs"]
mod reference;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use reader_ai::{AiError, ChatConfig, Consent, Endpoint, ResponseMode};
use reader_pipeline::python_checkpoints::{
    BlockReason, CheckpointStage, ContinueOutcome, ContinueRequest, PrescanCheckpoint,
    PythonCheckpointError, PythonProject, PythonProviderConfig, PythonTranslationClient,
    PythonTranslationPlan, PythonTranslationProgress, UncertainReceiptKey, UnsupportedOperation,
};

#[path = "../../ai/examples/support/mod.rs"]
mod ai_support;
use rusqlite::Connection;
use serde::Deserialize;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixtures_dir() -> PathBuf {
    thread_local! {
        static GENERATED: tempfile::TempDir = generate_fixtures(None);
    }
    GENERATED.with(|root| root.path().to_owned())
}

fn generate_fixtures(base: Option<&str>) -> tempfile::TempDir {
    let root = ai_support::scratch();
    let mut command = reference::command();
    if base.is_some() {
        command.args([
            "-c",
            r#"
import runpy
import sys

script, root, endpoint = sys.argv[1:]
sys.argv[:] = [script, root]
main = runpy.run_path(script)['main']
main.__globals__['PROVIDER_BASE'] = endpoint
main()
"#,
        ]);
    }
    command
        .arg(crate_dir().join("tests/generate_python_fixtures.py"))
        .arg(root.path());
    if let Some(base) = base {
        command.arg(base);
    }
    assert!(
        command
            .status()
            .expect("Python reference environment")
            .success(),
        "Python fixture generation failed"
    );
    root
}

fn scratch() -> tempfile::TempDir {
    let target = crate_dir().join("../../target");
    fs::create_dir_all(&target).unwrap();
    tempfile::Builder::new()
        .prefix("pipeline-py-compat-")
        .tempdir_in(target)
        .unwrap()
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), &to).unwrap();
        }
    }
}

fn dir_snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path.strip_prefix(base).unwrap().to_path_buf();
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

#[derive(Deserialize)]
struct ExpectedFile {
    main: MainExpected,
    v11: V11Expected,
}

#[derive(Deserialize)]
struct MainExpected {
    active_run: i64,
    main_run: i64,
    novel_id: String,
    provider: ProviderExpected,
    prescan_fingerprints: BTreeMap<String, String>,
    chapters: BTreeMap<String, i64>,
    ch2_spans: Vec<SpanExpected>,
    ch2_edited_index: usize,
    ch3_replay: ReplayExpected,
    ch4_uncertain: Vec<(i64, String, String, i64)>,
    ch6_uncertain: Vec<(i64, String, String, i64)>,
    registry_names: Vec<String>,
}

#[derive(Deserialize)]
struct ReplayExpected {
    replies: Vec<ExpectedBatch>,
    translations: Vec<String>,
}

#[derive(Deserialize)]
struct ExpectedBatch {
    unit: i64,
    end_offset: i64,
    fingerprint: String,
    response: serde_json::Value,
}

#[derive(Deserialize)]
struct ProviderExpected {
    base_url: String,
    model: String,
    mode: String,
}

#[derive(Deserialize)]
struct SpanExpected {
    start: usize,
    end: usize,
    source: String,
    speaker_id: String,
    translation: String,
    protected: bool,
}

#[derive(Deserialize)]
struct V11Expected {
    novel_id: String,
    chapter_id: i64,
    meta_fp: String,
    trans_fp: String,
}

fn load_expected() -> ExpectedFile {
    let raw = fs::read_to_string(fixtures_dir().join("expected.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn provider_from_expected(p: &ProviderExpected) -> PythonProviderConfig {
    let mode = match p.mode.as_str() {
        "json_schema" => ResponseMode::JsonSchema,
        "prompt" => ResponseMode::Prompt,
        other => panic!("unexpected mode {other}"),
    };
    PythonProviderConfig::new(&p.base_url, &p.model, mode).unwrap()
}

#[cfg(windows)]
#[test]
fn broken_run_junction_cannot_select_python_run_one() {
    let root = scratch();
    let folder = root.path().join("runs");
    fs::create_dir(&folder).unwrap();
    let link = root.path().join(".project-runs");
    let result = std::process::Command::new("cmd.exe")
        .current_dir(root.path())
        .args(["/D", "/C", "mklink", "/J", ".project-runs", "runs"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(link.canonicalize().unwrap(), folder.canonicalize().unwrap());
    fs::remove_dir(folder).unwrap();
    assert!(!link.try_exists().unwrap());
    assert!(matches!(
        PythonProject::open_readonly(root.path()),
        Err(PythonCheckpointError::UnsafePath(_))
    ));
    assert!(!root.path().join("project.db").exists());
    fs::remove_dir(link).unwrap();
}

#[test]
fn duplicate_run_numbers_cannot_authorize_checkpoint_inspection() {
    let tmp = scratch();
    let root = tmp.path().join("duplicates");
    copy_dir_all(&fixtures_dir().join("python_continue"), &root);
    let db = Connection::open(root.join(".project-runs/catalog.sqlite3")).unwrap();
    db.execute_batch(
        "DROP TABLE runs; CREATE TABLE runs(number,active,main);
        INSERT INTO runs VALUES (1,0,1),(2,1,0),(2,0,0);",
    )
    .unwrap();
    drop(db);
    let before = dir_snapshot(&root);
    assert!(matches!(
        PythonProject::open_readonly(&root),
        Err(PythonCheckpointError::InvalidCatalog(_))
    ));
    assert_eq!(before, dir_snapshot(&root));
}

#[test]
fn matches_python_synthetic_fixture_readonly_complete_partial_and_uncertain() {
    let expected = load_expected();
    let main_root = fixtures_dir().join("python_continue");
    let before = dir_snapshot(&main_root);

    let project = PythonProject::open_readonly(&main_root).unwrap();
    assert_eq!(project.active_run(), expected.main.active_run);
    assert_eq!(project.main_run(), expected.main.main_run);
    assert_eq!(project.schema_version(), 12);
    assert_eq!(project.novel_id(), expected.main.novel_id);
    assert_eq!(project.list_chapters().unwrap().len(), 6);

    let provider = provider_from_expected(&expected.main.provider);

    // 1. Volume prescans match exact SHA-256 fingerprints.
    let vp1 = project.inspect_volume_prescan(1, &provider).unwrap();
    let PrescanCheckpoint::Reusable(vp1) = vp1 else {
        panic!("expected reusable volume 1 prescan, got {vp1:?}");
    };
    assert_eq!(vp1.fingerprint, expected.main.prescan_fingerprints["1"]);
    assert!(vp1.pov_resolution_done);
    assert_eq!(vp1.characters.len(), 1);
    assert_eq!(vp1.characters[0].canonical_name, "Nora");

    let vp2 = project.inspect_volume_prescan(2, &provider).unwrap();
    let PrescanCheckpoint::Reusable(vp2) = vp2 else {
        panic!("expected reusable volume 2 prescan, got {vp2:?}");
    };
    assert_eq!(vp2.fingerprint, expected.main.prescan_fingerprints["2"]);

    // 2. Chapter 1 (Volume 1, single-batch) is completely reusable.
    let ch1_id = expected.main.chapters["ch1"];
    let ch1_outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch1_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: Some(2),
        })
        .unwrap();
    let ContinueOutcome::Complete(ch1) = ch1_outcome else {
        panic!("expected chapter 1 complete, got {ch1_outcome:?}");
    };
    assert!(!ch1.original_mode);
    assert!(!ch1.passages.is_empty());

    // 3. Chapter 2 (Volume 2, multi-batch, background/facts/glossary/address_rules/manual edit/Unicode)
    //    matches every single span & hash from Python!
    let ch2_id = expected.main.chapters["ch2"];
    let ch2_outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch2_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: Some(2),
        })
        .unwrap();
    let ContinueOutcome::Complete(ch2) = ch2_outcome else {
        panic!("expected chapter 2 complete, got {ch2_outcome:?}");
    };
    assert_eq!(ch2.passages.len(), expected.main.ch2_spans.len());
    for (i, (actual, exp)) in ch2
        .passages
        .iter()
        .zip(&expected.main.ch2_spans)
        .enumerate()
    {
        assert_eq!(actual.start, exp.start, "span {i} start");
        assert_eq!(actual.end, exp.end, "span {i} end");
        assert_eq!(actual.source, exp.source, "span {i} source");
        assert_eq!(actual.speaker_id, exp.speaker_id, "span {i} speaker_id");
        assert_eq!(actual.translation, exp.translation, "span {i} translation");
        assert_eq!(actual.protected, exp.protected, "span {i} protected");
    }
    assert!(ch2.passages[expected.main.ch2_edited_index].protected);
    let names: Vec<_> = ch2
        .registry
        .iter()
        .map(|c| c.canonical_name.clone())
        .collect();
    assert_eq!(names, expected.main.registry_names);
    assert_eq!(ch2.reconciliation.mappings.len(), 1);

    // 4. Chapter 3 (paused after batch 1) -> Partial with validated Phase 1 + Batch 1 and pending Batch 2!
    let ch3_id = expected.main.chapters["ch3"];
    let ch3_outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch3_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: Some(2),
        })
        .unwrap();
    let ContinueOutcome::Partial(ch3) = ch3_outcome else {
        panic!("expected chapter 3 partial, got {ch3_outcome:?}");
    };
    assert!(ch3.phase1.is_some());
    assert_eq!(ch3.translation_batches.len(), 1);
    assert_eq!(ch3.translation_batches[0].batch, 1);
    assert_eq!(
        ch3.pending_stages,
        (2..=4)
            .map(|batch| CheckpointStage::Translation { batch })
            .collect::<Vec<_>>()
    );

    // 5. Chapter 4 (batch 1 ok, batch 2 uncertain) -> Blocked(Uncertain) with exact key and prefix batch 1!
    let ch4_id = expected.main.chapters["ch4"];
    let ch4_outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch4_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: Some(2),
        })
        .unwrap();
    let ContinueOutcome::Blocked(ch4) = ch4_outcome else {
        panic!("expected chapter 4 blocked, got {ch4_outcome:?}");
    };
    let expected_ch4_keys: Vec<UncertainReceiptKey> = expected
        .main
        .ch4_uncertain
        .iter()
        .map(|(ch, k, v, u)| UncertainReceiptKey {
            chapter_id: *ch,
            kind: k.clone(),
            version: v.clone(),
            unit: *u,
        })
        .collect();
    assert_eq!(
        ch4.reason,
        BlockReason::Uncertain {
            receipts: expected_ch4_keys
        }
    );
    assert!(ch4.reusable_phase1.is_some());
    assert_eq!(ch4.reusable_translation_batches.len(), 1);

    // 6. Chapter 5 (Phase 1 complete, Phase 2 not started) -> Partial for "vi", Complete for "original" / "en"!
    let ch5_id = expected.main.chapters["ch5"];
    let ch5_vi = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch5_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: None,
        })
        .unwrap();
    let ContinueOutcome::Partial(ch5_vi) = ch5_vi else {
        panic!("expected chapter 5 vi partial, got {ch5_vi:?}");
    };
    assert!(ch5_vi.phase1.is_some());
    assert_eq!(
        ch5_vi.pending_stages,
        vec![CheckpointStage::Translation { batch: 1 }]
    );

    for orig_target in ["original", "en"] {
        let ch5_orig = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch5_id,
                target_language: orig_target.into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        let ContinueOutcome::Complete(ch5_orig) = ch5_orig else {
            panic!("expected chapter 5 {orig_target} complete, got {ch5_orig:?}");
        };
        assert!(ch5_orig.original_mode);
        assert!(ch5_orig.passages.iter().all(|p| p.translation == p.source));
    }

    // 7. Chapter 6 (Phase 1 uncertain) -> Blocked(Uncertain) matching Python source_analysis_uncertain!
    let ch6_id = expected.main.chapters["ch6"];
    let ch6_outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: ch6_id,
            target_language: "vi".into(),
            provider: provider.clone(),
            expected_run: None,
        })
        .unwrap();
    let ContinueOutcome::Blocked(ch6) = ch6_outcome else {
        panic!("expected chapter 6 blocked, got {ch6_outcome:?}");
    };
    let expected_ch6_keys: Vec<UncertainReceiptKey> = expected
        .main
        .ch6_uncertain
        .iter()
        .map(|(ch, k, v, u)| UncertainReceiptKey {
            chapter_id: *ch,
            kind: k.clone(),
            version: v.clone(),
            unit: *u,
        })
        .collect();
    assert_eq!(
        ch6.reason,
        BlockReason::Uncertain {
            receipts: expected_ch6_keys
        }
    );
    assert!(ch6.reusable_phase1.is_none());

    // Read-only invariant: zero bytes modified, zero sidecars created.
    drop(project);
    let after = dir_snapshot(&main_root);
    assert_eq!(
        before, after,
        "read-only inspection modified fixture files!"
    );
}

#[test]
fn offline_translation_preview_matches_python_and_never_publishes() {
    use reader_pipeline::python_checkpoints::OfflineTranslationBatch;
    let expected = load_expected().main;
    let root = fixtures_dir().join("python_continue");
    let before = dir_snapshot(&root);
    let project = PythonProject::open_readonly(&root).unwrap();
    let request = ContinueRequest {
        chapter_id: expected.chapters["ch3"],
        target_language: "vi".into(),
        provider: provider_from_expected(&expected.provider),
        expected_run: Some(2),
    };
    let replies = || {
        expected
            .ch3_replay
            .replies
            .iter()
            .map(|r| OfflineTranslationBatch {
                fingerprint: r.fingerprint.clone(),
                response: r.response.clone(),
            })
            .collect::<Vec<_>>()
    };
    let valid = replies();
    let mut cursor = 40;
    for (index, unit) in expected.ch3_replay.replies.iter().enumerate() {
        let prefix = &valid[..index];
        let next = project.next_translation_batch(&request, prefix).unwrap();
        assert_eq!(next.batch, index + 2);
        assert_eq!(next.unit, unit.unit);
        assert_eq!(next.end_offset, unit.end_offset);
        assert_eq!(next.fingerprint, unit.fingerprint);
        assert_eq!(next.span_range.start, cursor);
        cursor = next.span_range.end;
        assert!(project.preview_translation_tail(&request, prefix).is_err());
    }
    assert_eq!(cursor, 135);
    assert!(project.next_translation_batch(&request, &valid).is_err());
    let preview = project.preview_translation_tail(&request, &valid).unwrap();
    assert_eq!(
        preview.iter().map(|p| &p.translation).collect::<Vec<_>>(),
        expected.ch3_replay.translations.iter().collect::<Vec<_>>()
    );
    for (i, text) in [
        (39, "Lối về bến cũ."),
        (79, "Gió biển 🌬️"),
        (133, "Đèn trên cảng vẫn sáng. 🌊"),
    ] {
        assert!(preview[i].protected && preview[i].translation == text);
    }
    let mut extra = replies();
    extra.push(replies().pop().unwrap());
    assert!(project.preview_translation_tail(&request, &extra).is_err());
    let mut wrong = replies();
    wrong.swap(1, 2);
    assert!(project.preview_translation_tail(&request, &wrong).is_err());
    let mut substituted = replies();
    substituted[0].response["translations"][38]["text_vi"] = "Bản khác.".into();
    assert!(
        project
            .preview_translation_tail(&request, &substituted)
            .is_err()
    );
    let mut invalid = replies();
    invalid[2].response["translations"][0]["id"] = 2.into();
    assert!(matches!(
        project.preview_translation_tail(&request, &invalid),
        Err(PythonCheckpointError::Script(_))
    ));
    for chapter in ["ch1", "ch2", "ch4", "ch5", "ch6"] {
        let other = ContinueRequest {
            chapter_id: expected.chapters[chapter],
            ..request.clone()
        };
        assert!(project.next_translation_batch(&other, &[]).is_err());
        assert!(project.preview_translation_tail(&other, &valid).is_err());
    }
    for run in [None, Some(1)] {
        let other = ContinueRequest {
            expected_run: run,
            ..request.clone()
        };
        assert!(project.next_translation_batch(&other, &[]).is_err());
        assert!(project.preview_translation_tail(&other, &valid).is_err());
    }
    let ContinueOutcome::Partial(paused) = project.inspect_chapter_continue(&request).unwrap()
    else {
        panic!("preview must not publish a receipt");
    };
    assert_eq!(paused.translation_batches.len(), 1);
    assert_eq!(paused.next_translation.unwrap().span_range, 40..80);
    assert_eq!(dir_snapshot(&root), before);

    // A draft after the first gap cannot be silently skipped to plan another request.
    let tmp = scratch();
    let draft = tmp.path().join("later-draft");
    copy_dir_all(&root, &draft);
    let later = &expected.ch3_replay.replies[2];
    Connection::open(draft.join(".project-runs/run-000002/project.db"))
        .unwrap()
        .execute(
            r#"INSERT INTO script_chunks(chapter,version,unit,end_offset,fingerprint,state,result)
           VALUES(?1,'vi',?2,?3,?4,'pending','{"_repair_candidate":{}}')"#,
            rusqlite::params![
                request.chapter_id,
                later.unit,
                later.end_offset,
                later.fingerprint
            ],
        )
        .unwrap();
    let before = dir_snapshot(&draft);
    let blocked = PythonProject::open_readonly(&draft).unwrap();
    assert!(blocked.next_translation_batch(&request, &[]).is_err());
    assert!(blocked.preview_translation_tail(&request, &valid).is_err());
    assert_eq!(dir_snapshot(&draft), before);
}

fn fixture_client(base: &str, model: &str) -> PythonTranslationClient {
    let mut config = ChatConfig::new(Endpoint::parse(base).unwrap(), model);
    config.mode = ResponseMode::JsonSchema;
    config.timeout = std::time::Duration::from_secs(4);
    PythonTranslationClient::new(config, None).unwrap()
}

fn chapter_request(expected: &MainExpected, chapter: &str) -> ContinueRequest {
    ContinueRequest {
        chapter_id: expected.chapters[chapter],
        target_language: "vi".into(),
        provider: provider_from_expected(&expected.provider),
        expected_run: Some(expected.active_run),
    }
}

#[test]
fn a_paid_pending_translation_draft_is_rechecked_locally_before_sending() {
    let response = std::sync::Arc::new(std::sync::Mutex::new(None));
    let response_for_server = response.clone();
    let fake = ai_support::Fake::start(move |_| {
        ai_support::completion(
            response_for_server
                .lock()
                .unwrap()
                .take()
                .expect("unexpected send"),
        )
    });
    let fixture = generate_fixtures(Some(&fake.url));
    let expected: ExpectedFile =
        serde_json::from_slice(&fs::read(fixture.path().join("expected.json")).unwrap()).unwrap();
    let expected = expected.main;
    let request = chapter_request(&expected, "ch3");
    let tmp = scratch();
    let copy = tmp.path().join("draft");
    copy_dir_all(&fixture.path().join("python_continue"), &copy);
    let path = copy.join(".project-runs/run-000002/project.db");
    let provider = fixture_client(&fake.url, &expected.provider.model);
    for (i, reply) in expected.ch3_replay.replies.iter().enumerate() {
        let candidate = if i == 0 {
            serde_json::Value::String(format!(
                "{},}}",
                reply.response.to_string().trim_end_matches('}')
            ))
        } else {
            reply.response.clone()
        };
        let envelope = serde_json::json!({"_repair_candidate":candidate,"_repair_attempt":1,"_listener_pair_repair":true,"_repair_fingerprint":null});
        let db = Connection::open(&path).unwrap();
        db.execute(
            "INSERT INTO work VALUES(?,'script_translation','vi',?,?,'pending')",
            rusqlite::params![request.chapter_id, reply.unit, reply.fingerprint],
        )
        .unwrap();
        db.execute(
            "INSERT INTO script_chunks VALUES(?,'vi',?,?,?,'pending',?)",
            rusqlite::params![
                request.chapter_id,
                reply.unit,
                reply.end_offset,
                reply.fingerprint,
                envelope.to_string()
            ],
        )
        .unwrap();
        drop(db);
        let before = dir_snapshot(&copy);
        let plan = PythonTranslationPlan::prepare(&copy, request.clone()).unwrap();
        assert!(plan.recovered_draft());
        let initial = plan.initial_progress().unwrap();
        let journal = tmp.path().join(format!("journal-{i}"));
        let consent =
            Consent::confirmed(Endpoint::parse(&fake.url).unwrap(), plan.novel_id(), "vi").unwrap();
        plan.create_journal(&journal).unwrap();
        match plan.preview(&journal, &provider, &consent).unwrap() {
            PythonTranslationProgress::Pending(next) => {
                assert_eq!(next.batch, i + 3);
                assert!(
                    matches!(initial, PythonTranslationProgress::Pending(ref offline) if *offline==next)
                );
                assert_eq!(
                    next.fingerprint,
                    expected.ch3_replay.replies[i + 1].fingerprint
                );
            }
            PythonTranslationProgress::Complete(result) => {
                assert_eq!(i, 2);
                assert!(
                    matches!(initial, PythonTranslationProgress::Complete(ref offline) if offline.text()==result.text())
                );
                assert_eq!(result.text(), expected.ch3_replay.translations.join("\n"));
            }
            _ => panic!("draft cannot trigger resend"),
        }
        assert_eq!(dir_snapshot(&copy), before);
        assert_eq!(fake.received.lock().unwrap().len(), usize::from(i > 0));
        if i == 0 {
            *response.lock().unwrap() = Some(expected.ch3_replay.replies[1].response.clone());
            assert!(
                matches!(plan.resume_one(&journal,&provider,&consent,None).unwrap(),PythonTranslationProgress::Pending(b) if b.batch==4)
            );
            assert!(
                matches!(plan.preview(&journal,&provider,&consent).unwrap(),PythonTranslationProgress::Pending(b) if b.batch==4)
            );
            assert_eq!(fake.received.lock().unwrap().len(), 1);
            // Each alteration invalidates the plan. Neither mismatched metadata
            // nor another uncertain group can be treated as a clean suffix.
            for (index,change) in [
                "UPDATE work SET state='uncertain' WHERE state='pending' AND kind='script_translation'",
                "UPDATE work SET fingerprint='wrong' WHERE state='pending' AND kind='script_translation'",
                "UPDATE script_chunks SET fingerprint='wrong' WHERE state='pending'",
                "UPDATE script_chunks SET end_offset=end_offset+1 WHERE state='pending'",
                "UPDATE script_chunks SET state='failed' WHERE state='pending'",
                "UPDATE script_chunks SET result=json_set(result,'$._rejected',1) WHERE state='pending'",
                "UPDATE script_chunks SET result=json_set(result,'$._repair_candidate',json('{}')) WHERE state='pending'",
                "UPDATE script_chunks SET result=json_set(result,'$._repair_attempt',4) WHERE state='pending'",
                "INSERT INTO script_chunks VALUES(3,'vi',999999,1000000,'other','pending','{}')",
                "INSERT INTO work VALUES(3,'script_translation','vi',999999,'other','pending')",
            ].iter().enumerate(){
                let changed=tmp.path().join(format!("bad-{index}"));
                copy_dir_all(&copy,&changed);
                let other=Connection::open(changed.join(".project-runs/run-000002/project.db")).unwrap();
                assert_ne!(other.execute(change,[]).unwrap(),0);
                drop(other);
                assert!(PythonTranslationPlan::prepare(&changed,request.clone()).is_err(),"{change}");
            }
        }
        let db = Connection::open(&path).unwrap();
        let texts: Vec<_> = reply.response["translations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| &r["text_vi"])
            .collect();
        db.execute("UPDATE script_chunks SET result=?,state='done' WHERE chapter=? AND version='vi' AND unit=?",
            rusqlite::params![serde_json::json!({"batch_texts":texts}).to_string(),request.chapter_id,reply.unit]).unwrap();
        db.execute("UPDATE work SET state='done' WHERE chapter=? AND kind='script_translation' AND version='vi' AND unit=?",
            rusqlite::params![request.chapter_id,reply.unit]).unwrap();
    }
}

#[test]
fn native_continuation_replays_paid_prefix_and_recovers_after_one_use_retry() {
    use std::sync::{Arc, Mutex};

    let replies = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let responses = Arc::clone(&replies);
    let fake = ai_support::Fake::start(move |_| responses.lock().unwrap().pop_front().unwrap());
    let fixture = generate_fixtures(Some(&fake.url));
    let expected: ExpectedFile =
        serde_json::from_slice(&fs::read(fixture.path().join("expected.json")).unwrap()).unwrap();
    let expected = expected.main;
    let request = chapter_request(&expected, "ch3");
    let tmp = scratch();
    let copy = tmp.path().join("copy");
    let journal = tmp.path().join("native-journal");
    copy_dir_all(&fixture.path().join("python_continue"), &copy);
    let before = dir_snapshot(&copy);
    let provider = fixture_client(&fake.url, &expected.provider.model);
    let plan = PythonTranslationPlan::prepare(&copy, request.clone()).unwrap();
    let consent =
        Consent::confirmed(Endpoint::parse(&fake.url).unwrap(), plan.novel_id(), "vi").unwrap();
    assert_eq!(plan.first_missing().batch, 2);
    assert_eq!(plan.missing_batches(), 3);
    assert_eq!(
        plan.first_missing().fingerprint,
        expected.ch3_replay.replies[0].fingerprint
    );
    plan.create_journal(&journal).unwrap();
    assert!(matches!(
        plan.preview(&journal, &provider, &consent).unwrap(),
        PythonTranslationProgress::Pending(batch) if batch.batch == 2
    ));
    assert!(fake.received.lock().unwrap().is_empty());

    let bad_consent =
        Consent::confirmed(Endpoint::parse(&fake.url).unwrap(), "another-book", "vi").unwrap();
    assert!(matches!(
        plan.resume_one(&journal, &provider, &bad_consent, None),
        Err(PythonCheckpointError::Ai(AiError::Consent))
    ));
    let bad_model = fixture_client(&fake.url, "different-model");
    assert!(matches!(
        plan.resume_one(&journal, &bad_model, &consent, None),
        Err(PythonCheckpointError::ContinuationChanged)
    ));
    assert!(fake.received.lock().unwrap().is_empty());

    replies.lock().unwrap().extend(
        [Vec::new()].into_iter().chain(
            expected
                .ch3_replay
                .replies
                .iter()
                .map(|batch| ai_support::completion(batch.response.clone())),
        ),
    );
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None),
        Err(PythonCheckpointError::Ai(AiError::Uncertain(_)))
    ));
    let original_fingerprint = plan.input_fingerprint().to_owned();
    drop(plan);
    let plan = PythonTranslationPlan::prepare(&copy, request.clone()).unwrap();
    assert_eq!(plan.input_fingerprint(), original_fingerprint);
    let retry = || {
        let PythonTranslationProgress::RetryRequired(retry) =
            plan.preview(&journal, &provider, &consent).unwrap()
        else {
            panic!("interrupted batch must require an explicit retry");
        };
        assert_eq!(retry.batch().batch, 2);
        assert!(retry.attempt() > 0);
        retry
    };
    let approval = retry();
    let mut stale = Some(retry());
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None)
            .unwrap(),
        PythonTranslationProgress::RetryRequired(_)
    ));
    let other_journal = tmp.path().join("other-journal");
    assert!(matches!(
        plan.resume_one(&other_journal, &provider, &consent, Some(retry())),
        Err(PythonCheckpointError::StaleRetry)
    ));
    assert!(!other_journal.exists());
    assert_eq!(fake.received.lock().unwrap().len(), 1);

    for (index, approval) in [Some(approval), None, None].into_iter().enumerate() {
        let status = plan
            .resume_one(&journal, &provider, &consent, approval)
            .unwrap();
        match status {
            PythonTranslationProgress::Pending(batch) => {
                assert_eq!(batch.batch, index + 3);
                assert_eq!(
                    batch.fingerprint,
                    expected.ch3_replay.replies[index + 1].fingerprint
                );
            }
            PythonTranslationProgress::Complete(result) => {
                assert_eq!(index, 2);
                assert_eq!(result.text(), expected.ch3_replay.translations.join("\n"));
                for index in [39, 79, 133] {
                    assert!(result.passages()[index].protected);
                }
            }
            other => panic!("unexpected translation progress: {other:?}"),
        }
        assert_eq!(fake.received.lock().unwrap().len(), index + 2);
        // A reused approval must not dispatch the newly pending group.
        if index == 0 {
            assert!(matches!(
                plan.resume_one(&journal, &provider, &consent, stale.take()),
                Err(PythonCheckpointError::StaleRetry)
            ));
        }
    }
    let ContinueOutcome::Partial(original) = PythonProject::open_readonly(&copy)
        .unwrap()
        .inspect_chapter_continue(&request)
        .unwrap()
    else {
        panic!("Python copy should still be paused after the paid prefix");
    };
    let passages = original.phase1.unwrap().passages;
    let received = fake.received.lock().unwrap();
    assert_eq!(received[0], received[1]);
    for (body, batch) in received[1..].iter().zip(&expected.ch3_replay.replies) {
        let wire: serde_json::Value =
            serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let start = passages.partition_point(|passage| passage.start < batch.unit as usize);
        let end = passages.partition_point(|passage| passage.end <= batch.end_offset as usize);
        let segments = wire["segments"].as_array().unwrap();
        assert_eq!(segments.len(), end - start);
        for (segment, passage) in segments.iter().zip(&passages[start..end]) {
            assert_eq!(segment["text"], passage.source);
        }
        assert_eq!(wire["target_language"], "vi");
    }
    drop(received);
    drop(fake);
    drop(plan);
    drop(provider);
    let plan = PythonTranslationPlan::prepare(&copy, request).unwrap();
    let offline = fixture_client(&expected.provider.base_url, &expected.provider.model);
    let PythonTranslationProgress::Complete(reopened) =
        plan.preview(&journal, &offline, &consent).unwrap()
    else {
        panic!("journal should reconstruct the entire chapter with the server stopped");
    };
    assert_eq!(reopened.text(), expected.ch3_replay.translations.join("\n"));
    #[cfg(any(windows, unix))]
    {
        let wal = journal.join("attempts.sqlite3-wal");
        fs::hard_link(copy.join("project.db"), &wal).unwrap();
        assert!(matches!(
            plan.resume_one(&journal, &offline, &consent, None),
            Err(PythonCheckpointError::UnsafePath(_))
        ));
        fs::remove_file(wal).unwrap();
    }
    let database = journal.join("attempts.sqlite3");
    fs::rename(&database, tmp.path().join("saved-journal.sqlite3")).unwrap();
    assert!(plan.resume_one(&journal, &offline, &consent, None).is_err());
    assert!(!database.exists());
    assert_eq!(dir_snapshot(&copy), before);
}

#[test]
fn native_continuation_accepts_v11_shape_and_blocks_unverified_inputs() {
    use std::sync::{Arc, Mutex};

    let first_reply = Arc::new(Mutex::new(None));
    let reply = Arc::clone(&first_reply);
    let fake = ai_support::Fake::start(move |_| {
        let response = reply.lock().unwrap().take().unwrap_or_else(
            || serde_json::json!({"translations":[{"id":1,"text_vi":"Thiếu nhóm."}]}),
        );
        ai_support::completion(response)
    });
    let fixture = generate_fixtures(Some(&fake.url));
    let expected: ExpectedFile =
        serde_json::from_slice(&fs::read(fixture.path().join("expected.json")).unwrap()).unwrap();
    let expected = expected.main;
    let request = chapter_request(&expected, "ch3");
    let tmp = scratch();
    let copy = tmp.path().join("v11-copy");
    let journal = tmp.path().join("v11-journal");
    copy_dir_all(&fixture.path().join("python_continue"), &copy);
    let db_path = copy.join(".project-runs/run-000002/project.db");
    Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "DROP TABLE IF EXISTS chapter_audio_cues; DROP TABLE IF EXISTS chapter_audio_index;
         DROP TABLE IF EXISTS studio_job; PRAGMA user_version=11;",
        )
        .unwrap();
    let before = dir_snapshot(&copy);
    let provider = fixture_client(&fake.url, &expected.provider.model);
    let plan = PythonTranslationPlan::prepare(&copy, request.clone()).unwrap();
    let consent =
        Consent::confirmed(Endpoint::parse(&fake.url).unwrap(), plan.novel_id(), "vi").unwrap();
    for chapter in ["ch1", "ch2", "ch4", "ch5", "ch6"] {
        assert!(
            PythonTranslationPlan::prepare(&copy, chapter_request(&expected, chapter)).is_err()
        );
    }
    assert!(matches!(
        PythonTranslationPlan::prepare(&copy, ContinueRequest { expected_run: Some(1), ..request.clone() }),
        Err(PythonCheckpointError::ContinuationBlocked(block)) if matches!(block.reason, BlockReason::RunMismatch { .. })
    ));
    assert!(plan.create_journal(copy.join("native-journal")).is_err());
    assert!(
        plan.resume_one(&journal, &provider, &consent, None)
            .is_err()
    );
    assert!(!journal.exists());
    let locking = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(copy.join(".project.lock"))
        .unwrap();
    locking.try_lock().unwrap();
    assert!(PythonTranslationPlan::prepare(&copy, request.clone()).is_err());
    drop(locking);

    let orphan = tmp.path().join("orphan");
    copy_dir_all(&copy, &orphan);
    let orphan_db = orphan.join(".project-runs/run-000002/project.db");
    Connection::open(orphan_db).unwrap().execute(
        "DELETE FROM work WHERE chapter=?1 AND version='vi' AND kind='script_translation' AND unit=0",
        [request.chapter_id],
    ).unwrap();
    assert!(matches!(
        PythonTranslationPlan::prepare(&orphan, request.clone()),
        Err(PythonCheckpointError::NoVerifiedTranslationTail)
    ));
    assert!(fake.received.lock().unwrap().is_empty());

    plan.create_journal(&journal).unwrap();
    *first_reply.lock().unwrap() = Some(expected.ch3_replay.replies[0].response.clone());
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None).unwrap(),
        PythonTranslationProgress::Pending(batch) if batch.batch == 3
    ));
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None),
        Err(PythonCheckpointError::Ai(AiError::Invalid(_)))
    ));
    assert!(matches!(
        plan.preview(&journal, &provider, &consent),
        Err(PythonCheckpointError::Ai(AiError::Invalid(_)))
    ));
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None),
        Err(PythonCheckpointError::Ai(AiError::Invalid(_)))
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 2);
    assert_eq!(dir_snapshot(&copy), before);

    Connection::open(&db_path)
        .unwrap()
        .execute(
            "INSERT INTO settings VALUES ('native_fixture_revision', '2')",
            [],
        )
        .unwrap();
    assert!(matches!(
        plan.resume_one(&journal, &provider, &consent, None),
        Err(PythonCheckpointError::ContinuationChanged)
    ));
    let changed = PythonTranslationPlan::prepare(&copy, request).unwrap();
    assert_ne!(plan.input_fingerprint(), changed.input_fingerprint());
    assert!(matches!(
        changed.resume_one(&journal, &provider, &consent, None),
        Err(PythonCheckpointError::ContinuationChanged)
    ));
    assert_eq!(fake.received.lock().unwrap().len(), 2);
}

#[test]
fn completed_translation_units_cannot_silently_become_pending_or_change_bounds() {
    let expected = load_expected();
    let provider = provider_from_expected(&expected.main.provider);
    let tmp = scratch();
    let base = fixtures_dir().join("python_continue");
    for (case, chapter, sql) in [
        (
            "whole_end",
            "ch1",
            "UPDATE script_chunks SET end_offset=end_offset-1 WHERE chapter=?1 AND version='vi' AND unit=0",
        ),
        (
            "batch_end",
            "ch3",
            "UPDATE script_chunks SET end_offset=end_offset+1 WHERE chapter=?1 AND version='vi' AND unit=0",
        ),
        (
            "missing_result",
            "ch3",
            "DELETE FROM script_chunks WHERE chapter=?1 AND version='vi' AND unit=0",
        ),
        (
            "work_digest",
            "ch3",
            "UPDATE work SET fingerprint='different' WHERE chapter=?1 AND version='vi' AND kind='script_translation' AND unit=0",
        ),
        (
            "out_of_order",
            "ch3",
            "INSERT INTO script_chunks SELECT chapter,version,end_offset,end_offset+1,fingerprint,state,result FROM script_chunks WHERE chapter=?1 AND version='vi' AND unit=0",
        ),
        (
            "unplanned_unit",
            "ch1",
            "INSERT INTO script_chunks SELECT chapter,version,3,end_offset,fingerprint,state,result FROM script_chunks WHERE chapter=?1 AND version='vi' AND unit=0",
        ),
    ] {
        let root = tmp.path().join(case);
        copy_dir_all(&base, &root);
        let chapter_id = expected.main.chapters[chapter];
        {
            let db = Connection::open(root.join(".project-runs/run-000002/project.db")).unwrap();
            assert_eq!(db.execute(sql, [chapter_id]).unwrap(), 1);
            if case == "out_of_order" {
                db.execute(
                    "DELETE FROM script_chunks WHERE chapter=?1 AND unit=0",
                    [chapter_id],
                )
                .unwrap();
                db.execute(
                    "DELETE FROM work WHERE chapter=?1 AND kind='script_translation'",
                    [chapter_id],
                )
                .unwrap();
            }
        }
        let before = dir_snapshot(&root);
        let project = PythonProject::open_readonly(&root).unwrap();
        let outcome = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: Some(2),
            })
            .unwrap();
        assert!(
            matches!(outcome, ContinueOutcome::Blocked(ref block)
            if matches!(block.reason, BlockReason::InvalidCheckpoint { .. })),
            "{case} must stop Continue"
        );
        assert_eq!(dir_snapshot(&root), before);
    }
}

#[test]
fn supports_v11_and_rejects_legacy_v8_and_unknown_schemas() {
    let expected = load_expected();
    let v11_root = fixtures_dir().join("schema_v11");
    let before = dir_snapshot(&v11_root);
    let project = PythonProject::open_readonly(&v11_root).unwrap();
    assert_eq!(project.schema_version(), 11);
    assert_eq!(project.novel_id(), expected.v11.novel_id);
    let provider = provider_from_expected(&expected.main.provider);
    let outcome = project
        .inspect_chapter_continue(&ContinueRequest {
            chapter_id: expected.v11.chapter_id,
            target_language: "vi".into(),
            provider,
            expected_run: Some(1),
        })
        .unwrap();
    let ContinueOutcome::Complete(ch) = outcome else {
        panic!("expected v11 chapter complete, got {outcome:?}");
    };
    assert!(
        ch.validated_hashes
            .iter()
            .any(|(s, u, h)| *s == CheckpointStage::Analysis
                && *u == -2
                && h == &expected.v11.meta_fp)
    );
    assert!(
        ch.validated_hashes
            .iter()
            .any(|(s, u, h)| *s == CheckpointStage::ChapterTranslation
                && *u == 0
                && h == &expected.v11.trans_fp)
    );
    drop(project);
    assert_eq!(before, dir_snapshot(&v11_root));

    // Legacy v8 must be rejected with explicit UnsupportedSchema error.
    let v8_root = fixtures_dir().join("legacy_v8");
    let err = match PythonProject::open_readonly(&v8_root) {
        Ok(_) => panic!("expected legacy v8 rejection"),
        Err(err) => err,
    };
    assert!(matches!(
        err,
        PythonCheckpointError::UnsupportedSchema { version: 8, .. }
    ));

    // Unknown schema v99 on disposable copy must also be rejected.
    let tmp = scratch();
    let v99_root = tmp.path().join("v99");
    copy_dir_all(&v11_root, &v99_root);
    {
        let db = Connection::open(v99_root.join("project.db")).unwrap();
        db.execute("PRAGMA user_version = 99", []).unwrap();
    }
    let err = match PythonProject::open_readonly(&v99_root) {
        Ok(_) => panic!("expected v99 rejection"),
        Err(err) => err,
    };
    assert!(matches!(
        err,
        PythonCheckpointError::UnsupportedSchema { version: 99, .. }
    ));
}

#[test]
fn detects_hash_mismatches_run_mismatch_and_orphan_uncertain_receipts() {
    let expected = load_expected();
    let tmp = scratch();
    let copy = tmp.path().join("book");
    copy_dir_all(&fixtures_dir().join("python_continue"), &copy);

    let provider = provider_from_expected(&expected.main.provider);
    let ch2_id = expected.main.chapters["ch2"];

    // 1. Run mismatch blocks before touching chapter data.
    {
        let project = PythonProject::open_readonly(&copy).unwrap();
        let outcome = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: Some(1),
            })
            .unwrap();
        assert!(matches!(
            outcome,
            ContinueOutcome::Blocked(b) if b.reason == BlockReason::RunMismatch {
                expected_run: 1,
                actual_run: 2,
            }
        ));
    }

    // 2. Provider model change causes exact HashMismatch on Prescan / Reconciliation / Translation.
    {
        let project = PythonProject::open_readonly(&copy).unwrap();
        let other_model = PythonProviderConfig::new(
            &expected.main.provider.base_url,
            "different-model",
            ResponseMode::JsonSchema,
        )
        .unwrap();
        let vp = project.inspect_volume_prescan(2, &other_model).unwrap();
        assert!(matches!(
            vp,
            PrescanCheckpoint::Blocked(BlockReason::HashMismatch {
                stage: CheckpointStage::Prescan,
                unit: 0,
                ..
            })
        ));
        let ch2_blocked = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: other_model,
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            ch2_blocked,
            ContinueOutcome::Blocked(b) if matches!(b.reason, BlockReason::HashMismatch { .. })
        ));
    }

    let run2_db = copy.join(".project-runs/run-000002/project.db");

    // 3. Tampering glossary invalidates Phase-1 Analysis hash.
    {
        let mut copy_gl = tmp.path().join("book_glossary");
        copy_dir_all(&copy, &copy_gl);
        {
            let db = Connection::open(copy_gl.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "UPDATE glossary SET translated='ngọn hải đăng' WHERE original='beacon'",
                [],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&copy_gl).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(
                b.reason,
                BlockReason::HashMismatch {
                    stage: CheckpointStage::Analysis,
                    unit: -2,
                    ..
                }
            )
        ));
        let _ = &mut copy_gl;
    }

    // 4. Orphan uncertain in script_chunks (unit=-2, unit=-1, unit=0) without work rows blocks!
    for (unit, expected_kind, expected_unit) in [
        (-2, "script", 0),
        (-1, "reconcile", 0),
        (0, "script_translation", 0),
    ] {
        let orphan_dir = tmp.path().join(format!("orphan_{unit}"));
        copy_dir_all(&copy, &orphan_dir);
        {
            let db =
                Connection::open(orphan_dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute("DELETE FROM work WHERE chapter=?1", [ch2_id])
                .unwrap();
            db.execute(
                "UPDATE script_chunks SET state='uncertain' WHERE chapter=?1 AND version='vi' AND unit=?2",
                rusqlite::params![ch2_id, unit],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&orphan_dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        let ContinueOutcome::Blocked(b) = res else {
            panic!("expected orphan unit {unit} to block, got {res:?}");
        };
        assert_eq!(
            b.reason,
            BlockReason::Uncertain {
                receipts: vec![UncertainReceiptKey {
                    chapter_id: ch2_id,
                    kind: expected_kind.into(),
                    version: "vi".into(),
                    unit: expected_unit,
                }]
            }
        );
    }

    // 5. Orphan uncertain in volume_prescans without work row blocks!
    {
        let vp_uncertain = tmp.path().join("vp_uncertain");
        copy_dir_all(&copy, &vp_uncertain);
        {
            let db =
                Connection::open(vp_uncertain.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute("DELETE FROM work WHERE kind='prescan'", [])
                .unwrap();
            db.execute(
                "UPDATE volume_prescans SET state='uncertain' WHERE volume_id=2",
                [],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&vp_uncertain).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(
                b.reason,
                BlockReason::Uncertain { ref receipts } if receipts.len() == 1 && receipts[0].kind == "prescan"
            )
        ));
    }

    // 6. DialogueNarratorSpeaker blocks when a dialogue span is assigned SYS_NARRATOR.
    {
        let dns_dir = tmp.path().join("dns");
        copy_dir_all(&copy, &dns_dir);
        {
            let db = Connection::open(dns_dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "UPDATE spans SET segment_type='dialogue', speaker_id='SYS_NARRATOR', role='narrator' WHERE chapter=?1 AND start=0",
                [ch2_id],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&dns_dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(b.reason, BlockReason::DialogueNarratorSpeaker { .. })
        ));
    }

    // 7. Unsupported staged rerun (`studio.production.*` != 'continue') blocks explicitly.
    {
        let staged_dir = tmp.path().join("staged");
        copy_dir_all(&copy, &staged_dir);
        {
            let db =
                Connection::open(staged_dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "INSERT INTO settings(name, value) VALUES ('studio.production.2.vi.2.0', ?1)",
                [
                    serde_json::json!(["fp", "0123456789abcdef", "from_phase", "translate", "ai"])
                        .to_string(),
                ],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&staged_dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(
                b.reason,
                BlockReason::Unsupported {
                    operation: UnsupportedOperation::StagedRerun,
                    ..
                }
            )
        ));
    }

    // 8. Uncheckpointed non-empty WAL and invalid catalog are rejected safely.
    {
        let wal_dir = tmp.path().join("wal_dirty");
        copy_dir_all(&copy, &wal_dir);
        fs::write(
            wal_dir.join(".project-runs/run-000002/project.db-wal"),
            b"non-empty-wal",
        )
        .unwrap();
        let err = match PythonProject::open_readonly(&wal_dir) {
            Ok(_) => panic!("expected uncheckpointed WAL rejection"),
            Err(err) => err,
        };
        assert!(matches!(
            err,
            PythonCheckpointError::UncheckpointedDatabase(_)
        ));
    }
    {
        let bad_cat = tmp.path().join("bad_catalog");
        copy_dir_all(&copy, &bad_cat);
        fs::remove_file(bad_cat.join(".project-runs/catalog.sqlite3")).unwrap();
        let err = match PythonProject::open_readonly(&bad_cat) {
            Ok(_) => panic!("expected missing catalog rejection"),
            Err(err) => err,
        };
        assert!(matches!(err, PythonCheckpointError::InvalidCatalog(_)));
    }
    let _ = run2_db;
}

#[test]
fn covers_provider_normalization_failed_running_repair_draft_cross_edition_and_original_rules() {
    let expected = load_expected();
    let tmp = scratch();
    let base = tmp.path().join("book");
    copy_dir_all(&fixtures_dir().join("python_continue"), &base);
    let provider = provider_from_expected(&expected.main.provider);
    let ch2_id = expected.main.chapters["ch2"];
    let ch4_id = expected.main.chapters["ch4"];
    let ch5_id = expected.main.chapters["ch5"];
    let ch6_id = expected.main.chapters["ch6"];

    // 1. Provider URL normalization & conversion from reader_ai::ChatConfig.
    let endpoint = reader_ai::Endpoint::parse("http://127.0.0.1:8765/v1/").unwrap();
    let mut ai_cfg = reader_ai::ChatConfig::new(endpoint, "  fixture-model ");
    ai_cfg.mode = ResponseMode::JsonSchema;
    let converted = PythonProviderConfig::from_chat_config(&ai_cfg).unwrap();
    assert_eq!(converted, provider);
    assert!(PythonProviderConfig::new("http://example.com/v1", "m", ResponseMode::Prompt).is_err());
    assert!(
        PythonProviderConfig::new("https://user@example.com/v1", "m", ResponseMode::Prompt)
            .is_err()
    );
    assert!(
        PythonProviderConfig::new("https://example.com/v1?x=1", "m", ResponseMode::Prompt).is_err()
    );

    // 2. Original mode allows chapter 4 (which only has Phase-2 vi uncertainty) while blocking chapter 6 (Phase-1 uncertainty).
    {
        let project = PythonProject::open_readonly(&base).unwrap();
        let ch4_orig = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch4_id,
                target_language: "original".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            ch4_orig,
            ContinueOutcome::Complete(ch) if ch.original_mode
        ));

        let ch6_orig = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch6_id,
                target_language: "original".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            ch6_orig,
            ContinueOutcome::Blocked(b) if matches!(b.reason, BlockReason::Uncertain { .. })
        ));
    }

    // 3. Cross-edition Phase-1 reuse: ch5 analyzed under 'vi', requested under 'fr' -> reuses Phase 1 'vi' and reports Translation batch 1 pending.
    {
        let project = PythonProject::open_readonly(&base).unwrap();
        let ch5_fr = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch5_id,
                target_language: "fr".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        let ContinueOutcome::Partial(p) = ch5_fr else {
            panic!("expected cross-edition partial for ch5 fr, got {ch5_fr:?}");
        };
        let p1 = p.phase1.expect("cross-edition phase1 must be reusable");
        assert_eq!(p1.edition_version, "vi");
        assert_eq!(
            p.pending_stages,
            vec![CheckpointStage::Translation { batch: 1 }]
        );
    }

    // 4. Failed, running, and _repair_candidate draft states block cleanly.
    for (state, expect_failed) in [("failed", true), ("running", false)] {
        let dir = tmp.path().join(format!("state_{state}"));
        copy_dir_all(&base, &dir);
        {
            let db = Connection::open(dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "UPDATE work SET state=?1 WHERE chapter=?2 AND kind='script_translation' AND unit=0",
                rusqlite::params![state, ch5_id],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO work VALUES (?1,'script_translation','vi',0,'fp',?2)",
                rusqlite::params![ch5_id, state],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch5_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        let ContinueOutcome::Blocked(b) = res else {
            panic!("expected blocked for {state}, got {res:?}");
        };
        if expect_failed {
            assert!(matches!(b.reason, BlockReason::Failed { .. }));
        } else {
            assert!(matches!(b.reason, BlockReason::Running { .. }));
        }
    }

    {
        let draft_dir = tmp.path().join("repair_draft");
        copy_dir_all(&base, &draft_dir);
        {
            let db =
                Connection::open(draft_dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "INSERT OR REPLACE INTO script_chunks(chapter,version,unit,end_offset,fingerprint,state,result)
                 VALUES (?1,'vi',0,10,'fp','pending',?2)",
                rusqlite::params![
                    ch5_id,
                    serde_json::json!({"_repair_candidate": {"translations": []}, "_repair_attempt": 1}).to_string()
                ],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&draft_dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch5_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(
                b.reason,
                BlockReason::Unsupported {
                    operation: UnsupportedOperation::RepairCandidate,
                    ..
                }
            )
        ));
    }

    // 5. Phase-1 metadata done while reconciliation is missing -> Partial(pending: [Reconciliation, ChapterTranslation]).
    {
        let p1_partial = tmp.path().join("p1_partial");
        copy_dir_all(&base, &p1_partial);
        {
            let db =
                Connection::open(p1_partial.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "DELETE FROM script_chunks WHERE chapter=?1 AND version='vi' AND unit=-1",
                [ch5_id],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&p1_partial).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch5_id,
                target_language: "vi".into(),
                provider: provider.clone(),
                expected_run: None,
            })
            .unwrap();
        let ContinueOutcome::Partial(p) = res else {
            panic!("expected partial before reconciliation, got {res:?}");
        };
        assert!(p.phase1.is_none());
        assert_eq!(
            p.pending_stages,
            vec![
                CheckpointStage::Reconciliation,
                CheckpointStage::ChapterTranslation
            ]
        );
    }

    // 6. Corrupt JSON in script_chunks -> InvalidCheckpoint, and two active runs -> InvalidCatalog.
    {
        let corrupt_dir = tmp.path().join("corrupt_json");
        copy_dir_all(&base, &corrupt_dir);
        {
            let db =
                Connection::open(corrupt_dir.join(".project-runs/run-000002/project.db")).unwrap();
            db.execute(
                "UPDATE script_chunks SET result='{not-json' WHERE chapter=?1 AND version='vi' AND unit=0",
                [ch2_id],
            )
            .unwrap();
        }
        let project = PythonProject::open_readonly(&corrupt_dir).unwrap();
        let res = project
            .inspect_chapter_continue(&ContinueRequest {
                chapter_id: ch2_id,
                target_language: "vi".into(),
                provider,
                expected_run: None,
            })
            .unwrap();
        assert!(matches!(
            res,
            ContinueOutcome::Blocked(b) if matches!(b.reason, BlockReason::InvalidCheckpoint { .. })
        ));

        let cat = Connection::open(corrupt_dir.join(".project-runs/catalog.sqlite3")).unwrap();
        cat.execute("DROP INDEX IF EXISTS active_project_run", [])
            .unwrap();
        cat.execute("UPDATE runs SET active=1", []).unwrap();
        drop(cat);
        assert!(matches!(
            PythonProject::open_readonly(&corrupt_dir),
            Err(PythonCheckpointError::InvalidCatalog(_))
        ));
    }
}
