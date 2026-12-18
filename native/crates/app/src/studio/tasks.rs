use super::*;
use crate::{
    production::{self, Batch, Plan, Recipe},
    queue::{AttentionKind, JobRecord, JobState, ProgressUpdate, Queue},
};

#[derive(Default)]
pub(crate) struct Work {
    pub other: Option<(JobRecord, Arc<Control>)>,
    pub reopening: Option<analysis::direct::TranslationPlan>,
    pub cast: Option<crate::casting::Cast>,
    pub cast_job: Option<i64>,
    pub queue: Option<Queue>,
    pub running: Option<JobRecord>,
    pub duplicate: Option<PathBuf>,
    pub project: Option<(PathBuf, String)>,
    pub last: Option<Plan>,
    pub exit: bool,
    pub updated: Option<std::time::Instant>,
}
impl Work {
    pub fn queue(&self) -> Result<&Queue> {
        self.queue.as_ref().context("Task database unavailable")
    }
    pub fn refresh(&self, ui: &Studio) -> Result<()> {
        let snapshot = self.queue()?.snapshot()?;
        ui.set_pending_count(snapshot.counts.badge_count() as i32);
        let mut tasks = Vec::new();
        let mut states =
            std::collections::HashMap::<String, (SharedString, bool, bool, bool, bool)>::new();
        for job in snapshot.jobs {
            let current = self.running.as_ref().is_some_and(|r| r.id == job.id);
            let held = self
                .other
                .as_ref()
                .is_some_and(|(j, ctrl)| j.id == job.id && ctrl.pause.load(Ordering::Acquire));
            let status = match job.state {
                JobState::Running if held => tr(ui, "Tạm dừng", "Paused"),
                JobState::Queued => tr(ui, "Đang chờ", "Queued"),
                JobState::Running => tr(ui, "Đang tạo", "Running"),
                JobState::Paused => tr(ui, "Tạm dừng", "Paused"),
                JobState::Cancelled => tr(ui, "Đã hủy", "Cancelled"),
                JobState::Completed => tr(ui, "Hoàn thành", "Completed"),
                JobState::Failed => tr(ui, "Thất bại", "Failed"),
                JobState::NeedsAttention => tr(ui, "Cần xử lý", "Needs attention"),
            };
            let detail = [
                job.attention_message,
                job.error_message,
                job.progress_message,
                job.subtitle,
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            let item = states.entry(job.project_id.clone()).or_default();
            if job.state == JobState::Completed {
                if matches!(job.kind.as_str(), "audio" | "ensemble") {
                    item.2 = true;
                } else {
                    item.3 = true;
                    item.4 = job.result_json.is_none();
                }
            } else if job.attention_kind == Some(AttentionKind::MissingVoices) {
                item.0 = detail.as_str().into();
                item.1 = true;
            } else if !item.1 && !job.state.is_terminal() {
                item.0 = if job.state == JobState::Running {
                    format!("{status} {:.0}%", job.progress_fraction * 100.).into()
                } else {
                    status.clone()
                };
            }
            tasks.push(TaskRow {
                key: job.id.to_string().into(),
                title: job.title.into(),
                detail: detail.into(),
                status,
                state: if job.kind == "ensemble"
                    && job.attention_kind == Some(AttentionKind::AiUncertain)
                {
                    "resend".into()
                } else {
                    job.state.as_str().into()
                },
                progress: job.progress_fraction,
                current,
                held,
            });
        }
        let cards = ui.get_shelf_items();
        for (i, mut card) in cards.iter().enumerate() {
            let (label, missing, output, translated, unexported) = states
                .get(card.project.as_str())
                .cloned()
                .unwrap_or_default();
            if card.unexported != unexported
                || card.task != label
                || card.needs_voices != missing
                || card.audio_output != output
                || card.has_edition != translated
            {
                card.task = label;
                card.unexported = unexported;
                card.needs_voices = missing;
                card.audio_output = output;
                card.has_edition = translated;
                cards.set_row_data(i, card);
            }
        }
        tasks.sort_by_key(|r| matches!(r.state.as_str(), "completed" | "cancelled" | "failed"));
        ui.set_tasks(model(tasks));
        Ok(())
    }
    pub fn open(root: &Path, ui: &Studio) -> Self {
        let mut w = Self::default();
        match Queue::open(root) {
            Ok(queue) => {
                if let Ok(s) = queue.snapshot() {
                    ui.set_recover_count(s.counts.interrupted_pending as i32)
                }
                w.queue = Some(queue);
                let _ = w.refresh(ui);
            }
            Err(e) => ui.set_warning(e.to_string().into()),
        }
        w
    }
    pub(crate) fn record(&mut self, ui: &Studio, value: f32, text: &str) {
        let Some(job) = &self.running else { return };
        if self
            .updated
            .is_some_and(|t| t.elapsed() < Duration::from_millis(650))
        {
            return;
        }
        self.updated = Some(std::time::Instant::now());
        if job.kind != analysis::direct::JOB_KIND {
            let _ = self.queue.as_ref().map(|q| {
                q.report_progress(
                    job.id,
                    job.generation,
                    ProgressUpdate {
                        phase: &job.kind,
                        message: text,
                        fraction: value.clamp(0., 1.),
                        completed_units: ui.get_saved_chapters().max(0) as u32,
                        total_units: ui.get_import_chapters().max(0) as u32,
                    },
                )
            });
        }
        let cards = ui.get_shelf_items();
        if let Some((i, mut card)) = cards
            .iter()
            .enumerate()
            .find(|(_, c)| c.project.as_str() == job.project_id)
        {
            card.task = format!("{} {:.0}%", tr(ui, "Đang tạo", "Running"), value * 100.).into();
            cards.set_row_data(i, card);
        }
        if let Some((_, rest)) = text.split_once(' ')
            && let Some((current, total)) = rest.split_once('/')
            && let Ok(idx) = current.parse::<i32>()
            && total
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<i32>().ok())
                == Some(ui.get_import_chapters())
        {
            ui.set_saved_chapters(idx.saturating_sub(1));
        }
    }
}

impl Reader {
    pub(super) fn output_root(&self, ui: &Studio, dir: &Path) -> Result<()> {
        ensure!(dir.is_absolute(), "Choose an output directory");
        fs::create_dir_all(dir)?;
        self.check_output(ui, &dir.join(".noveloud-output-check"))
    }
    pub(super) fn start_next(&mut self, ui: &Studio) -> Result<()> {
        if ui.get_busy() || self.studio.work.running.is_some() || self.studio.work.exit {
            return Ok(());
        }
        let q = self.studio.work.queue()?.clone();
        let Some(job) = q.claim_next()? else {
            return self.studio.work.refresh(ui);
        };
        if self.studio.defaults.advanced.parallel_independent_books
            && job.kind == "audio"
            && let Err(err) = self.parallel_audio(ui, &q)
        {
            ui.set_warning(err.to_string().into());
        }
        if job.kind == analysis::direct::JOB_KIND {
            return self.start_translation_job(ui, &job);
        }
        if job.kind == "ensemble" {
            self.studio.work.running = Some(job.clone());
            self.start_ensemble(ui, job)?;
            return self.studio.work.refresh(ui);
        }
        self.studio.work.running = Some(job.clone());
        self.studio.work.updated = None;
        ui.set_saved_chapters(0);
        ui.set_saved_chapters_detail(Default::default());
        ui.set_creating(true);
        self.run_job(ui, true, move |ctx| render_job(ctx, &q, &job));
        self.studio.work.refresh(ui)
    }
    fn parallel_audio(&mut self, ui: &Studio, q: &Queue) -> Result<()> {
        let Some(job) =
            q.claim_next_with(&queue::ClaimPolicy::for_lane(queue::JobLane::Audio, 2, 2))?
        else {
            return Ok(());
        };
        let id = job.id;
        let control = Arc::new(Control {
            parallel_id: id,
            ..Default::default()
        });
        let tx = self.tx.clone();
        let ctx = ContextJob {
            tx: Some(tx.clone()),
            control: control.clone(),
            workspace: self.studio.root.clone(),
            language: i18n::code(ui.global::<Locale>().get_current()),
        };
        let queue = q.clone();
        let task = job.clone();
        let start = thread::Builder::new()
            .name("audio-book".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render_job(&ctx, &queue, &task)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Task interrupted")));
                tx.send(Event::OtherFinished(id, Box::new(result)));
            });
        if let Err(e) = start {
            q.fail(
                id,
                job.generation,
                queue::JobFailure::needs_attention(AttentionKind::Other, e.to_string()),
            )?;
            return Err(e.into());
        }
        self.studio.work.other = Some((job, control));
        Ok(())
    }
    pub(crate) fn other_progress(&mut self, ui: &Studio, id: i64, value: f32, text: &str) {
        let work = &mut self.studio.work;
        if work.running.as_ref().is_some_and(|j| j.id == id) {
            work.record(ui, value, text);
            self.studio.update_progress(ui, value, text.into());
            return;
        }
        if let Some((j, _)) = &mut work.other
            && j.id == id
            && (value - j.progress_fraction).abs() >= 0.01
        {
            j.progress_fraction = value;
            j.progress_message = text.to_owned();
            if let Some(q) = &work.queue {
                let _ = q.report_progress(
                    id,
                    j.generation,
                    ProgressUpdate {
                        phase: "audio",
                        message: text,
                        fraction: value,
                        completed_units: 0,
                        total_units: 0,
                    },
                );
            }
            let _ = work.refresh(ui);
        }
    }
    pub(crate) fn other_finished(&mut self, ui: &Studio, id: i64, result: Result<Outcome>) {
        if self
            .studio
            .work
            .running
            .as_ref()
            .is_some_and(|j| j.id == id)
        {
            self.finish_work(ui, result);
            return;
        }
        if let Some((job, ctrl)) = self.studio.work.other.take()
            && let Ok(q) = self.studio.work.queue()
        {
            if !self.studio.work.exit
                && let Err(err) = result
            {
                if ctrl.cancel.load(Ordering::Acquire) {
                    let _ = q.cancel(job.id);
                } else {
                    let _ = q.fail(
                        job.id,
                        job.generation,
                        queue::JobFailure::needs_attention(AttentionKind::Other, err.to_string()),
                    );
                }
            }
            let _ = self.studio.work.refresh(ui);
        }
    }
    pub(super) fn completed(
        &mut self,
        ui: &Studio,
        plan: Plan,
        path: PathBuf,
    ) -> Result<SharedString> {
        let folder = if path.is_dir() {
            path.clone()
        } else {
            path.parent().context("Missing destination")?.to_owned()
        };
        ui.set_quick_destination(folder.display().to_string().into());
        self.studio.last_folder = Some(folder);
        self.studio.direct_output = Some(path.clone());
        ui.set_direct_file(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .as_ref()
                .into(),
        );
        ui.set_import_step(3);
        ui.set_source_saved(true);
        ui.set_progress(1.);
        self.studio.work.project = Some((plan.project.clone(), plan.edition.clone()));
        if let Ok(task) = plan.task() {
            ui.set_import_title(task.book.title.as_str().into());
            ui.set_import_chapters(task.book.chapters.len() as i32);
            ui.set_saved_chapters(ui.get_import_chapters());
            ui.set_result_chapters(model(
                task.book
                    .chapters
                    .iter()
                    .enumerate()
                    .map(|(i, c)| AudioChapterItem {
                        number: i as i32 + 1,
                        title: c.title.as_str().into(),
                        voice: task.voice.as_str().into(),
                        rebuilt: plan.force == Some(i),
                        ..Default::default()
                    })
                    .collect(),
            ));
        }
        self.studio.work.last = Some(plan);
        Ok(tr(ui, "Đã tạo audio", "Audio created"))
    }
    pub(super) fn queue_command(&mut self, ui: &Studio, action: &str) -> Result<()> {
        let q = self.studio.work.queue()?.clone();
        if action == "recover" || action == "defer" {
            if action == "recover" {
                q.resume_interrupted()?;
                ui.invoke_studio_page(11)
            } else {
                q.defer_interrupted()?;
            }
            ui.set_recover_count(0);
        } else {
            let (cmd, raw) = action.split_once(':').context("Invalid queue command")?;
            let id = raw.parse::<i64>()?;
            let job = q.get(id)?.context("Missing task")?;
            if let Some((j, ctrl)) = &self.studio.work.other
                && j.id == id
            {
                match cmd {
                    "cancel" => ctrl.cancel.store(true, Ordering::Release),
                    "pause" => {
                        ctrl.pause.fetch_xor(true, Ordering::AcqRel);
                    }
                    _ => bail!("Task changed"),
                }
                return self.studio.work.refresh(ui);
            }
            if self
                .studio
                .work
                .running
                .as_ref()
                .is_some_and(|r| r.id == id)
                && cmd == "pause"
            {
                return self.operation(ui, "pause");
            }
            if self
                .studio
                .work
                .running
                .as_ref()
                .is_some_and(|r| r.id == id)
                && cmd == "cancel"
            {
                return self.operation(ui, "cancel");
            }
            match cmd {
                "resend" => self.approve_ensemble(&job)?,
                "resume" | "open"
                    if job.kind == analysis::direct::JOB_KIND
                        && (job.attention_kind == Some(AttentionKind::AiUncertain)
                            || job.state == JobState::Completed && job.result_json.is_none()
                            || analysis::direct::recover_retry_for_job(
                                &self.studio.root,
                                &q,
                                &job,
                            )?
                            .is_some()) =>
                {
                    ensure!(
                        !ui.get_busy() && !ui.get_translation_dirty(),
                        "Finish editing first"
                    );
                    let plan: analysis::direct::TranslationPlan =
                        serde_json::from_str(&job.payload_json)?;
                    let path = plan.project.join("source/original.epub");
                    ui.invoke_studio_page(4);
                    self.prepare_translation(ui, path);
                    self.studio.work.reopening = Some(plan);
                    return Ok(());
                }
                "resume" if job.attention_kind == Some(AttentionKind::MissingVoices) => {
                    return self.reopen_ensemble(ui, id);
                }
                "resume" => {
                    q.resume(id)?;
                }
                "up" => {
                    q.move_up(id)?;
                }
                "cancel" if job.state != JobState::Running => {
                    q.cancel(id)?;
                }
                "open" if job.state == JobState::Completed => {
                    let result: PathBuf = serde_json::from_str(
                        job.result_json.as_deref().context("Missing output")?,
                    )?;
                    open_folder(if result.is_dir() {
                        &result
                    } else {
                        result.parent().context("Missing output folder")?
                    })?;
                }
                _ => bail!("Task changed"),
            }
        }
        self.studio.work.refresh(ui)?;
        self.start_next(ui)
    }
    pub(super) fn enqueue_audio(&mut self, ui: &Studio) -> Result<()> {
        let recipe = Recipe::capture(ui)?;
        self.output_root(ui, &recipe.folder)?;
        let q = self.studio.work.queue()?.clone();
        self.studio.work.duplicate = None;
        ui.set_duplicate_title(Default::default());
        let batch = Batch {
            sources: self.studio.imports.clone(),
            project: self.studio.work.project.clone(),
            recipe,
            ocr: ui.get_ocr_pdf(),
        };
        if batch.sources.len() > 1 {
            ui.invoke_studio_page(11);
        }
        ui.set_import_errors(Default::default());
        ui.set_creating(true);
        self.run_job(ui, true, move |ctx| {
            Ok(Outcome::Enqueued(batch.enqueue(ctx, &q)?))
        });
        Ok(())
    }
    pub(super) fn project_action(&mut self, ui: &Studio, action: &str) -> Result<()> {
        if let Some(i) = action.strip_prefix("recent:") {
            let i = i.parse::<usize>()?;
            ensure!(i < self.books.len(), "Unknown book");
            self.handle(ui, Event::Book(i));
        }
        ensure!(
            !ui.get_cast_dirty() && !ui.get_editing() && !ui.get_translation_dirty(),
            "Save the current changes first"
        );
        let book = if action == "duplicate-continue" {
            Arc::new(production::open_project(
                self.studio
                    .work
                    .duplicate
                    .as_deref()
                    .context("No duplicate")?,
            )?)
        } else {
            self.books
                .get(self.selected)
                .context("Select a book")?
                .clone()
        };
        let project = book.project_root()?.to_owned();
        match action {
            "project-cast" => {
                if let Some(j) = self
                    .studio
                    .work
                    .queue()?
                    .snapshot()?
                    .jobs
                    .iter()
                    .rev()
                    .find(|j| {
                        j.kind == "ensemble"
                            && j.project_id == project.display().to_string()
                            && (j.state.is_terminal()
                                || j.attention_kind == Some(AttentionKind::MissingVoices))
                    })
                {
                    return self.reopen_ensemble(ui, j.id);
                }
                ensure!(
                    book.can_direct(&self.studio.root),
                    "Run character analysis first"
                );
                ui.invoke_assign_voices();
                return Ok(());
            }
            "project-add-voices" => {
                let jobs = self.studio.work.queue()?.snapshot()?.jobs;
                let id = jobs
                    .iter()
                    .find(|j| {
                        j.project_id == project.display().to_string()
                            && j.attention_kind == Some(AttentionKind::MissingVoices)
                    })
                    .context("No pending cast")?
                    .id;
                return self.reopen_ensemble(ui, id);
            }
            "project-results" => {
                let jobs = self.studio.work.queue()?.snapshot()?.jobs;
                let job = jobs
                    .iter()
                    .rev()
                    .find(|j| {
                        j.project_id == project.display().to_string()
                            && j.state == JobState::Completed
                            && matches!(j.kind.as_str(), "audio" | "ensemble")
                    })
                    .context("No exported file")?;
                return self.queue_command(ui, &format!("open:{}", job.id));
            }
            "project-rename" | "project-delete" => {
                ensure!(
                    !self.demo && book.native_id(&self.studio.root).is_some(),
                    "Read-only project"
                );
                let title = ui.get_project_title().to_string();
                let author = ui.get_project_author().to_string();
                let remove = action == "project-delete";
                if remove {
                    ensure!(
                        ui.get_confirmed_project().as_str() == project.to_string_lossy(),
                        "Project selection changed"
                    );
                }
                ui.set_shelf_error(Default::default());
                let q = self.studio.work.queue()?.clone();
                self.run_job(ui, false, move |ctx| {
                    book.validate_active()?;
                    if remove {
                        q.remove_project_with(&project, |jobs| {
                            projects::update(&ctx.workspace, &book, jobs, None)
                        })?;
                    } else {
                        let jobs: Vec<_> = q
                            .snapshot()?
                            .jobs
                            .into_iter()
                            .filter(|j| j.project_id == project.display().to_string())
                            .collect();
                        ensure!(
                            jobs.iter().all(|j| j.state.is_terminal()),
                            "Cancel or finish pending tasks first"
                        );
                        projects::update(&ctx.workspace, &book, &jobs, Some((&title, &author)))?;
                    }
                    Ok(Outcome::ProjectUpdated(project, remove))
                });
                return Ok(());
            }
            _ => {}
        }
        let edition = book
            .languages
            .get(self.edition)
            .filter(|_| action != "duplicate-continue")
            .or_else(|| book.languages.first())
            .context("No edition")?
            .clone();
        let language = if edition == "original" {
            book.chapters
                .first()
                .map_or("", |c| c.source_language.as_str())
        } else {
            &edition
        };
        self.studio.work.cast = None;
        ui.set_missing_groups(Default::default());
        ui.set_cast_review(false);
        self.studio.imports.clear();
        self.studio.work.duplicate = None;
        ui.set_duplicate_title(Default::default());
        show_selection(ui, &[]);
        ui.set_import_names(model(vec![book.title.as_str().into()]));
        ui.set_import_title(book.title.as_str().into());
        ui.set_import_author(book.author.as_deref().unwrap_or_default().into());
        ui.set_import_chapters(book.chapters.len() as i32);
        ui.set_import_characters(0);
        ui.set_import_cover(cover_image(shelf::thumbnail(&book)));
        ui.set_source_format(edition.to_uppercase().into());
        ui.set_language_detected(!language.is_empty());
        if let Some(index) = LANGUAGES
            .iter()
            .position(|l| Some(*l) == language.split('-').next())
        {
            ui.set_source_index(index as i32);
        }
        self.studio.work.project = Some((project, edition));
        ui.invoke_studio_page(1);
        ui.set_quick_audio(true);
        ui.set_import_step(2);
        ui.set_multi(false);
        self.apply_audio(ui);
        Ok(())
    }
}

fn render_job(ctx: &ContextJob, q: &Queue, job: &JobRecord) -> Result<Outcome> {
    let plan: Plan = serde_json::from_str(&job.payload_json)?;
    let output = plan.run(ctx)?;
    let result = serde_json::to_string(&output)?;
    ensure!(
        q.done(job.id, job.generation, Some(&result))?,
        "Task changed during export"
    );
    Ok(Outcome::Produced(Box::new(plan), output))
}

pub(super) fn cover_image(image: Option<image::RgbImage>) -> slint::Image {
    image
        .map(|i| {
            slint::Image::from_rgb8(
                slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(
                    i.as_raw(),
                    i.width(),
                    i.height(),
                ),
            )
        })
        .unwrap_or_default()
}
fn open_folder(path: &Path) -> Result<()> {
    ensure!(path.is_absolute() && path.is_dir(), "Missing folder");
    #[cfg(windows)]
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()?;
    Ok(())
}
