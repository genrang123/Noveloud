use crate::{Entry, FORMAT, Manifest};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, FileTimes, Metadata},
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

pub(crate) const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Directory,
    File,
    Database,
    Sidecar,
    ProjectLock,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Tree(pub(crate) BTreeMap<PathBuf, Kind>);

pub(crate) fn is_database(name: &str) -> bool {
    [
        "project.db",
        "catalog.sqlite3",
        "token-usage.db",
        "library.db",
        "checkpoint.sqlite3",
        "attempts.sqlite3",
        "receipts.sqlite3",
        "index.sqlite3",
        "reading.sqlite3",
    ]
    .iter()
    .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

fn sidecar_base(name: &str) -> Option<&str> {
    SQLITE_SIDECARS.iter().find_map(|suffix| {
        let (database, ending) = name.split_at_checked(name.len().checked_sub(suffix.len())?)?;
        (ending.eq_ignore_ascii_case(suffix) && is_database(database)).then_some(database)
    })
}

fn checked_metadata(path: &Path) -> Result<Metadata> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("Reading {}", path.display()))?;
    ensure!(!meta.is_symlink(), "Symbolic link: {}", path.display());
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse point: {}",
            path.display()
        );
    }
    Ok(meta)
}

fn check_directory(path: &Path) -> Result<()> {
    ensure!(
        checked_metadata(path)?.is_dir(),
        "Expected a directory: {}",
        path.display()
    );
    Ok(())
}

fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.as_os_str().is_empty() && !path.components().any(|part| part == Component::ParentDir),
        "Use a path without parent traversal: {}",
        path.display()
    );
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        ensure!(
            path.has_root()
                && matches!(
                    prefix.kind(),
                    Prefix::Disk(_)
                        | Prefix::VerbatimDisk(_)
                        | Prefix::UNC(_, _)
                        | Prefix::VerbatimUNC(_, _)
                ),
            "Expected a drive or UNC path"
        );
    }
    Ok(std::path::absolute(path)?)
}

pub(crate) fn absolute_directory(path: &Path) -> Result<PathBuf> {
    let path = absolute(path)?;
    // Check from the root down so metadata lookups don't traverse an unchecked link.
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        check_directory(ancestor)?;
    }
    Ok(path)
}

pub(crate) fn operation_paths(
    source: &Path,
    destination: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let source = absolute_directory(source)?;
    let destination = absolute(destination)?;
    let parent = absolute_directory(destination.parent().context("Destination has no parent")?)?;
    absent(&destination)?;
    ensure!(
        !fs::canonicalize(&parent)?.starts_with(fs::canonicalize(&source)?),
        "Destination is inside the input directory"
    );
    Ok((source, destination, parent))
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => anyhow::bail!("Destination already exists: {}", path.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("Checking {}", path.display())),
    }
}

pub(crate) fn publish(staging: &Path, destination: &Path) -> Result<()> {
    absolute_directory(destination.parent().context("Destination has no parent")?)?;
    absent(destination)?;
    // Windows directory rename fails if a directory already exists at the destination.
    fs::rename(staging, destination)
        .with_context(|| format!("Publishing {}", destination.display()))
}

pub(crate) fn manifest_name(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for part in path.components() {
        let Component::Normal(part) = part else {
            anyhow::bail!("Invalid relative path: {}", path.display());
        };
        let name = part.to_str().context("Backup paths must be Unicode")?;
        ensure!(
            !name.contains(['\\', ':']),
            "Invalid backup path: {}",
            path.display()
        );
        parts.push(name);
    }
    Ok(parts.join("/"))
}

impl Tree {
    pub(crate) fn scan(root: &Path, standalone: bool) -> Result<Self> {
        Self::inventory(root, standalone, false)
    }

    pub(crate) fn inventory(root: &Path, standalone: bool, workspace: bool) -> Result<Self> {
        check_directory(root)?;
        let mut entries = BTreeMap::new();
        let mut pending = vec![PathBuf::new()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(root.join(&directory))? {
                let entry = entry?;
                let relative = directory.join(entry.file_name());
                manifest_name(&relative)?;
                let meta = checked_metadata(&entry.path())?;
                let name = entry.file_name();
                let name = name.to_str().context("Backup paths must be Unicode")?;
                // Only a full Native workspace backup omits the managed runtime.
                // Keep user voices and unrelated TTS folders, including books named TTS.
                if workspace
                    && directory.as_os_str().eq_ignore_ascii_case("TTS")
                    && name.eq_ignore_ascii_case("v1")
                {
                    ensure!(meta.is_dir(), "Invalid TTS runtime");
                    continue;
                }
                let kind = if is_database(name) {
                    ensure!(
                        meta.is_file(),
                        "Expected database file: {}",
                        relative.display()
                    );
                    Kind::Database
                } else if sidecar_base(name).is_some() {
                    ensure!(
                        meta.is_file() && !standalone,
                        "Unexpected SQLite sidecar: {}",
                        relative.display()
                    );
                    Kind::Sidecar
                } else if name.eq_ignore_ascii_case(".project.lock") {
                    ensure!(
                        meta.is_file(),
                        "Expected project lock file: {}",
                        relative.display()
                    );
                    Kind::ProjectLock
                } else if meta.is_dir() {
                    pending.push(relative.clone());
                    Kind::Directory
                } else {
                    ensure!(
                        meta.is_file(),
                        "Expected regular file: {}",
                        relative.display()
                    );
                    Kind::File
                };
                entries.insert(relative, kind);
            }
        }
        for (path, kind) in &entries {
            if *kind == Kind::Sidecar {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("Invalid sidecar name")?;
                let database =
                    path.with_file_name(sidecar_base(name).context("Invalid sidecar name")?);
                ensure!(
                    entries.get(&database) == Some(&Kind::Database),
                    "SQLite sidecar without its database: {}",
                    path.display()
                );
            }
        }
        Ok(Self(entries))
    }

    pub(crate) fn lock_projects(&self, root: &Path) -> Result<BTreeMap<PathBuf, File>> {
        self.0
            .iter()
            .filter(|(_, kind)| **kind == Kind::ProjectLock)
            .map(|(path, _)| {
                let file = open_file(&root.join(path), true)?;
                file.try_lock()
                    .with_context(|| format!("Project is busy: {}", path.display()))?;
                Ok((path.clone(), file))
            })
            .collect()
    }

    pub(crate) fn manifest(&self, root: &Path) -> Result<Manifest> {
        let entries = self
            .0
            .iter()
            .map(|(path, kind)| {
                let name = manifest_name(path)?;
                let entry = match kind {
                    Kind::Directory => Entry::Directory,
                    Kind::Sidecar => anyhow::bail!("Unexpected sidecar in backup: {name}"),
                    Kind::File | Kind::Database | Kind::ProjectLock => {
                        let mut file = open_file(&root.join(path), false)?;
                        let meta = file.metadata()?;
                        let mut hasher = Sha256::new();
                        let bytes = io::copy(&mut file, &mut hasher)?;
                        ensure!(
                            bytes == meta.len(),
                            "File length changed while reading: {name}"
                        );
                        Entry::File {
                            bytes,
                            sha256: format!("{:x}", hasher.finalize()),
                            modified: meta.modified()?.into(),
                        }
                    }
                };
                Ok((name, entry))
            })
            .collect::<Result<_>>()?;
        Ok(Manifest {
            format: FORMAT,
            entries,
        })
    }
}

pub(crate) fn open_file(path: &Path, for_lock: bool) -> Result<File> {
    ensure!(
        checked_metadata(path)?.is_file(),
        "Expected a regular file: {}",
        path.display()
    );
    let mut options = File::options();
    options.read(true);
    if for_lock {
        options.write(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let sharing = if for_lock {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ
        };
        options
            .share_mode(sharing)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(path)
        .with_context(|| format!("Opening {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file(),
        "Expected a regular file: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The handle and output pointer stay valid for this synchronous call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Reparse point: {}",
            path.display()
        );
        ensure!(
            info.nNumberOfLinks == 1,
            "Hard-linked file: {}",
            path.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Hard-linked file: {}", path.display());
    }
    Ok(file)
}

pub(crate) fn copy_file(
    mut input: &File,
    output: &Path,
    modified: Option<SystemTime>,
) -> Result<()> {
    let metadata = input.metadata()?;
    let mut file = File::create_new(output)?;
    let bytes = io::copy(&mut input, &mut file)?;
    ensure!(bytes == metadata.len(), "File length changed while copying");
    let modified = modified.map_or_else(|| metadata.modified(), Ok)?;
    file.set_times(FileTimes::new().set_modified(modified))?;
    file.sync_all()?;
    ensure!(
        file.metadata()?.modified()? == modified,
        "Destination cannot preserve file modification time"
    );
    Ok(())
}
