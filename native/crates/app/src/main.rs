#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod analysis;
#[path = "../../data_location.rs"]
mod data_location;
mod direction;
mod incoming;
mod jobs;
mod local;
mod metadata;
mod migration;
mod model_install;
mod model_setup;
mod narration;
mod player;
mod renders;
mod sample;
#[path = "../../setup_channel.rs"]
mod setup_channel;
mod setup_worker;
mod studio;
mod voices;
use anyhow::Result;
use player::Command;
use reader_core::{Timeline, waveform};
use reader_storage::editing::{Change, Demo, Sentence, Writer};
use reader_storage::{Book, Library, Row, Track, library};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

slint::include_modules!();

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn clock(pos: Duration) -> String {
    let s = pos.as_secs();
    if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    }
}

fn tr(ui: &Studio, vi: &str, en: &str) -> SharedString {
    if ui.get_en() { en.into() } else { vi.into() }
}

// Compare canonically equivalent input without changing stored text or Python offsets.
fn search_key(text: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(text.trim())
        .to_lowercase()
}

fn connect_select(ui: &Studio) {
    use slint::Model;
    ui.global::<Sk>().on_filter(|items, text| {
        let needle = search_key(&text);
        model(
            items
                .iter()
                .enumerate()
                .filter_map(|(i, value)| search_key(&value).contains(&needle).then_some(i as i32))
                .collect(),
        )
    });
}

enum Event {
    Operation(String),
    Progress(f32, String),
    Finished(Result<jobs::Outcome>),
    Tray(reader_tray::Action),
    Browse(PathBuf),
    Refresh,
    Books(u64, Result<Library>),
    Book(usize),
    Filter(String),
    Chapter(usize),
    Adjacent(i32),
    Edition(usize),
    Loaded(u64, Result<(Vec<Row>, Option<Writer>)>),
    Verified(u64, Result<Option<Track>>),
    Seek(f32),
    Skip(i32),
    Jump(usize),
    Passage(usize),
    Commit(usize, String, String),
    Saved(u64, Result<Option<PathBuf>>),
    Mcp(studio::McpEvent),
}

#[derive(Clone)]
struct Dispatcher {
    queue: mpsc::Sender<Event>,
    window: slint::Weak<Studio>,
}

impl Dispatcher {
    fn send(&self, event: Event) {
        if self.queue.send(event).is_ok() {
            let _ = self.window.upgrade_in_event_loop(|ui| ui.invoke_dispatch());
        }
    }
}

struct Reader {
    studio: studio::StudioState,
    tx: Dispatcher,
    cancelled: Arc<AtomicBool>,
    writer: Option<Writer>,
    demo: bool,
    sentences: Vec<Option<Sentence>>,
    return_to: Option<usize>,
    audio: mpsc::Sender<Command>,
    sequence: u64,
    folder: Option<PathBuf>,
    books: Vec<Arc<Book>>,
    selected: usize,
    filtered: Vec<usize>,
    chapter: usize,
    edition: usize,
    timeline: Option<Timeline>,
    spans: Vec<Option<i64>>,
    position: Duration,
}

impl Reader {
    fn reset(&mut self, ui: &Studio) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancelled = Arc::default();
        ui.set_cast_status(Default::default());
        ui.set_cast_error(false);
        self.sequence += 1;
        ui.set_times(Default::default());
        let _ = self.audio.send(Command::Load(self.sequence, None));
        self.timeline = None;
        self.spans.clear();
        self.sentences.clear();
        self.position = Duration::ZERO;
        ui.set_speaker_labels(Default::default());
        ui.set_speakers(Default::default());
        ui.set_rows(Default::default());
        ui.set_full_source(Default::default());
        ui.set_full_translation(Default::default());
        ui.set_current(-1);
        ui.set_playable(false);
        ui.set_mark_time(Default::default());
        ui.set_playing(false);
        ui.set_elapsed(clock(self.position).into());
        ui.set_position(0.);
        ui.set_audio_state(0);
        ui.set_message(tr(ui, "Đang mở…", "Opening…"));
    }

    fn chapters(&mut self, ui: &Studio, filter: &str) {
        let Some(book) = self.books.get(self.selected) else {
            return;
        };
        let query = search_key(filter);
        self.filtered = book
            .chapters
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                query.is_empty()
                    || search_key(&c.title).contains(&query)
                    || search_key(&c.volume_title).contains(&query)
            })
            .map(|(i, _)| i)
            .collect();
        ui.set_chapters(model(
            self.filtered
                .iter()
                .map(|i| {
                    let c = &book.chapters[*i];
                    let first = book.chapters.partition_point(|row| row.volume < c.volume);
                    format!("{:02}.{:02}   {}", c.volume, i - first + 1, c.title).into()
                })
                .collect(),
        ));
        ui.set_chapter_index(
            self.filtered
                .iter()
                .position(|i| *i == self.chapter)
                .map_or(-1, |i| i as i32),
        );
    }

    fn load(&mut self, ui: &Studio) {
        self.reset(ui);
        self.studio.reset_versions(ui);
        ui.set_preview_row(-1);
        ui.set_voices(Default::default());
        ui.set_output_path(Default::default());
        let book = self.books[self.selected].clone();
        let Some(chapter) = book.chapters.get(self.chapter) else {
            ui.set_chapter_name(Default::default());
            ui.set_message(tr(ui, "Chưa có chương được chọn.", "No included chapters."));
            return;
        };
        *self.studio.selection.write().unwrap() = (self.selected, chapter.volume, self.edition);
        let lang = book.languages[self.edition].clone();
        ui.set_original(
            lang == "original" || chapter.source_language.split('-').next() == Some(lang.as_str()),
        );
        ui.set_source_code(chapter.source_language.to_uppercase().into());
        ui.set_chapter_name(chapter.title.clone().into());
        ui.set_book_info(format!("{} · v{}", chapter.volume_title, book.run).into());
        let id = chapter.id;
        let tx = self.tx.clone();
        let seq = self.sequence;
        let cancelled = self.cancelled.clone();
        let workspace = self.studio.root.clone();
        let demo = self.demo;
        if !demo {
            self.writer = None;
        }
        ui.set_can_edit(false);
        thread::spawn(move || match book.read_parts(id, &lang) {
            Ok((rows, pending)) => {
                let key = workspace
                    .join("recordings/index.sqlite3")
                    .is_file()
                    .then(|| renders::key(&book.cache_id(id), &lang, &rows));
                let writer = if !demo && rows.iter().any(|r| r.edit.is_some()) {
                    Demo::native_writer(&workspace, &book, &lang).ok()
                } else {
                    None
                };
                tx.send(Event::Loaded(seq, Ok((rows, writer))));
                let local =
                    key.and_then(|id| renders::load(&workspace, &id, &cancelled).ok().flatten());
                let track = if let Some(track) = local {
                    Ok(Some(track))
                } else {
                    pending.verify(|| cancelled.load(Ordering::Relaxed))
                };
                if !cancelled.load(Ordering::Relaxed) {
                    tx.send(Event::Verified(seq, track));
                }
            }
            Err(error) => tx.send(Event::Loaded(seq, Err(error))),
        });
    }

    fn present(&mut self, ui: &Studio, rows: Vec<Row>) {
        ui.set_message(if rows.is_empty() {
            tr(ui, "Chương trống.", "Empty chapter.")
        } else {
            SharedString::default()
        });
        ui.set_audio_state(3);
        self.spans = rows
            .iter()
            .enumerate()
            .map(|(i, r)| Some(renders::row_id(i, r)))
            .collect();
        ui.set_full_source(
            rows.iter()
                .map(|r| r.source.as_str())
                .collect::<String>()
                .into(),
        );
        let missing = tr(ui, "[Chưa có bản dịch]", "[No translation yet]");
        ui.set_full_translation(
            rows.iter()
                .map(|r| r.translation.as_deref().unwrap_or(&missing))
                .collect::<Vec<_>>()
                .join("\n\n")
                .into(),
        );
        self.sentences = rows.iter().map(|r| r.edit.clone()).collect();
        let mut seen = std::collections::HashSet::new();
        let (roles, labels) = rows
            .iter()
            .filter_map(|r| {
                let role = r.voice_role().trim();
                (!role.is_empty() && seen.insert(role))
                    .then(|| (role.into(), r.speaker.trim().into()))
            })
            .unzip();
        ui.set_speaker_labels(model(labels));
        ui.set_speakers(model(roles));
        let directable = self
            .books
            .get(self.selected)
            .is_some_and(|b| b.can_direct(&self.studio.root));
        ui.set_rows(model(
            rows.into_iter()
                .map(|r| Passage {
                    editable: self.writer.is_some() && r.edit.is_some(),
                    directable: directable
                        && r.id.is_some()
                        && matches!(
                            r.segment_type.as_str(),
                            "dialogue" | "narration" | "inner_thought"
                        ),
                    generated: r
                        .edit
                        .as_ref()
                        .and_then(Sentence::generated)
                        .unwrap_or_default()
                        .into(),
                    source: r.source.into(),
                    translation: r.translation.unwrap_or_default().into(),
                    speaker: r.speaker.into(),
                    edited: r.edited,
                    stale: r.stale,
                })
                .collect(),
        ));
        ui.invoke_reveal(self.return_to.take().unwrap_or(0) as i32);
    }

    fn verified(&mut self, ui: &Studio, result: Result<Option<Track>>) {
        let track = match result {
            Ok(Some(track)) => track,
            Ok(None) => return ui.set_audio_state(1),
            Err(_) => return ui.set_audio_state(2),
        };
        let starts: std::collections::HashMap<_, _> = track
            .timeline
            .cues
            .iter()
            .rev()
            .map(|cue| (cue.span, track.timeline.time(cue.start)))
            .collect();
        ui.set_times(model(
            self.spans
                .iter()
                .map(|id| {
                    id.and_then(|id| starts.get(&id))
                        .map_or_else(SharedString::default, |t| clock(*t).into())
                })
                .collect(),
        ));
        ui.set_duration(clock(track.timeline.duration()).into());
        let book = &self.books[self.selected];
        let key = book.cache_id(book.chapters[self.chapter].id);
        let path = self.studio.root.join("bookmarks").join(format!(
            "{key}-{}-{}.json",
            book.languages[self.edition],
            track.timeline.duration().as_millis()
        ));
        if let Ok(file) = std::fs::File::open(path)
            && let Ok(value) = serde_json::from_reader::<_, Duration>(file)
            && value <= track.timeline.duration()
        {
            ui.set_mark_time(clock(value).into());
        }
        ui.set_peaks(model(waveform(&track.peaks, 175)));
        self.timeline = Some(track.timeline);
        let _ = self
            .audio
            .send(Command::Load(self.sequence, Some(track.file)));
        ui.set_audio_state(0);
        ui.set_playable(true);
    }

    fn seek(&self, seconds: f64, play: bool) {
        if let Some(t) = &self.timeline {
            let end = (t.duration().as_secs_f64() - 0.01).max(0.0);
            let _ = self.audio.send(Command::Seek(
                Duration::from_secs_f64(seconds.clamp(0., end)),
                play,
            ));
        }
    }

    fn handle(&mut self, ui: &Studio, event: Event) {
        if let Event::Tray(action) = event {
            if action == reader_tray::Action::Quit
                && !ui.get_busy()
                && !ui.get_editing()
                && !ui.get_profile_dirty()
            {
                let _ = slint::quit_event_loop();
            } else {
                let _ = ui.show();
                ui.window().set_minimized(false);
                if ui.get_busy() && action == reader_tray::Action::Quit {
                    ui.set_progress_text(tr(
                        ui,
                        "Hãy dừng tác vụ trước khi thoát.",
                        "Stop the active task before quitting.",
                    ));
                }
            }
            return;
        }
        if (matches!(ui.get_panel(), 5 | 6) || ui.get_busy() && ui.get_panel() == 0)
            && matches!(
                event,
                Event::Book(_)
                    | Event::Edition(_)
                    | Event::Chapter(_)
                    | Event::Browse(_)
                    | Event::Refresh
                    | Event::Adjacent(_)
            )
        {
            return;
        }
        if ui.get_editing()
            && !matches!(
                &event,
                Event::Commit(..) | Event::Saved(..) | Event::Verified(..) | Event::Mcp(_)
            )
        {
            return;
        }
        match event {
            Event::Operation(action) => {
                if let Err(error) = self.operation(ui, &action) {
                    if ui.get_panel() == 0
                        && matches!(action.as_str(), "voices" | "save-cast" | "load-cast")
                    {
                        ui.set_cast_error(true);
                        ui.set_cast_status(error.to_string().into());
                    } else if ui.get_panel() == 0 {
                        ui.set_warning(error.to_string().into());
                    } else {
                        self.finish(ui, Err(error));
                    }
                }
            }
            Event::Progress(value, text) => self.studio.update_progress(ui, value, text),
            Event::Finished(result) => self.finish(ui, result),
            Event::Mcp(event) => self.mcp_event(ui, event),
            Event::Commit(index, action, text)
                if ui.get_saving() && ui.get_edit_index() == index as i32 =>
            {
                let (Some(writer), Some(Some(sentence))) =
                    (&self.writer, self.sentences.get(index))
                else {
                    ui.set_saving(false);
                    return;
                };
                let change = match action.as_str() {
                    "save" if !text.trim().is_empty() && !text.contains('\0') => Change::Save(text),
                    "keep" => Change::Keep,
                    "generated" => Change::Generated,
                    _ => {
                        ui.set_saving(false);
                        ui.set_edit_error(tr(
                            ui,
                            "Bản dịch không được để trống.",
                            "Enter a translation first.",
                        ));
                        return;
                    }
                };
                let tx = self.tx.clone();
                let seq = self.sequence;
                writer.submit(sentence.clone(), change, move |result| {
                    tx.send(Event::Saved(seq, result))
                });
            }
            Event::Saved(seq, result) if seq == self.sequence => {
                ui.set_saving(false);
                match result {
                    Ok(_) => {
                        self.return_to = Some(ui.get_edit_index() as usize);
                        ui.invoke_finish_edit();
                        self.load(ui);
                    }
                    Err(err) => {
                        let message = match err.to_string().as_str() {
                            "Project busy" => {
                                tr(ui, "Dự án đang mở ở nơi khác.", "Project in use.")
                            }
                            "Sentence changed" | "Project version changed" => {
                                tr(ui, "Câu đã thay đổi.", "Content changed.")
                            }
                            _ => tr(ui, "Chưa lưu được.", "Save failed."),
                        };
                        ui.set_edit_error(message);
                    }
                }
            }
            Event::Refresh => {
                if let Some(path) = self.folder.clone() {
                    self.handle(ui, Event::Browse(path));
                }
            }
            Event::Browse(folder) => {
                self.studio.stop_bridge(ui);
                if let Ok(mut state) = self.studio.job_status.lock() {
                    *state = metadata::JobStatus::idle();
                }
                ui.set_history(Default::default());
                self.studio.clear_adoption(ui);
                ui.set_migrated(false);
                ui.set_current_library(false);
                ui.set_active_library(folder.display().to_string().into());
                self.folder = Some(folder.clone());
                ui.set_has_characters(false);
                ui.set_native_book(false);
                ui.set_edit_source(Default::default());
                ui.set_copy_edits(false);
                ui.set_can_edit(false);
                self.reset(ui);
                self.books.clear();
                self.filtered.clear();
                ui.set_books(Default::default());
                ui.set_chapters(Default::default());
                ui.set_editions(Default::default());
                ui.set_chapter_name(Default::default());
                ui.set_book_name(Default::default());
                ui.set_warning(Default::default());
                let tx = self.tx.clone();
                let seq = self.sequence;
                let demo = self.demo;
                thread::spawn(move || {
                    let result = library(&folder).map(|mut data| {
                        if demo {
                            data.books
                                .retain(|book| book.belongs_to(&folder.join("lighthouse")));
                        }
                        data
                    });
                    tx.send(Event::Books(seq, result));
                });
            }
            Event::Books(seq, result) if seq == self.sequence => {
                let Ok(data) = result else {
                    ui.set_message(tr(ui, "Không mở được thư viện.", "Library unavailable."));
                    return;
                };
                if !data.unavailable.is_empty() {
                    ui.set_warning(data.unavailable.join("\n").into());
                }
                if data.books.is_empty() {
                    ui.set_message(tr(ui, "Chưa mở được sách.", "No books available."));
                    return;
                }
                ui.set_books(model(
                    data.books.iter().map(|b| b.title.clone().into()).collect(),
                ));
                self.books = data.books.into_iter().map(Arc::new).collect();
                let selected = self
                    .studio
                    .next_project
                    .take()
                    .and_then(|path| self.books.iter().position(|book| book.belongs_to(&path)))
                    .unwrap_or(0);
                self.handle(ui, Event::Book(selected));
            }
            Event::Book(i) if i < self.books.len() => {
                if ui.get_allow_text() || ui.get_allow_controls() {
                    self.studio.stop_bridge(ui);
                }
                ui.set_versions(Default::default());
                self.studio.remember_cast(ui, None);
                ui.set_lock_cast(false);
                ui.set_markup(false);
                ui.set_voice_id(Default::default());
                ui.set_casting(Default::default());
                self.selected = i;
                self.chapter = 0;
                ui.set_book_index(i as i32);
                let book = &self.books[i];
                ui.set_has_characters(book.has_characters);
                ui.set_native_book(book.native_id(&self.studio.root).is_some());
                ui.set_migrated(book.migrated() && book.native_id(&self.studio.root).is_some());
                if ui.get_migrated() {
                    ui.set_current_library(true);
                }
                ui.set_copy_edits(false);
                ui.set_copy_directions(false);
                ui.set_edit_source(
                    if book.can_direct(&self.studio.root) && book.languages.len() > 1 {
                        format!("{} · #{}", book.title, i + 1).into()
                    } else {
                        Default::default()
                    },
                );
                self.edition = if self.demo && self.writer.is_some() {
                    book.languages
                        .iter()
                        .position(|code| code == "vi")
                        .unwrap_or(0)
                } else {
                    0
                };
                ui.set_book_name(book.title.clone().into());
                ui.set_editions(model(
                    book.languages
                        .iter()
                        .map(|lang| language_name(lang).into())
                        .collect(),
                ));
                ui.set_edition_index(self.edition as i32);
                ui.invoke_reset_filter();
                self.chapters(ui, "");
                self.load(ui);
            }
            Event::Filter(query) => self.chapters(ui, &query),
            // Resolve after any queued edits to the chapter filter.
            Event::Adjacent(delta) => {
                if let Some(i) = self
                    .filtered
                    .iter()
                    .position(|&c| c == self.chapter)
                    .and_then(|i| i.checked_add_signed(delta as isize))
                {
                    self.handle(ui, Event::Chapter(i));
                }
            }
            Event::Chapter(i) if i < self.filtered.len() => {
                ui.invoke_show_reader();
                self.chapter = self.filtered[i];
                ui.set_chapter_index(i as i32);
                self.load(ui);
            }
            Event::Edition(i)
                if self
                    .books
                    .get(self.selected)
                    .is_some_and(|b| i < b.languages.len()) =>
            {
                ui.invoke_show_reader();
                self.studio.remember_cast(ui, None);
                ui.set_casting(Default::default());
                ui.set_voice_id(Default::default());
                ui.set_lock_cast(false);
                if ui.get_allow_text() || ui.get_allow_controls() {
                    self.studio.stop_bridge(ui);
                }
                self.edition = i;
                ui.set_edition_index(i as i32);
                self.load(ui);
            }
            Event::Loaded(seq, result) if seq == self.sequence => match result {
                Ok((reading, writer)) => {
                    if !self.demo {
                        self.writer = writer;
                    }
                    ui.set_can_edit(self.writer.is_some());
                    self.present(ui, reading)
                }
                Err(e) => ui.set_message(
                    format!(
                        "{} · {e}",
                        tr(ui, "Không thể mở chương", "Unable to open chapter")
                    )
                    .into(),
                ),
            },
            Event::Verified(seq, result) if seq == self.sequence => self.verified(ui, result),
            Event::Seek(value) => {
                if let Some(t) = &self.timeline {
                    self.seek(t.duration().as_secs_f64() * value as f64, false)
                }
            }
            Event::Skip(seconds) => self.seek(self.position.as_secs_f64() + seconds as f64, false),
            Event::Passage(i) if ui.get_panel() == 0 && !ui.get_busy() => {
                if let (Some(Some(id)), Some(t)) = (self.spans.get(i), &self.timeline)
                    && let Some((start, end)) = t.passage(*id)
                {
                    let _ = self.audio.send(Command::Passage(start, end));
                }
            }
            Event::Jump(i) => {
                if let (Some(Some(id)), Some(t)) = (self.spans.get(i), &self.timeline)
                    && let Some(c) = t.cues.iter().find(|c| c.span == *id)
                {
                    self.seek(t.time(c.start).as_secs_f64(), true)
                }
            }
            _ => (), // A late result from a previously selected chapter or library.
        }
    }

    fn update(&mut self, ui: &Studio, status: player::Status) {
        if self.sequence != status.generation {
            return;
        }
        let Some(t) = &self.timeline else { return };
        if status.failed {
            ui.set_warning(tr(ui, "Không thể phát.", "Playback failed."));
        }
        ui.set_playing(status.playing);
        self.position = status.position;
        ui.set_elapsed(clock(self.position).into());
        ui.set_position((self.position.as_secs_f32() / t.duration().as_secs_f32()).min(1.));
        let index = if self.position.is_zero() && !status.playing {
            None
        } else {
            t.active(self.position)
                .and_then(|id| self.spans.iter().position(|v| *v == Some(id)))
        }
        .map_or(-1, |i| i as i32);
        if index != ui.get_current() {
            ui.set_current(index);
            if ui.get_follow() && index >= 0 {
                ui.invoke_reveal(index);
            }
        }
    }
}

fn language_name(lang: &str) -> &str {
    match lang {
        "vi" => "Tiếng Việt",
        "en" => "English",
        "zh" => "中文",
        "ja" => "日本語",
        "ko" => "한국어",
        "fr" => "Français",
        "de" => "Deutsch",
        "es" => "Español",
        "it" => "Italiano",
        "pt" => "Português",
        "ru" => "Русский",
        "hi" => "हिन्दी",
        "th" => "ไทย",
        "id" => "Indonesia",
        _ => "Original",
    }
}

#[cfg(test)]
mod mcp_tests;
#[cfg(test)]
#[path = "../../../test-support/reference.rs"]
mod reference;
#[cfg(test)]
mod render_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trial_tests;

fn workspace_dir() -> Result<PathBuf> {
    let local =
        dirs::data_local_dir().ok_or_else(|| anyhow::anyhow!("LocalAppData unavailable"))?;
    data_location::resolve(&local, data_location::saved()?)
}

#[cfg(test)]
fn connect(ui: &Studio, folder: Option<PathBuf>, writer: Option<Writer>) -> Timer {
    connect_workspace(ui, folder, writer, workspace_dir().unwrap())
}

fn connect_workspace(
    ui: &Studio,
    folder: Option<PathBuf>,
    writer: Option<Writer>,
    root: PathBuf,
) -> Timer {
    let demo = writer.is_some() || ui.get_demo();
    connect_select(ui);
    studio::connect_cast(ui);
    ui.set_demo(demo);
    let window = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = window.upgrade()
            && ui.get_busy()
        {
            ui.set_progress_text(tr(
                &ui,
                "Hãy dừng tác vụ trước khi thoát.",
                "Stop the active task before quitting.",
            ));
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        if let Some(ui) = window.upgrade()
            && ui.get_editing()
        {
            if !ui.get_saving() {
                ui.set_edit_error(tr(&ui, "Bản dịch chưa lưu.", "Unsaved translation."));
            }
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        if window.upgrade().is_some_and(|ui| ui.get_profile_dirty()) {
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        slint::CloseRequestResponse::HideWindow
    });
    let (queue, rx) = mpsc::channel();
    let tx = Dispatcher {
        queue,
        window: ui.as_weak(),
    };
    let (audio, status) = player::spawn();
    let mut state = Reader {
        studio: studio::StudioState::init(ui, &tx, root),
        demo,
        tx: tx.clone(),
        writer,
        sentences: vec![],
        return_to: None,
        cancelled: Arc::default(),
        audio: audio.clone(),
        sequence: 0,
        books: vec![],
        folder: None,
        selected: 0,
        chapter: 0,
        filtered: vec![],
        edition: 0,
        timeline: None,
        spans: vec![],
        position: Duration::ZERO,
    };
    if let Some(path) = folder {
        state.handle(ui, Event::Browse(path));
    } else {
        ui.set_message(tr(ui, "Chưa mở thư viện", "No library open"));
    }
    macro_rules! route {
        ($callback:ident, $event:expr) => {{
            let send = tx.clone();
            ui.$callback(move |v| {
                send.send(($event)(v));
            });
        }};
    }
    route!(on_operation, |name: SharedString| Event::Operation(
        name.to_string()
    ));
    route!(on_open_book, |i| Event::Book(i as usize));
    route!(on_open_chapter, |i| Event::Chapter(i as usize));
    route!(on_change_edition, |i| Event::Edition(i as usize));
    route!(on_adjacent, Event::Adjacent);
    route!(on_find, |s: SharedString| Event::Filter(s.to_string()));
    route!(on_jump, |i| Event::Jump(i as usize));
    route!(on_play_passage, |i| Event::Passage(i as usize));
    route!(on_seek, Event::Seek);
    route!(on_skip, Event::Skip);
    let commit = tx.clone();
    ui.on_commit(move |index, action, text| {
        commit.send(Event::Commit(
            index as usize,
            action.to_string(),
            text.to_string(),
        ))
    });
    let refresh = tx.clone();
    ui.on_refresh(move || {
        refresh.send(Event::Refresh);
    });
    ui.on_toggle(move || {
        let _ = audio.send(Command::Toggle);
    });
    #[cfg(windows)]
    ui.on_browse(move || {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            tx.send(Event::Browse(folder));
        }
    });
    let timer = Timer::default();
    let weak = ui.as_weak();
    ui.on_dispatch(move || {
        if let Some(ui) = weak.upgrade() {
            for e in rx.try_iter() {
                state.handle(&ui, e);
            }
            if let Some(s) = status.try_iter().last() {
                state.update(&ui, s);
            }
        }
    });
    // Only the playback clock needs periodic updates. UI and storage events wake Slint directly.
    let weak = ui.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(33), move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_playable()
        {
            ui.invoke_dispatch();
        }
    });
    timer
}

fn system_reduced_motion() -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SystemParametersInfoW(action: u32, param: u32, value: *mut i32, flags: u32) -> i32;
        }
        let mut enabled = 1;
        // SPI_GETCLIENTAREAANIMATION writes a BOOL into the caller's buffer.
        let ok = unsafe { SystemParametersInfoW(0x1042, 0, &mut enabled, 0) };
        ok != 0 && enabled == 0
    }
    #[cfg(not(windows))]
    false
}

fn main() -> Result<()> {
    #[cfg(windows)]
    let _install = reader_bridge::maintenance::startup_guard()?;
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    match first.as_deref().and_then(|s| s.to_str()) {
        Some("--setup-tts") => return setup_worker::run(args.collect()),
        Some("--tts-models") => return model_setup::run(args.collect(), false),
        Some("--install-tts") => return model_setup::run(args.collect(), true),
        _ => {}
    }
    let ui = Studio::new()?;
    ui.set_system_reduced(system_reduced_motion());
    let root = match workspace_dir() {
        Ok(path) => path,
        Err(e) => {
            #[cfg(windows)]
            rfd::MessageDialog::new()
                .set_title("Noveloud")
                .set_description(concat!(
                    "Không mở được thư mục dữ liệu. Hãy kết nối lại ổ đĩa hoặc chọn lại thư mục trong Setup.\n",
                    "Data folder unavailable. Reconnect the drive or choose the folder again in Setup."
                ))
                .set_level(rfd::MessageLevel::Error)
                .show();
            return Err(e);
        }
    };
    let first_launch = first.is_none()
        && !root.join("Books").exists()
        && !root.join("preferences.json").exists()
        && !root.join("Migrations").exists();
    let editing = first.as_deref() == Some(std::ffi::OsStr::new("--edit-demo"));
    let folder = if editing {
        args.next().map(PathBuf::from)
    } else {
        first
            .map(PathBuf::from)
            .or_else(|| migration::startup(&root).ok().flatten())
            .or_else(|| root.join("Books").is_dir().then(|| root.join("Books")))
            .or_else(|| dirs::document_dir().map(|dir| dir.join("StoryAudiobook")))
    };
    let writer = if editing {
        folder
            .as_deref()
            .and_then(|path| Demo::open(path).ok())
            .map(Demo::writer)
    } else {
        None
    };
    if editing
        && let Some(path) = folder.as_deref()
        && std::path::absolute(path)
            .is_ok_and(|root| reader_versions::DemoVersions::open(&root).is_ok())
    {
        ui.set_demo(true);
    }
    let unavailable = editing && writer.is_none() && !ui.get_demo();
    let _timer = connect_workspace(&ui, folder, writer, root);
    if first_launch {
        ui.invoke_studio_page(7);
    }
    if unavailable {
        ui.set_warning("Không mở được chế độ sửa sách mẫu. Chỉ cho phép đọc.".into());
    }
    ui.run()?;
    Ok(())
}
