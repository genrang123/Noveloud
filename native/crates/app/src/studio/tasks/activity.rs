//! The session log receives typed milestones only. Never copy raw worker messages,
//! arbitrary errors, chapter text, filesystem paths or provider responses here.
use super::*;
use std::{cell::OnceCell, rc::Rc, time::Instant};

const LIMIT: usize = 120;

#[derive(Default)]
pub(super) struct Activity {
    start: OnceCell<Instant>,
    rows: Rc<VecModel<AudioLogEntry>>,
}
impl Activity {
    pub(super) fn bind(&self, ui: &Studio) {
        ui.set_audio_log(self.rows.clone().into());
    }
    fn append(&self, ui: &Studio, book: &str, phase: AudioPhase) {
        use AudioPhase::*;
        let t = |vi, en| tr(ui, vi, en);
        let chapter = |n, total| format!("{} {n}/{total}", t("Chương", "Chapter"));
        let tone = match phase {
            Done | Saved(..) => 1,
            Attention | Missing | Cancelled => 2,
            _ => 0,
        };
        let detail = match phase {
            Preparing => t("Đang chuẩn bị…", "Preparing…"),
            Analyzing => t("Đang phân tích hội thoại", "Analyzing dialogue"),
            Casting => t("Phân vai", "Assign voices"),
            Rendering { api, cuda } => format!(
                "{} · {}",
                t("Đang tạo Audio", "Creating Audio"),
                if api {
                    "API"
                } else if cuda {
                    "NVIDIA CUDA"
                } else {
                    "CPU"
                }
            )
            .into(),
            Chapter(n, total) => chapter(n, total).into(),
            Passage(n, total, i, count) => format!(
                "{} · {} {i}/{count}",
                chapter(n, total),
                t("Đoạn", "Passage")
            )
            .into(),
            Saved(n, total, reused) => format!(
                "{} · {}",
                chapter(n, total),
                if reused {
                    t("Dùng lại âm thanh đã lưu", "Using saved audio")
                } else {
                    t("Đã lưu", "Saved")
                }
            )
            .into(),
            Encoding => t(
                "Đang ghép và kiểm tra audio…",
                "Encoding and verifying audio…",
            ),
            Pause(true) => t(
                "Tạm dừng sau bước hiện tại.",
                "Pausing after the current step.",
            ),
            Pause(false) => t("Đang tiếp tục…", "Resuming…"),
            Stopping => t("Đang dừng…", "Stopping…"),
            Cancelled => t("Đã hủy", "Cancelled"),
            Missing => t("Giọng còn thiếu", "Missing voices"),
            Attention => t("Cần xử lý", "Needs attention"),
            Done => t("Đã tạo Audio", "Audio created"),
        };
        let elapsed = self.start.get_or_init(Instant::now).elapsed();
        let book: String = book.chars().filter(|c| !c.is_control()).take(120).collect();
        if self.rows.row_count() >= LIMIT {
            self.rows.remove(LIMIT - 1);
        }
        self.rows.insert(
            0,
            AudioLogEntry {
                elapsed: format!("+{}", clock(elapsed)).into(),
                book: book.into(),
                detail,
                tone,
            },
        );
    }
}

impl Work {
    pub(crate) fn preparing(&self, ui: &Studio) {
        let title = if ui.get_import_names().row_count() > 1 {
            Default::default()
        } else {
            ui.get_import_title()
        };
        self.activity.append(ui, &title, AudioPhase::Preparing);
    }
    pub(crate) fn note(&self, ui: &Studio, id: i64, phase: AudioPhase) {
        // The secondary worker may have become the foreground job in the meantime.
        let job = self
            .running
            .as_ref()
            .filter(|j| id == 0 || j.id == id)
            .or_else(|| self.other.as_ref().map(|(j, _)| j).filter(|j| j.id == id));
        if let Some(job) = job.filter(|j| matches!(j.kind.as_str(), "audio" | "ensemble")) {
            if let AudioPhase::Saved(n, _, _) = phase
                && self.running.as_ref().is_some_and(|main| main.id == job.id)
            {
                ui.set_saved_chapters(n as i32);
            }
            self.activity.append(ui, &job.title, phase);
        }
    }
    pub(crate) fn log_result(
        &self,
        ui: &Studio,
        id: i64,
        result: &Result<Outcome>,
        cancelled: bool,
    ) {
        let phase = match result {
            Ok(Outcome::Produced(..)) => AudioPhase::Done,
            Ok(Outcome::AutoCast(_)) => AudioPhase::Missing,
            Ok(Outcome::Cancelled) => AudioPhase::Cancelled,
            Err(_) if cancelled => AudioPhase::Cancelled,
            Err(_) => AudioPhase::Attention,
            _ => return,
        };
        self.note(ui, id, phase);
    }
}

#[test]
fn simultaneous_jobs_keep_their_book_when_the_foreground_finishes() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let tmp = tempfile::tempdir()?;
    let mut work = Work::open(tmp.path(), &ui);
    let q = work.queue()?.clone();
    for title in ["First", "Second"] {
        let mut job = queue::NewJob::new("audio", queue::JobLane::Audio, title, "{}");
        job.project_id = title.into();
        q.enqueue(job)?;
    }
    work.running = q.claim_next()?;
    let other = q
        .claim_next_with(&queue::ClaimPolicy::for_lane(queue::JobLane::Audio, 2, 2))?
        .unwrap();
    let id = other.id;
    work.other = Some((other, Arc::default()));
    work.note(&ui, 0, AudioPhase::Chapter(1, 3));
    work.note(&ui, id, AudioPhase::Chapter(2, 4));
    work.note(&ui, 0, AudioPhase::Done);
    work.running = work.other.take().map(|(job, _)| job);
    work.note(&ui, id, AudioPhase::Saved(2, 4, true));
    let rows = ui.get_audio_log();
    assert_eq!(
        rows.iter().map(|r| r.book.to_string()).collect::<Vec<_>>(),
        ["Second", "First", "Second", "First"]
    );
    Ok(())
}

#[test]
fn recent_audio_activity_is_bounded_and_ignores_late_events() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    let work = Work::default();
    work.activity.bind(&ui);
    for n in 1..=LIMIT + 2 {
        work.activity
            .append(&ui, "Book", AudioPhase::Chapter(n, 200));
    }
    work.note(&ui, 99, AudioPhase::Done);
    let rows = ui.get_audio_log();
    assert_eq!(rows.row_count(), LIMIT);
    assert!(rows.row_data(0).unwrap().detail.contains("122/200"));
    assert!(rows.row_data(LIMIT - 1).unwrap().detail.contains("3/200"));
    Ok(())
}
