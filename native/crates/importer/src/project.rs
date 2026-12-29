//! Atomic v12-compatible StoryAudiobook project creation and volume appending.

use crate::{ImportControl, parse_source};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const CANONICAL_EDITIONS: &[&str] = &[
    "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

static LANG_CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z]{2,8}(?:-[a-z0-9]{1,8})*$").expect("valid lang code regex")
});

const V12_SCHEMA: &str = include_str!("project-v12.sql");

const CATALOG_SCHEMA: &str = include_str!("catalog.sql");

pub struct ImportOptions<'a> {
    pub title: Option<&'a str>,
    pub source_language: Option<&'a str>,
    pub target_language: &'a str,
    pub project_dir_name: Option<&'a str>,
}

fn canonical_alias(tag: &str) -> &str {
    match tag {
        "vi" | "vi-vn" | "vie" => "vi",
        "en" | "en-us" | "en-gb" | "en-au" | "en-ca" | "eng" => "en",
        "zh" | "zh-cn" | "zh-hans" | "zh-hant" | "zh-hans-cn" | "zh-hant-tw" | "zh-hant-hk"
        | "zh-sg" | "zh-tw" | "zh-hk" | "cmn" | "zho" | "chi" => "zh",
        "ja" | "ja-jp" | "ja-jpan" | "ja-jpan-jp" | "jpn" => "ja",
        "ko" | "ko-kr" | "ko-kore" | "ko-kore-kr" | "kor" => "ko",
        "fr" | "fr-fr" | "fr-ca" | "fr-be" | "fr-ch" | "fra" | "fre" => "fr",
        "de" | "de-de" | "de-at" | "de-ch" | "deu" | "ger" => "de",
        "es" | "es-es" | "es-419" | "es-mx" | "es-ar" | "es-co" | "es-us" | "spa" => "es",
        "it" | "it-it" | "it-ch" | "ita" => "it",
        "pt" | "pt-pt" | "pt-br" | "por" => "pt",
        "ru" | "ru-ru" | "ru-cyrl" | "ru-cyrl-ru" | "rus" => "ru",
        "hi" | "hi-in" | "hi-deva" | "hi-deva-in" | "hin" => "hi",
        "th" | "th-th" | "th-thai" | "th-thai-th" | "tha" => "th",
        "id" | "id-id" | "ind" => "id",
        other => other,
    }
}

fn is_ignored_source_tag(tag: &str) -> bool {
    matches!(
        tag,
        "und"
            | "zxx"
            | "mul"
            | "mis"
            | "na"
            | "nil"
            | "xx"
            | "xxx"
            | "zz"
            | "unknown"
            | "none"
            | "default"
            | "original"
            | "other"
    )
}

pub fn validate_language_code(value: &str) -> Result<String> {
    let cleaned = value.trim().to_ascii_lowercase();
    if !LANG_CODE_RE.is_match(&cleaned) || cleaned == "original" {
        bail!("Invalid language code (expected BCP-47 tag such as vi, en, or zh): {value:?}");
    }
    Ok(cleaned)
}

pub fn normalize_source_language(raw: &str) -> Result<String> {
    if raw.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        bail!("Invalid control character in source language: {raw:?}");
    }
    let cleaned = raw.trim().to_ascii_lowercase().replace('_', "-");
    if cleaned.is_empty() {
        bail!("Source language cannot be empty");
    }
    if cleaned == "other" {
        bail!("Source language 'other' requires a concrete language code");
    }
    let validated = validate_language_code(&cleaned)?;
    let primary = validated.split('-').next().unwrap_or("");
    if is_ignored_source_tag(&validated) || is_ignored_source_tag(primary) {
        bail!("Unknown or unsupported source language: {raw:?}");
    }
    let mapped = canonical_alias(&validated);
    if mapped != validated.as_str() {
        return Ok(mapped.to_owned());
    }
    Ok(canonical_alias(primary).to_owned())
}

pub fn normalize_edition_language(raw: &str) -> Result<String> {
    if raw.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        bail!("Invalid control character in target edition language: {raw:?}");
    }
    let cleaned = raw.trim().to_ascii_lowercase().replace('_', "-");
    if cleaned.is_empty() {
        bail!("Target edition language cannot be empty");
    }
    let validated = validate_language_code(&cleaned)?;
    let canonical = canonical_alias(&validated);
    if CANONICAL_EDITIONS.contains(&canonical) {
        Ok(canonical.to_owned())
    } else {
        bail!(
            "Unsupported target edition language {raw:?} (supported: {})",
            CANONICAL_EDITIONS.join(", ")
        );
    }
}

fn checked_title(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 160
        || trimmed.chars().any(|c| (c as u32) < 32)
    {
        bail!("Project title must be 1 to 160 single-line characters");
    }
    Ok(trimmed.to_owned())
}

fn default_title_from_source(parsed_title: Option<&str>, source: &Path) -> Result<String> {
    if let Some(t) = parsed_title {
        let cleaned: String = t.chars().filter(|c| (*c as u32) >= 32).take(160).collect();
        if let Ok(ok) = checked_title(&cleaned) {
            return Ok(ok);
        }
    }
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    let cleaned: String = stem
        .chars()
        .filter(|c| (*c as u32) >= 32)
        .take(160)
        .collect();
    if let Ok(ok) = checked_title(&cleaned) {
        return Ok(ok);
    }
    Ok("Untitled".to_owned())
}

fn check_path_safe(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        !meta.is_symlink(),
        "Symbolic link is not allowed: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Reparse point is not allowed: {}",
            path.display()
        );
    }
    Ok(())
}

fn ensure_safe_library_dir(library: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(library)?;
    for ancestor in abs.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => check_path_safe(ancestor)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    if abs.try_exists()? {
        check_path_safe(&abs)?;
        ensure!(
            abs.is_dir(),
            "Library path is not a directory: {}",
            abs.display()
        );
    } else {
        fs::create_dir_all(&abs)?;
        check_path_safe(&abs)?;
    }
    Ok(abs)
}

fn random_hex_32() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("RNG failure: {e}"))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn validate_project_dir_name(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.starts_with('.')
            && !name.contains(['/', '\\', '\0', ':']),
        "Invalid project directory name: {name:?}"
    );
    Ok(name)
}

fn copy_and_hash_new(source: &Path, dest: &Path) -> Result<String> {
    let mut src = File::open(source)
        .with_context(|| format!("Failed to open source file: {}", source.display()))?;
    ensure!(
        src.metadata()?.is_file(),
        "Source path is not a regular file: {}",
        source.display()
    );
    let mut dst = File::create_new(dest)
        .with_context(|| format!("Refusing to overwrite existing file: {}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        dst.write_all(&buf[..n])?;
    }
    dst.flush()?;
    dst.sync_all()?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn create_schema(db: &mut Connection, schema: &str) -> rusqlite::Result<()> {
    // Commit once per schema with synchronous=FULL. SQLite ignores changes to
    // foreign_keys inside a transaction, so set it separately before writing data.
    let tx = db.transaction()?;
    tx.execute_batch(schema)?;
    tx.commit()
}

fn check_sqlite_integrity(db: &Connection) -> Result<()> {
    let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    ensure!(
        integrity == "ok",
        "SQLite integrity check failed: {integrity}"
    );
    let has_fk_errors = db.prepare("PRAGMA foreign_key_check")?.exists([])?;
    ensure!(!has_fk_errors, "SQLite foreign key check failed");
    Ok(())
}

pub fn import_book(
    source: &Path,
    library: &Path,
    source_language: &str,
    target_language: &str,
) -> Result<PathBuf> {
    import_book_with_options(
        source,
        library,
        ImportOptions {
            title: None,
            source_language: Some(source_language),
            target_language,
            project_dir_name: None,
        },
    )
}

pub fn import_book_with_options(
    source: &Path,
    library: &Path,
    options: ImportOptions<'_>,
) -> Result<PathBuf> {
    import_book_controlled(source, library, options, &ImportControl::default())
}

pub fn import_book_controlled(
    source: &Path,
    library: &Path,
    options: ImportOptions<'_>,
    control: &ImportControl<'_>,
) -> Result<PathBuf> {
    check_path_safe(source)
        .with_context(|| format!("Invalid source path: {}", source.display()))?;
    let abs_library = ensure_safe_library_dir(library)?;
    let norm_target = normalize_edition_language(options.target_language)?;

    let explicit_source = match options.source_language {
        Some(raw) => Some(normalize_source_language(raw)?),
        None => None,
    };
    let explicit_title = match options.title {
        Some(raw) => Some(checked_title(raw)?),
        None => None,
    };
    let dir_name = match options.project_dir_name {
        Some(raw) => validate_project_dir_name(raw)?.to_owned(),
        None => format!("bo-{}", random_hex_32()?),
    };

    let dest = abs_library.join(&dir_name);
    ensure!(
        !dest.try_exists()? && fs::symlink_metadata(&dest).is_err(),
        "Project destination already exists (refusing overwrite): {}",
        dest.display()
    );

    // OCR can take minutes. Keep the source used to parse and archive identical.
    #[cfg(windows)]
    let _source_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        File::options().read(true).share_mode(1).open(source)?
    };
    let parsed = parse_source(source, explicit_source.as_deref(), control)?;
    ensure!(
        parsed
            .chapters
            .iter()
            .any(|c| c.included && !c.text.trim().is_empty()),
        "Book contains no included readable chapters"
    );

    let title = match explicit_title {
        Some(t) => t,
        None => default_title_from_source(parsed.title.as_deref(), source)?,
    };

    let (vol_lang, vol_origin, proj_source_lang) = if let Some(lang) = explicit_source {
        (lang.clone(), "manual", Some(lang))
    } else if let Some(detected) = parsed
        .source_language
        .as_deref()
        .and_then(|s| normalize_source_language(s).ok())
    {
        (detected.clone(), "epub_metadata", Some(detected))
    } else {
        (String::new(), "unknown", None)
    };

    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    let rel_source = format!("source/original{ext}");
    let vol_title = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Tập 1")
        .to_owned();
    let source_name = source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("original")
        .to_owned();

    let stage = tempfile::Builder::new()
        .prefix(".importing-")
        .tempdir_in(&abs_library)?;
    let stage_root = stage.path();

    File::create_new(stage_root.join(".project.lock"))?;
    let source_dir = stage_root.join("source");
    fs::create_dir(&source_dir)?;
    let staged_source = stage_root.join(&rel_source);
    let digest = copy_and_hash_new(source, &staged_source)?;
    if let Some(cover) = &parsed.cover {
        let name = match cover.format {
            crate::CoverFormat::Png => "cover.png",
            crate::CoverFormat::Jpeg => "cover.jpg",
        };
        let mut file = File::create_new(source_dir.join(name))?;
        file.write_all(&cover.bytes)?;
        file.sync_all()?;
    }

    let runs_dir = stage_root.join(".project-runs");
    fs::create_dir(&runs_dir)?;
    {
        let catalog_path = runs_dir.join("catalog.sqlite3");
        let mut cat = Connection::open_with_flags(
            &catalog_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        cat.execute_batch("PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")
            .context("cat pragmas")?;
        create_schema(&mut cat, CATALOG_SCHEMA).context("cat schema")?;
        let tx = cat.transaction().context("cat tx")?;
        tx.execute(
            "INSERT INTO metadata(name, value) VALUES ('project_title', ?)",
            [&title],
        )
        .context("cat metadata")?;
        tx.commit().context("cat commit")?;
        check_sqlite_integrity(&cat).context("cat integrity")?;
        cat.close().map_err(|(_, e)| e).context("cat close")?;
    }

    {
        let db_path = stage_root.join("project.db");
        let mut db = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .context("open project.db")?;
        db.execute_batch("PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")
            .context("db pragmas")?;
        create_schema(&mut db, V12_SCHEMA).context("v12 schema")?;
        db.execute_batch("PRAGMA foreign_keys = ON;")
            .context("enable fk")?;

        let novel_id = format!("novel_{}", random_hex_32()?);
        let tx = db.transaction().context("db tx")?;
        tx.execute(
            "INSERT INTO settings(name, value) VALUES ('novel_id', ?)",
            [&novel_id],
        )
        .context("insert novel_id")?;
        tx.execute(
            "INSERT INTO volumes(id, title, source_name, source_path, source_sha256) VALUES (1, ?, ?, ?, ?)",
            params![vol_title, source_name, rel_source, digest],
        )
        .context("insert volume 1")?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chapters(volume_id, run_number, title, text, included) VALUES (1, 1, ?, ?, ?)",
            ).context("prepare chapter insert")?;
            for ch in &parsed.chapters {
                stmt.execute(params![ch.title, ch.text, i64::from(ch.included)])
                    .context("insert chapter")?;
            }
        }
        let edition_key = format!("audio_edition:{norm_target}");
        let mut settings: Vec<(&str, &str)> = vec![
            ("project_title", &title),
            ("target_language", &norm_target),
            ("audio_edition_catalog_initialized", "1"),
            (&edition_key, "1"),
            ("volume_source_language:1", &vol_lang),
            ("volume_source_language_origin:1", vol_origin),
            ("quick_import_state", "ready"),
        ];
        if let Some(author) = &parsed.author {
            settings.push(("author", author));
        }
        if let Some(src_lang) = &proj_source_lang {
            settings.push(("source_language", src_lang));
        }
        {
            let mut stmt = tx
                .prepare("INSERT OR REPLACE INTO settings(name, value) VALUES (?, ?)")
                .context("prepare settings")?;
            for (k, v) in settings {
                stmt.execute(params![k, v]).context("insert setting")?;
            }
        }
        tx.commit().context("db commit")?;
        check_sqlite_integrity(&db).context("db integrity")?;
        let mode: String = db
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .context("set WAL journal_mode")?;
        ensure!(
            mode.eq_ignore_ascii_case("wal"),
            "Failed to enable WAL mode"
        );
        // No more writes after switching journal mode. SQLite closes this sole
        // connection before publication and performs the final checkpoint.

        db.close().map_err(|(_, e)| e).context("close project.db")?;
    }

    ensure!(
        !dest.try_exists()? && fs::symlink_metadata(&dest).is_err(),
        "Project destination already exists (refusing overwrite): {}",
        dest.display()
    );
    (control.checkpoint)(0, 0)?;
    fs::rename(stage_root, &dest)
        .with_context(|| format!("Failed to publish project at {}", dest.display()))?;
    let _ = stage.keep();
    Ok(dest)
}

fn active_output_root(project_root: &Path) -> Result<(i64, PathBuf)> {
    let runs_dir = project_root.join(".project-runs");
    if !runs_dir.try_exists()? {
        return Ok((1, project_root.to_owned()));
    }
    check_path_safe(&runs_dir)?;
    let catalog = runs_dir.join("catalog.sqlite3");
    if !catalog.try_exists()? {
        return Ok((1, project_root.to_owned()));
    }
    check_path_safe(&catalog)?;
    let db = Connection::open_with_flags(&catalog, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (active_count, run_num, main_count): (i64, i64, i64) = db.query_row(
        "SELECT sum(active), max(CASE WHEN active=1 THEN number END), sum(main) FROM runs",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    ensure!(
        active_count == 1 && main_count == 1 && run_num > 0,
        "Invalid project run catalog"
    );
    let output = if run_num == 1 {
        project_root.to_owned()
    } else {
        runs_dir.join(format!("run-{run_num:06}"))
    };
    check_path_safe(&output)?;
    Ok((run_num, output))
}

fn open_project_lock(project_root: &Path) -> Result<File> {
    let lock_path = project_root.join(".project.lock");
    if lock_path.try_exists()? {
        check_path_safe(&lock_path)?;
    }
    let mut opts = File::options();
    opts.read(true).write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(3);
    }
    let file = opts.open(&lock_path)?;
    file.try_lock()
        .context("Project is open in another window")?;
    Ok(file)
}

pub fn append_volume(
    project_root: &Path,
    source: &Path,
    source_language: Option<&str>,
) -> Result<i64> {
    let root = std::path::absolute(project_root)?;
    for ancestor in root.ancestors() {
        check_path_safe(ancestor)?;
    }
    ensure!(
        root.is_dir() && root.join("project.db").is_file(),
        "Not a valid Noveloud project: {}",
        root.display()
    );
    check_path_safe(source)?;

    let explicit_source = match source_language {
        Some(raw) => Some(normalize_source_language(raw)?),
        None => None,
    };

    let _lock = open_project_lock(&root)?;
    let (_run_num, output_root) = active_output_root(&root)?;
    let db_path = output_root.join("project.db");
    check_path_safe(&db_path)?;

    let parsed = parse_source(
        source,
        explicit_source.as_deref(),
        &ImportControl::default(),
    )?;
    ensure!(
        parsed
            .chapters
            .iter()
            .any(|c| c.included && !c.text.trim().is_empty()),
        "Book contains no included readable chapters"
    );

    let (vol_lang, vol_origin) = if let Some(lang) = explicit_source {
        (Some(lang), "manual")
    } else if let Some(detected) = parsed
        .source_language
        .as_deref()
        .and_then(|s| normalize_source_language(s).ok())
    {
        (Some(detected), "epub_metadata")
    } else {
        (None, "unknown")
    };

    let mut db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
    )?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(version == 12, "Unsupported project schema v{version}");

    let stage_dir = output_root.join(".volume-append");
    if stage_dir.try_exists()? {
        check_path_safe(&stage_dir)?;
        let has_entries = fs::read_dir(&stage_dir)?.next().is_some();
        ensure!(
            !has_entries,
            "Pending volume append staging directory is not empty; reopen in Studio to recover first"
        );
    }

    let source_dir = output_root.join("source");
    if source_dir.try_exists()? {
        check_path_safe(&source_dir)?;
    }

    let token = random_hex_32()?;
    let created_stage = if !stage_dir.try_exists()? {
        fs::create_dir(&stage_dir)?;
        true
    } else {
        false
    };
    let staged_part = stage_dir.join(format!("{token}.part"));
    let manifest_path = stage_dir.join(format!("{token}.json"));

    let mut published_dest: Option<PathBuf> = None;

    let result = (|| -> Result<i64> {
        let digest = copy_and_hash_new(source, &staged_part)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let dup: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM volumes WHERE source_sha256 = ?",
                [&digest],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(
            dup.is_none(),
            "Source file matches an existing volume in this project"
        );

        let volume_id: i64 =
            tx.query_row("SELECT coalesce(max(id), 0) + 1 FROM volumes", [], |r| {
                r.get(0)
            })?;
        let stem = if volume_id == 1 {
            "original".to_owned()
        } else {
            format!("volume-{volume_id:04}")
        };
        let ext = source
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_ascii_lowercase()))
            .unwrap_or_default();
        let dest = source_dir.join(format!("{stem}{ext}"));
        ensure!(
            !dest.try_exists()? && fs::symlink_metadata(&dest).is_err(),
            "Volume source file already exists: {}",
            dest.display()
        );
        let rel_source = dest
            .strip_prefix(&root)
            .context("Source path outside project root")?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let vol_title = source
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Tập {volume_id}"));
        let source_name = source
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&stem)
            .to_owned();

        tx.execute(
            "INSERT INTO volumes(id, title, source_name, source_path, source_sha256) VALUES (?, ?, ?, ?, ?)",
            params![volume_id, vol_title, source_name, rel_source, digest],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chapters(volume_id, run_number, title, text, included) VALUES (?, 1, ?, ?, ?)",
            )?;
            for ch in &parsed.chapters {
                stmt.execute(params![
                    volume_id,
                    ch.title,
                    ch.text,
                    i64::from(ch.included)
                ])?;
            }
        }

        let lang_key = format!("volume_source_language:{volume_id}");
        let origin_key = format!("volume_source_language_origin:{volume_id}");
        let lang_val = vol_lang.as_deref().unwrap_or("");
        tx.execute(
            "INSERT OR REPLACE INTO settings(name, value) VALUES (?, ?)",
            params![lang_key, lang_val],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO settings(name, value) VALUES (?, ?)",
            params![origin_key, vol_origin],
        )?;

        if let Some(norm) = &vol_lang {
            let vol_ids: Vec<i64> = {
                let mut stmt = tx.prepare("SELECT id FROM volumes ORDER BY id")?;
                let mut rows = stmt.query([])?;
                let mut ids = Vec::new();
                while let Some(r) = rows.next()? {
                    ids.push(r.get(0)?);
                }
                ids
            };
            let mut distinct_langs = HashSet::new();
            for vid in &vol_ids {
                let key = format!("volume_source_language:{vid}");
                let val: Option<String> = tx
                    .query_row("SELECT value FROM settings WHERE name = ?", [&key], |r| {
                        r.get(0)
                    })
                    .optional()?;
                distinct_langs.insert(val.unwrap_or_default());
            }
            if distinct_langs.len() == 1 && distinct_langs.contains(norm) {
                tx.execute(
                    "INSERT OR REPLACE INTO settings(name, value) VALUES ('source_language', ?)",
                    [norm],
                )?;
            }
        }

        if !source_dir.try_exists()? {
            fs::create_dir(&source_dir)?;
        }
        let manifest = serde_json::json!({
            "source_path": rel_source,
            "source_sha256": digest,
            "publish_method": "copy_exclusive",
        });
        fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;

        copy_and_hash_new(&staged_part, &dest)?;
        published_dest = Some(dest);

        tx.commit()?;
        Ok(volume_id)
    })();

    if result.is_err()
        && let Some(dest) = published_dest
    {
        let _ = fs::remove_file(dest);
    }
    let _ = fs::remove_file(&manifest_path);
    let _ = fs::remove_file(&staged_part);
    if created_stage || stage_dir.try_exists().unwrap_or(false) {
        let _ = fs::remove_dir(&stage_dir);
    }

    let volume_id = result?;
    let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    db.close().map_err(|(_, e)| e)?;
    Ok(volume_id)
}

#[test]
fn schema_failure_rolls_back_objects_and_version() -> Result<()> {
    for schema in [CATALOG_SCHEMA, V12_SCHEMA] {
        let mut db = Connection::open_in_memory()?;
        let broken = format!("{schema}\nINSERT INTO missing_table VALUES (1);");
        assert!(create_schema(&mut db, &broken).is_err());
        assert!(db.is_autocommit());
        assert!(!db.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?);
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 0);
    }
    Ok(())
}
