use anyhow::Result;
use reader_queue::*;
use rusqlite::Connection;
use std::{
    fs::File,
    sync::{Arc, Barrier},
    thread,
};

fn sample_job(project: &str, title: &str, lane: JobLane) -> NewJob {
    let mut job = NewJob::new(
        match lane {
            JobLane::Audio => "single_voice_audio",
            JobLane::Ai => "translate_epub",
            JobLane::Export => "export_epub",
        },
        lane,
        title,
        r#"{"connection_id":"conn-1","model":"omnivoice","format":"m4b","has_api_key":true}"#,
    );
    job.project_id = project.into();
    job.edition_id = "vi".into();
    job.subtitle = "24 chương".into();
    job.total_units = 24;
    job
}

#[test]
fn translation_and_audio_are_committed_together_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let q = Queue::open(temp.path())?;
    q.enqueue(sample_job("original", "Translation", JobLane::Ai))?;
    let p = q.claim_next()?.unwrap();
    let child = sample_job("translated", "Audio", JobLane::Audio);
    let db = Connection::open(q.db_path())?;
    db.execute_batch("CREATE TRIGGER no_space BEFORE INSERT ON queue_jobs BEGIN SELECT RAISE(ABORT,'full'); END;")?;
    assert!(
        q.done_with_child(p.id, p.generation, None, Some(&child))
            .is_err()
    );
    assert_eq!(q.get(p.id)?.unwrap().state, JobState::Running);
    db.execute_batch("DROP TRIGGER no_space")?;
    assert!(q.done_with_child(p.id, p.generation, None, Some(&child))?);
    drop(db);
    drop(q);
    let q = Queue::open(temp.path())?;
    assert!(!q.done_with_child(p.id, p.generation, None, Some(&child))?);
    assert_eq!(q.snapshot()?.jobs.len(), 2);
    assert!(q.claim_next()?.is_none());
    assert_eq!(q.resume_interrupted()?.len(), 1);
    assert_eq!(q.claim_next()?.unwrap().title, "Audio");
    Ok(())
}

#[test]
fn project_jobs_match_filtered_snapshot_including_position_ties() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let q = Queue::open(temp.path())?;
    let project = "Books/Sách_%'";
    let jobs = q.enqueue_batch(&[
        sample_job(project, "First", JobLane::Audio),
        sample_job("Books/sách_%'", "Case", JobLane::Ai),
        sample_job(project, "Second", JobLane::Ai),
        sample_job("Books/Sách_1'", "Pattern", JobLane::Export),
        sample_job(project, "Third", JobLane::Export),
        sample_job("", "Unassigned", JobLane::Audio),
    ])?;
    let db = Connection::open(q.db_path())?;
    db.execute(
        "UPDATE queue_jobs SET position = 0, state = 'needs_attention',
         attention_kind = 'missing_voices' WHERE id = ?1",
        [jobs[2].id],
    )?;
    db.execute(
        "UPDATE queue_jobs SET position = 0, state = 'completed', result_json = '{}' WHERE id = ?1",
        [jobs[4].id],
    )?;
    let snapshot = q.snapshot()?;
    for id in [project, "Books/sách_%'", "", "missing"] {
        let expected: Vec<_> = snapshot
            .jobs
            .iter()
            .filter(|job| job.project_id == id)
            .cloned()
            .collect();
        assert_eq!(q.jobs_for_project(id)?, expected);
    }
    Ok(())
}

#[test]
fn project_jobs_propagate_decode_errors_only_for_matching_rows() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let q = Queue::open(temp.path())?;
    let good = q.enqueue(sample_job("good", "Good", JobLane::Audio))?;
    q.enqueue(sample_job("bad", "Valid sibling", JobLane::Audio))?;
    let bad = q.enqueue(sample_job("bad", "Invalid", JobLane::Ai))?;
    let db = Connection::open(q.db_path())?;
    db.execute(
        "UPDATE queue_jobs SET retry_after_secs = -1 WHERE id = ?1",
        [bad.id],
    )?;
    assert!(q.snapshot().is_err());
    assert_eq!(q.jobs_for_project("good")?, vec![good]);
    assert!(q.jobs_for_project("bad").is_err());
    db.execute(
        "UPDATE queue_jobs SET retry_after_secs = NULL, title = x'ff' WHERE id = ?1",
        [bad.id],
    )?;
    assert!(q.jobs_for_project("bad").is_err());
    Ok(())
}

#[test]
fn project_removal_is_scoped_and_rejects_running_or_unsafe_books() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let q = Queue::open(temp.path())?;
    let path = temp.path().join("Books").join("Light");
    let name = path.to_str().unwrap();
    let target = q.enqueue(sample_job(name, "First", JobLane::Audio))?;
    let other = q.enqueue(sample_job("another-book", "Other", JobLane::Audio))?;
    let running = q.claim_next()?.unwrap();
    assert_eq!(running.id, target.id);
    assert!(
        q.remove_project_with(&path, |_| panic!("live task"))
            .is_err()
    );
    assert!(q.fail(
        running.id,
        running.generation,
        JobFailure::needs_attention(AttentionKind::Other, "stopped")
    )?);
    let stopped = q.get(target.id)?.unwrap();
    assert!(
        q.remove_project_with(&path, |_| anyhow::bail!("unexpected file"))
            .is_err()
    );
    assert_eq!(q.get(target.id)?, Some(stopped));
    let paused = q.enqueue(sample_job(name, "Paused", JobLane::Audio))?;
    assert!(q.pause(paused.id)?);
    q.remove_project_with(&path, |jobs| {
        assert_eq!(jobs.len(), 2);
        Ok(())
    })?;
    assert!(q.get(target.id)?.is_none() && q.get(paused.id)?.is_none());
    assert_eq!(q.get(other.id)?, Some(other));
    Ok(())
}

#[test]
fn approval_index_upgrade_and_project_removal_preserve_surviving_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let path = dir.path().join("Removed");
    q.enqueue(sample_job(path.to_str().unwrap(), "Removed", JobLane::Ai))?;
    let target = q.claim_next()?.unwrap();
    assert!(q.done(target.id, target.generation, None)?);
    q.enqueue(sample_job("other", "Kept", JobLane::Ai))?;
    let live = q.claim_next()?.unwrap();

    // Simulate a populated v1 queue. A synthetic cross-project reference makes
    // SET NULL observable on a surviving row. The next link must stay intact.
    let db = Connection::open(q.db_path())?;
    db.execute_batch("DROP INDEX idx_queue_checkpoints_approved_from")?;
    db.execute(
        "INSERT INTO queue_checkpoints(
             id,job_id,job_generation,kind,phase,unit_id,input_hash,attempt,state,
             approved_from,created_at_ms,updated_at_ms
         ) VALUES
             (1,?1,?2,'ai','translate','part','hash',1,'superseded',NULL,1,1),
             (2,?3,?4,'ai','translate','part','hash',2,'superseded',1,2,2),
             (3,?3,?4,'ai','translate','part','hash',3,'done',2,3,3)",
        [target.id, target.generation, live.id, live.generation],
    )?;
    drop(db);
    let removed = q.checkpoints(target.id)?;
    let mut kept = q.checkpoints(live.id)?;
    let joined = Queue::open(dir.path())?;
    assert_eq!(joined.get(live.id)?.unwrap(), live);
    let db = Connection::open(joined.db_path())?;
    let mut links = db.prepare(
        "SELECT id FROM queue_checkpoints INDEXED BY idx_queue_checkpoints_approved_from
         WHERE approved_from=?1",
    )?;
    assert!(links.exists([1])?);
    assert!(links.exists([2])?);

    let error = joined
        .remove_project_with(&path, |_| anyhow::bail!("removal refused"))
        .unwrap_err();
    assert_eq!(error.to_string(), "removal refused");
    assert_eq!(q.checkpoints(target.id)?, removed);
    assert_eq!(q.checkpoints(live.id)?, kept);
    assert!(links.exists([1])?);

    joined.remove_project_with(&path, |_| Ok(()))?;
    assert!(q.checkpoints(target.id)?.is_empty());
    kept[0].approved_from = None;
    assert_eq!(q.checkpoints(live.id)?, kept);
    assert!(!links.exists([1])?);
    assert!(links.exists([2])?);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn cast_edit_survives_restart_and_rejects_stale_ui() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    q.enqueue(sample_job("source", "Book", JobLane::Ai))?;
    let j = q.claim_next()?.unwrap();
    let p = dir.path().join("Books").join("book");
    assert!(q.attach_project(j.id, j.generation, &p)?);
    let first = r#"{"roles":[null]}"#;
    let second = r#"{"roles":[3],"locked":true}"#;
    assert!(q.record_checkpoint(
        j.id,
        j.generation,
        CheckpointInput {
            phase: "voices",
            chapter_id: 0,
            unit_id: "book",
            input_hash: "bookhash",
            artifact_ref: "book",
            detail_json: Some(first)
        }
    )?);
    assert!(!q.edit_cast(j.id, first, second)?);
    q.fail(
        j.id,
        j.generation,
        JobFailure::needs_attention(AttentionKind::MissingVoices, "1"),
    )?;
    assert!(q.edit_cast(j.id, first, second)?);
    assert!(!q.edit_cast(j.id, first, first)?);
    drop(q);
    let q = Queue::open(dir.path())?;
    assert!(q.claim_next()?.is_none());
    assert_eq!(q.latest_checkpoint(j.id)?.unwrap().detail_json, second);
    assert!(q.resume(j.id)?);
    assert_eq!(q.claim_next()?.unwrap().project_id, p.display().to_string());
    assert!(!q.edit_cast(j.id, second, first)?);
    Ok(())
}

#[test]
fn series_claims_respect_volume_order_and_only_block_ai_siblings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let later = r#"{"recipe":{"series":{"id":7,"number":2}},"series":{"id":9,"number":1}}"#;
    let earlier = r#"{"series":{"id":7,"number":1}}"#;
    let jobs = q.enqueue_batch(&[
        NewJob::new("book", JobLane::Ai, "Second", later),
        NewJob::new("book", JobLane::Ai, "First", earlier),
        NewJob::new("book", JobLane::Ai, "Same number", earlier),
        NewJob::new("book", JobLane::Ai, "Independent", "{}"),
        NewJob::new("book", JobLane::Audio, "Render", later),
    ])?;
    assert!(q.pause(jobs[1].id)?);
    assert!(q.claim_series_lane(JobLane::Ai)?.is_none());
    let render = q.claim_series_lane(JobLane::Audio)?.unwrap();
    assert_eq!(render.id, jobs[4].id);
    assert!(q.done(render.id, render.generation, None)?);
    let independent = q.claim_next()?.unwrap();
    assert_eq!(independent.id, jobs[3].id);
    assert!(q.done(independent.id, independent.generation, None)?);
    assert!(q.resume(jobs[1].id)?);
    let first = q.claim_next()?.unwrap();
    assert_eq!(first.id, jobs[1].id);
    assert!(q.claim_next_with(&ClaimPolicy::parallel(2))?.is_none());
    assert!(q.done(first.id, first.generation, None)?);
    let tied = q.claim_series_lane(JobLane::Ai)?.unwrap();
    assert_eq!(tied.id, jobs[2].id);
    assert!(q.fail(tied.id, tied.generation, JobFailure::fatal("Review"))?);
    assert!(q.claim_next()?.is_none());
    assert!(q.delete_terminal(tied.id)?);
    assert_eq!(q.claim_next()?.unwrap().id, jobs[0].id);
    Ok(())
}

#[test]
fn malformed_legacy_payloads_still_fail_only_when_examined() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let first = q.enqueue(NewJob::new(
        "book",
        JobLane::Ai,
        "First",
        r#"{"series":{"id":2,"number":1}}"#,
    ))?;
    let bad = q.enqueue(NewJob::new("book", JobLane::Ai, "Damaged", "{}"))?;
    drop(q);
    let db = Connection::open(dir.path().join(DB_FILE))?;
    db.execute_batch(
        "DROP INDEX IF EXISTS idx_queue_jobs_ai_series;
         DROP INDEX IF EXISTS idx_queue_jobs_invalid_ai;",
    )?;
    db.execute(
        "UPDATE queue_jobs SET payload_json='{' WHERE id=?1",
        [bad.id],
    )?;
    let q = Queue::open(dir.path())?;
    let next = q.enqueue(NewJob::new(
        "book",
        JobLane::Ai,
        "Next",
        r#"{"series":{"id":2,"number":2}}"#,
    ))?;
    // The first volume blocks this job before SQLite reaches the damaged row.
    assert!(q.claim_next()?.is_none());
    assert!(q.cancel(first.id)?);
    assert!(
        q.claim_next()
            .unwrap_err()
            .to_string()
            .contains("malformed JSON")
    );
    assert!(q.cancel(bad.id)?);
    assert_eq!(q.claim_next()?.unwrap().id, next.id);
    Ok(())
}

#[test]
fn q14_sequential_batch_reorder_and_failure_isolation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    assert_eq!(q.db_path(), dir.path().join(DB_FILE));

    let batch = q.enqueue_batch(&[
        sample_job("book-1", "Ngọn đèn ven biển", JobLane::Audio),
        sample_job("book-2", "Hải đăng cuối trời", JobLane::Audio),
        sample_job("book-3", "Sóng lặng mùa đông", JobLane::Audio),
    ])?;
    assert_eq!(batch.len(), 3);
    assert!(batch[0].id < batch[1].id && batch[1].id < batch[2].id);
    assert!(batch[0].position < batch[1].position && batch[1].position < batch[2].position);

    let snap = q.snapshot()?;
    assert_eq!(snap.counts.queued, 3);
    assert_eq!(snap.counts.badge_count(), 3);
    assert!(snap.counts.is_busy_for_close());

    // Claim book-1 sequentially; second claim_next must not claim book-2 while book-1 runs.
    let first = q.claim_next()?.expect("first claimed");
    assert_eq!(first.id, batch[0].id);
    assert_eq!(first.state, JobState::Running);
    assert_eq!(first.generation, 1);
    assert!(first.state.is_active());
    assert!(!first.state.is_terminal());
    assert!(q.claim_next()?.is_none());

    // Reordering queued jobs must never interrupt running book-1.
    assert!(!q.move_up(batch[0].id)?);
    assert!(!q.move_up(batch[1].id)?);
    assert!(q.move_up(batch[2].id)?);
    assert!(!q.move_down(batch[1].id)?);
    assert!(q.move_down(batch[2].id)?);
    assert!(q.move_up(batch[2].id)?); // book-3 now ahead of book-2

    // Report progress on book-1 and reject non-finite fractions.
    assert!(q.report_progress(
        first.id,
        first.generation,
        ProgressUpdate {
            phase: "synthesize",
            completed_units: 8,
            total_units: 24,
            fraction: 1.5, // clamped to 1.0
            message: "Chương 9/24",
        },
    )?);
    assert!(
        q.report_progress(
            first.id,
            first.generation,
            ProgressUpdate {
                phase: "synthesize",
                completed_units: 8,
                total_units: 24,
                fraction: f32::NAN,
                message: "bad",
            },
        )
        .is_err()
    );
    let updated = q.get(first.id)?.unwrap();
    assert_eq!(updated.completed_units, 8);
    assert_eq!(updated.progress_fraction, 1.0);
    assert_eq!(updated.phase, "synthesize");

    // Failure of book-1 must NOT block independent book-3.
    assert!(q.fail(
        first.id,
        first.generation,
        JobFailure::fatal("Audio decode failed")
    )?);
    let failed = q.get(first.id)?.unwrap();
    assert_eq!(failed.state, JobState::Failed);
    assert!(failed.state.is_terminal());
    assert_eq!(failed.error_message, "Audio decode failed");

    // Next claim gets book-3 (because of move_up) and completes it.
    let next = q.claim_next()?.expect("book-3 claimed after book-1 failed");
    assert_eq!(next.id, batch[2].id);
    assert!(q.done(next.id, next.generation, Some(r#"{"output":"book3.m4b"}"#))?);
    let finished = q.get(next.id)?.unwrap();
    assert_eq!(finished.state, JobState::Completed);
    assert_eq!(finished.completed_units, 24);
    assert_eq!(
        finished.result_json.as_deref(),
        Some(r#"{"output":"book3.m4b"}"#)
    );

    // NeedsAttention (MissingVoices) on book-2 does not block book-4, and can be resumed later.
    let book4 = q.enqueue(sample_job("book-4", "Bình minh", JobLane::Audio))?;
    let c2 = q.claim_next()?.unwrap();
    assert_eq!(c2.id, batch[1].id);
    assert!(q.fail(
        c2.id,
        c2.generation,
        JobFailure::needs_attention(AttentionKind::MissingVoices, "Thiếu 3 giọng"),
    )?);
    let att2 = q.get(c2.id)?.unwrap();
    assert_eq!(att2.state, JobState::NeedsAttention);
    assert_eq!(att2.attention_kind, Some(AttentionKind::MissingVoices));

    // Reordering skips over non-queued jobs sitting between queued jobs.
    let book5 = q.enqueue(sample_job("book-5", "Hoàng hôn", JobLane::Audio))?;
    let book6 = q.enqueue(sample_job("book-6", "Đêm trắng", JobLane::Audio))?;
    assert!(q.pause(book5.id)?);
    assert!(q.move_up(book6.id)?); // jumps ahead of book4 while leaving paused book5 untouched
    assert_eq!(q.get(book5.id)?.unwrap().state, JobState::Paused);
    let c6 = q.claim_next()?.unwrap();
    assert_eq!(c6.id, book6.id);
    assert!(q.done(c6.id, c6.generation, None)?);

    // Resuming MissingVoices returns book-2 to Queued.
    assert!(q.resume(c2.id)?);
    let c2_again = q.claim_next()?.unwrap();
    assert_eq!(c2_again.id, batch[1].id);
    assert!(q.done(c2_again.id, c2_again.generation, None)?);

    // Delete terminal works for completed/failed, never for queued/paused.
    assert!(!q.delete_terminal(book4.id)?);
    assert!(!q.delete_terminal(book5.id)?);
    assert!(q.delete_terminal(first.id)?);
    assert!(q.get(first.id)?.is_none());
    Ok(())
}

#[test]
fn batch_returns_existing_and_new_jobs_in_input_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let mut old = sample_job("p1", "Existing", JobLane::Audio);
    old.dedupe_key = Some("audio:p1".into());
    let existing = q.enqueue(old.clone())?;
    let mut new = sample_job("p2", "New", JobLane::Audio);
    new.dedupe_key = Some("audio:p2".into());
    let mut duplicate = new.clone();
    duplicate.title = "Ignored".into();
    let unkeyed = sample_job("p3", "Unkeyed", JobLane::Export);

    let batch = q.enqueue_batch(&[new, old, unkeyed, duplicate])?;
    assert_eq!(batch.len(), 4);
    assert_eq!(batch[0].title, "New");
    assert_eq!(batch[0].position, existing.position + 1);
    assert_eq!(batch[1], existing);
    assert_eq!(batch[2].dedupe_key, None);
    assert_eq!(batch[2].position, existing.position + 2);
    assert_eq!(batch[2].created_at_ms, batch[0].created_at_ms);
    assert_eq!(batch[3], batch[0]);
    assert_eq!(
        q.snapshot()?.jobs,
        [existing, batch[0].clone(), batch[2].clone()]
    );
    Ok(())
}

#[test]
fn duplicate_batch_does_not_prepare_an_insert() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let mut job = sample_job("p1", "Existing", JobLane::Audio);
    job.dedupe_key = Some("audio:p1".into());
    let existing = q.enqueue(job.clone())?;
    let db = Connection::open(q.db_path())?;
    db.execute_batch(
        "CREATE TRIGGER broken_insert BEFORE INSERT ON queue_jobs
         BEGIN INSERT INTO missing_table VALUES (NEW.id); END;",
    )?;
    assert!(q.enqueue_batch(&[])?.is_empty());
    assert_eq!(
        q.enqueue_batch(&[job.clone(), job])?,
        [existing.clone(), existing]
    );
    let err = q
        .enqueue(sample_job("p2", "New", JobLane::Audio))
        .unwrap_err();
    assert!(err.to_string().contains("missing_table"));
    Ok(())
}

#[test]
fn batch_rolls_back_when_a_later_insert_fails() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    let db = Connection::open(q.db_path())?;
    db.execute_batch(
        "CREATE TRIGGER fail_second BEFORE INSERT ON queue_jobs WHEN NEW.position = 2
         BEGIN SELECT RAISE(ABORT, 'second insert failed'); END;",
    )?;
    let first = sample_job("p1", "First", JobLane::Audio);
    let second = sample_job("p2", "Second", JobLane::Audio);
    let err = q.enqueue_batch(&[first.clone(), second]).unwrap_err();
    assert!(err.to_string().contains("second insert failed"));
    assert!(q.snapshot()?.jobs.is_empty());
    assert_eq!(q.enqueue(first)?.position, 1);
    Ok(())
}

#[test]
fn validates_inputs_and_zero_capacity_claim_policies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    assert!(q.enqueue_batch(&[])?.is_empty());

    let mut bad_kind = sample_job("p1", "Title", JobLane::Audio);
    bad_kind.kind = "   ".into();
    assert!(q.enqueue(bad_kind).is_err());

    let mut bad_title = sample_job("p1", "Title", JobLane::Audio);
    bad_title.title = "bad\ntitle".into();
    assert!(q.enqueue(bad_title).is_err());

    let mut bad_rev = sample_job("p1", "Title", JobLane::Audio);
    bad_rev.recipe_revision = 0;
    assert!(q.enqueue(bad_rev).is_err());

    let mut bad_dedupe = sample_job("p1", "Title", JobLane::Audio);
    bad_dedupe.dedupe_key = Some("  ".into());
    assert!(q.enqueue(bad_dedupe).is_err());

    let job = q.enqueue(sample_job("p1", "Valid", JobLane::Audio))?;
    assert!(q.claim_next_with(&ClaimPolicy::parallel(0))?.is_none());
    assert!(
        q.claim_next_with(&ClaimPolicy::for_lane(JobLane::Audio, 0, 2))?
            .is_none()
    );
    let running = q.claim_next()?.unwrap();
    assert_eq!(running.id, job.id);
    assert!(
        q.record_checkpoint(
            running.id,
            running.generation,
            CheckpointInput {
                phase: "",
                chapter_id: 1,
                unit_id: "u1",
                input_hash: "h1",
                artifact_ref: "a",
                detail_json: None,
            },
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn conditional_writes_reject_stale_generation_and_dedupe_prevents_double_click() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;

    let mut req = sample_job("book-dup", "Trùng bấm đôi", JobLane::Audio);
    req.dedupe_key = Some("audio:book-dup:vi:v1".into());
    let j1 = q.enqueue(req.clone())?;
    let j2 = q.enqueue(req.clone())?;
    assert_eq!(j1.id, j2.id);
    assert_eq!(q.snapshot()?.jobs.len(), 1);

    let claimed = q.claim_next()?.unwrap();
    assert_eq!(claimed.generation, 1);

    // Pause bumps generation; stale worker writes with generation 1 must be rejected.
    assert!(q.pause(claimed.id)?);
    assert!(!q.pause(claimed.id)?);
    assert!(!q.report_progress(
        claimed.id,
        claimed.generation,
        ProgressUpdate {
            phase: "synthesize",
            completed_units: 1,
            total_units: 10,
            fraction: 0.1,
            message: "stale",
        },
    )?);
    assert!(!q.done(claimed.id, claimed.generation, None)?);
    assert!(!q.fail(claimed.id, claimed.generation, JobFailure::fatal("stale"))?);
    assert!(!q.record_checkpoint(
        claimed.id,
        claimed.generation,
        CheckpointInput {
            phase: "synthesize",
            chapter_id: 1,
            unit_id: "ch1",
            input_hash: "h1",
            artifact_ref: "ch1.flac",
            detail_json: None,
        },
    )?);
    assert_eq!(
        q.begin_ai_step(
            claimed.id,
            claimed.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 1,
                unit_id: "b1",
                input_hash: "h1",
                receipt_ref: "",
                detail_json: None,
            },
        )?,
        AiStepDecision::StaleJob
    );

    // Update payload requires matching generation and non-running state.
    let paused = q.get(claimed.id)?.unwrap();
    assert_eq!(paused.pause_reason, Some(PauseReason::UserPaused));
    assert!(!q.update_payload(paused.id, claimed.generation, r#"{"device":"cpu"}"#)?);
    assert!(q.update_payload(paused.id, paused.generation, r#"{"device":"cpu"}"#)?);
    let patched = q.get(paused.id)?.unwrap();
    assert_eq!(patched.recipe_revision, 2);
    assert_eq!(patched.payload_json, r#"{"device":"cpu"}"#);

    // Cancel frees the active dedupe key so a fresh job can be enqueued later.
    assert!(q.cancel(paused.id)?);
    assert!(!q.cancel(paused.id)?);
    assert!(!q.resume(paused.id)?);
    let j3 = q.enqueue(req)?;
    assert_ne!(j3.id, j1.id);
    Ok(())
}

#[test]
fn concurrent_claim_never_double_claims_and_second_window_does_not_clobber() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q1 = Queue::open(dir.path())?;
    let job = q1.enqueue(sample_job("p1", "Sách 1", JobLane::Audio))?;

    // Open a second handle while q1 is alive (simulates two windows).
    let q2 = Queue::open(dir.path())?;
    let claimed_by_w1 = q1.claim_next()?.expect("window 1 claims");
    assert_eq!(claimed_by_w1.id, job.id);

    // Opening a third handle while job is Running must NOT mark it interrupted.
    let q3 = Queue::open(dir.path())?;
    assert_eq!(q3.get(job.id)?.unwrap().state, JobState::Running);
    assert!(q2.claim_next()?.is_none());
    assert!(q1.done(claimed_by_w1.id, claimed_by_w1.generation, None)?);

    // 8 threads race to claim 1 queued job: exactly 1 succeeds.
    let raced = q1.enqueue(sample_job("p2", "Sách tranh chấp", JobLane::Audio))?;
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let q = q1.clone();
        let b = barrier.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            q.claim_next()
        }));
    }
    let mut winners = Vec::new();
    for h in handles {
        if let Some(j) = h.join().unwrap()? {
            winners.push(j);
        }
    }
    assert_eq!(winners.len(), 1);
    assert_eq!(winners[0].id, raced.id);
    assert!(q1.done(winners[0].id, winners[0].generation, None)?);

    // Parallel policy enforces one-running-per-project and per-lane caps (Q44).
    let a1 = q1.enqueue(sample_job("same-book", "Ch1 Audio", JobLane::Audio))?;
    let a2 = q1.enqueue(sample_job("same-book", "Ch2 Audio", JobLane::Audio))?;
    let b1 = q1.enqueue(sample_job("other-book", "Book 2 AI", JobLane::Ai))?;
    let c1 = q1.enqueue(sample_job("third-book", "Book 3 Audio", JobLane::Audio))?;

    let p_audio = ClaimPolicy::for_lane(JobLane::Audio, 1, 2);
    let p_ai = ClaimPolicy::for_lane(JobLane::Ai, 1, 2);
    let r1 = q1.claim_next_with(&p_audio)?.expect("audio lane claims a1");
    assert_eq!(r1.id, a1.id);
    // Audio lane cap = 1 blocks c1, while AI lane can run independent b1.
    assert!(q1.claim_next_with(&p_audio)?.is_none());
    let r2 = q1.claim_next_with(&p_ai)?.expect("ai lane claims b1");
    assert_eq!(r2.id, b1.id);
    assert!(q1.done(r2.id, r2.generation, None)?);

    // Parallel(2) still refuses a2 (same project_id as running a1) and skips to c1!
    let r3 = q1
        .claim_next_with(&ClaimPolicy::parallel(2))?
        .expect("claims independent c1");
    assert_eq!(r3.id, c1.id);
    assert!(q1.done(r1.id, r1.generation, None)?);
    assert!(q1.done(r3.id, r3.generation, None)?);
    let r4 = q1
        .claim_next_with(&ClaimPolicy::parallel(2))?
        .expect("now a2 runs");
    assert_eq!(r4.id, a2.id);
    Ok(())
}

#[test]
fn interrupted_count_matches_nonzero_flags_without_decoding_unrelated_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;
    assert_eq!(q.interrupted_pending_count()?, 0);
    let paused = q.enqueue(sample_job("p1", "Paused", JobLane::Audio))?;
    let stopped = q.enqueue(sample_job("p2", "Stopped", JobLane::Export))?;
    assert!(q.pause(paused.id)?);
    assert!(q.cancel(stopped.id)?);
    assert_eq!(q.interrupted_pending_count()?, 0);

    // A damaged database may contain a noncanonical SQLite true value.
    let db = Connection::open(q.db_path())?;
    db.execute_batch(
        "PRAGMA ignore_check_constraints = ON;
         UPDATE queue_jobs SET needs_user_resume = -1;
         PRAGMA ignore_check_constraints = OFF;",
    )?;
    assert_eq!(q.snapshot()?.counts.interrupted_pending, 1);
    assert_eq!(q.interrupted_pending_count()?, 1);
    db.execute(
        "UPDATE queue_jobs SET title = x'FF', needs_user_resume = 0 WHERE id = ?",
        [stopped.id],
    )?;
    assert!(q.snapshot().is_err());
    assert_eq!(q.interrupted_pending_count()?, 1);
    Ok(())
}

#[test]
fn q15_restart_requires_user_resume_preserves_checkpoints_and_user_pause() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (id_running, id_queued, id_user_paused, id_done) = {
        let q = Queue::open(dir.path())?;
        let j_run = q.enqueue(sample_job("p1", "Đang chạy", JobLane::Audio))?;
        let j_wait = q.enqueue(sample_job("p2", "Đang chờ", JobLane::Audio))?;
        let j_pause = q.enqueue(sample_job("p3", "Tạm dừng trước", JobLane::Audio))?;
        let j_done = q.enqueue(sample_job("p4", "Đã xong", JobLane::Export))?;

        assert!(q.pause(j_pause.id)?);
        let claimed = q.claim_next()?.unwrap();
        assert_eq!(claimed.id, j_run.id);
        assert!(q.report_progress(
            claimed.id,
            claimed.generation,
            ProgressUpdate {
                phase: "synthesize",
                completed_units: 15,
                total_units: 24,
                fraction: 0.625,
                message: "Đã xong 15/24 chương",
            },
        )?);
        assert!(q.record_checkpoint(
            claimed.id,
            claimed.generation,
            CheckpointInput {
                phase: "synthesize",
                chapter_id: 15,
                unit_id: "ch-15",
                input_hash: "sha256-15",
                artifact_ref: "cache/ch15.flac",
                detail_json: Some(r#"{"samples":48000}"#),
            },
        )?);
        // Re-recording the same verified local checkpoint is idempotent.
        assert!(q.record_checkpoint(
            claimed.id,
            claimed.generation,
            CheckpointInput {
                phase: "synthesize",
                chapter_id: 15,
                unit_id: "ch-15",
                input_hash: "sha256-15",
                artifact_ref: "cache/ch15-v2.flac",
                detail_json: None,
            },
        )?);

        // Complete j_done via parallel claim so we verify completed rows survive restart.
        let done_claim = q
            .claim_next_with(&ClaimPolicy::for_lane(JobLane::Export, 1, 2))?
            .unwrap();
        assert_eq!(done_claim.id, j_done.id);
        assert!(q.done(done_claim.id, done_claim.generation, None)?);

        // Drop Queue without pausing j_run or j_wait (simulated crash / power loss).
        (j_run.id, j_wait.id, j_pause.id, j_done.id)
    };

    // Restart: nothing may auto-claim.
    let q2 = Queue::open(dir.path())?;
    assert!(q2.claim_next()?.is_none());

    let snap = q2.snapshot()?;
    assert_eq!(snap.counts.running, 0);
    assert_eq!(snap.counts.queued, 0);
    assert_eq!(snap.counts.paused, 3);
    assert_eq!(snap.counts.completed, 1);
    assert_eq!(snap.counts.interrupted_pending, 2);
    assert_eq!(
        q2.interrupted_pending_count()?,
        snap.counts.interrupted_pending
    );
    assert!(snap.counts.has_recovery_prompt());
    assert_eq!(snap.recovery_pending_ids, vec![id_running, id_queued]);

    let r_run = q2.get(id_running)?.unwrap();
    assert_eq!(r_run.state, JobState::Paused);
    assert_eq!(r_run.pause_reason, Some(PauseReason::Interrupted));
    assert!(r_run.needs_user_resume);
    assert_eq!(r_run.completed_units, 15);
    assert_eq!(q2.checkpoints(id_running)?.len(), 1);
    assert_eq!(
        q2.latest_checkpoint(id_running)?.unwrap().artifact_ref,
        "cache/ch15-v2.flac"
    );

    let r_user_pause = q2.get(id_user_paused)?.unwrap();
    assert_eq!(r_user_pause.pause_reason, Some(PauseReason::UserPaused));
    assert!(!r_user_pause.needs_user_resume);
    assert_eq!(q2.get(id_done)?.unwrap().state, JobState::Completed);

    // Reopening again without user action must be idempotent (no generation churn).
    let gen_before = r_run.generation;
    drop(q2);
    let q3 = Queue::open(dir.path())?;
    assert_eq!(q3.get(id_running)?.unwrap().generation, gen_before);

    // Defer ("Để sau") clears prompt flags while keeping jobs safely paused.
    assert_eq!(q3.defer_interrupted()?, 2);
    let after_defer = q3.snapshot()?;
    assert_eq!(q3.interrupted_pending_count()?, 0);
    assert!(!after_defer.counts.has_recovery_prompt());
    assert_eq!(after_defer.counts.paused, 3);
    assert!(q3.claim_next()?.is_none());

    // Manual resume re-queues only the chosen job.
    assert!(q3.resume(id_running)?);
    let resumed = q3.claim_next()?.unwrap();
    assert_eq!(resumed.id, id_running);

    // Simulate a second crash and test batch resume_interrupted skips UserPaused.
    drop(q3);
    let q4 = Queue::open(dir.path())?;
    assert_eq!(q4.interrupted_pending_count()?, 1);
    let resumed_ids = q4.resume_interrupted()?;
    assert_eq!(q4.interrupted_pending_count()?, 0);
    assert_eq!(resumed_ids, vec![id_running]);
    assert_eq!(q4.get(id_user_paused)?.unwrap().state, JobState::Paused);
    assert_eq!(q4.get(id_queued)?.unwrap().state, JobState::Paused);
    Ok(())
}

#[test]
fn q39_uncertain_ai_blocks_auto_retry_across_restart_and_allows_explicit_decisions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (job_id, ckpt1_id) = {
        let q = Queue::open(dir.path())?;
        let job = q.enqueue(sample_job("ai-book", "Hải đăng cuối trời", JobLane::Ai))?;
        let running = q.claim_next()?.unwrap();

        let AiStepDecision::Proceed {
            checkpoint_id,
            attempt,
        } = q.begin_ai_step(
            running.id,
            running.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 17,
                unit_id: "batch-1",
                input_hash: "hash-ch17-b1",
                receipt_ref: "journal:1",
                detail_json: Some(r#"{"provider_ref":"api-translate"}"#),
            },
        )?
        else {
            panic!("expected Proceed");
        };
        assert_eq!(attempt, 1);

        // Cannot complete job while an AI step is in_flight.
        assert!(q.done(running.id, running.generation, None).is_err());

        // Duplicate begin_ai_step while in_flight is blocked!
        assert!(matches!(
            q.begin_ai_step(
                running.id,
                running.generation,
                AiStepInput {
                    phase: "translate",
                    chapter_id: 17,
                    unit_id: "batch-1",
                    input_hash: "hash-ch17-b1",
                    receipt_ref: "journal:2",
                    detail_json: None,
                },
            )?,
            AiStepDecision::BlockedUncertain(_)
        ));

        // Crash while HTTP request is in_flight!
        (job.id, checkpoint_id)
    };

    // After restart, checkpoint is Uncertain and job is NeedsAttention(AiUncertain).
    let q2 = Queue::open(dir.path())?;
    assert!(q2.claim_next()?.is_none());
    let snap = q2.snapshot()?;
    assert_eq!(snap.counts.uncertain_ai, 1);
    assert_eq!(snap.uncertain_ai_ids, vec![job_id]);
    assert!(snap.counts.has_recovery_prompt());

    let blocked = q2.get(job_id)?.unwrap();
    assert_eq!(blocked.state, JobState::NeedsAttention);
    assert_eq!(blocked.attention_kind, Some(AttentionKind::AiUncertain));
    assert!(
        blocked
            .attention_kind
            .unwrap()
            .requires_explicit_ai_confirmation()
    );

    // Normal resume and batch resume_interrupted MUST NOT auto-retry AiUncertain.
    assert!(q2.resume(job_id).is_err());
    assert!(q2.resume_interrupted()?.is_empty());

    // Wrong generation is rejected cleanly.
    assert!(!q2.resolve_ai_uncertain(
        job_id,
        blocked.generation - 1,
        AiUncertainDecision::ConfirmRetry,
    )?);

    // Explicit user ConfirmRetry authorizes ONE resend.
    assert!(q2.resolve_ai_uncertain(
        job_id,
        blocked.generation,
        AiUncertainDecision::ConfirmRetry,
    )?);
    let claimed = q2.claim_next()?.expect("re-claimed after confirmation");
    let AiStepDecision::Proceed {
        checkpoint_id: ckpt2_id,
        attempt: attempt2,
    } = q2.begin_ai_step(
        claimed.id,
        claimed.generation,
        AiStepInput {
            phase: "translate",
            chapter_id: 17,
            unit_id: "batch-1",
            input_hash: "hash-ch17-b1",
            receipt_ref: "journal:2",
            detail_json: None,
        },
    )?
    else {
        panic!("expected Proceed after ConfirmRetry");
    };
    assert_eq!(attempt2, 2);
    assert_ne!(ckpt2_id, ckpt1_id);

    let list = q2.checkpoints(job_id)?;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].state, CheckpointState::Superseded);
    assert_eq!(list[1].approved_from, Some(ckpt1_id));
    assert_eq!(list[1].state, CheckpointState::InFlight);

    // Finish step 2 as Done -> re-calling begin_ai_step returns AlreadyDone.
    assert!(q2.finish_ai_step(
        claimed.id,
        claimed.generation,
        ckpt2_id,
        AiStepOutcome::Done {
            receipt_ref: "journal:2",
            artifact_ref: "editions/vi/ch17.json",
            detail_json: Some(r#"{"tokens":1200}"#),
        },
    )?);
    assert!(matches!(
        q2.begin_ai_step(
            claimed.id,
            claimed.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 17,
                unit_id: "batch-1",
                input_hash: "hash-ch17-b1",
                receipt_ref: "journal:3",
                detail_json: None,
            },
        )?,
        AiStepDecision::AlreadyDone(ref rec) if rec.id == ckpt2_id
    ));
    assert!(q2.done(claimed.id, claimed.generation, None)?);
    // Deleting terminal job with approved_from self-reference must cascade cleanly.
    assert!(q2.delete_terminal(job_id)?);

    // Test UseExistingAndContinue and CancelJob branches + direct fail(AiUncertain).
    let j_skip = q2.enqueue(sample_job("ai-2", "Book Skip", JobLane::Ai))?;
    let r_skip = q2.claim_next()?.unwrap();
    let AiStepDecision::Proceed {
        checkpoint_id: c_skip,
        ..
    } = q2.begin_ai_step(
        r_skip.id,
        r_skip.generation,
        AiStepInput {
            phase: "translate",
            chapter_id: 1,
            unit_id: "u1",
            input_hash: "h1",
            receipt_ref: "",
            detail_json: None,
        },
    )?
    else {
        panic!("expected Proceed");
    };
    assert!(q2.finish_ai_step(
        r_skip.id,
        r_skip.generation,
        c_skip,
        AiStepOutcome::Uncertain {
            message: "Timeout after HTTP send",
        },
    )?);
    let att = q2.get(j_skip.id)?.unwrap();
    assert_eq!(att.state, JobState::NeedsAttention);
    assert_eq!(att.attention_kind, Some(AttentionKind::AiUncertain));
    assert!(q2.resolve_ai_uncertain(
        att.id,
        att.generation,
        AiUncertainDecision::UseExistingAndContinue,
    )?);
    let r_skip2 = q2.claim_next()?.unwrap();
    assert!(matches!(
        q2.begin_ai_step(
            r_skip2.id,
            r_skip2.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 1,
                unit_id: "u1",
                input_hash: "h1",
                receipt_ref: "",
                detail_json: None,
            },
        )?,
        AiStepDecision::AlreadyResolvedSkip(_)
    ));
    assert!(q2.done(r_skip2.id, r_skip2.generation, None)?);

    // Direct fail(AiUncertain) without checkpoints still blocks normal resume.
    let j_direct = q2.enqueue(sample_job("ai-3", "Direct Uncertain", JobLane::Ai))?;
    let r_direct = q2.claim_next()?.unwrap();
    assert!(q2.fail(
        r_direct.id,
        r_direct.generation,
        JobFailure::ai_uncertain("Unknown server reply"),
    )?);
    assert!(q2.resume(j_direct.id).is_err());
    let direct_state = q2.get(j_direct.id)?.unwrap();
    assert!(q2.resolve_ai_uncertain(
        direct_state.id,
        direct_state.generation,
        AiUncertainDecision::CancelJob,
    )?);
    assert_eq!(q2.get(j_direct.id)?.unwrap().state, JobState::Cancelled);
    Ok(())
}

#[test]
fn q39_unsent_retries_capped_at_three_mid_http_pause_and_local_repair() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;

    // 1. Definite pre-send error allows initial try + 3 reconnects (4 total), then stops.
    let job = q.enqueue(sample_job("ai-retry", "Reconnect Test", JobLane::Ai))?;
    let running = q.claim_next()?.unwrap();
    let step = AiStepInput {
        phase: "translate",
        chapter_id: 1,
        unit_id: "u1",
        input_hash: "h-unsent",
        receipt_ref: "",
        detail_json: None,
    };
    for expected_attempt in 1..=(MAX_UNSENT_RECONNECTS + 1) {
        let AiStepDecision::Proceed {
            checkpoint_id,
            attempt,
        } = q.begin_ai_step(running.id, running.generation, step)?
        else {
            panic!("expected Proceed on attempt {expected_attempt}");
        };
        assert_eq!(attempt, expected_attempt);
        assert!(q.finish_ai_step(
            running.id,
            running.generation,
            checkpoint_id,
            AiStepOutcome::UnsentError {
                message: "DNS lookup failed before connect",
            },
        )?);
    }
    assert!(matches!(
        q.begin_ai_step(running.id, running.generation, step)?,
        AiStepDecision::RetryLimitReached { attempts: 4, .. }
    ));

    // Rate limit 429 attention stores retry_after_secs and can be resumed normally.
    assert!(q.fail(
        running.id,
        running.generation,
        JobFailure::rate_limited("429 Too Many Requests", Some(60)),
    )?);
    let rl = q.get(job.id)?.unwrap();
    assert_eq!(rl.attention_kind, Some(AttentionKind::AiRateLimited));
    assert_eq!(rl.retry_after_secs, Some(60));
    assert!(q.resume(job.id)?);
    let r2 = q.claim_next()?.unwrap();

    // 2. D9 invalid JSON -> local repair marks checkpoint Done without issuing a new attempt.
    let step_json = AiStepInput {
        phase: "translate",
        chapter_id: 2,
        unit_id: "u1",
        input_hash: "h-json",
        receipt_ref: "raw-1",
        detail_json: None,
    };
    let AiStepDecision::Proceed {
        checkpoint_id: c_json,
        ..
    } = q.begin_ai_step(r2.id, r2.generation, step_json)?
    else {
        panic!("expected Proceed");
    };
    assert!(q.finish_ai_step(
        r2.id,
        r2.generation,
        c_json,
        AiStepOutcome::NeedsAttention {
            kind: AttentionKind::AiInvalidFormat,
            message: "Malformed JSON reply",
            retry_after_secs: None,
            detail_json: Some(r#"{"repairable":true}"#),
        },
    )?);
    assert_eq!(
        q.get(r2.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiInvalidFormat)
    );
    assert!(q.resume(r2.id)?);
    let r3 = q.claim_next()?.unwrap();
    assert!(q.finish_ai_step(
        r3.id,
        r3.generation,
        c_json,
        AiStepOutcome::Done {
            receipt_ref: "raw-1-repaired",
            artifact_ref: "ch2.json",
            detail_json: Some(r#"{"repaired_locally":true}"#),
        },
    )?);
    assert!(matches!(
        q.begin_ai_step(r3.id, r3.generation, step_json)?,
        AiStepDecision::AlreadyDone(ref rec) if rec.id == c_json
    ));

    // 3. Pause mid-HTTP preserves paid AI reply when finish_ai_step arrives after pause.
    let step_mid = AiStepInput {
        phase: "translate",
        chapter_id: 3,
        unit_id: "u1",
        input_hash: "h-mid",
        receipt_ref: "req-3",
        detail_json: None,
    };
    let AiStepDecision::Proceed {
        checkpoint_id: c_mid,
        ..
    } = q.begin_ai_step(r3.id, r3.generation, step_mid)?
    else {
        panic!("expected Proceed");
    };
    assert!(q.pause(r3.id)?);
    // Cannot resume while HTTP request is still in flight!
    assert!(q.resume(r3.id).is_err());
    // Paid response arrives for generation r3.generation and is safely recorded as Done!
    assert!(q.finish_ai_step(
        r3.id,
        r3.generation,
        c_mid,
        AiStepOutcome::Done {
            receipt_ref: "req-3",
            artifact_ref: "ch3.json",
            detail_json: None,
        },
    )?);
    assert_eq!(q.get(r3.id)?.unwrap().state, JobState::Paused);
    // Now resume succeeds and step 3 is already Done.
    assert!(q.resume(r3.id)?);
    let r4 = q.claim_next()?.unwrap();
    assert!(matches!(
        q.begin_ai_step(r4.id, r4.generation, step_mid)?,
        AiStepDecision::AlreadyDone(ref rec) if rec.id == c_mid
    ));
    assert!(q.done(r4.id, r4.generation, None)?);
    Ok(())
}

#[test]
fn q42_close_decision_and_pause_for_exit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;

    // Idle queue always exits immediately.
    assert_eq!(
        q.decide_close(ClosePreference::Ask)?,
        CloseDecision::ExitImmediately
    );
    assert_eq!(
        q.decide_close(ClosePreference::MinimizeToTray)?,
        CloseDecision::ExitImmediately
    );

    let j_run = q.enqueue(sample_job("p1", "Local TTS", JobLane::Audio))?;
    let j_ai = q.enqueue(sample_job("p2", "AI Translate", JobLane::Ai))?;
    let j_wait = q.enqueue(sample_job("p3", "Queued Book", JobLane::Audio))?;
    let j_user_pause = q.enqueue(sample_job("p4", "Already Paused", JobLane::Audio))?;
    assert!(q.pause(j_user_pause.id)?);

    let r1 = q.claim_next_with(&ClaimPolicy::parallel(2))?.unwrap();
    let r2 = q.claim_next_with(&ClaimPolicy::parallel(2))?.unwrap();
    assert_eq!((r1.id, r2.id), (j_run.id, j_ai.id));

    // Put j_ai into an in-flight AI step.
    assert!(matches!(
        q.begin_ai_step(
            r2.id,
            r2.generation,
            AiStepInput {
                phase: "translate",
                chapter_id: 1,
                unit_id: "b1",
                input_hash: "h1",
                receipt_ref: "",
                detail_json: None,
            },
        )?,
        AiStepDecision::Proceed { .. }
    ));

    assert_eq!(
        q.decide_close(ClosePreference::Ask)?,
        CloseDecision::PromptUser {
            running: 2,
            queued: 1,
        }
    );
    assert_eq!(
        q.decide_close(ClosePreference::MinimizeToTray)?,
        CloseDecision::MinimizeToTray
    );
    assert_eq!(
        q.decide_close(ClosePreference::PauseAndExit)?,
        CloseDecision::PauseAndExit
    );

    let report = q.pause_for_exit()?;
    assert_eq!(report.paused_running_ids, vec![j_run.id]);
    assert_eq!(report.paused_queued_ids, vec![j_wait.id]);
    assert_eq!(report.uncertain_ai_ids, vec![j_ai.id]);
    assert_eq!(q.interrupted_pending_count()?, 2);

    assert_eq!(
        q.get(j_run.id)?.unwrap().pause_reason,
        Some(PauseReason::AppExit)
    );
    assert_eq!(
        q.get(j_wait.id)?.unwrap().pause_reason,
        Some(PauseReason::AppExit)
    );
    assert_eq!(
        q.get(j_user_pause.id)?.unwrap().pause_reason,
        Some(PauseReason::UserPaused)
    );
    assert_eq!(
        q.get(j_ai.id)?.unwrap().attention_kind,
        Some(AttentionKind::AiUncertain)
    );
    assert_eq!(
        q.decide_close(ClosePreference::Ask)?,
        CloseDecision::ExitImmediately
    );
    Ok(())
}

#[test]
fn rejects_secrets_foreign_sqlite_db_and_stays_backup_readable() -> Result<()> {
    // Foreign non-empty SQLite file must be rejected without corruption.
    let foreign_dir = tempfile::tempdir()?;
    let foreign_db = foreign_dir.path().join(DB_FILE);
    {
        let db = Connection::open(&foreign_db)?;
        db.execute("CREATE TABLE other(x INTEGER)", [])?;
        db.execute("INSERT INTO other VALUES (42)", [])?;
    }
    assert!(Queue::open(foreign_dir.path()).is_err());

    let dir = tempfile::tempdir()?;
    let q = Queue::open(dir.path())?;

    // Reject secret fields and bearer tokens in JSON payloads.
    for bad in [
        "not json",
        r#"{"api_key":"sk-live-secret"}"#,
        r#"{"nested":{"Authorization":"raw-token"}}"#,
        r#"{"header":"Bearer sk-12345"}"#,
        r#"{"password":"hunter2"}"#,
    ] {
        let mut job = sample_job("p1", "Bad", JobLane::Ai);
        job.payload_json = bad.into();
        assert!(q.enqueue(job).is_err(), "should reject payload: {bad}");
    }

    let ok_job = q.enqueue(sample_job("p1", "Safe", JobLane::Audio))?;
    assert!(
        q.update_payload(ok_job.id, ok_job.generation, r#"{"secret_key":"leaked"}"#)
            .is_err()
    );
    let running = q.claim_next()?.unwrap();
    assert!(
        q.done(
            running.id,
            running.generation,
            Some(r#"{"api_key":"leak"}"#)
        )
        .is_err()
    );
    assert!(q.done(running.id, running.generation, Some(r#"{"ok":true}"#))?);

    // No WAL/SHM/journal sidecars remain at rest.
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = q.db_path().as_os_str().to_owned();
        sidecar.push(suffix);
        assert!(!std::path::Path::new(&sidecar).exists());
    }

    // Windows backup_workspace compatibility: read-only FILE_SHARE_READ open must succeed while Queue is live.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        for file in [
            q.db_path().to_path_buf(),
            dir.path().join("queue.session.lock"),
        ] {
            File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&file)?;
        }
    }
    Ok(())
}
