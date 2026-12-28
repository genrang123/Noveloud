use crate::{SAMPLE_RATE, process::checkpoint};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::AtomicBool,
};

const CHUNK: usize = 65_536;
const QUIET_STEP: u64 = SAMPLE_RATE as u64 / 100;
// Only the current segment is held in memory. Longer clips still stream to disk.
const MAX_BUFFERED_BYTES: u32 = 1024 * 1024;

#[derive(Debug)]
pub(crate) enum Segment<'a> {
    Buffered(Vec<u8>),
    File(&'a Path),
}

impl Segment<'_> {
    pub(crate) fn scan(&self, cancel: &AtomicBool) -> Result<Stats> {
        match self {
            Self::Buffered(bytes) => {
                scan_reader(bytes.as_slice(), bytes.len() as u64 / 2, 0, cancel)
            }
            Self::File(path) => scan(path, 0, cancel),
        }
    }

    pub(crate) fn quiet_edge(&self, limit: u64, tail: bool, cancel: &AtomicBool) -> Result<u64> {
        match self {
            Self::Buffered(bytes) => quiet_edge(
                Cursor::new(bytes),
                bytes.len() as u64 / 2,
                limit,
                tail,
                cancel,
            ),
            Self::File(path) => {
                let frames = frame_count(path)?;
                quiet_edge(File::open(path)?, frames, limit, tail, cancel)
            }
        }
    }

    pub(crate) fn copy_to(&self, output: &mut impl Write, cancel: &AtomicBool) -> Result<()> {
        match self {
            Self::Buffered(bytes) => {
                for chunk in bytes.chunks(CHUNK) {
                    checkpoint(cancel)?;
                    output.write_all(chunk)?;
                }
                checkpoint(cancel)
            }
            Self::File(path) => copy_stream(path, &mut File::open(path)?, output, cancel),
        }
    }
}

pub(crate) struct Stats {
    pub frames: u64,
    pub peaks: Vec<u8>,
    pub audible: bool,
}

pub(crate) fn frame_count(path: &Path) -> Result<u64> {
    let length = path.metadata()?.len();
    ensure!(
        length > 0 && length.is_multiple_of(2),
        "empty or truncated PCM: {}",
        path.display()
    );
    Ok(length / 2)
}

pub(crate) fn scan(path: &Path, max_bins: usize, cancel: &AtomicBool) -> Result<Stats> {
    let frames = frame_count(path)?;
    scan_reader(BufReader::new(File::open(path)?), frames, max_bins, cancel)
}

fn scan_reader(
    mut reader: impl Read,
    frames: u64,
    max_bins: usize,
    cancel: &AtomicBool,
) -> Result<Stats> {
    let bins = frames.min(max_bins as u64).max(1);
    let mut buffer = vec![0; CHUNK];
    let mut peaks = Vec::with_capacity(bins as usize);
    let mut peak_all = 0u32;
    let mut sum_sq = 0u128;
    for bin in 0..bins {
        let mut remaining = ((u128::from(bin + 1) * u128::from(frames) / u128::from(bins))
            - (u128::from(bin) * u128::from(frames) / u128::from(bins)))
            as u64;
        let mut peak = 0u32;
        while remaining > 0 {
            checkpoint(cancel)?;
            let take = remaining.min((CHUNK / 2) as u64) as usize;
            reader.read_exact(&mut buffer[..take * 2])?;
            for pair in buffer[..take * 2].as_chunks::<2>().0 {
                let value = i32::from(i16::from_le_bytes([pair[0], pair[1]])).unsigned_abs();
                peak = peak.max(value);
                sum_sq += u128::from(value) * u128::from(value);
            }
            remaining -= take as u64;
        }
        peak_all = peak_all.max(peak);
        peaks.push(((peak * 255 + 16_384) / 32_768).min(255) as u8);
    }
    Ok(Stats {
        frames,
        peaks: if max_bins == 0 { vec![] } else { peaks },
        audible: peak_all >= 32 && (peak_all >= 64 || sum_sq >= u128::from(frames) * 64),
    })
}

/// Count naturally quiet edge blocks, matching Python's 10 ms RMS test.
fn quiet_edge(
    mut source: impl Read + Seek,
    frames: u64,
    limit: u64,
    tail: bool,
    cancel: &AtomicBool,
) -> Result<u64> {
    let mut buffer = vec![0; QUIET_STEP as usize * 2];
    let quiet_power = (32768.0 * 10.0_f64.powf(-46.0 / 20.0)).powi(2);
    let mut quiet = 0;
    while quiet < limit.min(frames) {
        checkpoint(cancel)?;
        let take = QUIET_STEP.min(frames - quiet);
        let start = if tail { frames - quiet - take } else { quiet };
        source.seek(SeekFrom::Start(start * 2))?;
        source.read_exact(&mut buffer[..take as usize * 2])?;
        let power: u64 = buffer[..take as usize * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let sample = i64::from(i16::from_le_bytes([pair[0], pair[1]]));
                (sample * sample) as u64
            })
            .sum();
        if power as f64 >= take as f64 * quiet_power {
            break;
        }
        quiet += take;
    }
    Ok(quiet)
}

// Python workers put data directly after fmt. The bundled FFmpeg used by
// jobs/api.rs adds exactly this LIST chunk. Leave other layouts to FFmpeg.
const LAVF_LIST: &[u8] = b"LIST\x1a\0\0\0INFOISFT\x0e\0\0\0Lavf63.16.100\0";

// Derive both 32-bit lengths from the open file, never trusting a declared size.
fn pcm_wav(path: &Path) -> Option<(File, u32, u64)> {
    let mut input = File::open(path).ok()?;
    let metadata = input.metadata().ok()?;
    let riff_size = u32::try_from(metadata.len().checked_sub(8)?).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut header = [0; 44 + LAVF_LIST.len()];
    input.read_exact(&mut header[..44]).ok()?;
    if &header[..4] != b"RIFF"
        || header[4..8] != riff_size.to_le_bytes()
        || &header[8..16] != b"WAVEfmt "
        || header[16..20] != 16u32.to_le_bytes()
        || header[20..22] != 1u16.to_le_bytes() // PCM
        || header[22..24] != 1u16.to_le_bytes() // mono
        || header[24..28] != SAMPLE_RATE.to_le_bytes()
        || header[28..32] != (SAMPLE_RATE * 2).to_le_bytes()
        || header[32..34] != 2u16.to_le_bytes()
        || header[34..36] != 16u16.to_le_bytes()
    {
        return None;
    }
    let data_offset = if &header[36..40] == b"LIST" {
        input.read_exact(&mut header[44..]).ok()?;
        if !header[36..].starts_with(LAVF_LIST) {
            return None;
        }
        36 + LAVF_LIST.len()
    } else {
        36
    };
    let data_size = riff_size.checked_sub(data_offset as u32)?;
    let data = &header[data_offset..data_offset + 8];
    if data_size == 0
        || !data_size.is_multiple_of(2)
        || &data[..4] != b"data"
        || data[4..] != data_size.to_le_bytes()
    {
        return None;
    }
    Some((input, data_size, metadata.len()))
}

pub(crate) fn try_read_pcm_wav<'a>(
    path: &Path,
    scratch: &'a Path,
    cancel: &AtomicBool,
) -> Result<Option<Segment<'a>>> {
    checkpoint(cancel)?;
    let Some((input, data_size, file_size)) = pcm_wav(path) else {
        return Ok(None);
    };
    let mut payload = input.take(u64::from(data_size));
    let segment = if data_size <= MAX_BUFFERED_BYTES {
        let mut bytes = Vec::with_capacity(data_size as usize);
        copy_stream(path, &mut payload, &mut bytes, cancel)?;
        Segment::Buffered(bytes)
    } else {
        copy_stream(path, &mut payload, &mut File::create(scratch)?, cancel)?;
        Segment::File(scratch)
    };
    ensure!(
        payload.limit() == 0 && payload.get_ref().metadata()?.len() == file_size,
        "WAV size changed during copy"
    );
    Ok(Some(segment))
}

fn copy_stream(
    path: &Path,
    reader: &mut impl Read,
    output: &mut impl Write,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        checkpoint(cancel)?;
        let n = reader
            .read(&mut buffer)
            .with_context(|| format!("read {}", path.display()))?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
    }
    Ok(())
}

pub(crate) fn silence(frames: u64, output: &mut impl Write, cancel: &AtomicBool) -> Result<()> {
    let mut bytes = frames.checked_mul(2).context("pause length overflow")?;
    let buffer = [0; CHUNK];
    while bytes > 0 {
        checkpoint(cancel)?;
        let n = bytes.min(CHUNK as u64) as usize;
        output.write_all(&buffer[..n])?;
        bytes -= n as u64;
    }
    Ok(())
}
