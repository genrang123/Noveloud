//! Version management for Lighthouse fixtures and newly created Native projects.
mod append;
mod archive;
mod files;

pub use append::{BOOK_EXTENSIONS, BookAppendOptions, DraftChapter};
pub use archive::ExportScope;

use anyhow::{Context, Result, ensure};
use files::{
    create_directory, database_path, directory, metadata, open_file, relative_string, sha256,
    single_link, sync_directory,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const TITLE: &str = "The Coastal Lighthouse";
const MARKER: &str = "lighthouse-v1";
const FIRST_CHAPTER: &str = "At low tide, Nora found a green bottle wedged between two rocks. Nora unfolded the letter. Just one line. “Light the beacon tonight.” Across the bay, the old lighthouse stood dark and silent.";
const DB: &str = "project.db";
const CATALOG: &str = "catalog.sqlite3";
const QUICK_EXPORT_PREFIX: &str = concat!("quick_", "export_sha256");

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    pub number: i64,
    pub created: String,
    pub active: bool,
    pub main: bool,
}

/// A successful operation and its pre-change SQLite backup, if it changed anything.
#[derive(Debug)]
pub struct Mutation<T> {
    pub value: T,
    pub backup: Option<PathBuf>,
}

impl<T> Mutation<T> {
    fn unchanged(value: T) -> Self {
        Self {
            value,
            backup: None,
        }
    }

    fn changed(value: T, backup: PathBuf) -> Self {
        Self {
            value,
            backup: Some(backup),
        }
    }
}

/// A handle to a demo library. Each operation acquires and releases Python's project lock.
/// Mutation callers pass the project run displayed by the UI to reject stale requests.
#[derive(Clone, Debug)]
pub struct DemoVersions {
    library: PathBuf,
    native: Option<(PathBuf, String)>,
}

struct Session {
    root: PathBuf,
    native_id: Option<String>,
    catalog: Connection,
    _lock: File,
}

impl DemoVersions {
    pub fn open(library: &Path) -> Result<Self> {
        let demo = Self {
            library: std::path::absolute(library)?,
            native: None,
        };
        demo.session(false)?;
        Ok(demo)
    }

    pub fn open_native(workspace: &Path, project: &Path, id: &str) -> Result<Self> {
        let library = workspace.join("Books");
        ensure!(
            workspace.is_absolute()
                && project.parent() == Some(library.as_path())
                && id.starts_with("novel_")
                && id.len() == 38,
            "Not a Native workspace project"
        );
        let result = Self {
            library,
            native: Some((project.to_owned(), id.to_owned())),
        };
        result.session(false)?;
        Ok(result)
    }
    fn session(&self, write: bool) -> Result<Session> {
        let root = self
            .native
            .as_ref()
            .map(|(path, _)| path.clone())
            .unwrap_or_else(|| self.library.join("lighthouse"));
        let native_id = self.native.as_ref().map(|(_, id)| id.as_str());
        let runs = root.join(".project-runs");
        let seed = output(&root, if native_id.is_some() { 1 } else { 2 });
        directory(&runs)?;
        for folder in seed.ancestors() {
            directory(folder)?;
        }
        if self.native.is_none() {
            let expected = open_file(&self.library.join("expected.json"))?;
            let snapshot: serde_json::Value = serde_json::from_reader(expected.take(32_768))?;
            ensure!(
                snapshot["source"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<String>()
                        == FIRST_CHAPTER
                }),
                "Not a generated Lighthouse demo fixture"
            );
        }
        let lock_path = root.join(".project.lock");
        single_link(&lock_path)?;
        let mut options = File::options();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(3);
        }
        let lock = options.open(lock_path)?;
        lock.try_lock().context("Project busy")?;
        // Use checkpointed, immutable fixture fingerprints for admission. This prevents
        // SQLite recovery or sidecar creation before the fixture has been identified.
        if native_id.is_none() {
            inspect_seed(&seed.join(DB), false, |db| validate_project(db, true, None))?;
        }
        let (native_title, migrated) = inspect_seed(&root.join(DB), native_id.is_some(), |db| {
            validate_project(db, false, native_id)?;
            if native_id.is_some() {
                Ok((
                    Some(setting(db, "project_title")?.context("Missing Native project title")?),
                    setting(db, "native_workspace")?.as_deref() == Some("web-copy-v1"),
                ))
            } else {
                Ok((None, false))
            }
        })?;
        let catalog_path = runs.join(CATALOG);
        inspect_seed(&catalog_path, true, |db| {
            check_catalog(db, native_title.as_deref(), migrated)
        })?;
        ensure!(
            metadata(&root.join(".volume-delete"))?.is_none(),
            "Interrupted Python volume operation; inspect .volume-delete first"
        );
        let catalog = open_database(&catalog_path, write)?;
        check_catalog(&catalog, native_title.as_deref(), migrated)?;
        if write {
            enable_wal(&catalog)?;
        }
        Ok(Session {
            root,
            catalog,
            _lock: lock,
            native_id: native_id.map(str::to_owned),
        })
    }

    pub fn project_runs(&self) -> Result<Vec<Run>> {
        project_runs(&self.session(false)?.catalog)
    }

    pub fn create_project_run(&self, expected_project_run: i64) -> Result<Mutation<i64>> {
        let mut session = self.session(true)?;
        let source = session.active_database(expected_project_run, false, false)?;
        let backup = session.backup(expected_project_run, &source)?;
        let root = &session.root;
        let runs_dir = root.join(".project-runs");
        let tx = session
            .catalog
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let highest: i64 =
            tx.query_row("SELECT highest FROM allocation WHERE id=1", [], |row| {
                row.get(0)
            })?;
        let mut number = next_number(highest)?;
        let dest = loop {
            let dest = output(root, number);
            if metadata(&dest)?.is_none() {
                break dest;
            }
            number = next_number(number)?;
        };
        let stage = tempfile::Builder::new()
            .prefix(".creating-native-")
            .tempdir_in(&runs_dir)?;
        let stage_db = stage.path().join(DB);
        snapshot_database(&source, &stage_db)?;
        {
            let mut db = open_database(&stage_db, true)?;
            sources_only(
                &mut db,
                root,
                &output(root, expected_project_run),
                stage.path(),
                &dest,
            )?;
            check_integrity(&db)?;
            validate_project(&db, true, session.native_id.as_deref())?;
        }
        File::options().write(true).open(&stage_db)?.sync_all()?;
        sync_directory(stage.path())?;
        tx.execute("UPDATE allocation SET highest=? WHERE id=1", [number])?;
        tx.execute("UPDATE runs SET active=0 WHERE active=1", [])?;
        tx.execute(
            "INSERT INTO runs(number,active,main) VALUES (?,1,0)",
            [number],
        )?;
        ensure!(
            metadata(&dest)?.is_none(),
            "Project run directory already exists"
        );
        fs::rename(stage.path(), &dest)?;
        sync_directory(&runs_dir)?;
        // On interruption an unregistered directory stays intact. Allocation skips it
        // on retry, and neither Python nor Rust can select it through the catalog.
        tx.commit()?;
        Ok(Mutation::changed(number, backup))
    }

    pub fn switch_project_run(
        &self,
        expected_project_run: i64,
        number: i64,
    ) -> Result<Mutation<()>> {
        self.set_project_flag(expected_project_run, number, Flag::Active)
    }

    pub fn set_main_project_run(
        &self,
        expected_project_run: i64,
        number: i64,
    ) -> Result<Mutation<()>> {
        self.set_project_flag(expected_project_run, number, Flag::Main)
    }

    fn set_project_flag(&self, expected: i64, number: i64, flag: Flag) -> Result<Mutation<()>> {
        let mut session = self.session(true)?;
        let active = session.active_database(expected, false, false)?;
        let target = require_run(&project_runs(&session.catalog)?, number, "Project")?;
        if flag.get(&target) {
            return Ok(Mutation::unchanged(()));
        }
        if target.number != expected {
            project_database(
                &session.root,
                target.number,
                false,
                false,
                session.native_id.as_deref(),
            )?;
        }
        let backup = session.backup(expected, &active)?;
        let tx = session
            .catalog
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let column = flag.column();
        tx.execute(&format!("UPDATE runs SET {column}=0 WHERE {column}=1"), [])?;
        tx.execute(
            &format!("UPDATE runs SET {column}=1 WHERE number=?"),
            [number],
        )?;
        tx.commit()?;
        Ok(Mutation::changed((), backup))
    }

    pub fn volume_runs(&self, expected_project_run: i64, volume: i64) -> Result<Vec<Run>> {
        let session = self.session(false)?;
        let db = session.active_database(expected_project_run, false, false)?;
        volume_runs(&db, volume)
    }

    pub fn create_volume_run(
        &self,
        expected_project_run: i64,
        volume: i64,
    ) -> Result<Mutation<i64>> {
        let session = self.session(true)?;
        let mut db = session.active_database(expected_project_run, true, false)?;
        let runs = volume_runs(&db, volume)?;
        let mut highest = runs.last().context("Volume does not exist")?.number;
        if db.table_exists(None, "retired_run_numbers")? {
            let retired = db
                .query_row(
                    "SELECT highest FROM retired_run_numbers WHERE volume_id=?",
                    [volume],
                    |row| row.get(0),
                )
                .optional()?;
            highest = highest.max(retired.unwrap_or(0));
        }
        let number = next_number(highest)?;
        let backup = session.backup(expected_project_run, &db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO volume_runs(volume_id,number) VALUES (?,?)",
            (volume, number),
        )?;
        tx.execute("INSERT INTO chapters(volume_id,run_number,title,text,included)
            SELECT volume_id,?,title,text,included FROM active_chapters WHERE volume_id=? ORDER BY id", (number, volume))?;
        select_volume_run(&tx, volume, number)?;
        check_integrity(&tx)?;
        tx.commit()?;
        Ok(Mutation::changed(number, backup))
    }

    pub fn switch_volume_run(
        &self,
        expected_project_run: i64,
        volume: i64,
        number: i64,
    ) -> Result<Mutation<()>> {
        self.set_volume_flag(expected_project_run, volume, number, Flag::Active)
    }

    pub fn set_main_volume_run(
        &self,
        expected_project_run: i64,
        volume: i64,
        number: i64,
    ) -> Result<Mutation<()>> {
        self.set_volume_flag(expected_project_run, volume, number, Flag::Main)
    }

    fn set_volume_flag(
        &self,
        expected: i64,
        volume: i64,
        number: i64,
        flag: Flag,
    ) -> Result<Mutation<()>> {
        let session = self.session(true)?;
        let mut db = session.active_database(expected, true, false)?;
        let target = require_run(&volume_runs(&db, volume)?, number, "Volume")?;
        if flag.get(&target) {
            return Ok(Mutation::unchanged(()));
        }
        let backup = session.backup(expected, &db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match flag {
            Flag::Active => select_volume_run(&tx, volume, number)?,
            Flag::Main => {
                tx.execute(
                    "UPDATE volume_runs SET main=0 WHERE volume_id=? AND main=1",
                    [volume],
                )?;
                tx.execute(
                    "UPDATE volume_runs SET main=1 WHERE volume_id=? AND number=?",
                    (volume, number),
                )?;
            }
        }
        check_integrity(&tx)?;
        tx.commit()?;
        Ok(Mutation::changed((), backup))
    }
}

impl Session {
    fn active_database(
        &self,
        expected: i64,
        write: bool,
        allow_pending: bool,
    ) -> Result<Connection> {
        let active: i64 =
            self.catalog
                .query_row("SELECT number FROM runs WHERE active=1", [], |row| {
                    row.get(0)
                })?;
        ensure!(
            active == expected,
            "Project run changed: expected {expected}, active {active}"
        );
        project_database(
            &self.root,
            active,
            write,
            allow_pending,
            self.native_id.as_deref(),
        )
    }

    fn backup(&self, run: i64, db: &Connection) -> Result<PathBuf> {
        let parent = self.root.join(".native-version-backups");
        create_directory(&parent)?;
        let stage = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&parent)?;
        snapshot_database(&self.catalog, &stage.path().join(CATALOG))?;
        snapshot_database(db, &stage.path().join(DB))?;
        sync_directory(stage.path())?;
        let token = stage
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid backup path")?
            .trim_start_matches(".staging-");
        let dest = parent.join(format!("run-{run:06}-{token}"));
        ensure!(
            metadata(&dest)?.is_none(),
            "Backup directory already exists"
        );
        fs::rename(stage.path(), &dest)?;
        sync_directory(&parent)?;
        Ok(dest)
    }
}

#[derive(Clone, Copy)]
enum Flag {
    Active,
    Main,
}

impl Flag {
    fn column(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Main => "main",
        }
    }

    fn get(self, run: &Run) -> bool {
        match self {
            Self::Active => run.active,
            Self::Main => run.main,
        }
    }
}

fn output(root: &Path, number: i64) -> PathBuf {
    if number == 1 {
        root.to_owned()
    } else {
        root.join(".project-runs").join(format!("run-{number:06}"))
    }
}

fn next_number(highest: i64) -> Result<i64> {
    ensure!(highest > 0, "Invalid run allocation");
    highest.checked_add(1).context("Run number exhausted")
}

/// Admission only. The marked crash fixture uses the checkpointed seed for identity,
/// then reads actual committed WAL pages through the normal SQLite connection.
fn inspect_seed<T>(
    path: &Path,
    require_checkpoint: bool,
    query: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    database_path(path)?;
    let _guard = open_file(path)?;
    if require_checkpoint {
        for suffix in ["-wal", "-journal"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            ensure!(
                !metadata(Path::new(&name))?.is_some_and(|m| m.len() != 0),
                "Close the writer and checkpoint the project first"
            );
        }
    }
    let mut uri = url::Url::from_file_path(path)
        .map_err(|_| anyhow::anyhow!("Invalid fixture database path"))?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    query(&db)
}

fn open_database(path: &Path, write: bool) -> Result<Connection> {
    database_path(path)?;
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
    if write {
        db.execute_batch("PRAGMA synchronous=FULL;")?;
    }
    Ok(db)
}

fn project_database(
    root: &Path,
    run: i64,
    write: bool,
    allow_pending: bool,
    native_id: Option<&str>,
) -> Result<Connection> {
    let output = output(root, run);
    if !allow_pending {
        ensure!(
            metadata(&output.join(append::STAGE))?.is_none(),
            "Interrupted volume append; run recover-appends first"
        );
    }
    let path = output.join(DB);
    // Check fixture identity before a regular SQLite connection can recover
    // a journal or create WAL sidecars, including when selecting a target.
    inspect_seed(&path, native_id.is_some(), |db| {
        validate_project(db, run != 1, native_id)
    })?;
    let db = open_database(&path, write)?;
    validate_project(&db, run != 1, native_id)?;
    let busy = if native_id.is_some()
        && setting(&db, "native_workspace")?.as_deref() == Some("web-copy-v1")
    {
        include_str!("../../importer/src/web-copy-busy.sql")
    } else {
        "SELECT 1 FROM studio_job UNION ALL SELECT 1 FROM chapter_runs WHERE state='running'"
    };
    ensure!(
        !db.prepare(busy)?.exists([])?,
        "Project has an active Studio job or running chapter"
    );
    if write {
        enable_wal(&db)?;
    }
    Ok(db)
}

fn enable_wal(db: &Connection) -> Result<()> {
    let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    ensure!(mode == "wal", "Could not enable WAL");
    Ok(())
}

fn validate_project(db: &Connection, require_marker: bool, native_id: Option<&str>) -> Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    ensure!(version == 12, "Only schema v12 fixtures are supported");
    let marker = setting(db, "native_demo")?;
    if let Some(id) = native_id {
        ensure!(
            marker.is_none()
                && matches!(
                    setting(db, "native_workspace")?.as_deref(),
                    Some("analysis-v1" | "import-v1" | "web-copy-v1")
                )
                && setting(db, "novel_id")?.as_deref() == Some(id),
            "Native project identity changed"
        );
        return Ok(());
    }
    ensure!(
        marker.as_deref() == Some(MARKER) || (!require_marker && marker.is_none()),
        "Not a Lighthouse demo database"
    );
    ensure!(
        db.prepare("SELECT 1 FROM chapters WHERE volume_id=1 AND text=?")?
            .exists([FIRST_CHAPTER])?,
        "Lighthouse demo chapter is missing"
    );
    Ok(())
}

fn setting(db: &Connection, name: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM settings WHERE name=?", [name], |row| {
            row.get(0)
        })
        .optional()?)
}

fn check_catalog(db: &Connection, native_title: Option<&str>, migrated: bool) -> Result<()> {
    let title: String = db.query_row(
        "SELECT value FROM metadata WHERE name='project_title'",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        title == native_title.unwrap_or(TITLE),
        "Unexpected project catalog"
    );
    let runs = project_runs(db)?;
    ensure!(
        migrated
            || (runs.iter().any(|run| run.number == 1)
                && (native_title.is_some() || runs.iter().any(|run| run.number == 2))),
        "Lighthouse seed runs are missing"
    );
    let highest: i64 = db.query_row("SELECT highest FROM allocation WHERE id=1", [], |row| {
        row.get(0)
    })?;
    ensure!(
        highest >= runs.last().context("Empty catalog")?.number,
        "Invalid project allocation"
    );
    Ok(())
}

fn run_rows(row: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    // rusqlite's bool conversion treats any nonzero integer as true.
    let flag = |index: usize| match row.get::<_, i64>(index)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(rusqlite::Error::IntegralValueOutOfRange(index, other)),
    };
    Ok(Run {
        number: row.get(0)?,
        created: row.get(1)?,
        active: flag(2)?,
        main: flag(3)?,
    })
}

fn project_runs(db: &Connection) -> Result<Vec<Run>> {
    let mut stmt = db.prepare("SELECT number,created,active,main FROM runs ORDER BY number")?;
    checked_runs(stmt.query_map([], run_rows)?)
}

fn volume_runs(db: &Connection, volume: i64) -> Result<Vec<Run>> {
    let mut stmt = db.prepare(
        "SELECT number,created,active,main FROM volume_runs WHERE volume_id=? ORDER BY number",
    )?;
    checked_runs(stmt.query_map([volume], run_rows)?)
}

fn checked_runs(rows: impl Iterator<Item = rusqlite::Result<Run>>) -> Result<Vec<Run>> {
    let runs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(!runs.is_empty(), "No runs found");
    ensure!(
        runs[0].number > 0
            && runs.windows(2).all(|pair| pair[0].number < pair[1].number)
            && runs.iter().filter(|r| r.active).count() == 1
            && runs.iter().filter(|r| r.main).count() == 1,
        "Invalid run markers"
    );
    Ok(runs)
}

fn require_run(runs: &[Run], number: i64, kind: &str) -> Result<Run> {
    runs.iter()
        .find(|run| run.number == number)
        .cloned()
        .with_context(|| format!("{kind} run {number} does not exist"))
}

fn select_volume_run(tx: &Transaction<'_>, volume: i64, number: i64) -> Result<()> {
    // Python can remove these tracked text exports. Keep the fixture and receipt
    // untouched until that file transaction is supported here.
    ensure!(!tx.prepare("SELECT 1 FROM settings WHERE name GLOB 'series_export_sha256*' OR (? = 1 AND name GLOB (? || '*'))")?.exists((volume, QUICK_EXPORT_PREFIX))?, "Tracked text exports require the Python volume switch");
    tx.execute(
        "UPDATE volume_runs SET active=0 WHERE volume_id=? AND active=1",
        [volume],
    )?;
    tx.execute(
        "UPDATE volume_runs SET active=1 WHERE volume_id=? AND number=?",
        (volume, number),
    )?;
    tx.execute(
        "DELETE FROM settings WHERE name=?",
        [format!("volume_summary:{volume}")],
    )?;
    tx.execute_batch(
        "CREATE TEMP VIEW IF NOT EXISTS reactivation_translations AS
        SELECT s.chapter, t.language FROM spans s JOIN translations t ON t.span=s.id
        WHERE t.stale=1 AND t.edited IS NULL;",
    )?;
    // Probe the target chapters first. Without a span, neither update can match
    // and executing them would still scan translations from other runs.
    let has_spans = tx
        .prepare(
            "SELECT 1 FROM chapters c CROSS JOIN spans s ON s.chapter=c.id
             WHERE c.volume_id=? AND c.run_number=? LIMIT 1",
        )?
        .exists((volume, number))?;
    for sql in [
        "UPDATE chapter_runs SET state='pending'
        WHERE chapter IN (SELECT id FROM chapters WHERE volume_id=? AND run_number=?)
        AND kind='translate' AND state='done' AND (chapter,version) IN
            (SELECT chapter,language FROM reactivation_translations)",
        "UPDATE audio SET current=0
        WHERE chapter IN (SELECT id FROM chapters WHERE volume_id=? AND run_number=?)
        AND current=1 AND (chapter,version) IN (SELECT chapter,language FROM reactivation_translations)",
    ] {
        // Still reject incompatible schemas when the run has no spans.
        let mut statement = tx.prepare(sql)?;
        if has_spans {
            statement.execute((volume, number))?;
        }
    }
    Ok(())
}

fn check_integrity(db: &Connection) -> Result<()> {
    let status: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(status == "ok", "SQLite integrity check failed: {status}");
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "SQLite foreign key check failed"
    );
    Ok(())
}

fn snapshot_database(source: &Connection, destination: &Path) -> Result<()> {
    let mut copy = Connection::open(destination)?;
    copy.execute_batch("PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")?;
    ensure!(
        matches!(Backup::new(source, &mut copy)?.step(-1)?, StepResult::Done),
        "SQLite backup incomplete"
    );
    copy.execute_batch("PRAGMA journal_mode=DELETE;")?;
    check_integrity(&copy)?;
    copy.close().map_err(|(_, error)| error)?;
    File::options().write(true).open(destination)?.sync_all()?;
    Ok(())
}

fn sources_only(
    db: &mut Connection,
    root: &Path,
    old_output: &Path,
    stage: &Path,
    dest: &Path,
) -> Result<()> {
    db.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = db.transaction()?;
    let tables = tx
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for name in tables {
        if ![
            "settings",
            "consent",
            "volumes",
            "volume_runs",
            "chapters",
            "sqlite_sequence",
        ]
        .contains(&name.as_str())
        {
            tx.execute(
                &format!("DELETE FROM \"{}\"", name.replace('"', "\"\"")),
                [],
            )?;
        }
    }
    tx.execute_batch(
        "DELETE FROM chapters WHERE id NOT IN (SELECT id FROM active_chapters);
        DELETE FROM volume_runs;
        INSERT INTO volume_runs(volume_id,number,active,main) SELECT id,1,1,1 FROM volumes;
        UPDATE chapters SET run_number=1;
        DELETE FROM settings WHERE name GLOB 'approved:*' OR name GLOB 'analysis_background:*'
            OR name GLOB 'volume_summary:*' OR name GLOB 'registry_legacy_*'
            OR name GLOB 'omni_voice_design:*' OR name GLOB 'voice_work:*'
            OR name GLOB 'quick_voice_approved*' OR name GLOB 'audio_export:*'
            OR name GLOB 'chapter_audio_receipt:*' OR name GLOB 'native_cast_role:*' OR name GLOB 'native_merged_*'
            OR name GLOB 'native_chapter_pov:*' OR name GLOB 'native_emotion:*' OR name GLOB 'native_continuation:*'
            OR name GLOB 'series_export_sha256*' OR name='quick_address_reviewed';",
    )?;
    tx.execute(
        "DELETE FROM settings WHERE name GLOB (? || '*')",
        [QUICK_EXPORT_PREFIX],
    )?;
    let native = setting(&tx, "native_workspace")?.is_some();
    if native {
        tx.execute_batch("DELETE FROM consent; DELETE FROM settings WHERE name='native_production'; UPDATE settings SET value='import-v1' WHERE name='native_workspace' AND value<>'web-copy-v1';")?;
    } else {
        tx.execute("INSERT INTO settings(name,value) VALUES ('native_demo',?) ON CONFLICT(name) DO UPDATE SET value=excluded.value", [MARKER])?;
    }
    let sources = tx
        .prepare("SELECT id,source_path,source_sha256 FROM volumes ORDER BY id")?
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let stage_source = stage.join("source");
    fs::create_dir(&stage_source)?;
    directory(&old_output.join("source"))?;
    for (volume, relative, digest) in sources {
        let mut filename = append::source_filename(volume);
        if native {
            let ext = Path::new(&relative)
                .extension()
                .and_then(|s| s.to_str())
                .context("Missing source extension")?;
            ensure!(
                append::is_supported_source_extension(ext),
                "Unsupported source type"
            );
            filename = append::source_filename_with_ext(volume, ext);
        }
        let original = old_output.join("source").join(&filename);
        ensure!(
            relative == relative_string(root, &original)?,
            "Invalid volume source path: {relative}"
        );
        let mut input = open_file(&original)?;
        let staged_copy = stage_source.join(&filename);
        let mut copy = File::create_new(&staged_copy)?;
        std::io::copy(&mut input, &mut copy)?;
        copy.sync_all()?;
        drop(copy);
        ensure!(
            sha256(open_file(&staged_copy)?)? == digest,
            "Volume {volume} source digest changed"
        );
        tx.execute(
            "UPDATE volumes SET source_path=? WHERE id=?",
            (
                relative_string(root, &dest.join("source").join(filename))?,
                volume,
            ),
        )?;
    }
    if native {
        for name in ["cover.jpg", "cover.png"] {
            let path = old_output.join("source").join(name);
            if metadata(&path)?.is_some() {
                let mut input = open_file(&path)?;
                let mut target = File::create_new(stage_source.join(name))?;
                std::io::copy(&mut input, &mut target)?;
                target.sync_all()?;
            }
        }
    }
    sync_directory(&stage_source)?;
    tx.commit()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}
