//! Safe Windows user-local paths, reparse-point guards, atomic staging, and install locks.

use crate::error::{Result, RuntimeError};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const INCOMPLETE_MARKER: &str = ".installer-incomplete";
const READY_MARKER: &str = ".installer-ready.json";
const LOCKS_DIR: &str = ".locks";
const STAGING_DIR: &str = ".stg";

static IN_PROCESS_LOCKS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Default user-local runtime root: `%LOCALAPPDATA%\StoryAudiobook\runtime` on Windows
/// (or platform local data dir fallback). Never uses system-wide directories.
pub fn default_user_runtime_root() -> Result<PathBuf> {
    let base = dirs::data_local_dir().ok_or_else(|| {
        RuntimeError::UnsafePath("Unable to resolve user local application data directory".into())
    })?;
    clean_absolute(&base.join("StoryAudiobook").join("runtime"))
}

/// Default user-local OmniVoice voice preset directory outside any model directory.
pub fn default_user_voice_dir(runtime_root: &Path) -> Result<PathBuf> {
    let abs = clean_absolute(runtime_root)?;
    Ok(abs.join("omnivoice-voices"))
}

/// Marker filename written while an environment is partially provisioned.
pub fn incomplete_marker_name() -> &'static str {
    INCOMPLETE_MARKER
}

/// Marker filename written when an environment/model install finishes verification.
pub fn ready_marker_name() -> &'static str {
    READY_MARKER
}

/// Converts `path` to an absolute path without a `\\?\` prefix for regular drive paths.
pub fn clean_absolute(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(RuntimeError::UnsafePath("Path must not be empty".into()));
    }
    let abs = std::path::absolute(path).map_err(|e| RuntimeError::io(path, e))?;
    #[cfg(windows)]
    {
        if let Some(s) = abs.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with(r"UNC\")
        {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(abs)
}

/// Returns a Windows extended-length path (`\\?\...`) when approaching `MAX_PATH`.
pub fn extended_fs_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if raw.starts_with(r"\\?\") || raw.len() < 230 {
            return path.to_path_buf();
        }
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let abs_str = abs.to_string_lossy();
        if abs_str.starts_with(r"\\?\") {
            return abs;
        }
        if let Some(unc) = abs_str.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{unc}"));
        }
        PathBuf::from(format!(r"\\?\{abs_str}"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Validates a slash-separated relative manifest path against traversal and Windows reserved names.
pub fn validate_rel_path(rel_path: &str) -> Result<String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b == 0 || b < 0x20)
    {
        return Err(RuntimeError::UnsafePath(format!(
            "Invalid manifest relative path: {rel_path:?}"
        )));
    }
    let mut normalized = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(RuntimeError::UnsafePath(format!(
                "Unsafe path segment in {rel_path:?}"
            )));
        }
        if is_windows_reserved_name(segment) {
            return Err(RuntimeError::UnsafePath(format!(
                "Windows reserved filename in {rel_path:?}"
            )));
        }
        normalized.push(segment);
    }
    if normalized.is_empty() {
        return Err(RuntimeError::UnsafePath(format!(
            "Empty manifest relative path: {rel_path:?}"
        )));
    }
    Ok(normalized.join("/"))
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Checks that `path` (if it exists) is not a symbolic link or Windows reparse point/junction.
pub fn check_no_reparse_point(path: &Path) -> Result<()> {
    let fs_path = extended_fs_path(path);
    match fs::symlink_metadata(&fs_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(RuntimeError::UnsafePath(format!(
                    "Symbolic link rejected: {}",
                    path.display()
                )));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(RuntimeError::UnsafePath(format!(
                        "Windows reparse point/junction rejected: {}",
                        path.display()
                    )));
                }
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(RuntimeError::io(path, err)),
    }
}

/// Validates that `root` and all existing ancestors up to root do not traverse symlinks/reparse points.
pub fn ensure_safe_root_ancestors(root: &Path) -> Result<PathBuf> {
    let abs = clean_absolute(root)?;
    if abs.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(RuntimeError::UnsafePath(format!(
            "Parent traversal in root path: {}",
            root.display()
        )));
    }
    let mut ancestors: Vec<&Path> = abs.ancestors().collect();
    ancestors.reverse();
    for anc in ancestors {
        check_no_reparse_point(anc)?;
    }
    Ok(abs)
}

/// Creates a directory and validates it is a real directory without reparse points.
pub fn ensure_safe_dir(path: &Path) -> Result<()> {
    check_no_reparse_point(path)?;
    let fs_path = extended_fs_path(path);
    if fs_path.exists() {
        let meta = fs::symlink_metadata(&fs_path).map_err(|e| RuntimeError::io(path, e))?;
        if !meta.is_dir() {
            return Err(RuntimeError::UnsafePath(format!(
                "Expected directory, found non-directory: {}",
                path.display()
            )));
        }
        return Ok(());
    }
    fs::create_dir_all(&fs_path).map_err(|e| RuntimeError::io(path, e))?;
    check_no_reparse_point(path)
}

/// Joins a validated slash-separated relative path onto `base` safely.
pub fn safe_join_rel(base: &Path, rel_path: &str) -> Result<PathBuf> {
    let clean = validate_rel_path(rel_path)?;
    let mut out = base.to_path_buf();
    for seg in clean.split('/') {
        out.push(seg);
        check_no_reparse_point(&out)?;
    }
    Ok(out)
}

/// Locates an existing Python interpreter inside a venv directory.
pub fn existing_venv_python(env_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        env_dir.join("Scripts").join("python.exe"),
        env_dir.join("bin").join("python"),
        env_dir.join("bin").join("python3"),
    ];
    candidates
        .into_iter()
        .find(|p| extended_fs_path(p).is_file())
}

/// Expected Python interpreter path inside a managed venv directory for the host OS.
pub fn managed_venv_python(env_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        env_dir.join("Scripts").join("python.exe")
    } else {
        env_dir.join("bin").join("python")
    }
}

/// Returns candidate `site-packages` directories adjacent to a Python executable.
pub fn site_packages_dirs(python_path: &Path) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(parent) = python_path.parent() {
        bases.push(parent.to_path_buf());
        if let Some(grand) = parent.parent() {
            bases.push(grand.to_path_buf());
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for base in bases {
        let win_site = base.join("Lib").join("site-packages");
        if win_site.is_dir() && seen.insert(win_site.clone()) {
            out.push(win_site);
        }
        let lib_dir = base.join("lib");
        if let Ok(entries) = fs::read_dir(&lib_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("python") {
                    let sp = entry.path().join("site-packages");
                    if sp.is_dir() && seen.insert(sp.clone()) {
                        out.push(sp);
                    }
                }
            }
        }
    }
    out
}

/// Atomically replaces `target` with `staged`, syncing file data first.
pub fn atomic_publish_file(staged: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        ensure_safe_dir(parent)?;
    }
    check_no_reparse_point(target)?;
    let staged_fs = extended_fs_path(staged);
    let target_fs = extended_fs_path(target);

    if let Ok(file) = File::open(&staged_fs) {
        let _ = file.sync_all();
    }

    match fs::rename(&staged_fs, &target_fs) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            // Cross-volume or locked target fallback: copy into temporary sibling and rename.
            let parent = target.parent().ok_or_else(|| {
                RuntimeError::UnsafePath(format!("Target has no parent: {}", target.display()))
            })?;
            let tmp_name = format!(
                ".pub-{}-{}",
                target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file"),
                std::process::id()
            );
            let tmp_path = parent.join(tmp_name);
            let tmp_fs = extended_fs_path(&tmp_path);
            let _ = fs::remove_file(&tmp_fs);
            fs::copy(&staged_fs, &tmp_fs).map_err(|_| RuntimeError::io(target, rename_err))?;
            if let Ok(f) = File::open(&tmp_fs) {
                let _ = f.sync_all();
            }
            if let Err(err) = fs::rename(&tmp_fs, &target_fs) {
                let _ = fs::remove_file(&tmp_fs);
                return Err(RuntimeError::io(target, err));
            }
            let _ = fs::remove_file(&staged_fs);
            Ok(())
        }
    }
}

/// Atomically swaps `staged_dir` into `target_dir` with rollback if replacement fails.
pub fn atomic_publish_dir_swap(staged_dir: &Path, target_dir: &Path) -> Result<()> {
    if let Some(parent) = target_dir.parent() {
        ensure_safe_dir(parent)?;
    }
    check_no_reparse_point(target_dir)?;

    let staged_fs = extended_fs_path(staged_dir);
    let target_fs = extended_fs_path(target_dir);
    let mut backup_dir: Option<PathBuf> = None;

    if target_fs.exists() {
        let parent = target_dir.parent().ok_or_else(|| {
            RuntimeError::UnsafePath(format!("Target has no parent: {}", target_dir.display()))
        })?;
        let name = target_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("dir");
        let backup = parent.join(format!(".{name}-backup-{}", unique_suffix()));
        let backup_fs = extended_fs_path(&backup);
        fs::rename(&target_fs, &backup_fs).map_err(|e| RuntimeError::io(target_dir, e))?;
        backup_dir = Some(backup);
    }

    if let Err(err) = fs::rename(&staged_fs, &target_fs) {
        if let Some(ref backup) = backup_dir {
            let backup_fs = extended_fs_path(backup);
            if backup_fs.exists() && !target_fs.exists() {
                let _ = fs::rename(&backup_fs, &target_fs);
            }
        }
        return Err(RuntimeError::io(target_dir, err));
    }

    if let Some(backup) = backup_dir {
        let _ = fs::remove_dir_all(extended_fs_path(&backup));
    }
    Ok(())
}

/// Removes stale temporary staging directories left by crashed installs.
pub fn cleanup_stale_staging(root: &Path) -> Result<usize> {
    let stg = root.join(STAGING_DIR);
    let stg_fs = extended_fs_path(&stg);
    if !stg_fs.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in fs::read_dir(&stg_fs).map_err(|e| RuntimeError::io(&stg, e))? {
        let entry = entry.map_err(|e| RuntimeError::io(&stg, e))?;
        let p = entry.path();
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
            removed += 1;
        } else if p.is_file() {
            let _ = fs::remove_file(&p);
            removed += 1;
        }
    }
    if fs::read_dir(&stg_fs)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir(&stg_fs);
    }
    Ok(removed)
}

/// Creates a scoped temporary staging directory under `<root>/.stg/` and deletes it on drop.
pub struct StagingDir {
    stg_root: PathBuf,
    dir: Option<tempfile::TempDir>,
}

impl StagingDir {
    pub fn new(runtime_root: &Path) -> Result<Self> {
        let stg_root = runtime_root.join(STAGING_DIR);
        ensure_safe_dir(&stg_root)?;
        let dir = tempfile::Builder::new()
            .prefix("stage-")
            .tempdir_in(extended_fs_path(&stg_root))
            .map_err(|e| RuntimeError::io(&stg_root, e))?;
        Ok(Self {
            stg_root,
            dir: Some(dir),
        })
    }

    pub fn path(&self) -> &Path {
        self.dir
            .as_ref()
            .expect("StagingDir accessed before drop")
            .path()
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        // Drop TempDir first so .stg is empty before attempting to remove it.
        drop(self.dir.take());
        if let Ok(mut entries) = fs::read_dir(extended_fs_path(&self.stg_root))
            && entries.next().is_none()
        {
            let _ = fs::remove_dir(extended_fs_path(&self.stg_root));
        }
    }
}

/// Exclusive in-process + OS file lock per `(runtime_root, engine)`.
pub struct InstallLock {
    key: String,
    _file: File,
}

impl InstallLock {
    pub fn acquire(runtime_root: &Path, engine: &str) -> Result<Self> {
        let root_abs = ensure_safe_root_ancestors(runtime_root)?;
        ensure_safe_dir(&root_abs)?;
        let lock_dir = root_abs.join(LOCKS_DIR);
        ensure_safe_dir(&lock_dir)?;
        let lock_path = lock_dir.join(format!("install-{engine}.lock"));
        check_no_reparse_point(&lock_path)?;

        let canonical_root =
            fs::canonicalize(extended_fs_path(&root_abs)).unwrap_or_else(|_| root_abs.clone());
        let key = format!(
            "{}::{}",
            canonical_root.to_string_lossy().to_ascii_lowercase(),
            engine
        );

        {
            let mut guard = IN_PROCESS_LOCKS
                .lock()
                .map_err(|_| RuntimeError::LockBusy {
                    engine: engine.to_string(),
                })?;
            if !guard.insert(key.clone()) {
                return Err(RuntimeError::LockBusy {
                    engine: engine.to_string(),
                });
            }
        }

        let file = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(extended_fs_path(&lock_path))
        {
            Ok(f) => f,
            Err(err) => {
                release_in_process_key(&key);
                return Err(RuntimeError::io(&lock_path, err));
            }
        };

        if let Err(err) = lock_file_exclusive(&file, engine) {
            release_in_process_key(&key);
            return Err(err);
        }

        Ok(Self { key, _file: file })
    }
}

impl Drop for InstallLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
            use windows_sys::Win32::System::IO::OVERLAPPED;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            // SAFETY: file handle is valid and locked for byte 0..1.
            unsafe {
                let _ = UnlockFileEx(self._file.as_raw_handle(), 0, 1, 0, &mut overlapped);
            }
        }
        release_in_process_key(&self.key);
    }
}

fn release_in_process_key(key: &str) {
    if let Ok(mut guard) = IN_PROCESS_LOCKS.lock() {
        guard.remove(key);
    }
}

#[cfg(windows)]
fn lock_file_exclusive(file: &File, engine: &str) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    // SAFETY: valid file handle, non-blocking exclusive lock on first byte.
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok == 0 {
        return Err(RuntimeError::LockBusy {
            engine: engine.to_string(),
        });
    }
    Ok(())
}

#[cfg(not(windows))]
fn lock_file_exclusive(_file: &File, _engine: &str) -> Result<()> {
    Ok(())
}

fn unique_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}-{:x}", std::process::id(), nanos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validates_relative_paths_and_rejects_traversal_and_reserved() {
        assert_eq!(validate_rel_path("onnx/tts.json").unwrap(), "onnx/tts.json");
        assert!(validate_rel_path("").is_err());
        assert!(validate_rel_path("/abs/path").is_err());
        assert!(validate_rel_path(r"a\b").is_err());
        assert!(validate_rel_path("../escape").is_err());
        assert!(validate_rel_path("a/../b").is_err());
        assert!(validate_rel_path("C:foo").is_err());
        assert!(validate_rel_path("CON.txt").is_err());
        assert!(validate_rel_path("dir/nul").is_err());
    }

    #[test]
    fn install_lock_blocks_concurrent_acquire_until_drop() {
        let tmp = TempDir::new().unwrap();
        let lock1 = InstallLock::acquire(tmp.path(), "vieneu").unwrap();
        let err = InstallLock::acquire(tmp.path(), "vieneu").err().unwrap();
        assert!(matches!(err, RuntimeError::LockBusy { .. }));
        // Different engine in same root succeeds.
        let lock_other = InstallLock::acquire(tmp.path(), "kokoro").unwrap();
        drop(lock_other);
        drop(lock1);
        let lock2 = InstallLock::acquire(tmp.path(), "vieneu").unwrap();
        drop(lock2);
    }

    #[test]
    fn atomic_dir_swap_replaces_and_cleans_backup() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("models/eSpeakNG");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("old.txt"), b"old").unwrap();

        let staged = tmp.path().join("staged");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();

        atomic_publish_dir_swap(&staged, &target).unwrap();
        assert!(!target.join("old.txt").exists());
        assert_eq!(fs::read(target.join("new.txt")).unwrap(), b"new");
    }
}
