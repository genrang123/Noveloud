use super::*;
use crate::production::Plan;

impl Reader {
    pub(crate) fn audio_defaults(&self, ui: &Studio) {
        ui.set_prefs_models_summary(
            ui.get_engines()
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join(" · ")
                .into(),
        );
    }
    pub(super) fn apply_audio(&self, ui: &Studio) {
        let a = &self.studio.defaults.audio;
        ui.set_quick_format(a.quick_format);
        ui.set_quick_destination(ui.get_prefs_output_dir());
        ui.set_stereo(a.stereo);
        ui.set_include_preface(a.include_preface_extras);
        ui.set_include_intro(a.include_introduction);
        ui.set_include_author_notes(a.include_author_notes);
        ui.set_missing_policy(a.missing_voice_policy.to_index());
        ui.set_audio_speed(preferences::speed_to_index(a.speed));
        ui.set_audio_pause(preferences::paragraph_pause_to_index(a.paragraph_pause_ms));
        let n = ui.get_import_characters() as u64;
        ui.set_duration_estimate(if n > 0 {
            clock(Duration::from_secs(n / 11)).into()
        } else {
            Default::default()
        });
        ui.set_token_estimate(if n > 0 {
            format!("~{} token", n * 2).into()
        } else {
            Default::default()
        });
        self.restore_audio_voice(ui);
    }
    fn restore_audio_voice(&self, ui: &Studio) {
        let a = &self.studio.defaults.audio;
        ui.set_quick_ids(Default::default());
        ui.set_quick_labels(Default::default());
        let code = preferences::language_code(ui.get_source_index());
        let selected = a.voice_for_language(code);
        let engine = selected.map_or("", |v| v.engine.as_str());
        ui.set_quick_engine_index(quick::index(ui, ui.get_source_index(), engine));
        // Let the worker resolve a compatible base voice for the current text.
        ui.set_quick_voice(Default::default());
    }
    pub(crate) fn finish_work(&mut self, ui: &Studio, result: Result<Outcome>) {
        let followup = matches!(&result,Ok(Outcome::Translated(edition,true)) if !edition.rebuild);
        let next = !followup
            && (matches!(result, Ok(Outcome::Enqueued(_))) || self.studio.work.running.is_some());
        let selected = matches!(
            result,
            Ok(Outcome::SelectedFiles(_) | Outcome::ModelsUpdated)
        );
        let job = self.studio.work.running.take();
        if let Some(job) = job
            && !self.studio.work.exit
        {
            if matches!(result, Ok(Outcome::AutoCast(_))) {
                self.studio.work.cast_job = Some(job.id);
            }
            if let Ok(q) = self.studio.work.queue()
                && q.get(job.id).ok().flatten().is_some_and(|r| {
                    r.state == queue::JobState::Running && r.generation == job.generation
                })
            {
                match &result {
                    Ok(Outcome::Cancelled) => {
                        let _ = q.cancel(job.id);
                    }
                    Err(e) => {
                        let _ = q.fail(
                            job.id,
                            job.generation,
                            queue::JobFailure::needs_attention(
                                queue::AttentionKind::Other,
                                e.to_string(),
                            ),
                        );
                    }
                    _ => {}
                }
            }
        }
        ui.set_previewing(false);
        ui.set_creating(false);
        if let Err(e) = &result
            && let Some(retry) = e.downcast_ref::<analysis::direct::RetryNeeded>()
        {
            self.studio.translation.retry = Some((retry.0, retry.1));
            ui.set_translation_retry(true);
        }
        if self.studio.defaults.general.notify_on_finish
            && let Some(tray) = &self.studio.tray
        {
            match &result {
                Ok(Outcome::Produced(..)) => {
                    tray.notify(tr(ui, "Đã tạo Audio", "Audio created").as_str())
                }
                Ok(Outcome::Translated(..)) => {
                    tray.notify(tr(ui, "Bản dịch đã lưu", "Translation saved").as_str())
                }
                Ok(Outcome::AutoCast(_)) => {
                    tray.notify(tr(ui, "Giọng còn thiếu", "Missing voices").as_str())
                }
                Err(_) if next => tray.notify(tr(ui, "Cần xử lý", "Needs attention").as_str()),
                _ => {}
            }
        }
        self.finish(ui, result);

        if let Some((job, control)) = self.studio.work.other.take() {
            self.studio.control = control;
            ui.set_busy(true);
            ui.set_paused(self.studio.control.pause.load(Ordering::Acquire));
            ui.set_interruptible(!self.studio.control.cancel.load(Ordering::Acquire));
            ui.set_creating(true);
            ui.set_import_title(job.title.as_str().into());
            ui.set_import_step(2);
            ui.set_progress(job.progress_fraction);
            ui.set_progress_text(job.progress_message.as_str().into());
            self.studio.work.running = Some(job);
            let _ = self.studio.work.refresh(ui);
            return;
        }
        if self.studio.work.exit {
            let _ = slint::quit_event_loop();
            return;
        }
        if selected
            && ui.get_panel() == 1
            && ui.get_import_step() == 2
            && ui.get_quick_engines().row_count() > 0
            && ui.get_duplicate_title().is_empty()
        {
            let _ = self.operation(ui, "quick-voices");
        }
        if next {
            let _ = self.studio.work.refresh(ui);
        }
        if next && let Err(e) = self.start_next(ui) {
            self.studio.message(ui, e.to_string().into(), true);
        }
    }
    pub(super) fn reset_input(&mut self, ui: &Studio) {
        ui.set_missing_groups(Default::default());
        ui.set_cast_review(false);
        self.studio.work.cast = None;
        self.studio.work.cast_job = None;
        self.studio.imports.clear();
        self.studio.work.project = None;
        self.studio.work.last = None;
        self.studio.work.duplicate = None;
        ui.set_import_step(0);
        ui.set_quick_audio(true);
        ui.set_multi(false);
        ui.set_duplicate_title(Default::default());
        ui.set_import_errors(Default::default());
        ui.set_import_cover(Default::default());
        ui.set_result_chapters(Default::default());
        ui.set_import_author(Default::default());
        ui.set_import_characters(0);
        ui.set_direct_file(Default::default());
        self.studio.message(ui, Default::default(), false);
        show_selection(ui, &[])
    }
    pub(super) fn workspace_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        let root = self.studio.root.clone();
        if self.connection_action(ui, action)? || self.translation_action(ui, action)? {
            return Ok(true);
        }
        match action {
            "audio-language" | "audio-engine" => {
                if action == "audio-language" {
                    self.restore_audio_voice(ui)
                } else {
                    ui.set_quick_labels(Default::default());
                    ui.set_quick_ids(Default::default());
                    ui.set_quick_voice(Default::default());
                }
                if ui.get_quick_engines().row_count() > 0 {
                    self.operation(ui, "quick-voices")?;
                }
            }
            "reset-input" => self.reset_input(ui),
            a if !self.demo
                && (a.starts_with("recent:")
                    || a.starts_with("project-")
                    || a == "duplicate-continue") =>
            {
                self.project_action(ui, a)?
            }
            a if a.starts_with("remove-input:") => {
                let index = a[13..].parse::<usize>()?;
                let mut paths = self.studio.imports.clone();
                ensure!(index < paths.len(), "Invalid input");
                paths.remove(index);
                if paths.is_empty() {
                    self.reset_input(ui)
                } else {
                    self.select_files(ui, paths)
                }
            }
            "edit-content" => {
                if let Some((path, _)) = &self.studio.work.project {
                    self.studio.next_project = Some(path.clone());
                    let library = path.parent().context("Invalid library")?.to_owned();
                    ui.invoke_studio_page(0);
                    self.handle(ui, Event::Browse(library));
                } else {
                    ui.set_quick_audio(false);
                    let result = self.operation(ui, "import");
                    ui.set_quick_audio(true);
                    result?;
                }
            }
            a if a.starts_with("preview-chapter:") || a.starts_with("rebuild-chapter:") => {
                let index = a
                    .split_once(':')
                    .context("Missing chapter")?
                    .1
                    .parse::<usize>()?
                    .checked_sub(1)
                    .context("Invalid chapter")?;
                let old = self.studio.work.last.clone().context("No result")?;
                let mut task = old.task()?;
                ensure!(index < task.book.chapters.len(), "Invalid chapter");
                if a.starts_with("preview") {
                    task.chapter = index;
                    task.scope = 0;
                    task.format = 0;
                    task.preview = true;
                    self.run_job(ui, true, move |ctx| task.run(ctx));
                } else {
                    let plan = Plan::build(old.recipe, &task.book, &old.edition, Some(index), &[])?;
                    self.studio
                        .work
                        .queue()?
                        .enqueue(plan.job(&task.book.title)?)?;
                    ui.set_import_step(2);
                    self.start_next(ui)?;
                }
            }
            "quick-preview" if self.studio.work.project.is_some() => {
                let (path, edition) = self.studio.work.project.as_ref().unwrap();
                let book = production::open_project(path)?;
                let mut task =
                    Plan::build(production::Recipe::capture(ui)?, &book, edition, None, &[])?
                        .task()?;
                task.preview = true;
                task.scope = 0;
                task.format = 0;
                self.run_job(ui, true, move |ctx| task.run(ctx));
            }
            "save-settings" => {
                let mut current = self.studio.defaults.clone();
                defaults::read(ui, &mut current);
                self.output_root(ui, Path::new(&current.storage.default_output_dir))?;
                preferences::save(&root, &current)?;
                settings(ui, &root)?;
                self.studio.defaults = current;
                self.audio_defaults(ui);
                if ui.get_import_step() == 0 {
                    self.apply_audio(ui);
                    ui.set_source_index(ui.get_default_source());
                }
                self.studio
                    .message(ui, tr(ui, "Đã lưu cài đặt", "Settings saved"), false);
            }
            "preview-settings" => {
                let lang = preferences::language_code(ui.get_default_source());
                let engine = quick::selected(&ui.get_engines(), ui.get_default_source(), 0)?;
                let opts = incoming::Audio {
                    destination: Default::default(),
                    format: 0,
                    stereo: false,
                    engine: engine.into(),
                    voice: String::new(),
                    markup: false,
                };
                let text = ui.get_pasted_text().to_string();
                ensure!(!text.trim().is_empty(), "Enter sample text");
                self.run_job(ui, true, move |ctx| {
                    incoming::preview(ctx, vec![], Some(text), lang, opts, false)
                });
            }
            "cache-clean" | "cache-info" => {
                let s = &self.studio.defaults.storage;
                let days = s.cache_retention_days;
                let gb = s.cache_limit_gb;
                let clean = action == "cache-clean";
                self.run_job(ui, false, move |ctx| {
                    let freed = clean
                        .then(|| jobs::clean_cache(&ctx.workspace, days, gb, true))
                        .transpose()?;
                    let (total, free) = jobs::cache_usage(&ctx.workspace)?;
                    Ok(Outcome::CacheUsage(total, free, freed))
                });
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
