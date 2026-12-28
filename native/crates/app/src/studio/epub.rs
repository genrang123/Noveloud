//! Inspect and enqueue EPUBs without borrowing the running job's control or UI draft.
use super::*;
#[cfg(test)]
pub(super) mod tests;
use crate::analysis::direct::{self, TranslationPlan, TranslationSpec};
use crate::production::{Batch, ChapterSelections, Recipe};
use crate::queue::{JobRecord, Queue};

pub(super) fn is_epub(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("epub"))
}

#[derive(Clone)]
enum Settings {
    Audio(Recipe, Option<((String, String), i32)>),
    Translate(Box<TranslationPlan>),
}
impl Settings {
    fn from_job(job: &JobRecord) -> Result<Self> {
        let (mut recipe, cast) = match job.kind.as_str() {
            "audio" => (
                serde_json::from_str::<production::Plan>(&job.payload_json)?.recipe,
                None,
            ),
            "ensemble" => {
                let (r, profiles, policy) = ensemble::settings(job)?;
                (r, Some((profiles, policy)))
            }
            direct::JOB_KIND => {
                return Ok(Self::Translate(serde_json::from_str(&job.payload_json)?));
            }
            _ => bail!("No active book"),
        };
        // Never carry a different book's chapter IDs, cast or retry approval.
        recipe.chapters = None;
        recipe.series = None;
        recipe.roles.clear();
        Ok(Self::Audio(recipe, cast))
    }
    fn describe(&self, ui: &Studio) -> String {
        match self {
            Self::Audio(r, cast) => {
                let mode = if cast.is_some() {
                    tr(ui, "Nhiều giọng", "Multi-voice")
                } else {
                    tr(ui, "Một giọng", "Single voice")
                };
                let format = if r.split {
                    tr(ui, "MP3 từng chương", "MP3 per chapter").to_string()
                } else {
                    jobs::extension(r.format).unwrap_or_default().to_uppercase()
                };
                let api = if cast.is_some() || r.engine.starts_with("tts:") {
                    " · API"
                } else {
                    ""
                };
                format!("{mode} · {} · {format}{api}", r.engine)
            }
            Self::Translate(plan) => format!(
                "{} · {} → {} · {}{}",
                tr(ui, "Dịch truyện", "Translate book"),
                plan.source_language,
                plan.target_language,
                plan.provider.model,
                if plan.auto_audio { " + Audio" } else { "" }
            ),
        }
    }
    fn enqueue(
        self,
        ctx: &ContextJob,
        q: &Queue,
        selected: ChapterSelections,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<String>> {
        if let Self::Audio(recipe, None) = self {
            let recipe = match paths.as_slice() {
                [path] => recipe.for_source(path, true)?,
                _ => recipe,
            };
            return Batch {
                recipe,
                sources: paths,
                selections: selected,
                project: None,
                ocr: false,
            }
            .enqueue(ctx, q);
        }
        let mut jobs = Vec::new();
        for path in paths {
            let (expected, ids) = selected.get(&path).context("Missing chapters")?;
            match &self {
                Self::Audio(recipe, Some((profiles, policy))) => {
                    let mut recipe = recipe.for_source(&path, true)?;
                    recipe.select_chapters(&path, &selected)?;
                    crate::series::bind(&ctx.workspace, &mut recipe, expected, None)?;
                    let title = path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let job = ensemble::translated_job(
                        ctx,
                        path,
                        recipe,
                        profiles.clone(),
                        *policy,
                        &title,
                    )?;
                    ensure!(&job.project_id == expected, "Source changed");
                    jobs.push(job);
                }
                Self::Translate(template) => {
                    let input = Arc::new(analysis::Prepared::open(&path, &ctx.workspace)?);
                    ensure!(input.direct_key() == expected, "Source changed");
                    let lang = |s: &str| {
                        LANGUAGES
                            .iter()
                            .copied()
                            .find(|v| *v == s)
                            .context("Unsupported language")
                    };
                    let spec = TranslationSpec {
                        input,
                        options: template.provider.to_options(
                            lang(&template.source_language)?,
                            lang(&template.target_language)?,
                        ),
                        connection_name: template.provider.connection_name.clone(),
                        style: template.style.clone(),
                        glossary: template.glossary.clone(),
                        export_epub: template.export_epub,
                        output_dir: template.output_dir.clone(),
                        auto_audio: template.auto_audio,
                        multi_voice: template.multi_voice,
                        retry: None,
                    };
                    let (mut plan, _) = TranslationPlan::prepare(&spec, ctx)?;
                    plan.selected_chapters = Some(
                        ids.iter()
                            .map(|&id| usize::try_from(id))
                            .collect::<Result<_, _>>()?,
                    );
                    plan.audio_settings = template.audio_settings.clone();
                    plan.audio_choice = template.audio_choice.clone();
                    plan.validate(&ctx.workspace)?;
                    jobs.push(plan.to_job(ids.len() as u32)?);
                }
                Self::Audio(_, None) => unreachable!(),
            }
        }
        q.enqueue_batch(&jobs)?;
        Ok(vec![])
    }
}

pub(crate) struct BookChoice {
    path: PathBuf,
    fingerprint: String,
    title: String,
    rows: Vec<(i64, String, bool)>,
}
impl BookChoice {
    fn read(
        path: PathBuf,
        translate: bool,
        flags: (bool, bool, bool),
        previous: &ChapterSelections,
    ) -> Result<Self> {
        let (fingerprint, title, mut rows): (String, String, Vec<_>) = if path.is_dir() {
            let book = production::open_project(&path)?;
            let key = book.revision_digest()?;
            (
                key,
                book.title,
                book.chapters
                    .into_iter()
                    .map(|c| (c.id, c.title, true))
                    .collect(),
            )
        } else {
            let hash = analysis::fingerprint(&path)?;
            let fallback = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if translate {
                let doc = direct::validate_source_epub(&path)?;
                let rows = doc
                    .chapters()
                    .iter()
                    .filter(|c| !c.units.is_empty())
                    .map(|c| {
                        (
                            c.index as i64,
                            c.title.clone(),
                            translation::default_translation_chapter(&c.title, c.included),
                        )
                    })
                    .collect();
                (hash, doc.metadata().title.clone().unwrap_or(fallback), rows)
            } else {
                let book = reader_importer::parse_epub(&path)?;
                let rows = book
                    .chapters
                    .into_iter()
                    .enumerate()
                    .filter(|(_, c)| c.included && !c.text.trim().is_empty())
                    .map(|(i, c)| (i as i64 + 1, c.title, true))
                    .collect();
                (hash, book.title.unwrap_or(fallback), rows)
            }
        };
        ensure!(!rows.is_empty(), "No readable chapters");
        if let Some((_, ids)) = previous.get(&path).filter(|(old, _)| old == &fingerprint) {
            for (id, _, enabled) in &mut rows {
                *enabled = ids.binary_search(id).is_ok();
            }
        } else if !translate {
            for (_, title, enabled) in &mut rows {
                *enabled = production::include_title(title, flags.0, flags.1, flags.2);
            }
        }
        if !rows.iter().any(|r| r.2) {
            for row in &mut rows {
                row.2 = true;
            }
        }
        Ok(Self {
            path,
            fingerprint,
            title,
            rows,
        })
    }
}

#[derive(Default)]
pub(super) struct Picker {
    pub(super) selected: ChapterSelections,
    books: Vec<BookChoice>,
    current: usize,
    append: Option<Settings>,
}
impl Picker {
    pub(super) fn series_files(&self) -> Vec<(PathBuf, String)> {
        self.books
            .iter()
            .filter(|b| is_epub(&b.path))
            .map(|b| (b.path.clone(), b.fingerprint.clone()))
            .collect()
    }
    pub(super) fn series_sources(&self) -> Result<Vec<crate::series::Source>> {
        self.books
            .iter()
            .map(|b| {
                if b.path.is_dir() {
                    crate::series::Source::project(&production::open_project(&b.path)?)
                } else {
                    Ok(crate::series::Source {
                        key: b.fingerprint.clone(),
                        title: b.title.clone(),
                        project: None,
                    })
                }
            })
            .collect()
    }
    pub(super) fn summary(&self, ui: &Studio) {
        ui.set_audio_chapter_count(self.selected.values().map(|(_, v)| v.len() as i32).sum());
    }
    fn display(&self, ui: &Studio) {
        let book = &self.books[self.current];
        ui.set_epub_title(book.title.as_str().into());
        ui.set_epub_index(self.current as i32);
        ui.set_epub_total(self.books.len() as i32);
        ui.set_epub_names(model(
            book.rows.iter().map(|r| r.1.as_str().into()).collect(),
        ));
        ui.set_epub_checked(model(book.rows.iter().map(|r| r.2).collect()));
        self.count(ui);
    }
    fn count(&self, ui: &Studio) {
        ui.set_epub_count(self.books[self.current].rows.iter().filter(|r| r.2).count() as i32);
        ui.set_epub_valid(self.books.iter().all(|b| b.rows.iter().any(|r| r.2)));
    }
    fn selection(&self) -> Result<ChapterSelections> {
        ensure!(!self.books.is_empty(), "No books selected");
        let mut result = ChapterSelections::new();
        for book in &self.books {
            let ids: Vec<_> = book.rows.iter().filter(|r| r.2).map(|r| r.0).collect();
            ensure!(!ids.is_empty(), "Select at least one chapter");
            result.insert(book.path.clone(), (book.fingerprint.clone(), ids));
        }
        Ok(result)
    }
}

pub(crate) enum ResultEvent {
    Loaded(Vec<BookChoice>),
    Queued(Vec<String>),
}
impl Reader {
    pub(super) fn reset_chapters(&mut self, ui: &Studio) {
        self.studio.epub.selected.clear();
        self.studio.epub.summary(ui);
        ui.set_can_choose_chapters(false);
        ui.global::<SeriesUi>().set_audio_label(Default::default());
        ui.global::<SeriesLibrary>()
            .set_audio_note(Default::default());
    }
    fn epub_background(
        &self,
        ui: &Studio,
        task: impl FnOnce(&ContextJob) -> Result<ResultEvent> + Send + 'static,
    ) {
        ui.set_epub_busy(true);
        let tx = self.tx.clone();
        let ctx = ContextJob {
            tx: None,
            control: Arc::default(),
            workspace: self.studio.root.clone(),
            language: i18n::code(ui.global::<Locale>().get_current()),
        };
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(&ctx)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("EPUB import interrupted")));
            tx.send(Event::Epub(result));
        });
    }
    pub(crate) fn open_chapters(
        &mut self,
        ui: &Studio,
        paths: Vec<PathBuf>,
        append: bool,
    ) -> Result<()> {
        ensure!(
            !self.demo && !self.studio.work.exit && !ui.get_epub_open(),
            "Busy"
        );
        let settings = if append {
            let job = self.studio.work.running.as_ref().context("Task finished")?;
            let mut settings = Settings::from_job(job)?;
            if job.kind == "audio"
                && let Some(link) = crate::series::job_link(job)
                && let Some(parent) = self
                    .studio
                    .work
                    .queue()?
                    .snapshot()?
                    .jobs
                    .iter()
                    .rev()
                    .find(|j| {
                        j.kind == "ensemble"
                            && j.project_id == job.project_id
                            && j.state == queue::JobState::Completed
                            && crate::series::job_link(j).as_ref() == Some(&link)
                    })
            {
                settings = Settings::from_job(parent)?;
            }
            Some(settings)
        } else {
            None
        };
        let translate = matches!(settings, Some(Settings::Translate(_)));
        let flags = match &settings {
            Some(Settings::Audio(r, _)) => (r.preface, r.intro, r.notes),
            _ => (
                ui.get_include_preface(),
                ui.get_include_intro(),
                ui.get_include_author_notes(),
            ),
        };
        let mut seen = std::collections::BTreeSet::new();
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|p| seen.insert(p.clone()))
            .collect();
        ensure!(
            !paths.is_empty()
                && paths.len() <= 1000
                && paths
                    .iter()
                    .all(|p| is_epub(p) && p.is_file() || !append && p.is_dir()),
            "Select EPUB files"
        );
        let previous = if append {
            ChapterSelections::new()
        } else {
            self.studio.epub.selected.clone()
        };
        ui.set_epub_settings(
            settings
                .as_ref()
                .map(|s| s.describe(ui).into())
                .unwrap_or_default(),
        );
        ui.set_epub_translate(translate);
        ui.set_epub_error(Default::default());
        ui.set_epub_valid(false);
        ui.set_epub_total(0);
        ui.set_epub_open(true);
        ui.global::<SeriesLibrary>()
            .set_picker_note(Default::default());
        self.studio.epub.append = settings;
        self.studio.epub.books.clear();
        self.epub_background(ui, move |_| {
            let books = paths
                .into_iter()
                .map(|p| BookChoice::read(p, translate, flags, &previous))
                .collect::<Result<Vec<_>>>()?;
            Ok(ResultEvent::Loaded(books))
        });
        Ok(())
    }
    pub(crate) fn epub_error(&self, ui: &Studio, err: anyhow::Error) {
        ui.set_epub_busy(false);
        ui.set_epub_error(err.to_string().into());
        ui.set_epub_open(true);
    }
    pub(crate) fn finish_epub(&mut self, ui: &Studio, result: Result<ResultEvent>) {
        ui.set_epub_busy(false);
        match result {
            Ok(ResultEvent::Loaded(books)) => {
                self.studio.epub.books = books;
                self.studio.epub.current = 0;
                self.series_badge(ui, "picker");
                self.studio.epub.display(ui);
            }
            Ok(ResultEvent::Queued(errors)) => {
                self.studio.epub.books.clear();
                self.studio.epub.append = None;
                ui.set_epub_valid(false);
                ui.set_epub_total(0);
                ui.set_epub_open(!errors.is_empty());
                ui.set_epub_error(errors.join("\n").into());
                ui.invoke_navigate(3);
                if let Err(e) = self
                    .studio
                    .work
                    .refresh(ui)
                    .and_then(|_| self.start_next(ui))
                {
                    self.epub_error(ui, e);
                }
            }
            Err(e) => self.epub_error(ui, e),
        }
    }
    pub(super) fn epub_action(&mut self, ui: &Studio, cmd: &str) -> Result<()> {
        if self.demo || ui.get_epub_busy() {
            return Ok(());
        }
        if !ui.get_epub_open() {
            match cmd {
                "choose" if !ui.get_busy() => {
                    let paths = if let Some((path, _)) = &self.studio.work.project {
                        vec![path.clone()]
                    } else {
                        self.studio
                            .imports
                            .iter()
                            .filter(|p| is_epub(p))
                            .cloned()
                            .collect()
                    };
                    self.open_chapters(ui, paths, false)?;
                }
                #[cfg(windows)]
                "append" if ui.get_can_append_epub() => {
                    if let Some(paths) = rfd::FileDialog::new()
                        .add_filter("EPUB", &["epub"])
                        .pick_files()
                    {
                        self.open_chapters(ui, paths, true)?;
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        let picker = &mut self.studio.epub;
        if cmd == "close" {
            picker.books.clear();
            picker.append = None;
            ui.set_epub_open(false);
            return Ok(());
        }
        if picker.books.is_empty() {
            return Ok(());
        }
        match cmd {
            "next" | "prev" => {
                picker.current = if cmd == "next" {
                    (picker.current + 1).min(picker.books.len() - 1)
                } else {
                    picker.current.saturating_sub(1)
                };
                picker.display(ui);
            }
            "all" | "none" => {
                for row in &mut picker.books[picker.current].rows {
                    row.2 = cmd == "all";
                }
                picker.display(ui);
            }
            "apply" => {
                let selected = picker.selection()?;
                if let Some(settings) = picker.append.clone() {
                    let paths = picker.books.iter().map(|b| b.path.clone()).collect();
                    let q = self.studio.work.queue()?.clone();
                    self.epub_background(ui, move |ctx| {
                        Ok(ResultEvent::Queued(
                            settings.enqueue(ctx, &q, selected, paths)?,
                        ))
                    });
                } else {
                    picker.selected = selected;
                    picker.summary(ui);
                    picker.books.clear();
                    ui.set_epub_open(false);
                }
            }
            _ => {
                if let Some(index) = cmd.strip_prefix("toggle:") {
                    let i = index.parse::<usize>()?;
                    let row = picker.books[picker.current]
                        .rows
                        .get_mut(i)
                        .context("Unknown chapter")?;
                    row.2 = !row.2;
                    ui.get_epub_checked().set_row_data(i, row.2);
                    picker.count(ui);
                }
            }
        }
        Ok(())
    }
}
