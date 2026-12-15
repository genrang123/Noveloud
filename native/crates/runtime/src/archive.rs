//! Safe archive extraction (`.tar`, `.tar.gz`, `.tar.bz2`, and Windows `.msi` admin extract).

use crate::bzip2::BzDecoder;
use crate::error::{Result, RuntimeError};
use crate::manifest::ArchiveFormat;
use crate::paths::{check_no_reparse_point, ensure_safe_dir, extended_fs_path, validate_rel_path};
use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use tar::EntryType;

/// Maximum extracted entries permitted per archive (matches `tts_installer.py`).
pub const MAX_ARCHIVE_MEMBERS: usize = 2_000;

/// Maximum total extracted bytes permitted per archive (2 GiB, matches `tts_installer.py`).
pub const MAX_ARCHIVE_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

/// Abstraction for extracting Windows `.msi` archives cleanly (enables offline unit testing).
pub trait MsiExtractor: Send + Sync {
    fn extract_msi(&self, msi_path: &Path, raw_extract_dir: &Path) -> Result<()>;
}

/// Default Windows `msiexec.exe /a` administrative extractor (never modifies system registry/Program Files).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsMsiExtractor;

impl MsiExtractor for WindowsMsiExtractor {
    fn extract_msi(&self, msi_path: &Path, raw_extract_dir: &Path) -> Result<()> {
        if !cfg!(windows) {
            return Err(RuntimeError::UnsupportedPlatform {
                engine: "espeak".into(),
                reason: "MSI archive extraction is only supported on Windows x64.".into(),
            });
        }
        let msiexec = find_msiexec().ok_or_else(|| RuntimeError::UnsupportedPlatform {
            engine: "espeak".into(),
            reason: "msiexec.exe not found on Windows.".into(),
        })?;

        let abs_msi = std::path::absolute(msi_path).map_err(|e| RuntimeError::io(msi_path, e))?;
        let abs_raw = std::path::absolute(raw_extract_dir)
            .map_err(|e| RuntimeError::io(raw_extract_dir, e))?;

        let mut cmd = Command::new(&msiexec);
        cmd.arg("/a")
            .arg(&abs_msi)
            .arg("/qn")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Windows Installer parses PROPERTY="value with spaces" itself. Quoting
            // the whole argument makes msiexec open its help dialog even with /qn.
            if abs_raw.as_os_str().as_encoded_bytes().contains(&b'"') {
                return Err(RuntimeError::UnsafePath(abs_raw.display().to_string()));
            }
            let mut property = std::ffi::OsString::from("TARGETDIR=\"");
            property.push(&abs_raw);
            property.push("\"");
            cmd.raw_arg(property).creation_flags(CREATE_NO_WINDOW_FLAG);
        }

        #[cfg(not(windows))]
        cmd.arg(format!("TARGETDIR={}", abs_raw.display()));
        let output = cmd.output().map_err(|e| RuntimeError::io(&msiexec, e))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            return Err(RuntimeError::ArchiveUnsafe {
                archive: msi_path.display().to_string(),
                reason: format!(
                    "msiexec administrative extract failed ({}): {}",
                    output.status,
                    detail.trim()
                ),
            });
        }
        Ok(())
    }
}

fn find_msiexec() -> Option<PathBuf> {
    if let Some(sys_root) = std::env::var_os("SystemRoot") {
        let cand = PathBuf::from(sys_root).join("System32").join("msiexec.exe");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Safely extracts `archive_path` into `dest_dir` according to `format`.
pub fn safe_extract_archive(
    archive_path: &Path,
    format: ArchiveFormat,
    dest_dir: &Path,
    msi_extractor: &dyn MsiExtractor,
    cancel: &AtomicBool,
) -> Result<()> {
    match format {
        ArchiveFormat::TarGz => {
            let file = File::open(extended_fs_path(archive_path))
                .map_err(|e| RuntimeError::io(archive_path, e))?;
            safe_extract_tar_reader(GzDecoder::new(file), archive_path, dest_dir, cancel)
        }
        ArchiveFormat::TarBz2 => {
            let file = File::open(extended_fs_path(archive_path))
                .map_err(|e| RuntimeError::io(archive_path, e))?;
            // The bzip2 bit reader consumes one byte at a time. Avoid one
            // Windows ReadFile call per byte of the full Kokoro archive.
            let input = std::io::BufReader::with_capacity(128 * 1024, file);
            safe_extract_tar_reader(BzDecoder::new(input), archive_path, dest_dir, cancel)
        }
        ArchiveFormat::Msi => safe_extract_msi(archive_path, dest_dir, msi_extractor, cancel),
        ArchiveFormat::File => Err(RuntimeError::ArchiveUnsafe {
            archive: archive_path.display().to_string(),
            reason: "Archive format 'file' cannot be extracted as an archive".into(),
        }),
    }
}

/// Safely extracts a plain `.tar` stream from `reader` (used by `.tar.gz`, `.tar.bz2`, and unit tests).
pub fn safe_extract_tar_reader<R: Read>(
    reader: R,
    archive_label: &Path,
    dest_dir: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    let label = archive_label.display().to_string();
    ensure_safe_dir(dest_dir)?;

    // First pass in memory? Tar streams are single-pass, so validate top-level strip prefix dynamically
    // OR normalize single-root archives cleanly. To avoid double-reading large .tar.bz2 archives,
    // detect whether all entries share a single non-empty root directory during extraction?
    // Wait: if we buffer headers/extract into dest_dir or check first entry, wait: in tar archives
    // like kokoro-multi-lang-v1_0.tar.bz2, the first entry or all entries share one top-level dir.
    // Checking entry-by-entry and stripping a consistent common root only if we inspect first:
    // Actually, for <= 2000 members, we can extract safely into a temporary staging dir inside dest_dir's parent,
    // or strip a single top-level directory afterwards! Stripping a single top-level directory after
    // safe validation guarantees single-pass streaming with zero extra RAM and identical security!
    let stage_parent = dest_dir.parent().unwrap_or(dest_dir);
    let raw_stage = tempfile::Builder::new()
        .prefix(".tar-raw-")
        .tempdir_in(extended_fs_path(stage_parent))
        .map_err(|e| RuntimeError::io(stage_parent, e))?;

    let mut archive = tar::Archive::new(reader);
    let mut extracted_count = 0usize;
    let mut extracted_bytes = 0u64;
    let mut top_segments = HashSet::new();
    let mut has_root_files = false;

    let entries = archive.entries().map_err(|e| RuntimeError::ArchiveUnsafe {
        archive: label.clone(),
        reason: e.to_string(),
    })?;

    for entry_res in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        let mut entry = entry_res.map_err(|e| RuntimeError::ArchiveUnsafe {
            archive: label.clone(),
            reason: e.to_string(),
        })?;

        let entry_type = entry.header().entry_type();
        if entry_type == EntryType::Symlink || entry_type == EntryType::Link {
            let raw_name = entry
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            return Err(RuntimeError::ArchiveUnsafe {
                archive: label,
                reason: format!("Refusing symlink/hardlink in archive: {raw_name}"),
            });
        }
        if entry_type != EntryType::Directory && entry_type != EntryType::Regular {
            // Skip PAX global/extended headers handled internally by tar crate, reject device/FIFO.
            if entry_type == EntryType::GNULongName
                || entry_type == EntryType::GNULongLink
                || entry_type == EntryType::XHeader
                || entry_type == EntryType::XGlobalHeader
            {
                continue;
            }
            let raw_name = entry
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            return Err(RuntimeError::ArchiveUnsafe {
                archive: label,
                reason: format!(
                    "Refusing special entry type {:?} for {raw_name}",
                    entry_type
                ),
            });
        }

        let raw_path = entry.path().map_err(|e| RuntimeError::ArchiveUnsafe {
            archive: label.clone(),
            reason: e.to_string(),
        })?;
        let raw_str = raw_path.to_string_lossy().replace('\\', "/");
        if raw_str == "." || raw_str == "./" || raw_str.is_empty() {
            continue;
        }
        let trimmed = raw_str.strip_prefix("./").unwrap_or(&raw_str);
        let trimmed = if entry_type == EntryType::Directory {
            trimmed.trim_end_matches('/')
        } else {
            trimmed
        };
        if trimmed.is_empty() {
            continue;
        }
        let clean_rel = validate_rel_path(trimmed).map_err(|e| RuntimeError::ArchiveUnsafe {
            archive: label.clone(),
            reason: e.to_string(),
        })?;

        let mut parts = clean_rel.split('/');
        if let Some(first) = parts.next() {
            top_segments.insert(first.to_string());
            if parts.next().is_none() && entry_type == EntryType::Regular {
                has_root_files = true;
            }
        }

        let mut target = raw_stage.path().to_path_buf();
        for seg in clean_rel.split('/') {
            target.push(seg);
        }

        if entry_type == EntryType::Directory {
            ensure_safe_dir(&target)?;
            continue;
        }

        let declared_size = entry
            .header()
            .size()
            .map_err(|e| RuntimeError::ArchiveUnsafe {
                archive: label.clone(),
                reason: e.to_string(),
            })?;
        extracted_count += 1;
        extracted_bytes = extracted_bytes.saturating_add(declared_size);
        if extracted_count > MAX_ARCHIVE_MEMBERS || extracted_bytes > MAX_ARCHIVE_EXTRACTED_BYTES {
            return Err(RuntimeError::ArchiveUnsafe {
                archive: label,
                reason: "Archive member count or extracted size exceeds safety limits".into(),
            });
        }

        if let Some(parent) = target.parent() {
            ensure_safe_dir(parent)?;
        }
        let mut out_file =
            File::create(extended_fs_path(&target)).map_err(|e| RuntimeError::io(&target, e))?;
        let copied =
            copy_cancellable(&mut entry, &mut out_file, cancel).map_err(|e| match e.kind() {
                io::ErrorKind::Interrupted => RuntimeError::Cancelled,
                _ => RuntimeError::ArchiveUnsafe {
                    archive: label.clone(),
                    reason: e.to_string(),
                },
            })?;
        if copied != declared_size {
            return Err(RuntimeError::ArchiveUnsafe {
                archive: label,
                reason: format!(
                    "Truncated tar entry {clean_rel}: expected {declared_size} bytes, got {copied}"
                ),
            });
        }
    }

    // Strip single top-level directory if all archive entries live inside one directory (like kokoro-multi-lang-v1_0/).
    let source_root = if !has_root_files && top_segments.len() == 1 {
        let only_dir = top_segments.into_iter().next().unwrap_or_default();
        let cand = raw_stage.path().join(&only_dir);
        if cand.is_dir() {
            cand
        } else {
            raw_stage.path().to_path_buf()
        }
    } else {
        raw_stage.path().to_path_buf()
    };

    move_dir_contents(&source_root, dest_dir)?;
    Ok(())
}

fn safe_extract_msi(
    msi_path: &Path,
    dest_dir: &Path,
    extractor: &dyn MsiExtractor,
    cancel: &AtomicBool,
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RuntimeError::Cancelled);
    }
    ensure_safe_dir(dest_dir)?;
    let parent = dest_dir.parent().unwrap_or(dest_dir);
    let raw_extract = tempfile::Builder::new()
        .prefix(".msi-raw-")
        .tempdir_in(extended_fs_path(parent))
        .map_err(|e| RuntimeError::io(parent, e))?;

    extractor.extract_msi(msi_path, raw_extract.path())?;

    let cand_sub = raw_extract.path().join("eSpeak NG");
    let source_root = if cand_sub.join("espeak-ng-data").is_dir() {
        cand_sub
    } else if raw_extract.path().join("espeak-ng-data").is_dir() {
        raw_extract.path().to_path_buf()
    } else {
        return Err(RuntimeError::ArchiveUnsafe {
            archive: msi_path.display().to_string(),
            reason: "Extracted MSI does not contain espeak-ng-data directory".into(),
        });
    };

    let mut count = 0usize;
    let mut total_bytes = 0u64;
    copy_validated_tree(
        &source_root,
        &source_root,
        dest_dir,
        msi_path,
        &mut count,
        &mut total_bytes,
        cancel,
    )?;
    Ok(())
}

fn copy_validated_tree(
    root: &Path,
    current: &Path,
    dest_root: &Path,
    archive_label: &Path,
    count: &mut usize,
    total_bytes: &mut u64,
    cancel: &AtomicBool,
) -> Result<()> {
    check_no_reparse_point(current)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(extended_fs_path(current))
        .map_err(|e| RuntimeError::io(current, e))?
        .filter_map(|res| res.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    for path in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        check_no_reparse_point(&path)?;
        let meta = fs::symlink_metadata(extended_fs_path(&path))
            .map_err(|e| RuntimeError::io(&path, e))?;
        let rel = path
            .strip_prefix(root)
            .map_err(|_| RuntimeError::ArchiveUnsafe {
                archive: archive_label.display().to_string(),
                reason: format!("Path escaped extracted root: {}", path.display()),
            })?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let clean_rel = validate_rel_path(&rel_str)?;

        if meta.is_dir() {
            let mut target = dest_root.to_path_buf();
            for seg in clean_rel.split('/') {
                target.push(seg);
            }
            ensure_safe_dir(&target)?;
            copy_validated_tree(
                root,
                &path,
                dest_root,
                archive_label,
                count,
                total_bytes,
                cancel,
            )?;
            continue;
        }

        if !meta.is_file() {
            return Err(RuntimeError::ArchiveUnsafe {
                archive: archive_label.display().to_string(),
                reason: format!("Unsupported entry type in MSI extract: {clean_rel}"),
            });
        }

        if clean_rel.to_ascii_lowercase().ends_with(".msi") {
            continue;
        }

        *count += 1;
        *total_bytes = total_bytes.saturating_add(meta.len());
        if *count > MAX_ARCHIVE_MEMBERS || *total_bytes > MAX_ARCHIVE_EXTRACTED_BYTES {
            return Err(RuntimeError::ArchiveUnsafe {
                archive: archive_label.display().to_string(),
                reason: "MSI extracted size or entry count exceeds safety limits".into(),
            });
        }

        let mut target = dest_root.to_path_buf();
        for seg in clean_rel.split('/') {
            target.push(seg);
        }
        if let Some(parent) = target.parent() {
            ensure_safe_dir(parent)?;
        }
        fs::copy(extended_fs_path(&path), extended_fs_path(&target))
            .map_err(|e| RuntimeError::io(&target, e))?;
    }
    Ok(())
}

fn move_dir_contents(src: &Path, dst: &Path) -> Result<()> {
    ensure_safe_dir(dst)?;
    for entry in fs::read_dir(extended_fs_path(src)).map_err(|e| RuntimeError::io(src, e))? {
        let entry = entry.map_err(|e| RuntimeError::io(src, e))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if fs::rename(extended_fs_path(&from), extended_fs_path(&to)).is_err() {
            if from.is_dir() {
                move_dir_contents(&from, &to)?;
            } else {
                fs::copy(extended_fs_path(&from), extended_fs_path(&to))
                    .map_err(|e| RuntimeError::io(&to, e))?;
            }
        }
    }
    Ok(())
}

fn copy_cancellable<R: Read, W: io::Write>(
    reader: &mut R,
    writer: &mut W,
    cancel: &AtomicBool,
) -> io::Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn make_tar_gz(entries: &[(&str, EntryType, &[u8], Option<&str>)]) -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            for &(name, kind, data, linkname) in entries {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_entry_type(kind);
                hdr.set_mode(0o644);
                if let Some(target) = linkname {
                    hdr.set_size(0);
                    hdr.set_link_name(target).unwrap();
                    hdr.set_cksum();
                    builder.append_data(&mut hdr, name, &[][..]).unwrap();
                } else {
                    hdr.set_size(data.len() as u64);
                    hdr.set_cksum();
                    builder.append_data(&mut hdr, name, data).unwrap();
                }
            }
            builder.finish().unwrap();
        }
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        io::Write::write_all(&mut gz, &tar_bytes).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn extracts_safe_tar_gz_and_strips_single_top_dir() {
        let tmp = tempfile::TempDir::new().unwrap();
        let archive = tmp.path().join("kokoro.tar.gz");
        let bytes = make_tar_gz(&[
            (
                "kokoro-v1/model.onnx",
                EntryType::Regular,
                b"onnx-bytes",
                None,
            ),
            ("kokoro-v1/voices.bin", EntryType::Regular, b"voices", None),
        ]);
        fs::write(&archive, bytes).unwrap();

        let dest = tmp.path().join("out");
        let cancel = AtomicBool::new(false);
        safe_extract_archive(
            &archive,
            ArchiveFormat::TarGz,
            &dest,
            &WindowsMsiExtractor,
            &cancel,
        )
        .unwrap();

        assert_eq!(fs::read(dest.join("model.onnx")).unwrap(), b"onnx-bytes");
        assert_eq!(fs::read(dest.join("voices.bin")).unwrap(), b"voices");
    }

    #[test]
    fn extracts_real_kokoro_tar_bz2_fixture_and_strips_prefix() {
        let tar_bz2: &[u8] = &[
            0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x26, 0x08, 0x94, 0x72,
            0x00, 0x01, 0x7a, 0xff, 0x84, 0xc3, 0x90, 0x00, 0x80, 0x40, 0x03, 0xff, 0xd0, 0x80,
            0x20, 0x00, 0x00, 0xfe, 0xef, 0xdf, 0x40, 0x00, 0x01, 0x07, 0xa8, 0x30, 0x01, 0x58,
            0x00, 0x60, 0x34, 0x64, 0x34, 0x18, 0x40, 0x34, 0x03, 0x4d, 0x00, 0x01, 0x80, 0xd1,
            0x90, 0xd0, 0x61, 0x00, 0xd0, 0x0d, 0x34, 0x00, 0x02, 0x29, 0x13, 0x41, 0x1a, 0x35,
            0x47, 0xb4, 0x4f, 0x54, 0xda, 0x9e, 0x93, 0xd4, 0xf5, 0x3c, 0x8c, 0xa7, 0x8a, 0x68,
            0xf2, 0x9c, 0x97, 0xd7, 0xa5, 0xfd, 0xbe, 0x27, 0x3c, 0x0d, 0x64, 0x36, 0x2f, 0x94,
            0xb4, 0xd1, 0x28, 0x86, 0xdc, 0xc8, 0x0e, 0x42, 0xc0, 0x89, 0xe9, 0xb0, 0x9e, 0xcc,
            0xa5, 0x41, 0x68, 0x97, 0x95, 0x2e, 0xab, 0x2c, 0xa4, 0xec, 0xd1, 0x6c, 0x2c, 0x23,
            0xad, 0x61, 0x12, 0x4b, 0xca, 0xc9, 0xad, 0x4b, 0xfb, 0x59, 0x26, 0x10, 0x53, 0xdf,
            0xae, 0xcf, 0x82, 0x55, 0x2e, 0xb5, 0xe6, 0x63, 0x45, 0xa7, 0x49, 0xcb, 0x36, 0x94,
            0x88, 0x34, 0x26, 0x99, 0x0b, 0xc5, 0x60, 0x17, 0x1f, 0xd3, 0xc3, 0x8f, 0x1c, 0x51,
            0x2b, 0x16, 0x16, 0xbd, 0x80, 0x71, 0x5a, 0x85, 0xdb, 0x9e, 0xfd, 0xed, 0x56, 0xac,
            0x27, 0x75, 0xba, 0xeb, 0x29, 0x4b, 0x77, 0x1b, 0xa4, 0xb2, 0xcf, 0x25, 0x89, 0x27,
            0x0b, 0x2f, 0x2e, 0x33, 0x44, 0xd6, 0x16, 0xe2, 0x2b, 0x59, 0xb0, 0x93, 0x5c, 0xc9,
            0x75, 0x05, 0xaa, 0x56, 0xd7, 0x72, 0xdb, 0x59, 0x3b, 0x56, 0x73, 0x16, 0xd2, 0x05,
            0x98, 0xb2, 0x1a, 0x96, 0x17, 0x83, 0xfc, 0x83, 0xa9, 0xf6, 0x59, 0x2f, 0x54, 0xe7,
            0xcf, 0x7b, 0xba, 0x51, 0x06, 0xf9, 0x0b, 0xdc, 0xae, 0xaf, 0xcf, 0x63, 0xa1, 0x9e,
            0xc4, 0x32, 0xd3, 0x71, 0x2e, 0x5a, 0x56, 0xf3, 0x97, 0x63, 0x89, 0x3f, 0x17, 0x1f,
            0xef, 0x1e, 0x3c, 0xd6, 0xb9, 0x6b, 0x5d, 0x5e, 0x56, 0x24, 0xb9, 0x14, 0xa4, 0x00,
            0x4c, 0xbd, 0x64, 0x4f, 0x13, 0x21, 0x7b, 0xaf, 0x9f, 0x73, 0x5e, 0xd5, 0xdb, 0x91,
            0xdc, 0x5d, 0xde, 0x94, 0x59, 0x9f, 0x59, 0xe0, 0xb8, 0x2e, 0x1a, 0xa3, 0xe9, 0xec,
            0xbe, 0x16, 0x65, 0x4b, 0xf7, 0x2c, 0x4c, 0xcb, 0xf8, 0x5c, 0xfa, 0x0d, 0x4b, 0xb3,
            0xca, 0xc2, 0xe1, 0x4d, 0x25, 0xf8, 0x98, 0x22, 0x7f, 0xc5, 0xdc, 0x91, 0x4e, 0x14,
            0x24, 0x09, 0x82, 0x25, 0x1c, 0x80,
        ];
        let tmp = tempfile::TempDir::new().unwrap();
        let archive = tmp.path().join("kokoro.tar.bz2");
        fs::write(&archive, tar_bz2).unwrap();
        let dest = tmp.path().join("Kokoro");
        let cancel = AtomicBool::new(false);

        safe_extract_archive(
            &archive,
            ArchiveFormat::TarBz2,
            &dest,
            &WindowsMsiExtractor,
            &cancel,
        )
        .unwrap();

        assert_eq!(fs::read(dest.join("model.onnx")).unwrap(), b"onnx-data");
        assert_eq!(fs::read(dest.join("voices.bin")).unwrap(), b"voices-bin");
        assert_eq!(fs::read(dest.join("tokens.txt")).unwrap(), b"a 1\n");
        assert_eq!(
            fs::read(dest.join("espeak-ng-data/phondata")).unwrap(),
            b"phondata"
        );
    }

    #[test]
    fn rejects_symlink_and_path_traversal_in_tar() {
        let tmp = tempfile::TempDir::new().unwrap();
        let sym_archive = tmp.path().join("sym.tar.gz");
        let sym_bytes =
            make_tar_gz(&[("pkg/evil_link", EntryType::Symlink, &[], Some("../outside"))]);
        fs::write(&sym_archive, sym_bytes).unwrap();

        let cancel = AtomicBool::new(false);
        let err = safe_extract_archive(
            &sym_archive,
            ArchiveFormat::TarGz,
            &tmp.path().join("out1"),
            &WindowsMsiExtractor,
            &cancel,
        )
        .unwrap_err();
        assert!(matches!(err, RuntimeError::ArchiveUnsafe { .. }));

        // Test raw tar with `..` traversal in header path bytes
        let mut raw_tar = Vec::new();
        {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(EntryType::Regular);
            hdr.set_size(3);
            hdr.set_mode(0o644);
            let path_bytes = b"pkg/../../escape.txt";
            hdr.as_gnu_mut().unwrap().name[..path_bytes.len()].copy_from_slice(path_bytes);
            hdr.set_cksum();
            raw_tar.extend_from_slice(hdr.as_bytes());
            raw_tar.extend_from_slice(b"bad");
            raw_tar.resize(raw_tar.len() + (512 - 3) + 1024, 0);
        }
        let trav_err = safe_extract_tar_reader(
            &raw_tar[..],
            Path::new("trav.tar"),
            &tmp.path().join("out2"),
            &cancel,
        )
        .unwrap_err();
        assert!(matches!(trav_err, RuntimeError::ArchiveUnsafe { .. }));
    }

    struct FakeMsiExtractor {
        create_symlink_or_missing: Option<&'static str>,
    }

    impl MsiExtractor for FakeMsiExtractor {
        fn extract_msi(&self, _msi_path: &Path, raw_extract_dir: &Path) -> Result<()> {
            if self.create_symlink_or_missing == Some("missing") {
                fs::create_dir_all(raw_extract_dir.join("other")).unwrap();
                return Ok(());
            }
            let root = raw_extract_dir.join("eSpeak NG");
            fs::create_dir_all(root.join("espeak-ng-data")).unwrap();
            fs::write(root.join("espeak-ng.exe"), b"exe").unwrap();
            fs::write(root.join("espeak-ng-data").join("phondata"), b"data").unwrap();
            fs::write(raw_extract_dir.join("nested.msi"), b"skip-me").unwrap();
            Ok(())
        }
    }

    #[test]
    fn msi_extract_copies_valid_tree_and_rejects_missing_data() {
        let tmp = tempfile::TempDir::new().unwrap();
        let msi = tmp.path().join("espeak.msi");
        fs::write(&msi, b"msi-placeholder").unwrap();
        let cancel = AtomicBool::new(false);

        let dest = tmp.path().join("espeak-out");
        safe_extract_archive(
            &msi,
            ArchiveFormat::Msi,
            &dest,
            &FakeMsiExtractor {
                create_symlink_or_missing: None,
            },
            &cancel,
        )
        .unwrap();
        assert!(dest.join("espeak-ng.exe").is_file());
        assert!(dest.join("espeak-ng-data/phondata").is_file());
        assert!(!dest.join("nested.msi").exists());

        let err = safe_extract_archive(
            &msi,
            ArchiveFormat::Msi,
            &tmp.path().join("espeak-bad"),
            &FakeMsiExtractor {
                create_symlink_or_missing: Some("missing"),
            },
            &cancel,
        )
        .unwrap_err();
        assert!(matches!(err, RuntimeError::ArchiveUnsafe { .. }));
    }
}
