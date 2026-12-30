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
pub use reader_storage::open_project;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<crate::series::Link>,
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
    /// Original chapter IDs, in reading order. Older jobs use the title filters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapters: Option<Vec<i64>>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Plan {
    pub recipe: Recipe,
    pub project: PathBuf,
    pub revision: String,
    pub edition: String,
    pub destination: PathBuf,
    pub force: Option<usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preserved_voices: BTreeMap<usize, String>,
}

impl Recipe {
    pub fn capture(ui: &Studio) -> Result<Self> {
        let o = quick::options(ui)?;
        let selected = ui.get_quick_destination();
        let folder = if selected.trim().is_empty() {
            PathBuf::from(ui.get_prefs_output_dir().as_str())
        } else {
            PathBuf::from(selected.as_str())
        };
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
            cuda: o.cuda,
            speed,
            bitrate: crate::preferences::bitrate_from_index(ui.get_prefs_bitrate_index()),
            pause_ms,
            intro: ui.get_include_intro(),
            preface: ui.get_include_preface(),
            notes: ui.get_include_author_notes(),
            roles: BTreeMap::new(),
            chapters: None,
            series: None,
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

    pub fn select_chapters(&mut self, path: &Path, selections: &ChapterSelections) -> Result<()> {
        if let Some((expected, ids)) = selections.get(path) {
            let current = if path.is_dir() {
                open_project(path)?.revision_digest()?
            } else {
                crate::analysis::fingerprint(path)?
            };
            ensure!(&current == expected, "Book changed. Select chapters again.");
            ensure!(!ids.is_empty(), "Select at least one chapter");
            self.chapters = Some(ids.clone());
        }
        Ok(())
    }
    pub fn filter_book(&self, book: &mut Book) -> Result<()> {
        if let Some(ids) = &self.chapters {
            let selected = ids
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            book.chapters.retain(|c| selected.contains(&c.id));
            ensure!(
                book.chapters.iter().map(|c| c.id).eq(ids.iter().copied()),
                "Chapter selection changed"
            );
        } else {
            book.chapters
                .retain(|c| include_title(&c.title, self.preface, self.intro, self.notes));
        }
        ensure!(!book.chapters.is_empty(), "No selected chapters");
        Ok(())
    }
}

pub type ChapterSelections = BTreeMap<PathBuf, (String, Vec<i64>)>;

pub fn include_title(title: &str, preface: bool, intro: bool, notes: bool) -> bool {
    match title.trim().to_lowercase().as_str() {
        "copyright"
        | "bản quyền"
        | "trang bản quyền"
        | "mục lục"
        | "table of contents"
        | "cover"
        | "bìa sách" => false,
        "lời tựa" | "preface" | "ngoại truyện" => preface,
        "introduction" | "lời giới thiệu" => intro,
        "author's note" | "author’s notes" | "ghi chú tác giả" => notes,
        _ => true,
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
    // Usually the first name is free. Build an index only after repeated collisions
    // with queued destinations, keeping every filesystem check in the same order.
    let mut collisions = 0;
    let mut index = None;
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
        if path.try_exists()? {
            continue;
        }
        let taken = if reserved.len() < 32 || collisions < 3 {
            reserved.contains(&path)
        } else {
            index
                .get_or_insert_with(|| reserved.iter().collect::<std::collections::HashSet<_>>())
                .contains(&path)
        };
        if !taken {
            return Ok(path);
        }
        collisions += 1;
    }
    bail!("Too many output versions")
}

impl Plan {
    pub fn build(
        recipe: Recipe,
        book: &Book,
        edition: &str,
        force: Option<usize>,
        reserved: &[PathBuf],
    ) -> Result<Self> {
        let mut recipe = recipe;
        if recipe.engine == jobs::LEGACY_OMNI {
            recipe.engine = jobs::OMNI_LOCAL.into();
        }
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
            preserved_voices: Default::default(),
        })
    }
    pub fn job(&self, title: &str) -> Result<NewJob> {
        let mut entry = NewJob::new("audio", JobLane::Audio, title, serde_json::to_string(self)?);
        entry.project_id = self.project.display().to_string();
        entry.edition_id = self.edition.clone();
        entry.subtitle = self.recipe.engine.clone();
        entry.total_units = self
            .recipe
            .chapters
            .as_ref()
            .map_or(0, |ids| ids.len() as u32);
        entry.dedupe_key = Some(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                &self.project,
                &self.revision,
                &self.recipe,
                &self.edition,
                &self.preserved_voices,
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
        opt.filter_book(&mut book)?;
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
            engine: jobs::canonical_engine(&opt.engine).to_owned(),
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
        ctx.activity(jobs::AudioPhase::Rendering {
            api: r.engine.starts_with("tts:"),
            cuda: r.cuda,
        });
        if !self.preserved_voices.is_empty() {
            let _ = ctx
                .control
                .preserved_voices
                .set(self.preserved_voices.clone());
        }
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

/// Batch imports accept any kind carrying a Plan. Series handoff reserves audio jobs only.
pub(super) fn reserved_outputs(queue: &Queue, kind: Option<&str>) -> Result<Vec<PathBuf>> {
    Ok(queue
        .nonterminal_jobs()?
        .into_iter()
        .filter(|job| kind.is_none_or(|kind| job.kind == kind))
        .filter_map(|job| {
            serde_json::from_str::<Plan>(&job.payload_json)
                .ok()
                .map(|plan| plan.destination)
        })
        .collect())
}

pub struct Batch {
    pub selections: ChapterSelections,
    pub sources: Vec<PathBuf>,
    pub project: Option<(PathBuf, String)>,
    pub recipe: Recipe,
    pub ocr: bool,
}
impl Batch {
    pub fn enqueue(self, ctx: &ContextJob, queue: &Queue) -> Result<Vec<String>> {
        let mut reserved = reserved_outputs(queue, None)?;
        let mut failures = Vec::new();
        let mut count = 0;
        let mut add = |project: &Path, edition: &str, mut recipe: Recipe| -> Result<()> {
            if recipe.engine.starts_with("tts:") {
                let db = reader_tts_api::store::Store::open(&ctx.workspace)?;
                let s = db.resolve(&recipe.engine)?;
                let voices = db.compatible(&s, &recipe.language, false)?;
                if recipe.voice.is_empty() {
                    recipe.voice = voices.first().map(|v| v.id.clone()).unwrap_or_default();
                } else {
                    ensure!(
                        voices.iter().any(|v| v.id == recipe.voice),
                        "Voice unavailable for this language"
                    );
                }
                if !recipe.voice.is_empty() {
                    db.remember(&recipe.engine, &recipe.language, &recipe.voice)?;
                }
            }
            let book = open_project(project)?;
            crate::series::register_audio(&ctx.workspace, &recipe, project)?;
            let plan = Plan::build(recipe, &book, edition, None, &reserved)?;
            let mut job = plan.job(&book.title)?;
            if job.total_units == 0 {
                job.total_units = book
                    .chapters
                    .iter()
                    .filter(|c| {
                        include_title(
                            &c.title,
                            plan.recipe.preface,
                            plan.recipe.intro,
                            plan.recipe.notes,
                        )
                    })
                    .count() as u32;
            }
            queue.enqueue(job)?;
            reserved.push(plan.destination);
            count += 1;
            Ok(())
        };
        if let Some((project, edition)) = &self.project {
            let mut recipe = self.recipe;
            recipe.select_chapters(project, &self.selections)?;
            crate::series::bind(&ctx.workspace, &mut recipe, "", Some(project))?;
            add(project, edition, recipe)?;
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
                    .and_then(|mut recipe| {
                        recipe.select_chapters(path, &self.selections)?;
                        if ctx.workspace.join("series.sqlite3").is_file() {
                            crate::series::bind(
                                &ctx.workspace,
                                &mut recipe,
                                &crate::analysis::fingerprint(path)?,
                                None,
                            )?;
                        }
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
    fn reservations_keep_legacy_plans_and_release_cancelled_outputs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let queue = Queue::open(tmp.path())?;
        let folder = output_folder(tmp.path(), "Sách")?;
        let first = folder.join("Sách.m4b");
        let second = folder.join("Sách (2).m4b");
        let third = folder.join("Sách (3).m4b");
        fs::write(&first, b"original")?;
        // Older recipes omit series, chapters and preserved voices.
        let legacy = |destination: &Path| {
            serde_json::json!({
                "project": tmp.path(), "revision": "v1", "edition": "original",
                "destination": destination, "force": null,
                "recipe": {
                    "folder": folder, "language": "vi", "voice": "reader", "engine": "local",
                    "format": 0, "split": false, "stereo": false, "cuda": false,
                    "cover": false, "markup": false, "speed": 1.0, "bitrate": 192,
                    "pause_ms": 200, "intro": false, "preface": false, "notes": false, "roles": {}
                }
            })
            .to_string()
        };
        let ambiguous = legacy(&second).replacen(
            r#""destination":"#,
            r#""destination":"ignored","destination":"#,
            1,
        );
        let partial = r#"{"destination":"x"}"#;
        let jobs = queue.enqueue_batch(&[
            NewJob::new("audio", JobLane::Audio, "First", legacy(&second)),
            NewJob::new("ensemble", JobLane::Ai, "Other", legacy(&third)),
            NewJob::new("Audio", JobLane::Audio, "Duplicate", legacy(&third)),
            NewJob::new("audio", JobLane::Audio, "Ambiguous", ambiguous),
            NewJob::new("audio", JobLane::Audio, "Partial", partial),
            NewJob::new("audio", JobLane::Audio, "Malformed", "{}"),
        ])?;
        // Simulate damaged JSON already on disk, which enqueue itself rejects.
        rusqlite::Connection::open(queue.db_path())?.execute(
            "UPDATE queue_jobs SET payload_json='{' WHERE id=?1",
            [jobs[5].id],
        )?;
        assert!(queue.pause(jobs[0].id)?);
        let batch = reserved_outputs(&queue, None)?;
        let audio = reserved_outputs(&queue, Some("audio"))?;
        assert_eq!(batch, [second.clone(), third.clone(), third.clone()]);
        assert_eq!(audio, [second.clone()]);
        assert_eq!(
            next_path(&folder, "Sách", "m4b", &batch)?,
            folder.join("Sách (4).m4b")
        );
        assert_eq!(next_path(&folder, "Sách", "m4b", &audio)?, third);
        assert!(queue.cancel(jobs[0].id)?);
        assert!(reserved_outputs(&queue, Some("audio"))?.is_empty());
        let batch = reserved_outputs(&queue, None)?;
        assert_eq!(next_path(&folder, "Sách", "m4b", &batch)?, second);
        assert_eq!(fs::read(first)?, b"original");
        Ok(())
    }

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

    #[test]
    fn reserved_output_index_keeps_the_first_gap_and_existing_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = output_folder(tmp.path(), "Sách")?;
        for ext in ["m4b", ""] {
            let name = |n| {
                let number = if n == 1 {
                    String::new()
                } else {
                    format!(" ({n})")
                };
                let ending = if ext.is_empty() { "" } else { ".m4b" };
                folder.join(format!("Sách{number}{ending}"))
            };
            let existing = name(16);
            fs::write(&existing, b"keep")?;
            let mut reserved: Vec<_> = (1..=128)
                .rev()
                .filter(|n| !matches!(n, 16 | 64))
                .map(name)
                .collect();
            reserved.push(name(1));
            reserved.push(tmp.path().join(name(64).file_name().unwrap()));
            assert_eq!(next_path(&folder, "Sách", ext, &reserved)?, name(64));
            assert_eq!(fs::read(existing)?, b"keep");
        }
        Ok(())
    }
}
