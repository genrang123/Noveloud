use super::{Locale, Studio, i18n, preferences};
use slint::ComponentHandle;
use std::path::Path;
pub(super) fn apply(ui: &Studio, s: &preferences::SettingsV40, root: &Path) {
    ui.set_prefs_motion_mode(s.general.motion_mode.to_index());
    ui.set_reduce_motion(s.general.reduce_motion());
    ui.set_prefs_close_behavior(s.general.close_behavior.to_index());
    ui.set_prefs_notify_on_finish(s.general.notify_on_finish);

    ui.set_default_format(s.audio.quick_format);
    ui.set_prefs_bitrate_index(preferences::bitrate_to_index(s.audio.bitrate_kbps));
    ui.set_use_cover(s.audio.use_cover);
    ui.set_default_stereo(s.audio.stereo);
    ui.set_prefs_speed_index(preferences::speed_to_index(s.audio.speed));
    ui.set_default_pause(preferences::paragraph_pause_to_index(
        s.audio.paragraph_pause_ms,
    ));
    ui.set_prefs_chapter_pause_index(preferences::chapter_pause_to_index(
        s.audio.chapter_pause_ms,
    ));
    ui.set_prefs_title_pause_index(preferences::title_pause_to_index(s.audio.title_pause_ms));
    ui.set_prefs_device_mode(s.audio.device_mode.to_index());
    ui.set_cuda(s.audio.device_mode == preferences::DeviceMode::Gpu);
    ui.set_prefs_missing_voice_policy(s.audio.missing_voice_policy.to_index());
    ui.set_prefs_include_preface_extras(s.audio.include_preface_extras);
    ui.set_prefs_include_introduction(s.audio.include_introduction);
    ui.set_prefs_include_author_notes(s.audio.include_author_notes);
    ui.set_default_source(preferences::language_index(
        &s.audio.default_source_language,
    ));

    ui.set_default_target(preferences::language_index(&s.translation.target_language));
    ui.set_prefs_translation_style(s.translation.style.to_index());
    ui.set_prefs_glossary_name(s.translation.default_glossary_name.clone().into());
    ui.set_prefs_translation_prompt(s.translation.custom_instructions.clone().into());
    ui.set_prefs_export_epub(s.translation.export_epub_after_translate);
    ui.set_default_auto(s.translation.auto_audio_after_translate);

    let out_dir = if s.storage.default_output_dir.is_empty() {
        root.join("Audiobooks").display().to_string()
    } else {
        s.storage.default_output_dir.clone()
    };
    ui.set_prefs_output_dir(out_dir.into());
    ui.set_prefs_cache_days_index(preferences::cache_days_to_index(
        s.storage.cache_retention_days,
    ));
    ui.set_prefs_cache_limit_index(preferences::cache_limit_to_index(s.storage.cache_limit_gb));

    ui.set_prefs_parallel_books(s.advanced.parallel_independent_books);
}

pub(super) fn read(ui: &Studio, current: &mut preferences::SettingsV40) {
    current.general.interface_language = i18n::code(ui.global::<Locale>().get_current()).into();
    current.general.motion_mode = preferences::MotionMode::from_index(ui.get_prefs_motion_mode());
    current.general.close_behavior =
        preferences::CloseBehavior::from_index(ui.get_prefs_close_behavior());
    current.general.notify_on_finish = ui.get_prefs_notify_on_finish();

    current.audio.quick_format = ui.get_default_format();
    current.audio.bitrate_kbps = preferences::bitrate_from_index(ui.get_prefs_bitrate_index());
    current.audio.use_cover = ui.get_use_cover();
    current.audio.stereo = ui.get_default_stereo();
    current.audio.speed = preferences::speed_from_index(ui.get_prefs_speed_index());
    current.audio.paragraph_pause_ms =
        preferences::paragraph_pause_from_index(ui.get_default_pause());
    current.audio.chapter_pause_ms =
        preferences::chapter_pause_from_index(ui.get_prefs_chapter_pause_index());
    current.audio.title_pause_ms =
        preferences::title_pause_from_index(ui.get_prefs_title_pause_index());
    current.audio.device_mode = preferences::DeviceMode::from_index(ui.get_prefs_device_mode());
    current.audio.missing_voice_policy =
        preferences::MissingVoicePolicy::from_index(ui.get_prefs_missing_voice_policy());
    current.audio.include_preface_extras = ui.get_prefs_include_preface_extras();
    current.audio.include_introduction = ui.get_prefs_include_introduction();
    current.audio.include_author_notes = ui.get_prefs_include_author_notes();
    current.audio.default_source_language =
        preferences::language_code(ui.get_default_source()).into();

    current.translation.target_language =
        preferences::language_code(ui.get_default_target()).into();
    current.translation.style =
        preferences::TranslationStyle::from_index(ui.get_prefs_translation_style());
    current.translation.default_glossary_name = ui.get_prefs_glossary_name().to_string();
    current.translation.custom_instructions = ui.get_prefs_translation_prompt().to_string();
    current.translation.export_epub_after_translate = ui.get_prefs_export_epub();
    current.translation.auto_audio_after_translate = ui.get_default_auto();

    current.storage.default_output_dir = ui.get_prefs_output_dir().to_string();
    current.storage.cache_retention_days =
        preferences::cache_days_from_index(ui.get_prefs_cache_days_index());
    current.storage.cache_limit_gb =
        preferences::cache_limit_from_index(ui.get_prefs_cache_limit_index());

    current.advanced.parallel_independent_books = ui.get_prefs_parallel_books();
    current.advanced.mcp_allow_controls = ui.get_allow_controls();
    current.advanced.mcp_allow_text = ui.get_allow_text();
    current.sanitize();
}
