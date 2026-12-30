//! Read only closed, checkpointed StoryAudiobook projects. No schema creation or recovery.
mod audio;
pub mod editing;
pub mod projects;
use anyhow::{Context, Result, bail, ensure};
pub use audio::{PendingAudio, Track};
use reader_core::Source;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    pub author: Option<String>,
    pub title: String,
    pub run: i64,
    pub chapters: Vec<Chapter>,
    pub languages: Vec<String>,
    output: PathBuf,
    native_id: Option<String>,
    pub has_characters: bool,
    analyzed: bool,
    migrated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub id: i64,
    pub title: String,
    pub volume: i64,
    pub volume_title: String,
    pub source_language: String,
}

#[derive(Debug)]
pub struct Row {
    pub id: Option<i64>,
    pub source: String,
    pub translation: Option<String>,
    pub speaker: String,
    original_role: Option<String>,
    pub segment_type: String,
    pub emotion: String,
    pub pauses: Vec<(usize, String)>,
    pub role: String,
    pub edit: Option<editing::Sentence>,
    pub edited: bool,
    pub stale: bool,
}

impl Row {
    /// Old recording keys and external cast files use the original label.
    pub fn voice_role(&self) -> &str {
        self.original_role.as_deref().unwrap_or(&self.speaker)
    }
}

pub struct Reading {
    pub rows: Vec<Row>,
    pub track: Option<Track>,
    pub audio_warning: bool,
}

pub struct Library {
    pub books: Vec<Book>,
    pub unavailable: Vec<String>,
}

fn check_path(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(!meta.is_symlink(), "Symbolic link");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Reparse point");
    }
    Ok(())
}

fn held_file(path: &Path) -> Result<File> {
    check_path(path)?;
    let mut opts = File::options();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ prevents replacement and concurrent writes while we read.
        opts.share_mode(1);
    }
    let file = opts.open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a regular file");
    Ok(file)
}

fn read_db<T>(path: &Path, query: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let _guard = held_file(path).context("Database busy or unavailable")?;
    for suffix in ["-wal", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(name) {
            Ok(m) => ensure!(
                m.is_file() && m.len() == 0,
                "Close Studio and checkpoint the database first"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    // The Windows guard above keeps the file immutable. Avoid creating even -shm/-wal files.
    let mut uri = Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid project path"))?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    query(&db)
}

fn setting(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM settings WHERE name=?", [key], |r| {
            r.get(0)
        })
        .optional()?)
}

// A broken link still owns its directory entry. Following it with try_exists()
// could silently select run 1 when another production is active.
fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn active_run(root: &Path) -> Result<(i64, Option<String>)> {
    let folder = root.join(".project-runs");
    if absent(&folder)? {
        return Ok((1, None));
    }
    check_path(&folder)?;
    let catalog = folder.join("catalog.sqlite3");
    ensure!(!absent(&catalog)?, "Missing project catalog");
    read_db(&catalog, |db| {
        // Summing markers can hide two active rows behind an invalid negative flag.
        // Python may hide run 1, so require unique positive numbers, not a contiguous list.
        let mut stmt = db.prepare("SELECT number, active, main FROM runs ORDER BY number")?;
        let mut rows = stmt.query([])?;
        let (mut previous, mut run, mut main) = (0, 0, false);
        while let Some(row) = rows.next()? {
            let number: i64 = row.get(0).context("Invalid project catalog")?;
            let active: i64 = row.get(1).context("Invalid project catalog")?;
            let primary: i64 = row.get(2).context("Invalid project catalog")?;
            ensure!(
                number > previous && matches!(active, 0 | 1) && matches!(primary, 0 | 1),
                "Invalid project catalog"
            );
            previous = number;
            if active == 1 {
                ensure!(run == 0, "Invalid project catalog");
                run = number;
            }
            if primary == 1 {
                ensure!(!main, "Invalid project catalog");
                main = true;
            }
        }
        ensure!(run > 0 && main, "Invalid project catalog");
        let title = if db.table_exists(None, "metadata")? {
            db.query_row(
                "SELECT value FROM metadata WHERE name='project_title'",
                [],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        Ok((run, title))
    })
}

#[test]
fn library_candidates_skip_unlinked_databases_and_keep_linked_failures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let books = dir.path().join("Books");
    let linked = books.join("linked");
    let sibling = books.join("sibling");
    let outside = dir.path().join("sibling");
    for folder in [&linked, &sibling, &outside] {
        fs::create_dir_all(folder)?;
        fs::write(folder.join("project.db"), b"invalid")?;
    }
    assert_eq!(library(&books)?.unavailable.len(), 2);
    assert!(library_candidates(&books, [])?.unavailable.is_empty());
    let output = linked.join(".project-runs/run-000002");
    let links = [linked.as_path(), output.as_path(), outside.as_path()];
    let candidates = library_candidates(&books, links)?;
    assert_eq!(candidates.unavailable.len(), 1);
    assert!(candidates.unavailable[0].starts_with("linked · "));
    Ok(())
}

/// Make an isolated copy before opening a legacy token log. Even read-only
/// SQLite connections may otherwise create WAL shared-memory files.
pub fn token_snapshot(library: &Path) -> Result<Option<tempfile::TempDir>> {
    let source = std::path::absolute(library)?.join("token-usage.db");
    if !source.try_exists()? {
        return Ok(None);
    }
    check_path(source.parent().unwrap())?;
    let snapshot = tempfile::tempdir()?;
    read_db(&source, |db| {
        db.backup(
            rusqlite::MAIN_DB,
            snapshot.path().join("token-usage.db"),
            rusqlite::backup::NO_PROGRESS,
        )?;
        Ok(())
    })?;
    Ok(Some(snapshot))
}

fn prepare_chapters(db: &Connection, version: i64) -> Result<rusqlite::Statement<'_>> {
    // With both v12 indexes SQLite can visit each volume's active run, then its
    // chapters, instead of scanning every historical run. Keep the planner free
    // to start with chapters on legacy or unindexed copies.
    let indexed = version == 12
        && db.query_row(
            "SELECT count(*)=2 FROM sqlite_schema WHERE type='index' AND
             ((name='one_active_run' AND tbl_name='volume_runs') OR
              (name='chapters_by_volume' AND tbl_name='chapters'))",
            [],
            |r| r.get::<_, bool>(0),
        )?;
    let from = if indexed {
        "volumes v CROSS JOIN active_chapters c"
    } else {
        "active_chapters c JOIN volumes v"
    };
    Ok(db.prepare(&format!(
        "SELECT c.id,c.title,v.id,v.title,coalesce(s.value,g.value,'')
         FROM {from} ON c.volume_id=v.id
         LEFT JOIN settings s ON s.name='volume_source_language:'||v.id
         LEFT JOIN settings g ON g.name='source_language'
         WHERE c.included=1 ORDER BY v.id,c.id"
    ))?)
}

/// Inspect all project runs under the private Native Books directory, including
/// inactive runs. An unreadable database or link must prevent preset removal.
pub fn voice_in_use(books: &Path, ids: &[String]) -> Result<bool> {
    if !books.try_exists()? {
        return Ok(false);
    }
    let mut pending = vec![books.to_owned()];
    while let Some(folder) = pending.pop() {
        check_path(&folder)?;
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            check_path(&path)?;
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if entry.file_name().eq_ignore_ascii_case("project.db")
                && read_db(&path, |db| {
                    let mut query = db.prepare("SELECT 1 FROM voices WHERE voice=? LIMIT 1")?;
                    for id in ids {
                        if query.exists([id])? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn library(path: &Path) -> Result<Library> {
    scan_library(path, Projects::All)
}

/// Scan only possible matches for project roots or active output paths. Callers
/// must still check Book::belongs_to, since a link may name an inactive run.
pub fn library_candidates<'a>(
    path: &Path,
    links: impl IntoIterator<Item = &'a Path>,
) -> Result<Library> {
    let mut runs = HashSet::new();
    for link in links {
        // Compare the same joined paths as Book::belongs_to, even when Windows
        // normalizes a verbatim path on join. Never open a supplied link.
        runs.insert(link.join(".project-runs"));
        if let Some(parent) = link.parent().filter(|p| p.ends_with(".project-runs")) {
            runs.insert(parent.to_owned());
        }
    }
    scan_library(path, Projects::LinkedRuns(runs))
}

/// Reopen one library entry with the same path spelling and active run as a full scan.
pub fn open_project(project: &Path) -> Result<Book> {
    let root = project.parent().context("Invalid library")?;
    scan_library(root, Projects::One(project))?
        .books
        .into_iter()
        .find(|b| b.belongs_to(project))
        .context("Project unavailable")
}

enum Projects<'a> {
    All,
    One(&'a Path),
    LinkedRuns(HashSet<PathBuf>),
}

fn scan_library(path: &Path, requested: Projects<'_>) -> Result<Library> {
    let path = std::path::absolute(path)?;
    check_path(&path)?;
    let mut books = Vec::new();
    let mut unavailable = Vec::new();
    for item in fs::read_dir(path)? {
        let entry = item?;
        // Path equality accepts mixed separators, but cache_id hashes the entry's raw bytes.
        let root = entry.path();
        let include = match &requested {
            Projects::One(project) if *project != root => continue,
            Projects::LinkedRuns(runs) => runs.contains(&root.join(".project-runs")),
            _ => true,
        };
        if !entry.file_type()?.is_dir()
            || !include
            || check_path(&root).is_err()
            || !root.join("project.db").exists()
        {
            continue;
        }
        match Book::open(&root) {
            Ok(book) => books.push(book),
            Err(e) => unavailable.push(format!("{} · {e}", entry.file_name().to_string_lossy())),
        }
        if matches!(requested, Projects::One(_)) {
            break;
        }
    }
    books.sort_by_key(|b| b.title.to_lowercase());
    Ok(Library { books, unavailable })
}

#[test]
fn targeted_scan_skips_unavailable_siblings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sibling = dir.path().join("sibling");
    fs::create_dir(&sibling)?;
    fs::write(sibling.join("project.db"), b"invalid")?;
    assert_eq!(library(dir.path())?.unavailable.len(), 1);
    let result = scan_library(dir.path(), Projects::One(&dir.path().join("missing")))?;
    assert!(result.unavailable.is_empty());
    Ok(())
}

#[test]
fn book_open_only_reads_novel_id_for_known_workspaces() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let update = |sql: &str| Connection::open(root.join("project.db"))?.execute_batch(sql);
    update(include_str!("../../importer/src/project-v12.sql"))?;
    update("INSERT INTO settings VALUES ('novel_id',x'ff')")?;
    assert!(Book::open(root)?.native_id.is_none());
    update("INSERT INTO settings VALUES ('native_workspace','unknown')")?;
    assert!(Book::open(root)?.native_id.is_none());
    update("UPDATE settings SET value='import-v1' WHERE name='native_workspace'")?;
    assert!(Book::open(root).is_err()); // Malformed novel_id now matters.
    Ok(())
}

#[test]
fn book_open_rechecks_workspace_and_web_production_on_each_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let update = |sql: &str| Connection::open(root.join("project.db"))?.execute_batch(sql);
    update(include_str!("../../importer/src/project-v12.sql"))?;
    update("INSERT INTO settings VALUES ('novel_id','id'),('native_workspace','import-v1')")?;
    let imported = Book::open(root)?;
    assert_eq!(imported.native_id.as_deref(), Some("id"));
    assert!(!imported.analyzed && !imported.migrated);
    update("UPDATE settings SET value='web-copy-v1' WHERE name='native_workspace'")?;
    let web = Book::open(root)?;
    assert!(!web.analyzed && web.migrated);
    update("INSERT INTO settings VALUES ('native_production','')")?;
    assert!(Book::open(root)?.analyzed);
    update("UPDATE settings SET value=x'ff' WHERE name='native_production'")?;
    assert!(Book::open(root).is_err());
    update("UPDATE settings SET value='analysis-v1' WHERE name='native_workspace'")?;
    let analyzed = Book::open(root)?;
    assert!(analyzed.analyzed && !analyzed.migrated);
    assert!(imported.validate_active().is_err());
    update("UPDATE settings SET value=x'ff' WHERE name='native_workspace'")?;
    assert!(Book::open(root).is_err());
    Ok(())
}

impl Book {
    pub fn can_direct(&self, workspace: &Path) -> bool {
        self.analyzed && (self.run == 1 || self.migrated) && self.native_id(workspace).is_some()
    }
    pub fn migrated(&self) -> bool {
        self.migrated
    }
    /// Read a WebApp voice assignment only from a published, managed copy. Map
    /// database character IDs to the stable labels used by Native cast drafts.
    pub fn web_voices(
        &self,
        workspace: &Path,
        language: &str,
        engine: &str,
    ) -> Result<Vec<(String, String, bool)>> {
        if !self.migrated || self.native_id(workspace).is_none() {
            return Ok(Vec::new());
        }
        self.validate_active()?;
        read_db(&self.output.join("project.db"), |db| {
            let mut labels = HashMap::new();
            let cast = read_web_voices(db, language, engine, &mut labels);
            // An earlier ambiguous label takes precedence over a later row error.
            check_web_labels(db, &mut labels)?;
            cast
        })
    }
    pub fn managed_workspace(&self, workspace: &Path) -> Option<PathBuf> {
        use std::io::{BufReader, Read};
        let books = self.project_root().ok()?.parent()?;
        if !self.migrated {
            return (books == workspace.join("Books")).then(|| workspace.to_owned());
        }
        let library = books.parent()?;
        let id = library.file_name()?.to_str()?;
        if books != library.join("Books")
            || library.parent()? != workspace.join("Migrations")
            || id.len() != 24
            || !id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return None;
        }
        for dir in library.ancestors() {
            check_path(dir).ok()?;
        }
        // Limit the file before buffering so read-ahead also respects the cap.
        let report = held_file(&library.join("migration.json"))
            .ok()?
            .take(4 * 1024 * 1024);
        let data: serde_json::Value = serde_json::from_reader(BufReader::new(report)).ok()?;
        (data["schema"] == 1 && data["library"] == id).then(|| library.to_owned())
    }
    pub fn native_id(&self, workspace: &Path) -> Option<&str> {
        self.managed_workspace(workspace)?;
        self.native_id.as_deref()
    }
    pub fn project_root(&self) -> Result<&Path> {
        if self.run == 1 {
            Ok(self.output.as_path())
        } else {
            self.output
                .ancestors()
                .nth(2)
                .context("Invalid project root")
        }
    }
    /// Reject stale MCP metadata if another instance changed the active run or chapter list.
    pub fn validate_active(&self) -> Result<()> {
        let root = self.project_root()?;
        let now = Self::open(root)?;
        ensure!(
            self.run == now.run
                && self.native_id == now.native_id
                && self.migrated == now.migrated
                && self.analyzed == now.analyzed
                && self.title == now.title
                && self.languages == now.languages
                && self.chapters == now.chapters,
            "Library changed; reload before continuing"
        );
        Ok(())
    }
    /// Bind a local control request to the active run, including changes to
    /// wording that leave the chapter list and file length unchanged.
    pub fn revision_digest(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        self.validate_active()?;
        let mut input = held_file(&self.output.join("project.db"))?;
        let mut hash = Sha256::new();
        hash.update(self.cache_id(0));
        std::io::copy(&mut input, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    }
    pub fn cover_bytes(&self) -> Result<Option<Vec<u8>>> {
        use std::io::Read;
        let folder = self.output.join("source");
        if !folder.try_exists()? {
            return Ok(None);
        }
        check_path(&folder)?;
        for name in ["cover.jpg", "cover.png"] {
            let path = folder.join(name);
            if path.try_exists()? {
                let mut file = held_file(&path)?;
                ensure!(
                    file.metadata()?.len() <= 16 * 1024 * 1024,
                    "Oversized cover"
                );
                let mut data = Vec::new();
                file.read_to_end(&mut data)?;
                return Ok(Some(data));
            }
        }
        Ok(None)
    }
    pub fn cache_id(&self, chapter: i64) -> String {
        Self::cache_id_at(&self.output, self.run, chapter)
    }
    /// Derive the key for a staged Native project at its final destination.
    pub fn cache_id_at(output: &Path, run: i64, chapter: i64) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(output.as_os_str().as_encoded_bytes());
        hash.update(run.to_le_bytes());
        hash.update(chapter.to_le_bytes());
        format!("{:x}", hash.finalize())
    }

    pub fn belongs_to(&self, root: &Path) -> bool {
        self.output == root
            || (self.run > 1
                && self.output
                    == root
                        .join(".project-runs")
                        .join(format!("run-{:06}", self.run)))
    }

    fn open(root: &Path) -> Result<Self> {
        let (run, catalog_title) = active_run(root)?;
        let output = if run == 1 {
            root.to_owned()
        } else {
            root.join(".project-runs").join(format!("run-{run:06}"))
        };
        check_path(&output)?;
        read_db(&output.join("project.db"), |db| {
            let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            // Only schemas covered by Python migration and snapshot fixtures.
            ensure!(
                matches!(version, 8 | 11 | 12),
                "Unsupported project schema v{version}"
            );
            let mut settings = db.prepare("SELECT value FROM settings WHERE name=?")?;
            let mut setting = |key: &str| {
                settings
                    .query_row([key], |r| r.get::<_, String>(0))
                    .optional()
            };
            let title = catalog_title
                .or(setting("project_title")?)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    root.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
            let mut stmt = prepare_chapters(db, version)?;
            let chapters = stmt
                .query_map([], |r| {
                    Ok(Chapter {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        volume: r.get(2)?,
                        volume_title: r.get(3)?,
                        source_language: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let default = setting("target_language")?.unwrap_or_default();
            let mut languages = db
                .prepare(
                    "SELECT DISTINCT language FROM translations UNION SELECT version FROM audio",
                )?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            languages.retain(|s| {
                matches!(
                    s.as_str(),
                    "vi" | "en"
                        | "zh"
                        | "ja"
                        | "ko"
                        | "fr"
                        | "de"
                        | "es"
                        | "it"
                        | "pt"
                        | "ru"
                        | "hi"
                        | "th"
                        | "id"
                        | "original"
                )
            });
            languages.sort_by_key(|s| s != &default);
            // A translated-only book still needs an original reading. A single
            // language code can represent the original only across matching volumes.
            if !languages.iter().any(|lang| {
                lang == "original"
                    || (!chapters.is_empty()
                        && chapters.iter().all(|chapter| {
                            chapter.source_language.split('-').next() == Some(lang.as_str())
                        }))
            }) {
                languages.push("original".into());
            }
            let author = setting("author")?.or(setting("project_author")?);
            let has_characters = db.prepare("SELECT 1 FROM characters LIMIT 1")?.exists([])?;
            let workspace = setting("native_workspace")?;
            let workspace = workspace.as_deref();
            Ok(Book {
                author,
                title,
                run,
                chapters,
                languages,
                output,
                has_characters,
                analyzed: match workspace {
                    Some("analysis-v1") => true,
                    Some("web-copy-v1") => setting("native_production")?.is_some(),
                    _ => false,
                },
                migrated: workspace == Some("web-copy-v1"),
                native_id: match workspace {
                    Some("analysis-v1" | "import-v1" | "web-copy-v1") => setting("novel_id")?,
                    _ => None,
                },
            })
        })
    }

    pub fn read(&self, chapter: i64, language: &str) -> Result<Reading> {
        let (rows, audio) = self.read_parts(chapter, language)?;
        let track = audio.verify(|| false);
        Ok(Reading {
            rows,
            audio_warning: track.is_err(),
            track: track.ok().flatten(),
        })
    }

    /// A plain import cannot have translated rows in the original edition. Only
    /// rule out project audio here. Local recordings have a separate index.
    pub fn plain_unrecorded_original(&self, cancelled: impl Fn() -> bool) -> Result<bool> {
        if !self.languages.iter().any(|s| s == "original") || cancelled() {
            return Ok(false);
        }
        check_path(&self.output)?;
        read_db(&self.output.join("project.db"), |db| {
            if setting(db, "native_workspace")?.as_deref() != Some("import-v1")
                || db.prepare("SELECT 1 FROM spans LIMIT 1")?.exists([])?
                || db
                    .prepare("SELECT chapter,version,fingerprint,current FROM audio LIMIT 1")?
                    .exists([])?
                || db
                    .prepare(
                        "SELECT chapter,version,unit,offset,level FROM reading_pauses LIMIT 1",
                    )?
                    .exists([])?
            {
                return Ok(false);
            }
            // A broken span/translation schema must still fail the normal read.
            self.prepare_spans(db)?;
            let mut stmt =
                db.prepare("SELECT text,volume_id FROM active_chapters WHERE id=? AND included=1")?;
            for chapter in &self.chapters {
                if cancelled() {
                    return Ok(false);
                }
                let mut rows = stmt.query([chapter.id])?;
                let Some(row) = rows.next()? else {
                    return Ok(false);
                };
                // Validate SQLite TEXT and UTF-8 without building a Source or allocating rows.
                row.get_ref(0)?.as_str()?;
                if row.get::<_, i64>(1)? != chapter.volume {
                    return Ok(false);
                }
            }
            Ok(!cancelled())
        })
    }

    fn prepare_spans<'db>(&self, db: &'db Connection) -> Result<rusqlite::Statement<'db>> {
        // Early v12 databases may predate translation_origins. A source copy
        // must never appear as a generated translation in the comparison view.
        let (generated, origins) = if db.table_exists(None, "translation_origins")? {
            (
                "CASE WHEN o.origin='source_copy' THEN NULL ELSE t.generated END",
                "LEFT JOIN translation_origins o ON o.span=t.span AND o.language=t.language",
            )
        } else {
            ("t.generated", "")
        };
        let segment = if db
            .prepare("SELECT 1 FROM pragma_table_info('spans') WHERE name='segment_type'")?
            .exists([])?
        {
            "coalesce(s.segment_type,'')"
        } else {
            "''"
        };
        let modern = db
            .prepare("SELECT 1 FROM pragma_table_info('spans') WHERE name='emotion'")?
            .exists([])?;
        let emotion = if modern { "s.emotion" } else { "''" };
        let actor = if modern {
            "CASE WHEN s.segment_type IN ('narration','inner_thought') AND s.pov_type='first_person' THEN (SELECT id FROM characters WHERE public_id=s.pov_character_id) ELSE s.character END"
        } else {
            "s.character"
        };
        let cast = if self.migrated {
            "CASE WHEN c.id IS NULL AND s.role IN ('crowd','extra_male','extra_female','unknown') THEN 'SYS_'||upper(s.role) ELSE (SELECT value FROM settings WHERE name='native_cast_role:'||c.id) END"
        } else if self.analyzed {
            // Gendered extras have no character row. Dropping their key would
            // route both voices to the narrator even with an explicit cast.
            "CASE WHEN c.id IS NULL AND s.role IN ('extra_male','extra_female') THEN 'SYS_'||upper(s.role) ELSE (SELECT value FROM settings WHERE name='native_cast_role:'||c.id) END"
        } else {
            "NULL"
        };
        Ok(db.prepare(&format!(
            "SELECT s.id,s.start,s.end,coalesce(t.edited,{generated}),t.edited IS NOT NULL,
            coalesce(t.stale,0),coalesce(c.name,''),{generated},t.edited,{segment},{cast},{emotion},s.role FROM spans s
            LEFT JOIN translations t ON s.id=t.span AND t.language=? {origins}
            LEFT JOIN characters c ON c.id=({actor}) WHERE s.chapter=? ORDER BY s.start"
        ))?)
    }

    /// Native plans made before gendered extras had their own cast keys may be
    /// missing one or both roles. Check the selected chapters before synthesis.
    pub fn native_extras(&self, chapters: &[&Chapter]) -> Result<Vec<String>> {
        if self.migrated || !self.analyzed {
            return Ok(Vec::new());
        }
        check_path(&self.output)?;
        read_db(&self.output.join("project.db"), |db| {
            let mut query = db.prepare(
                "SELECT DISTINCT 'SYS_'||upper(role) FROM spans
                 WHERE chapter=? AND character IS NULL AND role IN ('extra_male','extra_female')",
            )?;
            let mut keys = Vec::new();
            for chapter in chapters {
                for key in query.query_map([chapter.id], |r| r.get::<_, String>(0))? {
                    let key = key?;
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                if keys.len() == 2 {
                    break;
                }
            }
            Ok(keys)
        })
    }

    /// Return text immediately, leaving the expensive MP3 hash outside the SQLite read guard.
    pub fn read_parts(&self, chapter: i64, language: &str) -> Result<(Vec<Row>, PendingAudio)> {
        self.with_reader_for_chapter(language, Some(chapter), |reader| {
            let rows = reader.read_single(chapter)?;
            let audio = reader.audio(chapter, &rows);
            Ok((rows, audio))
        })
    }

    /// Read a single chapter without looking up or opening project audio.
    pub fn read_rows(&self, chapter: i64, language: &str) -> Result<Vec<Row>> {
        self.with_reader_for_chapter(language, Some(chapter), |reader| {
            reader.read_single(chapter)
        })
    }

    /// Summarize a bounded batch starting at a chapter index. Advance by the
    /// returned length. Only one chapter's rows live at a time. Keep the callback
    /// short and verify returned audio outside the guarded project snapshot.
    pub fn read_batch<T>(
        &self,
        start: usize,
        language: &str,
        cancelled: impl Fn() -> bool,
        mut summarize: impl FnMut(&Chapter, &[Row]) -> T,
    ) -> Result<Vec<(T, PendingAudio)>> {
        let mut batch = Vec::new();
        self.visit_batch(start, language, &cancelled, |reader, chapter, rows| {
            let pending = reader.audio(chapter.id, rows);
            ensure!(!cancelled(), "Cancelled");
            // Never queue multiple open project MP3s or defer a read error.
            let has_audio = !matches!(pending.0, Ok(None));
            batch.push((summarize(chapter, rows), pending));
            Ok(has_audio)
        })?;
        Ok(batch)
    }

    /// Visit a bounded batch under the read guard without checking project audio.
    /// Keep the callback short. Advance by the number of completed callbacks.
    pub fn read_rows_batch(
        &self,
        start: usize,
        language: &str,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(&Chapter, &[Row]),
    ) -> Result<()> {
        self.visit_batch(start, language, &cancelled, |_, chapter, rows| {
            ensure!(!cancelled(), "Cancelled");
            visit(chapter, rows);
            Ok(false)
        })
    }

    fn visit_batch(
        &self,
        start: usize,
        language: &str,
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(&ChapterReader<'_>, &Chapter, &[Row]) -> Result<bool>,
    ) -> Result<()> {
        let chapters = self
            .chapters
            .get(start..)
            .context("Invalid chapter index")?;
        self.with_reader(language, |reader| {
            // Dense spans and long edits can keep writers out even with little
            // source text. Yield between whole chapters on either limit.
            let mut bytes = 0;
            let mut row_count = 0;
            for chapter in chapters.iter().take(128) {
                ensure!(!cancelled(), "Cancelled");
                let original = language == "original"
                    || chapter.source_language.split('-').next() == Some(language);
                let rows = reader.read_rows(chapter.id, original, &cancelled)?;
                let stop = visit(reader, chapter, &rows)?;
                row_count += rows.len();
                for row in &rows {
                    bytes += row.source.len() + row.translation.as_ref().map_or(0, String::len);
                }
                if stop || bytes >= 1024 * 1024 || row_count >= 4096 {
                    break;
                }
            }
            Ok(())
        })?;
        // The final summary can trigger cancellation even when no next chapter
        // will be read. Check after releasing the project guard.
        ensure!(!cancelled(), "Cancelled");
        Ok(())
    }

    fn with_reader<T>(
        &self,
        language: &str,
        read: impl FnOnce(&mut ChapterReader<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_reader_for_chapter(language, None, read)
    }

    fn with_reader_for_chapter<T>(
        &self,
        language: &str,
        chapter: Option<i64>,
        read: impl FnOnce(&mut ChapterReader<'_>) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            self.languages.iter().any(|s| s == language),
            "Unknown edition"
        );
        check_path(&self.output)?;
        read_db(&self.output.join("project.db"), |db| {
            let editable = (language == "vi"
                && setting(db, "native_demo")?.as_deref() == Some(editing::DEMO))
                || editing::native_edition_with_hint(db, language, chapter)?;
            let pauses = if db.table_exists(None, "reading_pauses")? {
                Some(db.prepare(
                    "SELECT unit,offset,level FROM reading_pauses WHERE chapter=? AND version=? ORDER BY unit,offset",
                )?)
            } else {
                None
            };
            read(&mut ChapterReader {
                db,
                book: self,
                language,
                editable,
                text: db.prepare("SELECT text FROM active_chapters WHERE id=? AND included=1")?,
                pauses,
                spans: self.prepare_spans(db)?,
            })
        })
    }
}

struct ChapterReader<'a> {
    db: &'a Connection,
    book: &'a Book,
    language: &'a str,
    editable: bool,
    text: rusqlite::Statement<'a>,
    pauses: Option<rusqlite::Statement<'a>>,
    spans: rusqlite::Statement<'a>,
}

impl ChapterReader<'_> {
    fn read_single(&mut self, chapter: i64) -> Result<Vec<Row>> {
        let language = self.language;
        let original =
            language == "original"
                || self.book.chapters.iter().any(|c| {
                    c.id == chapter && c.source_language.split('-').next() == Some(language)
                });
        self.read_rows(chapter, original, || false)
    }

    fn read_rows(
        &mut self,
        chapter: i64,
        original_edition: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Vec<Row>> {
        let language = self.language;
        let text: String = {
            let mut query = self.text.query([chapter])?;
            let row = query.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            // Loading a large SQLite value can outlast the scan. Check before
            // copying and validating the whole chapter under the read guard.
            ensure!(!cancelled(), "Cancelled");
            row.get(0)?
        };
        let mut hints = std::collections::BTreeMap::<i64, Vec<(usize, String)>>::new();
        let mut absolute = std::collections::BTreeMap::new();
        if let Some(stmt) = &mut self.pauses {
            let mut found = stmt.query(params![
                chapter,
                if original_edition {
                    "original"
                } else {
                    language
                }
            ])?;
            while let Some(h) = found.next()? {
                ensure!(!cancelled(), "Cancelled");
                let unit = h.get::<_, i64>(0)?;
                let offset = usize::try_from(h.get::<_, i64>(1)?)?;
                let level = h.get::<_, String>(2)?;
                if original_edition {
                    let position = usize::try_from(unit)?
                        .checked_add(offset)
                        .context("Invalid pause offset")?;
                    absolute.insert(position, level);
                } else {
                    hints.entry(unit).or_default().push((offset, level));
                }
            }
        }
        let mut spans = self.spans.query(params![language, chapter])?;
        // Only stored spans need random access by Unicode scalar offset.
        let mut offsets = None;
        let mut rows = Vec::new();
        let mut cursor = 0;
        while let Some(s) = spans.next()? {
            // A single dense chapter can exceed the entire batch budget.
            ensure!(!cancelled(), "Cancelled");
            let start = usize::try_from(s.get::<_, i64>(1)?)?;
            let end = usize::try_from(s.get::<_, i64>(2)?)?;
            let source = offsets.get_or_insert_with(|| Source::new(&text));
            if start < cursor || end <= start || end > source.characters() {
                bail!("Invalid span range");
            }
            if cursor < start {
                append_plain(&mut rows, source.range(cursor, start).unwrap(), &cancelled)?;
            }
            let original = source.range(start, end).context("Invalid source offset")?;
            let edit = if self.editable && !original_edition && !original.trim().is_empty() {
                Some(editing::Sentence {
                    output: self.book.output.clone(),
                    run: self.book.run,
                    language: language.into(),
                    chapter,
                    span: s.get(0)?,
                    start,
                    end,
                    source: original.into(),
                    generated: s.get(7)?,
                    edited: s.get(8)?,
                    stale: s.get(5)?,
                })
            } else {
                None
            };
            rows.push(Row {
                edit,
                id: Some(s.get(0)?),
                source: original.into(),
                translation: s.get(3)?,
                edited: s.get(4)?,
                stale: s.get(5)?,
                speaker: s.get(6)?,
                original_role: s.get(10)?,
                segment_type: s.get(9)?,
                role: s.get(12)?,
                emotion: s.get(11)?,
                pauses: if original_edition {
                    absolute
                        .range(start + 1..=end)
                        .map(|(pos, level)| (*pos - start, level.clone()))
                        .collect()
                } else {
                    hints.remove(&s.get::<_, i64>(0)?).unwrap_or_default()
                },
            });
            cursor = end;
        }
        let tail = match offsets {
            Some(source) => source.range(cursor, source.characters()).unwrap(),
            None => &text,
        };
        append_plain(&mut rows, tail, &cancelled)?;
        Ok(rows)
    }

    fn audio(&self, chapter: i64, rows: &[Row]) -> PendingAudio {
        PendingAudio(audio::load(
            self.db,
            &self.book.output,
            chapter,
            self.language,
            rows,
        ))
    }
}

fn legacy_voice_ids(
    db: &Connection,
    language: &str,
    engine: &str,
) -> Result<HashMap<String, (i64, bool)>> {
    // A legacy role matches the exact character name, not its saved label.
    // Only retain matches for this cast. Duplicate names do not invalidate ID roles.
    let mut names = db.prepare(
        "SELECT name,id FROM characters WHERE name IN
         (SELECT role FROM voices WHERE version=? AND engine=?)",
    )?;
    let mut hits = names.query([language, engine])?;
    let mut ids = HashMap::new();
    while let Some(hit) = hits.next()? {
        if let Ok(name) = hit.get_ref(0)?.as_str() {
            ids.entry(name.to_owned())
                .and_modify(|(_, duplicate)| *duplicate = true)
                .or_insert((hit.get(1)?, false));
        }
    }
    Ok(ids)
}

fn read_web_voices(
    db: &Connection,
    language: &str,
    engine: &str,
    labels: &mut HashMap<String, usize>,
) -> Result<Vec<(String, String, bool)>> {
    let mut query = db.prepare(
        "SELECT role,voice,locked FROM voices WHERE version=? AND engine=? ORDER BY role",
    )?;
    let mut legacy_ids = HashMap::new();
    let mut rows = query.query([language, engine])?;
    let mut result = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    while let Some(row) = rows.next()? {
        let role: String = row.get(0)?;
        let voice: String = row.get(1)?;
        let name = match role.as_str() {
            "narrator" => String::new(),
            "crowd" | "extra_male" | "extra_female" | "unknown" => {
                format!("SYS_{}", role.to_ascii_uppercase())
            }
            _ => {
                let (id, duplicate) = if let Some(id) = role.strip_prefix("character:") {
                    (id.parse::<i64>()?, false)
                } else {
                    if legacy_ids.is_empty() {
                        legacy_ids = legacy_voice_ids(db, language, engine)?;
                    }
                    *legacy_ids.get(&role).context("Missing voice role")?
                };
                let mut query = db.prepare_cached(
                    "SELECT coalesce(s.value,c.name) FROM characters c
                     LEFT JOIN settings s ON s.name='native_cast_role:'||c.id WHERE c.id=?",
                )?;
                let mut hits = query.query([id])?;
                let label: String = hits.next()?.context("Missing voice role")?.get(0)?;
                let name = label.trim();
                ensure!(
                    !duplicate
                        && hits.next()?.is_none()
                        && !name.is_empty()
                        && !label.starts_with("SYS_"),
                    "Ambiguous voice role"
                );
                labels.insert(name.to_owned(), 0);
                name.to_owned()
            }
        };
        ensure!(
            used.insert(name.clone())
                && !name.contains('=')
                && !name.chars().any(char::is_control)
                && !voice.is_empty()
                && voice.trim() == voice
                && !voice.chars().any(char::is_control),
            "Invalid saved cast"
        );
        result.push((name, voice, row.get(2)?));
    }
    Ok(result)
}

fn check_web_labels(db: &Connection, labels: &mut HashMap<String, usize>) -> Result<()> {
    if labels.is_empty() {
        return Ok(());
    }
    // Count every character, including unassigned ones, but retain only requested
    // labels. SQLite trim removes spaces and the assigned label uses Unicode trim.
    let only = labels.keys().next().filter(|_| labels.len() == 1);
    let mut query = db.prepare(
        "SELECT trim(coalesce(s.value,c.name)) AS saved_label FROM characters c
         LEFT JOIN settings s ON s.name='native_cast_role:'||c.id
         WHERE ?1 IS NULL OR saved_label=?1",
    )?;
    let mut rows = query.query([only])?;
    while let Some(row) = rows.next()? {
        if let Ok(label) = row.get_ref(0)?.as_str()
            && let Some(count) = labels.get_mut(label)
        {
            *count += 1;
        }
    }
    ensure!(
        labels.values().all(|&count| count == 1),
        "Ambiguous voice role"
    );
    Ok(())
}

fn append_plain(rows: &mut Vec<Row>, mut text: &str, cancelled: impl Fn() -> bool) -> Result<()> {
    const ROW_CHARS: usize = 800;
    rows.reserve(text.len().div_ceil(1024));
    while !text.is_empty() {
        // A long unanalysed chapter has no span checkpoints under the read guard.
        ensure!(!cancelled(), "Cancelled");
        let mut chars = text.chars();
        let _ = chars.nth(ROW_CHARS - 1);
        let mut stop = text.len() - chars.as_str().len();
        // Keep the last whitespace in the row. Never shorten the final row.
        if stop < text.len()
            && let Some((i, ch)) = text[..stop]
                .char_indices()
                .rev()
                .take(120)
                .find(|(_, ch)| ch.is_whitespace())
        {
            stop = i + ch.len_utf8();
        }
        rows.push(Row {
            id: None,
            edit: None,
            source: text[..stop].into(),
            translation: None,
            speaker: String::new(),
            original_role: None,
            segment_type: String::new(),
            emotion: String::new(),
            pauses: Vec::new(),
            role: String::new(),
            edited: false,
            stale: false,
        });
        text = &text[stop..];
    }
    Ok(())
}

#[cfg(test)]
mod chapter_listing {
    use super::*;

    const SCHEMA: &str = include_str!("../../importer/src/project-v12.sql");

    #[test]
    fn migrated_book_orders_included_active_chapters_by_volume_then_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("project.db");
        let db = Connection::open(&path)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('native_workspace','web-copy-v1'),
                ('source_language','en'),('volume_source_language:2','vi-VN');
             INSERT INTO volumes(id,title) VALUES (9,'Nine'),(2,'Two'),(5,'Five');
             UPDATE volume_runs SET active=0 WHERE volume_id IN (2,5);
             INSERT INTO volume_runs(volume_id,number,active) VALUES (2,3,1);
             INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
                (1,'Last','',1,9,1),(15,'Second','',1,2,3),(8,'First','',1,2,3),
                (3,x'FF','',0,2,3),(4,'Old','',1,2,1),(6,'Inactive','',1,5,1);",
        )?;
        drop(db);
        let book = Book::open(dir.path())?;
        assert!(book.migrated());
        let chapters: Vec<_> = book
            .chapters
            .iter()
            .map(|c| {
                (
                    c.volume,
                    c.volume_title.as_str(),
                    c.id,
                    c.title.as_str(),
                    c.source_language.as_str(),
                )
            })
            .collect();
        assert_eq!(
            chapters,
            [
                (2, "Two", 8, "First", "vi-VN"),
                (2, "Two", 15, "Second", "vi-VN"),
                (9, "Nine", 1, "Last", "en"),
            ]
        );
        // A malformed title matters only once its chapter is included.
        Connection::open(&path)?.execute_batch("UPDATE chapters SET included=1 WHERE id=3")?;
        assert!(Book::open(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn unindexed_copies_keep_all_rows_exposed_by_the_active_view() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("project.db");
        let db = Connection::open(&path)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(
            "DROP INDEX one_active_run;
             DROP INDEX chapters_by_volume;
             INSERT INTO volumes(id,title) VALUES (1,'One');
             INSERT INTO volume_runs(volume_id,number,active) VALUES (1,2,1);
             INSERT INTO chapters(id,title,text,included,volume_id,run_number) VALUES
                (1,'A','',1,1,2),(2,'B','',1,1,1);",
        )?;
        drop(db);
        // Exercise the accepted version tags on the same unindexed fixture.
        for version in [8, 11, 12] {
            Connection::open(&path)?.pragma_update(None, "user_version", version)?;
            let book = Book::open(dir.path())?;
            let ids: Vec<_> = book.chapters.iter().map(|c| c.id).collect();
            assert_eq!(ids, [1, 2]);
        }
        Ok(())
    }

    #[test]
    fn indexed_listing_skips_historical_runs() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(
            "INSERT INTO volumes(id,title) VALUES (1,'One');
             WITH RECURSIVE runs(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM runs WHERE n<128)
             INSERT INTO volume_runs(volume_id,number) SELECT 1,n FROM runs;
             INSERT INTO chapters(id,title,text,included,volume_id,run_number)
                SELECT number,'Chapter','',1,1,number FROM volume_runs;",
        )?;
        let mut stmt = prepare_chapters(&db, 12)?;
        let ids = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(ids, [1]);
        // A sequential scan of the 128 chapters would take at least 127 steps.
        assert!(stmt.get_status(rusqlite::StatementStatus::FullscanStep) < 127);
        Ok(())
    }
}
