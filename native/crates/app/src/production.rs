//! A queue entry owns a stable edition, a render recipe and its reserved output.
use crate::{
    Book, Studio,
    jobs::{self, ContextJob, Render},
    local,
    queue::*,
    quick,
    studio::LANGUAGES,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Recipe {
    pub folder: PathBuf,
    pub language: String,
    pub voice: String,
    pub engine: String,
    pub format: i32,
    pub split: bool,
    pub stereo: bool,
    pub cuda: bool,
    pub cover: bool,
    pub markup: bool,
    pub speed: f32,
    pub bitrate: u32,
    pub pause_ms: u32,
    pub intro: bool,
    pub preface: bool,
    pub notes: bool,
    pub roles: BTreeMap<String, String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Plan {
    pub recipe: Recipe,
    pub project: PathBuf,
    pub revision: String,
    pub edition: String,
    pub destination: PathBuf,
    pub force: Option<usize>,
}

impl Recipe {
    pub fn capture(ui: &Studio) -> Result<Self> {
        let o = quick::options(ui)?;
        let folder = PathBuf::from(ui.get_quick_destination().as_str());
        ensure!(folder.is_absolute(), "Choose an output folder");
        let lang = *LANGUAGES
            .get(ui.get_source_index() as usize)
            .context("Unknown source language")?;
        let speed = *crate::preferences::SPEEDS
            .get(ui.get_audio_speed() as usize)
            .context("Invalid speed")?;
        let pause_ms = *crate::preferences::PARAGRAPH_PAUSES_MS
            .get(ui.get_audio_pause() as usize)
            .context("Invalid pause")?;
        let cuda = crate::model_install::choose_cuda(&o.engine, ui.get_prefs_device_mode());
        Ok(Self {
            folder,
            language: lang.into(),
            voice: o.voice,
            engine: o.engine,
            format: o.format,
            split: ui.get_quick_format() == 2,
            stereo: o.stereo,
            markup: o.markup,
            cover: ui.get_use_cover(),
            cuda,
            speed,
            bitrate: crate::preferences::bitrate_from_index(ui.get_prefs_bitrate_index()),
            pause_ms,
            intro: ui.get_include_intro(),
            preface: ui.get_include_preface(),
            notes: ui.get_include_author_notes(),
            roles: BTreeMap::new(),
        })
    }
    /// An individual import already has an editable language in the UI. In a
    /// folder, an EPUB's own language takes precedence over the batch default.
    pub(super) fn for_source(&self, path: &Path, batch: bool) -> Result<Self> {
        let mut recipe = self.clone();
        if batch
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
            && let Some(tag) = reader_importer::parse_epub(path)?.source_language
        {
            let code = tag.trim().split(['-', '_']).next().unwrap_or_default();
            if !code.is_empty() && !code.eq_ignore_ascii_case(&recipe.language) {
                let supported = LANGUAGES
                    .iter()
                    .find(|c| c.eq_ignore_ascii_case(code))
                    .context("Unsupported book language")?;
                recipe.language = (*supported).to_owned();
                recipe.voice.clear();
            }
        }
        Ok(recipe)
    }

    fn include(&self, title: &str) -> bool {
        match title.trim().to_lowercase().as_str() {
            "copyright"
            | "bản quyền"
            | "trang bản quyền"
            | "mục lục"
            | "table of contents"
            | "cover"
            | "bìa sách" => false,
            "lời tựa" | "preface" | "ngoại truyện" => self.preface,
            "introduction" | "lời giới thiệu" => self.intro,
            "author's note" | "author’s notes" | "ghi chú tác giả" => self.notes,
            _ => true,
        }
    }
}

pub fn file_stem(s: &str) -> String {
    let name: String = s
        .chars()
        .take(90)
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim_matches([' ', '.']);
    let device = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if name.is_empty() {
        return "Noveloud".into();
    }
    if matches!(
        device.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) || ["LPT", "COM"].iter().any(|prefix| {
        device
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.chars().count() == 1 && "0123456789¹²³".contains(tail))
    }) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

pub fn output_folder(base: &Path, title: &str) -> Result<PathBuf> {
    fs::create_dir_all(base)?;
    let base = base.canonicalize()?;
    let child = base.join(file_stem(title));
    match fs::create_dir(&child) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = fs::symlink_metadata(&child)?;
    ensure!(
        meta.is_dir() && !meta.is_symlink() && child.canonicalize()?.parent() == Some(&base),
        "Unsafe output directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Linked output directory"
        );
    }
    Ok(child)
}

pub fn next_path(folder: &Path, title: &str, ext: &str, reserved: &[PathBuf]) -> Result<PathBuf> {
    let stem = file_stem(title);
    for n in 1..=10000 {
        let mut name = stem.clone();
        if n > 1 {
            name.push_str(&format!(" ({n})"));
        }
        if !ext.is_empty() {
            name.push('.');
            name.push_str(ext)
        }
        let path = folder.join(name);
        if !path.try_exists()? && !reserved.contains(&path) {
            return Ok(path);
        }
    }
    bail!("Too many output versions")
}

pub fn open_project(project: &Path) -> Result<Book> {
    let root = project.parent().context("Invalid library")?;
    crate::library(root)?
        .books
        .into_iter()
        .find(|b| b.belongs_to(project))
        .context("Project unavailable")
}
impl Plan {
    pub fn build(
        recipe: Recipe,
        book: &Book,
        edition: &str,
        force: Option<usize>,
        reserved: &[PathBuf],
    ) -> Result<Self> {
        let folder = output_folder(&recipe.folder, &book.title)?;
        let destination = if recipe.split {
            next_path(&folder, "MP3", "", reserved)?
        } else {
            next_path(
                &folder,
                &book.title,
                jobs::extension(recipe.format)?,
                reserved,
            )?
        };
        Ok(Self {
            recipe,
            project: book.project_root()?.to_owned(),
            revision: book.revision_digest()?,
            edition: edition.into(),
            destination,
            force,
        })
    }
    pub fn job(&self, title: &str) -> Result<NewJob> {
        let mut entry = NewJob::new("audio", JobLane::Audio, title, serde_json::to_string(self)?);
        entry.project_id = self.project.display().to_string();
        entry.edition_id = self.edition.clone();
        entry.subtitle = self.recipe.engine.clone();
        entry.dedupe_key = Some(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                &self.project,
                &self.revision,
                &self.recipe,
                &self.edition,
                self.force
            ))?)
        ));
        Ok(entry)
    }
    pub fn task(&self) -> Result<Render> {
        let mut book = open_project(&self.project)?;
        ensure!(
            book.revision_digest()? == self.revision,
            "Project changed. Create a new task."
        );
        let opt = &self.recipe;
        book.chapters.retain(|c| opt.include(&c.title));
        ensure!(!book.chapters.is_empty(), "No selected chapters");
        let edition = book
            .languages
            .iter()
            .position(|lang| lang == &self.edition)
            .context("Edition unavailable")?;
        Ok(Render {
            book: Arc::new(book),
            chapter: 0,
            edition,
            scope: 2,
            format: opt.format,
            stereo: opt.stereo,
            markup: opt.markup,
            reuse: false,
            preview: false,
            preview_row: None,
            engine: opt.engine.clone(),
            cuda: opt.cuda,
            voice: opt.voice.clone(),
            roles: opt.roles.clone(),
            pause_ms: opt.pause_ms,
            cover: opt.cover,
            destination: self.destination.clone(),
        })
    }
    pub fn run(&self, ctx: &ContextJob) -> Result<PathBuf> {
        let r = &self.recipe;
        let mut task = self.task()?;
        let folder = output_folder(&r.folder, &task.book.title)?;
        ensure!(
            self.destination.parent() == Some(folder.as_path())
                && !self.destination.try_exists()?,
            "Output already exists or folder changed"
        );
        if r.split {
            let stage = tempfile::tempdir_in(folder)?;
            task.scope = 0;
            for (i, c) in task.book.chapters.iter().enumerate() {
                ctx.control.checkpoint()?;
                task.chapter = i;
                task.destination =
                    stage
                        .path()
                        .join(format!("{:03} - {}.mp3", i + 1, file_stem(&c.title)));
                task.run_configured(
                    ctx,
                    r.speed,
                    r.bitrate,
                    self.force.filter(|n| *n == i).map(|_| 0),
                )?;
            }
            ensure!(!self.destination.try_exists()?, "Folder already exists");
            fs::rename(stage.path(), &self.destination)?;
        } else {
            task.run_configured(ctx, r.speed, r.bitrate, self.force)?;
        }
        Ok(self.destination.clone())
    }
}

pub struct Batch {
    pub sources: Vec<PathBuf>,
    pub project: Option<(PathBuf, String)>,
    pub recipe: Recipe,
    pub ocr: bool,
}
impl Batch {
    pub fn enqueue(self, ctx: &ContextJob, queue: &Queue) -> Result<Vec<String>> {
        let mut reserved = queue
            .snapshot()?
            .jobs
            .into_iter()
            .filter(|j| !j.state.is_terminal())
            .filter_map(|j| {
                serde_json::from_str::<Plan>(&j.payload_json)
                    .ok()
                    .map(|p| p.destination)
            })
            .collect::<Vec<_>>();
        let mut failures = Vec::new();
        let mut count = 0;
        let mut add = |project: &Path, edition: &str, recipe: Recipe| -> Result<()> {
            let book = open_project(project)?;
            let plan = Plan::build(recipe, &book, edition, None, &reserved)?;
            queue.enqueue(plan.job(&book.title)?)?;
            reserved.push(plan.destination);
            count += 1;
            Ok(())
        };
        if let Some((project, edition)) = &self.project {
            add(project, edition, self.recipe)?;
        } else {
            for path in &self.sources {
                ctx.control.checkpoint()?;
                let control = reader_importer::ImportControl {
                    ocr_pdf: self.ocr,
                    checkpoint: &|_, _| ctx.control.checkpoint(),
                };
                if let Err(e) = self
                    .recipe
                    .for_source(path, self.sources.len() > 1)
                    .and_then(|recipe| {
                        let lang = &recipe.language;
                        let p = local::import(&ctx.workspace, path, lang, lang, &control)?;
                        add(&p, "original", recipe)
                    })
                {
                    failures.push(format!(
                        "{} · {e}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
            }
        }
        ensure!(
            count > 0,
            "{}",
            failures.first().map_or("No books selected", String::as_str)
        );
        Ok(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outputs_never_replace_existing_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = output_folder(tmp.path(), "../CON")?;
        assert_eq!(folder.parent(), Some(tmp.path().canonicalize()?.as_path()));
        assert_eq!(file_stem("NUL.txt"), "_NUL.txt");
        let a = next_path(&folder, "Sách", "m4b", &[])?;
        fs::write(&a, b"original")?;
        let b = next_path(&folder, "Sách", "m4b", &[])?;
        assert_ne!(a, b);
        assert_ne!(
            next_path(&folder, "Sách", "m4b", std::slice::from_ref(&b))?,
            b
        );
        assert_eq!(fs::read(a)?, b"original");
        Ok(())
    }
}
