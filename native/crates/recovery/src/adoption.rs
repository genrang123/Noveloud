//! Make an independently editable library and retain an exact, verified rollback copy.
//! The source is never opened by SQLite in write mode. Only staged files are upgraded.
use super::{
    RestoreMode, backup_library, database, restore_library,
    tree::{self, Kind, Tree},
    verify_backup,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Adoption {
    source: PathBuf,
    workspace: PathBuf,
    id: String,
    projects: Vec<PathBuf>,
    inventory: [u8; 32],
    pub files: usize,
    pub bytes: u64,
    pub free: Option<u64>,
    pub required: u64,
}

#[cfg(windows)]
fn free_space(path: &Path) -> Result<Option<u64>> {
    use std::os::windows::ffi::OsStrExt;
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut available = 0;
    // SAFETY: name is terminated and the output pointer is valid for this call.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(Some(available))
}
#[cfg(not(windows))]
fn free_space(_: &Path) -> Result<Option<u64>> {
    Ok(None)
}

impl Adoption {
    pub fn inspect(source: &Path, workspace: &Path) -> Result<Self> {
        let source = tree::absolute_directory(source)?;
        let workspace = std::path::absolute(workspace)?;
        let original = source.canonicalize()?;
        let existing = workspace
            .ancestors()
            .find(|p| p.exists())
            .context("Missing data drive")?;
        let parent = tree::absolute_directory(existing)?.canonicalize()?;
        ensure!(
            !parent.starts_with(&original),
            "Choose a WebApp library outside the Native data directory"
        );
        fs::create_dir_all(&workspace)?;
        let data = tree::absolute_directory(&workspace)?.canonicalize()?;
        ensure!(
            !original.starts_with(&data) && !data.starts_with(&original),
            "Library and Native data must be separate"
        );
        let id = format!(
            "{:x}",
            Sha256::digest(original.as_os_str().as_encoded_bytes())
        )[..24]
            .to_owned();
        let base = workspace.join("Migrations");
        if base.try_exists()? {
            tree::absolute_directory(&base)?;
        }
        ensure!(
            !base.join(&id).try_exists()?,
            "Thư viện đã được chuyển. Mở bản đã chuyển · Library already copied. Reopen the existing copy."
        );
        let tree = Tree::scan(&source, false)?;
        let mut projects = Vec::new();
        let mut files = 0;
        let mut bytes = 0u64;
        let mut largest = 0;
        let mut inventory = Sha256::new();
        for (path, kind) in &tree.0 {
            if *kind == Kind::Directory {
                continue;
            }
            if path.ends_with("project.db") && path.components().count() == 2 {
                projects.push(path.parent().unwrap().to_owned());
            }
            let info = source.join(path).metadata()?;
            let size = info.len();
            inventory.update(path.as_os_str().as_encoded_bytes());
            inventory.update([0]);
            inventory.update(size.to_le_bytes());
            inventory.update(format!("{:?}", info.modified()?).as_bytes());
            bytes = bytes.checked_add(size).context("Library too large")?;
            if *kind == Kind::Database {
                largest = largest.max(size);
            }
            files += 1;
        }
        ensure!(
            !projects.is_empty(),
            "Select the folder containing WebApp books"
        );
        let required = bytes
            .saturating_mul(2)
            .saturating_add(largest.saturating_mul(2))
            .saturating_add(16 * 1024 * 1024);
        Ok(Self {
            source,
            workspace,
            id,
            projects,
            inventory: inventory.finalize().into(),
            files,
            bytes,
            required,
            free: free_space(&data)?,
        })
    }
    pub fn source(&self) -> &Path {
        &self.source
    }
    pub fn count(&self) -> usize {
        self.projects.len()
    }
    pub fn publish(
        self,
        validate: impl FnOnce(&Path) -> Result<()>,
        mut checkpoint: impl FnMut(&str) -> Result<()>,
    ) -> Result<PathBuf> {
        let now = Self::inspect(&self.source, &self.workspace)?;
        ensure!(
            now.source == self.source
                && now.id == self.id
                && now.files == self.files
                && now.inventory == self.inventory
                && now.projects == self.projects
                && now.bytes == self.bytes,
            "Library changed. Review the copy again"
        );
        ensure!(
            now.free.is_none_or(|free| free >= now.required),
            "Insufficient space for the backup and editable copy"
        );
        let base = self.workspace.join("Migrations");
        fs::create_dir_all(&base)?;
        tree::absolute_directory(&base)?;
        let stage = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&base)?;
        let backup = stage.path().join("Backup");
        let books = stage.path().join("Books");
        checkpoint("backup")?;
        let manifest = backup_library(&self.source, &backup)?;
        ensure!(verify_backup(&backup)? == manifest, "Backup changed");
        ensure!(
            Self::inspect(&self.source, &self.workspace)?.inventory == self.inventory,
            "Library changed during backup"
        );
        checkpoint("restore")?;
        let restored = restore_library(&backup, &books, RestoreMode::UpgradeToV12)?;
        let mut names = Vec::new();
        for relative in &self.projects {
            checkpoint("validate")?;
            let path = books.join(relative);
            names.push(
                prepare_project(&path)
                    .with_context(|| format!("Cannot convert {}", relative.display()))?,
            );
        }
        database::validate_library(&books, &Tree::scan(&books, true)?)?;
        validate(&books)?;
        let report = serde_json::json!({"schema":1,"library":self.id,"projects":names,"upgrades":restored.upgrades.len(),"files":self.files,"bytes":self.bytes});
        let mut file = fs::File::create_new(stage.path().join("migration.json"))?;
        serde_json::to_writer_pretty(&mut file, &report)?;
        file.sync_all()?;
        drop(file);
        checkpoint("publish")?;
        let dest = base.join(self.id);
        tree::publish(stage.path(), &dest)?;
        Ok(dest.join("Books"))
    }
}

fn writable(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA foreign_keys=ON;PRAGMA synchronous=FULL;PRAGMA journal_mode=DELETE;")?;
    Ok(db)
}
fn setting(db: &Connection, name: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM settings WHERE name=?", [name], |r| {
            r.get(0)
        })
        .optional()?)
}
fn definitions(db: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(db
        .prepare("SELECT name,sql FROM sqlite_schema WHERE type IN ('view','trigger')")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, String>(1)?
                    .split_whitespace()
                    .collect::<String>(),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}
fn prepare_project(root: &Path) -> Result<String> {
    ensure!(
        !root.join(".volume-delete").try_exists()?,
        "Pending volume change"
    );
    let lock = root.join(".project.lock");
    if !lock.try_exists()? {
        fs::File::create_new(lock)?;
    }
    let runs = root.join(".project-runs");
    let catalog_path = runs.join("catalog.sqlite3");
    if !runs.try_exists()? {
        fs::create_dir(&runs)?;
        let db = Connection::open(&catalog_path)?;
        db.execute_batch(include_str!("../../importer/src/catalog.sql"))?;
    }
    let catalog = writable(&catalog_path)?;
    ensure!(
        definitions(&catalog)?.is_empty(),
        "Unexpected catalog trigger or view"
    );
    let mut numbers = catalog
        .prepare("SELECT number FROM runs ORDER BY number")?
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let highest: i64 = catalog.query_row("SELECT highest FROM allocation WHERE id=1", [], |r| {
        r.get(0)
    })?;
    ensure!(
        numbers.first().is_some_and(|n| *n > 0) && numbers.last().is_some_and(|n| *n <= highest),
        "Invalid run allocation"
    );
    // Python retains run 1 on disk even after removing it from the list.
    // Validate the seed without reintroducing the hidden catalog entry.
    if numbers[0] != 1 {
        numbers.insert(0, 1);
    }
    let base = writable(&root.join("project.db"))?;
    let novel = setting(&base, "novel_id")?
        .filter(|s| !s.is_empty())
        .context("Missing novel ID")?;
    let title = catalog
        .query_row(
            "SELECT value FROM metadata WHERE name='project_title'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .or(setting(&base, "project_title")?)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| root.file_name().unwrap().to_string_lossy().into_owned());
    drop(base);
    catalog.execute(
        "INSERT OR REPLACE INTO metadata(name,value) VALUES('project_title',?)",
        [&title],
    )?;
    drop(catalog);
    let template = Connection::open_in_memory()?;
    template.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
    let allowed = definitions(&template)?;
    for run in numbers {
        let output = if run == 1 {
            root.to_owned()
        } else {
            runs.join(format!("run-{run:06}"))
        };
        let file = output.join("project.db");
        let mut hash = Sha256::new();
        std::io::copy(&mut fs::File::open(&file)?, &mut hash)?;
        let stamp = format!("{:x}", hash.finalize());
        let mut db = writable(&file)?;
        let schema = definitions(&db)?;
        ensure!(
            schema.contains_key("active_chapters")
                && schema.iter().all(|(k, v)| allowed.get(k) == Some(v)),
            "Unsupported project trigger or view"
        );
        ensure!(
            setting(&db, "novel_id")?.as_ref() == Some(&novel),
            "Project run identity mismatch"
        );
        ensure!(
            !db.prepare("SELECT 1 FROM settings WHERE name GLOB 'native_*'")?
                .exists([])?,
            "This is already a Native book"
        );
        ensure!(
            !db.prepare(include_str!("../../importer/src/web-copy-busy.sql"))?
                .exists([])?,
            "An unfinished Studio job needs review"
        );
        ensure!(!db.prepare("SELECT 1 FROM volumes v WHERE (SELECT count(*) FROM volume_runs WHERE volume_id=v.id AND active=1)<>1 OR (SELECT count(*) FROM volume_runs WHERE volume_id=v.id AND main=1)<>1")?.exists([])?,"Invalid volume selection");
        ensure!(
            !db.prepare("SELECT 1 FROM characters WHERE novel_id IS NOT ? OR public_id='' ")?
                .exists([&novel])?,
            "Invalid character identity"
        );
        // SQLite length(text) walks the UTF-8 string. Materialize once per
        // chapter so checking thousands of passages never rescans the book.
        ensure!(
            !db.prepare(
                "WITH sizes AS MATERIALIZED (SELECT id,length(text) AS size FROM chapters)
                SELECT 1 FROM (
                    SELECT s.start,s.end,c.size,
                           lag(s.end) OVER (PARTITION BY s.chapter ORDER BY s.start) AS previous
                    FROM spans s JOIN sizes c ON c.id=s.chapter
                ) WHERE start<0 OR end<=start OR end>size OR start<previous"
            )?
            .exists([])?,
            "Invalid passage boundaries"
        );
        let tx = db.transaction()?;
        // Python grants are not authorizations for Native. Keep them only in Backup.
        tx.execute_batch("DELETE FROM consent;")?;
        tx.execute("INSERT OR REPLACE INTO settings(name,value) VALUES('project_title',?),('native_workspace','web-copy-v1'),('native_production',?)",params![title,stamp])?;
        tx.commit()?;
        db.close().map_err(|(_, e)| e)?;
    }
    Ok(title)
}
