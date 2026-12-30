use super::*;
use crate::{
    casting::{self, Cast},
    production::{Recipe, open_project},
    queue::{AttentionKind, CheckpointInput, JobFailure, JobLane, JobRecord, NewJob, Queue},
};

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Approval {
    Prescan(i64),
    Analysis(i64),
    Reconciliation(i64),
    Repair(i64),
    Voice(i64),
}
impl Approval {
    fn script(self) -> Option<reader_pipeline::Retry> {
        use reader_pipeline::{Phase, Retry};
        let (phase, attempt) = match self {
            Self::Prescan(n) => (Phase::Prescan, n),
            Self::Analysis(n) => (Phase::Analysis, n),
            Self::Reconciliation(n) => (Phase::Reconciliation, n),
            Self::Repair(attempt) => return Some(Retry::Repair { attempt }),
            Self::Voice(_) => return None,
        };
        Some(Retry::Resend { phase, attempt })
    }
    fn required(error: &anyhow::Error) -> Option<Self> {
        use reader_ai::AiError;
        use reader_pipeline::{Phase, PipelineError};
        match error.downcast_ref::<PipelineError>() {
            Some(PipelineError::Request {
                phase,
                source: AiError::NeedsConfirmation(n),
            }) => match phase {
                Phase::Prescan => Some(Self::Prescan(*n)),
                Phase::Analysis => Some(Self::Analysis(*n)),
                Phase::Reconciliation => Some(Self::Reconciliation(*n)),
                _ => None,
            },
            Some(PipelineError::Request {
                source: AiError::NeedsRepair(n),
                ..
            }) => Some(Self::Repair(*n)),
            _ => match error.downcast_ref::<AiError>() {
                Some(AiError::NeedsConfirmation(n)) => Some(Self::Voice(*n)),
                _ => None,
            },
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Request {
    #[serde(default)]
    approval: Option<Approval>,
    recipe: Recipe,
    policy: i32,
    analysis: String,
    voices: String,
    project: Option<PathBuf>,
    source: Option<PathBuf>,
    identity: String,
}
pub(super) fn translated_job(
    ctx: &ContextJob,
    path: PathBuf,
    recipe: Recipe,
    profiles: (String, String),
    policy: i32,
    title: &str,
) -> Result<NewJob> {
    let input = analysis::Prepared::open(&path, &ctx.workspace)?;
    let req = Request {
        approval: None,
        recipe,
        policy,
        analysis: profiles.0,
        voices: profiles.1,
        source: Some(path),
        project: None,
        identity: input.direct_key().into(),
    };
    let mut job = NewJob::new("ensemble", JobLane::Ai, title, serde_json::to_string(&req)?);
    job.dedupe_key = Some(ensemble_key(&req.identity, &req.recipe)?);
    job.total_units = req
        .recipe
        .chapters
        .as_ref()
        .map_or(0, |ids| ids.len() as u32);
    job.project_id = req.identity;
    job.subtitle = req.recipe.engine;
    Ok(job)
}
fn ensemble_key(identity: &str, recipe: &Recipe) -> Result<String> {
    if let Some(l) = &recipe.series {
        return Ok(format!(
            "ensemble-{identity}-{}",
            reader_ai::fingerprint(&[json!(l), json!(recipe.chapters)])?
        ));
    }
    match &recipe.chapters {
        Some(ids) => Ok(format!(
            "ensemble-{identity}-{}",
            reader_ai::fingerprint(&[json!(ids)])?
        )),
        None => Ok(format!("ensemble-{identity}")),
    }
}

pub(super) fn settings(job: &JobRecord) -> Result<(Recipe, (String, String), i32)> {
    let r: Request = serde_json::from_str(&job.payload_json)?;
    Ok((r.recipe, (r.analysis, r.voices), r.policy))
}

pub(super) fn provider(options: &analysis::Options) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!(
            "{}\0{}\0{}\0{}",
            options.endpoint, options.model, options.streaming, options.schema
        ))
    )
}
fn remember(
    q: &Queue,
    j: &JobRecord,
    phase: &str,
    hash: &str,
    project: &Path,
    cast: Option<&Cast>,
) -> Result<()> {
    let detail = cast.map(serde_json::to_string).transpose()?;
    ensure!(
        q.record_checkpoint(
            j.id,
            j.generation,
            CheckpointInput {
                phase,
                chapter_id: 0,
                unit_id: "book",
                input_hash: hash,
                artifact_ref: &project.display().to_string(),
                detail_json: detail.as_deref()
            }
        )?,
        "Task changed"
    );
    Ok(())
}
fn load_cast(q: &Queue, id: i64) -> Result<Option<Cast>> {
    q.checkpoints(id)?
        .into_iter()
        .rev()
        .find(|r| r.phase == "voices")
        .map(|r| serde_json::from_str(&r.detail_json).map_err(Into::into))
        .transpose()
}
impl Request {
    fn run(
        self,
        ctx: &ContextJob,
        q: &Queue,
        job: &JobRecord,
        mut a: analysis::Options,
        mut v: analysis::Options,
    ) -> Result<Outcome> {
        ensure!(
            provider(&a) == self.analysis && provider(&v) == self.voices,
            "API connection changed. Restore the selected connection to continue."
        );
        let lang = *LANGUAGES
            .iter()
            .find(|&&s| s == self.recipe.language)
            .context("Invalid language")?;
        a.source_language = lang;
        v.source_language = lang;
        v.target = lang;
        a.send_address = false;
        let script_retry = self.approval.and_then(Approval::script);
        let voice_retry = match self.approval {
            Some(Approval::Voice(n)) => Some(n),
            _ => None,
        };
        let previous = load_cast(q, job.id)?;
        let saved = q
            .checkpoints(job.id)?
            .into_iter()
            .find(|r| r.phase == "script");
        let project = if let Some(checkpoint) = saved {
            PathBuf::from(checkpoint.artifact_ref)
        } else {
            let p = if let Some(path) = self.project {
                let book = open_project(&path)?;
                ensure!(book.revision_digest()? == self.identity, "Project changed");
                if book.can_direct(&ctx.workspace) {
                    path
                } else {
                    casting::analyze(
                        ctx,
                        analysis::Prepared::from_book(book, &ctx.workspace)?
                            .for_audio(self.recipe.chapters.as_deref())?,
                        a.clone(),
                        script_retry,
                    )?
                }
            } else {
                let input = analysis::Prepared::open(
                    self.source.as_deref().context("No file")?,
                    &ctx.workspace,
                )?;
                ensure!(input.direct_key() == self.identity, "Source changed");
                casting::analyze(
                    ctx,
                    input.for_audio(self.recipe.chapters.as_deref())?,
                    a.clone(),
                    script_retry,
                )?
            };
            remember(q, job, "script", &self.identity, &p, None)?;
            p
        };
        ctx.control.checkpoint()?;
        ensure!(
            q.attach_project(job.id, job.generation, &project)?,
            "Task changed"
        );
        ctx.activity(AudioPhase::Casting);
        let result = casting::select(
            ctx,
            project,
            self.recipe,
            (&a, &v),
            self.policy,
            previous.as_ref(),
            voice_retry,
        )?;
        let Outcome::AutoCast(cast) = result else {
            return Ok(result);
        };
        remember(q, job, "voices", &self.identity, &cast.project, Some(&cast))?;
        if !cast.ready() {
            let n = cast.roles.iter().filter(|r| r.voice.is_none()).count();
            ensure!(
                q.fail(
                    job.id,
                    job.generation,
                    JobFailure::needs_attention(
                        AttentionKind::MissingVoices,
                        format!("{n} · {}", ctx.local("Giọng còn thiếu", "Missing voices"))
                    )
                )?,
                "Task changed"
            );
            return Ok(Outcome::AutoCast(cast));
        }
        let plan = cast.build(&ctx.workspace)?;
        if plan.recipe.series.is_some() {
            let mut child = plan.job(&job.title)?;
            // Different volumes can have identical display titles. Reserve outputs
            // of pending jobs, including a previous volume still being rendered.
            let reserved = q
                .snapshot()?
                .jobs
                .into_iter()
                .filter(|j| j.kind == "audio" && !j.state.is_terminal())
                .filter_map(|j| {
                    serde_json::from_str::<production::Plan>(&j.payload_json)
                        .ok()
                        .map(|p| p.destination)
                })
                .collect::<Vec<_>>();
            if reserved.contains(&plan.destination) {
                let book = open_project(&plan.project)?;
                child =
                    production::Plan::build(plan.recipe, &book, &plan.edition, None, &reserved)?
                        .job(&job.title)?;
            }
            ensure!(
                q.done_with_child(job.id, job.generation, None, Some(&child))?,
                "Task changed"
            );
            return Ok(Outcome::Enqueued(vec![]));
        }
        let _ = ctx.control.tts_job.set(super::tasks::tts_key(job));
        let path = plan.run(ctx)?;
        ensure!(
            q.done(job.id, job.generation, Some(&serde_json::to_string(&path)?))?,
            "Task changed"
        );
        Ok(Outcome::Produced(Box::new(plan), path))
    }
}
impl Reader {
    fn enqueue_cast(&mut self, ui: &Studio) -> Result<()> {
        let (Some(a), Some(v)) = (
            self.studio.connections.options(ui, 2),
            self.studio.connections.options(ui, 3),
        ) else {
            ui.set_need_api(true);
            return Ok(());
        };
        if ui.get_quick_engines().row_count() == 0 {
            return self.operation(ui, "install-models");
        }
        let recipe = Recipe::capture(ui)?;
        self.output_root(ui, &recipe.folder)?;
        let q = self.studio.work.queue()?.clone();
        let sources = self.studio.imports.clone();
        let selections = self.studio.epub.selected.clone();
        let project = self.studio.work.project.clone();
        let title = ui.get_import_title().to_string();
        let policy = ui.get_missing_policy();
        let batch = sources.len() > 1;
        if batch {
            ui.invoke_studio_page(11)
        }
        self.studio.work.preparing(ui);
        ui.set_creating(true);
        self.run_job(ui, true, move |ctx| {
            let mut jobs = Vec::new();
            let mut errors = Vec::new();
            let mut add = |project: Option<PathBuf>,
                           source: Option<PathBuf>,
                           identity: String,
                           title: String,
                           recipe: &Recipe|
             -> Result<()> {
                let mut recipe = recipe.clone();
                if let Some(path) = project.as_ref().or(source.as_ref()) {
                    recipe.select_chapters(path, &selections)?;
                }
                crate::series::bind(&ctx.workspace, &mut recipe, &identity, project.as_deref())?;
                let req = Request {
                    approval: None,
                    recipe,
                    analysis: provider(&a),
                    voices: provider(&v),
                    project: project.clone(),
                    source,
                    identity: identity.clone(),
                    policy,
                };
                let mut job =
                    NewJob::new("ensemble", JobLane::Ai, title, serde_json::to_string(&req)?);
                job.project_id =
                    project.map_or_else(|| identity.clone(), |p| p.display().to_string());
                job.dedupe_key = Some(ensemble_key(&identity, &req.recipe)?);
                job.total_units = req
                    .recipe
                    .chapters
                    .as_ref()
                    .map_or(0, |ids| ids.len() as u32);
                job.subtitle = req.recipe.engine;
                jobs.push(job);
                Ok(())
            };
            if let Some((p, edition)) = project {
                let book = open_project(&p)?;
                ensure!(
                    edition == "original"
                        || book
                            .chapters
                            .iter()
                            .all(|c| c.source_language.split('-').next() == Some(edition.as_str())),
                    "Open the saved translation before casting"
                );
                add(Some(p), None, book.revision_digest()?, title, &recipe)?;
            } else {
                for src in sources {
                    ctx.control.checkpoint()?;
                    match recipe
                        .for_source(&src, batch)
                        .and_then(|r| Ok((analysis::Prepared::open(&src, &ctx.workspace)?, r)))
                    {
                        Ok((input, book_recipe)) => {
                            let title = src
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            add(
                                None,
                                Some(src),
                                input.direct_key().into(),
                                title,
                                &book_recipe,
                            )?;
                        }
                        Err(err) => errors.push(err.to_string()),
                    }
                }
            }
            ensure!(
                !jobs.is_empty(),
                "{}",
                errors.first().map_or("Select a book", String::as_str)
            );
            q.enqueue_batch(&jobs)?;
            Ok(Outcome::Enqueued(errors))
        });
        Ok(())
    }
    pub(super) fn start_ensemble(&mut self, ui: &Studio, job: JobRecord) -> Result<()> {
        let q = self.studio.work.queue()?.clone();
        let a = self.studio.connections.options(ui, 2);
        let v = self.studio.connections.options(ui, 3);
        ui.set_creating(true);
        self.studio.work.note(ui, 0, AudioPhase::Analyzing);
        self.run_job(ui,true,move|ctx|{
            let req:Request=serde_json::from_str(&job.payload_json)?;
            let result=req.run(ctx,&q,&job,a.context("Set up API")?,v.context("Set up API")?);
            if let Err(e)=&result && let Some(approval)=Approval::required(e) {
                let detail=serde_json::to_string(&approval)?;
                let message=ctx.local("Yêu cầu trước có thể đã tới nhà cung cấp. Gửi lại có thể tốn thêm token.","A previous request may have reached the provider. Resending may use additional tokens.");
                if q.record_checkpoint(job.id,job.generation,CheckpointInput{phase:"pending",chapter_id:0,unit_id:"approval",input_hash:"attempt",artifact_ref:"",detail_json:Some(&detail)})?{
                    q.fail(job.id,job.generation,JobFailure::ai_uncertain(message))?;
                }
            }
            result
        });
        Ok(())
    }
    pub(super) fn approve_ensemble(&self, job: &JobRecord) -> Result<()> {
        let q = self.studio.work.queue()?;
        ensure!(
            job.kind == "ensemble"
                && job.state == queue::JobState::NeedsAttention
                && job.attention_kind == Some(AttentionKind::AiUncertain),
            "No pending request"
        );
        let mut req: Request = serde_json::from_str(&job.payload_json)?;
        let pending = q
            .checkpoints(job.id)?
            .into_iter()
            .find(|c| c.phase == "pending")
            .context("No pending request")?;
        req.approval = Some(serde_json::from_str(&pending.detail_json)?);
        ensure!(
            q.update_payload(job.id, job.generation, &serde_json::to_string(&req)?)?,
            "Task changed"
        );
        ensure!(
            q.resolve_ai_uncertain(
                job.id,
                job.generation + 1,
                queue::AiUncertainDecision::ConfirmRetry
            )?,
            "Task changed"
        );
        Ok(())
    }
    pub(super) fn reopen_ensemble(&mut self, ui: &Studio, id: i64) -> Result<()> {
        ensure!(!ui.get_busy(), "Wait for the active task");
        let cast = load_cast(self.studio.work.queue()?, id)?.context("Missing cast")?;
        let job = self.studio.work.queue()?.get(id)?.context("No task")?;
        self.studio.work.cast_job = (!job.state.is_terminal()).then_some(id);
        self.studio.work.project = Some((cast.project.clone(), cast.edition.clone()));
        self.show_ensemble(ui, cast);
        ui.invoke_studio_page(1);
        ui.set_cast_review(true);
        Ok(())
    }
    pub(super) fn show_ensemble(&mut self, ui: &Studio, cast: Cast) {
        let role = |r: &casting::Choice| {
            if r.name.is_empty() {
                tr(ui, "Người kể", "Narrator")
            } else {
                role_label(ui, &r.name, &r.name)
            }
        };
        ui.set_cast_voices(model(
            cast.labels.iter().map(|v| v.as_str().into()).collect(),
        ));
        ui.set_cast_members(model(
            cast.roles
                .iter()
                .map(|r| CastMember {
                    role: role(r),
                    description: r.description.as_str().into(),
                    selected: r.voice.map_or(-1, |i| i as i32),
                    lead: r.lead,
                    near: r.near,
                    locked: r.locked,
                })
                .collect(),
        ));
        ui.set_missing_lead(cast.roles.iter().any(|r| r.lead && r.voice.is_none()));
        ui.set_missing_groups(model(
            cast.roles
                .iter()
                .filter(|r| r.voice.is_none())
                .map(|r| MissingVoiceGroup {
                    title: role(r),
                    traits: r.description.as_str().into(),
                    role_badge: if r.lead {
                        tr(ui, "Vai chính", "Main role")
                    } else {
                        tr(ui, "Vai phụ", "Supporting role")
                    },
                    lead: r.lead,
                })
                .collect(),
        ));
        if let Ok(book) = open_project(&cast.project) {
            ui.set_import_title(book.title.into());
            ui.set_import_chapters(
                cast.recipe
                    .chapters
                    .as_ref()
                    .map_or(book.chapters.len(), Vec::len) as i32,
            );
        }
        ui.set_import_step(2);
        ui.set_multi(true);
        ui.set_cast_review(cast.ready());
        self.studio.work.cast = Some(cast);
    }
    fn save_cast_selection(&mut self, ui: &Studio, cast: Cast) -> Result<()> {
        let work = &self.studio.work;
        let Some(id) = work.cast_job else {
            cast.build(&self.studio.root)?;
            self.show_ensemble(ui, cast);
            ui.set_cast_review(true);
            return Ok(());
        };
        let old = work.cast.as_ref().context("Missing cast")?;
        ensure!(
            work.queue()?.edit_cast(
                id,
                &serde_json::to_string(old)?,
                &serde_json::to_string(&cast)?
            )?,
            "Cast changed. Reopen the task."
        );
        self.show_ensemble(ui, cast);
        ui.set_cast_review(true);
        Ok(())
    }
    pub(super) fn ensemble_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        if self.demo || ui.get_panel() != 1 {
            return Ok(false);
        }
        if action == "review-source" && ui.get_multi() {
            self.enqueue_cast(ui)?;
            return Ok(true);
        }
        if !action.starts_with("cast-") || self.studio.work.cast.is_none() {
            return Ok(false);
        }
        let mut cast = self.studio.work.cast.clone().context("Missing cast")?;
        match action {
            "cast-back" => ui.set_cast_review(false),
            "cast-review" => ui.set_cast_review(true),
            "cast-add" if cast.recipe.engine.starts_with("tts:") => {
                ui.set_source_index(preferences::language_index(&cast.recipe.language));
                ui.set_quick_engine_index(quick::index(
                    ui,
                    ui.get_source_index(),
                    &cast.recipe.engine,
                ));
                ui.set_return_page(1);
                ui.invoke_navigate(7);
                self.tts_command(ui, "audio-voices:")?;
            }
            "cast-add" => ui.invoke_navigate(4),
            "cast-match" => {
                let Some(id) = self.studio.work.cast_job else {
                    self.studio.work.project = Some((cast.project.clone(), cast.edition.clone()));
                    ui.set_source_index(preferences::language_index(&cast.recipe.language));
                    self.apply_audio(ui);
                    ui.set_quick_engine_index(quick::index(
                        ui,
                        ui.get_source_index(),
                        &cast.recipe.engine,
                    ));
                    self.enqueue_cast(ui)?;
                    return Ok(true);
                };
                self.studio.work.queue()?.resume(id)?;
                ui.set_cast_review(false);
                self.start_next(ui)?;
            }
            "cast-reuse" => {
                cast.review_legacy(&self.studio.root)?;
                cast.reuse()?;
                self.save_cast_selection(ui, cast)?;
            }
            "cast-create" => {
                let q = self.studio.work.queue()?.clone();
                let id = self.studio.work.cast_job;
                self.run_job(ui, true, move |ctx| {
                    let plan = cast.build(&ctx.workspace)?;
                    let title = open_project(&cast.project)?.title;
                    q.enqueue(plan.job(&title)?)?;
                    if let Some(id) = id {
                        q.cancel(id)?;
                    }
                    Ok(Outcome::Enqueued(vec![]))
                });
                ui.set_cast_review(false);
                ui.set_missing_groups(Default::default());
            }
            s if s.starts_with("cast-pick:") => {
                let (role, voice) = s[10..].split_once(':').context("Invalid selection")?;
                let i = role.parse::<usize>()?;
                let k = voice.parse::<usize>()?;
                ensure!(k < cast.ids.len() && i < cast.roles.len(), "Unknown role");
                ensure!(
                    !cast.roles.iter().enumerate().any(|(j, r)| i != j
                        && (cast.roles[i].lead || r.lead)
                        && r.voice == Some(k)),
                    "Choose a distinct voice for main roles"
                );
                let r = &mut cast.roles[i];
                r.voice = Some(k);
                r.near = false;
                r.locked = true;
                self.save_cast_selection(ui, cast)?;
            }
            s if s.starts_with("cast-listen:") => {
                let role = cast
                    .roles
                    .get(s[12..].parse::<usize>()?)
                    .context("Unknown role")?;
                let id = cast
                    .ids
                    .get(role.voice.context("No voice")?)
                    .context("Unknown voice")?
                    .clone();
                let mut book = open_project(&cast.project)?;
                if cast.recipe.chapters.is_some() {
                    cast.recipe.filter_book(&mut book)?;
                }
                let sample = book
                    .read_parts(
                        book.chapters.first().context("Empty book")?.id,
                        &cast.edition,
                    )?
                    .0
                    .into_iter()
                    .find(|r| !r.source.trim().is_empty())
                    .context("No sample")?
                    .source
                    .chars()
                    .take(200)
                    .collect();
                let opts = incoming::Audio {
                    engine: cast.recipe.engine,
                    cuda: cast.recipe.cuda,
                    voice: id,
                    format: 0,
                    stereo: false,
                    markup: false,
                    destination: Default::default(),
                };
                self.run_job(ui, true, move |ctx| {
                    incoming::preview(
                        ctx,
                        vec![],
                        Some(sample),
                        &cast.recipe.language,
                        opts,
                        false,
                        None,
                    )
                });
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
