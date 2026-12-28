//! An independent index for MP3 chapters synthesized by this preview. Index keys
//! include the effective text and span IDs, so editing a passage breaks the link
//! to the old recording without deleting that recording or touching a book DB.
use anyhow::{Context, Result, ensure};
use reader_core::{Cue, Timeline};
use reader_export::AudioIndex;
use reader_storage::{Row, Track};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub fn row_id(index: usize, row: &Row) -> i64 {
    row.id.unwrap_or(-(index as i64) - 1)
}

pub fn key(edition: &str, language: &str, rows: &[Row]) -> String {
    let mut hash = Sha256::new();
    hash.update(edition);
    hash.update([0]);
    hash.update(language);
    for (i, r) in rows.iter().enumerate() {
        hash.update(row_id(i, r).to_le_bytes());
        hash.update([r.stale as u8]);
        // Keep existing unaffected recording keys byte-for-byte compatible.
        if !r.pauses.is_empty()
            || (r.segment_type == "dialogue" && !matches!(r.emotion.as_str(), "" | "neutral"))
        {
            hash.update(b"\xffdirection-v1");
            hash.update((r.emotion.len() as u64).to_le_bytes());
            hash.update(r.emotion.as_bytes());
            hash.update((r.pauses.len() as u64).to_le_bytes());
            for (offset, level) in &r.pauses {
                hash.update((*offset as u64).to_le_bytes());
                hash.update([u8::from(level == "longer")]);
            }
        }
        for text in [
            r.source.as_str(),
            r.voice_role(),
            r.translation.as_deref().unwrap_or(&r.source),
        ] {
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        }
    }
    format!("{:x}", hash.finalize())
}

pub fn save(
    root: &Path,
    id: &str,
    path: &Path,
    segments: &[i64],
    index: &AudioIndex,
) -> Result<()> {
    ensure!(segments.len() == index.cues.len(), "Wrong cue count");
    let folder = root.join("recordings");
    fs::create_dir_all(&folder)?;
    let target = folder.join(format!("{}.mp3", index.sha256));
    let mut tmp = tempfile::NamedTempFile::new_in(&folder)?;
    std::io::copy(&mut File::open(path)?, &mut tmp)?;
    tmp.as_file().sync_all()?;
    if !target.try_exists()? {
        tmp.persist_noclobber(&target)?;
    }
    let cues: Vec<_> = index
        .cues
        .iter()
        .zip(segments)
        .map(|(c, id)| (*id, c.start_frame, c.end_frame))
        .collect();
    let db = Connection::open(folder.join("index.sqlite3"))?;
    db.execute_batch("PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS tracks(id TEXT PRIMARY KEY,sha TEXT NOT NULL,rate INTEGER NOT NULL,frames INTEGER NOT NULL,peaks BLOB NOT NULL,cues TEXT NOT NULL);")?;
    db.execute(
        "INSERT OR REPLACE INTO tracks VALUES (?,?,?,?,?,?)",
        params![
            id,
            index.sha256,
            index.sample_rate,
            i64::try_from(index.frame_count)?,
            index.peaks,
            serde_json::to_string(&cues)?
        ],
    )?;
    Ok(())
}

pub fn load(root: &Path, id: &str, cancel: &AtomicBool) -> Result<Option<Track>> {
    let Some(index) = RecordingIndex::open(root)? else {
        return Ok(None);
    };
    index.load(id, cancel)
}

pub struct RecordingIndex {
    folder: PathBuf,
    db: Connection,
}

impl RecordingIndex {
    pub fn open(root: &Path) -> Result<Option<Self>> {
        let folder = root.join("recordings");
        let path = folder.join("index.sqlite3");
        if !path.try_exists()? {
            return Ok(None);
        }
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Some(Self { folder, db }))
    }

    const LOOKUP: &str = "SELECT sha,rate,frames,peaks,cues FROM tracks WHERE id=?";

    // Check a batch of keys in one short read transaction. Re-read hits when
    // verifying them so we never queue a book's worth of peaks and cues.
    pub fn retain_matches<'a>(
        &mut self,
        keys: impl Iterator<Item = &'a mut Option<String>>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let mut query = tx.prepare_cached(Self::LOOKUP)?;
        for key in keys {
            ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
            if let Some(id) = key
                && !query.exists([id.as_str()])?
            {
                *key = None;
            }
        }
        drop(query);
        tx.commit()?;
        Ok(())
    }

    pub fn load(&self, id: &str, cancel: &AtomicBool) -> Result<Option<Track>> {
        let Some((sha, rate, frames, peaks, cues)) = self
            .db
            .prepare_cached(Self::LOOKUP)?
            .query_row([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get::<_, i64>(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .optional()?
        else {
            return Ok(None);
        };
        ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid receipt"
        );
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let mut file = options.open(self.folder.join(format!("{sha}.mp3")))?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 262144];
        loop {
            ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        ensure!(sha == format!("{:x}", hash.finalize()), "Invalid recording");
        file.rewind()?;
        let cues = serde_json::from_str::<Vec<(i64, u64, u64)>>(&cues)?
            .into_iter()
            .map(|(span, start, end)| Cue { span, start, end })
            .collect();
        let timeline =
            Timeline::new(rate, frames.try_into()?, cues).context("Invalid recording timeline")?;
        Ok(Some(Track {
            identity: sha,
            file,
            timeline,
            peaks,
        }))
    }
}
