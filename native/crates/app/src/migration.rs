//! The library picker remembers only verified Native library IDs, never arbitrary paths.
use super::{
    jobs::{ContextJob, Outcome},
    *,
};
use anyhow::{Context, ensure};
use reader_recovery::Adoption;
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
    let info: serde_json::Value = serde_json::from_reader(fs::File::open(report)?)?;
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
            "Choose a migrated library"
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

pub fn summary(plan: &Adoption, en: bool) -> SharedString {
    let size = |bytes: u64| format!("{:.1} MiB", bytes as f64 / 1048576.0);
    let free = plan.free.map_or_else(|| "—".into(), size);
    let (count, files, space, required) = (
        plan.count(),
        plan.files,
        size(plan.bytes),
        size(plan.required),
    );
    let path = plan.source().display();
    if en {format!("{path}\n{count} books · {files} files · {space}\nEstimated space needed {required} · Available {free}")}else{format!("{path}\n{count} sách · {files} tệp · {space}\nCần khoảng {required} · Còn trống {free}")}.into()
}

pub fn copy(ctx: &ContextJob, plan: Adoption) -> Result<Outcome> {
    let _lease = voices::lease(&ctx.workspace, true)?;
    let count = plan.count();
    let mut checked = 0usize;
    let mut warnings = 0usize;
    let books = plan.publish(
        |path| {
            let library = library(path)?;
            ensure!(
                library.unavailable.is_empty() && library.books.len() == count,
                "Not all books could be reopened"
            );
            for book in &library.books {
                ensure!(book.migrated(), "Missing migration marker");
                for chapter in &book.chapters {
                    for lang in &book.languages {
                        ctx.control.checkpoint()?;
                        let (_, audio) = book.read_parts(chapter.id, lang)?;
                        if audio
                            .verify(|| ctx.control.cancel.load(Ordering::Acquire))
                            .is_err()
                        {
                            warnings += 1;
                        }
                    }
                }
            }
            Ok(())
        },
        |step| {
            ctx.control.checkpoint()?;
            let (p, en, vi) = match step {
                "backup" => (
                    0.05,
                    "Backing up the closed library",
                    "Sao lưu thư viện đã đóng",
                ),
                "restore" => (0.35, "Restoring a separate copy", "Khôi phục bản sao riêng"),
                "validate" => {
                    checked += 1;
                    (
                        0.55 + 0.35 * checked as f32 / count as f32,
                        "Checking versions and audio",
                        "Kiểm tra phiên bản và audio",
                    )
                }
                _ => (
                    0.98,
                    "Saving the verified library",
                    "Lưu thư viện đã xác minh",
                ),
            };
            ctx.progress(p, if ctx.en { en } else { vi }.into());
            Ok(())
        },
    )?;
    Ok(Outcome::Migrated(books, warnings))
}
