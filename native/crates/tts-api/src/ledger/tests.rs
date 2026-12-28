use super::{DB_FILE, LOCKS_DIR, Ledger, LedgerError, split};
use crate::Failure;
use rusqlite::{Connection, params};
use std::fs;
use tempfile::tempdir;

fn downcast_ledger_err(err: &anyhow::Error) -> &LedgerError {
    err.downcast_ref::<LedgerError>()
        .expect("expected typed LedgerError")
}

fn assert_uncertain_err(err: &anyhow::Error, job: &str, part: &str, attempt: i64) {
    assert_eq!(err.downcast_ref::<Failure>(), Some(&Failure::Uncertain));
    assert_eq!(
        downcast_ledger_err(err),
        &LedgerError::Uncertain {
            job: job.into(),
            part: part.into(),
            attempt,
        }
    );
}

struct MockDispatcher {
    sends: usize,
    outcomes: Vec<Result<&'static str, Failure>>,
}

impl MockDispatcher {
    fn new(outcomes: Vec<Result<&'static str, Failure>>) -> Self {
        Self { sends: 0, outcomes }
    }

    fn dispatch(&mut self, ledger: &mut Ledger, job: &str, part: &str) -> anyhow::Result<bool> {
        let attempt = ledger.begin(job, part)?;
        let idx = self.sends;
        self.sends += 1;
        match self.outcomes.get(idx).cloned().unwrap_or(Ok("sha-default")) {
            Ok(sha) => {
                ledger.complete(attempt, sha)?;
                Ok(true)
            }
            Err(failure) => {
                ledger.failed(attempt, &failure)?;
                Ok(false)
            }
        }
    }
}

#[test]
fn crash_reconciles_pending_to_uncertain_and_isolates_jobs() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let a1 = {
        let mut ledger = Ledger::open(dir.path())?;
        assert!(dir.path().join(DB_FILE).is_file());
        ledger.begin("job-1", "ch1:p0")?
        // Dropped without complete/failed to simulate process crash mid-send.
    };

    let mut reopened = Ledger::open(dir.path())?;
    assert_eq!(reopened.uncertain("job-1")?, Some(a1));

    let same_part_err = reopened.begin("job-1", "ch1:p0").unwrap_err();
    assert_uncertain_err(&same_part_err, "job-1", "ch1:p0", a1);

    let next_part_err = reopened.begin("job-1", "ch1:p1").unwrap_err();
    assert_uncertain_err(&next_part_err, "job-1", "ch1:p0", a1);

    // An independent job must not be blocked by job-1.
    let b1 = reopened.begin("job-2", "ch1:p0")?;
    reopened.complete(b1, "sha-job2-part0")?;
    assert_eq!(reopened.uncertain("job-2")?, None);
    Ok(())
}

#[test]
fn hard_crash_with_orphaned_lock_file_reconciles_and_cleans_lock() -> anyhow::Result<()> {
    let dir = tempdir()?;
    {
        let _init = Ledger::open(dir.path())?;
    }

    let stale_session = "p999999-s77-1700000000000";
    let stale_lock = dir
        .path()
        .join(LOCKS_DIR)
        .join(format!("{stale_session}.lock"));
    fs::write(&stale_lock, b"")?;

    let orphaned_id: i64 = {
        let db = Connection::open(dir.path().join(DB_FILE))?;
        db.execute(
            "INSERT INTO tts_attempts(
                 job, part, attempt_no, state, owner_session, created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, 1, 'pending', ?3, 1, 1)",
            params!["job-hard-crash", "ch1:p0", stale_session],
        )?;
        db.last_insert_rowid()
    };

    let mut recovered = Ledger::open(dir.path())?;
    assert_eq!(recovered.uncertain("job-hard-crash")?, Some(orphaned_id));
    assert!(!stale_lock.exists());

    let err = recovered.begin("job-hard-crash", "ch1:p0").unwrap_err();
    assert_uncertain_err(&err, "job-hard-crash", "ch1:p0", orphaned_id);
    Ok(())
}

#[test]
fn mock_uncertain_send_enforces_single_use_ui_approval() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut mock = MockDispatcher::new(vec![
        Err(Failure::Uncertain),
        Err(Failure::Uncertain),
        Ok("sha256-part-verified"),
    ]);

    {
        let mut ledger = Ledger::open(dir.path())?;
        assert!(!mock.dispatch(&mut ledger, "job-t12", "ch1:p0")?);
        assert_eq!(mock.sends, 1);
    }

    // Restart: uncertain persists and prevents implicit resend ("Continue" / "Defer").
    let mut ledger = Ledger::open(dir.path())?;
    let a1 = ledger.uncertain("job-t12")?.expect("a1 uncertain");
    let blocked = mock.dispatch(&mut ledger, "job-t12", "ch1:p0").unwrap_err();
    assert_uncertain_err(&blocked, "job-t12", "ch1:p0", a1);
    assert_eq!(mock.sends, 1);

    // Double-click approval only grants one resend token.
    ledger.approve("job-t12", a1)?;
    let dup = ledger.approve("job-t12", a1).unwrap_err();
    assert_eq!(
        downcast_ledger_err(&dup),
        &LedgerError::StaleApproval {
            job: "job-t12".into(),
            attempt: a1,
        }
    );
    assert_eq!(ledger.uncertain("job-t12")?, None);

    // Second send consumes a1's approval and fails uncertain again.
    assert!(!mock.dispatch(&mut ledger, "job-t12", "ch1:p0")?);
    assert_eq!(mock.sends, 2);
    let a2 = ledger.uncertain("job-t12")?.expect("a2 uncertain");
    assert!(a2 > a1);

    // Without a fresh approval for a2, resend is blocked and old a1 approval is stale.
    let blocked2 = mock.dispatch(&mut ledger, "job-t12", "ch1:p0").unwrap_err();
    assert_uncertain_err(&blocked2, "job-t12", "ch1:p0", a2);
    assert_eq!(mock.sends, 2);

    let stale_a1 = ledger.approve("job-t12", a1).unwrap_err();
    assert_eq!(
        downcast_ledger_err(&stale_a1),
        &LedgerError::StaleApproval {
            job: "job-t12".into(),
            attempt: a1,
        }
    );

    // Fresh approval for a2 allows one final send that completes.
    ledger.approve("job-t12", a2)?;
    assert!(mock.dispatch(&mut ledger, "job-t12", "ch1:p0")?);
    assert_eq!(mock.sends, 3);
    assert_eq!(ledger.uncertain("job-t12")?, None);
    Ok(())
}

#[test]
fn active_job_rejects_ui_approval_until_inactive_or_crashed() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut worker = Ledger::open(dir.path())?;
    let mut ui = Ledger::open(dir.path())?;

    let a1 = worker.begin("job-active", "part-1")?;
    let a2 = worker.begin("job-active", "part-2")?;

    // Live pending attempts are not treated as uncertain by a concurrent UI handle.
    assert_eq!(ui.uncertain("job-active")?, None);
    let active_err = ui.approve("job-active", a1).unwrap_err();
    assert_eq!(
        downcast_ledger_err(&active_err),
        &LedgerError::JobActive {
            job: "job-active".into(),
            pending_attempt: a1,
        }
    );

    // Even after part-1 turns uncertain, part-2 keeps job-active running so approval is blocked.
    worker.failed(a1, &Failure::Uncertain)?;
    assert_eq!(ui.uncertain("job-active")?, Some(a1));
    let still_active = ui.approve("job-active", a1).unwrap_err();
    assert_eq!(
        downcast_ledger_err(&still_active),
        &LedgerError::JobActive {
            job: "job-active".into(),
            pending_attempt: a2,
        }
    );

    // Settling part-2 makes the job inactive and permits UI approval of a1.
    worker.complete(a2, "sha-part-2")?;
    ui.approve("job-active", a1)?;
    assert_eq!(ui.uncertain("job-active")?, None);

    // Worker starts retry a3 and crashes while ui remains open.
    let a3 = worker.begin("job-active", "part-1")?;
    assert_eq!(ui.uncertain("job-active")?, None);
    drop(worker);

    assert_eq!(ui.uncertain("job-active")?, Some(a3));
    ui.approve("job-active", a3)?;
    assert_eq!(ui.uncertain("job-active")?, None);
    Ok(())
}

#[test]
fn stale_and_cross_scope_approvals_are_rejected() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let (a1, a2) = {
        let mut worker = Ledger::open(dir.path())?;
        let p1 = worker.begin("job-multi", "part-1")?;
        let p2 = worker.begin("job-multi", "part-2")?;
        (p1, p2)
    };

    let mut ledger = Ledger::open(dir.path())?;
    assert_eq!(ledger.uncertain("job-multi")?, Some(a1));

    // Wrong job, non-existent, zero, and negative attempt IDs fail as StaleApproval.
    for (job, id) in [
        ("other-job", a1),
        ("job-multi", 0),
        ("job-multi", -5),
        ("job-multi", 99_999),
    ] {
        let err = ledger.approve(job, id).unwrap_err();
        assert_eq!(
            downcast_ledger_err(&err),
            &LedgerError::StaleApproval {
                job: job.into(),
                attempt: id,
            }
        );
    }

    // Approving part-1 (a1) does not unblock part-2 (a2).
    ledger.approve("job-multi", a1)?;
    assert_eq!(ledger.uncertain("job-multi")?, Some(a2));

    let blocked_p2 = ledger.begin("job-multi", "part-2").unwrap_err();
    assert_uncertain_err(&blocked_p2, "job-multi", "part-2", a2);
    let blocked_p1 = ledger.begin("job-multi", "part-1").unwrap_err();
    assert_uncertain_err(&blocked_p1, "job-multi", "part-2", a2);

    // Once a2 is also approved, both parts consume their own approvals cleanly.
    ledger.approve("job-multi", a2)?;
    assert_eq!(ledger.uncertain("job-multi")?, None);
    let a3 = ledger.begin("job-multi", "part-1")?;
    let a4 = ledger.begin("job-multi", "part-2")?;
    ledger.complete(a3, "sha-p1")?;
    ledger.complete(a4, "sha-p2")?;

    // Approving a completed attempt is rejected.
    let err = ledger.approve("job-multi", a3).unwrap_err();
    assert_eq!(
        downcast_ledger_err(&err),
        &LedgerError::StaleApproval {
            job: "job-multi".into(),
            attempt: a3,
        }
    );
    Ok(())
}

#[test]
fn failure_classification_and_external_cache_resynthesis() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut ledger = Ledger::open(dir.path())?;

    let definite_failures = [
        Failure::Unsent,
        Failure::RateLimited(15),
        Failure::Quota,
        Failure::Unauthorized,
        Failure::MissingVoice,
        Failure::MissingModel,
        Failure::TooLong,
        Failure::Unsupported,
    ];
    for failure in &definite_failures {
        let id = ledger.begin("job-def", "part-1")?;
        ledger.failed(id, failure)?;
        assert_eq!(ledger.uncertain("job-def")?, None);
        let stale = ledger.approve("job-def", id).unwrap_err();
        assert_eq!(
            downcast_ledger_err(&stale),
            &LedgerError::StaleApproval {
                job: "job-def".into(),
                attempt: id,
            }
        );
    }

    for ambiguous in [
        Failure::Uncertain,
        Failure::InvalidAudio,
        Failure::Cancelled,
    ] {
        let id = ledger.begin("job-amb", "part-1")?;
        ledger.failed(id, &ambiguous)?;
        assert_eq!(ledger.uncertain("job-amb")?, Some(id));
        let err = ledger.begin("job-amb", "part-1").unwrap_err();
        assert_uncertain_err(&err, "job-amb", "part-1", id);
        ledger.approve("job-amb", id)?;
    }

    // Complete and then allow a fresh attempt if external cache later misses/evicts.
    let done_id = ledger.begin("job-amb", "part-1")?;
    ledger.complete(done_id, "sha-first")?;
    let resynth_id = ledger.begin("job-amb", "part-1")?;
    assert!(resynth_id > done_id);
    ledger.complete(resynth_id, "sha-second")?;
    Ok(())
}

#[test]
fn guards_ownership_inputs_and_shared_tts_sqlite3() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let db_path = dir.path().join(DB_FILE);
    {
        let db = Connection::open(&db_path)?;
        db.execute_batch(
            "CREATE TABLE tts_connections(id TEXT PRIMARY KEY, label TEXT NOT NULL);
             INSERT INTO tts_connections(id, label) VALUES ('conn-1', 'Mock');",
        )?;
    }

    let mut h1 = Ledger::open(dir.path())?;
    let mut h2 = Ledger::open(dir.path())?;

    // Existing sibling tables in tts.sqlite3 remain intact.
    {
        let db = Connection::open(&db_path)?;
        let label: String = db.query_row(
            "SELECT label FROM tts_connections WHERE id = 'conn-1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(label, "Mock");
    }

    // Invalid identifiers are rejected.
    for bad in ["", "   ", " job", "job ", "job\n1", "job\0"] {
        assert!(matches!(
            downcast_ledger_err(&h1.begin(bad, "part-1").unwrap_err()),
            LedgerError::InvalidInput("job")
        ));
        assert!(matches!(
            downcast_ledger_err(&h1.begin("job-1", bad).unwrap_err()),
            LedgerError::InvalidInput("part")
        ));
        assert!(matches!(
            downcast_ledger_err(&h1.uncertain(bad).unwrap_err()),
            LedgerError::InvalidInput("job")
        ));
        assert!(matches!(
            downcast_ledger_err(&h1.approve(bad, 1).unwrap_err()),
            LedgerError::InvalidInput("job")
        ));
    }

    let a1 = h1.begin("job-guard", "part-1")?;

    // Duplicate pending on same (job, part) is rejected.
    assert_eq!(
        downcast_ledger_err(&h1.begin("job-guard", "part-1").unwrap_err()),
        &LedgerError::AlreadyPending {
            job: "job-guard".into(),
            part: "part-1".into(),
            attempt: a1,
        }
    );
    assert_eq!(
        downcast_ledger_err(&h2.begin("job-guard", "part-1").unwrap_err()),
        &LedgerError::AlreadyPending {
            job: "job-guard".into(),
            part: "part-1".into(),
            attempt: a1,
        }
    );

    // Another live handle cannot settle h1's pending attempt.
    assert_eq!(
        downcast_ledger_err(&h2.complete(a1, "sha-wrong-owner").unwrap_err()),
        &LedgerError::InvalidAttempt { attempt: a1 }
    );
    assert_eq!(
        downcast_ledger_err(&h2.failed(a1, &Failure::Unsent).unwrap_err()),
        &LedgerError::InvalidAttempt { attempt: a1 }
    );

    // Invalid sha256 rejected without settling.
    assert!(matches!(
        downcast_ledger_err(&h1.complete(a1, "").unwrap_err()),
        LedgerError::InvalidInput("sha256")
    ));
    assert!(matches!(
        downcast_ledger_err(&h1.complete(a1, "bad\nsha").unwrap_err()),
        LedgerError::InvalidInput("sha256")
    ));

    // Owner settles once; double settlement fails.
    h1.complete(a1, "sha-valid")?;
    assert_eq!(
        downcast_ledger_err(&h1.complete(a1, "sha-again").unwrap_err()),
        &LedgerError::InvalidAttempt { attempt: a1 }
    );
    assert_eq!(
        downcast_ledger_err(&h1.failed(a1, &Failure::Uncertain).unwrap_err()),
        &LedgerError::InvalidAttempt { attempt: a1 }
    );
    assert_eq!(
        downcast_ledger_err(&h1.complete(0, "sha-zero").unwrap_err()),
        &LedgerError::InvalidAttempt { attempt: 0 }
    );
    Ok(())
}

#[test]
fn split_is_lossless_utf8_and_never_splits_words() {
    assert_eq!(split("", 10), Ok(Vec::new()));
    assert_eq!(split("", 0), Err(Failure::TooLong));
    assert_eq!(split("a", 0), Err(Failure::TooLong));
    assert_eq!(split("hello", 5), Ok(vec!["hello".to_owned()]));

    // Exact word-width budget never splits words and preserves spaces losslessly.
    let exact = split("hello world", 5).expect("split at space");
    assert_eq!(exact, vec!["hello", " ", "world"]);
    assert_eq!(exact.concat(), "hello world");

    let with_space = split("hello world", 6).expect("split after space");
    assert_eq!(with_space, vec!["hello ", "world"]);
    assert_eq!(with_space.concat(), "hello world");

    // Single oversized word fails cleanly before sending.
    assert_eq!(split("supercalifragilistic", 8), Err(Failure::TooLong));
    assert_eq!(split("ok supercalifragilistic", 8), Err(Failure::TooLong));

    // Paragraph, line, sentence, and decimal protection.
    let sample = "Para one.\n\nShe said \"Hi!\" Then pi is 3.14159.\nEnd.";
    let parts = split(sample, 24).expect("structured split");
    assert_eq!(parts.concat(), sample);
    assert!(parts.iter().all(|c| !c.is_empty() && c.len() <= 24));
    assert!(parts.iter().any(|c| c.contains("3.14159")));
    assert!(parts.iter().any(|c| c.contains("\"Hi!\"")));

    let decimal = split("pi is 3.14159 and more", 10).expect("decimal intact");
    assert_eq!(decimal, vec!["pi is ", "3.14159 ", "and more"]);
    assert_eq!(decimal.concat(), "pi is 3.14159 and more");

    // CRLF is never split between '\r' and '\n'.
    let crlf = split("hello\r\nworld", 6).expect("crlf split");
    assert_eq!(crlf, vec!["hello", "\r\n", "world"]);
    assert_eq!(crlf.concat(), "hello\r\nworld");

    // Vietnamese NFD combining marks are never detached from their base character.
    let nfd = "tie\u{0302}\u{0301}ng Vie\u{0302}\u{0323}t";
    assert_eq!(split(nfd, 8), Err(Failure::TooLong));
    let nfd_parts = split(nfd, 9).expect("nfd split");
    assert_eq!(
        nfd_parts,
        vec!["tie\u{0302}\u{0301}ng", " Vie\u{0302}\u{0323}t"]
    );
    assert_eq!(nfd_parts.concat(), nfd);
    assert!(nfd_parts.iter().all(|c| c.len() <= 9));

    let comb = "a\u{0301} b";
    assert_eq!(split(comb, 2), Err(Failure::TooLong));
    assert_eq!(
        split(comb, 3),
        Ok(vec!["a\u{0301}".to_owned(), " b".to_owned()])
    );

    // Japanese CJK sentences and clauses split cleanly without spaces.
    let ja = "「吾輩は猫である。」名前はまだ無い。";
    let ja_parts = split(ja, 30).expect("ja sentence split");
    assert_eq!(ja_parts, vec!["「吾輩は猫である。」", "名前はまだ無い。"]);
    assert_eq!(ja_parts.concat(), ja);

    let ja_clause = "吾輩は猫である、名前はまだ無い";
    let ja_clause_parts = split(ja_clause, 24).expect("ja clause split");
    assert_eq!(ja_clause_parts, vec!["吾輩は猫である、", "名前はまだ無い"]);
    assert_eq!(ja_clause_parts.concat(), ja_clause);

    // Emoji ZWJ and flag regional-indicator clusters stay intact.
    let zwj = "👩\u{200D}🚀 hi";
    assert_eq!(split(zwj, 7), Err(Failure::TooLong));
    let zwj_parts = split(zwj, 11).expect("zwj split");
    assert_eq!(zwj_parts, vec!["👩\u{200D}🚀", " hi"]);
    assert_eq!(zwj_parts.concat(), zwj);

    let flag = "🇻🇳 hi";
    assert_eq!(split(flag, 5), Err(Failure::TooLong));
    let flag_parts = split(flag, 8).expect("flag split");
    assert_eq!(flag_parts, vec!["🇻🇳", " hi"]);
    assert_eq!(flag_parts.concat(), flag);
}
