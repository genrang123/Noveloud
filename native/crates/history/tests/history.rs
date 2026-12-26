use reader_history::{Attempt, History, Run, SyntheticHistory};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, path::PathBuf};

fn scratch() -> tempfile::TempDir {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/history-tests");
    fs::create_dir_all(&target).unwrap();
    tempfile::tempdir_in(target).unwrap()
}
fn run(job: &str, day: u32) -> Run {
    let mut r = Run::new(
        job,
        "translate",
        "continue",
        format!("2026-02-{day:02}T00:00:00Z"),
        "live",
    );
    r.production_id = Some("p".into());
    r.project_title = Some("Synthetic lighthouse".into());
    r
}

#[test]
fn continuation_metering_duration_and_read_only_reopen() {
    let temp = scratch();
    let mut w = SyntheticHistory::create(&temp.path().join("library")).unwrap();
    for (i, status) in ["paused", "uncertain", "completed"].into_iter().enumerate() {
        let job = format!("j{i}");
        let r = run(&job, i as u32 + 1);
        w.start_run(&r).unwrap();
        w.begin_phase(&job, "translate", &r.started_at).unwrap();
        let mut a = Attempt::new("script_translation", Some(12), Some(4));
        a.job_id = Some(job.clone());
        a.phase = Some("translate".into());
        a.cached_tokens = Some(2);
        a.reasoning_tokens = Some(1);
        a.timings = Some(json!({"total":12.5}));
        a.payload_sizes = Some(json!({"segments":31}));
        w.record(&a).unwrap();
        if i == 1 {
            a.input = None;
            a.output = None;
            a.cached_tokens = None;
            a.reasoning_tokens = None;
            a.status = Some("uncertain".into());
            w.record(&a).unwrap();
            a.sent = false;
            w.record(&a).unwrap();
        }
        w.finish_run(&job, status, &format!("2026-02-{:02}T00:00:01Z", i + 1))
            .unwrap();
    }
    for mode in ["probe", "single"] {
        let mut r = run(mode, 4);
        r.production_id = None;
        r.mode = mode.into();
        w.start_run(&r).unwrap();
        w.finish_run(mode, "completed", "2026-02-04T00:00:01Z")
            .unwrap();
    }
    let path = w.path().to_path_buf();
    drop(w);
    let before = fs::read(&path).unwrap();
    let h = History::open_read_only(&path, "live").unwrap();
    let page = h.list_runs(1, 1, true).unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["runs"][0]["production_id"], "p");
    let detail = h.run_detail("p", true).unwrap().unwrap();
    assert_eq!(page["runs"][0], detail["run"]);
    for obj in [&detail["run"], &detail["phases"][0]] {
        for (k, v) in [
            ("requests", 4),
            ("unsent", 1),
            ("missing", 1),
            ("incoming", 36),
            ("outgoing", 12),
            ("total", 48),
            ("cached_tokens", 6),
            ("reasoning_tokens", 3),
            ("duration_ms", 3000),
        ] {
            assert_eq!(obj[k], v, "{k}");
        }
    }
    assert_eq!(detail["attempts"].as_array().unwrap().len(), 5);
    assert_eq!(detail["jobs"][1]["status"], "uncertain");
    assert_eq!(detail["attempts"][0]["duration_ms"], 12.5);
    assert_eq!(detail["attempts"][2]["total"], serde_json::Value::Null);
    assert_eq!(
        h.totals().unwrap(),
        json!({"incoming":36,"outgoing":12,"missing":1})
    );
    assert!(h.run_detail("probe", true).unwrap().is_none());
    assert_eq!(h.list_runs(0, 10, false).unwrap()["total"], 5);
    assert!(h.list_runs(0, 201, false).is_err());
    drop(h);
    assert_eq!(before, fs::read(&path).unwrap());
}

#[test]
fn production_pages_match_full_detail_with_legacy_nulls_and_tied_timestamps() {
    let temp = scratch();
    let path = temp.path().join("old.db");
    Connection::open(&path).unwrap().execute_batch(
        "CREATE TABLE usage_runs(job_id TEXT PRIMARY KEY,production_id TEXT,mode TEXT,phase TEXT,status TEXT,started_at TEXT,session_id TEXT);
         INSERT INTO usage_runs VALUES ('a','p','continue','translate','running','2026-01-01','old'),
                                      ('b','p','continue','translate','running','2026-01-02','old');
         CREATE TABLE attempts(kind TEXT,job_id TEXT,recorded_at TEXT,started_at TEXT,input INTEGER,output INTEGER,status TEXT,timings TEXT);
         INSERT INTO attempts VALUES ('last','a','2026-01-03',NULL,4,1,'failed',NULL),
                                     ('first','b','2026-01-04','2026-01-01',3,1,'ok',NULL),
                                     ('second','b','2026-01-01',NULL,NULL,1,NULL,'{\"total\":12.5}'),
                                     ('third','a','2026-01-02',NULL,2,1,'invalid',NULL);",
    ).unwrap();
    let h = History::open_read_only(&path, "live").unwrap();
    let full = h.run_detail("p", true).unwrap().unwrap();
    assert!(full.get("attempt_count").is_none());
    assert_eq!(full["attempts"][1]["kind"], "second");
    assert_eq!(full["attempts"][1]["sent"], true);
    for failures in [false, true] {
        let rows: Vec<_> = full["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| !failures || row["status"] != "ok")
            .collect();
        for (offset, limit) in [(0, 0), (0, 1), (1, 2), (2, 10), (usize::MAX, 10)] {
            let page = h
                .production_page("p", failures, offset, limit)
                .unwrap()
                .unwrap();
            let mut expected = full.clone();
            expected["attempt_count"] = json!(rows.len());
            expected["attempts"] = json!(rows.iter().skip(offset).take(limit).collect::<Vec<_>>());
            assert_eq!(page, expected);
        }
    }
    assert!(h.production_page("unknown", false, 0, 1).unwrap().is_none());
}

#[test]
fn production_pages_still_reject_corrupt_skipped_attempts() {
    let temp = scratch();
    let mut writer = SyntheticHistory::create(&temp.path().join("library")).unwrap();
    writer.start_run(&run("a", 1)).unwrap();
    let path = writer.path().to_owned();
    drop(writer);
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "INSERT INTO attempts(kind,job_id,status) VALUES ('first','a','failed'),('last','a','ok');",
    )
    .unwrap();
    for bad in ["timings='{'", "payload_sizes='[1,]'", "request_id=x'FF'"] {
        db.execute_batch(&format!(
            "UPDATE attempts SET timings=NULL,payload_sizes=NULL,request_id=NULL;
             UPDATE attempts SET {bad} WHERE kind='last';"
        ))
        .unwrap();
        let h = History::open_read_only(&path, "live").unwrap();
        assert!(h.run_detail("p", true).is_err(), "{bad}");
        assert!(h.production_page("p", false, 0, 1).is_err());
        assert!(h.production_page("p", true, 0, 10).is_err());
    }
}

#[test]
fn missing_database_is_empty_without_creating_file() {
    let temp = scratch();
    let path = temp.path().join("absent/token-usage.db");
    let h = History::open_read_only(&path, "live").unwrap();
    assert_eq!(
        h.list_runs(0, 50, true).unwrap(),
        json!({"runs":[],"total":0,"unassigned":0})
    );
    assert!(h.run_detail("none", false).unwrap().is_none());
    assert_eq!(h.usage_rows().unwrap(), json!([]));
    assert!(!path.exists());
}

#[test]
fn python_old_schema_unclassified_and_null_sent_are_preserved() {
    let temp = scratch();
    let path = temp.path().join("old.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE totals(id INTEGER PRIMARY KEY,input INTEGER NOT NULL,output INTEGER NOT NULL,missing INTEGER NOT NULL);
        INSERT INTO totals VALUES(1,100,30,3);
        CREATE TABLE attempts(kind TEXT NOT NULL,recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,input INTEGER,output INTEGER);
        INSERT INTO attempts(kind,input,output) VALUES ('old',20,4),('old',NULL,2);
        CREATE TABLE usage_runs(job_id TEXT PRIMARY KEY,mode TEXT,phase TEXT,status TEXT,started_at TEXT,session_id TEXT);
        INSERT INTO usage_runs VALUES('legacy-job','continue','analyze','running','2026-01-01T00:00:00Z','old');").unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    let h = History::open_read_only(&path, "live").unwrap();
    assert_eq!(
        h.usage_rows().unwrap(),
        json!([
        {"kind":"legacy","requests":null,"incoming":80,"outgoing":24,"missing":2},
        {"kind":"old","requests":2,"incoming":20,"outgoing":6,"missing":1}])
    );
    let page = h.list_runs(0, 10, true).unwrap();
    assert_eq!(page["unassigned"], 2);
    assert_eq!(page["runs"][0]["production_id"], "legacy-job");
    assert_eq!(page["runs"][0]["status"], "interrupted");
    drop(h);
    assert_eq!(before, fs::read(&path).unwrap());
}

#[test]
fn phase_interruption_and_rejection_do_not_change_paid_totals() {
    let temp = scratch();
    let mut w = SyntheticHistory::create(&temp.path().join("library")).unwrap();
    w.start_run(&run("job", 1)).unwrap();
    w.begin_phase("job", "translate", "2026-02-01T00:00:00Z")
        .unwrap();
    let mut a = Attempt::new("translation", Some(10), Some(4));
    a.job_id = Some("job".into());
    a.phase = Some("translate".into());
    a.request_id = Some("r".into());
    a.status = Some("ok".into());
    w.record(&a).unwrap();
    w.reject("job", "r").unwrap();
    let live = w
        .reader("live")
        .unwrap()
        .run_detail("job", false)
        .unwrap()
        .unwrap();
    assert_eq!(live["run"]["status"], "running");
    let stale = w
        .reader("other")
        .unwrap()
        .run_detail("job", false)
        .unwrap()
        .unwrap();
    assert_eq!(stale["run"]["status"], "interrupted");
    assert_eq!(stale["phases"][0]["status"], "interrupted");
    assert_eq!(stale["attempts"][0]["status"], "invalid");
    assert_eq!(stale["run"]["total"], 14);
    assert_eq!(stale["run"]["cached_tokens"], serde_json::Value::Null);
    assert!(SyntheticHistory::create(temp.path()).is_err());
    assert!(w.record(&Attempt::new("legacy", Some(1), Some(1))).is_err());
    assert!(w.record(&Attempt::new("bad", Some(-1), None)).is_err());
}

#[test]
fn failed_totals_update_rolls_back_attempt_and_does_not_authorize_retry() {
    let temp = scratch();
    let mut w = SyntheticHistory::create(&temp.path().join("library")).unwrap();
    // Controlled failure in the isolated synthetic database only.
    let db = Connection::open(w.path()).unwrap();
    db.execute_batch("CREATE TRIGGER fail_totals BEFORE INSERT ON totals BEGIN SELECT RAISE(ABORT,'simulated full disk'); END;").unwrap();
    assert!(w.record(&Attempt::new("script", Some(1), Some(2))).is_err());
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM attempts", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(w.reader("live").unwrap().totals().unwrap()["incoming"], 0);
}
