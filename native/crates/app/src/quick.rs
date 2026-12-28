//! Direct narration uses the source language, independent of the editor's cast.
use super::{
    Studio,
    incoming::Audio,
    jobs::{self, ContextJob, OMNI_LOCAL, Outcome},
    model,
    setup_locale::MODELS,
    studio::LANGUAGES,
};
use anyhow::{Context, Result, ensure};
use slint::{Model, ModelRc, SharedString};

// Direct conversion uses the CPU. On small machines prefer the lightweight
// multilingual engine when it supports the book language.
fn order(cores: usize) -> [&'static str; 5] {
    let mut choices = ["vieneu", "kokoro", "supertonic", "espeak", OMNI_LOCAL];
    if cores <= 2 {
        choices[1..=3].rotate_right(1);
    }
    choices
}

fn cpu_order() -> [&'static str; 5] {
    static CORES: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| std::thread::available_parallelism().map_or(4, usize::from));
    order(*CORES)
}

pub fn suggested_install(language: &str) -> Option<reader_runtime::EngineId> {
    cpu_order()
        .into_iter()
        .find(|id| MODELS.iter().any(|g| g.id == *id && supports(g, language)))
        .and_then(|id| id.parse().ok())
}

fn supports(guide: &super::setup_locale::ModelGuide, language: &str) -> bool {
    guide
        .languages
        .iter()
        .any(|tag| tag.split('-').next() == Some(language))
}

fn available(engines: &ModelRc<SharedString>, source: i32) -> Vec<(&'static str, &'static str)> {
    let Some(language) = LANGUAGES.get(source as usize) else {
        return vec![];
    };
    let mut available = vec![];
    // Prefer built-in voices over custom presets. eSpeak is the lightweight fallback.
    for key in cpu_order() {
        if !engines
            .iter()
            .any(|name| jobs::canonical_engine(&name) == key)
        {
            continue;
        }
        if let Some(guide) = MODELS.iter().find(|g| g.id == key && supports(g, language)) {
            available.push((key, guide.title));
        }
    }
    available
}

pub fn bind(ui: &Studio) {
    ui.on_quick_choices(|engines, source, sources| {
        model(
            available(&engines, source)
                .into_iter()
                .map(|(_, title)| title.into())
                .chain(sources.iter())
                .collect(),
        )
    });
}

pub fn engine(ui: &Studio) -> Result<String> {
    let base = engine_at(ui, ui.get_source_index(), ui.get_quick_engine_index())?;
    if base.starts_with("tts:")
        && base == ui.get_audio_model_source().as_str()
        && let Some(m) = ui
            .get_audio_models()
            .row_data(ui.get_audio_model_index() as usize)
    {
        let id = base.split(':').nth(1).context("Unknown voice source")?;
        return Ok(format!("tts:{id}:{m}"));
    }
    Ok(base)
}
pub fn engine_at(ui: &Studio, source: i32, selected: i32) -> Result<String> {
    ensure!(selected >= 0, "Choose a voice source");
    let index = selected as usize;
    let choices = available(&ui.get_engines(), source);
    if let Some((key, _)) = choices.get(index) {
        return Ok((*key).into());
    }
    ui.get_tts_engines()
        .row_data(index - choices.len())
        .map(|v| v.to_string())
        .context("Choose a voice engine")
}
pub fn index(ui: &Studio, source: i32, key: &str) -> i32 {
    let choices = available(&ui.get_engines(), source);
    if key.starts_with("tts:") {
        return ui
            .get_tts_engines()
            .iter()
            .position(|k| k.split(':').nth(1) == key.split(':').nth(1))
            .map_or(-1, |i| (choices.len() + i) as i32);
    }
    let key = jobs::canonical_engine(key);
    choices.iter().position(|(k, _)| *k == key).map_or(
        if choices.is_empty() && !key.is_empty() {
            -1
        } else {
            0
        },
        |i| i as i32,
    )
}
pub fn selected(list: &ModelRc<SharedString>, source: i32, index: i32) -> Result<&'static str> {
    let engines = available(list, source);
    let (key, _) = engines
        .get(index as usize)
        .context("Choose a voice engine")?;
    Ok(key)
}

pub fn voices(ctx: &ContextJob, engine: &str, language: &str) -> Result<Outcome> {
    // The local preset catalog has the same base voice metadata as the worker.
    // Loading a book must not initialize the synthesis model just to list profiles.
    if engine.starts_with("tts:") {
        let db = reader_tts_api::store::Store::open(&ctx.workspace)?;
        let s = db.resolve(engine)?;
        db.refresh_due(&ctx.workspace, &s)?;
        let voices = db
            .compatible(&s, language, false)?
            .into_iter()
            .map(|v| (v.id, v.name))
            .collect();
        return Ok(Outcome::QuickVoices(voices));
    }
    if jobs::canonical_engine(engine) == OMNI_LOCAL {
        let _lease = super::voices::lease(&ctx.workspace, false)?;
        let store = reader_speech::PresetStore::new(ctx.workspace.join("voices"))?;
        let voices = store.list_base_voice_choices(language)?;
        return Ok(Outcome::QuickVoices(voices));
    }
    let worker = jobs::worker(engine, false, &ctx.control.cancel, &ctx.workspace)?;
    Ok(Outcome::QuickVoices(
        worker
            .voices_for_language(language)
            .into_iter()
            .filter(|v| v.is_base_voice())
            .map(|v| {
                let name = if v.label.trim().is_empty() {
                    &v.id
                } else {
                    &v.label
                };
                (v.id.clone(), name.clone())
            })
            .collect(),
    ))
}

pub fn options(ui: &Studio) -> Result<Audio> {
    let index = ui.get_quick_format();
    ensure!((0..11).contains(&index), "Invalid output format");
    let format = match index {
        2 => 0,
        3.. => index + 1,
        _ => index,
    };
    let engine = engine(ui)?;
    Ok(Audio {
        destination: Default::default(),
        format,
        stereo: ui.get_stereo(),
        markup: ui.get_quick_markup() && !engine.starts_with("tts:"),
        cuda: super::model_install::choose_cuda(&engine, ui.get_prefs_device_mode()),
        engine,
        voice: ui.get_quick_voice().trim().into(),
    })
}

#[test]
fn voice_choices_follow_source_and_installed_engines() {
    let engines = model(
        ["espeak", "omnivoice", "vieneu", "kokoro", "supertonic"]
            .map(Into::into)
            .to_vec(),
    );
    let keys = |i| {
        available(&engines, i)
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(0), ["vieneu", "omnivoice"]);
    let both = model(vec![jobs::LEGACY_OMNI.into(), "omnivoice".into()]);
    assert_eq!(available(&both, 0), [("omnivoice", "OmniVoice")]);
    assert_eq!(selected(&both, 0, 0).unwrap(), "omnivoice");
    assert_eq!(order(2)[1], "espeak");
    assert_eq!(order(8)[1], "kokoro");
    assert_eq!(keys(1).len(), 4);
    assert_eq!(keys(2).len(), 3);
    assert_eq!(suggested_install("vi").unwrap().as_str(), "vieneu");
    for lang in LANGUAGES {
        assert!(suggested_install(lang).is_some());
    }
    assert!(keys(-1).is_empty());
    assert!(available(&model(vec!["espeak".into()]), 0).is_empty());
}
