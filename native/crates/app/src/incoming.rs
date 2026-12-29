//! The local import queue and one-off conversions never enter the AI workflow.
use super::studio::LANGUAGES;
use super::{
    jobs::{self, ContextJob, Render},
    local,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn sources(folder: &Path, ctx: &ContextJob) -> Result<Vec<PathBuf>> {
    collect_sources(fs::read_dir(folder)?, ctx)
}

fn collect_sources(
    entries: impl Iterator<Item = std::io::Result<fs::DirEntry>>,
    ctx: &ContextJob,
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for item in entries {
        ctx.control.checkpoint()?;
        let entry = item?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name.starts_with("~$") {
            continue;
        }
        let path = entry.path();
        let Some(ext) = path.extension() else {
            continue;
        };
        if !reader_importer::BOOK_EXTENSIONS
            .iter()
            .chain(reader_importer::IMAGE_EXTENSIONS)
            .chain(reader_importer::ARCHIVE_EXTENSIONS)
            .any(|e| ext.eq_ignore_ascii_case(e))
        {
            continue;
        }
        // Windows already returned non-following metadata with the directory entry.
        #[cfg(windows)]
        let meta = entry.metadata()?;
        #[cfg(not(windows))]
        let meta = fs::symlink_metadata(&path)?;
        if !is_source_file(&meta) {
            continue;
        }
        files.push(path);
        ensure!(
            files.len() <= 1000,
            "Select up to 1000 files / Chọn tối đa 1000 tệp"
        );
    }
    // Selection::inspect may read a single book before import rechecks the source.
    #[cfg(windows)]
    if let [only] = files.as_slice()
        && !is_source_file(&fs::symlink_metadata(only)?)
    {
        files.clear();
    }
    ensure!(
        !files.is_empty(),
        "No supported files in folder / Không có tệp phù hợp trong thư mục"
    );
    files.sort_by(|a, b| {
        reader_importer::reading_order(
            &a.file_name().unwrap().to_string_lossy(),
            &b.file_name().unwrap().to_string_lossy(),
        )
    });
    Ok(files)
}

fn is_source_file(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Skip reparse points, hidden files and system files.
        if meta.file_attributes() & (0x400 | 0x02 | 0x04) != 0 {
            return false;
        }
    }
    meta.is_file() && !meta.is_symlink()
}

pub struct Selection {
    pub files: Vec<PathBuf>,
    pub title: String,
    pub chapters: usize,
    pub author: String,
    pub characters: usize,
    pub cover: Option<image::RgbImage>,
    pub duplicate: Option<PathBuf>,
    pub language: Option<usize>,
}

impl Selection {
    pub fn inspect(files: Vec<PathBuf>, ctx: &ContextJob) -> Result<Self> {
        let mut result = Self {
            files,
            title: String::new(),
            chapters: 0,
            characters: 0,
            author: String::new(),
            cover: None,
            duplicate: None,
            language: None,
        };
        if let [path] = result.files.as_slice()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
        {
            ctx.control.checkpoint()?;
            let message = ctx.local(
                "Không mở được EPUB. Hãy tải lại sách hoặc chọn tệp khác.",
                "This EPUB could not be opened. Try downloading it again or choose another file.",
            );
            let parsed =
                reader_importer::parse_epub(path).map_err(|_| anyhow::anyhow!("{message}"))?;
            result.author = parsed.author.unwrap_or_default();
            result.characters = parsed
                .chapters
                .iter()
                .filter(|c| c.included)
                .map(|c| c.text.chars().count())
                .sum();
            result.cover = parsed
                .cover
                .and_then(|c| super::shelf::thumbnail_bytes(&c.bytes));
            result.title = parsed
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
            result.chapters = parsed
                .chapters
                .iter()
                .filter(|c| c.included && !c.text.trim().is_empty())
                .count();
            ensure!(result.chapters > 0, "{message}");
            result.language = parsed.source_language.as_deref().and_then(|tag| {
                let primary = tag.trim().split(['-', '_']).next()?;
                LANGUAGES
                    .iter()
                    .position(|code| code.eq_ignore_ascii_case(primary))
            });
        }
        if let [path] = result.files.as_slice() {
            if result.title.is_empty() {
                result.title = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
            }
            let library = ctx.workspace.join("Books");
            if library.is_dir() {
                result.duplicate = reader_storage::projects::duplicate(&library, path)?;
            }
        }
        Ok(result)
    }
}

pub struct Audio {
    pub destination: PathBuf,
    pub format: i32,
    pub stereo: bool,
    pub engine: String,
    pub cuda: bool,
    pub voice: String,
    pub markup: bool,
}

#[derive(Default)]
pub struct Report {
    pub first: Option<PathBuf>,
    pub folder: Option<PathBuf>,
    pub saved: Option<PathBuf>,
    pub completed: usize,
    pub remaining: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub cancelled: bool,
    pub pasted: bool,
}

impl Audio {
    fn convert(
        &self,
        source: &Path,
        position: (usize, usize),
        language: &str,
        ctx: &ContextJob,
        control: &reader_importer::ImportControl<'_>,
    ) -> Result<PathBuf> {
        let ext = jobs::extension(self.format)?;
        ensure!(ext != "txt", "Select an audio format");
        let destination = if position.1 > 1 {
            self.destination
                .join(source.file_name().context("Missing filename")?)
                .with_extension(ext)
        } else {
            self.destination.clone()
        };
        ensure!(
            !destination.try_exists()?,
            "{}",
            ctx.local("Tệp xuất đã tồn tại", "Output already exists")
        );
        self.render(
            source,
            language,
            ctx,
            control,
            Some((&destination, position)),
            None,
        )?;
        Ok(destination)
    }

    fn render(
        &self,
        source: &Path,
        language: &str,
        ctx: &ContextJob,
        control: &reader_importer::ImportControl<'_>,
        output: Option<(&Path, (usize, usize))>,
        first_id: Option<i64>,
    ) -> Result<jobs::Outcome> {
        let scratch = tempfile::tempdir_in(&ctx.workspace)?;
        reader_importer::import_book_controlled(
            source,
            scratch.path(),
            reader_importer::ImportOptions {
                source_language: Some(language),
                target_language: language,
                title: None,
                project_dir_name: None,
            },
            control,
        )?;
        let book = reader_storage::library(scratch.path())?
            .books
            .into_iter()
            .next()
            .context("No readable book")?;
        let edition = book
            .languages
            .iter()
            .position(|l| l == "original" || l == language)
            .context("Original edition missing")?;
        let chapter = match first_id {
            Some(id) => book
                .chapters
                .iter()
                .position(|c| c.id == id)
                .context("Chapter selection changed")?,
            None => 0,
        };
        let task = Render {
            book: Arc::new(book),
            chapter,
            edition,
            scope: if output.is_some() { 2 } else { 0 },
            format: if output.is_some() { self.format } else { 0 },
            stereo: self.stereo,
            markup: self.markup,
            reuse: false,
            preview: output.is_none(),
            preview_row: None,
            engine: self.engine.clone(),
            cuda: self.cuda,
            voice: self.voice.clone(),
            roles: Default::default(),
            pause_ms: 0,
            cover: true,
            destination: output.map(|(path, _)| path.to_owned()).unwrap_or_default(),
        };
        match output {
            Some((_, position)) => task.run_unindexed(ctx, position),
            None => task.run(ctx),
        }
    }
}

pub fn preview(
    ctx: &ContextJob,
    files: Vec<PathBuf>,
    text: Option<String>,
    language: &str,
    audio: Audio,
    ocr_pdf: bool,
    selection: Option<(String, Vec<i64>)>,
) -> Result<jobs::Outcome> {
    let (_scratch, files) = inputs(ctx, files, text)?;
    let control = reader_importer::ImportControl {
        ocr_pdf,
        checkpoint: &|_, _| ctx.control.checkpoint(),
    };
    let first_id = if let Some((hash, ids)) = selection {
        ensure!(
            crate::analysis::fingerprint(&files[0])? == hash,
            "Book changed. Select chapters again."
        );
        Some(*ids.first().context("No selected chapters")?)
    } else {
        None
    };
    audio.render(&files[0], language, ctx, &control, None, first_id)
}

fn inputs(
    ctx: &ContextJob,
    mut files: Vec<PathBuf>,
    text: Option<String>,
) -> Result<(tempfile::TempDir, Vec<PathBuf>)> {
    ensure!(
        files.is_empty() == text.is_some(),
        "Choose files or enter text"
    );
    fs::create_dir_all(&ctx.workspace)?;
    let scratch = tempfile::tempdir_in(&ctx.workspace)?;
    if let Some(value) = text {
        ensure!(
            !value.trim().is_empty() && value.len() <= 1_048_576 && !value.contains('\0'),
            "{}",
            ctx.local("Nhập văn bản tối đa 1 MiB", "Enter text up to 1 MiB")
        );
        let path = scratch.path().join(if ctx.language != "vi" {
            "Pasted text.txt"
        } else {
            "Văn bản đã dán.txt"
        });
        fs::write(&path, value)?;
        files.push(path);
    }
    Ok((scratch, files))
}

pub fn run(
    ctx: &ContextJob,
    files: Vec<PathBuf>,
    text: Option<String>,
    from: &str,
    to: &str,
    audio: Option<Audio>,
    ocr_pdf: bool,
) -> Result<Report> {
    let mut report = Report {
        pasted: text.is_some(),
        ..Default::default()
    };
    let (_scratch, files) = inputs(ctx, files, text)?;
    let total = files.len();
    for (i, path) in files.iter().enumerate() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ctx.progress(
            i as f32 / total as f32,
            format!("{} / {total}  ·  {name}", i + 1),
        );
        let control = reader_importer::ImportControl {
            ocr_pdf,
            checkpoint: &|page, pages| {
                ctx.control.checkpoint()?;
                if pages > 0 {
                    let ratio =
                        (page - 1) as f32 / pages as f32 * if audio.is_some() { 0.2 } else { 1. };
                    ctx.progress(
                        (i as f32 + ratio) / total as f32,
                        format!("{} / {total} · {name} · {page} / {pages}", i + 1),
                    );
                }
                Ok(())
            },
        };
        let result = ctx.control.checkpoint().and_then(|_| match &audio {
            Some(opts) => opts.convert(path, (i, total), from, ctx, &control),
            None => local::import(&ctx.workspace, path, from, to, &control),
        });
        match result {
            Ok(output) => {
                report.completed += 1;
                if audio.is_some() {
                    report.folder = output.parent().map(Path::to_owned);
                    if total == 1 {
                        report.saved = Some(output);
                    }
                } else {
                    report.first.get_or_insert(output);
                }
            }
            Err(_)
                if ctx
                    .control
                    .cancel
                    .load(std::sync::atomic::Ordering::Acquire) =>
            {
                report.cancelled = true;
                report.remaining.extend_from_slice(&files[i..]);
                break;
            }
            Err(error) => {
                report.errors.push(format!("{name} · {error}"));
                report.remaining.push(path.clone());
            }
        }
    }
    if report.pasted {
        report.remaining.clear();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, sync::atomic::Ordering};

    fn context(root: &Path) -> ContextJob {
        ContextJob {
            control: Arc::default(),
            tx: None,
            language: "en",
            workspace: root.to_owned(),
        }
    }

    #[test]
    fn folder_scan_limits_only_eligible_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let ctx = context(root);
        fs::create_dir(root.join("skip.txt"))?;
        fs::write(root.join("skip.txt/nested.txt"), "ignored")?;
        fs::write(root.join("~$draft.docx"), "ignored")?;
        for n in 1..=1000 {
            fs::File::create(root.join(format!("{n}.txt")))?;
        }
        let files = sources(root, &ctx)?;
        assert_eq!(files.len(), 1000);
        assert_eq!(files[999], root.join("1000.txt"));
        fs::File::create(root.join("1001.JPG"))?;
        let error = sources(root, &ctx).unwrap_err();
        assert!(error.to_string().contains("Select up to 1000 files"));
        Ok(())
    }

    #[test]
    fn folder_scan_aborts_on_late_error_or_cancellation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let ctx = context(root);
        fs::write(root.join("one.txt"), "one")?;
        fs::write(root.join("two.txt"), "two")?;
        let denied = Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let entries = fs::read_dir(root)?.chain(std::iter::once(denied));
        let error = collect_sources(entries, &ctx).unwrap_err();
        let kind = error.downcast::<io::Error>()?.kind();
        assert_eq!(kind, io::ErrorKind::PermissionDenied);

        let entries = fs::read_dir(root)?.enumerate().map(|(i, entry)| {
            if i == 1 {
                ctx.control.cancel.store(true, Ordering::Release);
            }
            entry
        });
        let error = collect_sources(entries, &ctx).unwrap_err();
        assert_eq!(error.to_string(), "Cancelled");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn folder_scan_skips_hidden_and_system_files() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for (name, attributes) in [("hidden.txt", 0x02), ("system.pdf", 0x04)] {
            fs::File::options()
                .create_new(true)
                .write(true)
                .attributes(attributes)
                .open(root.join(name))?;
        }
        fs::write(root.join("one.txt"), "one")?;
        fs::write(root.join("two.txt"), "two")?;
        assert_eq!(
            sources(root, &context(root))?,
            [root.join("one.txt"), root.join("two.txt")]
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn folder_scan_rechecks_single_source_after_enumeration() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let ctx = context(root);
        let path = root.join("only.epub");
        fs::write(&path, "book")?;
        let deleted = fs::read_dir(root)?.next().unwrap()?;
        let replaced = fs::read_dir(root)?.next().unwrap()?;
        fs::remove_file(&path)?;
        let error = collect_sources(std::iter::once(Ok(deleted)), &ctx).unwrap_err();
        assert_eq!(
            error.downcast::<io::Error>()?.kind(),
            io::ErrorKind::NotFound
        );
        fs::create_dir(&path)?;
        let error = collect_sources(std::iter::once(Ok(replaced)), &ctx).unwrap_err();
        assert!(error.to_string().contains("No supported files"));
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn folder_scan_skips_links_and_import_rejects_a_swapped_source() -> Result<()> {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file;

        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let ctx = context(root);
        let target = root.join("target.bin");
        fs::write(&target, "other book")?;
        let linked = symlink_file(&target, root.join("link.txt"));
        #[cfg(windows)]
        if matches!(&linked, Err(e) if e.raw_os_error() == Some(1314)) {
            eprintln!("Skipping link test because Windows denied symlink creation");
            return Ok(());
        }
        linked?;
        symlink_file(root.join("missing"), root.join("dangling.txt"))?;
        let books = [root.join("1.txt"), root.join("2.txt")];
        for path in &books {
            fs::write(path, "book")?;
        }
        let files = sources(root, &ctx)?;
        assert_eq!(files, books);

        fs::remove_file(&books[0])?;
        symlink_file(&target, &books[0])?;
        fs::remove_file(&books[1])?;
        let report = run(&ctx, files, None, "en", "vi", None, false)?;
        assert_eq!(report.completed, 0);
        assert_eq!(report.remaining, books);
        assert_eq!(report.errors.len(), 2);
        for error in report.errors {
            assert!(error.contains("Invalid source path"));
        }
        Ok(())
    }
}
