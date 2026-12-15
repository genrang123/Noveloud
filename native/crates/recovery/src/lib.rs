//! Backup and recovery for a closed, local test library.

mod adoption;
pub use adoption::Adoption;
mod database;
mod tree;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tree::{Kind, Tree};

const FORMAT: u32 = 1;
const MANIFEST: &str = "manifest.json";
const PAYLOAD: &str = "library";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    /// Slash-separated paths relative to the library root.
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Entry {
    Directory,
    File {
        bytes: u64,
        sha256: String,
        modified: Timestamp,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Timestamp {
    seconds: u64,
    nanos: u32,
    before_epoch: bool,
}

impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        let (duration, before_epoch) = match time.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(duration) => (duration, false),
            Err(error) => (error.duration(), true),
        };
        Self {
            seconds: duration.as_secs(),
            nanos: duration.subsec_nanos(),
            before_epoch,
        }
    }
}

impl Timestamp {
    fn time(&self) -> Result<SystemTime> {
        ensure!(self.nanos < 1_000_000_000, "Invalid manifest timestamp");
        let duration = Duration::new(self.seconds, self.nanos);
        let epoch = SystemTime::UNIX_EPOCH;
        let time = if self.before_epoch {
            epoch.checked_sub(duration)
        } else {
            epoch.checked_add(duration)
        };
        time.context("Manifest timestamp is outside the file time range")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RestoreMode {
    #[default]
    Exact,
    UpgradeToV12,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaUpgrade {
    pub path: PathBuf,
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreReport {
    /// Manifest of the final restored tree, after any requested upgrades.
    pub manifest: Manifest,
    pub upgrades: Vec<SchemaUpgrade>,
}

/// Back up a closed test library to a new directory containing `manifest.json` and `library/`.
/// Holds existing project locks and copies SQLite state through SQLite's Backup API.
pub fn backup_library(source: &Path, destination: &Path) -> Result<Manifest> {
    backup(source, destination, false)
}

/// The workspace keeps downloadable models and private Python in TTS/v1.
pub fn backup_workspace(source: &Path, destination: &Path) -> Result<Manifest> {
    backup(source, destination, true)
}

// Embedded migration backups have their own signed-off hashes and may contain
// pre-v12 databases. A second SQLite snapshot or upgrade would break rollback.
fn embedded_backup(path: &Path) -> bool {
    let mut parts = path.iter();
    parts.next().is_some_and(|p| p == "Migrations")
        && parts
            .next()
            .and_then(|p| p.to_str())
            .is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        && parts.next().is_some_and(|p| p == "Backup")
}
fn verify_embedded(root: &Path, tree: &Tree) -> Result<()> {
    for (relative, kind) in &tree.0 {
        if *kind == Kind::Directory
            && embedded_backup(relative)
            && relative.components().count() == 3
        {
            verify_backup(&root.join(relative)).context("Invalid rollback copy in workspace")?;
        }
    }
    Ok(())
}
fn backup(source: &Path, destination: &Path, workspace: bool) -> Result<Manifest> {
    let (source, destination, parent) = tree::operation_paths(source, destination)?;
    let scan = || Tree::inventory(&source, false, workspace);
    let inventory = scan()?;
    let locks = inventory.lock_projects(&source)?;
    ensure!(
        inventory == scan()?,
        "Library inventory changed while acquiring project locks"
    );
    let stage = tempfile::tempdir_in(parent)?;
    let payload = stage.path().join(PAYLOAD);
    fs::create_dir(&payload)?;
    for (relative, kind) in &inventory.0 {
        let input = source.join(relative);
        let output = payload.join(relative);
        let result = match kind {
            Kind::Directory => fs::create_dir(&output).map_err(Into::into),
            Kind::Database if embedded_backup(relative) => {
                tree::copy_file(&tree::open_file(&input, false)?, &output, None)
            }
            Kind::Database => database::snapshot(&input, &output, stage.path()),
            Kind::Sidecar => continue,
            Kind::ProjectLock => tree::copy_file(&locks[relative], &output, None),
            Kind::File => tree::copy_file(&tree::open_file(&input, false)?, &output, None),
        };
        result.with_context(|| format!("Backing up {}", relative.display()))?;
    }
    ensure!(
        inventory == scan()?,
        "Library inventory changed during backup"
    );
    let snapshot = Tree::scan(&payload, true)?;
    verify_embedded(&payload, &snapshot)?;
    database::validate_library(&payload, &snapshot)?;
    let manifest = snapshot.manifest(&payload)?;
    let mut output = BufWriter::new(File::create_new(stage.path().join(MANIFEST))?);
    serde_json::to_writer_pretty(&mut output, &manifest)?;
    output.write_all(b"\n")?;
    output.flush()?;
    output.get_ref().sync_all()?;
    drop(output);
    tree::publish(stage.path(), &destination)?;
    Ok(manifest)
}

/// Check the full backup inventory, SHA-256 digests, and SQLite databases.
pub fn verify_backup(backup: &Path) -> Result<Manifest> {
    let backup = tree::absolute_directory(backup)?;
    let (payload, manifest, inventory) = read_backup(&backup)?;
    let actual = inventory.manifest(&payload)?;
    // The manifest is also the source of restored media mtimes. This allows a
    // verified backup to be moved with a tool that doesn't preserve mtimes.
    for (name, entry) in &manifest.entries {
        match (entry, &actual.entries[name]) {
            (
                Entry::File {
                    bytes,
                    sha256,
                    modified,
                },
                Entry::File {
                    bytes: actual_bytes,
                    sha256: actual_sha256,
                    ..
                },
            ) => {
                ensure!(
                    bytes == actual_bytes && sha256 == actual_sha256,
                    "Backup file contents differ from manifest: {name}"
                );
                modified
                    .time()
                    .with_context(|| format!("Checking timestamp of {name}"))?;
            }
            (Entry::Directory, Entry::Directory) => (),
            _ => anyhow::bail!("Backup file type differs from manifest: {name}"),
        }
    }
    database::validate_library(&payload, &inventory)?;
    Ok(manifest)
}

/// Verify and restore into a new directory. Optional upgrades run only in staging.
/// A validation or upgrade error leaves the backup and final destination untouched.
pub fn restore_library(
    backup: &Path,
    destination: &Path,
    mode: RestoreMode,
) -> Result<RestoreReport> {
    let (backup, destination, parent) = tree::operation_paths(backup, destination)?;
    let (payload, expected, inventory) = read_backup(&backup)?;
    let stage = tempfile::tempdir_in(parent)?;
    for (relative, kind) in &inventory.0 {
        let output = stage.path().join(relative);
        let entry = &expected.entries[&tree::manifest_name(relative)?];
        match (kind, entry) {
            (Kind::Directory, Entry::Directory) => fs::create_dir(&output)?,
            (Kind::File | Kind::Database | Kind::ProjectLock, Entry::File { modified, .. }) => {
                let input = tree::open_file(&payload.join(relative), false)?;
                tree::copy_file(&input, &output, Some(modified.time()?))
                    .with_context(|| format!("Restoring {}", relative.display()))?;
            }
            _ => anyhow::bail!(
                "Backup file type differs from manifest: {}",
                relative.display()
            ),
        }
    }
    let mut manifest = inventory.manifest(stage.path())?;
    for (name, entry) in &expected.entries {
        ensure!(
            &manifest.entries[name] == entry,
            "Restored file differs from manifest: {name}"
        );
    }
    database::validate_library(stage.path(), &inventory)?;
    let upgrades = match mode {
        RestoreMode::Exact => Vec::new(),
        RestoreMode::UpgradeToV12 => database::upgrade_library(stage.path(), &inventory)?,
    };
    if !upgrades.is_empty() {
        let upgraded_inventory = Tree::scan(stage.path(), true)?;
        ensure!(
            inventory == upgraded_inventory,
            "Upgrade changed the file inventory"
        );
        manifest = upgraded_inventory.manifest(stage.path())?;
    }
    verify_embedded(stage.path(), &inventory)?;
    tree::publish(stage.path(), &destination)?;
    Ok(RestoreReport { manifest, upgrades })
}

fn read_backup(backup: &Path) -> Result<(PathBuf, Manifest, Tree)> {
    let input = tree::open_file(&backup.join(MANIFEST), false)?;
    let manifest: Manifest = serde_json::from_reader(BufReader::new(input))?;
    ensure!(
        manifest.format == FORMAT,
        "Unsupported library backup format"
    );
    let payload = backup.join(PAYLOAD);
    let inventory = Tree::scan(&payload, true)?;
    let names: Vec<String> = inventory
        .0
        .keys()
        .map(|path| tree::manifest_name(path))
        .collect::<Result<_>>()?;
    ensure!(
        names.len() == manifest.entries.len()
            && names.iter().all(|name| manifest.entries.contains_key(name)),
        "Backup inventory differs from manifest"
    );
    Ok((payload, manifest, inventory))
}
