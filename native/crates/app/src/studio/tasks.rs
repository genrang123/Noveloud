use super::*;
use crate::{
    production::{self, Batch, Plan, Recipe},
    queue::{AttentionKind, JobRecord, JobState, ProgressUpdate, Queue},
};
use reader_tts_api::ledger::Ledger;

mod activity;
#[cfg(test)]
mod tests;

#[test]
fn old_identity_pause_offers_normal_resume_and_no_review() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (ui, reader, _) = super::translation::tests::make_test_reader(tmp.path())?;
    let q = reader.studio.work.queue()?.clone();
    let mut job = queue::NewJob::new("ensemble", queue::JobLane::Ai, "Volume 2", "{}");
    job.project_id = "saved".into();
    q.enqueue(job)?;
    let active = q.claim_next()?.unwrap();
    assert!(q.fail(
        active.id,
        active.generation,
        queue::JobFailure::needs_attention(AttentionKind::Other, crate::series::LEGACY_REVIEW)
    )?);
    reader.studio.work.refresh(&ui)?;
    let row = ui.get_tasks().row_data(0).unwrap();
    assert_eq!(row.state, "needs_attention");
    assert_ne!(row.detail, crate::series::LEGACY_REVIEW);
    assert!(q.resume(active.id)?);
    assert_eq!(q.claim_next()?.unwrap().id, active.id);
    Ok(())
}

#[test]
fn cancelled_ensemble_never_inherits_pending_actions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (ui, mut reader, _) = super::translation::tests::make_test_reader(tmp.path())?;
    let q = reader.studio.work.queue()?.clone();
    for kind in [AttentionKind::AiUncertain, AttentionKind::MissingVoices] {
        let mut job = queue::NewJob::new("ensemble", queue::JobLane::Ai, "Same book", "{}");
        job.project_id = "book".into();
        q.enqueue(job)?;
        let active = q.claim_next()?.unwrap();
        let failure = if kind == AttentionKind::AiUncertain {
            queue::JobFailure::ai_uncertain("old warning")
        } else {
            queue::JobFailure::needs_attention(kind, "old warning")
        };
        assert!(q.fail(active.id, active.generation, failure)?);
        reader.studio.work.refresh(&ui)?;
        let pending = ui.get_tasks().row_data(0).unwrap();
        assert_eq!(
            pending.state,
            if kind == AttentionKind::AiUncertain {
                "resend"
            } else {
                "needs_attention"
            }
        );
        reader.queue_command(&ui, &format!("cancel:{}", active.id))?;
        reader.queue_command(&ui, &format!("resend:{}", active.id))?;
        assert_eq!(q.get(active.id)?.unwrap().state, JobState::Cancelled);
        assert!(ui.get_tasks().iter().all(|r| r.state == "cancelled"
            && !r.current
            && r.detail.is_empty()
            && r.progress == 0.0
            && !r.replace
            && r.tts_attempt.is_empty()));
        assert_eq!(ui.get_pending_count(), 0);
    }
    Ok(())
}

#[test]
fn refresh_reuses_ledger_but_rechecks_approval_for_each_job() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let tmp = tempfile::tempdir()?;
    let work = Work::open(tmp.path(), &ui);
    let q = work.queue()?;
    let opens = std::cell::Cell::new(0);
    let open = |root: &Path| {
        opens.set(opens.get() + 1);
        Ledger::open(root)
    };
    for engine in ["tts:unknown", "tts:hung", "tts:recover", "tts:crash"] {
        let mut job = queue::NewJob::new(
            "audio",
            queue::JobLane::Audio,
            engine,
            r#"{"engine":"tts:1"}"#,
        );
        job.subtitle = engine.into();
        q.enqueue(job)?;
    }
    work.refresh_with_ledger(&ui, |_, _| None, open)?;
    assert_eq!(opens.get(), 0);

    let fail_next = || -> Result<String> {
        let job = q.claim_next()?.unwrap();
        assert!(q.fail(
            job.id,
            job.generation,
            queue::JobFailure::needs_attention(AttentionKind::Other, "Check speech")
        )?);
        Ok(tts_key(&job))
    };
    let mut worker = Ledger::open(tmp.path())?;
    let unknown = fail_next()?;
    let first = worker.begin(&unknown, "part")?;
    worker.failed(first, &reader_tts_api::Failure::Uncertain)?;
    let hung = worker.begin(&fail_next()?, "part")?;
    let recover = fail_next()?;
    let remote = worker.begin(&recover, "part")?;
    worker.failed(remote, &reader_tts_api::Failure::Uncertain)?;
    let crash = worker.begin(&fail_next()?, "part")?;
    let db = rusqlite::Connection::open(tmp.path().join("tts.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE tts_async_tasks(job, part, slot, attempt, state, updated_at_ms)",
    )?;
    db.execute(
        "INSERT INTO tts_async_tasks VALUES (?1, 'part', 0, ?2, 'created', 1)",
        rusqlite::params![recover, remote],
    )?;

    // The pending worker is still live for the second row but gone by the fourth.
    let mut worker = Some(worker);
    work.refresh_with_ledger(
        &ui,
        |_, engine| {
            if engine == "tts:crash" {
                drop(worker.take());
            }
            None
        },
        open,
    )?;
    let check = |expected: [Option<i64>; 4]| {
        let rows = ui.get_tasks();
        assert_eq!(rows.row_count(), expected.len());
        for (row, id) in rows.iter().zip(expected) {
            assert_eq!(
                row.tts_attempt.as_str(),
                id.map(|n| n.to_string()).unwrap_or_default()
            );
        }
    };
    assert_eq!(opens.get(), 1);
    check([Some(first), None, None, Some(crash)]);

    Ledger::open(tmp.path())?.approve(&unknown, first)?;
    work.refresh_with_ledger(&ui, |_, _| None, open)?;
    assert_eq!(opens.get(), 2);
    check([None, Some(hung), None, Some(crash)]);
    Ok(())
}

#[derive(Default)]
pub(crate) struct Work {
    activity: activity::Activity,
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
    replacement: Option<(i64, i64, Vec<String>)>,
}
impl Work {
    pub fn queue(&self) -> Result<&Queue> {
        self.queue.as_ref().context("Task database unavailable")
    }
    pub fn refresh(&self, ui: &Studio) -> Result<()> {
        // Open lazily for speech jobs, and retry a failed open on the next refresh.
        let mut store = None;
        self.refresh_with_services(ui, |root, engine| {
            let db = store.get_or_insert_with(|| reader_tts_api::store::Store::open(root));
            Some(db.as_ref().ok()?.resolve(engine).ok()?.label())
        })
    }

    fn refresh_with_services(
        &self,
        ui: &Studio,
        resolve: impl FnMut(&Path, &str) -> Option<String>,
    ) -> Result<()> {
        self.refresh_with_ledger(ui, resolve, Ledger::open)
    }

    fn refresh_with_ledger(
        &self,
        ui: &Studio,
        mut resolve: impl FnMut(&Path, &str) -> Option<String>,
        mut open_ledger: impl FnMut(&Path) -> Result<Ledger>,
    ) -> Result<()> {
        ui.set_can_append_epub(
            !self.exit
                && self.running.as_ref().is_some_and(|j| {
                    matches!(
                        j.kind.as_str(),
                        "audio" | "ensemble" | analysis::direct::JOB_KIND
                    )
                }),
        );
        let snapshot = self.queue()?.snapshot()?;
        ui.set_pending_count(snapshot.counts.badge_count() as i32);
        let mut tasks = Vec::new();
        let mut predecessors = std::collections::BTreeMap::new();
        let mut queued_volumes = Vec::new();
        let mut states =
            std::collections::HashMap::<String, (SharedString, bool, bool, bool, bool)>::new();
        let mut services = std::collections::HashMap::new();
        let mut ledger = None;
        for job in snapshot.jobs {
            let link = crate::series::job_link(&job);
            let current = job.state == JobState::Running
                && self.running.as_ref().is_some_and(|r| r.id == job.id);
            // Old queue rows retain the last error for diagnostics after cancellation.
            let cancelled = job.state == JobState::Cancelled;
            if job.lane == queue::JobLane::Ai
                && !cancelled
                && job.state != JobState::Completed
                && let Some(l) = &link
            {
                let first = predecessors.entry(l.id).or_insert(l.number);
                *first = (*first).min(l.number);
                if job.state == JobState::Queued {
                    queued_volumes.push((tasks.len(), l.id, l.number));
                }
            }
            let attention = (job.state == JobState::NeedsAttention)
                .then_some(job.attention_kind)
                .flatten();
            let held = self
                .other
                .as_ref()
                .is_some_and(|(j, ctrl)| j.id == job.id && ctrl.pause.load(Ordering::Acquire));
            let cast_only = job.kind == "ensemble"
                && job.state == JobState::Completed
                && job.result_json.is_none();
            let legacy_match = job.kind == "ensemble"
                && job.state == JobState::NeedsAttention
                && job.attention_message == crate::series::LEGACY_REVIEW;
            let status = match job.state {
                JobState::Completed if cast_only => tr(ui, "Đã phân vai", "Cast ready"),
                JobState::Running if held => tr(ui, "Tạm dừng", "Paused"),
                JobState::Queued => tr(ui, "Đang chờ", "Queued"),
                JobState::Running => tr(ui, "Đang tạo", "Running"),
                JobState::Paused => tr(ui, "Tạm dừng", "Paused"),
                JobState::Cancelled => tr(ui, "Đã hủy", "Cancelled"),
                JobState::Completed => tr(ui, "Hoàn thành", "Completed"),
                JobState::Failed => tr(ui, "Thất bại", "Failed"),
                JobState::NeedsAttention => tr(ui, "Cần xử lý", "Needs attention"),
            };
            let tts_id = tts_key(&job);
            let speech = job.subtitle.starts_with("tts:")
                && matches!(job.kind.as_str(), "audio" | "ensemble");
            let replace =
                job.kind == "audio" && speech && attention == Some(AttentionKind::MissingVoices);
            let extra = if speech {
                let root = self
                    .queue()?
                    .db_path()
                    .parent()
                    .context("Missing workspace")?;
                let service = services
                    .entry(job.subtitle.clone())
                    .or_insert_with_key(|engine| {
                        resolve(root, engine).unwrap_or_else(|| {
                            tr(ui, "Mất kết nối · Liên kết lại", "Disconnected · Reconnect")
                                .to_string()
                        })
                    });
                if cancelled || legacy_match {
                    service.clone()
                } else {
                    format!("{service} · {}", job.progress_message)
                }
            } else {
                String::new()
            };
            let detail = if legacy_match {
                tr(
                    ui,
                    "Bấm Tiếp tục để tự động nhận diện nhân vật.",
                    "Resume to match characters automatically.",
                )
                .to_string()
            } else if cancelled {
                String::new()
            } else {
                [
                    job.attention_message,
                    job.error_message,
                    job.progress_message,
                    if canonical_engine(&job.subtitle) == OMNI_LOCAL {
                        "OmniVoice".into()
                    } else {
                        job.subtitle
                    },
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or_default()
            };
            let item = states.entry(job.project_id.clone()).or_default();
            if job.state == JobState::Completed {
                if matches!(job.kind.as_str(), "audio" | "ensemble") {
                    item.2 |= !cast_only;
                } else {
                    item.3 = true;
                    item.4 = job.result_json.is_none();
                }
            } else if job.kind == "ensemble" && attention == Some(AttentionKind::MissingVoices) {
                item.0 = detail.as_str().into();
                item.1 = true;
            } else if !item.1 && !job.state.is_terminal() {
                item.0 = if job.state == JobState::Running {
                    format!("{status} {:.0}%", job.progress_fraction * 100.).into()
                } else {
                    status.clone()
                };
            }
            let pending =
                if job.state == JobState::NeedsAttention && job.payload_json.contains("tts:") {
                    let root = self
                        .queue()?
                        .db_path()
                        .parent()
                        .context("Missing workspace")?;
                    // Share only the connection. A worker can finish or disappear between rows.
                    let db = match &ledger {
                        Some(db) => db,
                        None => ledger.insert(open_ledger(root)?),
                    };
                    db.requires_approval(&tts_id)?
                } else {
                    None
                };
            tasks.push(TaskRow {
                replace,
                service: extra.into(),
                tts_attempt: pending.map(|n| n.to_string().into()).unwrap_or_default(),
                key: job.id.to_string().into(),
                title: if let Some(l) = &link {
                    format!("{} {} · {}", tr(ui, "Tập", "Vol."), l.number, job.title).into()
                } else {
                    job.title.into()
                },
                detail: detail.into(),
                status,
                state: if cast_only {
                    "cast_done".into()
                } else if job.kind == "ensemble" && attention == Some(AttentionKind::AiUncertain) {
                    "resend".into()
                } else {
                    job.state.as_str().into()
                },
                progress: if cancelled {
                    0.0
                } else {
                    job.progress_fraction
                },
                current,
                held,
            });
        }
        // An earlier volume can appear later in the snapshot. Apply waits before sorting rows.
        for (index, id, number) in queued_volumes {
            let before = predecessors[&id];
            if before < number {
                tasks[index].detail =
                    format!("{} {before}", tr(ui, "Chờ tập", "Waiting for volume")).into();
            }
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
        tasks.sort_by_key(|r| {
            matches!(
                r.state.as_str(),
                "completed" | "cancelled" | "failed" | "cast_done"
            )
        });
        ui.set_tasks(model(tasks));
        Ok(())
    }
    pub fn open(root: &Path, ui: &Studio) -> Self {
        let mut w = Self::default();
        w.activity.bind(ui);
        match Queue::open(root) {
            Ok(queue) => {
                let interrupted = queue.interrupted_pending_count();
                w.queue = Some(queue);
                let refreshed = w.refresh(ui);
                // A failed refresh may be a ledger error after a valid snapshot.
                // Only recheck on failure, so unreadable jobs still suppress the prompt.
                if let Ok(count) = interrupted
                    && (refreshed.is_ok() || w.queue().and_then(Queue::snapshot).is_ok())
                {
                    ui.set_recover_count(count as i32);
                }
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
        if !matches!(job.kind.as_str(), "audio" | "ensemble")
            && let Some((_, rest)) = text.split_once(' ')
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
        let mut job = job;
        let series = crate::series::job_link(&job).is_some();
        let parallel = if series && job.lane == queue::JobLane::Ai {
            q.claim_series_lane(queue::JobLane::Audio)
        } else if series && job.kind == "audio" {
            q.claim_series_lane(queue::JobLane::Ai)
                .map(|next| next.map(|next| std::mem::replace(&mut job, next)))
        } else if self.studio.defaults.advanced.parallel_independent_books && job.kind == "audio" {
            q.claim_next_with(&queue::ClaimPolicy::for_lane(queue::JobLane::Audio, 2, 2))
        } else {
            Ok(None)
        };
        if let Err(e) = parallel.and_then(|other| {
            if let Some(audio) = other {
                self.parallel_audio(ui, &q, audio)
            } else {
                Ok(())
            }
        }) {
            ui.set_warning(e.to_string().into());
        }
        self.start_claimed(ui, job)
    }
    pub(super) fn start_claimed(&mut self, ui: &Studio, job: JobRecord) -> Result<()> {
        let q = self.studio.work.queue()?.clone();
        if job.kind == analysis::direct::JOB_KIND {
            return self.start_translation_job(ui, &job);
        }
        self.studio.work.updated = None;
        ui.set_import_step(2);
        ui.set_import_title(job.title.as_str().into());
        ui.set_import_chapters(job.total_units as i32);
        ui.set_saved_chapters(0);
        ui.set_saved_chapters_detail(Default::default());
        ui.set_multi(job.kind == "ensemble");
        if job.kind == "ensemble" {
            self.studio.work.running = Some(job.clone());
            self.start_ensemble(ui, job)?;
            return self.studio.work.refresh(ui);
        }
        self.studio.work.running = Some(job.clone());
        ui.set_creating(true);
        self.run_job(ui, true, move |ctx| render_job(ctx, &q, &job));
        self.studio.work.refresh(ui)
    }
    fn parallel_audio(&mut self, ui: &Studio, q: &Queue, job: JobRecord) -> Result<()> {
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
        if let Some((job, ctrl)) = &self.studio.work.other
            && job.id == id
        {
            self.studio
                .work
                .log_result(ui, id, &result, ctrl.cancel.load(Ordering::Acquire));
        } else {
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
        if action == "close-voice" {
            self.studio.work.replacement = None;
            ui.set_replace_key(Default::default());
            return Ok(());
        }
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
            let (raw, approval) = if matches!(cmd, "tts-resend" | "copy-tts") {
                let (job, attempt) = raw.split_once(':').context("Missing approval")?;
                (job, Some(attempt.parse::<i64>()?))
            } else {
                (raw, None)
            };
            let id = raw.parse::<i64>()?;
            let job = q.get(id)?.context("Missing task")?;
            if job.state == JobState::Cancelled {
                return self.studio.work.refresh(ui);
            }
            if let Some((j, ctrl)) = &self.studio.work.other
                && j.id == id
            {
                match cmd {
                    "cancel" => {
                        ctrl.cancel.store(true, Ordering::Release);
                        self.studio.work.note(ui, id, AudioPhase::Stopping);
                    }
                    "pause" => {
                        let was_paused = ctrl.pause.fetch_xor(true, Ordering::AcqRel);
                        self.studio
                            .work
                            .note(ui, id, AudioPhase::Pause(!was_paused));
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
                "choose-voice" | "replace-voice"
                    if job.kind == "audio"
                        && job.state == JobState::NeedsAttention
                        && job.attention_kind == Some(AttentionKind::MissingVoices) =>
                {
                    let mut plan: Plan = serde_json::from_str(&job.payload_json)?;
                    let db = reader_tts_api::store::Store::open(&self.studio.root)?;
                    let source = db.resolve(&plan.recipe.engine)?;
                    let list = db.compatible(&source, &plan.recipe.language, false)?;
                    ensure!(
                        reader_tts_api::ledger::Ledger::open(&self.studio.root)?
                            .uncertain(&tts_key(&job))?
                            .is_none(),
                        "Check request first"
                    );
                    if cmd == "choose-voice" {
                        ui.set_replace_title(format!("{} · {}", job.title, source.label()).into());
                        ui.set_replace_voices(model(
                            list.iter().map(|v| v.name.as_str().into()).collect(),
                        ));
                        ui.set_replace_index(-1);
                        ui.set_replace_all(false);
                        self.studio.work.replacement =
                            Some((id, job.generation, list.into_iter().map(|v| v.id).collect()));
                        ui.set_replace_key(id.to_string().into());
                        return Ok(());
                    }
                    let (target, generation, ids) = self
                        .studio
                        .work
                        .replacement
                        .as_ref()
                        .context("Selection expired")?;
                    ensure!(
                        *target == id && *generation == job.generation,
                        "Task changed"
                    );
                    let voice = ids
                        .get(ui.get_replace_index() as usize)
                        .context("Select a voice")?;
                    ensure!(list.iter().any(|v| v.id == *voice), "Voice unavailable");
                    db.eligible(&source, std::slice::from_ref(voice))?;
                    if ui.get_replace_all() {
                        plan.preserved_voices.clear();
                    } else {
                        for i in 0..job.completed_units as usize {
                            plan.preserved_voices
                                .entry(i)
                                .or_insert_with(|| plan.recipe.voice.clone());
                        }
                    }
                    plan.recipe.voice = voice.clone();
                    ensure!(
                        q.update_payload(id, *generation, &serde_json::to_string(&plan)?)?,
                        "Task changed"
                    );
                    self.studio.work.replacement = None;
                    ui.set_replace_key(Default::default());
                    q.resume(id)?;
                }
                "copy-tts" if job.subtitle.starts_with("tts:") => {
                    let db = reader_tts_api::store::Store::open(&self.studio.root)?;
                    let source = db.resolve(&job.subtitle)?;
                    let diagnostic = format!(
                        "Noveloud {} | TTS {:?} | {} | {} | {}",
                        env!("CARGO_PKG_VERSION"),
                        source.provider,
                        job.state.as_str(),
                        job.attention_kind.map_or("-", |v| v.as_str()),
                        job.completed_units
                    );
                    arboard::Clipboard::new()?.set_text(diagnostic)?;
                    return Ok(());
                }
                "tts-resend" if job.state == JobState::NeedsAttention => {
                    let mut ledger = reader_tts_api::ledger::Ledger::open(&self.studio.root)?;
                    ensure!(
                        ledger.requires_approval(&tts_key(&job))? == approval,
                        "Task changed"
                    );
                    ledger.approve(&tts_key(&job), approval.context("Missing approval")?)?;
                    q.resume(id)?;
                }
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
                    if job.payload_json.contains("tts:") {
                        ensure!(
                            reader_tts_api::ledger::Ledger::open(&self.studio.root)?
                                .requires_approval(&tts_key(&job))?
                                .is_none(),
                            "Confirm resend first"
                        );
                    }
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
        let mut recipe = Recipe::capture(ui)?;
        if let Some((project, edition)) = &self.studio.work.project {
            let book = production::open_project(project)?;
            if let Some(index) = book
                .languages
                .iter()
                .position(|language| language == edition)
                && let Some(saved) =
                    local::optional_cast(&self.studio.root, &book, index, &recipe.engine)?
            {
                recipe.voice = saved.voice;
                recipe.roles = jobs::roles(&saved.speakers)?;
                ui.set_multi(!recipe.roles.is_empty());
            }
        }
        self.output_root(ui, &recipe.folder)?;
        let q = self.studio.work.queue()?.clone();
        self.studio.work.duplicate = None;
        ui.set_duplicate_title(Default::default());
        let batch = Batch {
            selections: self.studio.epub.selected.clone(),
            sources: self.studio.imports.clone(),
            project: self.studio.work.project.clone(),
            recipe,
            ocr: ui.get_ocr_pdf(),
        };
        if batch.sources.len() > 1 {
            ui.invoke_studio_page(11);
        }
        ui.set_import_errors(Default::default());
        self.studio.work.preparing(ui);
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
                let jobs = self
                    .studio
                    .work
                    .queue()?
                    .jobs_for_project(&project.display().to_string())?;
                if let Some(j) = jobs.iter().rev().find(|j| {
                    j.kind == "ensemble"
                        && (j.state == JobState::Completed
                            || (j.state == JobState::NeedsAttention
                                && j.attention_kind == Some(AttentionKind::MissingVoices)))
                }) {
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
                let jobs = self
                    .studio
                    .work
                    .queue()?
                    .jobs_for_project(&project.display().to_string())?;
                let id = jobs
                    .iter()
                    .find(|j| {
                        j.state == JobState::NeedsAttention
                            && j.attention_kind == Some(AttentionKind::MissingVoices)
                    })
                    .context("No pending cast")?
                    .id;
                return self.reopen_ensemble(ui, id);
            }
            "project-results" => {
                let jobs = self
                    .studio
                    .work
                    .queue()?
                    .jobs_for_project(&project.display().to_string())?;
                let job = jobs
                    .iter()
                    .rev()
                    .find(|j| {
                        j.state == JobState::Completed
                            && j.result_json.is_some()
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
        self.reset_chapters(ui);
        self.studio.imports.clear();
        self.studio.work.duplicate = None;
        ui.set_duplicate_title(Default::default());
        show_selection(ui, &[]);
        ui.set_import_names(model(vec![book.title.as_str().into()]));
        ui.set_can_choose_chapters(!book.chapters.is_empty());
        ui.set_import_title(book.title.as_str().into());
        ui.set_import_author(book.author.as_deref().unwrap_or_default().into());
        ui.set_import_chapters(book.chapters.len() as i32);
        ui.set_import_characters(0);
        let cover = self
            .shelf
            .project_thumbnail(&book)
            .map(Arc::unwrap_or_clone);
        ui.set_import_cover(cover_image(cover));
        ui.set_source_format(edition.to_uppercase().into());
        ui.set_language_detected(!language.is_empty());
        if let Some(index) = LANGUAGES
            .iter()
            .position(|l| Some(*l) == language.split('-').next())
        {
            ui.set_source_index(index as i32);
        }
        self.studio.work.project = Some((project, edition));
        self.series_badge(ui, "audio");
        ui.invoke_studio_page(1);
        ui.set_quick_audio(true);
        ui.set_import_step(2);
        self.apply_audio(ui);
        Ok(())
    }
}

pub(super) fn tts_key(job: &JobRecord) -> String {
    format!("job-{}-{}", job.id, job.created_at_ms)
}
fn render_job(ctx: &ContextJob, q: &Queue, job: &JobRecord) -> Result<Outcome> {
    let _ = ctx.control.tts_job.set(tts_key(job));
    let plan: Plan = serde_json::from_str(&job.payload_json)?;
    let output = match plan.run(ctx) {
        Err(e)
            if plan.recipe.engine.starts_with("tts:")
                && e.downcast_ref::<reader_tts_api::Failure>()
                    == Some(&reader_tts_api::Failure::MissingVoice) =>
        {
            let chapter = ctx.control.chapter_number.load(Ordering::Acquire);
            let total = plan.task()?.book.chapters.len().max(1);
            let msg = format!(
                "{} {}/{}",
                ctx.local("Chương", "Chapter"),
                chapter + 1,
                total
            );
            q.report_progress(
                job.id,
                job.generation,
                ProgressUpdate {
                    phase: "voice",
                    message: &msg,
                    completed_units: chapter as u32,
                    total_units: total as u32,
                    fraction: chapter as f32 / total as f32,
                },
            )?;
            q.fail(
                job.id,
                job.generation,
                queue::JobFailure::needs_attention(
                    AttentionKind::MissingVoices,
                    ctx.local("Giọng còn thiếu", "Missing voices"),
                ),
            )?;
            return Err(e);
        }
        result => result?,
    };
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
