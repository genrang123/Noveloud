//! Commands from the TTS tab. Provider work runs on a worker, never from a binding.
use super::*;
#[cfg(test)]
mod tests;
use reader_history::credentials::WindowsCredentialManager as Vault;
use reader_tts_api::{
    Provider, Voice, import,
    store::{PROVIDERS, Source, Store},
    transport,
};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct State {
    pub(super) retry: Option<jobs::api::PreviewRetry>,
    current: i64,
    public: Option<Box<transport::discovery::PublicVoicePage>>,
    selected: BTreeSet<String>,
    import: Option<import::Import>,
    favorite: bool,
    ai: bool,
}
pub(super) fn sources(ui: &Studio, root: &Path) -> Result<()> {
    let db = Store::open(root)?;
    let active: Vec<_> = db
        .sources()?
        .into_iter()
        .filter(|s| s.active && !s.model.is_empty())
        .collect();
    let previous = quick::engine(ui).ok();
    ui.set_tts_sources(model(active.iter().map(|s| s.label().into()).collect()));
    ui.set_tts_engines(model(active.iter().map(|s| s.engine().into()).collect()));
    if let Some(k) = previous {
        ui.set_quick_engine_index(quick::index(ui, ui.get_source_index(), &k));
        audio_models(ui, root, Some(&k))?;
    } else {
        audio_models(ui, root, None)?;
    }
    Ok(())
}
pub(super) fn audio_models(ui: &Studio, root: &Path, chosen: Option<&str>) -> Result<()> {
    let base = quick::engine_at(ui, ui.get_source_index(), ui.get_quick_engine_index())
        .unwrap_or_default();
    ui.set_audio_model_source(Default::default());
    ui.set_audio_models(Default::default());
    ui.set_audio_model_index(-1);
    if base.starts_with("tts:") {
        let db = Store::open(root)?;
        let s = db.resolve(&base)?;
        let models = db.models(&s)?;
        let wanted = chosen
            .and_then(|key| key.splitn(3, ':').nth(2))
            .unwrap_or(&s.model);
        let index = models
            .iter()
            .position(|v| v == wanted)
            .map_or(-1, |i| i as i32);
        if index < 0 && chosen.is_some() && wanted != s.model {
            ui.set_quick_engine_index(-1);
            return Ok(());
        }
        ui.set_audio_models(model(models.into_iter().map(Into::into).collect()));
        ui.set_audio_model_index(index);
        ui.set_audio_model_source(base.into());
    }
    Ok(())
}
fn row(
    id: impl ToString,
    name: impl ToString,
    detail: impl ToString,
    source: &str,
    selected: bool,
) -> TtsItem {
    TtsItem {
        id: id.to_string().into(),
        name: name.to_string().into(),
        detail: detail.to_string().into(),
        source: source.into(),
        selected,
    }
}
fn provider(i: i32) -> Result<Provider> {
    PROVIDERS
        .get(i as usize)
        .copied()
        .context("Unknown speech service")
}
fn show_source(ui: &Studio, s: &Source) {
    ui.set_tts_source(s.name.as_str().into());
    ui.set_tts_model(s.model.as_str().into());
    ui.set_tts_provider(s.provider as i32);
    ui.set_tts_base(if s.provider == Provider::Compatible {
        s.base.as_str().into()
    } else {
        Default::default()
    });
}
fn keys(ui: &Studio, db: &Store, s: &Source) -> Result<Vec<TtsItem>> {
    Ok(db
        .slots(s.id)?
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let label = if k.exhausted {
                tr(ui, "Hết hạn mức", "Quota exhausted")
            } else if !k.verified {
                tr(ui, "Chưa xác minh", "Unverified")
            } else if i == 0 {
                tr(ui, "Khóa chính", "Primary")
            } else {
                tr(ui, "Dự phòng", "Backup")
            };
            row(
                k.id,
                format!("{:02}   {}", i + 1, k.label),
                label,
                if s.manual.is_some() { "manual" } else { "auto" },
                s.manual.map_or(i == 0, |id| k.id == id),
            )
        })
        .collect())
}
impl State {
    fn refresh(&mut self, ui: &Studio, db: &Store, root: &Path, page: i32) -> Result<()> {
        let mut rows = vec![];
        if page == 0 {
            for s in db.sources()? {
                let detail = if s.active {
                    format!(
                        "{}   ·   {} {}",
                        s.model,
                        db.slots(s.id)?.len(),
                        tr(ui, "khóa", "keys")
                    )
                } else {
                    tr(ui, "Mất kết nối · Liên kết lại", "Disconnected · Reconnect").to_string()
                };
                rows.push(row(
                    s.id,
                    s.name,
                    detail,
                    &format!("{:?}", s.provider),
                    s.id == self.current,
                ));
            }
        } else if page == 2 {
            let s = db.source(self.current)?;
            show_source(ui, &s);
            ui.set_tts_catalog_path(db.catalog_path(s.id)?.into());
            rows = keys(ui, db, &s)?;
        } else if matches!(page, 4 | 5) {
            let all = db.sources()?;
            if page == 5 && self.current == 0 {
                self.current = all
                    .iter()
                    .find(|s| s.active)
                    .context("Connect a TTS service first")?
                    .id;
            }
            let query = ui.get_tts_query().trim().to_lowercase();
            let lang = ui.get_tts_language();
            ui.set_tts_source(Default::default());
            if self.current == 0 {
                ui.set_tts_provider(-1);
            }
            for s in all
                .iter()
                .filter(|s| s.active && (self.current == 0 || self.current == s.id))
            {
                db.refresh_due(root, s)?;
                if self.current == s.id {
                    show_source(ui, s)
                }
                if page == 5
                    && let Some(public) = &self.public
                {
                    for (i, item) in public.voices.iter().enumerate() {
                        let v = &item.voice;
                        let desc = format!(
                            "{} · {} · {}",
                            v.languages.join(", "),
                            item.accent,
                            v.gender
                        );
                        if !query.is_empty()
                            && !format!("{} {desc}", v.name).to_lowercase().contains(&query)
                        {
                            continue;
                        }
                        if !lang.is_empty()
                            && !v
                                .languages
                                .iter()
                                .any(|code| code.split('-').next() == Some(lang.as_str()))
                        {
                            continue;
                        }
                        rows.push(row(
                            format!("public/{i}"),
                            &v.name,
                            desc,
                            "ElevenLabs",
                            false,
                        ));
                    }
                    continue;
                }
                let profiles = if page == 4 {
                    db.saved_profiles(s.id)?
                } else {
                    db.profiles(s.id)?
                };
                for p in profiles {
                    if page == 4 && ui.get_tts_favorites() && !p.favorite {
                        continue;
                    }
                    if !lang.is_empty() && !p.supports(lang.as_str()) {
                        continue;
                    }
                    let v = p.voice;
                    let languages = v.languages.join(", ");
                    let detail = [&languages, &v.gender, &v.age, &v.tone]
                        .into_iter()
                        .filter(|t| !t.is_empty())
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(" · ");
                    if !query.is_empty()
                        && !format!("{} {detail} {}", v.name, s.name)
                            .to_lowercase()
                            .contains(&query)
                    {
                        continue;
                    }
                    let id = format!("{}/{}", s.id, v.id);
                    rows.push(row(
                        &id,
                        v.name,
                        detail,
                        &s.name,
                        if page == 5 {
                            self.selected.contains(&id)
                        } else {
                            p.favorite
                        },
                    ));
                }
            }
            if page == 4 && self.current == 0 && root.join("voices").is_dir() {
                for entry in crate::voices::list_profiles(root)? {
                    if ui.get_tts_favorites() && !entry.meta.favorite {
                        continue;
                    }
                    let local = entry.preset.to_base_voice();
                    if !lang.is_empty() && !local.supports_language(&lang) {
                        continue;
                    }
                    let detail = format!(
                        "{} · {} · {}",
                        entry.traits.gender, entry.meta.age, entry.traits.tone
                    );
                    if !query.is_empty()
                        && !format!("{} {detail}", local.label)
                            .to_lowercase()
                            .contains(&query)
                    {
                        continue;
                    }
                    rows.push(row(
                        format!("local/{}", local.id),
                        local.label,
                        detail,
                        "OmniVoice",
                        entry.meta.favorite,
                    ));
                }
                rows.sort_by_key(|r| !r.selected);
            }
            let count = if page == 5 {
                self.selected.len()
            } else {
                rows.len()
            };
            ui.set_tts_status(
                format!(
                    "{count} {}",
                    if page == 5 {
                        tr(ui, "giọng đã chọn", "selected")
                    } else {
                        tr(ui, "giọng đã lưu", "saved voices")
                    }
                )
                .into(),
            );
        } else if page == 8 {
            rows.push(row(
                "favorite",
                tr(ui, "Yêu thích", "Favorite"),
                "",
                "toggle",
                self.favorite,
            ));
            rows.push(row(
                "ai",
                tr(ui, "Cho phép AI phân vai", "Allow AI casting"),
                "",
                "toggle",
                self.ai,
            ));
        }
        ui.set_tts_public(self.public.is_some());
        ui.set_tts_public_next(
            self.public
                .as_ref()
                .is_some_and(|list| list.next_page.is_some()),
        );
        ui.set_tts_items(model(rows));
        ui.set_tts_page(page);
        Ok(())
    }
}
impl Reader {
    pub(super) fn public_voices(
        &mut self,
        ui: &Studio,
        id: i64,
        page: Box<transport::discovery::PublicVoicePage>,
    ) -> Result<()> {
        let t = &mut self.studio.tts;
        if ui.get_tts_open() && t.current == id && ui.get_tts_page() == 5 {
            t.public = Some(page);
            t.selected.clear();
            t.refresh(ui, &Store::open(&self.studio.root)?, &self.studio.root, 5)?;
            ui.set_tts_status(tr(
                ui,
                "Để dùng giọng công khai, hãy thêm giọng vào tài khoản ElevenLabs rồi đồng bộ.",
                "To use a public voice, add it to your ElevenLabs account and sync.",
            ));
        }
        Ok(())
    }
    pub(super) fn tts_ready(&mut self, ui: &Studio, id: i64, page: i32) -> Result<()> {
        sources(ui, &self.studio.root)?;
        let db = Store::open(&self.studio.root)?;
        let t = &mut self.studio.tts;
        t.current = id;
        t.selected.clear();
        ui.set_tts_status(tr(ui, "Đã đồng bộ", "Synchronized"));
        if ui.get_tts_open() {
            t.refresh(ui, &db, &self.studio.root, page)?;
        }
        Ok(())
    }
    pub(super) fn tts_command(&mut self, ui: &Studio, command: &str) -> Result<()> {
        let (cmd, arg) = command.split_once(':').context("Invalid TTS command")?;
        if ui.get_panel() != 3 || ui.get_settings_section() != 2 {
            return Ok(());
        }
        let mut db = Store::open(&self.studio.root)?;
        let t = &mut self.studio.tts;
        ui.set_tts_open(true);
        ui.set_tts_failed(false);
        ui.set_tts_status(Default::default());
        let page = ui.get_tts_page();
        if !matches!(
            cmd,
            "open-public" | "next-public" | "preview-voice" | "search-voices" | "filter-language"
        ) {
            t.public = None;
        }
        let next = match cmd {
            "filter-favorite" => {
                ui.set_tts_favorites(!ui.get_tts_favorites());
                4
            }
            "open-public" | "next-public" if page == 5 => {
                let s = db.source(t.current)?;
                ensure!(s.provider == Provider::ElevenLabs, "Unknown source");
                let page = if cmd == "next-public" {
                    t.public
                        .as_ref()
                        .and_then(|list| list.next_page)
                        .context("No more voices")?
                } else {
                    0
                };
                let slot = s
                    .manual
                    .or_else(|| db.slots(s.id).ok()?.first().map(|k| k.id))
                    .context("Missing key")?;
                self.run_job(ui, true, move |ctx| {
                    let key = Store::open(&ctx.workspace)?.secret(&Vault, &s, slot)?;
                    let query = transport::discovery::ElevenLabsPublicQuery {
                        page,
                        page_size: 100,
                        ..Default::default()
                    };
                    let list = transport::discovery::discover_elevenlabs_public(
                        &s.access(&key),
                        &query,
                        Some(&ctx.control.cancel),
                    )?;
                    Ok(Outcome::PublicVoices(s.id, Box::new(list)))
                });
                return Ok(());
            }
            "preview-voice" if arg.starts_with("public/") => {
                let i = arg[7..].parse::<usize>()?;
                let url = t
                    .public
                    .as_ref()
                    .and_then(|list| list.voices.get(i))
                    .and_then(|item| item.voice.preview_url.clone())
                    .context("Sample unavailable")?;
                self.run_job(ui, true, move |ctx| jobs::api::sample(ctx, &url));
                return Ok(());
            }
            "open-connections" | "cancel-add" => {
                ui.set_tts_secret(Default::default());
                ui.set_tts_query(Default::default());
                ui.set_tts_language(Default::default());
                *t = Default::default();
                db.cleanup(&Vault)?;
                0
            }
            "new-connection" => {
                t.current = 0;
                ui.set_tts_provider(0);
                return Ok(());
            }
            "new-key" | "provider-changed" => return Ok(()),
            "open-connection" => {
                t.current = arg.parse()?;
                let s = db
                    .sources()?
                    .into_iter()
                    .find(|s| s.id == t.current)
                    .context("Unknown connection")?;
                show_source(ui, &s);
                if s.active {
                    2
                } else {
                    ui.set_tts_name(s.name.into());
                    ui.set_tts_secret(Default::default());
                    3
                }
            }
            "connect" | "add-key" => {
                let mut key = ui.get_tts_secret().to_string();
                ui.set_tts_secret(Default::default());
                let s = if cmd == "connect" {
                    Source::new(
                        provider(ui.get_tts_provider())?,
                        &ui.get_tts_name(),
                        &ui.get_tts_base(),
                        "",
                    )?
                } else {
                    db.sources()?
                        .into_iter()
                        .find(|s| s.id == t.current)
                        .context("Unknown connection")?
                };
                ensure!(
                    key.len() <= 2400
                        && !key.chars().any(|c| c.is_control() || c.is_whitespace())
                        && (s.provider == Provider::Compatible || !key.is_empty()),
                    "Enter one API key"
                );
                ui.set_tts_status(tr(ui, "Đang kiểm tra kết nối…", "Checking connection…"));
                self.run_job(ui, true, move |ctx| {
                    use zeroize::Zeroize;
                    let result = (|| -> Result<_> {
                        let cat = Store::open(&ctx.workspace)?.probe(&s, &key, None)?;
                        ctx.control.checkpoint()?;
                        let page = if s.id == 0 && !cat.voices.is_empty() {
                            5
                        } else {
                            2
                        };
                        let s = Store::open(&ctx.workspace)?.connect(&Vault, s, &key, cat)?;
                        Ok(Outcome::TtsReady(s.id, page))
                    })();
                    key.zeroize();
                    result
                });
                return Ok(());
            }
            "sync-voices" | "test-key" | "save-model" | "save-catalog" => {
                let path =
                    (cmd == "save-catalog").then(|| ui.get_tts_catalog_path().trim().to_owned());
                let id = t.current;
                let target = if cmd == "test-key" {
                    Some(arg.parse::<i64>()?)
                } else {
                    None
                };
                let requested = (cmd == "save-model").then(|| ui.get_tts_model().trim().to_owned());
                self.run_job(ui, true, move |ctx| {
                    let mut db = Store::open(&ctx.workspace)?;
                    for mut s in db
                        .sources()?
                        .into_iter()
                        .filter(|s| s.active && (id == 0 || s.id == id))
                    {
                        let old = s.clone();
                        if let Some(v) = &requested {
                            ensure!(reader_tts_api::store::valid_id(v), "Invalid model");
                            s.model = v.clone();
                        }
                        let mut results = vec![];
                        for slot in db
                            .slots(s.id)?
                            .into_iter()
                            .filter(|k| target.is_none_or(|n| k.id == n))
                        {
                            ctx.control.checkpoint()?;
                            let key = db.secret(&Vault, &s, slot.id)?;
                            let cat = db.probe(&s, &key, path.as_deref())?;
                            ensure!(
                                requested.is_none()
                                    || cat.models.is_empty()
                                    || cat.models.contains(&s.model),
                                "Model unavailable"
                            );
                            results.push((slot.id, cat));
                        }
                        ctx.control.checkpoint()?;
                        db.publish_all(&old, &s, &results, path.as_deref())?;
                        if let Some(slot) = target {
                            db.quota(slot, false)?;
                        }
                    }
                    Ok(Outcome::TtsReady(id, page))
                });
                return Ok(());
            }

            "key-mode" | "select-key" | "prioritize-key" => {
                let id = t.current;
                let (manual, first) = match cmd {
                    "select-key" => (Some(arg.parse()?), None),
                    "prioritize-key" => (None, Some(arg.parse()?)),
                    _ if arg == "manual" => (db.slots(id)?.first().map(|k| k.id), None),
                    _ => (None, None),
                };
                db.select(id, manual, first)?;
                2
            }
            "delete-key" => {
                db.remove_slot(&Vault, &db.source(t.current)?, arg.parse()?)?;
                2
            }
            "cancel-import" | "cancel-manual-voice" | "cancel-add-key" | "cancel-disconnect" => {
                t.import = None;
                if db.source(t.current).is_ok() { 2 } else { 0 }
            }
            "open-disconnect" => {
                let s = db.source(t.current)?;
                let count = db.profiles(s.id)?.iter().filter(|p| p.saved).count();
                let affected = self
                    .studio
                    .work
                    .queue()?
                    .snapshot()?
                    .jobs
                    .into_iter()
                    .filter(|job| job.payload_json.contains(&format!("tts:{}:", s.id)))
                    .map(|job| job.project_id)
                    .collect::<BTreeSet<_>>()
                    .len();
                ui.set_tts_status(
                    format!(
                        "{count} {} · {affected} {}",
                        tr(ui, "giọng đã lưu", "saved voices"),
                        tr(ui, "dự án trong hàng đợi", "projects in the queue")
                    )
                    .into(),
                );
                10
            }
            "confirm-disconnect" if page == 10 => {
                db.disconnect(&Vault, &db.source(t.current)?)?;
                sources(ui, &self.studio.root)?;
                t.current = 0;
                0
            }
            "audio-voices" => {
                t.current = db.resolve(&quick::engine(ui)?)?.id;
                t.selected.clear();
                ui.set_tts_language(preferences::language_code(ui.get_source_index()).into());
                ui.set_tts_query(Default::default());
                5
            }
            "open-saved" | "open-discover" => {
                t.selected.clear();
                ui.set_tts_language(Default::default());
                ui.set_tts_query(Default::default());
                if cmd == "open-saved" { 4 } else { 5 }
            }
            "filter-source" => {
                let ids = db
                    .sources()?
                    .into_iter()
                    .filter(|s| s.active)
                    .map(|s| s.id)
                    .collect::<Vec<_>>();
                t.current = if t.current == 0 {
                    ids.first().copied().unwrap_or(0)
                } else {
                    ids.iter()
                        .skip_while(|i| **i != t.current)
                        .nth(1)
                        .copied()
                        .unwrap_or(0)
                };
                t.selected.clear();
                page
            }
            "search-voices" | "filter-language" => page,
            "toggle-select" => {
                if !t.selected.remove(arg) {
                    t.selected.insert(arg.to_owned());
                }
                5
            }
            "save-selected" => {
                let keys = t
                    .selected
                    .iter()
                    .map(|k| {
                        let (id, v) = k.split_once('/').context("Unknown voice")?;
                        ensure!(id.parse::<i64>()? == t.current, "Source changed");
                        Ok(v.to_owned())
                    })
                    .collect::<Result<Vec<_>>>()?;
                db.save(t.current, &keys, true)?;
                t.selected.clear();
                4
            }
            "open-import" => {
                t.import = None;
                ui.set_tts_file(Default::default());
                6
            }
            "pick-import-file" => {
                t.import = None;
                ui.set_tts_file(Default::default());
                ui.set_tts_items(Default::default());
                #[cfg(windows)]
                if let Some(file) = rfd::FileDialog::new()
                    .add_filter("CSV / JSON", &["csv", "json"])
                    .pick_file()
                {
                    use std::io::Read;
                    let mut data = Vec::new();
                    fs::File::open(&file)?
                        .take(4 * 1024 * 1024 + 1)
                        .read_to_end(&mut data)?;
                    let list = import::parse(
                        &data,
                        file.extension()
                            .is_some_and(|x| x.eq_ignore_ascii_case("json")),
                    )?;
                    ui.set_tts_file(
                        file.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .as_ref()
                            .into(),
                    );
                    ui.set_tts_items(model(
                        list.voices
                            .iter()
                            .map(|v| row(&v.id, &v.name, v.languages.join(", "), "", true))
                            .collect(),
                    ));
                    if list.duplicates > 0 {
                        ui.set_tts_status(
                            format!(
                                "{} {} {}",
                                tr(ui, "Bỏ qua", "Skipped"),
                                list.duplicates,
                                tr(
                                    ui,
                                    "dòng trùng Voice ID. Giữ nguyên các chỉnh sửa đã lưu.",
                                    "duplicate voice IDs. Saved edits are preserved."
                                )
                            )
                            .into(),
                        );
                    }
                    t.import = Some(list);
                }
                return Ok(());
            }
            "import-voices" => {
                db.import(
                    &db.source(t.current)?,
                    &t.import.as_ref().context("Choose a file")?.voices,
                )?;
                t.import = None;
                4
            }
            "open-manual-voice" => {
                ui.set_tts_name(Default::default());
                ui.set_tts_voice(Default::default());
                ui.set_tts_language(Default::default());
                7
            }
            "add-manual-voice" => {
                let v = Voice {
                    id: ui.get_tts_voice().trim().into(),
                    name: ui.get_tts_name().trim().into(),
                    languages: ui
                        .get_tts_language()
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect(),
                    ..Default::default()
                };
                db.import(&db.source(t.current)?, &[v])?;
                ui.set_tts_language(Default::default());
                4
            }
            "open-voice" | "preview-voice" if arg.starts_with("local/") => {
                let id = &arg[6..];
                if cmd == "open-voice" {
                    self.profile_action(ui, "profile-open")?;
                    self.profile_action(ui, &format!("profile-select:{id}"))?;
                } else {
                    let profile = crate::voices::get_profile(&self.studio.root, id)?;
                    let path = crate::voices::emotion_wav_path(
                        &profile.preset,
                        reader_speech::VoiceEmotion::Neutral,
                    )
                    .context("Neutral sample missing")?;
                    self.run_job(ui, true, move |ctx| crate::voices::play_wav(&path, ctx));
                }
                return Ok(());
            }
            "open-voice" | "preview-voice" => {
                let id = if let Some((source, id)) = arg.split_once('/') {
                    t.current = source.parse()?;
                    id
                } else {
                    arg
                };
                let s = db.source(t.current)?;
                show_source(ui, &s);
                let p = db
                    .profiles(s.id)?
                    .into_iter()
                    .find(|p| p.voice.id == id)
                    .context("Voice unavailable")?;
                if cmd == "preview-voice"
                    && let Some(url) = p.voice.preview_url
                {
                    self.run_job(ui, true, move |ctx| jobs::api::sample(ctx, &url));
                    return Ok(());
                }
                t.favorite = p.favorite;
                t.ai = p.ai;
                ui.set_tts_voice(p.voice.id.into());
                ui.set_tts_name(p.voice.name.into());
                ui.set_tts_language(p.voice.languages.join(", ").into());
                if cmd == "preview-voice" { 9 } else { 8 }
            }
            "copy-voice-id" => {
                arboard::Clipboard::new()?.set_text(ui.get_tts_voice().to_string())?;
                ui.set_tts_status(tr(ui, "Đã sao chép", "Copied"));
                return Ok(());
            }
            "toggle-voice-flag" => {
                if arg == "favorite" {
                    t.favorite = !t.favorite
                } else if arg == "ai" {
                    t.ai = !t.ai
                }
                8
            }
            "save-voice" => {
                db.edit(
                    t.current,
                    &ui.get_tts_voice(),
                    &ui.get_tts_name(),
                    &ui.get_tts_language(),
                    t.favorite,
                    t.ai,
                )?;
                ui.set_tts_language(Default::default());
                4
            }
            "remove-voice" => {
                db.save(t.current, &[ui.get_tts_voice().to_string()], false)?;
                ui.set_tts_language(Default::default());
                4
            }
            "open-preview" => 9,
            "generate-preview" if page == 9 => {
                let s = db.source(t.current)?;
                let voice = ui.get_tts_voice().to_string();
                let text = ui.get_tts_text().trim().to_owned();
                let lang = ui
                    .get_tts_language()
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                ensure!(
                    !text.is_empty() && text.chars().count() <= 500,
                    "Enter up to 500 characters"
                );
                self.run_job(ui, true, move |ctx| {
                    jobs::api::preview(ctx, &s, &voice, &lang, &text)
                });
                return Ok(());
            }
            _ => bail!("Unsupported voice action"),
        };
        t.refresh(ui, &db, &self.studio.root, next)
    }
}
