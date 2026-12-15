use crate::{DemoVersions, Mutation, check_integrity, files::*, next_number, output};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub(crate) const STAGE: &str = ".volume-append";
// There is one pending append per fixture because the entire project is locked.
const TOKEN: &str = "00000000000000000000000000000001";
const MAX_SOURCE_BYTES: usize = 1_048_576;
const MAX_DOC_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CONTAINER_SOURCE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_BOOK_CHAPTERS: usize = 10_000;
const MAX_BOOK_CHAPTER_BYTES: usize = 32 * 1024 * 1024;
const MAX_BOOK_TEXT_BYTES: usize = 256 * 1024 * 1024;
const STREAM_BUFFER_BYTES: usize = 64 * 1024;

/// Book extensions supported by `DemoVersions::append_book` (matching `reader_importer::BOOK_EXTENSIONS`).
pub const BOOK_EXTENSIONS: &[&str] = &[
    "epub", "pdf", "txt", "mobi", "azw", "rtf", "docx", "odt", "fb2", "html", "htm", "xhtml",
];

#[derive(Clone, Debug)]
pub struct DraftChapter {
    pub title: String,
    pub text: String,
    pub included: bool,
}

/// Optional metadata when appending a parsed multi-format book volume to a Native project.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BookAppendOptions<'a> {
    /// Optional volume title override; defaults to the source filename stem.
    pub title: Option<&'a str>,
    /// Optional BCP-47 source language (`None` or `""` records the language as unknown).
    pub language: Option<&'a str>,
    /// Set `true` when `language` came from embedded metadata (`"epub_metadata"`) instead of `"manual"`.
    pub language_from_metadata: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct Manifest {
    source_path: String,
    source_sha256: String,
    publish_method: String,
    file_dev: Option<u64>,
    file_ino: Option<u128>,
}

enum PayloadSource<'a> {
    Text(&'a str),
    File {
        file: &'a mut File,
        expected_len: u64,
    },
}

enum VolumeLanguage {
    Omit,
    Record {
        language: Option<String>,
        origin: &'static str,
    },
}

struct AppendPlan<'a> {
    volume: i64,
    volume_title: String,
    source_name: String,
    ext: String,
    digest: String,
    chapters: &'a [DraftChapter],
    payload: PayloadSource<'a>,
    language: VolumeLanguage,
}

impl DemoVersions {
    /// Append a synthetic UTF-8 .txt source and its already-extracted chapter drafts.
    pub fn append_volume(
        &self,
        expected_project_run: i64,
        source_name: &str,
        source: &str,
        chapters: &[DraftChapter],
    ) -> Result<Mutation<i64>> {
        validate_input(source_name, source, chapters)?;
        let session = self.session(true)?;
        let db = session.active_database(expected_project_run, true, false)?;
        let dest = output(&session.root, expected_project_run);
        let digest = sha256(source.as_bytes())?;
        ensure!(
            !db.prepare("SELECT 1 FROM volumes WHERE source_sha256=?")?
                .exists([&digest])?,
            "Duplicate volume source"
        );
        let highest: i64 = db.query_row("SELECT coalesce(max(id), 0) FROM volumes", [], |row| {
            row.get(0)
        })?;
        let volume = next_volume_number(highest)?;
        let volume_title = Path::new(source_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .context("Missing source title")?
            .to_owned();
        let backup = session.backup(expected_project_run, &db)?;
        execute_append(
            &session.root,
            &dest,
            db,
            backup,
            AppendPlan {
                volume,
                volume_title,
                source_name: source_name.to_owned(),
                ext: "txt".into(),
                digest,
                chapters,
                payload: PayloadSource::Text(source),
                language: VolumeLanguage::Omit,
            },
        )
    }

    /// Append a parsed multi-format book volume to a Native project, preserving exact source bytes.
    ///
    /// Supports all `BOOK_EXTENSIONS` (`epub`, `pdf`, `txt`, `mobi`, `azw`, `rtf`, `docx`,
    /// `odt`, `fb2`, `html`, `htm`, `xhtml`). Pass `language` as `None` or `Some("")` when the
    /// volume source language is unknown.
    pub fn append_book(
        &self,
        expected_project_run: i64,
        path: &Path,
        chapters: &[DraftChapter],
        language: Option<&str>,
    ) -> Result<Mutation<i64>> {
        self.append_book_with_options(
            expected_project_run,
            path,
            chapters,
            BookAppendOptions {
                title: None,
                language,
                language_from_metadata: false,
            },
        )
    }

    /// Append a parsed multi-format book volume to a Native project with optional title override
    /// and language provenance metadata.
    pub fn append_book_with_options(
        &self,
        expected_project_run: i64,
        path: &Path,
        chapters: &[DraftChapter],
        options: BookAppendOptions<'_>,
    ) -> Result<Mutation<i64>> {
        ensure!(
            self.native.is_some(),
            "Multi-format append is only supported for Native projects"
        );
        let (source_name, ext, default_title) = validate_book_path(path)?;
        let volume_title = match options.title {
            Some(title) => checked_volume_title(title)?,
            None => default_title,
        };
        validate_book_chapters(chapters)?;
        let language = resolve_volume_language(options.language, options.language_from_metadata)?;
        let max_bytes = max_source_bytes_for_ext(&ext);

        let mut source_file = open_file(path)?;
        let len = source_file.metadata()?.len();
        ensure!(len > 0, "Source book file is empty");
        ensure!(len <= max_bytes, "Source book file exceeds size limit");
        let (byte_len, digest) = stream_hash(&mut source_file, None, max_bytes)?;
        ensure!(byte_len > 0, "Source book file is empty");
        source_file.seek(SeekFrom::Start(0))?;

        let session = self.session(true)?;
        let db = session.active_database(expected_project_run, true, false)?;
        let dest = output(&session.root, expected_project_run);
        ensure!(
            !db.prepare("SELECT 1 FROM volumes WHERE source_sha256=?")?
                .exists([&digest])?,
            "Duplicate volume source"
        );
        let highest: i64 = db.query_row("SELECT coalesce(max(id), 0) FROM volumes", [], |row| {
            row.get(0)
        })?;
        let volume = next_volume_number(highest)?;
        let source_dir = dest.join("source");
        directory(&source_dir)?;
        let target = source_dir.join(source_filename_with_ext(volume, &ext));
        ensure!(
            metadata(&target)?.is_none(),
            "Volume source already exists: {}",
            target.display()
        );
        let backup = session.backup(expected_project_run, &db)?;
        execute_append(
            &session.root,
            &dest,
            db,
            backup,
            AppendPlan {
                volume,
                volume_title,
                source_name,
                ext,
                digest,
                chapters,
                payload: PayloadSource::File {
                    file: &mut source_file,
                    expected_len: byte_len,
                },
                language,
            },
        )
    }

    /// Reconcile pending append files against the committed SQLite state.
    /// Returns the number of append manifests processed. SQLite rows are unchanged.
    pub fn recover_appends(&self, expected_project_run: i64) -> Result<usize> {
        let session = self.session(false)?;
        let db = session.active_database(expected_project_run, false, true)?;
        recover(
            &session.root,
            &output(&session.root, expected_project_run),
            &db,
        )
    }
}

fn execute_append(
    root: &Path,
    dest: &Path,
    mut db: Connection,
    backup: PathBuf,
    plan: AppendPlan<'_>,
) -> Result<Mutation<i64>> {
    let result: Result<i64> = (|| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let volume = prepare(&tx, root, dest, plan)?;
        check_integrity(&tx)?;
        tx.commit()?;
        Ok(volume)
    })();
    match result {
        Ok(volume) => {
            recover(root, dest, &db).with_context(|| {
                format!("Volume {volume} committed. Run recover-appends to finish cleanup")
            })?;
            db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            db.close().map_err(|(_, e)| e)?;
            Ok(Mutation::changed(volume, backup))
        }
        Err(error) => match recover(root, dest, &db) {
            Ok(_) => Err(error),
            Err(recovery) => {
                Err(error.context(format!("Append staging kept for recovery: {recovery:#}")))
            }
        },
    }
}

fn validate_source_name(source_name: &str) -> Result<&str> {
    ensure!(
        !source_name.is_empty()
            && source_name != "."
            && source_name != ".."
            && source_name.len() <= 255
            && !source_name
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)),
        "Invalid source filename"
    );
    let stem = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .context("Missing source title")?;
    Ok(stem)
}

fn validate_input(source_name: &str, source: &str, chapters: &[DraftChapter]) -> Result<()> {
    validate_source_name(source_name)?;
    ensure!(
        Path::new(source_name)
            .extension()
            .and_then(|part| part.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt")),
        "Demo append expects a UTF-8 .txt source"
    );
    ensure!(
        !source.trim().is_empty() && !source.contains('\0') && source.len() <= MAX_SOURCE_BYTES,
        "Invalid demo source text"
    );
    ensure!(
        chapters
            .iter()
            .any(|chapter| chapter.included && !chapter.text.trim().is_empty()),
        "Include at least one nonempty chapter"
    );
    ensure!(
        chapters.len() <= 256
            && chapters.iter().all(|chapter| {
                chapter.title.len() <= 1024
                    && chapter.text.len() <= MAX_SOURCE_BYTES
                    && !chapter.title.contains('\0')
                    && !chapter.text.contains('\0')
            })
            && chapters
                .iter()
                .map(|chapter| chapter.text.len())
                .sum::<usize>()
                <= MAX_SOURCE_BYTES,
        "Invalid demo chapter drafts"
    );
    Ok(())
}

fn validate_book_path(path: &Path) -> Result<(String, String, String)> {
    let source_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid source filename")?
        .to_owned();
    let stem = validate_source_name(&source_name)?.to_owned();
    let ext = path
        .extension()
        .and_then(|part| part.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| is_supported_book_extension(ext))
        .context("Unsupported book format")?;
    Ok((source_name, ext, stem))
}

fn validate_book_chapters(chapters: &[DraftChapter]) -> Result<()> {
    ensure!(
        !chapters.is_empty() && chapters.len() <= MAX_BOOK_CHAPTERS,
        "Invalid book chapter count"
    );
    ensure!(
        chapters
            .iter()
            .any(|chapter| chapter.included && !chapter.text.trim().is_empty()),
        "Include at least one nonempty chapter"
    );
    let mut total_bytes = 0usize;
    for chapter in chapters {
        ensure!(
            chapter.title.len() <= 1024
                && chapter.text.len() <= MAX_BOOK_CHAPTER_BYTES
                && !chapter.title.contains('\0')
                && !chapter.text.contains('\0'),
            "Invalid chapter draft"
        );
        total_bytes = total_bytes
            .checked_add(chapter.text.len())
            .filter(|&sum| sum <= MAX_BOOK_TEXT_BYTES)
            .context("Book chapter text exceeds size limit")?;
    }
    Ok(())
}

fn checked_volume_title(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        !trimmed.is_empty()
            && trimmed.chars().count() <= 160
            && !trimmed.chars().any(|c| (c as u32) < 32),
        "Volume title must be 1 to 160 single-line characters"
    );
    Ok(trimmed.to_owned())
}

fn resolve_volume_language(raw: Option<&str>, from_metadata: bool) -> Result<VolumeLanguage> {
    let Some(value) = raw else {
        return Ok(VolumeLanguage::Record {
            language: None,
            origin: "unknown",
        });
    };
    if value.is_empty() {
        return Ok(VolumeLanguage::Record {
            language: None,
            origin: "unknown",
        });
    }
    if from_metadata {
        return Ok(match normalize_source_language(value) {
            Ok(norm) => VolumeLanguage::Record {
                language: Some(norm),
                origin: "epub_metadata",
            },
            Err(_) => VolumeLanguage::Record {
                language: None,
                origin: "unknown",
            },
        });
    }
    let norm = normalize_source_language(value)?;
    Ok(VolumeLanguage::Record {
        language: Some(norm),
        origin: "manual",
    })
}

fn normalize_source_language(raw: &str) -> Result<String> {
    ensure!(
        !raw.chars().any(|c| (c as u32) < 32 || (c as u32) == 127),
        "Invalid control character in source language: {raw:?}"
    );
    let cleaned = raw.trim().to_ascii_lowercase().replace('_', "-");
    ensure!(!cleaned.is_empty(), "Source language cannot be empty");
    ensure!(
        cleaned != "other",
        "Source language 'other' requires a concrete language code"
    );
    ensure!(
        valid_bcp47_tag(&cleaned) && cleaned != "original",
        "Invalid language code (expected BCP-47 tag such as vi, en, or zh): {raw:?}"
    );
    let primary = cleaned.split('-').next().unwrap_or("");
    ensure!(
        !is_ignored_source_tag(&cleaned) && !is_ignored_source_tag(primary),
        "Unknown or unsupported source language: {raw:?}"
    );
    let mapped = canonical_language_alias(&cleaned);
    if mapped != cleaned.as_str() {
        return Ok(mapped.to_owned());
    }
    Ok(canonical_language_alias(primary).to_owned())
}

fn valid_bcp47_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let Some(primary) = parts.next() else {
        return false;
    };
    (2..=8).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|sub| {
            (1..=8).contains(&sub.len())
                && sub
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn canonical_language_alias(tag: &str) -> &str {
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

pub(crate) fn is_supported_book_extension(ext: &str) -> bool {
    BOOK_EXTENSIONS.contains(&ext)
}

pub(crate) fn is_supported_source_extension(ext: &str) -> bool {
    is_supported_book_extension(ext)
        || matches!(
            ext,
            "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "zip" | "cbz"
        )
}

fn max_source_bytes_for_ext(ext: &str) -> u64 {
    match ext {
        "epub" | "pdf" => MAX_CONTAINER_SOURCE_BYTES,
        _ => MAX_DOC_SOURCE_BYTES,
    }
}

fn next_volume_number(highest: i64) -> Result<i64> {
    if highest == 0 {
        return Ok(1);
    }
    next_number(highest)
}

fn stream_hash(
    input: &mut impl Read,
    mut output: Option<&mut File>,
    max_bytes: u64,
) -> Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; STREAM_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .filter(|&sum| sum <= max_bytes)
            .context("Source book file exceeds size limit")?;
        let chunk = &buf[..read];
        hash.update(chunk);
        if let Some(out) = output.as_deref_mut() {
            out.write_all(chunk)?;
        }
    }
    Ok((total, format!("{:x}", hash.finalize())))
}

pub(crate) fn source_filename(volume: i64) -> String {
    source_filename_with_ext(volume, "txt")
}

pub(crate) fn source_filename_with_ext(volume: i64, ext: &str) -> String {
    if volume == 1 {
        format!("original.{ext}")
    } else {
        format!("volume-{volume:04}.{ext}")
    }
}

fn prepare(tx: &Transaction<'_>, root: &Path, dest: &Path, plan: AppendPlan<'_>) -> Result<i64> {
    let highest: i64 = tx.query_row("SELECT coalesce(max(id), 0) FROM volumes", [], |row| {
        row.get(0)
    })?;
    let volume = next_volume_number(highest)?;
    ensure!(volume == plan.volume, "Volume sequence changed");
    let source_dir = dest.join("source");
    directory(&source_dir)?;
    let target = source_dir.join(source_filename_with_ext(volume, &plan.ext));
    ensure!(
        metadata(&target)?.is_none(),
        "Volume source already exists: {}",
        target.display()
    );
    let stage = dest.join(STAGE);
    fs::create_dir(&stage)?;
    sync_directory(dest)?;
    let part = stage.join(format!("{TOKEN}.part"));
    let mut file = File::create_new(&part)?;
    match plan.payload {
        PayloadSource::Text(source) => {
            file.write_all(source.as_bytes())?;
        }
        PayloadSource::File {
            file: src,
            expected_len,
        } => {
            let max_bytes = max_source_bytes_for_ext(&plan.ext);
            let (copied_len, copied_digest) = stream_hash(src, Some(&mut file), max_bytes)?;
            ensure!(
                copied_len == expected_len && copied_digest == plan.digest,
                "Source file changed while reading"
            );
        }
    }
    file.sync_all()?;
    let (dev, ino) = file_identity(&file)?;
    ensure!(
        dev > 0 && ino > 0,
        "File system does not provide stable file identity"
    );
    drop(file);
    let relative = relative_string(root, &target)?;
    tx.execute(
        "INSERT INTO volumes(id,title,source_name,source_path,source_sha256) VALUES (?,?,?,?,?)",
        (
            volume,
            &plan.volume_title,
            &plan.source_name,
            &relative,
            &plan.digest,
        ),
    )?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO chapters(volume_id,run_number,title,text,included) VALUES (?,1,?,?,?)",
        )?;
        for chapter in plan.chapters {
            stmt.execute((volume, &chapter.title, &chapter.text, chapter.included))?;
        }
    }
    if let VolumeLanguage::Record { language, origin } = plan.language {
        let lang_key = format!("volume_source_language:{volume}");
        let origin_key = format!("volume_source_language_origin:{volume}");
        let lang_val = language.as_deref().unwrap_or("");
        tx.execute(
            "INSERT OR REPLACE INTO settings(name,value) VALUES (?,?)",
            (&lang_key, lang_val),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO settings(name,value) VALUES (?,?)",
            (&origin_key, origin),
        )?;
        if let Some(norm) = language {
            let vol_ids = tx
                .prepare("SELECT id FROM volumes ORDER BY id")?
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut distinct_langs = HashSet::new();
            for vid in vol_ids {
                let key = format!("volume_source_language:{vid}");
                let val: Option<String> = tx
                    .query_row("SELECT value FROM settings WHERE name=?", [&key], |row| {
                        row.get(0)
                    })
                    .optional()?;
                distinct_langs.insert(val.unwrap_or_default());
            }
            if distinct_langs.len() == 1 && distinct_langs.contains(&norm) {
                tx.execute(
                    "INSERT OR REPLACE INTO settings(name,value) VALUES ('source_language',?)",
                    [&norm],
                )?;
            }
        }
    }
    // Write the Python manifest before linking. The retained hard link and digest
    // prove ownership for either implementation if the transaction rolls back.
    let manifest = Manifest {
        source_path: relative,
        source_sha256: plan.digest,
        publish_method: "link".into(),
        file_dev: Some(dev),
        file_ino: Some(ino),
    };
    let tmp = stage.join(format!("{TOKEN}.json.tmp"));
    let mut file = File::create_new(&tmp)?;
    serde_json::to_writer(&mut file, &manifest)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, stage.join(format!("{TOKEN}.json")))?;
    sync_directory(&stage)?;
    fs::hard_link(part, target)
        .context("Could not publish volume on a filesystem supporting hard links")?;
    sync_directory(&source_dir)?;
    Ok(volume)
}

#[cfg(test)]
pub(super) fn prepare_for_test(
    tx: &Transaction<'_>,
    root: &Path,
    dest: &Path,
    source_name: &str,
    source: &[u8],
    chapters: &[DraftChapter],
    language: Option<&str>,
) -> Result<i64> {
    let ext = Path::new(source_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .context("Missing test source extension")?;
    let highest: i64 = tx.query_row("SELECT coalesce(max(id), 0) FROM volumes", [], |row| {
        row.get(0)
    })?;
    let volume = next_volume_number(highest)?;
    let volume_title = Path::new(source_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .context("Missing test source title")?
        .to_owned();
    let digest = sha256(source)?;
    let mut tmp = tempfile::tempfile()?;
    tmp.write_all(source)?;
    tmp.seek(SeekFrom::Start(0))?;
    prepare(
        tx,
        root,
        dest,
        AppendPlan {
            volume,
            volume_title,
            source_name: source_name.to_owned(),
            ext,
            digest,
            chapters,
            payload: PayloadSource::File {
                file: &mut tmp,
                expected_len: source.len() as u64,
            },
            language: match language {
                Some(lang) => resolve_volume_language(Some(lang), false)?,
                None => VolumeLanguage::Omit,
            },
        },
    )
}

fn recover(root: &Path, dest: &Path, db: &Connection) -> Result<usize> {
    let stage = dest.join(STAGE);
    if metadata(&stage)?.is_none() {
        return Ok(0);
    }
    directory(&stage)?;
    let mut manifests = Vec::new();
    let mut remnants = Vec::new();
    for entry in fs::read_dir(&stage)? {
        let path = entry?.path();
        ensure!(
            metadata(&path)?.is_some_and(|m| m.is_file()),
            "Invalid append staging entry: {}",
            path.display()
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Non-Unicode append staging name")?;
        let Some((token, extension)) = name.split_once('.') else {
            anyhow::bail!("Unknown append staging file: {name}");
        };
        ensure!(
            token.len() == 32
                && token
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "Unknown append staging file: {name}"
        );
        match extension {
            "json" => manifests.push(path),
            "part" | "json.tmp" => remnants.push(path),
            _ => anyhow::bail!("Unknown append staging file: {name}"),
        }
    }
    manifests.sort_unstable();
    for path in &manifests {
        let record: Manifest = serde_json::from_reader(open_file(path)?.take(16_384))?;
        let target = append_target(root, dest, &record.source_path)?;
        let part = path.with_extension("part");
        recover_manifest(db, &record, &target, &part)?;
        fs::remove_file(path)?;
        sync_directory(&stage)?;
    }
    for path in remnants {
        fs::remove_file(path)?;
    }
    fs::remove_dir(stage)?;
    sync_directory(dest)?;
    Ok(manifests.len())
}

fn append_target(root: &Path, dest: &Path, relative: &str) -> Result<PathBuf> {
    let source = dest.join("source");
    let name = relative.rsplit('/').next().context("Missing source name")?;
    let Some((stem, ext)) = name.rsplit_once('.') else {
        anyhow::bail!("Unsupported pending append target");
    };
    ensure!(
        is_supported_source_extension(ext),
        "Unsupported pending append target"
    );
    let volume = stem
        .strip_prefix("volume-")
        .and_then(|n| n.parse::<i64>().ok());
    ensure!(
        stem == "original"
            || volume.is_some_and(|n| n > 1 && source_filename_with_ext(n, ext) == name),
        "Unsupported pending append target"
    );
    let target = source.join(name);
    ensure!(
        relative_string(root, &target)? == relative,
        "Unsafe pending append target"
    );
    directory(&source)?;
    Ok(target)
}

fn recover_manifest(
    db: &Connection,
    manifest: &Manifest,
    target: &Path,
    part: &Path,
) -> Result<()> {
    let digest = &manifest.source_sha256;
    ensure!(valid_digest(digest), "Invalid pending append digest");
    let target_exists = metadata(target)?.is_some();
    let part_exists = metadata(part)?.is_some();
    let committed = db
        .prepare("SELECT 1 FROM volumes WHERE source_path=? AND source_sha256=?")?
        .exists((&manifest.source_path, digest))?;
    let parent = target.parent().context("Missing source folder")?;
    if committed {
        if !target_exists {
            ensure!(
                part_exists && sha256(open_file(part)?)? == *digest,
                "Committed volume source cannot be restored from staging"
            );
            fs::hard_link(part, target)?;
            sync_directory(parent)?;
        }
        ensure!(
            sha256(open_file(target)?)? == *digest,
            "Committed source was modified; its staging has been kept"
        );
        return Ok(());
    }
    if !target_exists {
        return Ok(());
    }
    let identity = manifest
        .file_dev
        .zip(manifest.file_ino)
        .filter(|&(dev, ino)| dev > 0 && ino > 0);
    let candidate = open_file(target)?;
    if identity != Some(file_identity(&candidate)?) {
        return Ok(());
    }
    let owned = match manifest.publish_method.as_str() {
        "pending" | "link" | "rename" if part_exists => {
            identity == Some(file_identity(&open_file(part)?)?)
        }
        "link" => false,
        "pending" => cfg!(windows),
        "rename" | "copy_exclusive" => true,
        _ => false,
    };
    if owned && sha256(candidate)? == *digest {
        fs::remove_file(target)?;
        sync_directory(parent)?;
    }
    Ok(())
}
