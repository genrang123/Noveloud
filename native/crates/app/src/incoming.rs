//! The local import queue and one-off conversions never enter the AI workflow.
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

pub struct Audio {
    pub destination: PathBuf,
    pub format: i32,
    pub stereo: bool,
    pub engine: String,
    pub voice: String,
    pub markup: bool,
}

#[derive(Default)]
pub struct Report {
    pub first: Option<PathBuf>,
    pub folder: Option<PathBuf>,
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
            if ctx.en {
                "Output already exists"
            } else {
                "Tệp xuất đã tồn tại"
            }
        );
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
        let task = Render {
            book: Arc::new(book),
            chapter: 0,
            edition,
            scope: 2,
            format: self.format,
            stereo: self.stereo,
            markup: self.markup,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: self.engine.clone(),
            cuda: false,
            voice: self.voice.clone(),
            roles: Default::default(),
            pause_ms: 0,
            cover: true,
            destination: destination.clone(),
        };
        task.run_unindexed(ctx, position)?;
        Ok(destination)
    }
}

pub fn run(
    ctx: &ContextJob,
    mut files: Vec<PathBuf>,
    text: Option<String>,
    from: &str,
    to: &str,
    audio: Option<Audio>,
    ocr_pdf: bool,
) -> Result<Report> {
    ensure!(
        files.is_empty() == text.is_some(),
        "Choose files or enter text"
    );
    fs::create_dir_all(&ctx.workspace)?;
    let scratch = tempfile::tempdir_in(&ctx.workspace)?;
    let mut report = Report {
        pasted: text.is_some(),
        ..Default::default()
    };
    if let Some(value) = text {
        ensure!(
            !value.trim().is_empty() && value.len() <= 1_048_576 && !value.contains('\0'),
            "{}",
            if ctx.en {
                "Enter text up to 1 MiB"
            } else {
                "Nhập văn bản tối đa 1 MiB"
            }
        );
        let path = scratch.path().join(if ctx.en {
            "Pasted text.txt"
        } else {
            "Văn bản đã dán.txt"
        });
        fs::write(&path, value)?;
        files.push(path);
    }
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
