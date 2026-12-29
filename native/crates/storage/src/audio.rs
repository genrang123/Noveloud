use super::{Row, check_path, held_file, setting};
use anyhow::{Result, ensure};
use reader_core::{Cue, Timeline};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Debug)]
pub struct Track {
    pub identity: String,
    // Keep the verified handle instead of reopening a possibly replaced path at play time.
    pub file: File,
    pub timeline: Timeline,
    pub peaks: Vec<u8>,
}

/// Metadata and the locked file are captured together with the chapter text.
/// No file handle is exposed to the player until verification has completed.
pub struct PendingAudio(pub(super) Result<Option<PendingTrack>>);

pub(super) struct PendingTrack {
    track: Track,
    sha256: Option<String>,
}

impl PendingAudio {
    pub fn verify(self, cancelled: impl Fn() -> bool) -> Result<Option<Track>> {
        let Some(PendingTrack { mut track, sha256 }) = self.0? else {
            return Ok(None);
        };
        if let Some(expected) = sha256 {
            let mut digest = Sha256::new();
            let mut buffer = vec![0; 256 * 1024];
            loop {
                ensure!(!cancelled(), "Chapter changed");
                let count = track.file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
            }
            ensure!(
                expected == format!("{:x}", digest.finalize()),
                "Audio digest mismatch"
            );
            track.file.rewind()?;
        }
        Ok(Some(track))
    }
}

pub(super) fn load(
    db: &Connection,
    root: &Path,
    chapter: i64,
    language: &str,
    rows: &[Row],
) -> Result<Option<PendingTrack>> {
    let Some((fingerprint, current)) = db
        .prepare_cached("SELECT fingerprint,current FROM audio WHERE chapter=? AND version=?")?
        .query_row(params![chapter, language], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    ensure!(
        current && !fingerprint.is_empty() && !rows.iter().any(|s| s.stale),
        "Stale audio"
    );
    let (size, mtime, rate, frames, peaks): (i64, i64, u32, i64, Vec<u8>) = db.query_row(
        "SELECT file_size,file_mtime_ns,sample_rate,frame_count,peaks FROM chapter_audio_index
        WHERE chapter=? AND version=? AND audio_fingerprint=? AND index_version=1",
        params![chapter, language, fingerprint],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let audio = root.join("audio");
    check_path(&audio)?;
    let folder = audio.join(language);
    check_path(&folder)?;
    let file = held_file(&folder.join(format!("{chapter:04}.mp3")))?;
    let meta = file.metadata()?;
    ensure!(
        size > 0
            && size as u64 == meta.len()
            && meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos() == mtime as u128,
        "Chapter MP3 differs from the index"
    );
    let sha256 =
        if let Some(raw) = setting(db, &format!("chapter_audio_receipt:{language}:{chapter}"))? {
            let receipt: serde_json::Value = serde_json::from_str(&raw)?;
            ensure!(
                receipt["fingerprint"] == fingerprint
                    && receipt["file"] == serde_json::json!([size, mtime])
                    && receipt.get("stale").is_none_or(|v| v == false),
                "Invalid audio receipt"
            );
            Some(
                receipt["sha256"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("Missing audio digest"))?
                    .to_owned(),
            )
        } else {
            None
        };
    let cues = db
        .prepare(
            "SELECT span_id,start_frame,end_frame FROM chapter_audio_cues
        WHERE chapter=? AND version=? ORDER BY ordinal",
        )?
        .query_map(params![chapter, language], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?
        .map(|row| {
            let (span, start, end) = row?;
            Ok(Cue {
                span,
                start: start.try_into()?,
                end: end.try_into()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let ids: HashSet<i64> = rows.iter().filter_map(|s| s.id).collect();
    ensure!(cues.iter().all(|c| ids.contains(&c.span)), "Unrelated cue");
    let timeline = Timeline::new(rate, frames.try_into()?, cues)
        .ok_or_else(|| anyhow::anyhow!("Invalid timeline"))?;
    Ok(Some(PendingTrack {
        track: Track {
            identity: sha256
                .clone()
                .unwrap_or_else(|| format!("{fingerprint}-{size}-{mtime}")),
            file,
            timeline,
            peaks,
        },
        sha256,
    }))
}
