use super::*;
use crate::{
    analysis::direct::{
        Edition, JOB_KIND, PendingRetry, ProviderSnapshot, RetryNeeded, TranslationPlan,
        TranslationSpec, approve_retry_job, find_active_job_for_book, format_glossary_entries,
        handle_job_error, parse_glossary_file_content, parse_glossary_lines,
        pending_retry_for_book, preset, recover_retry_for_job, style_preset_index,
        validate_source_epub, validate_style,
    },
    queue::{JobRecord, JobState},
};
use reader_ai::direct::RetryPart;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Draft {
    pub edition: Option<Box<Edition>>,
    pub position: (usize, usize),
    pub retry: Option<(usize, RetryPart)>,
    pub auto: bool,
    pub input: Option<Arc<analysis::Prepared>>,
    pub job_id: Option<i64>,
    pub auto_multi: Option<bool>,
    pub root: Option<PathBuf>,
}

impl Draft {
    fn display(&self, ui: &Studio) {
        let Some(e) = &self.edition else {
            ui.set_translation_ready(false);
            return;
        };
        if e.chapters.is_empty() {
            ui.set_translation_ready(false);
            return;
        }
        let i = self.position.0.min(e.chapters.len() - 1);
        let chapter = &e.chapters[i];
        if chapter.lines.is_empty() {
            ui.set_translation_ready(false);
            return;
        }
        let j = self.position.1.min(chapter.lines.len() - 1);
        let row = &chapter.lines[j];
        ui.set_translation_ready(true);
        ui.set_translation_rebuild(e.rebuild);
        ui.set_translation_file(
            e.output
                .as_ref()
                .map(|p| p.display().to_string().into())
                .unwrap_or_default(),
        );
        ui.set_translation_source(row.source.as_str().into());
        ui.set_translation_saved(row.item.text.as_str().into());
        ui.set_translation_draft(ui.get_translation_saved());
        ui.set_translation_location(
            format!(
                "{} · {}/{} · {}/{}",
                chapter.title,
                i + 1,
                e.chapters.len(),
                j + 1,
                chapter.lines.len()
            )
            .into(),
        );
        ui.set_translation_reason(row.item.reason.as_deref().unwrap_or_default().into());
        ui.set_translation_prev(i + j > 0);
        ui.set_translation_next(i + 1 < e.chapters.len() || j + 1 < chapter.lines.len());
        ui.set_translation_tokens(
            e.tokens
                .map(|t| format!("{t} token").into())
                .unwrap_or_default(),
        );
    }

    pub fn loaded(
        &mut self,
        ui: &Studio,
        input: Arc<analysis::Prepared>,
        title: String,
        source: Option<usize>,
        edition: Option<Box<Edition>>,
    ) {
        self.position = (0, 0);
        self.edition = edition;
        self.retry = None;
        self.job_id = None;
        self.auto_multi = None;
        ui.set_translation_retry(false);
        ui.set_translation_title(title.into());
        if let Some(i) = source {
            ui.set_source_index(i as i32);
        }
        ui.set_target_index(ui.get_default_target());
        ui.set_style_index(ui.get_prefs_translation_style());
        ui.set_style_prompt(ui.get_prefs_translation_prompt());
        ui.set_export_epub(ui.get_prefs_export_epub());
        ui.set_auto_audio(ui.get_default_auto());
        if let Some(e) = &self.edition {
            let locked = e.locked_glossary();
            if !locked.is_empty() {
                ui.set_glossary(format_glossary_entries(&locked).into());
            }
        }
        if let Some(root) = &self.root {
            let target = preferences::language_code(ui.get_target_index());
            if let Ok(Some(recovered)) = pending_retry_for_book(root, input.direct_key(), target) {
                self.job_id = Some(recovered.job_id);
                self.retry = Some((recovered.retry.0, recovered.retry.1));
                ui.set_translation_retry(true);
                ui.set_source_index(preferences::language_index(&recovered.source_language));
                ui.set_style_index(style_preset_index(recovered.style.preset));
                ui.set_style_prompt(
                    recovered
                        .style
                        .custom_prompt
                        .as_deref()
                        .unwrap_or_default()
                        .into(),
                );
                ui.set_export_epub(recovered.export_epub);
                ui.set_auto_audio(recovered.auto_audio);
                ui.set_translation_multi(recovered.multi_voice);
                ui.set_glossary(format_glossary_entries(&recovered.glossary).into());
            }
        }
        input.show(ui);
        self.input = Some(input);
        self.display(ui);
    }

    pub fn result(&mut self, ui: &Studio, e: Box<Edition>) {
        ui.set_translation_title(e.title.as_str().into());
        let locked = e.locked_glossary();
        if !locked.is_empty() {
            ui.set_glossary(format_glossary_entries(&locked).into());
        }
        self.edition = Some(e);
        self.position = (0, 0);
        self.retry = None;
        self.job_id = None;
        ui.set_translation_retry(false);
        self.display(ui);
    }
}

impl Reader {
    pub(crate) fn prepare_translation(&mut self, ui: &Studio, path: PathBuf) {
        self.studio.translation.root = Some(self.studio.root.clone());
        let target = preferences::language_code(ui.get_default_target());
        self.run_job(ui, true, move |ctx| {
            ensure!(
                path.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("epub")),
                "Select an EPUB"
            );
            let src = Arc::new(analysis::Prepared::open(&path, &ctx.workspace)?);
            let doc = validate_source_epub(src.direct_source()?)?;
            let source = doc.metadata().language.as_ref().and_then(|s| {
                LANGUAGES
                    .iter()
                    .position(|l| Some(*l) == s.split(['-', '_']).next())
            });
            let title = doc.metadata().title.clone().unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            let saved = Edition::load(&ctx.workspace, src.direct_key(), target)?
                .filter(|e| e.is_valid_for_source(src.direct_key()));
            Ok(Outcome::TranslationInput(
                src,
                title,
                source,
                saved.map(Box::new),
            ))
        });
    }

    /// Start a claimed durable translation job from `queue.sqlite3`.
    /// Called by the queue dispatcher (`tasks.rs`) immediately after `claim_next()`.
    pub(crate) fn start_translation_job(&mut self, ui: &Studio, job: &JobRecord) -> Result<()> {
        ensure!(job.kind == JOB_KIND, "Expected a translation job");
        ensure!(
            job.state == JobState::Running,
            "Translation job must be claimed before starting"
        );
        let q = self.studio.work.queue()?.clone();
        let id = job.id;
        let generation = job.generation;
        let plan = serde_json::from_str::<TranslationPlan>(&job.payload_json);

        self.studio.work.running = Some(job.clone());
        self.studio.work.updated = None;
        self.studio.translation.root = Some(self.studio.root.clone());
        self.studio.translation.job_id = Some(id);
        self.studio.translation.retry = None;
        self.studio.translation.auto_multi = plan.as_ref().ok().map(|p| p.multi_voice);
        ui.set_translation_retry(false);
        if ui.get_translation_title().is_empty() {
            ui.set_translation_title(job.title.as_str().into());
        }

        self.run_job(ui, true, move |ctx| {
            let run = || -> Result<Outcome> {
                let plan = plan?;
                let auto = plan.auto_audio;
                let edition = plan.run_queued(ctx, &q, id, generation)?;
                let result_json = edition
                    .output
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?;
                ensure!(
                    q.done(id, generation, result_json.as_deref())?,
                    "Task changed during translation"
                );
                Ok(Outcome::Translated(Box::new(edition), auto))
            };
            let result = run();
            if let Err(err) = &result {
                handle_job_error(&q, id, generation, ctx, err);
            }
            result
        });
        self.studio.work.refresh(ui)
    }

    pub(super) fn translation_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        if self.demo {
            return Ok(false);
        }
        let root = self.studio.root.clone();
        self.studio.translation.root = Some(root.clone());
        match action {
            #[cfg(windows)]
            "pick-translation" => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("EPUB", &["epub"])
                    .pick_file()
                {
                    self.prepare_translation(ui, p);
                }
            }
            "ai-project" if ui.get_panel() == 4 => {
                let book = self.books.get(self.selected).context("No book")?;
                let p = book.project_root()?.join("source/original.epub");
                ensure!(p.is_file(), "Select an EPUB");
                self.prepare_translation(ui, p);
            }
            #[cfg(windows)]
            "import-glossary" => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("TXT, CSV, TSV", &["csv", "txt", "tsv"])
                    .pick_file()
                {
                    let meta = fs::symlink_metadata(&path)?;
                    ensure!(
                        meta.is_file() && !meta.is_symlink() && meta.len() < 256 * 1024,
                        "Glossary too large or invalid"
                    );
                    let content = fs::read_to_string(&path)?;
                    let entries = parse_glossary_file_content(&content)?;
                    ui.set_glossary(format_glossary_entries(&entries).into());
                    ui.set_prefs_glossary_name(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .as_ref()
                            .into(),
                    );
                }
            }
            "direct-start" | "direct-retry" => {
                let Some(opts) = self.studio.connections.options(ui, 1) else {
                    ui.set_need_api(true);
                    return Ok(true);
                };
                ensure!(
                    opts.source_language != opts.target,
                    "Select a different language"
                );
                let auto = ui.get_auto_audio();
                let multi = ui.get_translation_multi();
                if auto
                    && multi
                    && (self.studio.connections.options(ui, 2).is_none()
                        || self.studio.connections.options(ui, 3).is_none())
                {
                    ui.set_need_api(true);
                    return Ok(true);
                }
                let input = self
                    .studio
                    .translation
                    .input
                    .clone()
                    .context("Select an EPUB")?;
                let export_epub = ui.get_export_epub();
                let output_dir = if export_epub {
                    let output = PathBuf::from(ui.get_prefs_output_dir().as_str());
                    self.output_root(ui, &output)?;
                    Some(output)
                } else {
                    None
                };
                let glossary = parse_glossary_lines(ui.get_glossary().as_str())?;
                let style = preset(ui.get_style_index(), ui.get_style_prompt().as_str());
                validate_style(&style)?;
                let provider = ProviderSnapshot::from_options(&opts, None)?;
                let expected_run_id = TranslationPlan::compute_run_id(
                    input.direct_key(),
                    opts.source_language,
                    opts.target,
                    &provider,
                    &style,
                    &glossary,
                )?;
                let q = self.studio.work.queue()?.clone();

                if action == "direct-retry" {
                    let existing = self
                        .studio
                        .translation
                        .job_id
                        .and_then(|id| q.get(id).ok().flatten())
                        .filter(|j| !j.state.is_terminal() && j.kind == JOB_KIND)
                        .or_else(|| {
                            find_active_job_for_book(
                                &q,
                                input.direct_key(),
                                opts.target,
                                Some(&expected_run_id),
                            )
                            .ok()
                            .flatten()
                        });
                    let retry = self
                        .studio
                        .translation
                        .retry
                        .map(|(ch, part)| RetryNeeded(ch, part))
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| recover_retry_for_job(&root, &q, j).ok().flatten())
                                .map(|rec| rec.retry)
                        })
                        .context("No failed request")?;

                    if let Some(job) = existing {
                        if let Err(err) =
                            approve_retry_job(&q, job.id, retry, Some(&expected_run_id))
                        {
                            if err.to_string().contains("settings changed") {
                                self.studio.translation.retry = None;
                                self.studio.translation.job_id = None;
                                ui.set_translation_retry(false);
                            }
                            return Err(err);
                        }
                        self.studio.translation.job_id = Some(job.id);
                        self.studio.translation.retry = None;
                        ui.set_translation_retry(false);
                        self.studio.work.refresh(ui)?;
                        self.start_next(ui)?;
                        return Ok(true);
                    }

                    // No active queue job remains (e.g. previous job was cancelled); enqueue a new
                    // durable job carrying this explicit one-use retry authorization.
                    self.studio.translation.retry = None;
                    ui.set_translation_retry(false);
                    let spec = TranslationSpec {
                        input,
                        options: opts,
                        connection_name: None,
                        style,
                        glossary,
                        export_epub,
                        output_dir,
                        auto_audio: auto,
                        multi_voice: multi,
                        retry: Some(PendingRetry::from(retry)),
                    };
                    self.run_job(ui, true, move |ctx| {
                        let (plan, total) = TranslationPlan::prepare(&spec, ctx)?;
                        let _ = plan.enqueue(&q, total)?;
                        Ok(Outcome::Enqueued(vec![]))
                    });
                    return Ok(true);
                }

                // "direct-start": check for an existing non-terminal job for the same config first
                // so we never silently auto-resend an uncertain AI request.
                if let Some(existing) = find_active_job_for_book(
                    &q,
                    input.direct_key(),
                    opts.target,
                    Some(&expected_run_id),
                )? {
                    self.studio.translation.job_id = Some(existing.id);
                    match existing.state {
                        JobState::NeedsAttention => {
                            if let Some(recovered) = recover_retry_for_job(&root, &q, &existing)? {
                                self.studio.translation.retry =
                                    Some((recovered.retry.0, recovered.retry.1));
                                ui.set_translation_retry(true);
                                self.studio.work.refresh(ui)?;
                                return Err(anyhow::Error::new(recovered.retry));
                            }
                            q.resume(existing.id)?;
                            self.studio.work.refresh(ui)?;
                            self.start_next(ui)?;
                            return Ok(true);
                        }
                        JobState::Paused => {
                            if let Some(recovered) = recover_retry_for_job(&root, &q, &existing)?
                                && recovered.uncertain
                            {
                                self.studio.translation.retry =
                                    Some((recovered.retry.0, recovered.retry.1));
                                ui.set_translation_retry(true);
                                self.studio.work.refresh(ui)?;
                                return Err(anyhow::Error::new(recovered.retry));
                            }
                            q.resume(existing.id)?;
                            self.studio.work.refresh(ui)?;
                            self.start_next(ui)?;
                            return Ok(true);
                        }
                        JobState::Queued | JobState::Running => {
                            self.studio.work.refresh(ui)?;
                            self.start_next(ui)?;
                            return Ok(true);
                        }
                        _ => {}
                    }
                }

                self.studio.translation.retry = None;
                ui.set_translation_retry(false);
                let spec = TranslationSpec {
                    input,
                    options: opts,
                    connection_name: None,
                    style,
                    glossary,
                    export_epub,
                    output_dir,
                    auto_audio: auto,
                    multi_voice: multi,
                    retry: None,
                };
                self.run_job(ui, true, move |ctx| {
                    let (plan, total) = TranslationPlan::prepare(&spec, ctx)?;
                    let job = plan.enqueue(&q, total)?;
                    if job.state == JobState::NeedsAttention
                        && let Some(recovered) = recover_retry_for_job(&ctx.workspace, &q, &job)?
                    {
                        return Err(anyhow::Error::new(recovered.retry));
                    }
                    Ok(Outcome::Enqueued(vec![]))
                });
            }
            "edition-prev" | "edition-next" | "edition-save" => {
                let draft = &mut self.studio.translation;
                let e = draft.edition.as_mut().context("Missing translation")?;
                let (i, j) = draft.position;
                if action == "edition-save" {
                    let mut updated = e.clone();
                    updated.set_text(i, j, ui.get_translation_draft().to_string())?;
                    updated.save(&root)?;
                    *e = updated;
                } else {
                    ensure!(
                        ui.get_translation_draft() == ui.get_translation_saved(),
                        "Save or discard changes first"
                    );
                    if action == "edition-prev" && ui.get_translation_prev() {
                        draft.position = if j > 0 {
                            (i, j - 1)
                        } else {
                            (i - 1, e.chapters[i - 1].lines.len() - 1)
                        };
                    } else if action == "edition-next" && ui.get_translation_next() {
                        draft.position = if j + 1 < e.chapters[i].lines.len() {
                            (i, j + 1)
                        } else {
                            (i + 1, 0)
                        };
                    }
                }
                draft.display(ui);
            }
            "edition-export" | "edition-audio" | "edition-auto" => {
                ensure!(
                    !ui.get_translation_dirty()
                        && ui.get_translation_draft() == ui.get_translation_saved(),
                    "Save or discard changes first"
                );
                let mut edition = self
                    .studio
                    .translation
                    .edition
                    .clone()
                    .context("Missing translation")?;
                if action == "edition-export" {
                    let output = PathBuf::from(ui.get_prefs_output_dir().as_str());
                    self.output_root(ui, &output)?;
                    self.run_job(ui, true, move |ctx| {
                        // Auto-save the latest edition before exporting EPUB.
                        edition.save(&ctx.workspace)?;
                        edition.export(&output, edition.rebuild)?;
                        edition.save(&ctx.workspace)?;
                        Ok(Outcome::Translated(edition, false))
                    });
                } else {
                    let auto = action == "edition-auto";
                    ensure!(
                        edition.can_narrate_without_rebuild_review(),
                        "Review EPUB layout before rebuilding"
                    );
                    let multi = if auto {
                        self.studio
                            .translation
                            .auto_multi
                            .take()
                            .unwrap_or_else(|| ui.get_translation_multi())
                    } else {
                        false
                    };
                    ui.set_translation_multi(auto && multi);
                    self.studio.translation.auto = auto;
                    // Auto-save latest edition and render a private staging copy without mutating
                    // the public output path; a tampered public file is never used as a TTS source.
                    self.run_job(ui, true, move |ctx| {
                        edition.save(&ctx.workspace)?;
                        let folder = ctx.workspace.join("editions").join(edition.hash.as_str());
                        let path = edition.export_to(&folder, edition.rebuild)?;
                        Ok(Outcome::NarrateEdition(path, edition.target.clone()))
                    });
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
