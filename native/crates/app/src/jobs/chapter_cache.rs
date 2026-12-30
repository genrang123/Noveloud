//! Lossless per-chapter audio cache (FLAC) and retention cleanup for Q41/Q47.
//! Unfinished runs stay protected across restarts; shared blobs and workspace data
//! outside the audio cache are never deleted.
use anyhow::{Result, ensure};
use reader_core::{Cue, Timeline};
use reader_export::{AudioIndex, SAMPLE_RATE};
use reader_speech::{CANONICAL_SUPPORTED_LANGUAGES, PresetStore, UserPreset};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const DEFAULT_RETENTION_DAYS: u32 = 30;
pub(super) const DEFAULT_LIMIT_GB: u32 = 30;
const BYTES_PER_GB: u64 = 1024 * 1024 * 1024;
const CHAPTER_CACHE_DIR: &str = "chapter-cache";
const CLIPS_DIR: &str = "clips";

static LIVE_RUNS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

fn live_runs() -> &'static Mutex<HashSet<String>> {
    LIVE_RUNS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(super) fn is_live_run(run_id: &str) -> bool {
    live_runs()
        .lock()
        .map(|guard| guard.contains(run_id))
        .unwrap_or(false)
}

/// Tracks an in-flight render run in memory so another concurrent run for the same
/// job cannot mark it superseded before it exits.
pub(super) struct RunGuard {
    run_id: String,
}

impl RunGuard {
    pub(super) fn begin() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        let run_id = format!("{nanos:032x}-{:08x}-{seq:08x}", std::process::id());
        if let Ok(mut guard) = live_runs().lock() {
            guard.insert(run_id.clone());
        }
        Self { run_id }
    }

    pub(super) fn id(&self) -> &str {
        &self.run_id
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = live_runs().lock() {
            guard.remove(&self.run_id);
        }
    }
}

pub(super) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64
}

pub(super) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn check_regular_file(path: &Path) -> Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(!meta.is_symlink() && meta.is_file(), "Not a regular file");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Reparse point");
    }
    Ok(meta.len())
}

fn is_locked_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Remove a tracked cache blob safely. Returns:
/// - `Ok(Some(bytes))` when deleted (or already absent),
/// - `Ok(None)` when skipped because the path is locked or unsafe (caller keeps DB row).
pub(super) fn remove_tracked_file(path: &Path) -> Result<Option<u64>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Some(0)),
        Err(err) => return Err(err.into()),
    };
    if meta.is_symlink() || !meta.is_file() {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Ok(None);
        }
    }
    let size = meta.len();
    match fs::remove_file(path) {
        Ok(()) => Ok(Some(size)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Some(0)),
        Err(err) if is_locked_error(&err) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn sha256_file_cancellable(path: &Path, cancel: &AtomicBool) -> Result<String> {
    check_regular_file(path)?;
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn update_str(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

pub(super) struct KeyPart<'a> {
    pub row_id: i64,
    pub text: &'a str,
    pub voice_spec: &'a str,
    pub voice_fingerprint: &'a str,
    pub dialogue: bool,
    pub row_emotion: &'a str,
    pub tag_emotion: Option<&'a str>,
    pub gap_ms: u32,
    pub silence_ms: u32,
}

pub(super) struct ChapterKeySpec<'a> {
    pub engine: &'a str,
    pub device: &'a str,
    pub model_stamp: &'a str,
    pub language: &'a str,
    pub markup: bool,
    pub pause_ms: u32,
    pub parts: &'a [KeyPart<'a>],
}

pub(super) fn chapter_key(spec: &ChapterKeySpec<'_>) -> String {
    let mut hash = Sha256::new();
    update_str(&mut hash, "noveloud-chapter-cache-v1");
    hash.update(SAMPLE_RATE.to_le_bytes());
    update_str(&mut hash, "flac-mono-s16le");
    update_str(&mut hash, super::cache_engine(spec.engine));
    if super::canonical_engine(spec.engine) == super::OMNI_LOCAL {
        update_str(&mut hash, super::clip_version(spec.engine));
    }
    update_str(&mut hash, spec.device);
    update_str(&mut hash, spec.model_stamp);
    update_str(&mut hash, spec.language);
    hash.update([u8::from(spec.markup)]);
    hash.update(spec.pause_ms.to_le_bytes());
    hash.update((spec.parts.len() as u64).to_le_bytes());
    for part in spec.parts {
        hash.update(part.row_id.to_le_bytes());
        update_str(&mut hash, part.text);
        update_str(&mut hash, part.voice_spec);
        update_str(&mut hash, part.voice_fingerprint);
        hash.update([u8::from(part.dialogue)]);
        update_str(&mut hash, part.row_emotion);
        update_str(&mut hash, part.tag_emotion.unwrap_or(""));
        hash.update(part.gap_ms.to_le_bytes());
        hash.update(part.silence_ms.to_le_bytes());
    }
    format!("{:x}", hash.finalize())
}

pub(super) fn job_key(
    book_cache_id: &str,
    edition: &str,
    chapter_ids: &[i64],
    engine: &str,
    cuda: bool,
) -> String {
    let mut hash = Sha256::new();
    update_str(&mut hash, "noveloud-render-job-v1");
    update_str(&mut hash, book_cache_id);
    update_str(&mut hash, edition);
    update_str(&mut hash, super::cache_engine(engine));
    hash.update([u8::from(cuda)]);
    hash.update((chapter_ids.len() as u64).to_le_bytes());
    for id in chapter_ids {
        hash.update(id.to_le_bytes());
    }
    format!("{:x}", hash.finalize())
}

#[derive(Default)]
pub(super) struct VoiceCatalog {
    presets: Vec<UserPreset>,
    scanned: AtomicU64,
    by_id: OnceLock<HashMap<String, usize>>,
    by_language: [OnceLock<(String, Option<usize>)>; CANONICAL_SUPPORTED_LANGUAGES.len()],
}

impl VoiceCatalog {
    pub(super) fn load(workspace: &Path, engine: &str) -> Self {
        let dir = (super::canonical_engine(engine) == super::OMNI_LOCAL)
            .then(|| workspace.join("voices"));
        let presets = dir
            .filter(|p| p.is_dir())
            .and_then(|p| PresetStore::new(p).ok())
            .and_then(|store| store.list_user_presets().ok())
            .unwrap_or_default();
        Self {
            presets,
            ..Self::default()
        }
    }

    fn automatic_index(&self, language: &str) -> Option<usize> {
        let resolve = || {
            self.presets
                .iter()
                .position(|p| p.to_base_voice().supports_language(language))
        };
        // Cache hits and misses for this render only. Keep exact tags since
        // e.g. en and en-GB can select different presets in folder order.
        for slot in &self.by_language {
            let (tag, index) = slot.get_or_init(|| (language.to_owned(), resolve()));
            if tag == language {
                return *index;
            }
        }
        // A book can use more distinct tags than the supported language count.
        resolve()
    }

    fn explicit_preset(&self, spec: &str) -> Option<&UserPreset> {
        // Short jobs and voices near the front rarely repay copying every ID.
        // Index larger catalogs after the equivalent of 64 full scans.
        let small = self.presets.len() <= 8;
        if small || self.scanned.load(Ordering::Relaxed) < 64 * self.presets.len() as u64 {
            let mut presets = self.presets.iter();
            let found = presets.find(|p| p.id == spec || p.variants.iter().any(|v| v.id == spec));
            if !small {
                let visited = self.presets.len() - presets.len();
                self.scanned.fetch_add(visited as u64, Ordering::Relaxed);
            }
            return found;
        }
        let index = self.by_id.get_or_init(|| {
            let ids = self.presets.iter().map(|p| 1 + p.variants.len()).sum();
            let mut index = HashMap::with_capacity(ids);
            for (i, preset) in self.presets.iter().enumerate() {
                // An earlier variant wins even over a later base with the same ID.
                index.entry(preset.id.clone()).or_insert(i);
                for variant in &preset.variants {
                    index.entry(variant.id.clone()).or_insert(i);
                }
            }
            index
        });
        index.get(spec).map(|&i| &self.presets[i])
    }

    pub(super) fn fingerprint(
        &self,
        voice_spec: &str,
        language: &str,
        dialogue: bool,
        row_emotion: &str,
        tag_emotion: Option<&str>,
    ) -> String {
        let Some(first) = self.presets.first() else {
            return String::new();
        };
        let spec = voice_spec.trim();
        let preset = if spec.is_empty() {
            self.automatic_index(language).map(|i| &self.presets[i])
        } else if first.id == spec {
            Some(first)
        } else {
            self.explicit_preset(spec)
        };
        let Some(preset) = preset else {
            return String::new();
        };
        if tag_emotion.is_some() || dialogue {
            let mood = tag_emotion.unwrap_or(row_emotion);
            let variant = preset
                .variants
                .iter()
                .find(|v| v.emotion == mood && v.supports_language(language))
                .or_else(|| {
                    preset
                        .variants
                        .iter()
                        .find(|v| v.emotion == "neutral" && v.supports_language(language))
                });
            if let Some(v) = variant {
                return format!(
                    "{}:{}|{}:{}:{}",
                    preset.id, preset.audio_revision, v.id, v.emotion, v.audio_revision
                );
            }
        }
        format!("{}:{}", preset.id, preset.audio_revision)
    }
}

pub(super) fn model_stamp(engine: &str, cuda: bool) -> String {
    if engine.starts_with("tts:") {
        return engine.into();
    }
    let engine_id = super::canonical_engine(engine);
    let Ok(cfg) = crate::model_install::config(engine_id, cuda) else {
        return String::new();
    };
    format!(
        "{}|{}|{}",
        cfg.model_path.display(),
        cfg.hf_cache
            .as_deref()
            .map_or("", |p| p.to_str().unwrap_or("")),
        cfg.worker_script.display()
    )
}

#[derive(Debug, Clone)]
pub(super) struct CachedChapter {
    pub path: PathBuf,
    pub sha256: String,
    pub frame_count: u64,
    pub cues: Vec<(i64, u64, u64)>,
}

pub(super) struct ChapterCache {
    dir: PathBuf,
    db: Connection,
}

impl ChapterCache {
    pub(super) fn open(root: &Path) -> Result<Self> {
        let dir = root.join(CHAPTER_CACHE_DIR);
        fs::create_dir_all(&dir)?;
        let db = open_index(&dir.join("index.sqlite3"))?;
        Ok(Self { dir, db })
    }

    pub(super) fn stage_dir(&self) -> Result<tempfile::TempDir> {
        Ok(tempfile::tempdir_in(&self.dir)?)
    }

    pub(super) fn begin_run(&self, run_id: &str, job_key: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO active_runs(run_id,job_key,started_at,completed_at) VALUES (?,?,?,NULL)",
            params![run_id, job_key, now_unix()],
        )?;
        Ok(())
    }

    pub(super) fn get(
        &self,
        key: &str,
        run_id: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<CachedChapter>> {
        let row: Option<(String, i64, i64, i64, String)> = self
            .db
            .query_row(
                "SELECT sha256,file_size,sample_rate,frame_count,cues_json FROM chapters WHERE cache_key=?",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((sha256, file_size, sample_rate, frame_count, cues_json)) = row else {
            return Ok(None);
        };
        let valid = (|| -> Result<Option<CachedChapter>> {
            if !is_sha256_hex(&sha256)
                || file_size <= 0
                || sample_rate != i64::from(SAMPLE_RATE)
                || frame_count <= 0
            {
                return Ok(None);
            }
            let cues: Vec<(i64, u64, u64)> = match serde_json::from_str(&cues_json) {
                Ok(v) => v,
                Err(_) => return Ok(None),
            };
            let frames = u64::try_from(frame_count).unwrap_or(0);
            let timeline_cues: Vec<Cue> = cues
                .iter()
                .map(|&(span, start, end)| Cue { span, start, end })
                .collect();
            if Timeline::new(SAMPLE_RATE, frames, timeline_cues).is_none() {
                return Ok(None);
            }
            let path = self.dir.join(format!("{sha256}.flac"));
            let actual_len = match check_regular_file(&path) {
                Ok(len) => len,
                Err(_) => return Ok(None),
            };
            if actual_len != file_size as u64 {
                return Ok(None);
            }
            let actual_sha = match sha256_file_cancellable(&path, cancel) {
                Ok(digest) => digest,
                Err(_) if cancel.load(Ordering::Acquire) => anyhow::bail!("Cancelled"),
                Err(_) => return Ok(None),
            };
            if actual_sha != sha256 {
                return Ok(None);
            }
            Ok(Some(CachedChapter {
                path,
                sha256,
                frame_count: frames,
                cues,
            }))
        })()?;
        match valid {
            Some(hit) => {
                let now = now_unix();
                self.db.execute(
                    "UPDATE chapters SET last_used_at=? WHERE cache_key=?",
                    params![now, key],
                )?;
                self.db.execute(
                    "INSERT OR REPLACE INTO run_chapters(run_id,cache_key,sha256) VALUES (?,?,?)",
                    params![run_id, key, &hit.sha256],
                )?;
                Ok(Some(hit))
            }
            None => {
                let _ = self
                    .db
                    .execute("DELETE FROM chapters WHERE cache_key=?", [key]);
                Ok(None)
            }
        }
    }

    pub(super) fn put(
        &self,
        key: &str,
        run_id: &str,
        staged_flac: &Path,
        row_ids: &[i64],
        index: &AudioIndex,
        cancel: &AtomicBool,
    ) -> Result<CachedChapter> {
        ensure!(
            row_ids.len() == index.cues.len(),
            "Chapter cue count mismatch"
        );
        ensure!(is_sha256_hex(&index.sha256), "Invalid chapter checksum");
        ensure!(
            index.sample_rate == SAMPLE_RATE && index.frame_count > 0 && index.file_size > 0,
            "Invalid chapter audio index"
        );
        let cues: Vec<(i64, u64, u64)> = row_ids
            .iter()
            .zip(&index.cues)
            .map(|(&span, c)| (span, c.start_frame, c.end_frame))
            .collect();
        let timeline_cues: Vec<Cue> = cues
            .iter()
            .map(|&(span, start, end)| Cue { span, start, end })
            .collect();
        ensure!(
            Timeline::new(index.sample_rate, index.frame_count, timeline_cues).is_some(),
            "Invalid chapter timeline"
        );
        let target = self.dir.join(format!("{}.flac", index.sha256));
        publish_blob(staged_flac, &target, &index.sha256, cancel)?;
        let actual_size = check_regular_file(&target)?;
        let now = now_unix();
        let cues_json = serde_json::to_string(&cues)?;
        let old_sha: Option<String> = self
            .db
            .query_row(
                "SELECT sha256 FROM chapters WHERE cache_key=?",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        self.db.execute(
            "INSERT OR REPLACE INTO chapters(cache_key,sha256,file_size,sample_rate,frame_count,cues_json,created_at,completed_at,last_used_at)
             VALUES (?,?,?,?,?,?,?,NULL,?)",
            params![
                key,
                &index.sha256,
                i64::try_from(actual_size)?,
                i64::from(index.sample_rate),
                i64::try_from(index.frame_count)?,
                cues_json,
                now,
                now,
            ],
        )?;
        self.db.execute(
            "INSERT OR REPLACE INTO run_chapters(run_id,cache_key,sha256) VALUES (?,?,?)",
            params![run_id, key, &index.sha256],
        )?;
        if let Some(old) = old_sha
            && old != index.sha256
            && is_sha256_hex(&old)
            && !blob_referenced(&self.db, &old)?
        {
            let _ = remove_tracked_file(&self.dir.join(format!("{old}.flac")));
        }
        Ok(CachedChapter {
            path: target,
            sha256: index.sha256.clone(),
            frame_count: index.frame_count,
            cues,
        })
    }

    pub(super) fn finish_run(&self, run_id: &str, job_key: &str) -> Result<()> {
        let now = now_unix();
        let mut to_complete = vec![run_id.to_owned()];
        {
            let mut stmt = self.db.prepare(
                "SELECT run_id FROM active_runs WHERE job_key=? AND completed_at IS NULL AND run_id<>?",
            )?;
            let mut rows = stmt.query(params![job_key, run_id])?;
            while let Some(row) = rows.next()? {
                let other: String = row.get(0)?;
                if !is_live_run(&other) {
                    to_complete.push(other);
                }
            }
        }
        // Finish the snapshot and release its references in one FULL commit.
        let tx = self.db.unchecked_transaction()?;
        for id in &to_complete {
            if id == run_id {
                tx.execute(
                    "UPDATE chapters SET completed_at=?, last_used_at=?
                     WHERE cache_key IN (SELECT cache_key FROM run_chapters WHERE run_id=?)",
                    params![now, now, id],
                )?;
            } else {
                tx.execute(
                    "UPDATE chapters SET completed_at=COALESCE(completed_at, ?)
                     WHERE cache_key IN (SELECT cache_key FROM run_chapters WHERE run_id=?)",
                    params![now, id],
                )?;
            }
            tx.execute(
                "UPDATE active_runs SET completed_at=? WHERE run_id=?",
                params![now, id],
            )?;
        }
        tx.execute("DELETE FROM active_runs WHERE completed_at IS NOT NULL", [])?;
        tx.commit()?;
        Ok(())
    }
}

fn open_index(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA busy_timeout=5000;
         PRAGMA synchronous=FULL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS chapters(
             cache_key TEXT PRIMARY KEY,
             sha256 TEXT NOT NULL,
             file_size INTEGER NOT NULL,
             sample_rate INTEGER NOT NULL,
             frame_count INTEGER NOT NULL,
             cues_json TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             completed_at INTEGER,
             last_used_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS active_runs(
             run_id TEXT PRIMARY KEY,
             job_key TEXT NOT NULL,
             started_at INTEGER NOT NULL,
             completed_at INTEGER
         );
         CREATE TABLE IF NOT EXISTS run_chapters(
             run_id TEXT NOT NULL,
             cache_key TEXT NOT NULL,
             sha256 TEXT NOT NULL,
             PRIMARY KEY(run_id, cache_key),
             FOREIGN KEY(run_id) REFERENCES active_runs(run_id) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS idx_chapters_sha256 ON chapters(sha256);
         CREATE INDEX IF NOT EXISTS idx_chapters_last_used ON chapters(last_used_at);
         CREATE INDEX IF NOT EXISTS idx_run_chapters_sha256 ON run_chapters(sha256);
         CREATE INDEX IF NOT EXISTS idx_active_runs_job ON active_runs(job_key);",
    )?;
    Ok(db)
}

fn blob_referenced(db: &Connection, sha256: &str) -> Result<bool> {
    let in_chapters: i64 = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chapters WHERE sha256=?)",
        [sha256],
        |r| r.get(0),
    )?;
    if in_chapters != 0 {
        return Ok(true);
    }
    let in_unfinished: i64 = db.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM run_chapters rc
             JOIN active_runs r ON r.run_id = rc.run_id
             WHERE r.completed_at IS NULL AND rc.sha256 = ?
         )",
        [sha256],
        |r| r.get(0),
    )?;
    Ok(in_unfinished != 0)
}

fn publish_blob(
    staged: &Path,
    target: &Path,
    expected_sha: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    if check_regular_file(target).is_ok()
        && sha256_file_cancellable(target, cancel).is_ok_and(|d| d == expected_sha)
    {
        return Ok(());
    }
    match fs::hard_link(staged, target) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if check_regular_file(target).is_ok()
                && sha256_file_cancellable(target, cancel).is_ok_and(|d| d == expected_sha)
            {
                return Ok(());
            }
            let _ = remove_tracked_file(target);
            fs::rename(staged, target).or_else(|_| fs::hard_link(staged, target))?;
            Ok(())
        }
        Err(_) => {
            fs::rename(staged, target)?;
            Ok(())
        }
    }
}

// Sample only a bounded prefix. A miss merely defers this optional index.
const RETAINED_SAMPLE: &str = "SELECT EXISTS(
    SELECT 1 FROM (SELECT ephemeral FROM clips LIMIT 128) WHERE ephemeral=0)";

pub(super) fn init_clips_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA busy_timeout=5000;
         PRAGMA synchronous=FULL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS clips(
             key TEXT PRIMARY KEY,
             digest TEXT NOT NULL,
             created TEXT DEFAULT CURRENT_TIMESTAMP
         );
         CREATE TABLE IF NOT EXISTS clip_runs(
             run_id TEXT PRIMARY KEY,
             job_key TEXT NOT NULL,
             started_at INTEGER NOT NULL,
             completed_at INTEGER
         );
         CREATE TABLE IF NOT EXISTS clip_refs(
             run_id TEXT NOT NULL,
             clip_key TEXT NOT NULL,
             digest TEXT NOT NULL,
             PRIMARY KEY(run_id, clip_key),
             FOREIGN KEY(run_id) REFERENCES clip_runs(run_id) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS idx_clips_digest ON clips(digest);
         CREATE INDEX IF NOT EXISTS idx_clip_refs_digest ON clip_refs(digest);
         CREATE INDEX IF NOT EXISTS idx_clip_runs_job ON clip_runs(job_key);",
    )?;
    let (has_ephemeral, has_index): (bool, bool) = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clips') WHERE name='ephemeral'),
                EXISTS(SELECT 1 FROM pragma_index_list('clips') WHERE name='idx_clips_ephemeral_digest')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !has_ephemeral {
        db.execute(
            "ALTER TABLE clips ADD COLUMN ephemeral INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    // A temporary-only cache would index every write without skipping any receipts.
    // A large temporary cache must also stay cheap to reopen between chapters.
    if !has_index && db.query_row(RETAINED_SAMPLE, [], |row| row.get::<_, bool>(0))? {
        db.execute(
            "CREATE INDEX IF NOT EXISTS idx_clips_ephemeral_digest ON clips(digest) WHERE ephemeral=1",
            [],
        )?;
    }
    Ok(())
}

const CLIP_CLEANUP_BATCH_SIZE: usize = 64;

pub(super) fn delete_completed_clip_runs(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM clip_runs WHERE completed_at IS NOT NULL", [])?;
    Ok(())
}

fn cleanup_ephemeral_clips(dir: &Path, db: &Connection) -> Result<(u64, u64)> {
    delete_completed_clip_runs(db)?;
    sweep_ephemeral_clips(dir, db)
}

/// Remove verified-completed ephemeral WAVs that are not shared (`ephemeral=0`)
/// and not referenced by any unfinished run. Returns `(freed_bytes, protected_ephemeral_bytes)`.
pub(super) fn sweep_ephemeral_clips(dir: &Path, db: &Connection) -> Result<(u64, u64)> {
    // Take a finite snapshot of candidates only. Other runs may change their
    // receipts or references between batches, so eligibility must be checked again.
    let digests = db
        .prepare("SELECT DISTINCT digest FROM clips WHERE ephemeral=1")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut freed = 0u64;
    let mut protected_bytes = 0u64;
    // Amortize FULL sync without holding the writer lock for the entire cache.
    let mut started = std::time::Instant::now();
    for batch in digests.chunks(CLIP_CLEANUP_BATCH_SIZE) {
        // Immediate reacquisition can starve a competing render past its 5 s
        // busy timeout. On long sweeps leave the lock free for one SQLite
        // retry interval (up to 100 ms) plus scheduling slack.
        if started.elapsed() >= std::time::Duration::from_secs(2) {
            std::thread::sleep(std::time::Duration::from_millis(125));
            started = std::time::Instant::now();
        }
        let (removed, protected) = cleanup_clip_batch(dir, db, batch)?;
        freed = freed.saturating_add(removed);
        protected_bytes = protected_bytes.saturating_add(protected);
    }
    Ok((freed, protected_bytes))
}

fn cleanup_clip_batch(dir: &Path, db: &Connection, digests: &[String]) -> Result<(u64, u64)> {
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    let mut status = tx.prepare(
        "SELECT EXISTS(SELECT 1 FROM clip_refs rc JOIN clip_runs r ON r.run_id=rc.run_id
                       WHERE rc.digest=?1 AND r.completed_at IS NULL),
                EXISTS(SELECT 1 FROM clips WHERE digest=?1 AND ephemeral=0)
         FROM clips WHERE digest=?1 AND ephemeral=1 LIMIT 1",
    )?;
    let mut delete = tx.prepare("DELETE FROM clips WHERE digest=? AND ephemeral=1")?;
    let mut freed = 0u64;
    let mut protected_bytes = 0u64;
    for digest in digests {
        let Some((unfinished, shared)) = status
            .query_row([digest], |row| {
                Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?))
            })
            .optional()?
        else {
            continue;
        };
        if !is_sha256_hex(digest) {
            delete.execute([digest])?;
            continue;
        }
        let path = dir.join(format!("{digest}.wav"));
        if unfinished {
            if let Ok(len) = check_regular_file(&path) {
                protected_bytes = protected_bytes.saturating_add(len);
            }
            continue;
        }
        if shared {
            continue;
        }
        // A rollback cannot restore WAVs. Keep receipts until removal succeeds
        // so a later cleanup can safely reconcile missing files after interruption.
        if let Some(bytes) = remove_tracked_file(&path)? {
            freed = freed.saturating_add(bytes);
            delete.execute([digest])?;
        } else if let Ok(len) = check_regular_file(&path) {
            protected_bytes = protected_bytes.saturating_add(len);
        }
    }
    drop(delete);
    drop(status);
    tx.commit()?;
    Ok((freed, protected_bytes))
}

fn checked_dir(dir: &Path) -> Result<()> {
    let m = fs::symlink_metadata(dir)?;
    ensure!(m.is_dir() && !m.is_symlink(), "Unsafe audio cache path");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "Linked audio cache directory"
        );
    }
    Ok(())
}

/// Count physical blobs once. Completed entries referenced by unfinished work remain protected.
pub(super) fn usage(root: &Path) -> Result<(u64, u64)> {
    let mut total = 0u64;
    let mut reclaimable = 0u64;
    for (sub, index, ext, sql) in [
        (
            CHAPTER_CACHE_DIR,
            "index.sqlite3",
            "flac",
            "SELECT sha256, min(completed_at IS NOT NULL) AND NOT EXISTS (SELECT 1 FROM run_chapters r JOIN active_runs a USING(run_id) WHERE r.sha256=c.sha256 AND a.completed_at IS NULL) FROM chapters c GROUP BY sha256",
        ),
        (
            CLIPS_DIR,
            "receipts.sqlite3",
            "wav",
            "SELECT digest, min(ephemeral) AND NOT EXISTS (SELECT 1 FROM clip_refs r JOIN clip_runs a USING(run_id) WHERE r.digest=c.digest AND a.completed_at IS NULL) FROM clips c GROUP BY digest",
        ),
    ] {
        let dir = root.join(sub);
        let path = dir.join(index);
        if !path.is_file() {
            continue;
        }
        checked_dir(&dir)?;
        check_regular_file(&path)?;
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
        if ext == "wav" && !db.table_exists(None, "clip_runs")? {
            continue;
        }
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let sha: String = row.get(0)?;
            if !is_sha256_hex(&sha) {
                continue;
            }
            if let Ok(bytes) = check_regular_file(&dir.join(format!("{sha}.{ext}"))) {
                total = total.saturating_add(bytes);
                if row.get::<_, bool>(1)? {
                    reclaimable = reclaimable.saturating_add(bytes);
                }
            }
        }
    }
    Ok((total, reclaimable))
}

fn clean_clips_dir(root: &Path) -> Result<(u64, u64)> {
    let dir = root.join(CLIPS_DIR);
    let db_path = dir.join("receipts.sqlite3");
    if !db_path.is_file() {
        return Ok((0, 0));
    }
    checked_dir(&dir)?;
    check_regular_file(&db_path)?;
    let db = Connection::open(&db_path)?;
    init_clips_schema(&db)?;
    cleanup_ephemeral_clips(&dir, &db)
}

#[derive(Clone)]
struct ChapterRow {
    rowid: i64,
    cache_key: String,
    sha256: String,
    completed_at: Option<i64>,
    last_used_at: i64,
}

const MISSING_CHAPTER_BATCH_SIZE: usize = 128;

fn chapter_data_version(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("PRAGMA data_version", [], |row| row.get(0))
}

fn definitely_missing(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn commit_missing_batch(tx: rusqlite::Transaction<'_>, removed: &[PathBuf]) -> Result<bool> {
    // A publisher can restore an early blob while we delete later receipts.
    // Recheck only affected paths after the SQL work, just before committing.
    if removed.iter().any(|path| !definitely_missing(path)) {
        tx.rollback()?;
        return Ok(false);
    }
    tx.commit()?;
    Ok(true)
}

/// Returns false if the sweep must defer physical eviction as well. A writer
/// can invalidate the snapshot's live references or replace a present receipt.
fn clean_missing_chapters(
    dir: &Path,
    db: &mut Connection,
    version: i64,
    missing: &[ChapterRow],
) -> Result<bool> {
    for batch in missing.chunks(MISSING_CHAPTER_BATCH_SIZE) {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // This sweep owns the connection. Under the writer lock an unchanged
        // data_version certifies that no other connection changed the receipts
        // or unfinished runs since the protection scan. Defer stale work instead
        // of scanning run_chapters (no cache_key index) for every candidate.
        if chapter_data_version(&tx)? != version {
            return Ok(false);
        }
        checked_dir(dir)?;
        let mut removed = Vec::with_capacity(batch.len());
        let mut expected_changes = tx.total_changes();
        let mut delete = tx.prepare(
            "DELETE FROM chapters WHERE rowid=? AND cache_key=? AND sha256=?
             AND completed_at=? AND last_used_at=?",
        )?;
        for entry in batch {
            // Never form a path from a malformed digest. Keep restored files,
            // reparse points and ambiguous metadata failures for a later sweep.
            let path =
                is_sha256_hex(&entry.sha256).then(|| dir.join(format!("{}.flac", entry.sha256)));
            if path
                .as_deref()
                .is_some_and(|path| !definitely_missing(path))
            {
                continue;
            }
            let deleted = delete.execute(params![
                entry.rowid,
                entry.cache_key,
                entry.sha256,
                entry.completed_at,
                entry.last_used_at,
            ])?;
            expected_changes += deleted as u64;
            if deleted > 0 {
                removed.extend(path);
            }
        }
        drop(delete);
        // data_version excludes this connection's writes. Roll back if a
        // trigger changed anything beyond the matched receipts in this batch.
        ensure!(
            tx.total_changes() == expected_changes,
            "Unexpected chapter cache changes during cleanup"
        );
        if !commit_missing_batch(tx, &removed)? {
            return Ok(false);
        }
    }
    // Check again after releasing the final writer lock, including when the
    // scan found only present files and no batch acquired a lock.
    Ok(chapter_data_version(db)? == version)
}

/// Clean eligible audio cache files under `root` and return total bytes removed.
/// - Protects unfinished runs, shared WAV clips, shared chapter blobs, and all non-cache data.
/// - When `manual` is `true`, removes all completed unprotected chapter cache entries.
/// - When `manual` is `false`, removes entries older than `days` days since completion,
///   then evicts least-recently-used entries until total cache usage is at most `gb` GiB.
pub(super) fn clean_cache(root: &Path, days: u32, gb: u32, manual: bool) -> Result<u64> {
    clean_cache_with_limits(
        root,
        days,
        u64::from(gb).saturating_mul(BYTES_PER_GB),
        manual,
        now_unix(),
    )
}

fn clean_cache_with_limits(
    root: &Path,
    days: u32,
    max_bytes: u64,
    manual: bool,
    now: i64,
) -> Result<u64> {
    let (freed_wavs, protected_wav_bytes) = clean_clips_dir(root)?;
    let dir = root.join(CHAPTER_CACHE_DIR);
    let db_path = dir.join("index.sqlite3");
    if !db_path.is_file() {
        return Ok(freed_wavs);
    }
    checked_dir(&dir)?;
    check_regular_file(&db_path)?;
    let mut db = open_index(&db_path)?;
    db.execute("DELETE FROM active_runs WHERE completed_at IS NOT NULL", [])?;

    let version = chapter_data_version(&db)?;
    let mut protected_keys = HashSet::<String>::new();
    let mut protected_shas = HashSet::<String>::new();
    {
        let mut stmt = db.prepare(
            "SELECT rc.cache_key, rc.sha256 FROM run_chapters rc
             JOIN active_runs r ON r.run_id = rc.run_id
             WHERE r.completed_at IS NULL",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            protected_keys.insert(row.get(0)?);
            protected_shas.insert(row.get(1)?);
        }
    }

    let mut entries = Vec::<ChapterRow>::new();
    {
        let mut stmt =
            db.prepare("SELECT rowid,cache_key,sha256,completed_at,last_used_at FROM chapters")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            entries.push(ChapterRow {
                rowid: row.get(0)?,
                cache_key: row.get(1)?,
                sha256: row.get(2)?,
                completed_at: row.get(3)?,
                last_used_at: row.get(4)?,
            });
        }
    }

    let mut refcounts = HashMap::<String, usize>::new();
    let mut blob_sizes = HashMap::<String, u64>::new();
    let mut missing_shas = HashSet::<String>::new();
    for entry in &entries {
        if entry.completed_at.is_none() {
            protected_keys.insert(entry.cache_key.clone());
            protected_shas.insert(entry.sha256.clone());
        }
        *refcounts.entry(entry.sha256.clone()).or_insert(0) += 1;
        if !blob_sizes.contains_key(&entry.sha256) && !missing_shas.contains(&entry.sha256) {
            if is_sha256_hex(&entry.sha256) {
                let path = dir.join(format!("{}.flac", entry.sha256));
                match check_regular_file(&path) {
                    Ok(size) => {
                        blob_sizes.insert(entry.sha256.clone(), size);
                    }
                    Err(_) => {
                        missing_shas.insert(entry.sha256.clone());
                    }
                }
            } else {
                missing_shas.insert(entry.sha256.clone());
            }
        }
    }

    let mut total_bytes: u64 = protected_wav_bytes
        .saturating_add(blob_sizes.values().copied().fold(0u64, u64::saturating_add));
    let cutoff = (days > 0).then(|| now.saturating_sub(i64::from(days).saturating_mul(86_400)));
    let expired = |entry: &ChapterRow| {
        cutoff.is_some_and(|limit| entry.completed_at.is_some_and(|done| done <= limit))
    };
    // A healthy cache under the limit needs neither an eviction list nor a
    // second copy of all surviving entries after the metadata scan.
    if !manual
        && total_bytes <= max_bytes
        && missing_shas.is_empty()
        && !entries.iter().any(expired)
    {
        return Ok(freed_wavs);
    }

    let mut freed_chapters = 0u64;
    let mut evictable = Vec::<ChapterRow>::new();
    let mut missing = Vec::new();
    for entry in entries {
        if protected_keys.contains(&entry.cache_key) {
            continue;
        }
        if missing_shas.contains(&entry.sha256) {
            missing.push(entry);
        } else {
            evictable.push(entry);
        }
    }
    // Missing digests never participate in physical eviction or byte accounting.
    if !clean_missing_chapters(&dir, &mut db, version, &missing)? {
        return Ok(freed_wavs);
    }

    let evict = |row: &ChapterRow,
                 refcounts: &mut HashMap<String, usize>,
                 blob_sizes: &mut HashMap<String, u64>,
                 total_bytes: &mut u64,
                 freed_chapters: &mut u64|
     -> Result<()> {
        let count = refcounts.get(&row.sha256).copied().unwrap_or(0);
        if count > 1 || protected_shas.contains(&row.sha256) {
            db.execute("DELETE FROM chapters WHERE cache_key=?", [&row.cache_key])?;
            if let Some(c) = refcounts.get_mut(&row.sha256) {
                *c = c.saturating_sub(1);
            }
            return Ok(());
        }
        let path = dir.join(format!("{}.flac", row.sha256));
        if let Some(bytes) = remove_tracked_file(&path)? {
            db.execute("DELETE FROM chapters WHERE cache_key=?", [&row.cache_key])?;
            refcounts.remove(&row.sha256);
            let accounted = blob_sizes.remove(&row.sha256).unwrap_or(bytes);
            *total_bytes = total_bytes.saturating_sub(accounted);
            *freed_chapters = freed_chapters.saturating_add(bytes);
        }
        Ok(())
    };

    if manual {
        for entry in &evictable {
            evict(
                entry,
                &mut refcounts,
                &mut blob_sizes,
                &mut total_bytes,
                &mut freed_chapters,
            )?;
        }
        return Ok(freed_wavs.saturating_add(freed_chapters));
    }

    let mut survivors = Vec::<ChapterRow>::new();
    for entry in evictable {
        if expired(&entry) {
            evict(
                &entry,
                &mut refcounts,
                &mut blob_sizes,
                &mut total_bytes,
                &mut freed_chapters,
            )?;
        } else {
            survivors.push(entry);
        }
    }

    if total_bytes > max_bytes {
        survivors.sort_by(|a, b| {
            a.last_used_at
                .cmp(&b.last_used_at)
                .then_with(|| a.completed_at.cmp(&b.completed_at))
                .then_with(|| a.cache_key.cmp(&b.cache_key))
        });
        for entry in &survivors {
            if total_bytes <= max_bytes {
                break;
            }
            evict(
                entry,
                &mut refcounts,
                &mut blob_sizes,
                &mut total_bytes,
                &mut freed_chapters,
            )?;
        }
    }

    Ok(freed_wavs.saturating_add(freed_chapters))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Clips, clean_cache as public_clean_cache};
    use anyhow::Context;
    use std::io::Write;

    fn write_tone_wav(path: &Path, freq: f64, frames: u32) -> Result<()> {
        let length = frames * 2;
        let mut file = io::BufWriter::new(File::create(path)?);
        file.write_all(b"RIFF")?;
        file.write_all(&(36 + length).to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&16u32.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?;
        file.write_all(&SAMPLE_RATE.to_le_bytes())?;
        file.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
        file.write_all(&2u16.to_le_bytes())?;
        file.write_all(&16u16.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&length.to_le_bytes())?;
        for i in 0..frames {
            let value = (12000.0
                * (f64::from(i) * freq * std::f64::consts::TAU / f64::from(SAMPLE_RATE)).sin())
                as i16;
            file.write_all(&value.to_le_bytes())?;
        }
        file.flush()?;
        Ok(())
    }

    #[test]
    fn only_fresh_omnivoice_clips_trim_edges_before_hashing() -> Result<()> {
        use crate::jobs::{LEGACY_OMNI, OMNI_LOCAL, clip_version};
        let temp = tempfile::tempdir()?;
        let clips = Clips::open(temp.path())?;
        let make = |file: &Path| -> Result<()> {
            write_tone_wav(file, 300.0, SAMPLE_RATE)?;
            let mut wav = fs::read(file)?;
            let pad = SAMPLE_RATE as usize / 4 * 2;
            wav[44..44 + pad].fill(0);
            let end = wav.len() - pad;
            wav[end..].fill(0);
            fs::write(file, wav)?;
            Ok(())
        };
        let old = clips.render(&["v1", "same"], make)?;
        let fresh = clips.render(&[clip_version(OMNI_LOCAL), "same"], make)?;
        assert_ne!(old, fresh);
        let hit = clips.render(&[clip_version(LEGACY_OMNI), "same"], |_| {
            panic!("lost cache hit")
        })?;
        assert_eq!(fresh, hit);
        assert_eq!(reader_speech::validate_wav(&hit)?.frame_count, 16_800);
        assert_eq!(reader_speech::validate_wav(&old)?.frame_count, 24_000);
        assert_eq!(clip_version("espeak"), "v1");
        assert_eq!(clips.render(&["tts-v1", "same"], make)?, old);
        Ok(())
    }

    fn build_flac(
        cache: &ChapterCache,
        wavs: &[PathBuf],
        pauses: Vec<u32>,
        silence: Vec<u32>,
        cancel: &AtomicBool,
    ) -> Result<(tempfile::TempDir, PathBuf, AudioIndex)> {
        let stage = cache.stage_dir()?;
        let out = stage.path().join("chapter.flac");
        let idx = reader_export::export_audio_with_options(
            &[("chapter".into(), wavs.to_vec())],
            "chapter",
            None,
            &out,
            cancel,
            &reader_export::ExportOptions {
                pauses_ms: vec![pauses],
                silence_ms: vec![silence],
                ..Default::default()
            },
        )?;
        Ok((stage, out, idx))
    }

    fn catalog_preset(id: &str, language: &str) -> UserPreset {
        UserPreset {
            id: id.into(),
            label: id.into(),
            language: language.into(),
            supported_languages: vec![],
            origin: reader_speech::PresetOrigin::User,
            kind: reader_speech::PresetKind::Grouped,
            folder_name: id.into(),
            preview: PathBuf::new(),
            revision: String::new(),
            audio_revision: "r1".into(),
            description: String::new(),
            sample_text: String::new(),
            samples: reader_speech::PresetSamplesSummary {
                neutral: 1,
                happy: false,
                sad: false,
                angry: false,
            },
            variants: vec![],
        }
    }

    #[test]
    fn voice_catalog_keeps_first_match_and_emotion_fallback_after_indexing() {
        let mut earlier = catalog_preset("earlier", "vi");
        for (id, emotion, language) in [
            ("collision", "happy", "en"),
            ("calm", "neutral", "vi"),
            ("joy", "happy", "vi"),
        ] {
            let mut variant = earlier.to_base_voice();
            variant.id = id.into();
            variant.emotion = emotion.into();
            variant.language = language.into();
            earlier.variants.push(variant);
        }
        let mut later = catalog_preset("collision", "en");
        later.audio_revision = "r2".into();
        later.variants = earlier.variants.clone();
        later.variants[0].id = earlier.id.clone();
        let mut presets = vec![catalog_preset("first", "en"), earlier, later];
        presets.extend((0..10).map(|i| catalog_preset(&format!("other-{i}"), "vi")));
        let catalog = VoiceCatalog {
            presets,
            ..VoiceCatalog::default()
        };
        let check = || {
            let fp =
                |spec, lang, dialogue, tag| catalog.fingerprint(spec, lang, dialogue, "happy", tag);
            assert_eq!(fp(" collision ", "vi", false, None), "earlier:r1");
            assert_eq!(fp("joy", "vi", true, None), "earlier:r1|joy:happy:r1");
            assert_eq!(
                fp("earlier", "vi", true, Some("sad")),
                "earlier:r1|calm:neutral:r1"
            );
            assert_eq!(
                fp("calm", "en", false, Some("happy")),
                "earlier:r1|collision:happy:r1"
            );
            assert_eq!(fp("collision", "ja", true, None), "earlier:r1");
            assert_eq!(fp("  ", "vi", false, None), "earlier:r1");
            assert_eq!(fp("", "vi", true, None), "earlier:r1|joy:happy:r1");
            assert_eq!(
                fp("", "vi", false, Some("sad")),
                "earlier:r1|calm:neutral:r1"
            );
            assert_eq!(fp("", "ja", false, None), "");
            assert_eq!(fp("unknown", "vi", false, None), "");
        };
        check();
        assert!(catalog.by_id.get().is_none());
        for _ in 0..100 {
            assert!(catalog.explicit_preset("unknown").is_none());
        }
        assert!(catalog.by_id.get().is_some());
        check();
    }

    #[test]
    fn voice_catalog_caches_automatic_choices_by_exact_language() {
        let mut multi = catalog_preset("multi", "vi");
        multi.supported_languages = vec!["en-GB".into(), "zh".into()];
        let catalog = VoiceCatalog {
            presets: vec![
                catalog_preset("us", "en-US"),
                multi,
                catalog_preset("fallback", "en"),
                catalog_preset("viet", "vi"),
            ],
            ..VoiceCatalog::default()
        };
        let fp = |lang: &str| catalog.fingerprint("", lang, false, "", None);
        let check = || {
            assert_eq!(fp("ja"), "");
            assert_eq!(fp("en"), "us:r1");
            assert_eq!(fp(" EN_gb "), "multi:r1");
            assert_eq!(fp("en-AU"), "fallback:r1");
            assert_eq!(fp("cmn-Hans"), "multi:r1");
            assert_eq!(fp("vi-VN"), "viet:r1");
        };
        std::thread::scope(|scope| {
            scope.spawn(check);
            check();
        });
        assert_eq!(catalog.by_language[0].get(), Some(&("ja".into(), None)));
        assert_eq!(catalog.by_language[1].get(), Some(&("en".into(), Some(0))));
        for i in 0..catalog.by_language.len() {
            assert_eq!(fp(&format!("en-{i}")), "fallback:r1");
        }
        assert_eq!(fp("zh-cmn"), "multi:r1");
        assert_eq!(fp("en"), "us:r1");
    }

    #[test]
    fn voice_catalog_skips_index_for_empty_short_and_first_voice_jobs() {
        let mut catalog = VoiceCatalog::default();
        assert_eq!(catalog.fingerprint("a", "vi", false, "", None), "");
        catalog.presets = vec![catalog_preset("a", "vi"); 32];
        for _ in 0..4096 {
            assert_eq!(catalog.fingerprint("a", "vi", false, "", None), "a:r1");
        }
        assert_eq!(catalog.fingerprint("missing", "vi", false, "", None), "");
        assert!(catalog.by_id.get().is_none());
        assert!(catalog.by_language[0].get().is_none());
    }

    #[test]
    fn chapter_key_changes_only_for_affected_chapter_and_voice_inputs() {
        let base_part = KeyPart {
            row_id: 1,
            text: "Xin chào.",
            voice_spec: "minh-anh",
            voice_fingerprint: "minh-anh:rev1",
            dialogue: true,
            row_emotion: "neutral",
            tag_emotion: None,
            gap_ms: 250,
            silence_ms: 0,
        };
        let other_part = KeyPart {
            row_id: 2,
            text: "Trời đã tối.",
            voice_spec: "quan",
            voice_fingerprint: "quan:rev1",
            dialogue: false,
            row_emotion: "",
            tag_emotion: None,
            gap_ms: 0,
            silence_ms: 0,
        };
        let ch1_a = chapter_key(&ChapterKeySpec {
            engine: "OmniVoice · Native",
            device: "cpu",
            model_stamp: "m1",
            language: "vi",
            markup: false,
            pause_ms: 250,
            parts: &[base_part],
        });
        let ch2_a = chapter_key(&ChapterKeySpec {
            engine: "OmniVoice · Native",
            device: "cpu",
            model_stamp: "m1",
            language: "vi",
            markup: false,
            pause_ms: 250,
            parts: &[other_part],
        });

        let changed_voice = KeyPart {
            row_id: 1,
            text: "Xin chào.",
            voice_spec: "mai",
            voice_fingerprint: "mai:rev1",
            dialogue: true,
            row_emotion: "neutral",
            tag_emotion: None,
            gap_ms: 250,
            silence_ms: 0,
        };
        let unchanged_other = KeyPart {
            row_id: 2,
            text: "Trời đã tối.",
            voice_spec: "quan",
            voice_fingerprint: "quan:rev1",
            dialogue: false,
            row_emotion: "",
            tag_emotion: None,
            gap_ms: 0,
            silence_ms: 0,
        };
        let ch1_b = chapter_key(&ChapterKeySpec {
            engine: "OmniVoice · Native",
            device: "cpu",
            model_stamp: "m1",
            language: "vi",
            markup: false,
            pause_ms: 250,
            parts: &[changed_voice],
        });
        let ch2_b = chapter_key(&ChapterKeySpec {
            engine: "omnivoice",
            device: "cpu",
            model_stamp: "m1",
            language: "vi",
            markup: false,
            pause_ms: 250,
            parts: &[unchanged_other],
        });
        assert_ne!(ch1_a, ch1_b);
        assert_eq!(ch2_a, ch2_b);

        let rev_changed = KeyPart {
            row_id: 1,
            text: "Xin chào.",
            voice_spec: "mai",
            voice_fingerprint: "mai:rev2",
            dialogue: true,
            row_emotion: "neutral",
            tag_emotion: None,
            gap_ms: 250,
            silence_ms: 0,
        };
        let ch1_c = chapter_key(&ChapterKeySpec {
            engine: "OmniVoice · Native",
            device: "cpu",
            model_stamp: "m1",
            language: "vi",
            markup: false,
            pause_ms: 250,
            parts: &[rev_changed],
        });
        assert_ne!(ch1_b, ch1_c);
    }

    #[test]
    fn chapter_cache_verifies_checksum_and_detects_corruption() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let cache = ChapterCache::open(tmp.path())?;
        let wav = tmp.path().join("seg.wav");
        write_tone_wav(&wav, 440.0, SAMPLE_RATE / 2)?;

        let run = RunGuard::begin();
        cache.begin_run(run.id(), "job-a")?;
        let (_stage, flac, idx) = build_flac(&cache, &[wav], vec![], vec![0], &cancel)?;
        let saved = cache.put("key-1", run.id(), &flac, &[101], &idx, &cancel)?;
        assert!(saved.path.is_file());
        assert_eq!(saved.cues, vec![(101, 0, u64::from(SAMPLE_RATE / 2))]);

        let hit = cache
            .get("key-1", run.id(), &cancel)?
            .context("expected hit")?;
        assert_eq!(hit.sha256, saved.sha256);
        assert_eq!(hit.frame_count, saved.frame_count);

        // Corrupt a byte in the cached FLAC and confirm checksum validation rejects it.
        let mut bytes = fs::read(&saved.path)?;
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        fs::write(&saved.path, bytes)?;
        assert!(cache.get("key-1", run.id(), &cancel)?.is_none());
        Ok(())
    }

    #[test]
    fn finish_run_rolls_back_a_late_delete_failure_and_can_retry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = ChapterCache::open(tmp.path())?;
        cache.db.execute_batch(
            "BEGIN;
             INSERT INTO active_runs VALUES
                 ('current','job',1,NULL), ('stale','job',1,NULL), ('done','other',1,2);
             INSERT INTO chapters VALUES
                 ('shared','sha',1,24000,1,'[]',1,2,3),
                 ('pending','sha',1,24000,1,'[]',1,NULL,4),
                 ('previous','sha',1,24000,1,'[]',1,5,6);
             INSERT INTO run_chapters VALUES
                 ('current','shared','sha'), ('stale','shared','sha'),
                 ('stale','pending','sha'), ('stale','previous','sha'), ('done','previous','sha');
             CREATE TRIGGER fail_finish AFTER DELETE ON active_runs
             BEGIN SELECT RAISE(ABORT, 'finish failed'); END;
             COMMIT;",
        )?;
        let timestamps = |key: &str| {
            cache.db.query_row(
                "SELECT completed_at,last_used_at FROM chapters WHERE cache_key=?",
                [key],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)),
            )
        };
        let counts = || {
            cache.db.query_row(
                "SELECT count(*),count(completed_at),(SELECT count(*) FROM run_chapters) FROM active_runs",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
            )
        };
        let error = cache.finish_run("current", "job").unwrap_err();
        assert!(error.to_string().contains("finish failed"));
        assert_eq!(counts()?, (3, 1, 5));
        assert_eq!(timestamps("shared")?, (Some(2), 3));
        assert_eq!(timestamps("pending")?, (None, 4));
        assert_eq!(timestamps("previous")?, (Some(5), 6));

        cache.db.execute_batch("DROP TRIGGER fail_finish")?;
        cache.finish_run("current", "job")?;
        let now = timestamps("shared")?.1;
        assert!(now > 6);
        assert_eq!(timestamps("shared")?, (Some(now), now));
        assert_eq!(timestamps("pending")?, (Some(now), 4));
        assert_eq!(timestamps("previous")?, (Some(5), 6));
        assert_eq!(counts()?, (0, 0, 0));
        Ok(())
    }

    #[test]
    fn finish_run_preserves_runs_added_while_waiting_for_the_writer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut cache = ChapterCache::open(tmp.path())?;
        let peer = ChapterCache::open(tmp.path())?;
        let live = RunGuard::begin();
        cache.begin_run("current", "job")?;
        cache.begin_run("stale", "job")?;
        cache.begin_run(live.id(), "job")?;
        cache.begin_run("unrelated", "other")?;

        let unfinished = |db: &Connection| {
            db.prepare("SELECT run_id FROM active_runs WHERE completed_at IS NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<HashSet<String>>>()
        };
        // A reader holding the old snapshot blocks commit in rollback journal mode.
        let reader = peer.db.unchecked_transaction()?;
        let before = unfinished(&reader)?;
        cache.db.busy_timeout(std::time::Duration::ZERO)?;
        let err = cache.finish_run("current", "job").unwrap_err();
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code()),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        assert!(cache.db.is_autocommit());
        assert_eq!(unfinished(&cache.db)?, before);
        reader.commit()?;

        // Commit a new same-job run after the scan but before the first write.
        peer.db.execute_batch("BEGIN IMMEDIATE")?;
        peer.begin_run("new", "job")?;
        cache.db.busy_handler(Some(move |attempt| {
            attempt == 0 && peer.db.execute_batch("COMMIT").is_ok()
        }))?;
        cache.finish_run("current", "job")?;
        assert_eq!(
            unfinished(&cache.db)?,
            HashSet::from([live.id().to_owned(), "unrelated".into(), "new".into()])
        );
        Ok(())
    }

    #[test]
    fn clip_hit_rechecks_after_cleanup_wins_the_writer_lock() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut clips = Clips::open(tmp.path())?;
        clips.begin_run("live", "book")?;
        let make = |p: &Path| write_tone_wav(p, 440.0, 4800);
        let path = clips.render_for_run("live", &["same"], false, make)?;
        clips.db.execute("DELETE FROM clip_refs", [])?;

        // Hold the writer lock until the renderer tries to register the hit.
        // The old renderer validated the WAV before waiting and returned a dead path.
        let cleaner = Clips::open(tmp.path())?;
        cleaner
            .db
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM clips")?;
        clips.db.busy_handler(Some(move |attempt| {
            attempt == 0
                && fs::remove_file(&path).is_ok()
                && cleaner.db.execute_batch("COMMIT").is_ok()
        }))?;
        let hit = clips.render_for_run("live", &["same"], false, make)?;
        reader_speech::validate_wav(&hit)?;
        assert_eq!(
            cleanup_ephemeral_clips(&clips.dir, &clips.db)?,
            (0, fs::metadata(&hit)?.len())
        );
        Ok(())
    }

    #[test]
    fn clip_publish_preserves_a_preview_promoted_during_synthesis() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let preview = Clips::open(tmp.path())?;
        preview.db.busy_timeout(std::time::Duration::ZERO)?;
        clips.begin_run("live", "book")?;
        let first =
            clips.render_for_run("live", &["key"], false, |p| write_tone_wav(p, 440.0, 4800))?;
        let second = clips.render_for_run("live", &["key"], true, |p| {
            let hit = preview.render(&["key"], |_| anyhow::bail!("expected hit"))?;
            assert_eq!(hit, first);
            write_tone_wav(p, 550.0, 4800)
        })?;
        assert_ne!(first, second);
        assert_eq!(clips.finish_run_and_cleanup("live", "book")?, 0);
        assert!(first.is_file());
        assert!(second.is_file());
        Ok(())
    }

    #[test]
    fn clip_publish_reuses_staged_audio_if_cleanup_removes_the_target() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let cleaner = Clips::open(tmp.path())?;
        cleaner.db.busy_timeout(std::time::Duration::ZERO)?;
        clips.begin_run("old", "a")?;
        clips.begin_run("live", "b")?;
        let make = |p: &Path| write_tone_wav(p, 440.0, 4800);
        let path = clips.render_for_run("old", &["first"], false, make)?;
        let size = fs::metadata(&path)?.len();
        let published = clips.render_for_run("live", &["second"], false, |p| {
            make(p)?;
            assert_eq!(cleaner.finish_run_and_cleanup("old", "a")?, size);
            assert!(!path.exists());
            Ok(())
        })?;
        assert_eq!(published, path);
        reader_speech::validate_wav(&published)?;
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (0, size));
        Ok(())
    }

    #[test]
    fn clip_replacement_preserves_the_old_wav_for_another_run() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        clips.begin_run("a", "first")?;
        clips.begin_run("b", "second")?;
        let old = clips.render_for_run("a", &["key"], false, |p| write_tone_wav(p, 440.0, 4800))?;
        clips.render_for_run("b", &["key"], false, |_| anyhow::bail!("expected hit"))?;
        let new = clips.render_for_run("a", &["key"], true, |p| write_tone_wav(p, 550.0, 4800))?;
        assert_ne!(old, new);
        reader_speech::validate_wav(&old)?;
        reader_speech::validate_wav(&new)?;
        Ok(())
    }

    #[test]
    fn failed_clip_registration_keeps_previous_receipt_and_wav() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        clips.begin_run("live", "book")?;
        let old =
            clips.render_for_run("live", &["key"], false, |p| write_tone_wav(p, 440.0, 4800))?;
        clips.db.execute_batch(
            "CREATE TRIGGER fail_ref BEFORE INSERT ON clip_refs
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )?;
        assert!(
            clips
                .render_for_run("live", &["key"], true, |p| write_tone_wav(p, 550.0, 4800))
                .is_err()
        );
        clips.db.execute_batch("DROP TRIGGER fail_ref")?;
        let hit =
            clips.render_for_run("live", &["key"], false, |_| anyhow::bail!("expected hit"))?;
        assert_eq!(hit, old);
        assert!(old.is_file());
        Ok(())
    }

    #[test]
    fn clip_schema_upgrades_legacy_receipts_before_indexing_ephemeral_digests() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join(CLIPS_DIR);
        fs::create_dir(&dir)?;
        let db = Connection::open(dir.join("receipts.sqlite3"))?;
        db.execute_batch(
            "CREATE TABLE clips(key TEXT PRIMARY KEY, digest TEXT NOT NULL,
                                created TEXT DEFAULT CURRENT_TIMESTAMP);",
        )?;
        let digest = "a".repeat(64);
        let wav = dir.join(format!("{digest}.wav"));
        fs::write(&wav, b"preview")?;
        db.execute("INSERT INTO clips(key,digest) VALUES('old',?)", [&digest])?;
        drop(db);

        let clips = Clips::open(tmp.path())?;
        let temporary = seed_ephemeral(&clips, &"b".repeat(64))?;
        drop(clips);
        let clips = Clips::open(tmp.path())?;
        let indexed: bool = clips.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_index_list('clips') i
             JOIN pragma_index_info(i.name) c WHERE i.name='idx_clips_ephemeral_digest'
             AND i.partial=1 AND c.name='digest')",
            [],
            |row| row.get(0),
        )?;
        assert!(indexed);
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (3, 0));
        assert!(!temporary.exists());
        assert_eq!(fs::read(wav)?, b"preview");
        let old: (String, i64) = clips.db.query_row(
            "SELECT digest, ephemeral FROM clips WHERE key='old'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(old, (digest, 0));
        Ok(())
    }

    #[test]
    fn temporary_cache_index_probe_is_bounded() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        clips.db.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<4096)
             INSERT INTO clips(key,digest,ephemeral) SELECT n,n,1 FROM ids;",
        )?;
        let mut probe = clips.db.prepare(RETAINED_SAMPLE)?;
        assert!(!probe.query_row([], |row| row.get::<_, bool>(0))?);
        assert!(probe.get_status(rusqlite::StatementStatus::FullscanStep) <= 128);
        Ok(())
    }

    #[test]
    fn clip_index_waits_for_a_retained_receipt() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let temporary = seed_ephemeral(&clips, &"a".repeat(64))?;
        let preview = "b".repeat(64);
        let retained = seed_ephemeral(&clips, &preview)?;
        drop(clips);

        let clips = Clips::open(tmp.path())?;
        let indexed: bool = clips.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_index_list('clips')
             WHERE name='idx_clips_ephemeral_digest')",
            [],
            |row| row.get(0),
        )?;
        assert!(!indexed);
        clips
            .db
            .execute("UPDATE clips SET ephemeral=0 WHERE key=?", [&preview])?;
        drop(clips);

        let clips = Clips::open(tmp.path())?;
        let candidate: String = clips.db.query_row(
            "SELECT digest FROM clips INDEXED BY idx_clips_ephemeral_digest WHERE ephemeral=1",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(candidate, "a".repeat(64));
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (3, 0));
        assert!(!temporary.exists());
        assert_eq!(fs::read(retained)?, b"wav");
        Ok(())
    }

    #[test]
    fn failed_clip_index_upgrade_stops_cleanup_before_unlinking_wavs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let digest = "a".repeat(64);
        let wav = seed_ephemeral(&clips, &digest)?;
        clips.db.execute(
            "INSERT INTO clips(key,digest,ephemeral) VALUES('preview',?,0)",
            ["b".repeat(64)],
        )?;
        // A table with the same name prevents even CREATE INDEX IF NOT EXISTS.
        clips
            .db
            .execute_batch("CREATE TABLE idx_clips_ephemeral_digest(dummy)")?;
        assert!(clean_cache(tmp.path(), 30, 30, false).is_err());
        assert_eq!(fs::read(&wav)?, b"wav");
        clips
            .db
            .execute_batch("DROP TABLE idx_clips_ephemeral_digest")?;
        drop(clips);

        let clips = Clips::open(tmp.path())?;
        let candidate: String = clips.db.query_row(
            "SELECT digest FROM clips INDEXED BY idx_clips_ephemeral_digest
             WHERE key=? AND ephemeral=1",
            [&digest],
            |row| row.get(0),
        )?;
        assert_eq!(candidate, digest);
        assert_eq!(fs::read(wav)?, b"wav");
        Ok(())
    }

    fn seed_ephemeral(clips: &Clips, digest: &str) -> Result<PathBuf> {
        let path = clips.dir.join(format!("{digest}.wav"));
        fs::write(&path, b"wav")?;
        clips.db.execute(
            "INSERT INTO clips(key,digest,ephemeral) VALUES(?1,?1,1)",
            [digest],
        )?;
        Ok(path)
    }

    #[test]
    fn clip_finish_rolls_back_all_completions_on_cascade_failure() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        clips.begin_run("stale", "book")?;
        clips.begin_run("current", "book")?;
        let wav = clips.render_for_run("stale", &["same"], false, |p| {
            write_tone_wav(p, 440.0, 4800)
        })?;
        clips.render_for_run("current", &["same"], false, |_| {
            anyhow::bail!("expected hit")
        })?;
        let size = fs::metadata(&wav)?.len();
        clips.db.execute_batch(
            "CREATE TRIGGER fail_cascade AFTER DELETE ON clip_refs WHEN OLD.run_id='stale'
             BEGIN SELECT RAISE(ABORT, 'injected cascade failure'); END;",
        )?;
        let err = clips.finish_run_and_cleanup("current", "book").unwrap_err();
        assert!(err.to_string().contains("injected cascade failure"));
        assert!(clips.db.is_autocommit());
        let protected: i64 = clips.db.query_row(
            "SELECT count(*) FROM clip_refs JOIN clip_runs USING(run_id) WHERE completed_at IS NULL",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(protected, 2);
        clips.db.execute_batch("DROP TRIGGER fail_cascade")?;
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (0, size));
        reader_speech::validate_wav(&wav)?;
        assert_eq!(clips.finish_run_and_cleanup("current", "book")?, size);
        assert!(!wav.exists());
        Ok(())
    }

    #[test]
    fn clip_finish_releases_writer_and_preserves_runs_on_busy_commit() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        clips.begin_run("stale", "book")?;
        clips.begin_run("current", "book")?;
        let wav = clips.render_for_run("stale", &["same"], false, |p| {
            write_tone_wav(p, 440.0, 4800)
        })?;
        let size = fs::metadata(&wav)?.len();

        // A rollback-journal reader permits BEGIN IMMEDIATE and blocks its COMMIT.
        let other = Clips::open(tmp.path())?;
        clips.db.busy_timeout(std::time::Duration::ZERO)?;
        other.db.busy_timeout(std::time::Duration::ZERO)?;
        let read = other.db.unchecked_transaction()?;
        let count: i64 = read.query_row("SELECT count(*) FROM clip_runs", [], |r| r.get(0))?;
        assert_eq!(count, 2);
        let err = clips.finish_run_and_cleanup("current", "book").unwrap_err();
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        assert!(clips.db.is_autocommit());
        read.commit()?;

        // The other connection must be able to write immediately after rollback.
        other.begin_run("next", "another-book")?;
        let active: i64 = other.db.query_row(
            "SELECT count(*) FROM clip_runs WHERE job_key='book' AND completed_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(active, 2);
        assert_eq!(cleanup_ephemeral_clips(&other.dir, &other.db)?, (0, size));
        reader_speech::validate_wav(&wav)?;
        assert_eq!(clips.finish_run_and_cleanup("current", "book")?, size);
        assert!(!wav.exists());
        Ok(())
    }

    #[test]
    fn clip_finish_commits_before_sweep_and_preserves_live_siblings() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let live = RunGuard::begin();
        clips.begin_run(live.id(), "book")?;
        clips.begin_run("stale", "book")?;
        clips.begin_run("current", "book")?;
        let shared = clips.render_for_run(live.id(), &["shared"], false, |p| {
            write_tone_wav(p, 440.0, 4800)
        })?;
        clips.render_for_run("stale", &["shared"], false, |_| {
            anyhow::bail!("expected hit")
        })?;
        let private = clips.render_for_run("current", &["private"], false, |p| {
            write_tone_wav(p, 550.0, 4800)
        })?;
        // The batch has already unlinked the private WAV when its receipt delete fails.
        clips.db.execute_batch(
            "CREATE TRIGGER fail_sweep BEFORE DELETE ON clips
             BEGIN SELECT RAISE(ABORT, 'injected sweep failure'); END;",
        )?;
        let err = clips.finish_run_and_cleanup("current", "book").unwrap_err();
        assert!(err.to_string().contains("injected sweep failure"));
        assert!(!private.exists());
        drop(clips);

        let clips = Clips::open(tmp.path())?;
        let remaining = clips
            .db
            .prepare("SELECT run_id FROM clip_runs")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(remaining, [live.id()]);
        clips.db.execute_batch("DROP TRIGGER fail_sweep")?;
        let size = fs::metadata(&shared)?.len();
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (0, size));
        reader_speech::validate_wav(&shared)?;

        // Standalone cleanup must still cascade runs left completed by earlier versions.
        drop(live);
        clips
            .db
            .execute("UPDATE clip_runs SET completed_at=1", [])?;
        assert_eq!(clean_clips_dir(tmp.path())?, (size, 0));
        assert!(!shared.exists());
        let refs: i64 = clips
            .db
            .query_row("SELECT count(*) FROM clip_refs", [], |r| r.get(0))?;
        assert_eq!(refs, 0);
        Ok(())
    }

    #[test]
    fn clip_cleanup_rechecks_stale_candidates_after_another_writer_commits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let writer = Clips::open(tmp.path())?;
        let candidates = ["a".repeat(64), "b".repeat(64), "c".repeat(64)];
        let paths = candidates
            .iter()
            .map(|digest| seed_ephemeral(&clips, digest))
            .collect::<Result<Vec<_>>>()?;

        let tx = writer.db.unchecked_transaction()?;
        tx.execute("DELETE FROM clips WHERE key=?", [&candidates[0]])?;
        tx.execute(
            "INSERT INTO clips(key,digest,ephemeral) VALUES('preview',?,0)",
            [&candidates[1]],
        )?;
        writer.begin_run("live", "book")?;
        tx.execute(
            "INSERT INTO clip_refs(run_id,clip_key,digest) VALUES('live','other',?)",
            [&candidates[2]],
        )?;
        // A deferred transaction could unlink a WAV before noticing the writer.
        clips.db.busy_timeout(std::time::Duration::ZERO)?;
        assert!(cleanup_clip_batch(&clips.dir, &clips.db, &candidates).is_err());
        assert!(paths.iter().all(|path| path.is_file()));
        tx.commit()?;
        assert_eq!(
            cleanup_clip_batch(&clips.dir, &clips.db, &candidates)?,
            (0, 3)
        );
        assert!(paths.iter().all(|path| path.is_file()));
        Ok(())
    }

    #[test]
    fn clip_cleanup_reconciles_unlinked_wavs_after_batch_rollback() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let tx = clips.db.unchecked_transaction()?;
        for i in 0..CLIP_CLEANUP_BATCH_SIZE + 3 {
            seed_ephemeral(&clips, &format!("{i:064x}"))?;
        }
        // Abort the second delete in the last batch, after two files are gone.
        tx.execute_batch(
            "CREATE TRIGGER fail_cleanup BEFORE DELETE ON clips
             WHEN (SELECT count(*) FROM clips)=2
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )?;
        tx.commit()?;
        assert!(cleanup_ephemeral_clips(&clips.dir, &clips.db).is_err());
        drop(clips);

        let clips = Clips::open(tmp.path())?;
        let remaining = || {
            clips
                .db
                .query_row("SELECT count(*) FROM clips", [], |r| r.get::<_, i64>(0))
        };
        assert_eq!(remaining()?, 3);
        clips.db.execute_batch("DROP TRIGGER fail_cleanup")?;
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (3, 0));
        assert_eq!(remaining()?, 0);
        Ok(())
    }

    #[test]
    fn clip_cleanup_keeps_unsafe_paths_and_counts_duplicate_wavs_once() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let outside = tmp.path().join("outside.wav");
        fs::write(&outside, b"keep")?;
        let wav = seed_ephemeral(&clips, &"a".repeat(64))?;
        let unsafe_path = seed_ephemeral(&clips, &"b".repeat(64))?;
        fs::remove_file(&unsafe_path)?;
        fs::create_dir(&unsafe_path)?;
        clips.db.execute(
            "INSERT INTO clips(key,digest,ephemeral) VALUES('duplicate',?,1),('bad','../outside',1)",
            ["a".repeat(64)],
        )?;
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (3, 0));
        assert!(!wav.exists());
        assert!(unsafe_path.is_dir());
        assert_eq!(fs::read(&outside)?, b"keep");
        let keys = clips
            .db
            .prepare("SELECT key FROM clips")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(keys, ["b".repeat(64)]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn clip_cleanup_retries_locked_wavs() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir()?;
        let clips = Clips::open(tmp.path())?;
        let path = seed_ephemeral(&clips, &"a".repeat(64))?;
        let lock = File::options().read(true).share_mode(1).open(&path)?;
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (0, 3));
        assert!(path.is_file());
        drop(lock);
        assert_eq!(cleanup_ephemeral_clips(&clips.dir, &clips.db)?, (3, 0));
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn unfinished_runs_and_shared_cache_are_protected_while_verified_wavs_clean_up() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let cancel = AtomicBool::new(false);

        // Unrelated workspace data must never be touched by clean_cache.
        let book_file = root.join("Books/demo/project.db");
        fs::create_dir_all(book_file.parent().unwrap())?;
        fs::write(&book_file, b"keep-book")?;
        let shared_uv = root.join("cache/uv.bin");
        fs::create_dir_all(shared_uv.parent().unwrap())?;
        fs::write(&shared_uv, b"keep-uv")?;

        let clips = Clips::open(root)?;
        let chapters = ChapterCache::open(root)?;

        // Shared preview WAV (ephemeral=0) must never be deleted.
        let shared_wav = clips.render(&["v1", "shared"], |p| write_tone_wav(p, 330.0, 4800))?;

        // Run A (interrupted / unfinished) + Run B (completed), sharing one WAV clip and one FLAC blob.
        let run_a = RunGuard::begin();
        let run_b = RunGuard::begin();
        clips.begin_run(run_a.id(), "job-a")?;
        clips.begin_run(run_b.id(), "job-b")?;
        chapters.begin_run(run_a.id(), "job-a")?;
        chapters.begin_run(run_b.id(), "job-b")?;

        let wav_shared_runs = clips.render_for_run(run_a.id(), &["v1", "both"], false, |p| {
            write_tone_wav(p, 440.0, 4800)
        })?;
        let wav_b_only = clips.render_for_run(run_b.id(), &["v1", "b-only"], false, |p| {
            write_tone_wav(p, 550.0, 4800)
        })?;
        let wav_shared_again = clips.render_for_run(run_b.id(), &["v1", "both"], false, |_| {
            anyhow::bail!("should reuse clip")
        })?;
        assert_eq!(wav_shared_runs, wav_shared_again);

        // Both runs store identical FLAC audio under different chapter keys.
        let (_s1, flac1, idx1) = build_flac(
            &chapters,
            std::slice::from_ref(&wav_shared_runs),
            vec![],
            vec![0],
            &cancel,
        )?;
        let ch_a = chapters.put("ch-a", run_a.id(), &flac1, &[1], &idx1, &cancel)?;
        let ch_b = chapters.put("ch-b", run_b.id(), &flac1, &[1], &idx1, &cancel)?;
        assert_eq!(ch_a.sha256, ch_b.sha256);

        // Before verification: even manual cleanup frees 0 bytes.
        assert_eq!(public_clean_cache(root, 0, 0, true)?, 0);
        assert!(wav_b_only.is_file());
        assert!(ch_a.path.is_file());

        // Verify and complete Run B only (Run A remains unfinished).
        chapters.finish_run(run_b.id(), "job-b")?;
        let freed_b = clips.finish_run_and_cleanup(run_b.id(), "job-b")?;
        assert!(freed_b > 0);
        assert!(!wav_b_only.exists(), "Run B private WAV should be cleaned");
        assert!(
            wav_shared_runs.is_file(),
            "WAV still referenced by unfinished Run A must survive"
        );
        assert!(shared_wav.is_file(), "Shared preview WAV must survive");

        // Manual cleanup deletes Run B's completed chapter key, but shared FLAC survives for Run A!
        assert_eq!(public_clean_cache(root, 30, 30, true)?, 0);
        assert!(ch_a.path.is_file());
        assert!(wav_shared_runs.is_file());

        // Now complete Run A -> shared WAV is freed, and manual cleanup frees the FLAC.
        chapters.finish_run(run_a.id(), "job-a")?;
        let freed_a = clips.finish_run_and_cleanup(run_a.id(), "job-a")?;
        assert!(freed_a > 0);
        assert!(!wav_shared_runs.exists());
        assert!(shared_wav.is_file(), "Shared preview WAV still protected");
        let manual_freed = public_clean_cache(root, 30, 30, true)?;
        assert!(manual_freed > 0);
        assert!(!ch_a.path.exists());
        assert_eq!(fs::read(&book_file)?, b"keep-book");
        assert_eq!(fs::read(&shared_uv)?, b"keep-uv");
        Ok(())
    }

    #[test]
    fn retention_30_days_and_lru_capacity_eviction_preserve_protected_entries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let cancel = AtomicBool::new(false);
        let chapters = ChapterCache::open(root)?;

        let mut saved = Vec::new();
        for (i, freq) in [300.0, 420.0, 540.0, 660.0].into_iter().enumerate() {
            let wav = tmp.path().join(format!("tone-{i}.wav"));
            write_tone_wav(&wav, freq, SAMPLE_RATE / 2)?;
            let run = RunGuard::begin();
            chapters.begin_run(run.id(), &format!("job-{i}"))?;
            let (_stage, flac, idx) = build_flac(&chapters, &[wav], vec![], vec![0], &cancel)?;
            let entry = chapters.put(
                &format!("k-{i}"),
                run.id(),
                &flac,
                &[i as i64],
                &idx,
                &cancel,
            )?;
            if i < 3 {
                chapters.finish_run(run.id(), &format!("job-{i}"))?;
            }
            saved.push((entry, idx.file_size));
        }

        let now = 2_000_000_000i64;
        let day = 86_400i64;
        // k-0: completed 35 days ago (expired > 30d)
        // k-1: completed 10 days ago, last_used 10 days ago (older LRU)
        // k-2: completed 5 days ago, last_used 1 day ago (newest LRU)
        // k-3: unfinished/protected (created 60 days ago, completed_at IS NULL)
        chapters.db.execute(
            "UPDATE chapters SET completed_at=?, last_used_at=? WHERE cache_key='k-0'",
            params![now - 35 * day, now - 35 * day],
        )?;
        chapters.db.execute(
            "UPDATE chapters SET completed_at=?, last_used_at=? WHERE cache_key='k-1'",
            params![now - 10 * day, now - 10 * day],
        )?;
        chapters.db.execute(
            "UPDATE chapters SET completed_at=?, last_used_at=? WHERE cache_key='k-2'",
            params![now - 5 * day, now - day],
        )?;
        chapters.db.execute(
            "UPDATE chapters SET created_at=?, last_used_at=? WHERE cache_key='k-3'",
            params![now - 60 * day, now - 60 * day],
        )?;

        // days = 0 means no age expiry when manual = false and under capacity limit.
        assert_eq!(clean_cache_with_limits(root, 0, u64::MAX, false, now)?, 0);
        assert!(saved[0].0.path.is_file());

        // Phase 1: 30-day age eviction removes only k-0.
        let freed_age = clean_cache_with_limits(root, 30, u64::MAX, false, now)?;
        assert_eq!(freed_age, saved[0].1);
        assert!(!saved[0].0.path.exists());
        assert!(saved[1].0.path.is_file());
        assert!(saved[2].0.path.is_file());
        assert!(saved[3].0.path.is_file());

        // Phase 2: capacity limit fits k-2 + k-3 -> evicts k-1 (oldest last_used_at).
        let cap = saved[2].1 + saved[3].1;
        let freed_lru = clean_cache_with_limits(root, 30, cap, false, now)?;
        assert_eq!(freed_lru, saved[1].1);
        assert!(!saved[1].0.path.exists());
        assert!(saved[2].0.path.is_file());
        assert!(saved[3].0.path.is_file());

        // Even when protected entry exceeds capacity limit, protected entry is never deleted.
        let freed_tight = clean_cache_with_limits(root, 30, 1, false, now)?;
        assert_eq!(freed_tight, saved[2].1);
        assert!(!saved[2].0.path.exists());
        assert!(saved[3].0.path.is_file());
        Ok(())
    }

    fn seed_missing_chapter(db: &Connection, key: &str, sha: &str) -> Result<ChapterRow> {
        db.execute(
            "INSERT INTO chapters VALUES(?,?,10,24000,1,'[]',1,2,3)",
            params![key, sha],
        )?;
        Ok(ChapterRow {
            rowid: db.last_insert_rowid(),
            cache_key: key.into(),
            sha256: sha.into(),
            completed_at: Some(2),
            last_used_at: 3,
        })
    }

    fn chapter_keys(db: &Connection) -> Result<Vec<String>> {
        Ok(db
            .prepare("SELECT cache_key FROM chapters ORDER BY cache_key")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    #[test]
    fn missing_chapter_batch_rechecks_identity_completion_and_file_absence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut cache = ChapterCache::open(tmp.path())?;
        let db = &mut cache.db;
        let rows = [
            seed_missing_chapter(db, "restored", &"a".repeat(64))?,
            seed_missing_chapter(db, "unsafe", &"b".repeat(64))?,
            seed_missing_chapter(db, "replaced", &"c".repeat(64))?,
            seed_missing_chapter(db, "unfinished", &"d".repeat(64))?,
            seed_missing_chapter(db, "missing", &"e".repeat(64))?,
            seed_missing_chapter(db, "malformed", "../outside")?,
        ];
        let restored = cache.dir.join(format!("{}.flac", rows[0].sha256));
        fs::write(&restored, b"restored")?;
        fs::create_dir(cache.dir.join(format!("{}.flac", rows[1].sha256)))?;
        fs::write(tmp.path().join("outside.flac"), b"keep")?;
        // A fresh receipt can have the same digest and second-resolution times.
        db.execute_batch(
            "INSERT OR REPLACE INTO chapters SELECT * FROM chapters WHERE cache_key='replaced';
             UPDATE chapters SET completed_at=NULL WHERE cache_key='unfinished';",
        )?;
        let version = chapter_data_version(db)?;
        assert!(clean_missing_chapters(&cache.dir, db, version, &rows)?);
        assert_eq!(
            chapter_keys(db)?,
            ["replaced", "restored", "unfinished", "unsafe"]
        );
        assert_eq!(fs::read(restored)?, b"restored");
        assert_eq!(fs::read(tmp.path().join("outside.flac"))?, b"keep");
        Ok(())
    }

    #[test]
    fn missing_chapters_defer_after_another_writer_protects_the_key() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut cache = ChapterCache::open(tmp.path())?;
        let other = ChapterCache::open(tmp.path())?;
        let live = RunGuard::begin();
        other.begin_run(live.id(), "job")?;
        let row = seed_missing_chapter(&cache.db, "live", &"a".repeat(64))?;
        let version = chapter_data_version(&cache.db)?;
        // A run can still reference an earlier digest for the same cache key.
        other.db.execute(
            "INSERT INTO run_chapters VALUES(?, 'live', ?)",
            params![live.id(), "b".repeat(64)],
        )?;
        let can_evict = clean_missing_chapters(&cache.dir, &mut cache.db, version, &[row])?;
        assert!(!can_evict, "the old protection snapshot is stale");
        assert_eq!(chapter_keys(&cache.db)?, ["live"]);
        assert_eq!(public_clean_cache(tmp.path(), 0, 0, true)?, 0);
        assert_eq!(chapter_keys(&cache.db)?, ["live"]);
        Ok(())
    }

    #[test]
    fn missing_chapters_defer_eviction_after_a_present_receipt_is_replaced() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut cache = ChapterCache::open(tmp.path())?;
        let other = ChapterCache::open(tmp.path())?;
        let sha = "a".repeat(64);
        let path = cache.dir.join(format!("{sha}.flac"));
        fs::write(&path, b"keep")?;
        seed_missing_chapter(&cache.db, "present", &sha)?;
        let stale = seed_missing_chapter(&cache.db, "stale", &"b".repeat(64))?;
        let version = chapter_data_version(&cache.db)?;
        let can_evict = clean_missing_chapters(&cache.dir, &mut cache.db, version, &[stale])?;
        assert!(can_evict);
        // Another connection replaces a present receipt after the last commit.
        // The scan's old key and digest still match but the new row is unfinished.
        other.db.execute(
            "INSERT OR REPLACE INTO chapters VALUES('present',?,4,24000,1,'[]',1,NULL,3)",
            [&sha],
        )?;
        let can_evict = clean_missing_chapters(&cache.dir, &mut cache.db, version, &[])?;
        assert!(!can_evict);
        assert_eq!(public_clean_cache(tmp.path(), 0, 0, true)?, 0);
        assert_eq!(chapter_keys(&cache.db)?, ["present"]);
        assert_eq!(fs::read(path)?, b"keep");
        Ok(())
    }

    #[test]
    fn missing_chapter_batch_rolls_back_when_a_file_returns_before_commit() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut cache = ChapterCache::open(tmp.path())?;
        let sha = "a".repeat(64);
        let path = cache.dir.join(format!("{sha}.flac"));
        seed_missing_chapter(&cache.db, "first", &sha)?;
        seed_missing_chapter(&cache.db, "second", &"b".repeat(64))?;
        let tx = cache
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        assert!(definitely_missing(&path));
        tx.execute("DELETE FROM chapters WHERE cache_key='first'", [])?;
        fs::write(&path, b"restored")?;
        tx.execute("DELETE FROM chapters WHERE cache_key='second'", [])?;
        assert!(!commit_missing_batch(tx, std::slice::from_ref(&path))?);
        assert_eq!(chapter_keys(&cache.db)?, ["first", "second"]);
        assert_eq!(public_clean_cache(tmp.path(), 0, 30, false)?, 0);
        assert_eq!(chapter_keys(&cache.db)?, ["first"]);
        assert_eq!(fs::read(path)?, b"restored");
        Ok(())
    }

    #[test]
    fn missing_chapter_fast_return_respects_shared_size_expiry_and_capacity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = ChapterCache::open(tmp.path())?;
        let sha = "a".repeat(64);
        let path = cache.dir.join(format!("{sha}.flac"));
        fs::write(&path, b"data")?;
        seed_missing_chapter(&cache.db, "first", &sha)?;
        seed_missing_chapter(&cache.db, "second", &sha)?;
        // Both completed at t=2. One physical file fits exactly until expiry.
        let sweep = |cap, now| clean_cache_with_limits(tmp.path(), 1, cap, false, now);
        assert_eq!(sweep(4, 86_401)?, 0);
        assert_eq!(chapter_keys(&cache.db)?, ["first", "second"]);
        assert_eq!(sweep(4, 86_402)?, 4);
        assert!(chapter_keys(&cache.db)?.is_empty());
        fs::write(&path, b"data")?;
        seed_missing_chapter(&cache.db, "fresh", &sha)?;
        assert_eq!(sweep(3, 86_401)?, 4);
        assert!(chapter_keys(&cache.db)?.is_empty());
        Ok(())
    }

    #[test]
    fn missing_chapters_roll_back_only_the_failed_batch_and_retry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = ChapterCache::open(tmp.path())?;
        let tx = cache.db.unchecked_transaction()?;
        for i in 0..MISSING_CHAPTER_BATCH_SIZE + 2 {
            seed_missing_chapter(&tx, &format!("k{i}"), &format!("{i:064x}"))?;
        }
        tx.execute_batch(
            "CREATE TRIGGER fail_last BEFORE DELETE ON chapters
             WHEN (SELECT count(*) FROM chapters)=1
             BEGIN SELECT RAISE(ABORT, 'cleanup aborted'); END;",
        )?;
        tx.commit()?;
        let err = public_clean_cache(tmp.path(), 0, 30, false).unwrap_err();
        assert!(err.to_string().contains("cleanup aborted"));
        assert_eq!(chapter_keys(&cache.db)?.len(), 2);
        cache.db.execute_batch("DROP TRIGGER fail_last")?;
        assert_eq!(public_clean_cache(tmp.path(), 0, 30, false)?, 0);
        assert!(chapter_keys(&cache.db)?.is_empty());
        Ok(())
    }

    #[test]
    fn missing_chapter_batch_rolls_back_unexpected_trigger_changes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = ChapterCache::open(tmp.path())?;
        seed_missing_chapter(&cache.db, "only", &"a".repeat(64))?;
        cache.begin_run("run", "job")?;
        cache.db.execute_batch(
            "CREATE TRIGGER new_ref BEFORE DELETE ON chapters BEGIN
             INSERT INTO run_chapters VALUES('run', OLD.cache_key, OLD.sha256); END;",
        )?;
        let err = public_clean_cache(tmp.path(), 0, 0, true).unwrap_err();
        assert!(err.to_string().contains("Unexpected chapter cache changes"));
        assert_eq!(chapter_keys(&cache.db)?, ["only"]);
        Ok(())
    }

    #[test]
    fn empty_workspace_clean_cache_returns_zero_without_creating_dirs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        assert_eq!(public_clean_cache(tmp.path(), 30, 30, false)?, 0);
        assert_eq!(public_clean_cache(tmp.path(), 30, 30, true)?, 0);
        assert!(!tmp.path().join(CHAPTER_CACHE_DIR).exists());
        assert!(!tmp.path().join(CLIPS_DIR).exists());
        Ok(())
    }

    struct MockSynth {
        calls: Vec<String>,
        fail_on: Option<String>,
        take: u32,
    }

    impl super::super::PartSynth for MockSynth {
        fn device_name(&self) -> &str {
            "cpu"
        }

        fn synthesize_part(
            &mut self,
            language: &str,
            voice: &str,
            _dialogue: bool,
            _row_emotion: &str,
            _tag_emotion: Option<&str>,
            text: &str,
            clips: &Clips,
            run_id: Option<&str>,
            force: bool,
            _cancel: &AtomicBool,
        ) -> Result<PathBuf> {
            let spec = ["v1", "cpu", "mock", language, voice, "", text];
            let fail_match = self
                .fail_on
                .as_deref()
                .is_some_and(|needle| text.contains(needle));
            let take = &mut self.take;
            let calls = &mut self.calls;
            let make = |path: &Path| {
                if fail_match {
                    anyhow::bail!("simulated synthesis failure");
                }
                *take += 1;
                calls.push(format!("{voice} | {text}"));
                let freq = 320.0 + f64::from(*take * 37 % 400);
                write_tone_wav(path, freq, SAMPLE_RATE / 2)
            };
            match run_id {
                Some(id) => clips.render_for_run(id, &spec, force, make),
                None => clips.render(&spec, make),
            }
        }
    }

    fn count_wav_files(dir: &Path) -> usize {
        fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
            })
            .count()
    }

    fn test_two_chapter_book(root: &Path) -> Result<std::sync::Arc<reader_storage::Book>> {
        let books = root.join("Books");
        fs::create_dir_all(&books)?;
        let source = root.join("sample.txt");
        fs::write(
            &source,
            "Chapter 1\nFirst sentence here.\n\nChapter 2\nSecond sentence here.\n",
        )?;
        let project = reader_importer::import_book(&source, &books, "en", "en")?;
        let book = reader_storage::library(&books)?
            .books
            .into_iter()
            .find(|b| b.belongs_to(&project))
            .context("imported test book missing")?;
        assert_eq!(book.chapters.len(), 2);
        Ok(std::sync::Arc::new(book))
    }

    #[test]
    fn missing_extra_is_rejected_before_synthesis_or_chapter_reuse() -> Result<()> {
        use crate::jobs::{ContextJob, Render, RenderConfig};
        use reader_script::identities::EXTRA_FEMALE;

        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let path = test_two_chapter_book(root)?.project_root()?.to_owned();
        let db = rusqlite::Connection::open(path.join("project.db"))?;
        db.execute_batch(
            "INSERT OR REPLACE INTO settings VALUES('native_workspace','analysis-v1');
             INSERT INTO spans(chapter,start,end,role,segment_type,speaker_id)
             SELECT id,0,length(text),'extra_female','dialogue','SYS_EXTRA_FEMALE'
             FROM chapters ORDER BY id DESC LIMIT 1;",
        )?;
        drop(db);
        let book = std::sync::Arc::new(reader_storage::open_project(&path)?);
        let ctx = ContextJob {
            control: Default::default(),
            tx: None,
            language: "en",
            workspace: root.into(),
        };
        let mut task = Render {
            book,
            chapter: 0,
            edition: 0,
            scope: 2,
            format: 1,
            stereo: false,
            markup: false,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: "mock".into(),
            cuda: false,
            voice: "narrator".into(),
            roles: Default::default(),
            pause_ms: 0,
            cover: false,
            destination: root.join("single.m4b"),
        };
        let mut synth = MockSynth {
            calls: Vec::new(),
            fail_on: None,
            take: 0,
        };
        let run = |task: &Render, synth: &mut MockSynth| {
            task.render_with_synth(&ctx, None, RenderConfig::default(), synth)
        };
        task.roles.insert("Another".into(), "other".into());
        assert!(run(&task, &mut synth).is_err());
        assert!(synth.calls.is_empty() && !task.destination.exists());
        task.roles.clear();
        run(&task, &mut synth)?;
        assert_eq!(synth.calls.len(), 2);
        assert!(
            synth
                .calls
                .iter()
                .all(|call| call.starts_with("narrator |"))
        );
        synth.calls.clear();
        task.destination = root.join("cast.m4b");
        task.roles.insert("Another".into(), "other".into());
        assert!(run(&task, &mut synth).is_err());
        assert!(!task.destination.exists());
        task.roles.insert(EXTRA_FEMALE.into(), "support".into());
        run(&task, &mut synth)?;
        assert_eq!(synth.calls.len(), 1);
        assert!(
            synth.calls[0].starts_with("support |") && synth.calls[0].contains("Second sentence")
        );
        assert_eq!(
            crate::jobs::passage_voice(
                &ctx,
                &task.roles,
                EXTRA_FEMALE,
                Some("manual"),
                "narrator"
            )?,
            "manual"
        );
        Ok(())
    }

    #[test]
    fn render_configured_reuses_chapters_supports_speed_bitrate_force_and_recovery() -> Result<()> {
        use super::super::{ContextJob, Control, Outcome, Render, RenderConfig};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let book = test_two_chapter_book(root)?;
        let ctx = ContextJob {
            control: std::sync::Arc::new(Control::default()),
            tx: None,
            language: "en",
            workspace: root.to_owned(),
        };
        let mut render = Render {
            book: book.clone(),
            chapter: 0,
            edition: 0,
            scope: 2,
            format: 1, // m4b
            stereo: false,
            markup: false,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: "mock".into(),
            cuda: false,
            voice: "voice-a".into(),
            roles: Default::default(),
            pause_ms: 0,
            cover: false,
            destination: root.join("first.m4b"),
        };

        // Parameter validation checks for run_configured inputs.
        assert!(
            render
                .render_with_synth(
                    &ctx,
                    None,
                    RenderConfig {
                        paragraph_pause_ms: None,
                        speed: 0.2,
                        bitrate: 96,
                        force_chapter: None,
                    },
                    &mut MockSynth {
                        calls: vec![],
                        fail_on: None,
                        take: 0,
                    },
                )
                .is_err()
        );
        assert!(
            render
                .render_with_synth(
                    &ctx,
                    None,
                    RenderConfig {
                        paragraph_pause_ms: None,
                        speed: 1.0,
                        bitrate: 16,
                        force_chapter: None,
                    },
                    &mut MockSynth {
                        calls: vec![],
                        fail_on: None,
                        take: 0,
                    },
                )
                .is_err()
        );
        assert!(
            render
                .render_with_synth(
                    &ctx,
                    None,
                    RenderConfig {
                        paragraph_pause_ms: None,
                        speed: 1.0,
                        bitrate: 96,
                        force_chapter: Some(9),
                    },
                    &mut MockSynth {
                        calls: vec![],
                        fail_on: None,
                        take: 0,
                    },
                )
                .is_err()
        );

        // 1. Interrupted run: Chapter 0 finishes FLAC caching, Chapter 1 fails.
        let mut synth = MockSynth {
            calls: vec![],
            fail_on: Some("Second sentence".into()),
            take: 0,
        };
        assert!(
            render
                .render_with_synth(&ctx, None, RenderConfig::default(), &mut synth)
                .is_err()
        );
        assert_eq!(synth.calls.len(), 1);
        assert!(!render.destination.exists());
        // Interrupted run's WAVs and Chapter 0 FLAC are protected even from manual cleanup!
        assert_eq!(public_clean_cache(root, 0, 0, true)?, 0);
        assert_eq!(count_wav_files(&root.join(CLIPS_DIR)), 1);

        // 2. Retry succeeds: reuses Chapter 0 FLAC (0 synth calls for ch0), synthesizes only Chapter 1,
        // verifies M4B, and cleans all owned WAVs after verification.
        synth.fail_on = None;
        synth.calls.clear();
        let outcome = render.render_with_synth(
            &ctx,
            None,
            RenderConfig {
                paragraph_pause_ms: None,
                speed: 1.0,
                bitrate: 96,
                force_chapter: None,
            },
            &mut synth,
        )?;
        assert!(matches!(outcome, Outcome::Exported(_)));
        assert_eq!(synth.calls.len(), 1);
        assert!(synth.calls[0].contains("Second sentence"));
        assert_eq!(
            count_wav_files(&root.join(CLIPS_DIR)),
            0,
            "Owned WAVs must be cleaned after output verification"
        );
        let tools = reader_export::AudioTools::default();
        let info_1x = tools.verify(&render.destination, root, &ctx.control.cancel)?;
        assert_eq!(info_1x.chapters.len(), 2);

        // 3. Repackage to MP3 at 1.5x speed and 64 kbps -> 0 synthesis calls!
        synth.calls.clear();
        render.format = 0; // mp3
        render.destination = root.join("fast.mp3");
        let outcome = render.render_with_synth(
            &ctx,
            None,
            RenderConfig {
                paragraph_pause_ms: None,
                speed: 1.5,
                bitrate: 64,
                force_chapter: None,
            },
            &mut synth,
        )?;
        assert!(matches!(outcome, Outcome::Exported(_)));
        assert!(synth.calls.is_empty(), "Expected 100% chapter cache hit");
        let info_fast = tools.verify(&render.destination, root, &ctx.control.cancel)?;
        assert!(info_fast.duration_seconds < info_1x.duration_seconds * 0.8);

        // 4. force_chapter = Some(1) -> only Chapter 1 re-synthesized; Chapter 0 reused!
        synth.calls.clear();
        render.format = 1; // m4b
        render.destination = root.join("redone.m4b");
        let outcome = render.render_with_synth(
            &ctx,
            None,
            RenderConfig {
                paragraph_pause_ms: None,
                speed: 1.0,
                bitrate: 128,
                force_chapter: Some(1),
            },
            &mut synth,
        )?;
        assert!(matches!(outcome, Outcome::Exported(_)));
        assert_eq!(synth.calls.len(), 1);
        assert!(synth.calls[0].contains("Second sentence"));
        assert_eq!(count_wav_files(&root.join(CLIPS_DIR)), 0);

        // 5. Split single-chapter MP3 mode (production.rs pattern: scope=0, chapter=1, force=Some(0)).
        synth.calls.clear();
        render.scope = 0;
        render.chapter = 1;
        render.format = 0;
        render.destination = root.join("split-ch1.mp3");
        let outcome = render.render_with_synth(
            &ctx,
            None,
            RenderConfig {
                paragraph_pause_ms: None,
                speed: 1.0,
                bitrate: 128,
                force_chapter: Some(0),
            },
            &mut synth,
        )?;
        assert!(matches!(outcome, Outcome::Exported(_)));
        assert_eq!(synth.calls.len(), 1);
        assert!(synth.calls[0].contains("Second sentence"));
        assert_eq!(count_wav_files(&root.join(CLIPS_DIR)), 0);

        // 6. Single-chapter MP3 export preserves per-segment cues in renders::load even on cache hit.
        synth.calls.clear();
        render.scope = 0;
        render.chapter = 0;
        render.format = 0;
        render.destination = root.join("ch0.mp3");
        let outcome = render.render_with_synth(&ctx, None, RenderConfig::default(), &mut synth)?;
        assert!(matches!(outcome, Outcome::Exported(_)));
        assert!(synth.calls.is_empty());
        let rows = book.read_parts(book.chapters[0].id, &book.languages[0])?.0;
        let rec_key = crate::renders::key(
            &book.cache_id(book.chapters[0].id),
            &book.languages[0],
            &rows,
        );
        let track = crate::renders::load(root, &rec_key, &ctx.control.cancel)?
            .context("expected indexed chapter recording")?;
        assert!(!track.timeline.cues.is_empty());
        Ok(())
    }
}
