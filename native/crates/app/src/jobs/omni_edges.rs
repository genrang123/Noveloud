//! Remove only excess edge padding from a newly synthesized OmniVoice WAV.
//! Never edit voice samples, published clips, or silence inside an utterance.
use anyhow::Result;
use std::{fs, path::Path};

const HEADER: usize = 44;
const STEP: usize = 240; // 10 ms at 24 kHz
const KEEP: usize = 10; // Keep 100 ms of room for quiet consonants on each side.
const MAX_TRIM: usize = 60; // At most 600 ms per edge, even on a very quiet take.
const PAD_BYTES: usize = 8 * STEP * 2; // 80 ms of digital silence on both sides.

pub(super) fn trim_staged(path: &Path) -> Result<()> {
    // This is the worker's bounded, mono PCM16 layout. Leave other valid WAVs
    // to the normal validator and decoder instead of reinterpreting chunks.
    if fs::metadata(path)?.len() > 4 * 1024 * 1024 {
        return Ok(());
    }
    let mut wav = fs::read(path)?;
    if compact(&mut wav) {
        fs::write(path, wav)?;
    }
    Ok(())
}

fn compact(wav: &mut Vec<u8>) -> bool {
    if wav.len() < HEADER + 2 * STEP * (2 * KEEP + 1)
        || !wav.len().is_multiple_of(2)
        || &wav[..4] != b"RIFF"
        || wav[4..8] != ((wav.len() - 8) as u32).to_le_bytes()
        || &wav[8..24] != b"WAVEfmt \x10\0\0\0\x01\0\x01\0"
        || wav[24..28] != 24_000u32.to_le_bytes()
        || wav[28..32] != 48_000u32.to_le_bytes()
        || &wav[32..40] != b"\x02\0\x10\0data"
        || wav[40..44] != ((wav.len() - HEADER) as u32).to_le_bytes()
    {
        return false;
    }
    let pcm = &wav[HEADER..];
    // Expect the worker's zero pad. Do not treat arbitrary quiet speech as padding.
    if !pcm[..PAD_BYTES].iter().all(|&b| b == 0)
        || !pcm[pcm.len() - PAD_BYTES..].iter().all(|&b| b == 0)
    {
        return false;
    }
    let power = |block: &[u8]| -> u64 {
        block
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| {
                let x = i64::from(i16::from_le_bytes(pair));
                (x * x) as u64
            })
            .sum()
    };
    let blocks = pcm.chunks_exact(STEP * 2);
    let peak = blocks.clone().map(power).max().unwrap_or(0);
    // At most the exporter's -46 dBFS quiet threshold. Lower it for soft voices.
    let threshold = (164 * 164 * STEP as u64).min(peak / 625);
    if threshold == 0 {
        return false;
    }
    let quiet = |block: &&[u8]| power(block) < threshold;
    // The energy gate estimates the desired gap. Only remove exact zero
    // samples, even when a breath or a soft syllable falls below that gate.
    let zero = |block: &&[u8]| block.iter().all(|&byte| byte == 0);
    let leading = blocks.clone().take(MAX_TRIM).take_while(zero).count();
    let trailing = pcm
        .rchunks_exact(STEP * 2)
        .take(MAX_TRIM)
        .take_while(zero)
        .count();
    let head = blocks
        .take_while(quiet)
        .count()
        .saturating_sub(KEEP)
        .min(leading);
    let tail = pcm
        .rchunks_exact(STEP * 2)
        .take_while(quiet)
        .count()
        .saturating_sub(KEEP)
        .min(trailing);
    if head + tail == 0 {
        return false;
    }
    let start = HEADER + head * STEP * 2;
    let end = wav.len() - tail * STEP * 2;
    if end <= start + 2 * KEEP * STEP * 2 {
        return false;
    }
    let len = (end - start) as u32;
    wav.copy_within(start..end, HEADER);
    wav.truncate(HEADER + len as usize);
    wav[4..8].copy_from_slice(&(36 + len).to_le_bytes());
    wav[40..44].copy_from_slice(&len.to_le_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(level: i16) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\xc0\x5d\0\0\x80\xbb\0\0\x02\0\x10\0data\0\0\0\0".to_vec();
        for (value, steps) in [(0, 50), (level, 15), (0, 65), (level, 20), (0, 30)] {
            for _ in 0..steps * STEP {
                wav.extend_from_slice(&value.to_le_bytes());
            }
        }
        let size = wav.len() as u32;
        wav[4..8].copy_from_slice(&(size - 8).to_le_bytes());
        wav[40..44].copy_from_slice(&(size - 44).to_le_bytes());
        wav
    }

    #[test]
    fn removes_only_outer_quiet_and_preserves_all_inner_samples() {
        let mut wav = sample(5000);
        let original = wav.clone();
        assert!(compact(&mut wav));
        assert_eq!(
            &wav[HEADER..],
            &original[HEADER + 40 * STEP * 2..original.len() - 20 * STEP * 2]
        );
        assert_eq!(wav[4..8], ((wav.len() - 8) as u32).to_le_bytes());
        assert_eq!(wav[40..44], ((wav.len() - HEADER) as u32).to_le_bytes());
        assert!(!compact(&mut wav));
    }

    #[test]
    fn leaves_soft_onsets_and_bounds_the_cut_on_long_quiet_takes() {
        let mut wav = sample(1000);
        // A soft syllable below -46 dBFS is above the voice-relative threshold.
        for x in wav[HEADER + 20 * STEP * 2..HEADER + 30 * STEP * 2].chunks_exact_mut(2) {
            x.copy_from_slice(&80i16.to_le_bytes());
        }
        let before = wav.clone();
        assert!(compact(&mut wav));
        assert_eq!(
            &wav[HEADER..],
            &before[HEADER + 10 * STEP * 2..before.len() - 20 * STEP * 2]
        );
        let mut long = sample(4000);
        long[HEADER..HEADER + 65 * STEP * 2].fill(0);
        let len = long.len();
        assert!(compact(&mut long));
        assert_eq!(len - long.len(), (MAX_TRIM + 20) * STEP * 2);
    }

    #[test]
    fn preserves_even_one_bit_at_both_edges_of_loud_speech() {
        let mut wav = sample(12_000);
        let start = HEADER + 10 * STEP * 2;
        let end = wav.len() - 10 * STEP * 2;
        wav[start] = 1;
        wav[end - 2..end].copy_from_slice(&(-1i16).to_le_bytes());
        let before = wav.clone();
        assert!(compact(&mut wav));
        assert_eq!(&wav[HEADER..], &before[start..end]);
    }

    #[test]
    fn trims_each_edge_independently_when_room_tone_limits_one_cut() {
        // In the 500 ms head and 300 ms tail, replace some zeros next to speech
        // with quiet PCM. One edge runs out of zeros and the other must still
        // reach its 100 ms target, counting quiet PCM toward that target.
        let block = STEP * 2;
        for (head_pad, tail_pad, head_cut, tail_cut) in [(13, 27, 13, 20), (47, 8, 40, 8)] {
            let mut wav = sample(12_000);
            let end = wav.len();
            let head = HEADER + head_pad * block..HEADER + 50 * block;
            let tail = end - 30 * block..end - tail_pad * block;
            for span in [head, tail] {
                for pair in wav[span].chunks_exact_mut(2) {
                    pair.copy_from_slice(&80i16.to_le_bytes());
                }
            }
            let before = wav.clone();
            assert!(compact(&mut wav));
            assert_eq!(
                &wav[HEADER..],
                &before[HEADER + head_cut * block..end - tail_cut * block]
            );
        }
    }

    #[test]
    fn skips_silence_unpadded_samples_and_foreign_layouts() {
        let mut different = sample(2000);
        different[36..40].copy_from_slice(b"LIST");
        let mut unpadded = sample(2000);
        unpadded[HEADER] = 9;
        for mut wav in [sample(0), different, unpadded, vec![0; 8]] {
            let before = wav.clone();
            assert!(!compact(&mut wav));
            assert_eq!(wav, before);
        }
    }
}
