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
    let mut files = Vec::new();
    for item in fs::read_dir(folder)? {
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
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.is_symlink() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & (0x400 | 0x02 | 0x04) != 0 {
                continue;
            }
        }
        files.push(path);
        ensure!(
            files.len() <= 1000,
            "Select up to 1000 files / Chọn tối đa 1000 tệp"
        );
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
