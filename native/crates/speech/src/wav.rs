//! Strict RIFF/WAVE PCM-16 validation and audible-signal verification.
//!
//! Matches the signal thresholds in `story_audiobook.speech.audio` and `tts_worker.py`
//! so silent, truncated, or malformed worker outputs are rejected before promotion.

use crate::types::{WavInfo, is_reparse_or_symlink};
use anyhow::{Context, Result, bail, ensure};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MIN_AUDIBLE_PEAK_PCM: i32 = 32;
const MIN_LOW_PEAK_PCM: i32 = 64;
const MIN_LOW_PEAK_RMS_PCM: f64 = 8.0;
const PCM_READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
struct FmtHeader {
    audio_format: u16,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    bits_per_sample: u16,
}

fn parse_wav_chunks(file: &mut File, path: &Path) -> Result<(FmtHeader, u64, u32)> {
    let file_len = file
        .metadata()
        .with_context(|| format!("Failed to stat WAV file: {}", path.display()))?
        .len();
    ensure!(
        file_len >= 44,
        "WAV file is too small ({file_len} bytes): {}",
        path.display()
    );

    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)
        .with_context(|| format!("Failed to read RIFF header: {}", path.display()))?;
    ensure!(
        &riff[0..4] == b"RIFF" && &riff[8..12] == b"WAVE",
        "Invalid RIFF/WAVE header in {}",
        path.display()
    );

    let mut pos: u64 = 12;
    let mut fmt: Option<FmtHeader> = None;
    let mut data_span: Option<(u64, u32)> = None;

    while pos + 8 <= file_len {
        let mut hdr = [0u8; 8];
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let chunk_id = &hdr[0..4];
        let chunk_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(u64::from(chunk_size))
            .ok_or_else(|| anyhow::anyhow!("WAV chunk size overflow in {}", path.display()))?;
        ensure!(
            data_end <= file_len,
            "Truncated WAV chunk {:?} in {} (expected end {data_end}, file len {file_len})",
            String::from_utf8_lossy(chunk_id),
            path.display()
        );

        if chunk_id == b"fmt " {
            ensure!(
                chunk_size >= 16,
                "Truncated WAV fmt chunk ({chunk_size} bytes) in {}",
                path.display()
            );
            let mut body = [0u8; 16];
            file.read_exact(&mut body)?;
            fmt = Some(FmtHeader {
                audio_format: u16::from_le_bytes([body[0], body[1]]),
                channels: u16::from_le_bytes([body[2], body[3]]),
                sample_rate: u32::from_le_bytes([body[4], body[5], body[6], body[7]]),
                block_align: u16::from_le_bytes([body[12], body[13]]),
                bits_per_sample: u16::from_le_bytes([body[14], body[15]]),
            });
        } else if chunk_id == b"data" && data_span.is_none() {
            data_span = Some((data_start, chunk_size));
        }

        let padded_end = data_end + u64::from(chunk_size & 1);
        if padded_end > file_len {
            // Tolerate missing trailing pad byte only on the final chunk if payload itself is intact.
            break;
        }
        pos = padded_end;
    }

    let fmt =
        fmt.ok_or_else(|| anyhow::anyhow!("WAV file is missing fmt chunk: {}", path.display()))?;
    let (data_start, data_size) = data_span
        .ok_or_else(|| anyhow::anyhow!("WAV file is missing data chunk: {}", path.display()))?;
    Ok((fmt, data_start, data_size))
}

/// Validates a user-supplied WAV reference file for voice creation or preset import.
///
/// Rejects symlinks/reparse points, empty/non-regular files, and malformed/empty WAVs.
pub(crate) fn validate_wav_source(path: &Path) -> Result<()> {
    ensure!(
        !is_reparse_or_symlink(path),
        "Refusing symlink or reparse-point WAV reference: {}",
        path.display()
    );
    ensure!(
        path.is_file(),
        "Reference WAV file does not exist: {}",
        path.display()
    );
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open reference WAV file: {}", path.display()))?;
    let (fmt, _data_start, data_size) = parse_wav_chunks(&mut file, path)?;
    ensure!(
        matches!(fmt.audio_format, 1 | 3 | 0xFFFE),
        "Unsupported reference WAV format {} in {}",
        fmt.audio_format,
        path.display()
    );
    ensure!(
        (1..=2).contains(&fmt.channels),
        "Reference WAV must be mono or stereo (got {} channels) in {}",
        fmt.channels,
        path.display()
    );
    ensure!(
        fmt.sample_rate > 0,
        "Reference WAV has invalid sample_rate 0 in {}",
        path.display()
    );
    ensure!(
        matches!(fmt.bits_per_sample, 8 | 16 | 24 | 32),
        "Unsupported reference WAV bits_per_sample {} in {}",
        fmt.bits_per_sample,
        path.display()
    );
    let frame_bytes = u32::from(fmt.channels) * u32::from(fmt.bits_per_sample / 8);
    ensure!(
        frame_bytes > 0 && u32::from(fmt.block_align) == frame_bytes,
        "Invalid reference WAV block_align {} in {}",
        fmt.block_align,
        path.display()
    );
    ensure!(
        data_size >= frame_bytes && data_size % frame_bytes == 0,
        "Reference WAV has empty or unaligned PCM data in {}",
        path.display()
    );
    Ok(())
}

/// Validates that `path` is a non-empty, non-truncated uncompressed 16-bit PCM WAV file
/// containing an audible signal, and returns its parsed [`WavInfo`].
pub fn validate_wav(path: &Path) -> Result<WavInfo> {
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open WAV file for validation: {}", path.display()))?;
    let (fmt, data_start, data_size) = parse_wav_chunks(&mut file, path)?;
    ensure!(
        fmt.audio_format == 1,
        "Unsupported WAV format {} (expected PCM=1) in {}",
        fmt.audio_format,
        path.display()
    );
    ensure!(
        fmt.channels >= 1,
        "Invalid WAV channel count {} in {}",
        fmt.channels,
        path.display()
    );
    ensure!(
        fmt.sample_rate > 0,
        "Invalid WAV sample rate 0 in {}",
        path.display()
    );
    ensure!(
        fmt.bits_per_sample == 16,
        "Unsupported WAV bits_per_sample {} (expected 16) in {}",
        fmt.bits_per_sample,
        path.display()
    );
    let frame_bytes = u32::from(fmt.channels) * 2;
    ensure!(
        u32::from(fmt.block_align) == frame_bytes,
        "Invalid WAV block_align {} (expected {frame_bytes}) in {}",
        fmt.block_align,
        path.display()
    );
    ensure!(
        data_size > 0,
        "WAV file has empty PCM data chunk: {}",
        path.display()
    );
    ensure!(
        data_size % frame_bytes == 0,
        "WAV PCM data length ({data_size}) is not aligned to {frame_bytes}-byte frames in {}",
        path.display()
    );

    file.seek(SeekFrom::Start(data_start))?;
    let mut remaining = data_size as usize;
    let mut buf = vec![0u8; PCM_READ_CHUNK_BYTES.min(remaining)];
    let mut peak_abs: i32 = 0;
    let mut sum_sq: f64 = 0.0;
    let mut total_samples: u64 = 0;

    while remaining > 0 {
        let to_read = buf.len().min(remaining);
        // Ensure chunk boundary stays on an even 2-byte PCM sample boundary.
        let aligned = if to_read >= 2 { to_read & !1 } else { 2 };
        let read_len = aligned.min(remaining);
        file.read_exact(&mut buf[..read_len])?;
        for pair in buf[..read_len].as_chunks::<2>().0 {
            let sample = i32::from(i16::from_le_bytes([pair[0], pair[1]]));
            let abs = sample.abs();
            if abs > peak_abs {
                peak_abs = abs;
            }
            sum_sq += f64::from(sample) * f64::from(sample);
            total_samples += 1;
        }
        remaining -= read_len;
    }

    let frame_count = u64::from(data_size) / u64::from(frame_bytes);
    let rms_pcm = if total_samples > 0 {
        (sum_sq / (total_samples as f64)).sqrt()
    } else {
        0.0
    };

    if frame_count == 0
        || peak_abs < MIN_AUDIBLE_PEAK_PCM
        || (peak_abs < MIN_LOW_PEAK_PCM && rms_pcm < MIN_LOW_PEAK_RMS_PCM)
    {
        bail!(
            "WAV output is silent or below audible threshold (frames={frame_count}, peak={peak_abs}/32768, rms={rms_pcm:.2}): {}",
            path.display()
        );
    }

    Ok(WavInfo {
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        bits_per_sample: fmt.bits_per_sample,
        frame_count,
        peak_abs,
        rms_pcm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn build_wav(
        channels: u16,
        sample_rate: u32,
        samples: &[i16],
        extra_chunk: Option<(&[u8; 4], &[u8])>,
    ) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let extra_len = extra_chunk.map_or(0u32, |(_, payload)| {
            8 + payload.len() as u32 + (payload.len() as u32 & 1)
        });
        let riff_size = 4 + extra_len + (8 + 16) + (8 + data_len);

        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");

        if let Some((tag, payload)) = extra_chunk {
            out.extend_from_slice(tag);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
        }

        let block_align = channels * 2;
        let byte_rate = sample_rate * u32::from(block_align);
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());

        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn write_temp_wav(bytes: &[u8]) -> NamedTempFile {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(bytes).unwrap();
        f.flush().unwrap();
        f
    }

    #[test]
    fn accepts_valid_mono_and_extra_odd_chunk() {
        let samples = vec![1200i16; 240];
        let wav = build_wav(1, 24_000, &samples, Some((b"JUNK", b"abc")));
        let f = write_temp_wav(&wav);
        let info = validate_wav(f.path()).unwrap();
        assert_eq!(info.sample_rate, 24_000);
        assert_eq!(info.channels, 1);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.frame_count, 240);
        assert_eq!(info.peak_abs, 1200);
    }

    #[test]
    fn rejects_silent_or_low_rms_wav() {
        let silent = write_temp_wav(&build_wav(1, 24_000, &vec![0i16; 240], None));
        assert!(validate_wav(silent.path()).is_err());

        // Peak 40 (>=32, <64) with single spike and rest 0 -> RMS < 8.0 -> rejected.
        let mut low_rms_samples = vec![0i16; 240];
        low_rms_samples[0] = 40;
        let low_rms = write_temp_wav(&build_wav(1, 24_000, &low_rms_samples, None));
        assert!(validate_wav(low_rms.path()).is_err());
    }

    #[test]
    fn rejects_truncated_empty_and_non_wav() {
        let mut garbage = NamedTempFile::new().unwrap();
        garbage
            .write_all(b"not a wav file at all, just random bytes for testing")
            .unwrap();
        assert!(validate_wav(garbage.path()).is_err());

        let empty_data = write_temp_wav(&build_wav(1, 24_000, &[], None));
        assert!(validate_wav(empty_data.path()).is_err());

        let mut valid = build_wav(1, 24_000, &vec![800i16; 240], None);
        valid.truncate(valid.len() - 10);
        let truncated = write_temp_wav(&valid);
        assert!(validate_wav(truncated.path()).is_err());
    }
}
