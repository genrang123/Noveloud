use super::*;
use crate::voices::{self, ProfileDraft, ProfileRecord, ProfileSummary, TONE_TAGS};
use reader_speech::{Voice, VoiceEmotion};
use slint::{ComponentHandle, Model};

const DEFAULT_PREVIEW_VI: &str =
    "Trên mỏm đá, ngọn hải đăng vừa sáng. Từ phía xa, một cánh buồm chầm chậm quay về.";
const DEFAULT_PREVIEW_EN: &str =
    "On the cliff, the lighthouse had just lit up. In the distance, a sail slowly turned home.";

fn is_vi(ui: &Studio) -> bool {
    i18n::code(ui.global::<Locale>().get_current()) == "vi"
}

fn lang_index(code: &str) -> i32 {
    let primary = code.trim().split(['-', '_']).next().unwrap_or("vi");
    LANGUAGES
        .iter()
        .position(|l| l.eq_ignore_ascii_case(primary))
        .unwrap_or(0) as i32
}

fn primary_lang_code<'a>(language: &'a str, supported: &'a [String]) -> &'a str {
    supported.first().map(String::as_str).unwrap_or(language)
}

fn format_languages(voice: &Voice) -> String {
    let primary = primary_lang_code(&voice.language, &voice.supported_languages);
    let base = language_name(primary);
    let extra = voice.supported_languages.len().saturating_sub(1);
    if extra > 0 {
        format!("{base} +{extra}")
    } else {
        base.to_owned()
    }
}

fn record_to_item(record: &ProfileSummary, vi: bool) -> VoiceProfileItem {
    let s = record.samples;
    let emotions = 1 + i32::from(s.happy) + i32::from(s.sad) + i32::from(s.angry);
    VoiceProfileItem {
        id: record.voice.id.as_str().into(),
        name: record.voice.label.as_str().into(),
        gender: voices::gender_label(&record.traits.gender, vi).into(),
        age: voices::age_label(&record.meta.age, vi).into(),
        tone: voices::tone_summary(&record.traits.tone, vi).into(),
        language: format_languages(&record.voice).into(),
        emotions,
        has_happy: s.happy,
        has_sad: s.sad,
        has_angry: s.angry,
        favorite: record.meta.favorite,
    }
}

fn slot_filename(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .as_ref()
        .into()
}

fn slots_from_record(record: &ProfileRecord) -> Vec<VoiceEmotionSlot> {
    VoiceEmotion::ALL
        .iter()
        .map(|&emotion| {
            let wav = voices::emotion_wav_path(&record.preset, emotion);
            VoiceEmotionSlot {
                key: emotion.as_str().into(),
                present: wav.is_some(),
                removed: false,
                pending: false,
                file_name: wav.as_deref().map(slot_filename).unwrap_or_default(),
                source_path: SharedString::default(),
            }
        })
        .collect()
}

fn empty_slots() -> Vec<VoiceEmotionSlot> {
    VoiceEmotion::ALL
        .iter()
        .map(|&emotion| VoiceEmotionSlot {
            key: emotion.as_str().into(),
            present: false,
            removed: false,
            pending: false,
            file_name: SharedString::default(),
            source_path: SharedString::default(),
        })
        .collect()
}

fn set_status(ui: &Studio, msg: impl Into<SharedString>, error: bool) {
    ui.set_profile_status(msg.into());
    ui.set_profile_status_error(error);
}

fn refresh_list(ui: &Studio, root: &Path) -> Result<()> {
    let mut all = voices::list_profile_summaries(root)?;
    all.sort_by_key(|record| !record.meta.favorite);
    let total = all.len() as i32;
    let vi = is_vi(ui);
    let filter_lang = ui.get_profile_filter_lang();
    let lang_filter = (filter_lang > 0)
        .then(|| LANGUAGES.get((filter_lang - 1) as usize).copied())
        .flatten();
    let query = search_key(ui.get_profile_query().as_str());

    let mut items = Vec::new();
    let mut labels = Vec::new();
    for record in &all {
        if let Some(code) = lang_filter
            && !record.voice.supports_language(code)
        {
            continue;
        }
        let item = record_to_item(record, vi);
        if !query.is_empty() {
            let haystack = format!(
                "{} {} {} {} {}",
                item.name, item.gender, item.age, item.tone, item.language
            );
            if !search_key(&haystack).contains(&query) {
                continue;
            }
        }
        labels.push(format!("{}   ·   {}", item.name, item.language).into());
        items.push(item);
    }

    let count = items.len();
    ui.set_profile_total_count(total);
    ui.set_profile_items(model(items));
    ui.set_profile_voice_labels(model(labels));
    if ui.get_profile_preview_voice() as usize >= count {
        ui.set_profile_preview_voice(0);
    }
    Ok(())
}

fn load_into_editor(ui: &Studio, record: &ProfileRecord) {
    let (tone_flags, tone_note) = voices::parse_tone(&record.traits.tone);
    let primary = primary_lang_code(&record.preset.language, &record.preset.supported_languages);
    let primary_idx = lang_index(primary);
    let mut lang_flags = vec![false; LANGUAGES.len()];
    for tag in &record.preset.supported_languages {
        let idx = lang_index(tag);
        if idx != primary_idx
            && let Some(slot) = lang_flags.get_mut(idx as usize)
        {
            *slot = true;
        }
    }

    ui.set_profile_creating(false);
    ui.set_profile_editing(false);
    ui.set_profile_id(record.preset.id.as_str().into());
    ui.set_profile_revision(record.preset.revision.as_str().into());
    ui.set_profile_name(record.preset.label.as_str().into());
    ui.set_profile_gender(voices::gender_to_index(&record.traits.gender));
    ui.set_profile_age(voices::age_to_index(&record.meta.age));
    ui.set_profile_tone_flags(model(tone_flags));
    ui.set_profile_tone_note(tone_note.into());
    ui.set_profile_emotions(model(slots_from_record(record)));
    ui.set_profile_language_index(primary_idx);
    ui.set_profile_lang_flags(model(lang_flags));
    ui.set_profile_favorite(record.meta.favorite);
    ui.set_profile_ai_enabled(record.meta.ai_enabled);
    ui.set_profile_unsaved(false);
}

fn reset_new_editor(ui: &Studio) {
    let filter_lang = ui.get_profile_filter_lang();
    let default_lang = if filter_lang > 0 {
        (filter_lang - 1).clamp(0, LANGUAGES.len() as i32 - 1)
    } else {
        ui.get_default_source().clamp(0, LANGUAGES.len() as i32 - 1)
    };
    let lang_flags = vec![false; LANGUAGES.len()];

    ui.set_profile_creating(true);
    ui.set_profile_editing(true);
    ui.set_profile_id(SharedString::default());
    ui.set_profile_revision(SharedString::default());
    ui.set_profile_name(SharedString::default());
    ui.set_profile_gender(0);
    ui.set_profile_age(0);
    ui.set_profile_tone_flags(model(vec![false; TONE_TAGS.len()]));
    ui.set_profile_tone_note(SharedString::default());
    ui.set_profile_emotions(model(empty_slots()));
    ui.set_profile_language_index(default_lang);
    ui.set_profile_lang_flags(model(lang_flags));
    ui.set_profile_favorite(false);
    ui.set_profile_ai_enabled(true);
    ui.set_profile_unsaved(false);
}

fn stage_wav_slot(ui: &Studio, slot_idx: usize, path: &Path) -> Result<()> {
    ensure!(slot_idx < VoiceEmotion::ALL.len(), "Invalid emotion slot");
    voices::validate_wav_file(path)?;
    let mut slots: Vec<VoiceEmotionSlot> = ui.get_profile_emotions().iter().collect();
    if slots.len() != VoiceEmotion::ALL.len() {
        slots = empty_slots();
    }
    slots[slot_idx] = VoiceEmotionSlot {
        key: VoiceEmotion::ALL[slot_idx].as_str().into(),
        present: true,
        removed: false,
        pending: true,
        file_name: slot_filename(path),
        source_path: path.display().to_string().into(),
    };
    ui.set_profile_emotions(model(slots));
    ui.set_profile_unsaved(true);
    set_status(
        ui,
        tr(
            ui,
            "Đã chọn tệp WAV · Bấm Lưu để áp dụng.",
            "WAV selected · Save to apply.",
        ),
        false,
    );
    Ok(())
}

fn collect_draft(ui: &Studio) -> Result<ProfileDraft> {
    let primary_idx = usize::try_from(ui.get_profile_language_index())
        .ok()
        .filter(|&i| i < LANGUAGES.len())
        .unwrap_or(0);
    let primary_lang = LANGUAGES[primary_idx].to_owned();
    let mut supported_languages = vec![primary_lang.clone()];
    for (i, enabled) in ui.get_profile_lang_flags().iter().enumerate() {
        if enabled
            && let Some(&code) = LANGUAGES.get(i)
            && !supported_languages.iter().any(|c| c == code)
        {
            supported_languages.push(code.to_owned());
        }
    }

    let flags: Vec<bool> = ui.get_profile_tone_flags().iter().collect();
    let tone = voices::compose_tone(&flags, ui.get_profile_tone_note().as_str());
    let gender = voices::gender_from_index(ui.get_profile_gender()).to_owned();
    let age = voices::age_from_index(ui.get_profile_age()).to_owned();
    let favorite = ui.get_profile_favorite();
    let ai_enabled = ui.get_profile_ai_enabled();

    let slots: Vec<VoiceEmotionSlot> = ui.get_profile_emotions().iter().collect();
    let pending_path = |idx: usize| -> Option<PathBuf> {
        slots
            .get(idx)
            .filter(|s| s.pending && !s.source_path.is_empty())
            .map(|s| PathBuf::from(s.source_path.as_str()))
    };
    let mut remove_emotions = Vec::new();
    for (idx, &emotion) in VoiceEmotion::ALL.iter().enumerate().skip(1) {
        if slots.get(idx).is_some_and(|s| s.removed && !s.pending) {
            remove_emotions.push(emotion);
        }
    }

    Ok(ProfileDraft {
        name: ui.get_profile_name().to_string(),
        gender,
        age,
        tone,
        language: primary_lang,
        supported_languages,
        favorite,
        ai_enabled,
        neutral_wav: pending_path(0),
        happy_wav: pending_path(1),
        sad_wav: pending_path(2),
        angry_wav: pending_path(3),
        remove_emotions,
    })
}

fn seed_preview_text(ui: &Studio) {
    if ui.get_profile_preview_text().trim().is_empty() {
        ui.set_profile_preview_text(if is_vi(ui) {
            DEFAULT_PREVIEW_VI.into()
        } else {
            DEFAULT_PREVIEW_EN.into()
        });
    }
}

fn select_preview_voice_by_id(ui: &Studio, target_id: &str) {
    if target_id.is_empty() {
        return;
    }
    if let Some(pos) = ui
        .get_profile_items()
        .iter()
        .position(|item| item.id.as_str() == target_id)
    {
        ui.set_profile_preview_voice(pos as i32);
    }
}

fn selected_preview_item(ui: &Studio) -> Result<VoiceProfileItem> {
    let idx = usize::try_from(ui.get_profile_preview_voice())
        .ok()
        .context("Select a voice profile")?;
    ui.get_profile_items()
        .row_data(idx)
        .context("Select a voice profile")
}

impl Reader {
    pub(crate) fn profile_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        if !action.starts_with("profile-") || self.demo {
            return Ok(false);
        }
        if action != "profile-open" && ui.get_panel() != 13 {
            return Ok(false);
        }
        match self.run_profile_action(ui, action) {
            Ok(handled) => Ok(handled),
            Err(error) => {
                set_status(ui, error.to_string(), true);
                Err(error)
            }
        }
    }

    fn run_profile_action(&mut self, ui: &Studio, action: &str) -> Result<bool> {
        let root = self.studio.root.clone();
        match action {
            "profile-open" => {
                ui.invoke_studio_page(13);
                ui.set_profile_view(0);
                ui.set_profile_editing(false);
                ui.set_profile_unsaved(false);
                set_status(ui, SharedString::default(), false);
                seed_preview_text(ui);
                refresh_list(ui, &root)?;
            }
            "profile-load" => {
                set_status(ui, SharedString::default(), false);
                refresh_list(ui, &root)?;
            }
            "profile-new" => {
                set_status(ui, SharedString::default(), false);
                reset_new_editor(ui);
                ui.set_profile_view(1);
            }
            "profile-edit" => {
                if ui.get_profile_view() == 1 {
                    ui.set_profile_editing(true);
                }
            }
            a if a.starts_with("profile-select:") => {
                let id = &a["profile-select:".len()..];
                ensure!(!id.is_empty(), "Missing voice profile ID");
                let record = voices::get_profile(&root, id)?;
                set_status(ui, SharedString::default(), false);
                load_into_editor(ui, &record);
                ui.set_profile_view(1);
            }
            a if a.starts_with("profile-tag:") => {
                let idx = a["profile-tag:".len()..].parse::<usize>()?;
                ensure!(idx < TONE_TAGS.len(), "Invalid voice tag");
                let mut flags: Vec<bool> = ui.get_profile_tone_flags().iter().collect();
                flags.resize(TONE_TAGS.len(), false);
                flags[idx] = !flags[idx];
                ui.set_profile_tone_flags(model(flags));
                ui.set_profile_unsaved(true);
            }
            a if a.starts_with("profile-lang:") => {
                let idx = a["profile-lang:".len()..].parse::<usize>()?;
                ensure!(idx < LANGUAGES.len(), "Invalid language index");
                if idx as i32 != ui.get_profile_language_index() {
                    let mut flags: Vec<bool> = ui.get_profile_lang_flags().iter().collect();
                    flags.resize(LANGUAGES.len(), false);
                    flags[idx] = !flags[idx];
                    ui.set_profile_lang_flags(model(flags));
                    ui.set_profile_unsaved(true);
                }
            }
            #[cfg(windows)]
            a if a.starts_with("profile-pick-wav:") => {
                let idx = a["profile-pick-wav:".len()..].parse::<usize>()?;
                ensure!(idx < VoiceEmotion::ALL.len(), "Invalid emotion slot");
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("WAV", &["wav"])
                    .pick_file()
                {
                    stage_wav_slot(ui, idx, &path)?;
                }
            }
            a if a.starts_with("profile-stage-wav:") => {
                let rest = &a["profile-stage-wav:".len()..];
                let (idx_raw, path_raw) = rest.split_once(':').context("Invalid WAV slot")?;
                let idx = idx_raw.parse::<usize>()?;
                stage_wav_slot(ui, idx, Path::new(path_raw))?;
            }
            a if a.starts_with("profile-remove-wav:") => {
                let idx = a["profile-remove-wav:".len()..].parse::<usize>()?;
                ensure!(
                    idx > 0 && idx < VoiceEmotion::ALL.len(),
                    "Neutral WAV sample cannot be removed"
                );
                let mut slots: Vec<VoiceEmotionSlot> = ui.get_profile_emotions().iter().collect();
                if slots.len() == VoiceEmotion::ALL.len() {
                    let was_existing = !ui.get_profile_creating() && !slots[idx].pending;
                    slots[idx] = VoiceEmotionSlot {
                        key: VoiceEmotion::ALL[idx].as_str().into(),
                        present: false,
                        removed: was_existing || slots[idx].removed,
                        pending: false,
                        file_name: SharedString::default(),
                        source_path: SharedString::default(),
                    };
                    ui.set_profile_emotions(model(slots));
                    ui.set_profile_unsaved(true);
                    set_status(ui, SharedString::default(), false);
                }
            }
            a if a.starts_with("profile-play-row:") => {
                let id = &a["profile-play-row:".len()..];
                let record = voices::get_profile(&root, id)?;
                let wav = voices::emotion_wav_path(&record.preset, VoiceEmotion::Neutral)
                    .context("Neutral WAV sample missing")?;
                set_status(ui, SharedString::default(), false);
                self.run_job(ui, true, move |ctx| voices::play_wav(&wav, ctx));
            }
            a if a.starts_with("profile-play-slot:") => {
                let idx = a["profile-play-slot:".len()..].parse::<usize>()?;
                ensure!(idx < VoiceEmotion::ALL.len(), "Invalid emotion slot");
                let slot = ui
                    .get_profile_emotions()
                    .row_data(idx)
                    .context("Missing emotion slot")?;
                ensure!(slot.present, "No WAV sample in this emotion slot");
                let wav = if slot.pending && !slot.source_path.is_empty() {
                    PathBuf::from(slot.source_path.as_str())
                } else {
                    let id = ui.get_profile_id().to_string();
                    ensure!(!id.is_empty(), "Save the voice profile first");
                    let record = voices::get_profile(&root, &id)?;
                    voices::emotion_wav_path(&record.preset, VoiceEmotion::ALL[idx])
                        .context("WAV sample missing")?
                };
                set_status(ui, SharedString::default(), false);
                self.run_job(ui, true, move |ctx| voices::play_wav(&wav, ctx));
            }
            "profile-save" => {
                let draft = collect_draft(ui)?;
                let saved = if ui.get_profile_creating() {
                    voices::create_profile(&root, &draft)?
                } else {
                    let id = ui.get_profile_id().to_string();
                    let rev = ui.get_profile_revision().to_string();
                    let cast_draft = ui.get_casting().to_string();
                    voices::update_profile(&root, &id, &rev, &draft, &cast_draft)?
                };
                let created_now = ui.get_profile_creating();
                refresh_list(ui, &root)?;
                load_into_editor(ui, &saved);
                let msg = if created_now {
                    tr(ui, "Đã tạo hồ sơ giọng.", "Voice profile created.")
                } else {
                    tr(ui, "Đã lưu thay đổi hồ sơ giọng.", "Voice profile saved.")
                };
                set_status(ui, msg.clone(), false);
                self.studio.message(ui, msg, false);
            }
            "profile-archive" => {
                ensure!(!ui.get_profile_creating(), "Voice profile is not saved yet");
                let id = ui.get_profile_id().to_string();
                let rev = ui.get_profile_revision().to_string();
                let cast_draft = ui.get_casting().to_string();
                let _archived = voices::archive(&root, &id, &rev, &cast_draft)?;
                ui.set_profile_id(SharedString::default());
                ui.set_profile_revision(SharedString::default());
                ui.set_profile_editing(false);
                ui.set_profile_unsaved(false);
                ui.set_profile_view(0);
                refresh_list(ui, &root)?;
                let msg = tr(
                    ui,
                    "Đã chuyển hồ sơ giọng vào thư mục lưu trữ.",
                    "Voice profile moved to archive.",
                );
                set_status(ui, msg.clone(), false);
                self.studio.message(ui, msg, false);
            }
            "profile-preview-open" => {
                if ui.get_profile_items().row_count() == 0 {
                    refresh_list(ui, &root)?;
                }
                let current_id = ui.get_profile_id().to_string();
                select_preview_voice_by_id(ui, &current_id);
                ui.set_profile_preview_emotion(0);
                seed_preview_text(ui);
                set_status(ui, SharedString::default(), false);
                ui.set_profile_view(2);
            }
            a if a.starts_with("profile-preview-open:") => {
                let id = &a["profile-preview-open:".len()..];
                if ui.get_profile_items().row_count() == 0
                    || !ui
                        .get_profile_items()
                        .iter()
                        .any(|item| item.id.as_str() == id)
                {
                    ui.set_profile_filter_lang(0);
                    ui.set_profile_query(SharedString::default());
                    refresh_list(ui, &root)?;
                }
                select_preview_voice_by_id(ui, id);
                ui.set_profile_preview_emotion(0);
                seed_preview_text(ui);
                set_status(ui, SharedString::default(), false);
                ui.set_profile_view(2);
            }
            "profile-preview-wav" => {
                let item = selected_preview_item(ui)?;
                let emo_idx = ui.get_profile_preview_emotion().clamp(0, 3) as usize;
                let emotion = VoiceEmotion::ALL[emo_idx];
                let record = voices::get_profile(&root, item.id.as_str())?;
                let (wav, fallback) = voices::playable_wav_path(&record.preset, emotion)
                    .context("No preview WAV available")?;
                if fallback {
                    set_status(
                        ui,
                        tr(
                            ui,
                            "Chưa có mẫu cảm xúc đã chọn · Đang phát mẫu bình thường.",
                            "Selected emotion missing · Playing neutral sample.",
                        ),
                        false,
                    );
                } else {
                    set_status(ui, SharedString::default(), false);
                }
                self.run_job(ui, true, move |ctx| voices::play_wav(&wav, ctx));
            }
            "profile-preview-tts" => {
                ensure!(
                    ui.get_engines().iter().any(|e| e.as_str() == OMNI_LOCAL),
                    "{}",
                    tr(
                        ui,
                        "Chưa cài đặt OmniVoice. Hãy cài model trong Cài đặt → Audio.",
                        "OmniVoice is not installed. Install it in Settings → Audio."
                    )
                );
                let item = selected_preview_item(ui)?;
                let emo_idx = ui.get_profile_preview_emotion().clamp(0, 3) as usize;
                let emotion = VoiceEmotion::ALL[emo_idx];
                let record = voices::get_profile(&root, item.id.as_str())?;
                let (voice_id, fallback) = voices::emotion_voice_id(&record.preset, emotion);
                let language =
                    primary_lang_code(&record.preset.language, &record.preset.supported_languages)
                        .to_owned();
                let text = ui.get_profile_preview_text().to_string();
                ensure!(
                    !text.trim().is_empty(),
                    "{}",
                    tr(ui, "Hãy nhập văn bản nghe thử.", "Enter sample text first.")
                );
                let cuda = model_install::choose_cuda(OMNI_LOCAL, ui.get_prefs_device_mode());
                if fallback {
                    set_status(
                        ui,
                        tr(
                            ui,
                            "Chưa có mẫu cảm xúc đã chọn · Dùng mẫu bình thường.",
                            "Selected emotion missing · Using neutral sample.",
                        ),
                        false,
                    );
                } else {
                    set_status(ui, SharedString::default(), false);
                }
                self.run_job(ui, true, move |ctx| {
                    voices::synthesize_preview(ctx, &voice_id, &language, &text, cuda)
                });
            }
            "profile-back" => {
                set_status(ui, SharedString::default(), false);
                if ui.get_profile_view() != 0 {
                    ui.set_profile_view(0);
                    ui.set_profile_editing(false);
                    ui.set_profile_unsaved(false);
                    refresh_list(ui, &root)?;
                } else if ui.get_profile_from_audio() {
                    ui.invoke_studio_page(1);
                    ui.set_cast_review(self.studio.work.cast.is_some());
                } else {
                    ui.invoke_navigate(6);
                }
            }
            a if a.starts_with("profile-nav:") => {
                let sec = a["profile-nav:".len()..].parse::<i32>()?;
                ensure!((0..=6).contains(&sec), "Invalid settings section");
                ui.set_profile_editing(false);
                ui.set_profile_unsaved(false);
                set_status(ui, SharedString::default(), false);
                ui.invoke_navigate(5 + sec);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[test]
fn profile_search_keeps_favorites_localized_traits_and_secondary_languages() -> Result<()> {
    use std::fs;

    i_slint_backend_testing::init_no_event_loop();
    let ui = Studio::new()?;
    ui.set_en(false);
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let manual = root.join("voices/An");
    let grouped = root.join("voices/Mai");
    fs::create_dir_all(&manual)?;
    fs::create_dir_all(&grouped)?;
    fs::write(manual.join("neutral.wav"), b"sample")?;
    fs::write(grouped.join("neutral.wav"), b"sample")?;
    fs::write(grouped.join("sad.wav"), b"sample")?;
    fs::write(
        grouped.join("voice.json"),
        r#"{"format":"grouped","version":1,"id":"mai","label":"Mai","language":"vi",
            "supported_languages":["vi","en-US"],"description":"Labels: gender=female; style=warm."}"#,
    )?;
    fs::write(
        root.join(voices::LOCAL_VOICE_META_FILE),
        r#"{"mai":{"favorite":true,"age":"adult"}}"#,
    )?;
    refresh_list(&ui, root)?;
    let rows = ui.get_profile_items();
    assert_eq!(rows.row_count(), 2);
    assert_eq!(rows.row_data(0).unwrap().id, "mai");
    assert_eq!(rows.row_data(1).unwrap().name, "An");

    ui.set_profile_preview_voice(1);
    ui.set_profile_filter_lang(lang_index("en") + 1);
    ui.set_profile_query("  ẤM  ".into());
    refresh_list(&ui, root)?;
    assert_eq!(ui.get_profile_total_count(), 2);
    assert_eq!(ui.get_profile_preview_voice(), 0);
    assert_eq!(ui.get_profile_items().row_count(), 1);
    let item = ui.get_profile_items().row_data(0).unwrap();
    assert_eq!(item.gender, "Nữ");
    assert_eq!(item.age, "Trưởng thành");
    assert_eq!(item.language, "Tiếng Việt +1");
    assert_eq!(item.emotions, 2);
    assert!(item.favorite && item.has_sad && !item.has_happy && !item.has_angry);
    assert_eq!(
        ui.get_profile_voice_labels().row_data(0).unwrap(),
        "Mai   ·   Tiếng Việt +1"
    );
    fs::remove_file(grouped.join("sad.wav"))?;
    refresh_list(&ui, root)?;
    assert!(!ui.get_profile_items().row_data(0).unwrap().has_sad);
    ui.set_profile_query("An".into());
    refresh_list(&ui, root)?;
    assert_eq!(ui.get_profile_items().row_count(), 0);
    Ok(())
}
