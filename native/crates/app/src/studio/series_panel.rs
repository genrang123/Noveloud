use super::*;
mod actions;
pub(in crate::studio) mod library;
use crate::{
    production::{Plan, Recipe},
    queue::JobState,
    series::{self, Link, Options, Rule, Series, Source},
};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Panel {
    rows: Vec<Series>,
    statuses: std::collections::BTreeMap<(i64, u32), String>,
    sources: Vec<Source>,
    files: Vec<(PathBuf, String)>,
    origin: String,
    members: Vec<u64>,
    targets: Vec<u64>,
    voices: Vec<(String, String)>,
    confirm: String,
    engine: String,
    language: String,
}
fn series_title(title: &str) -> &str {
    let trimmed = title
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches([' ', '.', '-', '_']);
    if title.ends_with(|c: char| c.is_ascii_digit()) {
        for marker in ["volume", "vol", "tập", "v"] {
            if let Some(base) = trimmed.to_lowercase().strip_suffix(marker)
                && base.ends_with([' ', '-', '_'])
            {
                let clean =
                    trimmed[..trimmed.len() - marker.len()].trim_end_matches([' ', '-', '_']);
                if !clean.is_empty() {
                    return clean;
                }
            }
        }
    }
    title
}
fn strings(values: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    model(values.into_iter().map(Into::into).collect())
}
fn label(ui: &Studio, l: Option<&Link>) -> SharedString {
    l.map(|l| format!(" · {} {}", tr(ui, "Tập", "Vol."), l.number).into())
        .unwrap_or_default()
}
fn name(ui: &Studio, s: &Series, id: u64) -> String {
    if id == 0 {
        tr(ui, "Người kể", "Narrator").to_string()
    } else {
        s.people[&id].name.clone()
    }
}
fn source_link(rows: &[Series], src: &Source) -> Option<Link> {
    series::find(rows, &src.key, src.project.as_deref())
}
fn number(ui: &Studio, s: &Series) -> Result<u32> {
    s.volumes
        .keys()
        .nth(ui.global::<SeriesUi>().get_volume() as usize)
        .copied()
        .context("Chọn tập")
}
fn audio_defaults(ui: &Studio, r: &Recipe) {
    ui.set_audio_speed(preferences::speed_to_index(r.speed));
    ui.set_audio_pause(preferences::paragraph_pause_to_index(r.pause_ms));
    ui.set_stereo(r.stereo);
    ui.set_use_cover(r.cover);
    ui.set_include_preface(r.preface);
    ui.set_include_intro(r.intro);
    ui.set_include_author_notes(r.notes);
    ui.set_quick_format(if r.split {
        2
    } else if r.format >= 4 {
        r.format - 1
    } else {
        r.format
    });
    if !r.roles.is_empty() {
        ui.set_multi(true);
    }
}
fn catalog(root: &Path, engine: &str, language: &str) -> Result<Vec<(String, String)>> {
    if engine.starts_with("tts:") {
        let db = reader_tts_api::store::Store::open(root)?;
        let source = db.resolve(engine)?;
        return Ok(db
            .compatible(&source, language, true)?
            .into_iter()
            .map(|v| (v.id, v.name))
            .collect());
    }
    if jobs::canonical_engine(engine) == OMNI_LOCAL && root.join("voices").is_dir() {
        return reader_speech::PresetStore::new(root.join("voices"))?
            .list_base_voice_choices(language);
    }
    Ok(vec![])
}

#[test]
fn omnivoice_catalog_keeps_matching_base_voices_in_folder_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for (folder, id, label, languages) in [
        ("A", "zoe", "Zoë", &["en", "vi"][..]),
        ("B", "an", "An", &["vi"][..]),
    ] {
        let path = root.join("voices").join(folder);
        fs::create_dir_all(&path)?;
        fs::write(path.join("neutral.wav"), b"sample")?;
        fs::write(path.join("happy.wav"), b"sample")?;
        fs::write(
            path.join("voice.json"),
            json!({
                "format": "grouped", "version": 1, "id": id, "label": label,
                "language": languages[0], "supported_languages": languages,
            })
            .to_string(),
        )?;
    }
    assert_eq!(
        catalog(root, OMNI_LOCAL, "vi-VN")?,
        [("zoe".into(), "Zoë".into()), ("an".into(), "An".into())]
    );
    assert_eq!(
        catalog(root, LEGACY_OMNI, "en-US")?,
        [("zoe".into(), "Zoë".into())]
    );
    assert!(catalog(root, OMNI_LOCAL, "ja")?.is_empty());
    Ok(())
}

impl Panel {
    fn selected(&self, ui: &Studio) -> Result<&Series> {
        self.rows
            .get((ui.global::<SeriesUi>().get_group() - 2) as usize)
            .context("Chọn bộ truyện")
    }
    fn group(&mut self, ui: &Studio) -> Result<()> {
        let u = ui.global::<SeriesUi>();
        u.set_summary(Default::default());
        u.set_note(Default::default());
        u.set_volumes(Default::default());
        u.set_glossary(Default::default());
        u.set_volume(0);
        let mut opts = Options::default();
        let mut next = 1;
        if u.get_group() >= 2 {
            let s = self.selected(ui)?;
            let current = self
                .sources
                .first()
                .and_then(|src| source_link(&self.rows, src))
                .filter(|l| l.id == s.id);
            let n = current
                .map(|l| l.number)
                .unwrap_or_else(|| s.volumes.keys().next_back().copied().unwrap_or(0) + 1);
            next = n;
            if let Some(v) = s.volumes.get(&n) {
                opts = v.options.clone();
            }
            let count = s.people.values().filter(|p| !p.voices.is_empty()).count();
            let terms = s
                .volumes
                .values()
                .flat_map(|v| v.context.values())
                .flat_map(|c| c.glossary.iter().map(|t| &t.source))
                .collect::<BTreeSet<_>>()
                .len();
            u.set_summary(
                format!(
                    "{}  ·  {} {}  ·  {} {}  ·  {} {}",
                    s.name,
                    s.people.len() - 1,
                    tr(ui, "nhân vật", "characters"),
                    count,
                    tr(ui, "vai có giọng", "voiced roles"),
                    terms,
                    tr(ui, "thuật ngữ", "terms")
                )
                .into(),
            );
            let mut lines = std::collections::BTreeMap::new();
            for v in s.volumes.values() {
                for (lang, c) in &v.context {
                    for g in &c.glossary {
                        lines.insert(format!("{lang} · {}", g.source), g.target.clone());
                    }
                    for a in &c.address_rules {
                        lines.insert(
                            format!("{lang} · {} → {}", a.speaker, a.listener),
                            format!("{} / {}", a.self_term, a.address_term),
                        );
                    }
                }
            }
            u.set_glossary(strings(
                lines.into_iter().map(|(a, b)| format!("{a}   ·   {b}")),
            ));
            u.set_volumes(strings(s.volumes.iter().map(|(n, v)| {
                let info = format!(
                    "{} {}",
                    v.roles.len() + v.review.len(),
                    tr(ui, "nhân vật", "characters")
                );
                format!(
                    "{} {n}    ·    {}     ·    {info}{}",
                    tr(ui, "Tập", "Vol."),
                    v.title,
                    self.statuses
                        .get(&(s.id, *n))
                        .map(|a| format!("    ·    {a}"))
                        .unwrap_or_default()
                )
            })));
            u.set_volume(
                s.volumes
                    .keys()
                    .position(|x| *x == n)
                    .unwrap_or(s.volumes.len().saturating_sub(1)) as i32,
            );
        } else if !self.sources.is_empty() {
            u.set_page(0);
        }
        ui.global::<SeriesLibrary>().set_destination(
            self.selected(ui)
                .map(|s| s.name.as_str())
                .unwrap_or_default()
                .into(),
        );
        u.set_number(next.to_string().into());
        u.set_narrator(opts.narrator);
        u.set_people(opts.people);
        u.set_voices(opts.voices);
        u.set_settings(opts.settings);
        u.set_terms(opts.terms);
        u.set_hint(if self.sources.len() < 2 {
            Default::default()
        } else {
            self.sources
                .iter()
                .map(|x| x.title.as_str())
                .collect::<Vec<_>>()
                .join("  →  ")
                .into()
        });
        Ok(())
    }
    fn show_volume(&mut self, ui: &Studio, root: &Path) -> Result<()> {
        let u = ui.global::<SeriesUi>();
        let s = self.selected(ui)?;
        let n = number(ui, s)?;
        let ids = s.people.keys().copied().collect::<Vec<_>>();
        u.set_members(strings(ids.iter().map(|id| {
            if *id == 0 {
                name(ui, s, *id)
            } else {
                format!("{}   ·   #{}", name(ui, s, *id), id)
            }
        })));
        let recipe = s.settings(n);
        let lang = recipe
            .map(|r| r.language.clone())
            .unwrap_or_else(|| preferences::language_code(ui.get_source_index()).into());
        let engine = recipe
            .map(|r| r.engine.clone())
            .unwrap_or_else(|| OMNI_LOCAL.into());
        let choices = catalog(root, &engine, &lang);
        if let Err(e) = &choices {
            u.set_error(e.to_string().into());
        }
        self.voices = choices.unwrap_or_default();
        self.engine = engine;
        self.language = lang;
        self.members = ids;
        u.set_member(0);
        u.set_page(2);
        self.member(ui)
    }
    fn member(&mut self, ui: &Studio) -> Result<()> {
        let u = ui.global::<SeriesUi>();
        let s = self.selected(ui)?;
        let n = number(ui, s)?;
        let id = *self
            .members
            .get(u.get_member() as usize)
            .context("Chọn nhân vật")?;
        let p = &s.people[&id];
        u.set_character(name(ui, s, id).into());
        u.set_aliases(
            p.aliases
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
        );
        u.set_bio(
            [p.gender.clone(), p.traits.clone()]
                .into_iter()
                .filter(|x| !x.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
                .into(),
        );
        let volumes = s
            .volumes
            .iter()
            .filter(|(_, v)| id == 0 || v.roles.values().any(|x| *x == id))
            .map(|(n, _)| n.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let current = p.voice(n, &self.engine, &self.language);
        u.set_appearances(
            format!(
                "{} · {} · {} {}",
                self.engine,
                self.language,
                tr(ui, "Tập", "Vol."),
                volumes
            )
            .into(),
        );
        u.set_choices(strings(self.voices.iter().map(|(_, label)| label.clone())));
        let voice = current.and_then(|v| self.voices.iter().position(|(key, _)| key == &v.voice));
        u.set_voice(voice.map_or(-1, |i| i as i32));
        u.set_locked(current.is_none_or(|v| v.locked));
        u.set_scope(0);
        u.set_rebuild(false);
        if let Some(rule) = current
            && voice.is_none()
        {
            u.set_error(
                format!(
                    "{} · {}",
                    tr(ui, "Giọng không khả dụng", "Unavailable voice"),
                    rule.label
                )
                .into(),
            );
        }
        let targets: Vec<_> = self
            .members
            .iter()
            .copied()
            .filter(|x| *x != id && *x != 0)
            .collect();
        u.set_matches(strings(
            targets
                .iter()
                .map(|id| format!("{} · #{}", name(ui, s, *id), id)),
        ));
        u.set_target(-1);
        self.targets = targets;
        Ok(())
    }
    fn start(
        &mut self,
        ui: &Studio,
        root: &Path,
        origin: &str,
        sources: Vec<Source>,
        queue: &queue::Queue,
    ) -> Result<()> {
        *self = Self {
            rows: series::list(root)?,
            sources,
            origin: origin.into(),
            ..Default::default()
        };
        for job in queue.snapshot()?.jobs {
            if let Some(l) = series::job_link(&job) {
                let status = match job.state {
                    JobState::Completed if job.kind == "ensemble" => {
                        tr(ui, "Đã phân vai", "Cast ready")
                    }
                    JobState::Completed => tr(ui, "Hoàn thành", "Completed"),
                    JobState::Running => tr(ui, "Đang chạy", "Running"),
                    JobState::Queued => tr(ui, "Đang chờ", "Queued"),
                    JobState::Paused => tr(ui, "Tạm dừng", "Paused"),
                    JobState::Cancelled => tr(ui, "Đã hủy", "Cancelled"),
                    _ => tr(ui, "Cần xử lý", "Needs attention"),
                };
                self.statuses.insert((l.id, l.number), status.to_string());
            }
        }
        let u = ui.global::<SeriesUi>();
        ui.global::<SeriesLibrary>().set_adding(origin == "add");
        u.set_opened(true);
        u.set_confirm(Default::default());
        u.set_attaching(!self.sources.is_empty());
        let first = self.sources.first();
        let title = first.map(|s| s.title.as_str()).unwrap_or("");
        u.set_title(if self.sources.len() > 1 {
            format!(
                "{} {} · {}",
                self.sources.len(),
                tr(ui, "sách", "books"),
                tr(ui, "Đánh số theo thứ tự tệp", "Numbered in file order")
            )
            .into()
        } else {
            title.into()
        });
        u.set_groups(strings(
            [
                tr(ui, "Sách độc lập", "Standalone book").to_string(),
                tr(ui, "Tạo bộ truyện mới", "Create a series").to_string(),
            ]
            .into_iter()
            .chain(self.rows.iter().map(|s| s.name.clone())),
        ));
        let existing = first.and_then(|x| source_link(&self.rows, x));
        let suggestion = self.rows.iter().position(|s| {
            reader_script::casefold(title).contains(&reader_script::casefold(&s.name))
        });
        let idx = existing
            .as_ref()
            .and_then(|l| self.rows.iter().position(|s| s.id == l.id));
        let suggested = if first.is_some() {
            idx.or(suggestion).map_or(0, |i| i as i32 + 2)
        } else if self.rows.is_empty() {
            0
        } else {
            2
        };
        u.set_name(series_title(title).into());
        u.set_group(suggested);
        u.set_page(if first.is_some() { 0 } else { 1 });
        self.group(ui)?;
        if self.sources.is_empty() {
            u.set_groups(strings(self.rows.iter().map(|s| s.name.clone())));
        }
        if existing.is_none() && suggestion.is_some() {
            u.set_note(tr(
                ui,
                "Gợi ý theo tên sách. Kiểm tra số tập rồi bấm Lưu tập.",
                "Suggested from the title. Check the volume number and save.",
            ));
        }
        if self.rows.is_empty() && self.sources.is_empty() {
            u.set_note(tr(
                ui,
                "Nhấp phải vào sách trong Thư viện rồi chọn Bộ truyện.",
                "Right-click a library book and choose Book series.",
            ));
        }
        Ok(())
    }
}
