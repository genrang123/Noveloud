//! Exercise the same closed Python library through both applications and both restore modes.
#[path = "../../../test-support/reference.rs"]
mod reference;
use anyhow::{Context, Result, ensure};
use reader_ai::ResponseMode;
use reader_history::History;
use reader_pipeline::python_checkpoints::{
    BlockReason, ContinueOutcome, ContinueRequest, PythonProject, PythonProviderConfig,
};
use reader_recovery::{RestoreMode, backup_library, restore_library, verify_backup};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn snapshot(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            for (name, bytes) in snapshot(&path)? {
                files.insert(PathBuf::from(entry.file_name()).join(name), bytes);
            }
        } else {
            files.insert(entry.file_name().into(), fs::read(path)?);
        }
    }
    Ok(files)
}

fn check_native(root: &Path, expected: &Value) -> Result<()> {
    let project = root.join("python_continue");
    let library = reader_storage::library(root)?;
    assert!(library.unavailable.is_empty(), "{:?}", library.unavailable);
    assert_eq!(library.books.len(), 3);
    let book = library
        .books
        .into_iter()
        .find(|b| b.project_root().ok() == Some(project.as_path()))
        .context("missing book")?;
    assert_eq!(book.run, 2);
    assert_eq!(book.chapters.len(), 6);
    let id = |key: &str| expected["chapters"][key].as_i64().unwrap();
    let audio = book.read(id("ch1"), "en")?;
    let track = audio.track.context("lost or stale indexed audio")?;
    assert_eq!(track.peaks, b"abc");
    assert!(!track.timeline.cues.is_empty());
    assert!(
        track
            .timeline
            .cues
            .iter()
            .map(|c| c.span)
            .eq(audio.rows.iter().filter_map(|r| r.id))
    );
    let reading = book.read(id("ch2"), "vi")?;
    let index = expected["ch2_edited_index"].as_u64().unwrap() as usize;
    assert!(reading.rows[index].edited);
    assert_eq!(
        reading.rows[index].translation.as_deref(),
        expected["ch2_spans"][index]["translation"].as_str()
    );
    let db = PythonProject::open_readonly(&project)?;
    assert_eq!((db.active_run(), db.main_run()), (2, 1));
    let provider = PythonProviderConfig::new(
        expected["provider"]["base_url"].as_str().unwrap(),
        expected["provider"]["model"].as_str().unwrap(),
        ResponseMode::JsonSchema,
    )?;
    let request = |key| ContinueRequest {
        chapter_id: id(key),
        target_language: "vi".into(),
        provider: provider.clone(),
        expected_run: Some(2),
    };
    let next = db.next_translation_batch(&request("ch3"), &[])?;
    assert_eq!(next.span_range, 40..80);
    assert_eq!(
        next.fingerprint,
        expected["ch3_replay"]["replies"][0]["fingerprint"]
    );
    for key in ["ch4", "ch6"] {
        let ContinueOutcome::Blocked(block) = db.inspect_chapter_continue(&request(key))? else {
            anyhow::bail!("uncertain request became eligible after restore");
        };
        assert!(matches!(block.reason, BlockReason::Uncertain { .. }));
    }
    let history = History::open_read_only(&root.join("token-usage.db"), "migration-test")?;
    let detail = history
        .run_detail("cross-check", false)?
        .context("lost usage")?;
    assert_eq!(detail, expected["usage"]);
    Ok(())
}

fn exercise_adoption(source: &Path, root: &Path, expected: &Value) -> Result<()> {
    use reader_recovery::Adoption;
    use reader_storage::editing::{Change, Demo};
    let ws = root.join("private");
    let plan = || Adoption::inspect(source, &ws);
    let job = source.join("python_continue/.project-runs/run-000002/project.db");
    let sql = |state: &str| -> Result<()> {
        let db = rusqlite::Connection::open(&job)?;
        db.execute(
            "INSERT OR REPLACE INTO studio_job VALUES(1,'j1','{}','translate',?,'2026-02-04')",
            [state],
        )?;
        Ok(())
    };
    sql("running")?;
    let busy = plan()?.publish(|_| Ok(()), |_| Ok(())).unwrap_err();
    assert!(
        format!("{busy:#}").contains("unfinished Studio job"),
        "{busy:#}"
    );
    sql("completed")?;
    let source_before = snapshot(source)?;
    let review = plan()?;
    assert_eq!(review.count(), 3);
    let rejected = review.publish(|_| anyhow::bail!("read-back failed"), |_| Ok(()));
    assert!(format!("{:#}", rejected.unwrap_err()).contains("read-back failed"));
    assert_eq!(fs::read_dir(ws.join("Migrations"))?.count(), 0);
    let copy = plan()?.publish(|books| check_native(books, expected), |_| Ok(()))?;
    assert!(plan().is_err());
    let backup = copy.parent().unwrap().join("Backup");
    let manifest = verify_backup(&backup)?;
    let book = reader_storage::library(&copy)?
        .books
        .into_iter()
        .find(|b| b.run == 2)
        .unwrap();
    let project = book.project_root()?;
    let id = expected["chapters"]["ch2"].as_i64().unwrap();
    let index = expected["ch2_edited_index"].as_u64().unwrap() as usize;
    let db_path = project.join(".project-runs/run-000002/project.db");
    let original = fs::read(project.join("project.db"))?;
    let reader = || {
        let current = reader_storage::library(&copy).unwrap();
        assert!(current.unavailable.is_empty(), "{:?}", current.unavailable);
        current
            .books
            .into_iter()
            .find(|b| b.belongs_to(project))
            .unwrap()
    };
    assert!(book.can_direct(&ws));
    assert_eq!(
        book.web_voices(&ws, "vi", "omnivoice")?,
        vec![("Nora".into(), "Mira".into(), true)]
    );
    assert!(book.web_voices(&ws, "vi", "espeak")?.is_empty());
    assert!(Demo::native_writer(root, &book, "vi").is_err());
    assert!(Demo::native_writer(&ws, &book, "original").is_err());
    let stage = tempfile::tempdir_in(&ws)?;
    let volumes = book.stage_sources(&ws, stage.path())?;
    assert_eq!(volumes.len(), 2);
    for (i, name) in ["original.epub", "volume-0002.epub"].iter().enumerate() {
        assert_eq!(
            fs::read(&volumes[i])?,
            fs::read(db_path.parent().unwrap().join("source").join(name))?
        );
    }
    drop(stage);
    let writer = Demo::native_writer(&ws, &book, "vi")?;
    let sentence = book.read(id, "vi")?.rows[index].edit.clone().unwrap();
    let save = || -> Result<_> {
        let (tx, rx) = std::sync::mpsc::channel();
        writer.submit(
            sentence.clone(),
            Change::Save("Đèn 🌊 mới".into()),
            move |r| tx.send(r).unwrap(),
        );
        rx.recv()?
    };
    let before = fs::read(&db_path)?;
    let versions = reader_versions::DemoVersions::open_native(
        copy.parent().unwrap(),
        project,
        book.native_id(&ws).unwrap(),
    )?;
    assert_eq!(versions.project_runs()?.len(), 2);
    versions.switch_project_run(2, 1)?;
    assert!(save().is_err());
    assert_eq!(fs::read(&db_path)?, before);
    versions.switch_project_run(1, 2)?;
    let undo = save()?.context("missing undo snapshot")?;
    assert!(
        undo.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("run-000002-")
    );
    assert!(save().is_err());
    assert_eq!(
        reader().read(id, "vi")?.rows[index].translation.as_deref(),
        Some("Đèn 🌊 mới")
    );
    assert_eq!(original, fs::read(project.join("project.db"))?);
    let db = rusqlite::Connection::open(&db_path)?;
    assert!(
        db.prepare("SELECT 1 FROM voices WHERE voice='Mira' AND locked=1")?
            .exists([])?
    );
    assert!(!db.prepare("SELECT 1 FROM consent")?.exists([])?);
    assert!(
        db.prepare("SELECT 1 FROM work WHERE state='uncertain'")?
            .exists([])?
    );
    assert!(
        db.prepare("SELECT 1 FROM studio_job WHERE state='completed'")?
            .exists([])?
    );
    drop(db);
    let staged_file = root.join("staging.sqlite3");
    fs::copy(&db_path, &staged_file)?;
    let staged = rusqlite::Connection::open(&staged_file)?;
    let changes = reader().translation_edits(&ws, &staged)?;
    assert!(changes.wording.values().any(|s| s == "Đèn 🌊 mới"));
    staged.execute("UPDATE chapters SET text='other' WHERE id=?", [id])?;
    assert!(reader().translation_edits(&ws, &staged).is_err());
    drop(staged);
    let next = versions.create_project_run(2)?.value;
    let new = reader();
    assert_eq!(new.run, next);
    assert!(new.migrated() && new.native_id(&ws).is_some() && !new.can_direct(&ws));
    versions.switch_project_run(next, 2)?;
    assert_eq!(
        reader().read(id, "vi")?.rows[index].translation.as_deref(),
        Some("Đèn 🌊 mới")
    );
    let full = root.join("workspace-backup");
    let restored = root.join("restored-native");
    reader_recovery::backup_workspace(&ws, &full)?;
    reader_recovery::restore_library(&full, &restored, reader_recovery::RestoreMode::UpgradeToV12)?;
    assert_eq!(
        manifest,
        verify_backup(&restored.join(backup.strip_prefix(&ws)?))?
    );
    assert_eq!(manifest, verify_backup(&backup)?);
    assert!(
        snapshot(source)? == source_before,
        "copy changed original library"
    );
    Ok(())
}

#[test]
fn python_library_preserves_edits_uncertainty_and_usage_through_restore() -> Result<()> {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = app.ancestors().nth(2).unwrap();
    let tmp = tempfile::tempdir_in(workspace.join("target"))?;
    let source = tmp.path().join("Thư viện 日本");
    let backup = tmp.path().join("backup");
    let python = |script: &str, args: &[&Path]| -> Result<()> {
        let status = reference::command()
            .arg(app.join(script))
            .args(args)
            .status()?;
        ensure!(status.success(), "Python check failed: {script}");
        Ok(())
    };
    python("../pipeline/tests/generate_python_fixtures.py", &[&source])?;
    python("tests/migration_fixture.py", &[&source])?;
    let expected: Value = serde_json::from_slice(&fs::read(source.join("expected.json"))?)?;
    exercise_adoption(&source, tmp.path(), &expected["main"])?;
    let before = snapshot(&source)?;
    let manifest = backup_library(&source, &backup)?;
    assert_eq!(verify_backup(&backup)?, manifest);
    for (name, mode) in [
        ("upgraded", RestoreMode::UpgradeToV12),
        ("rollback", RestoreMode::Exact),
    ] {
        let copy = tmp.path().join(name);
        let result = restore_library(&backup, &copy, mode)?;
        if name == "upgraded" {
            let mut versions = result.upgrades.iter().map(|u| u.from).collect::<Vec<_>>();
            versions.sort_unstable();
            assert_eq!(versions, [8, 11]);
        } else {
            assert_eq!(result.manifest, manifest);
        }
        let saved = snapshot(&copy)?;
        check_native(&copy, &expected["main"])?;
        assert!(
            snapshot(&copy)? == saved,
            "Native inspection modified the copy"
        );
        // Python opens in write mode, so give it only the disposable restored library.
        python("tests/migration_fixture.py", &[&source, &copy])?;
        assert!(snapshot(&source)? == before, "source changed");
        assert_eq!(verify_backup(&backup)?, manifest);
    }
    Ok(())
}
