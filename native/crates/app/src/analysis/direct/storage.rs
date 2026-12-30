//! Durable SQLite storage for translated editions and per-chapter checkpoints.
//!
//! Uses short-lived SQLite connections with `journal_mode = DELETE` and
//! `synchronous = FULL` so no `-wal`/`-shm` sidecars linger at rest and
//! workspace backups remain unblocked.

use super::{Chapter, Edition, Line};
use anyhow::{Context, Result, ensure};
use reader_ai::direct::{GlossaryEntry, TranslationContext};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const EDITIONS_DB: &str = "editions.sqlite3";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS editions(
    id   TEXT PRIMARY KEY,
    body BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS edition_checkpoints(
    run_key       TEXT NOT NULL,
    chapter_index INTEGER NOT NULL,
    input_hash    TEXT NOT NULL,
    body          BLOB NOT NULL,
    context       BLOB NOT NULL,
    tokens        INTEGER,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (run_key, chapter_index)
);
";

#[derive(Debug, Clone)]
pub(super) struct ChapterCheckpoint {
    pub chapter: Chapter,
    pub next_context: TranslationContext,
    pub tokens: Option<u64>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn open_rw(root: &Path) -> Result<Connection> {
    fs::create_dir_all(root)?;
    let db = Connection::open(root.join(EDITIONS_DB))
        .with_context(|| format!("Opening {}", root.join(EDITIONS_DB).display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA synchronous = FULL;
         PRAGMA journal_mode = DELETE;
         PRAGMA trusted_schema = OFF;",
    )?;
    Ok(db)
}

fn open_ro(root: &Path) -> Result<Option<Connection>> {
    let path = root.join(EDITIONS_DB);
    if !path.is_file() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("Opening {}", path.display()))?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
    Ok(Some(db))
}

pub(super) fn save_edition(root: &Path, edition: &Edition) -> Result<()> {
    ensure!(!edition.hash.trim().is_empty(), "Missing edition hash");
    ensure!(!edition.target.trim().is_empty(), "Missing edition target");
    let body = serde_json::to_vec(edition)?;
    let mut db = open_rw(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.execute(
        "INSERT OR REPLACE INTO editions(id, body) VALUES(?1, ?2)",
        params![edition.key(), body],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn load_edition(root: &Path, hash: &str, target: &str) -> Result<Option<Edition>> {
    let Some(db) = open_ro(root)? else {
        return Ok(None);
    };
    if !db.table_exists(None, "editions")? {
        return Ok(None);
    }
    let bytes: Option<Vec<u8>> = db
        .query_row(
            "SELECT body FROM editions WHERE id = ?1",
            [format!("{hash}-{target}")],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = bytes else {
        return Ok(None);
    };
    let edition: Edition = serde_json::from_slice(&raw)?;
    if edition.hash != hash || edition.target != target {
        return Ok(None);
    }
    Ok(Some(edition))
}

pub(super) fn save_chapter_checkpoint(
    root: &Path,
    run_key: &str,
    chapter_index: usize,
    input_hash: &str,
    chapter: &Chapter,
    next_context: &TranslationContext,
    tokens: Option<u64>,
) -> Result<()> {
    let body = serde_json::to_vec(chapter)?;
    let context = serde_json::to_vec(next_context)?;
    let chapter_idx = i64::try_from(chapter_index).context("Chapter index overflow")?;
    let token_val = tokens
        .map(|t| i64::try_from(t).context("Token count overflow"))
        .transpose()?;
    let mut db = open_rw(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.execute(
        "INSERT OR REPLACE INTO edition_checkpoints(
            run_key, chapter_index, input_hash, body, context, tokens, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run_key,
            chapter_idx,
            input_hash,
            body,
            context,
            token_val,
            now_ms()
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn load_chapter_checkpoint(
    root: &Path,
    run_key: &str,
    chapter_index: usize,
    expected_input_hash: &str,
) -> Result<Option<ChapterCheckpoint>> {
    let Some(db) = open_ro(root)? else {
        return Ok(None);
    };
    if !db.table_exists(None, "edition_checkpoints")? {
        return Ok(None);
    }
    let chapter_idx = i64::try_from(chapter_index).context("Chapter index overflow")?;
    type StoredChapter = (String, Vec<u8>, Vec<u8>, Option<i64>);
    let row: Option<StoredChapter> = db
        .query_row(
            "SELECT input_hash, body, context, tokens
             FROM edition_checkpoints
             WHERE run_key = ?1 AND chapter_index = ?2",
            params![run_key, chapter_idx],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((stored_hash, body, context, tokens)) = row else {
        return Ok(None);
    };
    if stored_hash != expected_input_hash {
        return Ok(None);
    }
    let chapter: Chapter = serde_json::from_slice(&body)?;
    if chapter.index != chapter_index {
        return Ok(None);
    }
    let next_context: TranslationContext = serde_json::from_slice(&context)?;
    let tokens = tokens.and_then(|v| u64::try_from(v).ok());
    Ok(Some(ChapterCheckpoint {
        chapter,
        next_context,
        tokens,
    }))
}

pub(super) fn clear_chapter_checkpoints(root: &Path, run_key: &str) -> Result<()> {
    let path = root.join(EDITIONS_DB);
    if !path.is_file() {
        return Ok(());
    }
    let mut db = open_rw(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.table_exists(None, "edition_checkpoints")? {
        tx.execute(
            "DELETE FROM edition_checkpoints WHERE run_key = ?1",
            [run_key],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Key identifying a manually edited passage across re-runs of the same source chapter.
pub(super) type EditKey = (usize, Vec<String>, String);

pub(super) fn collect_manual_edits(edition: &Edition) -> BTreeMap<EditKey, Line> {
    let mut edits = BTreeMap::new();
    for ch in &edition.chapters {
        for line in &ch.lines {
            if line.edited {
                edits.insert(
                    (ch.index, line.item.source_ids.clone(), line.source.clone()),
                    line.clone(),
                );
            }
        }
    }
    edits
}

pub(super) fn apply_manual_edits(chapter: &mut Chapter, edits: &BTreeMap<EditKey, Line>) {
    // The chapter is the first sort key. Empty IDs and text sort before every
    // nonempty key, so a single seek can rule out all lines in this chapter.
    if edits.is_empty()
        || edits
            .range((chapter.index, Vec::new(), String::new())..)
            .next()
            .is_none_or(|(key, _)| key.0 != chapter.index)
    {
        return;
    }
    for line in &mut chapter.lines {
        let key = (
            chapter.index,
            line.item.source_ids.clone(),
            line.source.clone(),
        );
        if let Some(saved) = edits.get(&key) {
            line.item = saved.item.clone();
            line.edited = true;
        }
    }
}

/// Ensure every user-locked glossary entry remains present and `locked: true` in `context`.
pub(super) fn ensure_locked_glossary(context: &mut TranslationContext, locked: &[GlossaryEntry]) {
    if locked.is_empty() {
        return;
    }
    let mut positions = HashMap::new();
    let mut indexed = 0;
    for (n, entry) in locked.iter().filter(|g| g.locked).enumerate() {
        let key = super::normalize_term_key(&entry.source);
        let index = if n < 4 {
            // Avoid allocating a map for just a few locks.
            context
                .glossary
                .iter()
                .position(|g| super::normalize_term_key(&g.source) == key)
        } else {
            // Extend the index only up to the first match, including earlier appends.
            // Updates keep the same normalized key, so indexed positions stay valid.
            positions.get(&key).copied().or_else(|| {
                (indexed..context.glossary.len()).find(|&i| {
                    let source = super::normalize_term_key(&context.glossary[i].source);
                    let matches = source == key;
                    positions.entry(source).or_insert(i);
                    indexed = i + 1;
                    matches
                })
            })
        };
        if let Some(i) = index {
            let existing = &mut context.glossary[i];
            existing.source = entry.source.clone();
            existing.target = entry.target.clone();
            existing.kind = entry.kind;
            existing.locked = true;
            if entry.note.is_some() {
                existing.note = entry.note.clone();
            }
        } else {
            context.glossary.push(entry.clone());
        }
    }
}
