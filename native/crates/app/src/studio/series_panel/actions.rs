use super::*;

impl Reader {
    pub(in crate::studio) fn series_badge(&mut self, ui: &Studio, origin: &str) {
        let rows = series::list(&self.studio.root).unwrap_or_default();
        let l = if rows.is_empty() {
            None
        } else {
            self.series_sources(ui, origin)
                .ok()
                .and_then(|v| v.first().and_then(|src| source_link(&rows, src)))
        };
        let u = ui.global::<SeriesUi>();
        if matches!(origin, "audio" | "translation")
            && let Some(l) = &l
            && let Some(s) = rows.iter().find(|s| s.id == l.id)
        {
            let shelf = ui.global::<SeriesLibrary>();
            let note = format!("{} · {} {}", s.name, tr(ui, "Tập", "Vol."), l.number).into();
            if origin == "audio" {
                self.apply_series_defaults(ui, l);
                if self.studio.imports.len() <= 1 && shelf.get_audio_note().is_empty() {
                    shelf.set_audio_note(note);
                }
            } else if shelf.get_translation_note().is_empty() {
                shelf.set_translation_note(note);
            }
        }
        let text = label(ui, l.as_ref());
        match origin {
            "translation" => {
                self.studio.series_catalog.translation = l.map(|link| link.id);
                u.set_translation_label(text)
            }
            "picker" => u.set_picker_label(text),
            _ => {
                self.studio.series_catalog.audio = l.map(|link| link.id);
                u.set_audio_label(text)
            }
        }
    }
    fn series_sources(&self, ui: &Studio, origin: &str) -> Result<Vec<Source>> {
        let source = |p: &Path| -> Result<Source> {
            Ok(Source {
                key: analysis::fingerprint(p)?,
                title: p
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                project: None,
            })
        };
        match origin {
            "library" => Ok(vec![]),
            "picker" => self.studio.epub.series_sources(),
            "book" => Ok(vec![Source::project(
                self.books.get(self.selected).context("Select a book")?,
            )?]),
            "translation" => {
                let t = &self.studio.translation;
                let key = t
                    .edition
                    .as_ref()
                    .map(|e| e.hash.clone())
                    .or_else(|| t.input.as_ref().map(|p| p.direct_key().into()))
                    .context("Select an EPUB")?;
                Ok(vec![Source {
                    key,
                    title: ui.get_translation_title().to_string(),
                    project: None,
                }])
            }
            "audio" => {
                if let Some((p, _)) = &self.studio.work.project {
                    Ok(vec![Source::project(&production::open_project(p)?)?])
                } else {
                    self.studio.imports.iter().map(|p| source(p)).collect()
                }
            }
            _ => bail!("Unknown source"),
        }
    }
    fn series_recipe(&self, ui: &Studio, book: &Book) -> Result<Recipe> {
        let project = book.project_root()?;
        let history = self.studio.work.queue()?.snapshot()?.jobs;
        for job in history
            .iter()
            .rev()
            .filter(|j| j.project_id == project.to_string_lossy())
        {
            if let Ok(plan) = serde_json::from_str::<Plan>(&job.payload_json) {
                return Ok(plan.recipe);
            }
            if job.kind == "ensemble"
                && let Ok((r, _, _)) = ensemble::settings(job)
            {
                return Ok(r);
            }
        }
        let a = &self.studio.defaults.audio;
        let language = book
            .chapters
            .first()
            .map(|c| c.source_language.clone())
            .unwrap_or_else(|| "vi".into());
        let mut engine = OMNI_LOCAL.to_string();
        for e in ui.get_engines().iter() {
            if local::optional_cast(&self.studio.root, book, 0, e.as_str())?.is_some() {
                engine = e.to_string();
                break;
            }
        }
        Ok(Recipe {
            series: None,
            chapters: None,
            language,
            engine,
            roles: Default::default(),
            voice: String::new(),
            format: if a.quick_format == 2 {
                0
            } else {
                a.quick_format
            },
            split: a.quick_format == 2,
            folder: PathBuf::from(ui.get_prefs_output_dir().as_str()),
            speed: a.speed,
            bitrate: a.bitrate_kbps,
            pause_ms: a.paragraph_pause_ms,
            cover: a.use_cover,
            stereo: a.stereo,
            markup: false,
            cuda: false,
            intro: a.include_introduction,
            preface: a.include_preface_extras,
            notes: a.include_author_notes,
        })
    }
    pub(super) fn commit_membership(&mut self, ui: &Studio, confirmed: bool) -> Result<()> {
        let u = ui.global::<SeriesUi>();
        let root = &self.studio.root;
        let panel = &self.studio.series_panel;
        let sources = panel.sources.clone();
        let origin = panel.origin.clone();
        ensure!(!sources.is_empty(), "Select a book");
        let old = sources
            .iter()
            .filter_map(|src| source_link(&panel.rows, src))
            .collect::<Vec<_>>();
        if u.get_group() == 0 {
            if !old.is_empty() {
                ensure!(
                    old.len() == 1 && sources.len() == 1,
                    "Tách từng tập trong Thư viện"
                );
                let l = &old[0];
                ensure!(
                    !self
                        .studio
                        .work
                        .queue()?
                        .snapshot()?
                        .jobs
                        .iter()
                        .any(|j| !j.state.is_terminal() && series::job_link(j).as_ref() == Some(l)),
                    "Tập đang có tác vụ"
                );
                if !confirmed {
                    u.set_confirm(tr(
                        ui,
                        "Tách tập này khỏi bộ truyện? Tệp Audio đã xuất được giữ nguyên.",
                        "Remove this volume from the series? Exported audio will be kept.",
                    ));
                    self.studio.series_panel.confirm = "apply".into();
                    return Ok(());
                }
                series::edit(root, l.id, None, |s| {
                    s.volume(l)?;
                    s.volumes.remove(&l.number);
                    Ok(())
                })?;
            }
        } else {
            let n = u
                .get_number()
                .trim()
                .parse::<u32>()
                .context("Nhập số tập bắt đầu")?;
            let opts = Options {
                narrator: u.get_narrator(),
                people: u.get_people(),
                voices: u.get_people() && u.get_voices(),
                settings: u.get_settings(),
                terms: u.get_terms(),
            };
            let existing = if u.get_group() == 1 {
                None
            } else {
                Some(panel.selected(ui)?.id)
            };
            let seed = if let [src] = sources.as_slice()
                && let Some(p) = &src.project
                && (old.is_empty()
                    || existing
                        .and_then(|id| panel.rows.iter().find(|s| s.id == id))
                        .and_then(|s| s.volumes.get(&n))
                        .is_some_and(|v| v.audio_project.is_none()))
            {
                let book = production::open_project(p)?;
                let r = self.series_recipe(ui, &book)?;
                Some((book, r))
            } else {
                None
            };
            let id = series::attach(root, existing, &u.get_name(), n, &sources, &opts)?;
            if let Some((book, recipe)) = seed {
                series::seed(
                    root,
                    &Link {
                        id,
                        number: n,
                        key: sources[0].key.clone(),
                    },
                    &book,
                    recipe,
                )?;
            }
            let rows = series::list(root)?;
            let s = rows.iter().find(|s| s.id == id).context("Unknown series")?;
            if origin == "translation"
                && let Some(edition) = &self.studio.translation.edition
            {
                series::edit(root, id, None, |s| {
                    let mut c = edition.context.clone();
                    c.previous_summary = None;
                    c.previous_excerpt = None;
                    s.volumes
                        .get_mut(&n)
                        .unwrap()
                        .context
                        .insert(edition.target.clone(), c);
                    Ok(())
                })?;
            }
            if origin == "audio"
                && opts.settings
                && let Some(r) = s.settings(n)
            {
                audio_defaults(ui, r);
            }
            let end = n + sources.len() as u32 - 1;
            let range = if n == end {
                n.to_string()
            } else {
                format!("{n}–{end}")
            };
            let msg: SharedString = format!(
                "{} · {} {} · {}",
                tr(ui, "Đã lưu", "Saved"),
                tr(ui, "Tập", "Vol."),
                range,
                s.name
            )
            .into();
            let shelf = ui.global::<SeriesLibrary>();
            self.studio.series_catalog.recent = Some((id, n, sources.len()));
            shelf.set_notice(msg.clone());
            match origin.as_str() {
                "translation" => shelf.set_translation_note(msg),
                "picker" => shelf.set_picker_note(msg),
                "audio" => shelf.set_audio_note(msg),
                _ => {}
            }
            if matches!(origin.as_str(), "add" | "book") {
                u.set_opened(false);
                return self.load_series(ui, Some(id));
            }
        }
        if u.get_group() == 0 {
            let shelf = ui.global::<SeriesLibrary>();
            self.studio.series_catalog.recent = None;
            shelf.set_notice(Default::default());
            match origin.as_str() {
                "picker" => shelf.set_picker_note(Default::default()),
                "translation" => shelf.set_translation_note(Default::default()),
                _ => shelf.set_audio_note(Default::default()),
            }
            if ui.get_panel() == 9 {
                self.load_series(ui, None)?;
            }
        }
        self.series_badge(ui, &origin);
        u.set_opened(false);
        Ok(())
    }
    pub(in crate::studio) fn series_action(&mut self, ui: &Studio, cmd: &str) -> Result<()> {
        let u = ui.global::<SeriesUi>();
        u.set_error(Default::default());
        u.set_note(Default::default());
        ensure!(!self.demo, "Demo");
        if u.get_waiting() {
            return Ok(());
        }
        if cmd == "close" {
            u.set_opened(false);
            u.set_confirm(Default::default());
            return Ok(());
        }
        if cmd == "view"
            || cmd == "view-translation"
            || (cmd == "library"
                && ui.get_panel() == 9
                && !series::list(&self.studio.root)?.is_empty())
        {
            let requested = match cmd {
                "view" => self.studio.series_catalog.audio,
                "view-translation" => self.studio.series_catalog.translation,
                _ => None,
            };
            if requested.is_some_and(|id| {
                self.studio
                    .series_catalog
                    .recent
                    .is_some_and(|(last, _, _)| last != id)
            }) {
                ui.global::<SeriesLibrary>().set_notice(Default::default());
                self.studio.series_catalog.recent = None;
            }
            if ui.get_panel() != 9 {
                ui.invoke_navigate(1);
            }
            return self.load_series(ui, requested);
        }
        if matches!(cmd, "library" | "book" | "picker" | "translation" | "audio") {
            ensure!(!ui.get_busy() || cmd == "picker", "Busy");
            let sources = self.series_sources(ui, cmd)?;
            let files = match cmd {
                "audio" if self.studio.work.project.is_none() => self
                    .studio
                    .imports
                    .iter()
                    .zip(&sources)
                    .filter(|(p, _)| epub::is_epub(p))
                    .map(|(p, s)| (p.clone(), s.key.clone()))
                    .collect(),
                "translation" => {
                    let t = &self.studio.translation;
                    let path = if let Some(e) = &t.edition {
                        e.source.clone()
                    } else {
                        t.input
                            .as_ref()
                            .context("Select an EPUB")?
                            .direct_source()?
                            .to_owned()
                    };
                    vec![(path, sources[0].key.clone())]
                }
                "picker" => self.studio.epub.series_files(),
                _ => vec![],
            };
            self.studio.series_panel.start(
                ui,
                &self.studio.root,
                cmd,
                sources,
                self.studio.work.queue()?,
            )?;
            self.studio.series_panel.files = files;
            return Ok(());
        }
        if !u.get_opened() {
            return Ok(());
        }
        let confirmed = cmd == "confirm";
        let pending = std::mem::take(&mut self.studio.series_panel.confirm);
        let cmd = if confirmed {
            u.set_confirm(Default::default());
            pending.as_str()
        } else {
            cmd
        };
        if cmd == "apply" {
            return self.store_membership(ui, confirmed);
        }
        let root = &self.studio.root;
        let panel = &mut self.studio.series_panel;
        match cmd {
            "group" => return panel.group(ui),
            "settings" => {
                u.set_page(0);
                return panel.group(ui);
            }
            "volumes" => {
                u.set_page(1);
                return Ok(());
            }
            "glossary" => {
                u.set_page(4);
                return Ok(());
            }
            "people" | "volume" => return panel.show_volume(ui, root),
            "member" => return panel.member(ui),
            "listen" => {
                ensure!(
                    !ui.get_busy() && panel.engine == OMNI_LOCAL,
                    "Nghe mẫu tại đây chỉ hỗ trợ OmniVoice cục bộ"
                );
                let (key, _) = panel
                    .voices
                    .get(u.get_voice() as usize)
                    .context("Select voice")?;
                let profile = voices::get_profile(root, key)?;
                let (path, _) =
                    voices::playable_wav_path(&profile.preset, reader_speech::VoiceEmotion::ALL[0])
                        .context("No preview WAV available")?;
                self.run_job(ui, true, move |ctx| voices::play_wav(&path, ctx));
                return Ok(());
            }
            _ => {}
        }
        let s = panel.selected(ui)?;
        let n = number(ui, s)?;
        let sid = s.id;
        let revision = s.revision;
        let person = panel
            .members
            .get(u.get_member() as usize)
            .copied()
            .unwrap_or(0);
        let target = panel.targets.get(u.get_target() as usize).copied();
        if !confirmed && (matches!(cmd, "merge" | "split") || cmd == "save" && u.get_rebuild()) {
            u.set_confirm(match cmd {
                "merge" => tr(
                    ui,
                    "Gộp hai hồ sơ trong cả bộ? Giọng của hồ sơ đích được ưu tiên.",
                    "Merge across the series? The destination voice takes priority.",
                ),
                "split" => tr(
                    ui,
                    "Tách vai trong tập này thành nhân vật mới với tên đã nhập?",
                    "Separate this volume’s role as a new character with the entered name?",
                ),
                _ => tr(
                    ui,
                    "Tạo bản Audio mới cho các tập bị ảnh hưởng? TTS qua API có thể phát sinh phí.",
                    "Queue new audio for affected volumes? API speech may cost extra.",
                ),
            });
            panel.confirm = cmd.into();
            return Ok(());
        }
        let mut jobs = Vec::new();
        series::edit(root, sid, Some(revision), |s| {
            match cmd {
                "merge" => s.merge(person, target.context("Chọn nhân vật đích")?)?,
                "split" => s.split(n, person, u.get_character().as_str())?,
                "save" => {
                    ensure!(!ui.get_busy(), "Busy");
                    let p = s.people.get_mut(&person).context("Unknown person")?;
                    if person != 0 {
                        let new = u.get_character().trim().to_string();
                        ensure!(!new.is_empty() && new.len() <= 512, "Nhập tên nhân vật");
                        p.aliases = u
                            .get_aliases()
                            .split([',', '\n'])
                            .map(str::trim)
                            .filter(|x| !x.is_empty() && *x != new)
                            .map(str::to_owned)
                            .collect();
                        if new != p.name {
                            p.aliases.insert(std::mem::replace(&mut p.name, new));
                        }
                    }
                    if let Some((voice, label)) = panel.voices.get(u.get_voice() as usize) {
                        let rule = Rule {
                            engine: panel.engine.clone(),
                            language: panel.language.clone(),
                            voice: voice.clone(),
                            label: label.clone(),
                            locked: u.get_locked(),
                            from: if u.get_scope() == 2 { 1 } else { n },
                            only: u.get_scope() == 1,
                        };
                        if u.get_rebuild() {
                            jobs = series::rebuilds(root, s, person, &rule)?;
                            ensure!(!jobs.is_empty(), "Không có bản Audio phù hợp để tạo lại");
                        }
                        let selected = s.people[&person].voice(n, &panel.engine, &panel.language);
                        if selected.is_none_or(|r| r.voice != *voice || r.locked != u.get_locked())
                            || u.get_scope() != 0
                        {
                            s.people.get_mut(&person).unwrap().assign(rule);
                        }
                    } else {
                        ensure!(!u.get_rebuild(), "Chọn giọng")
                    }
                }
                _ => bail!("Unknown action"),
            }
            Ok(())
        })?;
        panel.rows = series::list(root)?;
        panel.group(ui)?;
        let s = panel.selected(ui)?;
        u.set_volume(
            s.volumes
                .keys()
                .position(|x| *x == n)
                .context("Unknown volume")? as i32,
        );
        if !jobs.is_empty() {
            self.studio.work.queue()?.enqueue_batch(&jobs)?;
            u.set_opened(false);
            ui.invoke_navigate(3);
            self.studio.work.refresh(ui)?;
            return self.start_next(ui);
        }
        panel.show_volume(ui, root)?;
        if cmd == "save" {
            u.set_member(
                panel
                    .members
                    .iter()
                    .position(|id| *id == person)
                    .unwrap_or(0) as i32,
            );
            panel.member(ui)?;
        }
        u.set_note(tr(ui, "Đã lưu", "Saved"));
        Ok(())
    }
}
