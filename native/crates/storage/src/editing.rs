//! Editable projects are marked fixtures or newly analyzed Native books in the private workspace.
use super::{active_run, check_path, held_file, read_db, setting};
use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension,
    backup::{Backup, StepResult},
    params,
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

mod continuation;
#[cfg(test)]
mod full_disk;
pub use continuation::VerifiedLine;
mod transfer;
pub use transfer::DirectionEdits;
pub use transfer::TranslationEdits;
mod direction;
pub use direction::{AddressScope, AddressTerms, Direction, DirectionDraft};
mod directory;
pub use directory::{Directory, Profile, ProfileDraft};

pub(super) const DEMO: &str = "lighthouse-v1";

#[derive(Debug, Clone)]
pub struct Sentence {
    pub(super) output: PathBuf,
    pub(super) run: i64,
    pub(super) language: String,
    pub(super) chapter: i64,
    pub(super) span: i64,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) source: String,
    pub(super) generated: Option<String>,
    pub(super) edited: Option<String>,
    pub(super) stale: bool,
}

impl Sentence {
    pub fn generated(&self) -> Option<&str> {
        self.generated.as_deref().filter(|s| !s.trim().is_empty())
    }
}

#[derive(Debug)]
pub enum Change {
    Save(String),
    Keep,
    Generated,
}

pub struct Demo {
    native_id: Option<String>,
    root: PathBuf,
    output: PathBuf,
}

pub(super) fn native_edition(db: &Connection, language: &str) -> Result<bool> {
    native_edition_with_hint(db, language, None)
}

// Limit the spans before the join so a dense untranslated chapter costs at most
// eight translation lookups on the v12 (span, language) primary key.
const CHAPTER_TRANSLATION: &str = "SELECT 1 FROM
    (SELECT id FROM spans WHERE chapter=?2 LIMIT 8) s
    CROSS JOIN translations t ON t.span=s.id AND t.language=?1 LIMIT 1";

pub(super) fn native_edition_with_hint(
    db: &Connection,
    language: &str,
    chapter: Option<i64>,
) -> Result<bool> {
    if setting(db, "native_workspace")?.as_deref() == Some("web-copy-v1") {
        if language == "original" {
            return Ok(false);
        }
        if let Some(chapter) = chapter
            && db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 12
            && db
                .prepare(CHAPTER_TRANSLATION)?
                .exists(params![language, chapter])?
        {
            return Ok(true);
        }
        // Any translation in the book enables edits, even in an unfilled chapter.
        return Ok(db
            .prepare("SELECT 1 FROM translations WHERE language=? LIMIT 1")?
            .exists([language])?);
    }
    Ok(language != "original"
        && setting(db, "native_workspace")?.as_deref() == Some("analysis-v1")
        && setting(db, "target_language")?.as_deref() == Some(language)
        && setting(db, "source_language")?.is_some_and(|s| s.split('-').next() != Some(language)))
}
fn validate(db: &Connection) -> Result<()> {
    ensure!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 12
            && ((setting(db, "native_demo")?.as_deref() == Some(DEMO)
                && setting(db, "source_language")?.as_deref() == Some("en"))
                || matches!(
                    setting(db, "native_workspace")?.as_deref(),
                    Some("analysis-v1" | "web-copy-v1")
                )),
        "Not an editable project"
    );
    if setting(db, "native_workspace")?.as_deref() == Some("web-copy-v1") {
        ensure!(
            setting(db, "native_demo")?.is_none()
                && !db
                    .prepare(include_str!("../../importer/src/web-copy-busy.sql"))?
                    .exists([])?,
            "Unfinished job in migrated book"
        );
        return Ok(());
    }
    // Refuse projects with active jobs, attached exports or inconsistent source languages.
    let unsupported = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM studio_job) OR EXISTS(
         SELECT 1 FROM settings WHERE name GLOB 'audio_export:*' OR
         (name GLOB 'volume_source_language:*' AND value IS NOT (SELECT value FROM settings WHERE name='source_language')))",
        [], |r| r.get::<_, bool>(0))?;
    ensure!(
        !unsupported,
        "Project contains a job, export or language override"
    );
    Ok(())
}

fn check_database(db: &Connection) -> Result<()> {
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
        "SQLite integrity check failed"
    );
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "Foreign key check failed"
    );
    Ok(())
}

fn copy_database(source: &Connection, destination: &Path) -> Result<()> {
    let mut copy = Connection::open(destination)?;
    copy.execute_batch("PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")?;
    ensure!(
        matches!(Backup::new(source, &mut copy)?.step(-1)?, StepResult::Done),
        "Incomplete SQLite backup"
    );
    copy.execute_batch("PRAGMA journal_mode=DELETE;")?;
    check_database(&copy)?;
    validate(&copy)?;
    copy.close().map_err(|(_, e)| e)?;
    File::options().write(true).open(destination)?.sync_all()?;
    Ok(())
}

/// Restore to a new, standalone folder only. Never replace a working database.
pub fn restore_demo(snapshot: &Path, destination: &Path) -> Result<()> {
    let destination = std::path::absolute(destination)?;
    let snapshot = std::path::absolute(snapshot)?;
    let parent = destination.parent().context("Missing parent")?;
    for path in parent.ancestors() {
        check_path(path)?;
    }
    ensure!(
        !destination.try_exists()?,
        "Restore destination already exists"
    );
    let staging = tempfile::tempdir_in(parent)?;
    // A crashed writer may have left committed pages in the WAL. Never run
    // recovery on the source or reuse a crashed process's shared memory file.
    let scratch = tempfile::tempdir_in(parent)?;
    let clone = scratch.path().join("project.db");
    let mut source = held_file(&snapshot)?;
    for suffix in ["", "-wal", "-journal"] {
        let mut name = snapshot.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        let mut sidecar;
        let input = if suffix.is_empty() {
            &mut source
        } else {
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    sidecar = held_file(&path)?;
                    &mut sidecar
                }
            }
        };
        let mut out = File::create_new(scratch.path().join(format!("project.db{suffix}")))?;
        std::io::copy(input, &mut out)?;
    }
    let db = Connection::open_with_flags(clone, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    validate(&db)?;
    copy_database(&db, &staging.path().join("project.db"))?;
    fs::rename(staging.path(), &destination)?;
    Ok(())
}

fn check_single_link(path: &Path) -> Result<()> {
    check_path(path)?;
    ensure!(path.is_file(), "Expected an existing regular file");
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let file = File::open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is borrowed from an open File, and info is writable
        // for the duration of this synchronous Windows call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(info.nNumberOfLinks == 1, "Multiple hard links");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(path.metadata()?.nlink() == 1, "Multiple hard links");
    }
    Ok(())
}

impl super::Book {
    pub fn is_demo_target(&self, library: &Path) -> bool {
        self.run == 2
            && std::path::absolute(library)
                .is_ok_and(|p| self.output == p.join("lighthouse/.project-runs/run-000002"))
    }
}

impl Demo {
    pub fn open(library: &Path) -> Result<Self> {
        let root = std::path::absolute(library)?.join("lighthouse");
        let output = root.join(".project-runs/run-000002");
        let demo = Self {
            root,
            output,
            native_id: None,
        };
        demo.check_paths()?;
        ensure!(active_run(&demo.root)?.0 == 2, "Project version changed");
        read_db(&demo.output.join("project.db"), |db| {
            ensure!(
                setting(db, "native_demo")?.as_deref() == Some(DEMO),
                "Not a demo"
            );
            validate(db)
        })?;
        Ok(demo)
    }

    /// Only direct descendants of this application's Books directory are eligible.
    pub fn native_writer(workspace: &Path, book: &super::Book, language: &str) -> Result<Writer> {
        let root = book.project_root()?.to_owned();
        ensure!(
            book.can_direct(workspace) && workspace.is_absolute(),
            "Read-only library"
        );
        let mut editor = Self {
            output: book.output.clone(),
            root,
            native_id: None,
        };
        editor.check_paths()?;
        book.validate_active()?;
        let id = read_db(&editor.output.join("project.db"), |db| {
            ensure!(native_edition(db, language)?, "Read-only edition");
            validate(db)?;
            setting(db, "novel_id")?
                .filter(|s| !s.is_empty())
                .context("Missing novel identity")
        })?;
        editor.native_id = Some(id);
        Ok(editor.writer())
    }

    fn check_paths(&self) -> Result<()> {
        for path in self.output.ancestors() {
            check_path(path)?;
        }
        for path in [
            self.root.join(".project.lock"),
            self.output.join("project.db"),
        ] {
            check_single_link(&path)?;
        }
        for name in ["project.db-wal", "project.db-shm", "project.db-journal"] {
            let path = self.output.join(name);
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
                Ok(_) => check_single_link(&path)?,
            }
        }
        Ok(())
    }

    pub fn lock(&self) -> Result<File> {
        self.check_paths()?;
        let path = self.root.join(".project.lock");
        let mut opts = File::options();
        opts.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(3); // share read/write but prevent replacement
        }
        let file = opts.open(path)?;
        // Windows LockFileEx covers Python's msvcrt.locking(offset=0, length=1).
        file.try_lock().context("Project busy")?;
        Ok(file)
    }

    fn backup(&self, db: &Connection) -> Result<PathBuf> {
        let folder = self.root.join(".native-backups");
        if !folder.try_exists()? {
            fs::create_dir(&folder)?;
        }
        check_path(&folder)?;
        let staging = tempfile::Builder::new()
            .prefix(&format!("run-{:06}-", active_run(&self.root)?.0))
            .suffix(".tmp")
            .tempfile_in(&folder)?
            .into_temp_path();
        copy_database(db, &staging)?;
        let path = staging.with_extension("sqlite3");
        staging.persist_noclobber(&path)?;
        Ok(path)
    }

    fn apply(&self, sentence: &Sentence, change: Change) -> Result<Option<PathBuf>> {
        let _lock = self.lock()?;
        ensure!(
            sentence.output == self.output && active_run(&self.root)?.0 == sentence.run,
            "Project version changed"
        );
        let path = self.output.join("project.db");
        let validate_identity = |db: &Connection| -> Result<()> {
            validate(db)?;
            if let Some(id) = &self.native_id {
                if setting(db, "native_workspace")?.as_deref() == Some("web-copy-v1") {
                    let code:String=db.query_row("SELECT coalesce(s.value,g.value,'') FROM active_chapters c LEFT JOIN settings s ON s.name='volume_source_language:'||c.volume_id LEFT JOIN settings g ON g.name='source_language' WHERE c.id=?",[sentence.chapter],|r|r.get(0))?;
                    ensure!(
                        code.split('-').next() != Some(&sentence.language),
                        "Read-only original"
                    );
                }
                ensure!(
                    native_edition(db, &sentence.language)?
                        && setting(db, "novel_id")?.as_ref() == Some(id),
                    "Project version changed"
                );
            } else {
                ensure!(
                    setting(db, "native_demo")?.as_deref() == Some(DEMO)
                        && sentence.language == "vi",
                    "Project version changed"
                );
            }
            Ok(())
        };
        self.write(&path, validate_identity, |tx| {
            self.apply_sentence(tx, sentence, change)
        })
    }

    // Caller holds the project lock. Validate once before opening writable and
    // again inside the transaction that supplies the pre-edit backup.
    fn write<T>(
        &self,
        path: &Path,
        validate_identity: impl Fn(&Connection) -> Result<()>,
        apply: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        read_db(path, &validate_identity)?;
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        ensure!(mode == "wal", "WAL unavailable");
        // Pin the same read snapshot for the revision check and backup. A racing
        // external commit makes the upgrade to a writer fail with BUSY_SNAPSHOT.
        let tx = db.transaction()?;
        validate_identity(&tx)?;
        let result = apply(&tx)?;
        if setting(&tx, "native_workspace")?.as_deref() == Some("web-copy-v1") && tx.changes() > 0 {
            // Preserve old exported files and receipts without advertising a new export.
            tx.execute("UPDATE settings SET value=json_set(value,'$.stale',json('true')) WHERE name GLOB 'audio_export:*' AND json_valid(value)",[])?;
        }
        check_database(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    fn apply_sentence(
        &self,
        tx: &Connection,
        s: &Sentence,
        change: Change,
    ) -> Result<Option<PathBuf>> {
        ensure!(
            tx.query_row(
                "SELECT 1 FROM spans s JOIN active_chapters c ON c.id=s.chapter
            LEFT JOIN translations t ON t.span=s.id AND t.language=?1
            LEFT JOIN translation_origins o ON o.span=s.id AND o.language=?1
            WHERE c.id=? AND c.included=1 AND s.id=? AND s.start=? AND s.end=?
              AND substr(c.text,s.start+1,s.end-s.start)=? AND t.generated IS ? AND t.edited IS ?
              AND coalesce(t.stale,0)=? AND coalesce(o.origin,'generated')='generated'",
                params![
                    s.language,
                    s.chapter,
                    s.span,
                    i64::try_from(s.start)?,
                    i64::try_from(s.end)?,
                    s.source,
                    s.generated,
                    s.edited,
                    s.stale
                ],
                |_| Ok(())
            )
            .optional()?
            .is_some(),
            "Sentence changed"
        );
        let edited = match change {
            Change::Save(text) => {
                let text = text.trim();
                ensure!(
                    !text.is_empty() && !text.contains('\0'),
                    "Empty or invalid text"
                );
                Some(text.to_owned())
            }
            Change::Keep => Some(
                s.edited
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .context("No manual translation")?,
            ),
            Change::Generated => {
                ensure!(s.generated().is_some(), "No generated translation");
                None
            }
        };
        if edited == s.edited && !s.stale {
            return Ok(None);
        }
        let backup = self.backup(tx)?;
        if edited.as_ref().or(s.generated.as_ref()) != s.edited.as_ref().or(s.generated.as_ref()) {
            tx.execute(
                "DELETE FROM reading_pauses WHERE chapter=? AND version=? AND unit=?",
                params![s.chapter, s.language, s.span],
            )?;
        }
        if let Some(text) = edited {
            tx.execute(
                "INSERT INTO translations(span,language,edited) VALUES (?,?,?)
                ON CONFLICT(span,language) DO UPDATE SET edited=excluded.edited, stale=0",
                params![s.span, s.language, text],
            )?;
        } else {
            tx.execute(
                "UPDATE translations SET edited=NULL,stale=0 WHERE span=? AND language=?",
                params![s.span, s.language],
            )?;
        }
        tx.execute(
            "UPDATE audio SET current=0 WHERE chapter=? AND version=?",
            params![s.chapter, s.language],
        )?;
        Ok(Some(backup))
    }

    pub fn writer(self) -> Writer {
        let (send, receive) = mpsc::channel::<Job>();
        thread::spawn(move || {
            for Job {
                sentence,
                change,
                complete,
            } in receive
            {
                complete(self.apply(&sentence, change));
            }
        });
        Writer(send)
    }
}

struct Job {
    sentence: Sentence,
    change: Change,
    complete: Box<dyn FnOnce(Result<Option<PathBuf>>) + Send>,
}

pub struct Writer(mpsc::Sender<Job>);

impl Writer {
    pub fn submit(
        &self,
        sentence: Sentence,
        change: Change,
        complete: impl FnOnce(Result<Option<PathBuf>>) + Send + 'static,
    ) {
        if let Err(error) = self.0.send(Job {
            sentence,
            change,
            complete: Box::new(complete),
        }) {
            (error.0.complete)(Err(anyhow::anyhow!("Writer stopped")));
        }
    }
}

#[cfg(test)]
mod edition_tests {
    use super::*;

    #[test]
    fn web_copy_edits_follow_live_translations_across_chapters() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("book");
        fs::create_dir(&root)?;
        let path = root.join("project.db");
        let db = Connection::open(&path)?;
        db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('native_workspace','web-copy-v1'),('source_language','en-US');
             INSERT INTO volumes(id,title) VALUES (1,'Book');
             INSERT INTO chapters(id,title,text,included) VALUES (1,'A','a',1),(2,'B','bc',1);
             INSERT INTO spans(id,chapter,start,end,role) VALUES
                (1,1,0,1,'narrator'),(2,2,0,1,'narrator'),(3,2,1,2,'narrator');
             INSERT INTO translations(span,language,generated,edited,stale) VALUES
                (3,'fr','draft','edit',1),(1,'en','a',NULL,0),(1,'original','a',NULL,0);
             INSERT INTO audio VALUES (2,'de','recording',1);",
        )?;
        assert!(db.prepare(CHAPTER_TRANSLATION)?.exists(params!["fr", 2])?);
        assert!(!db.prepare(CHAPTER_TRANSLATION)?.exists(params!["fr", 1])?);
        drop(db);

        let book = crate::open_project(&root)?;
        let (rows, _) = book.read_parts(2, "fr")?;
        assert_eq!(rows.len(), 2);
        assert!(rows[0].edit.is_some() && rows[0].translation.is_none());
        assert_eq!(rows[1].translation.as_deref(), Some("edit"));
        assert_eq!(rows[1].edit.as_ref().unwrap().generated(), Some("draft"));
        assert!(rows[1].edited && rows[1].stale);
        let (empty, _) = book.read_parts(1, "fr")?;
        assert!(empty[0].edit.is_some() && empty[0].translation.is_none());
        for language in ["original", "en", "de"] {
            assert!(book.read_parts(1, language)?.0[0].edit.is_none());
        }
        assert!(book.read_parts(1, "ja").is_err());

        // The open Book still lists French. Recheck the guarded database on each read.
        Connection::open(path)?.execute_batch("DELETE FROM translations WHERE language='fr'")?;
        let (rows, _) = book.read_parts(2, "fr")?;
        assert!(rows.iter().all(|row| row.edit.is_none()));
        Ok(())
    }

    #[test]
    fn translation_outside_the_chapter_sample_still_enables_edits() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('native_workspace','web-copy-v1');
             INSERT INTO volumes(id,title) VALUES (1,'Book');
             INSERT INTO chapters(id,title,text,included) VALUES (1,'A','abcdefghi',1);
             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<9)
             INSERT INTO spans(id,chapter,start,end,role) SELECT i,1,i-1,i,'narrator' FROM n;",
        )?;
        // One edition per span makes the bound observable regardless of index order.
        let languages = ["vi", "zh", "ja", "ko", "fr", "de", "es", "it", "pt"];
        for (i, language) in languages.iter().enumerate() {
            db.execute(
                "INSERT INTO translations(span,language,generated) VALUES (?,?,'draft')",
                params![(i + 1) as i64, language],
            )?;
        }
        let mut probe = db.prepare(CHAPTER_TRANSLATION)?;
        let mut hits = 0;
        for language in languages {
            if probe.exists(params![language, 1])? {
                hits += 1;
            }
            assert!(native_edition_with_hint(&db, language, Some(1))?);
        }
        assert_eq!(hits, 8);
        Ok(())
    }

    #[test]
    fn edition_hint_preserves_legacy_and_disabled_checks() -> Result<()> {
        let db = Connection::open_in_memory()?;
        // No spans table. Legacy, write-side and non-migrated checks must not probe it.
        db.execute_batch(
            "CREATE TABLE settings(name TEXT PRIMARY KEY,value TEXT);
             INSERT INTO settings VALUES ('native_workspace','web-copy-v1'),
                ('target_language','fr'),('source_language','en-US');
             CREATE TABLE translations(language TEXT);
             INSERT INTO translations VALUES ('fr'),('fr'),('original');",
        )?;
        for version in [8, 11] {
            db.pragma_update(None, "user_version", version)?;
            assert!(native_edition_with_hint(&db, "fr", Some(7))?);
            assert!(!native_edition_with_hint(&db, "de", Some(7))?);
        }
        db.pragma_update(None, "user_version", 12)?;
        assert!(native_edition(&db, "fr")?);
        assert!(!native_edition_with_hint(&db, "original", Some(7))?);
        assert!(native_edition_with_hint(&db, "fr", Some(7)).is_err());
        let workspace = "UPDATE settings SET value=? WHERE name='native_workspace'";
        db.execute(workspace, ["import-v1"])?;
        assert!(!native_edition_with_hint(&db, "fr", Some(7))?);
        db.execute(workspace, ["analysis-v1"])?;
        assert!(native_edition_with_hint(&db, "fr", Some(7))?);
        db.execute_batch("UPDATE settings SET value='fr-CA' WHERE name='source_language'")?;
        assert!(!native_edition_with_hint(&db, "fr", Some(7))?);
        Ok(())
    }
}
