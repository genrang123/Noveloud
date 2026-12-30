//! User-owned state. No local preferences are written into a project.
mod transfer;
use super::{
    Book,
    jobs::{self, Outcome},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, io::BufReader, path::Path};
pub(super) use transfer::SavedCasts;

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Casting {
    pub voice: String,
    pub speakers: String,
    pub locked: bool,
}

// A sidebar change edits the same draft as Production. Leave all unrelated
// lines intact, including assignments from other chapters and their spacing.
pub fn assign_role(current: &str, name: &str, voice: Option<&str>) -> Result<String> {
    let existing = jobs::roles(current)?;
    ensure!(
        !name.is_empty()
            && name == name.trim()
            && !name.contains('=')
            && !name.chars().any(char::is_control),
        "Invalid speaker"
    );
    if let Some(id) = voice {
        ensure!(
            !id.is_empty() && id == id.trim() && !id.chars().any(char::is_control),
            "Invalid voice"
        );
    }
    if existing.get(name).map(String::as_str) == voice {
        return Ok(current.to_owned());
    }
    if !existing.contains_key(name)
        && let Some(id) = voice
    {
        let mut result = current.to_owned();
        append_role(&mut result, name, id)?;
        return Ok(result);
    }
    let mut result = String::new();
    for line in current.split_inclusive('\n') {
        if line
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == name)
        {
            if let Some(id) = voice {
                result.push_str(&format!("{name} = {id}"));
                if line.ends_with("\r\n") {
                    result.push('\r');
                }
                if line.ends_with('\n') {
                    result.push('\n');
                }
            }
        } else {
            result.push_str(line);
        }
    }
    ensure!(result.len() < 1024 * 1024, "Invalid cast size");
    Ok(result)
}

/// Append a validated assignment whose speaker is absent from the draft.
pub(super) fn append_role(draft: &mut String, name: &str, id: &str) -> Result<()> {
    if !draft.is_empty() && !draft.ends_with('\n') {
        draft.push('\n');
    }
    draft.push_str(name);
    draft.push_str(" = ");
    draft.push_str(id);
    ensure!(draft.len() < 1024 * 1024, "Invalid cast size");
    Ok(())
}

#[test]
fn assigning_one_role_preserves_other_chapters_and_rejects_ambiguous_drafts() -> Result<()> {
    let draft = "  A=1  \r\nB=2\r\n\r\nC = 3";
    let updated = assign_role(draft, "B", Some("id=two"))?;
    assert_eq!(updated, "  A=1  \r\nB = id=two\r\n\r\nC = 3");
    assert_eq!(assign_role(&updated, "B", None)?, "  A=1  \r\n\r\nC = 3");
    assert_eq!(
        assign_role(draft, "D", Some("4"))?,
        format!("{draft}\nD = 4")
    );
    for (input, name, id) in [
        ("A=1\nA=2", "B", "3"),
        ("oops", "A", "1"),
        (draft, "x=y", "2"),
        (draft, "A", "6\nB=7"),
    ] {
        assert!(assign_role(input, name, Some(id)).is_err());
    }
    Ok(())
}

pub fn fill_roles(
    current: &str,
    locked: bool,
    default: &str,
    voices: &[String],
    names: impl Iterator<Item = String>,
    genders: &crate::casting::gender::Genders,
) -> Result<String> {
    ensure!(!locked, "Cast locked");
    let mut roles = jobs::roles(current)?;
    let mut draft = current.to_owned();
    let mut choices = Vec::new();
    for id in voices {
        if !id.is_empty()
            && id.trim() == id
            && !id.chars().any(char::is_control)
            && !choices.contains(&id)
        {
            choices.push(id);
        }
    }
    ensure!(!choices.is_empty(), "Load compatible voices first");
    let mut next = 0;
    for name in names {
        let name = name.trim();
        if name.is_empty()
            || name.contains('=')
            || name.chars().any(char::is_control)
            || roles.contains_key(name)
        {
            continue;
        }
        let best = choices.iter().filter_map(|id| genders.rank(name, id)).min()
            .context("Không có giọng phù hợp. Hãy thêm giọng hoặc phân vai thủ công. · No matching voice. Add a voice or assign one manually.")?;
        let compatible = choices
            .iter()
            .copied()
            .filter(|id| genders.rank(name, id) == Some(best))
            .collect::<Vec<_>>();
        let unused = |v: &&String| !roles.values().any(|used| used == *v);
        let voice = compatible
            .iter()
            .copied()
            .find(|v| v.as_str() != default && unused(v))
            .or_else(|| compatible.iter().copied().find(unused))
            .unwrap_or_else(|| {
                let id = compatible[next % compatible.len()];
                next += 1;
                id
            });
        append_role(&mut draft, name, voice)?;
        roles.insert(name.to_string(), voice.clone());
    }
    Ok(draft)
}

#[test]
fn filling_only_missing_roles_preserves_manual_cast_and_filters_ids() -> Result<()> {
    let speakers = || {
        ["A", "B", "C", "D", "C", "x=y", "E\nF"]
            .into_iter()
            .map(String::from)
    };
    let ids = ["a", "b", "c", "c", " d ", "x\ny", ""].map(String::from);
    let fill = |locked, voices: &[String]| {
        fill_roles(
            "A = b",
            locked,
            "a",
            voices,
            speakers(),
            &Default::default(),
        )
    };
    assert!(fill(true, &ids).is_err());
    assert!(fill(false, &ids[4..]).is_err());
    let result = fill(false, &ids)?;
    assert_eq!(result, "A = b\nB = c\nC = a\nD = a");
    assert_eq!(
        fill_roles(&result, false, "a", &ids, speakers(), &Default::default())?,
        result
    );
    Ok(())
}

pub fn merge_people(
    root: &Path,
    directory: &reader_storage::editing::Directory,
    source: usize,
    target: usize,
    draft: &str,
) -> Result<Outcome> {
    let _lease = super::voices::lease(root, true)?;
    directory.merge(root, source, target, |book, from, to| {
        let check = |lines: &str| -> Result<()> {
            let roles = jobs::roles(lines)?;
            let source = roles.get(&from.voice_role);
            ensure!(
                source.is_none() || source == roles.get(&to.voice_role),
                "Voice conflict"
            );
            Ok(())
        };
        check(draft)?;
        for edition in 0..book.languages.len() {
            for &engine in reader_speech::SUPPORTED_ENGINES
                .iter()
                .chain(std::iter::once(&jobs::LEGACY_OMNI))
            {
                let file = root.join("casting").join(cast_name(book, edition, engine)?);
                if file.try_exists()? {
                    check(&load_cast(root, book, edition, engine)?.speakers)?;
                }
            }
        }
        Ok(())
    })?;
    Ok(Outcome::Merged)
}

pub fn save_cast(
    root: &Path,
    book: &Book,
    edition: usize,
    engine: &str,
    value: &Casting,
    expected: Option<&Casting>,
    unlock: bool,
) -> Result<()> {
    let _lease = super::voices::lease(root, false)?;
    jobs::roles(&value.speakers)?;
    let directory = root.join("casting");
    fs::create_dir_all(&directory)?;
    let name = cast_name(book, edition, engine)?;
    let file = directory.join(name);
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(file.with_extension("lock"))?;
    lock.try_lock()?;
    // Compare under the writer lock, including the case where another window
    // created or removed the cast after this window opened its draft.
    let saved = optional_cast(root, book, edition, engine)?;
    ensure!(
        saved.as_ref() == expected,
        "Phân vai đã thay đổi · Saved cast changed"
    );
    if let Some(previous) = saved {
        ensure!(
            !previous.locked
                || (unlock
                    && !value.locked
                    && previous.voice == value.voice
                    && previous.speakers == value.speakers),
            "Phân vai đã khóa · Cast locked"
        );
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&directory)?;
    {
        use std::io::{BufWriter, Write};
        let mut writer = BufWriter::new(&mut tmp);
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    ensure!(
        tmp.as_file().metadata()?.len() < 1024 * 1024,
        "Invalid cast size"
    );
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}
pub(crate) fn cast_name(book: &Book, edition: usize, engine: &str) -> Result<String> {
    let language = book.languages.get(edition).context("Missing edition")?;
    cast_key(&book.cache_id(0), language, engine)
}
fn cast_key(id: &str, language: &str, engine: &str) -> Result<String> {
    use sha2::{Digest, Sha256};
    let key = serde_json::to_vec(&(id, language, engine))?;
    Ok(format!("{:x}.json", Sha256::digest(key)))
}
fn web_cast(root: &Path, book: &Book, edition: usize, engine: &str) -> Result<Option<Casting>> {
    let language = book.languages.get(edition).context("Missing edition")?;
    let entries = book.web_voices(root, language, engine)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let mut cast = Casting {
        voice: String::new(),
        speakers: String::new(),
        locked: false,
    };
    for (name, id, locked) in entries {
        cast.locked |= locked;
        if name.is_empty() {
            cast.voice = id;
        } else {
            // web_voices validates the assignments and rejects duplicate names.
            append_role(&mut cast.speakers, &name, &id)?;
        }
    }
    Ok(Some(cast))
}
pub fn load_cast(root: &Path, book: &Book, edition: usize, engine: &str) -> Result<Casting> {
    optional_cast(root, book, edition, engine)?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound).into())
}
pub(super) fn optional_cast(
    root: &Path,
    book: &Book,
    edition: usize,
    engine: &str,
) -> Result<Option<Casting>> {
    let directory = root.join("casting");
    let mut path = directory.join(cast_name(book, edition, engine)?);
    if !path.try_exists()? && engine == jobs::OMNI_LOCAL {
        // Preserve the previous personal-library cast until the next explicit save.
        path = directory.join(cast_name(book, edition, jobs::LEGACY_OMNI)?);
    }
    if !path.try_exists()? {
        return web_cast(root, book, edition, engine);
    }
    let file = fs::File::open(path)?;
    ensure!(file.metadata()?.len() < 1024 * 1024, "Invalid cast size");
    let value: Casting = serde_json::from_reader(BufReader::new(file))?;
    jobs::roles(&value.speakers)?;
    Ok(Some(value))
}

/// Verify the same installation that the speech worker would use, without launching Python.
pub fn verify_models(ctx: &jobs::ContextJob) -> Result<Outcome> {
    use reader_runtime::{
        DeviceKind, EngineId, ManifestBundle, RuntimeProfile, SystemHardwareProbe,
        verify_installation,
    };
    let engines = super::model_install::engines();
    ensure!(!engines.is_empty(), "No speech models detected");
    let mut lines = vec![
        ctx.local(
            "Tệp model cục bộ · không chạy Python hoặc truy cập mạng",
            "Local model files · no Python probe or network access",
        )
        .to_owned(),
    ];
    let bundle = ManifestBundle::builtin();
    for (i, name) in engines.iter().enumerate() {
        let id: EngineId = name.parse()?;
        for device in [DeviceKind::Cpu, DeviceKind::Cuda] {
            if !bundle.engine(id)?.supported_devices.contains(&device) {
                continue;
            }
            let config = match super::model_install::config(name, device == DeviceKind::Cuda) {
                Ok(cfg) => cfg,
                Err(_) if device == DeviceKind::Cuda => continue,
                Err(e) => return Err(e),
            };
            ctx.control.checkpoint()?;
            ctx.progress(
                i as f32 / engines.len() as f32,
                format!("SHA-256 · {id} · {device}"),
            );
            let profile = RuntimeProfile {
                python: config.python.display().to_string(),
                model: config.model_path.display().to_string(),
                hf_cache: config
                    .hf_cache
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                device: device.to_string(),
            };
            let r = verify_installation(
                &bundle,
                id,
                device,
                &profile,
                false,
                &SystemHardwareProbe,
                &ctx.control.cancel,
            )?;
            let checked = r.verified_files.len();
            let missing = r.missing_files.len();
            let invalid =
                r.hash_mismatches.len() + r.size_mismatches.len() + r.corrupt_configs.len();
            let runtime = r.runtime_marker;
            lines.push(if ctx.language != "vi" {format!("{id} · {device} · {checked} verified · {missing} missing · {invalid} mismatches · runtime {runtime:?}")}else{format!("{id} · {device} · khớp {checked} · thiếu {missing} · lỗi {invalid} · runtime {runtime:?}")});
        }
    }
    Ok(Outcome::Hardware(lines.join("\n")))
}

pub fn hardware(root: &Path, language: &str) -> Result<Outcome> {
    use reader_runtime::{
        ManifestBundle, detect_system_hardware, query_disk_space, recommend_device,
    };
    fs::create_dir_all(root)?;
    let hw = detect_system_hardware();
    let space = query_disk_space(root)?;
    let gpu = hw
        .gpus
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![format!(
        "{} · CPU × {} · {} · {:.1} GiB {}",
        hw.cpu.arch,
        hw.cpu.logical_cores,
        if gpu.is_empty() { "CPU" } else { &gpu },
        space.available_bytes as f64 / 1073741824.,
        crate::i18n::text(language, "free", "trống")
    )];
    let available = super::model_install::engines();
    for (id, spec) in ManifestBundle::builtin().engines {
        let device = recommend_device(&spec, &hw).recommended;
        let plan = spec.plan(device)?;
        let size = plan.estimated_bytes();
        let mb = if size == 0 {
            "—".into()
        } else {
            format!("{:.1} MiB", size as f64 / 1048576.)
        };
        let status = if available.iter().any(|v| v == id.as_str()) {
            crate::i18n::text(language, "Detected", "Đã tìm thấy")
        } else {
            crate::i18n::text(language, "Missing", "Chưa có")
        };
        lines.push(format!("{id} · {device} · {mb} · {status}"));
    }
    Ok(Outcome::Hardware(lines.join("\n")))
}

pub fn import(
    root: &Path,
    source: &Path,
    from: &str,
    to: &str,
    control: &reader_importer::ImportControl<'_>,
) -> Result<std::path::PathBuf> {
    let library = root.join("Books");
    fs::create_dir_all(&library)?;
    let stage = tempfile::tempdir_in(root)?;
    let project = reader_importer::import_book_controlled(
        source,
        stage.path(),
        reader_importer::ImportOptions {
            source_language: Some(from),
            target_language: to,
            title: None,
            project_dir_name: None,
        },
        control,
    )?;
    let db = rusqlite::Connection::open(project.join("project.db"))?;
    db.execute(
        "INSERT INTO settings(name,value) VALUES('native_workspace','import-v1')",
        [],
    )?;
    db.close().map_err(|(_, e)| e)?;
    let dest = library.join(project.file_name().context("Missing project name")?);
    ensure!(!dest.try_exists()?, "Destination exists");
    (control.checkpoint)(0, 0)?;
    fs::rename(project, &dest)?;
    Ok(dest)
}

pub fn versions(
    workspace: &Path,
    book: &Book,
    demo: bool,
) -> Result<reader_versions::DemoVersions> {
    let root = book.project_root()?;
    if demo {
        reader_versions::DemoVersions::open(root.parent().context("Missing demo library")?)
    } else {
        reader_versions::DemoVersions::open_native(
            &book
                .managed_workspace(workspace)
                .context("Read-only project")?,
            root,
            book.native_id(workspace).context("Read-only project")?,
        )
    }
}

#[cfg(all(test, windows))]
pub fn append_source(
    project: &reader_versions::DemoVersions,
    run: i64,
    path: &Path,
    language: Option<&str>,
) -> Result<Outcome> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    // Keep the same bytes under a Windows read lease from parsing through publication.
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.file_attributes() & 0x400 == 0,
        "Invalid volume file"
    );
    let guard = fs::File::options().read(true).share_mode(1).open(path)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(
        reader_versions::BOOK_EXTENSIONS.contains(&ext.as_str()),
        "Unsupported volume"
    );
    let limit = if matches!(ext.as_str(), "epub" | "pdf") {
        256
    } else {
        32
    };
    ensure!(
        guard.metadata()?.len() <= limit * 1024 * 1024,
        "Volume exceeds {limit} MiB"
    );
    let parsed = reader_importer::parse_book(path)?;
    let chapters: Vec<_> = parsed
        .chapters
        .into_iter()
        .map(|row| reader_versions::DraftChapter {
            title: row.title,
            text: row.text,
            included: row.included,
        })
        .collect();
    project.append_book_with_options(
        run,
        path,
        &chapters,
        reader_versions::BookAppendOptions {
            title: parsed.title.as_deref().filter(|s| !s.trim().is_empty()),
            language: language.or(parsed.source_language.as_deref()),
            language_from_metadata: language.is_none() && ext == "epub",
        },
    )?;
    Ok(Outcome::Changed)
}

#[cfg(test)]
pub fn append_txt(
    project: &reader_versions::DemoVersions,
    run: i64,
    path: &Path,
) -> Result<Outcome> {
    ensure!(
        path.metadata()?.len() <= 16 * 1024 * 1024,
        "TXT exceeds 16 MiB"
    );
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid filename")?;
    let text = fs::read_to_string(path)?;
    let chapters: Vec<_> = reader_importer::split_txt(&text)?
        .into_iter()
        .map(|row| reader_versions::DraftChapter {
            title: row.title,
            text: row.text,
            included: row.included,
        })
        .collect();
    project.append_volume(run, name, &text, &chapters)?;
    Ok(Outcome::Changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_cast_keeps_database_order_locks_and_byte_limit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let copy = root.join("Migrations/000000000000000000000001");
        let books = copy.join("Books");
        let project = books.join("Test");
        fs::create_dir_all(&project)?;
        fs::write(
            copy.join("migration.json"),
            r#"{"schema":1,"library":"000000000000000000000001"}"#,
        )?;
        let path = project.join("project.db");
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(include_str!("../../importer/src/project-v12.sql"))?;
        db.execute_batch(
            "INSERT INTO settings VALUES ('native_workspace','web-copy-v1'),('novel_id','test');
             INSERT INTO characters(id,name,public_id) VALUES (1,'  Bình  ','a'),(2,'An','b');
             INSERT INTO voices VALUES ('e','original','character:2','','two',0),
                ('e','original','narrator','','reader',0),('e','original','character:1','','id=one',1);",
        )?;
        drop(db);
        let book = reader_storage::library(&books)?.books.remove(0);
        assert_eq!(web_cast(root, &book, 0, "missing")?, None);
        let load = || web_cast(root, &book, 0, "e");
        let cast = load()?.unwrap();
        assert_eq!(cast.voice, "reader");
        assert!(cast.locked);
        assert_eq!(cast.speakers, "Bình = id=one\nAn = two");

        let padding = "x".repeat(1024 * 1024 - cast.speakers.len() - 1);
        let extend = |suffix: &str| {
            rusqlite::Connection::open(&path)?.execute(
                "UPDATE voices SET voice=voice||? WHERE role='character:2'",
                [suffix],
            )
        };
        extend(&padding)?;
        assert_eq!(load()?.unwrap().speakers.len(), 1024 * 1024 - 1);
        extend("x")?;
        assert_eq!(load().unwrap_err().to_string(), "Invalid cast size");
        Ok(())
    }

    #[test]
    fn save_cast_preserves_json_bytes_and_rejects_exact_size_limit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let path = root.join("source.txt");
        fs::write(&path, "A bright afternoon.")?;
        let library = root.join("Books");
        reader_importer::import_book(&path, &library, "en", "vi")?;
        let book = reader_storage::library(&library)?.books.remove(0);
        let value = Casting {
            voice: "Tom".into(),
            speakers: (0..1024)
                .map(|i| format!("Bình {i:04} = voice-{i:04}"))
                .collect::<Vec<_>>()
                .join("\n"),
            locked: false,
        };
        let file = root.join("casting").join(cast_name(&book, 0, "espeak")?);
        let bytes = serde_json::to_vec(&value)?;
        save_cast(root, &book, 0, "espeak", &value, None, false)?;
        assert_eq!(fs::read(&file)?, bytes);

        let mut large = value.clone();
        large
            .speakers
            .push_str(&"x".repeat(1024 * 1024 - bytes.len()));
        assert_eq!(serde_json::to_vec(&large)?.len(), 1024 * 1024);
        let error = save_cast(root, &book, 0, "espeak", &large, Some(&value), false).unwrap_err();
        assert_eq!(error.to_string(), "Invalid cast size");
        assert_eq!(fs::read(file)?, bytes);
        Ok(())
    }

    #[test]
    fn cast_is_scoped_and_unlock_does_not_replace_saved_roles() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let path = root.join("source.txt");
        fs::write(&path, "A bright afternoon.")?;
        let library = root.join("Books");
        reader_importer::import_book(&path, &library, "en", "vi")?;
        let book = reader_storage::library(&library)?.books.remove(0);
        let mut value = Casting {
            voice: "Tom".into(),
            speakers: "Nora = Alice".into(),
            locked: true,
        };
        save_cast(root, &book, 0, "espeak", &value, None, false)?;
        let initial = value.clone();
        assert_eq!(load_cast(root, &book, 0, "espeak")?, value);
        assert!(load_cast(root, &book, 0, "vieneu").is_err());
        value.locked = false;
        value.voice = "Joe".into();
        assert!(save_cast(root, &book, 0, "espeak", &value, Some(&initial), true).is_err());
        value.voice = "Tom".into();
        save_cast(root, &book, 0, "espeak", &value, Some(&initial), true)?;
        let mut stale = value.clone();
        stale.speakers = "Oliver = Bob".into();
        for expected in [None, Some(&initial)] {
            assert!(save_cast(root, &book, 0, "espeak", &stale, expected, false).is_err());
        }
        assert_eq!(load_cast(root, &book, 0, "espeak")?, value);
        assert!(matches!(hardware(root,"en")?, Outcome::Hardware(s) if s.contains("omnivoice")));
        Ok(())
    }
}
