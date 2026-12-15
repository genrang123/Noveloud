use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path},
};

pub(crate) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(!meta.is_symlink(), "Symbolic link: {}", path.display());
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & 0x400 == 0,
                    "Reparse point: {}",
                    path.display()
                );
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Inspecting {}", path.display())),
    }
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    ensure!(
        metadata(path)?.is_some_and(|m| m.is_dir()),
        "Expected directory: {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn create_directory(path: &Path) -> Result<()> {
    if metadata(path)?.is_none() {
        fs::create_dir(path)?;
        sync_directory(path.parent().context("Missing parent directory")?)?;
    }
    directory(path)
}

pub(crate) fn open_file(path: &Path) -> Result<File> {
    ensure!(
        metadata(path)?.is_some_and(|m| m.is_file()),
        "Expected regular file: {}",
        path.display()
    );
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    Ok(options.open(path)?)
}

pub(crate) fn single_link(path: &Path) -> Result<()> {
    // A normal sharing mode allows this check on a database with SQLite readers.
    ensure!(
        metadata(path)?.is_some_and(|m| m.is_file()),
        "Expected regular file: {}",
        path.display()
    );
    let file = File::open(path)?;
    ensure!(
        file_links(&file)? == 1,
        "Multiple hard links: {}",
        path.display()
    );
    Ok(())
}

#[cfg(windows)]
fn windows_info(
    file: &File,
) -> Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: Both buffers are valid for this synchronous call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(info)
}

#[cfg(windows)]
fn file_links(file: &File) -> Result<u64> {
    Ok(windows_info(file)?.nNumberOfLinks.into())
}

#[cfg(unix)]
fn file_links(file: &File) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

/// Match Python's st_dev and st_ino fields in pending append manifests.
#[cfg(windows)]
pub(crate) fn file_identity(file: &File) -> Result<(u64, u128)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_ID_INFO::default();
    // SAFETY: The handle is borrowed and the stack buffer is sized for FILE_ID_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } != 0
    {
        return Ok((
            info.VolumeSerialNumber,
            u128::from_le_bytes(info.FileId.Identifier),
        ));
    }
    let info = windows_info(file)?;
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow),
    ))
}

#[cfg(unix)]
pub(crate) fn file_identity(file: &File) -> Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino().into()))
}

pub(crate) fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

pub(crate) fn database_path(path: &Path) -> Result<()> {
    directory(path.parent().context("Missing database directory")?)?;
    single_link(path)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let sidecar = Path::new(&name);
        if metadata(sidecar)?.is_some() {
            single_link(sidecar)?;
        }
    }
    Ok(())
}

pub(crate) fn sha256(mut input: impl Read) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(crate) fn relative_string(root: &Path, path: &Path) -> Result<String> {
    path.strip_prefix(root)?
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str().context("Non-Unicode fixture path"),
            _ => anyhow::bail!("Invalid fixture path"),
        })
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}
