use super::*;
use crate::series::library::{Entry, retain_epub};

#[derive(Default)]
pub(in crate::studio) struct Catalog {
    ids: Vec<i64>,
    entries: Vec<Entry>,
    version: u64,
    active: Option<(i64, u64)>,
    pub(super) recent: Option<(i64, u32, usize)>,
    pub(super) audio: Option<i64>,
    pub(super) translation: Option<i64>,
}
pub(crate) enum Update {
    Scanned(u64, Vec<Entry>),
    Linked(i64, u32),
    Stored(Result<()>),
    Picked(i64, Vec<(Source, PathBuf)>),
    Error(String),
}
fn worker(tx: Dispatcher, task: impl FnOnce() -> Result<Update> + Send + 'static) {
    thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("EPUB import interrupted")));
        tx.send(Event::SeriesLibrary(
            result.unwrap_or_else(|e| Update::Error(e.to_string())),
        ));
    });
}
impl Reader {
    pub(crate) fn refresh_series_library(&mut self, ui: &Studio) {
        if self.demo || ui.get_panel() != 9 {
            return;
        }
        if let Err(e) = self.load_series(ui, None) {
            ui.set_shelf_error(e.to_string().into());
        }
    }
    pub(super) fn load_series(&mut self, ui: &Studio, requested: Option<i64>) -> Result<()> {
        let u = ui.global::<SeriesLibrary>();
        let root = self.studio.root.clone();
        let mut rows = series::list(&root)?;
        let c = &mut self.studio.series_catalog;
        let previous = requested.or_else(|| c.ids.get(u.get_index() as usize).copied());
        let pos = rows
            .iter()
            .position(|s| Some(s.id) == previous)
            .unwrap_or(0);
        c.ids = rows.iter().map(|s| s.id).collect();
        c.version += 1;
        c.entries.clear();
        u.set_items(Default::default());
        u.set_loading(false);
        u.set_summary(Default::default());
        u.set_error(Default::default());
        u.set_renaming(false);
        u.set_names(strings(rows.iter().map(|s| s.name.clone())));
        u.set_index(pos as i32);
        u.set_visible(!rows.is_empty());
        if rows.is_empty() {
            c.active = None;
            return Ok(());
        }
        let s = rows.swap_remove(pos);
        c.active = Some((s.id, s.revision));
        let jobs = self.studio.work.queue()?.snapshot()?.jobs;
        let version = c.version;
        u.set_loading(true);
        worker(self.tx.clone(), move || {
            Ok(Update::Scanned(
                version,
                series::library::scan(&root, &s, &jobs),
            ))
        });
        Ok(())
    }
    fn show_entries(&mut self, ui: &Studio, version: u64, entries: Vec<Entry>) {
        let c = &mut self.studio.series_catalog;
        if version != c.version {
            return;
        }
        let u = ui.global::<SeriesLibrary>();
        u.set_loading(false);
        let total: usize = entries.iter().map(|e| e.chapters).sum();
        let missing = entries.iter().filter(|e| e.chapters == 0).count();
        let volume = tr(ui, "tập", "volumes");
        let chapters = tr(ui, "chương", "chapters");
        u.set_summary(
            if missing == 0 {
                format!("{} {volume}   ·   {total} {chapters}", entries.len())
            } else {
                format!(
                    "{} {volume}   ·   {} {volume} {}",
                    entries.len(),
                    missing,
                    tr(ui, "cần tìm lại EPUB", "missing EPUB")
                )
            }
            .into(),
        );
        let rows = entries
            .iter()
            .map(|e| {
                let ready = e.path.is_some() || e.project.is_some();
                let status = if !ready {
                    tr(ui, "Thiếu tệp EPUB", "EPUB missing")
                } else {
                    match e.status {
                        Some(JobState::Completed) => tr(ui, "Hoàn thành", "Completed"),
                        Some(JobState::Running) => tr(ui, "Đang chạy", "Running"),
                        Some(JobState::Queued) => tr(ui, "Đang chờ", "Queued"),
                        Some(JobState::Paused) => tr(ui, "Tạm dừng", "Paused"),
                        Some(JobState::Failed | JobState::NeedsAttention) => {
                            tr(ui, "Cần xử lý", "Needs attention")
                        }
                        Some(JobState::Cancelled) => tr(ui, "Đã hủy", "Cancelled"),
                        None if e.cast > 0 => tr(ui, "Đã phân vai", "Cast ready"),
                        None => tr(ui, "Chưa tạo Audio", "No audio yet"),
                    }
                };
                VolumeItem {
                    number: e.link.number as i32,
                    title: e.title.as_str().into(),
                    status,
                    details: if e.chapters > 0 {
                        format!("{} {}  ·", e.chapters, chapters).into()
                    } else {
                        Default::default()
                    },
                    ready,
                    source: e.path.is_some(),
                    saved: e.project.is_some(),
                    complete: e.status == Some(JobState::Completed),
                    attention: !ready
                        || matches!(e.status, Some(JobState::Failed | JobState::NeedsAttention)),
                    recent: c.recent.is_some_and(|(id, n, len)| {
                        id == e.link.id && e.link.number >= n && e.link.number < n + len as u32
                    }),
                }
            })
            .collect();
        u.set_items(model(rows));
        c.entries = entries;
    }
    pub(crate) fn series_update(&mut self, ui: &Studio, update: Update) {
        let u = ui.global::<SeriesLibrary>();
        let modal = ui.global::<SeriesUi>();
        let result = (|| -> Result<()> {
            match update {
                Update::Scanned(v, entries) => self.show_entries(ui, v, entries),
                Update::Stored(result) => {
                    modal.set_waiting(false);
                    modal.set_note(Default::default());
                    result?;
                    self.commit_membership(ui, false)?;
                }
                Update::Picked(id, items) => {
                    u.set_loading(false);
                    if ui.get_panel() == 9
                        && u.get_visible()
                        && !modal.get_opened()
                        && self.studio.series_catalog.active.is_some_and(|a| a.0 == id)
                    {
                        self.pick_volumes(ui, id, items)?;
                    }
                }
                Update::Linked(id, n) => {
                    u.set_loading(false);
                    if ui.get_panel() != 9
                        || !u.get_visible()
                        || self.studio.series_catalog.active.is_none_or(|a| a.0 != id)
                    {
                        return Ok(());
                    }
                    u.set_notice(
                        format!(
                            "{} {n} · {}",
                            tr(ui, "Tập", "Volume"),
                            tr(ui, "Đã liên kết EPUB", "EPUB linked")
                        )
                        .into(),
                    );
                    self.load_series(ui, Some(id))?;
                }
                Update::Error(message) => {
                    u.set_loading(false);
                    if modal.get_opened() && modal.get_waiting() {
                        modal.set_waiting(false);
                        modal.set_note(Default::default());
                        modal.set_error(message.into());
                    } else {
                        u.set_error(message.into());
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            if modal.get_opened() {
                modal.set_error(e.to_string().into());
            } else {
                u.set_error(e.to_string().into());
            }
        }
    }
    pub(super) fn store_membership(&mut self, ui: &Studio, confirmed: bool) -> Result<()> {
        let panel = &self.studio.series_panel;
        let modal = ui.global::<SeriesUi>();
        if modal.get_group() == 0 || panel.files.is_empty() {
            return self.commit_membership(ui, confirmed);
        }
        let root = self.studio.root.clone();
        let files = panel.files.clone();
        ensure!(
            modal
                .get_number()
                .trim()
                .parse::<u32>()
                .is_ok_and(|n| n > 0),
            "Nhập số tập bắt đầu"
        );
        ensure!(
            modal.get_group() != 1 || !modal.get_name().trim().is_empty(),
            "Nhập tên bộ truyện"
        );
        modal.set_note(tr(ui, "Đang lưu EPUB…", "Saving EPUB…"));
        modal.set_waiting(true);
        worker(self.tx.clone(), move || {
            let result = files
                .into_iter()
                .try_for_each(|(path, key)| retain_epub(&root, &path, &key).map(|_| ()));
            Ok(Update::Stored(result))
        });
        Ok(())
    }
    pub(super) fn pick_volumes(
        &mut self,
        ui: &Studio,
        id: i64,
        items: Vec<(Source, PathBuf)>,
    ) -> Result<()> {
        let panel = &mut self.studio.series_panel;
        let files = items
            .iter()
            .map(|(src, p)| (p.clone(), src.key.clone()))
            .collect();
        panel.start(
            ui,
            &self.studio.root,
            "add",
            items.into_iter().map(|(s, _)| s).collect(),
            self.studio.work.queue()?,
        )?;
        panel.files = files;
        let i = panel
            .rows
            .iter()
            .position(|s| s.id == id)
            .context("Bộ truyện đã thay đổi")?;
        ui.global::<SeriesUi>().set_group(i as i32 + 2);
        panel.group(ui)
    }
    pub(in crate::studio) fn series_shelf_action(&mut self, ui: &Studio, cmd: &str) -> Result<()> {
        ensure!(
            !self.demo && ui.get_panel() == 9 && !ui.global::<SeriesUi>().get_opened(),
            "Busy"
        );
        let u = ui.global::<SeriesLibrary>();
        u.set_error(Default::default());
        if cmd == "books" {
            u.set_visible(false);
            u.set_renaming(false);
            return Ok(());
        }
        if cmd == "refresh" {
            u.set_notice(Default::default());
            self.studio.series_catalog.recent = None;
            return self.load_series(ui, None);
        }
        ensure!(
            !ui.get_busy()
                && !u.get_loading()
                && !ui.get_translation_dirty()
                && !ui.get_cast_dirty(),
            "Finish editing first"
        );
        let (id, revision) = self
            .studio
            .series_catalog
            .active
            .context("Chọn bộ truyện")?;
        let root = self.studio.root.clone();
        match cmd {
            "rename" => {
                series::library::rename(&root, id, revision, u.get_draft().as_str())?;
                u.set_notice(tr(ui, "Đã đổi tên bộ truyện", "Series renamed"));
                return self.load_series(ui, Some(id));
            }
            "cast" => {
                let panel = &mut self.studio.series_panel;
                panel.start(ui, &root, "library", vec![], self.studio.work.queue()?)?;
                let index = panel
                    .rows
                    .iter()
                    .position(|s| s.id == id)
                    .context("Series changed")?;
                ui.global::<SeriesUi>().set_group(index as i32 + 2);
                panel.group(ui)?;
                return panel.show_volume(ui, &root);
            }
            #[cfg(windows)]
            "add" => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("EPUB", &["epub"])
                    .pick_files()
                {
                    ensure!(
                        !files.is_empty() && files.len() <= 1000,
                        "Select EPUB files"
                    );
                    u.set_loading(true);
                    worker(self.tx.clone(), move || {
                        let items = files
                            .into_iter()
                            .map(|path| {
                                let key = analysis::fingerprint(&path)?;
                                let title = path
                                    .file_stem()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned();
                                Ok((
                                    Source {
                                        key,
                                        title,
                                        project: None,
                                    },
                                    path,
                                ))
                            })
                            .collect::<Result<_>>()?;
                        Ok(Update::Picked(id, items))
                    });
                }
                return Ok(());
            }
            _ => {}
        }
        let (action, index) = cmd.split_once(':').context("Unknown volume")?;
        let entry = self
            .studio
            .series_catalog
            .entries
            .get(index.parse::<usize>()?)
            .context("Unknown volume")?
            .clone();
        let rows = series::list(&root)?;
        let s = rows.iter().find(|s| s.id == id).context("Series changed")?;
        s.volume(&entry.link)?;
        let project = entry
            .project
            .as_ref()
            .and_then(|p| self.books.iter().position(|b| b.belongs_to(p)));
        if let Some(i) = project
            && matches!(action, "audio" | "read")
        {
            self.handle(ui, Event::Book(i));
            if action == "read" {
                ui.invoke_studio_page(0);
                ui.invoke_show_reader();
            } else {
                self.project_action(ui, "project-audio")?;
                self.apply_series_defaults(ui, &entry.link);
            }
            return Ok(());
        }
        #[cfg(windows)]
        if action == "locate" {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("EPUB", &["epub"])
                .pick_file()
            {
                u.set_loading(true);
                worker(self.tx.clone(), move || {
                    retain_epub(&root, &file, &entry.link.key)?;
                    Ok(Update::Linked(id, entry.link.number))
                });
            }
            return Ok(());
        }
        let path = entry
            .path
            .context("Không tìm thấy EPUB. Mở lại Thư viện.")?;
        ensure!(
            analysis::fingerprint(&path)? == entry.link.key,
            "Tệp đã thay đổi. Mở lại Thư viện."
        );
        match action {
            "translate" => {
                ui.invoke_studio_page(4);
                self.prepare_translation(ui, path);
            }
            "audio" => {
                ui.invoke_studio_page(1);
                self.select_files(ui, vec![path]);
            }
            _ => bail!("Missing project"),
        }
        Ok(())
    }
    pub(super) fn apply_series_defaults(&self, ui: &Studio, l: &Link) {
        if let Ok(rows) = series::list(&self.studio.root)
            && let Some(s) = rows.iter().find(|s| s.id == l.id)
            && let Ok(v) = s.volume(l)
            && v.options.settings
            && let Some(recipe) = s.settings(l.number)
        {
            audio_defaults(ui, recipe);
        }
    }
}
