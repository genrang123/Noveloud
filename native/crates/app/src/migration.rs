//! The library picker remembers only verified Native library IDs, never arbitrary paths.
use super::*;
use anyhow::{Context, ensure};
use std::{fs, io::Write, path::Path};

const START: &str = "startup-library.txt";

fn library_path(root: &Path, id: &str) -> Result<(PathBuf, String)> {
    ensure!(
        id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid library ID"
    );
    let base = root.join("Migrations").join(id);
    let books = base.join("Books");
    let report = base.join("migration.json");
    for p in [root.join("Migrations"), base, books.clone(), report.clone()] {
        let m = p.symlink_metadata()?;
        ensure!(!m.is_symlink(), "Linked library directory");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(m.file_attributes() & 0x400 == 0, "Linked library directory");
        }
    }
    ensure!(
        books.is_dir() && report.metadata()?.len() < 4 * 1024 * 1024,
        "Invalid migration"
    );
    let file = fs::File::open(report)?;
    let info: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(file))?;
    ensure!(
        info["schema"] == 1 && info["library"] == id,
        "Library identity changed"
    );
    let titles = info["projects"]
        .as_array()
        .context("Missing project list")?;
    let title = titles
        .first()
        .and_then(|s| s.as_str())
        .context("Empty library")?;
    Ok((
        books,
        format!("{} · {} · {}", &id[..6], titles.len(), title),
    ))
}

pub fn startup(root: &Path) -> Result<Option<PathBuf>> {
    if !root.join(START).try_exists()? {
        return Ok(None);
    }
    let id = fs::read_to_string(root.join(START))?;
    if id == "Books" {
        return Ok(Some(root.join("Books")));
    }
    Ok(Some(library_path(root, &id)?.0))
}

pub fn refresh(ui: &Studio, root: &Path) -> Vec<String> {
    let mut items = Vec::new();
    if let Ok(dirs) = fs::read_dir(root.join("Migrations")) {
        for entry in dirs.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Ok((_, label)) = library_path(root, &id) {
                items.push((id, label));
            }
        }
    }
    items.sort();
    let (ids, labels): (Vec<_>, Vec<SharedString>) =
        items.into_iter().map(|(id, s)| (id, s.into())).unzip();
    ui.set_migration_libraries(model(labels));
    ui.set_migration_index(0);
    ids
}

pub fn remember(root: &Path, folder: &Path) -> Result<()> {
    let id = if folder == root.join("Books") {
        "Books"
    } else {
        let id = folder
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .context("Invalid library")?;
        ensure!(
            library_path(root, id)?.0 == folder,
            "Choose a saved library"
        );
        id
    };
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(id.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(root.join(START))?;
    Ok(())
}

pub fn reopen(root: &Path, ids: &[String], index: i32) -> Result<PathBuf> {
    let id = ids
        .get(usize::try_from(index)?)
        .context("Select a library")?;
    Ok(library_path(root, id)?.0)
}

#[test]
fn library_path_rechecks_the_entire_report() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let id = "0123456789abcdef01234567";
    let base = root.join("Migrations").join(id);
    let books = base.join("Books");
    fs::create_dir_all(&books)?;
    let path = base.join("migration.json");
    let mut report = serde_json::to_vec(&serde_json::json!({
        "schema": 1, "library": id, "projects": ["Biển", "雪".repeat(4096)]
    }))?;
    fs::write(&path, &report)?;
    assert_eq!(library_path(root, id)?, (books, "012345 · 2 · Biển".into()));

    report.push(b'!');
    fs::write(&path, &report)?;
    assert!(
        library_path(root, id)
            .unwrap_err()
            .is::<serde_json::Error>()
    );
    report.pop();
    report.resize(4 * 1024 * 1024, b' ');
    fs::write(path, report)?;
    assert_eq!(
        library_path(root, id).unwrap_err().to_string(),
        "Invalid migration"
    );
    Ok(())
}
