use reader_history::History;
use rusqlite::Connection;
use std::{fs, path::PathBuf};

#[test]
fn wal_requires_snapshot_before_sqlite_can_touch_shared_memory() {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/history-tests");
    fs::create_dir_all(&target).unwrap();
    let temp = tempfile::tempdir_in(target).unwrap();
    let path = temp.path().join("token-usage.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE totals(id INTEGER PRIMARY KEY,input,output,missing);INSERT INTO totals VALUES(1,12,4,0);").unwrap();
    let inventory = || {
        let mut entries = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    fs::read(path).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    };
    let before = inventory();
    assert!(History::open_read_only(&path, "live").is_err());
    assert_eq!(before, inventory());
    drop(db);
}
