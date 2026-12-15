//! Shared per-user data selection for Setup, Studio, portable and the TTS worker.
use anyhow::{Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const NAME: &str = "StoryAudiobookNative";
const MARKER: &str = ".storyaudiobook-data-v1";
const SIGNATURE: &[u8] = b"StoryAudiobook Native data v1";

#[cfg(windows)]
pub fn registry_string(key: &str, name: &str) -> Result<Option<String>> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            sub: *const u16,
            name: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut u16,
            bytes: *mut u32,
        ) -> i32;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let key = wide(key);
    let name = wide(name);
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // HKCU, REG_SZ only. Never treat a corrupt value or inaccessible key as absent.
    let status = unsafe {
        RegGetValueW(
            -2147483647,
            key.as_ptr(),
            name.as_ptr(),
            2,
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    if status == 2 {
        return Ok(None);
    }
    ensure!(
        status == 0 && size >= 2 && size.is_multiple_of(2),
        "Cannot read data location"
    );
    let units = &buf[..size as usize / 2 - 1];
    ensure!(!units.contains(&0), "Invalid registry path");
    Ok(Some(String::from_utf16(units)?))
}
#[cfg(not(windows))]
pub fn registry_string(_: &str, _: &str) -> Result<Option<String>> {
    Ok(None)
}

pub fn saved() -> Result<Option<String>> {
    registry_string(r"Software\StoryAudiobook\NativePreview", "DataRoot")
}

fn reserved(segment: &str) -> bool {
    let upper = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((upper.starts_with("COM") || upper.starts_with("LPT"))
        && matches!(
            &upper[3..],
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        ))
}
fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 1024 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}
fn safe_directories(path: &Path) -> bool {
    path.ancestors()
        .all(|part| match fs::symlink_metadata(part) {
            Ok(meta) => meta.is_dir() && !redirected(&meta),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        })
}
pub fn valid_folder(path: &str) -> bool {
    let bytes = path.as_bytes();
    if !(4..=220).contains(&path.encode_utf16().count())
        || !bytes[0].is_ascii_alphabetic()
        || bytes.get(1..3) != Some(b":\\")
        || path.chars().any(char::is_control)
        || path[3..].split('\\').any(|p| {
            p.is_empty()
                || reserved(p)
                || p.ends_with([' ', '.'])
                || p.contains([':', '/', '"', '<', '>', '|', '*', '?', '{', '}'])
        })
    {
        return false;
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let root = [bytes[0] as u16, 58, 92, 0];
        // Only removable and fixed local volumes, never a mapped network drive.
        if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3) {
            return false;
        }
    }
    safe_directories(Path::new(path))
}

pub fn marked(root: &Path) -> bool {
    let file = root.join(MARKER);
    fs::symlink_metadata(&file)
        .is_ok_and(|m| m.is_file() && !redirected(&m) && m.len() == SIGNATURE.len() as u64)
        && fs::read(file).is_ok_and(|x| x == SIGNATURE)
}
pub fn managed(root: &Path) -> PathBuf {
    root.join("TTS").join("v1")
}

pub fn resolve(local: &Path, stored: Option<String>) -> Result<PathBuf> {
    let Some(value) = stored else {
        return Ok(local.join(NAME));
    };
    ensure!(valid_folder(&value), "Invalid or disconnected data folder");
    let root = PathBuf::from(value);
    ensure!(marked(&root), "Data folder missing or unrecognized");
    ensure!(
        safe_directories(&root.join("Books")),
        "Invalid library path"
    );
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_location_must_remain_available() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("Dữ liệu sách 日本");
        let saved = || Some(root.to_str().unwrap().to_owned());
        assert_eq!(resolve(tmp.path(), None)?, tmp.path().join(NAME));
        assert!(resolve(tmp.path(), saved()).is_err());
        fs::create_dir(&root)?;
        fs::write(root.join(MARKER), b"unrelated")?;
        assert!(resolve(tmp.path(), saved()).is_err());
        fs::write(root.join(MARKER), SIGNATURE)?;
        #[cfg(windows)]
        assert_eq!(resolve(tmp.path(), saved())?, root);
        assert_eq!(managed(&root), root.join("TTS").join("v1"));
        Ok(())
    }
}
