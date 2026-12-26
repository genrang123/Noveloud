//! Bounded, traversal-safe ZIP reader for EPUB containers.

use anyhow::{Context, Result, bail, ensure};
use crc32fast::Hasher;
use flate2::read::DeflateDecoder;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAX_ZIP_ENTRIES: usize = 100_000;
const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const ZIP64_EOCD_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4b50;
const CENTRAL_DIR_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_FILE_SIGNATURE: u32 = 0x0403_4b50;
const MAX_EOCD_SEARCH: usize = 65_557;

#[derive(Debug, Clone)]
pub struct ZipMember {
    pub name: String,
    pub flags: u16,
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_header_offset: u64,
}

pub struct ZipArchive {
    file: File,
    file_len: u64,
    pub members: HashMap<String, ZipMember>,
}

impl ZipArchive {
    pub fn open(path: &Path, max_file_bytes: u64) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("Invalid EPUB archive: {}", path.display()))?;
        let file_len = file
            .metadata()
            .with_context(|| format!("Invalid EPUB archive: {}", path.display()))?
            .len();
        ensure!(
            file_len <= max_file_bytes,
            "EPUB archive exceeds safety size limit: {}",
            path.display()
        );
        ensure!(file_len >= 22, "Invalid EPUB archive: {}", path.display());

        let tail_len =
            usize::try_from(file_len.min(MAX_EOCD_SEARCH as u64)).unwrap_or(MAX_EOCD_SEARCH);
        let tail_offset = file_len - tail_len as u64;
        file.seek(SeekFrom::Start(tail_offset))?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail)?;

        let eocd_pos = find_eocd(&tail).with_context(|| {
            format!(
                "Invalid EPUB archive (missing ZIP EOCD): {}",
                path.display()
            )
        })?;
        let eocd = &tail[eocd_pos..];

        let disk_num = u16_le(eocd, 4);
        let cd_disk = u16_le(eocd, 6);
        ensure!(
            disk_num == 0 && cd_disk == 0,
            "Multi-disk EPUB archives are not supported"
        );

        let mut total_entries = u64::from(u16_le(eocd, 10));
        let mut cd_size = u64::from(u32_le(eocd, 12));
        let mut cd_offset = u64::from(u32_le(eocd, 16));

        if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
            let loc_pos = eocd_pos
                .checked_sub(20)
                .context("Invalid ZIP64 EOCD locator")?;
            let loc = &tail[loc_pos..eocd_pos];
            ensure!(
                u32_le(loc, 0) == ZIP64_EOCD_LOCATOR_SIGNATURE,
                "Missing ZIP64 EOCD locator"
            );
            let z64_offset = u64_le(loc, 8);
            ensure!(
                z64_offset
                    .checked_add(56)
                    .is_some_and(|end| end <= file_len),
                "Invalid ZIP64 EOCD offset"
            );
            file.seek(SeekFrom::Start(z64_offset))?;
            let mut z64 = [0u8; 56];
            file.read_exact(&mut z64)?;
            ensure!(
                u32_le(&z64, 0) == ZIP64_EOCD_SIGNATURE,
                "Invalid ZIP64 EOCD signature"
            );
            total_entries = u64_le(&z64, 32);
            cd_size = u64_le(&z64, 40);
            cd_offset = u64_le(&z64, 48);
        }

        ensure!(
            total_entries <= MAX_ZIP_ENTRIES as u64,
            "EPUB archive has too many entries"
        );
        ensure!(
            cd_offset
                .checked_add(cd_size)
                .is_some_and(|end| end <= file_len),
            "Invalid EPUB archive central directory bounds"
        );
        ensure!(
            cd_size <= 64 * 1024 * 1024,
            "EPUB archive central directory exceeds safety limit"
        );

        file.seek(SeekFrom::Start(cd_offset))?;
        let mut cd_bytes = vec![0u8; usize::try_from(cd_size)?];
        file.read_exact(&mut cd_bytes)?;

        let members = parse_central_directory(&cd_bytes, total_entries as usize, file_len)?;
        Ok(Self {
            file,
            file_len,
            members,
        })
    }

    /// Hash the same file handle used to read the central directory and members.
    pub(crate) fn sha256(&mut self) -> Result<String> {
        self.file.rewind()?;
        let mut hasher = Sha256::new();
        let mut reader = std::io::BufReader::with_capacity(
            64 * 1024,
            (&mut self.file).take(self.file_len.saturating_add(1)),
        );
        let size = std::io::copy(&mut reader, &mut hasher)?;
        ensure!(
            size == self.file_len,
            "EPUB archive size changed while reading"
        );
        Ok(format!("{:x}", hasher.finalize()))
    }

    fn with_member_reader<T>(
        &mut self,
        member: &ZipMember,
        max_bytes: usize,
        consume: impl FnOnce(&mut dyn Read) -> Result<T>,
    ) -> Result<T> {
        if member.flags & 0x1 != 0 {
            bail!("Encrypted ZIP entry is not supported: {}", member.name);
        }
        if member.uncompressed_size > max_bytes as u64 {
            bail!("Archive member exceeds size limit: {}", member.name);
        }
        ensure!(
            member.local_header_offset + 30 <= self.file_len,
            "Invalid ZIP local header offset: {}",
            member.name
        );

        self.file
            .seek(SeekFrom::Start(member.local_header_offset))?;
        let mut local = [0u8; 30];
        self.file.read_exact(&mut local)?;
        ensure!(
            u32_le(&local, 0) == LOCAL_FILE_SIGNATURE,
            "Invalid ZIP local file header: {}",
            member.name
        );
        let name_len = u64::from(u16_le(&local, 26));
        let extra_len = u64::from(u16_le(&local, 28));
        let data_offset = member
            .local_header_offset
            .checked_add(30 + name_len + extra_len)
            .context("ZIP data offset overflow")?;
        ensure!(
            data_offset
                .checked_add(member.compressed_size)
                .is_some_and(|end| end <= self.file_len),
            "ZIP member payload out of bounds: {}",
            member.name
        );

        self.file.seek(SeekFrom::Start(data_offset))?;
        let mut bounded = (&mut self.file).take(member.compressed_size);

        match member.method {
            0 => {
                ensure!(
                    member.compressed_size <= max_bytes as u64,
                    "Archive member exceeds uncompressed limit: {}",
                    member.name
                );
                consume(&mut bounded)
            }
            8 => consume(&mut DeflateDecoder::new(bounded)),
            other => bail!(
                "Unsupported ZIP compression method {other} for entry: {}",
                member.name
            ),
        }
    }

    /// Read up to `length` decoded bytes for format detection only. The full
    /// member must still pass size and CRC checks in `read_member` or `copy_member` before use.
    pub(crate) fn read_member_prefix(
        &mut self,
        member: &ZipMember,
        max_bytes: usize,
        length: u64,
    ) -> Result<Vec<u8>> {
        let length = length.min((max_bytes as u64).saturating_add(1));
        self.with_member_reader(member, max_bytes, |reader| {
            let mut out =
                Vec::with_capacity(member.uncompressed_size.min(length).min(64 * 1024) as usize);
            reader.take(length).read_to_end(&mut out).with_context(|| {
                format!(
                    "Failed to read encrypted or invalid ZIP entry: {}",
                    member.name
                )
            })?;
            Ok(out)
        })
    }

    /// The destination must be discardable until both size and CRC have passed.
    pub(crate) fn copy_member(
        &mut self,
        member: &ZipMember,
        max_bytes: usize,
        writer: &mut impl Write,
    ) -> Result<()> {
        self.with_member_reader(member, max_bytes, |reader| {
            let mut reader = reader.take(member.uncompressed_size.saturating_add(1));
            let mut buf = [0u8; 64 * 1024];
            let mut crc = Hasher::new();
            let mut size = 0u64;
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        return Err(e).with_context(|| {
                            format!(
                                "Failed to read encrypted or invalid ZIP entry: {}",
                                member.name
                            )
                        });
                    }
                };
                size += n as u64;
                if size > member.uncompressed_size {
                    break;
                }
                crc.update(&buf[..n]);
                writer.write_all(&buf[..n])?;
            }
            member.verify(size, max_bytes, crc.finalize())
        })
    }

    pub fn read_member(&mut self, member: &ZipMember, max_bytes: usize) -> Result<Vec<u8>> {
        let out =
            self.read_member_prefix(member, max_bytes, (max_bytes as u64).saturating_add(1))?;
        member.verify(out.len() as u64, max_bytes, crc32fast::hash(&out))?;
        Ok(out)
    }
}

impl ZipMember {
    fn verify(&self, size: u64, max_bytes: usize, crc: u32) -> Result<()> {
        if size > max_bytes as u64 {
            bail!("Archive member exceeds uncompressed limit: {}", self.name);
        }
        if size != self.uncompressed_size {
            bail!(
                "Archive member size mismatch for {}: expected {}, got {}",
                self.name,
                self.uncompressed_size,
                size
            );
        }
        if crc != self.crc32 {
            bail!("CRC-32 mismatch in ZIP entry: {}", self.name);
        }
        Ok(())
    }
}

pub struct BudgetedZipReader {
    archive: ZipArchive,
    total_limit: usize,
    total_read: usize,
}

impl BudgetedZipReader {
    pub fn open(path: &Path, max_file_bytes: u64, total_limit: usize) -> Result<Self> {
        let archive = ZipArchive::open(path, max_file_bytes)?;
        Ok(Self {
            archive,
            total_limit,
            total_read: 0,
        })
    }

    pub fn contains(&self, path: &str) -> bool {
        self.archive.members.contains_key(path)
    }

    pub fn read(&mut self, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let member = self
            .archive
            .members
            .get(path)
            .with_context(|| format!("Archive member not found: {path}"))?
            .clone();
        let remaining = self.total_limit.saturating_sub(self.total_read);
        if remaining == 0
            || (member.uncompressed_size <= max_bytes as u64
                && member.uncompressed_size > remaining as u64)
        {
            bail!("EPUB uncompressed content exceeds safety limit");
        }
        let limit = max_bytes.min(remaining);
        match self.archive.read_member(&member, limit) {
            Ok(data) => {
                self.total_read = self.total_read.saturating_add(data.len());
                if self.total_read > self.total_limit {
                    bail!("EPUB uncompressed content exceeds safety limit");
                }
                Ok(data)
            }
            Err(err) => {
                if limit < max_bytes && err.to_string().contains("exceeds") {
                    bail!("EPUB uncompressed content exceeds safety limit");
                }
                Err(err)
            }
        }
    }
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    for i in (0..=tail.len() - 22).rev() {
        if u32_le(tail, i) == EOCD_SIGNATURE {
            let comment_len = usize::from(u16_le(tail, i + 20));
            if i + 22 + comment_len == tail.len() {
                return Some(i);
            }
        }
    }
    None
}

fn parse_central_directory(
    cd: &[u8],
    expected_entries: usize,
    file_len: u64,
) -> Result<HashMap<String, ZipMember>> {
    let mut pos = 0usize;
    let mut members = HashMap::with_capacity(expected_entries.min(4096));

    for _ in 0..expected_entries {
        ensure!(pos + 46 <= cd.len(), "Truncated ZIP central directory");
        ensure!(
            u32_le(cd, pos) == CENTRAL_DIR_SIGNATURE,
            "Invalid ZIP central directory header"
        );
        let flags = u16_le(cd, pos + 8);
        let method = u16_le(cd, pos + 10);
        let crc32 = u32_le(cd, pos + 16);
        let mut compressed_size = u64::from(u32_le(cd, pos + 20));
        let mut uncompressed_size = u64::from(u32_le(cd, pos + 24));
        let name_len = usize::from(u16_le(cd, pos + 28));
        let extra_len = usize::from(u16_le(cd, pos + 30));
        let comment_len = usize::from(u16_le(cd, pos + 32));
        let mut local_header_offset = u64::from(u32_le(cd, pos + 42));

        let header_end = pos + 46 + name_len + extra_len + comment_len;
        ensure!(
            header_end <= cd.len(),
            "Truncated ZIP central directory entry"
        );

        let name_bytes = &cd[pos + 46..pos + 46 + name_len];
        let extra_bytes = &cd[pos + 46 + name_len..pos + 46 + name_len + extra_len];

        if compressed_size == 0xFFFF_FFFF
            || uncompressed_size == 0xFFFF_FFFF
            || local_header_offset == 0xFFFF_FFFF
        {
            parse_zip64_extra(
                extra_bytes,
                &mut uncompressed_size,
                &mut compressed_size,
                &mut local_header_offset,
            )?;
        }

        let raw_name = decode_zip_filename(name_bytes, flags);
        pos = header_end;

        if raw_name.ends_with('/') {
            continue;
        }
        if raw_name.contains('\\') || raw_name.starts_with('/') || raw_name.contains('\0') {
            bail!("Unsafe archive member path: {raw_name:?}");
        }
        let normalized = normalize_posix_path(&raw_name)
            .with_context(|| format!("Unsafe archive member path: {raw_name:?}"))?;
        ensure!(
            local_header_offset < file_len,
            "ZIP member local header out of bounds: {normalized}"
        );

        ensure!(
            !members.contains_key(&normalized),
            "Duplicate archive entry: {normalized}"
        );
        members.insert(
            normalized.clone(),
            ZipMember {
                name: normalized,
                flags,
                method,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            },
        );
    }

    Ok(members)
}

fn parse_zip64_extra(
    extra: &[u8],
    uncompressed_size: &mut u64,
    compressed_size: &mut u64,
    local_header_offset: &mut u64,
) -> Result<()> {
    let mut pos = 0;
    while pos + 4 <= extra.len() {
        let id = u16_le(extra, pos);
        let size = usize::from(u16_le(extra, pos + 2));
        pos += 4;
        ensure!(pos + size <= extra.len(), "Truncated ZIP extra field");
        if id == 0x0001 {
            let data = &extra[pos..pos + size];
            let mut offset = 0;
            if *uncompressed_size == 0xFFFF_FFFF {
                ensure!(offset + 8 <= data.len(), "Invalid ZIP64 uncompressed size");
                *uncompressed_size = u64_le(data, offset);
                offset += 8;
            }
            if *compressed_size == 0xFFFF_FFFF {
                ensure!(offset + 8 <= data.len(), "Invalid ZIP64 compressed size");
                *compressed_size = u64_le(data, offset);
                offset += 8;
            }
            if *local_header_offset == 0xFFFF_FFFF {
                ensure!(offset + 8 <= data.len(), "Invalid ZIP64 header offset");
                *local_header_offset = u64_le(data, offset);
            }
            return Ok(());
        }
        pos += size;
    }
    bail!("Missing ZIP64 extra information field");
}

fn decode_zip_filename(bytes: &[u8], flags: u16) -> String {
    if flags & (1 << 11) != 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    bytes.iter().map(|&b| cp437_to_char(b)).collect()
}

fn cp437_to_char(b: u8) -> char {
    const HIGH: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ',
        'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú',
        'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡',
        '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟',
        '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘',
        '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ',
        '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²',
        '■', '\u{00A0}',
    ];
    if b < 128 {
        b as char
    } else {
        HIGH[usize::from(b - 128)]
    }
}

pub fn normalize_posix_path(raw: &str) -> Option<String> {
    let mut stack: Vec<&str> = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            part => stack.push(part),
        }
    }
    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/"))
    }
}

fn u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn u64_le(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}
