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
fn order(cores: usize) -> [&'static str; 6] {
    let mut choices = [
        "vieneu",
        "kokoro",
        "supertonic",
        "espeak",
        OMNI_LOCAL,
        "omnivoice",
    ];
    if cores <= 2 {
        choices[1..=3].rotate_right(1);
    }
    choices
}

fn cpu_order() -> [&'static str; 6] {
    static CORES: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| std::thread::available_parallelism().map_or(4, usize::from));
    order(*CORES)
}

pub fn suggested_install(language: &str) -> Option<reader_runtime::EngineId> {
    cpu_order()
        .into_iter()
        .filter(|&id| id != OMNI_LOCAL)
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
        if !engines.iter().any(|name| name == key) {
            continue;
        }
        let id = if key == OMNI_LOCAL { "omnivoice" } else { key };
        if let Some(guide) = MODELS.iter().find(|g| g.id == id && supports(g, language)) {
            available.push((key, if key == OMNI_LOCAL { key } else { guide.title }));
        }
    }
    available
}

pub fn bind(ui: &Studio) {
    ui.on_quick_choices(|engines, source| {
        model(
            available(&engines, source)
                .into_iter()
                .map(|(_, title)| title.into())
                .collect(),
        )
    });
}

pub fn engine(ui: &Studio) -> Result<&'static str> {
    selected(
        &ui.get_engines(),
        ui.get_source_index(),
        ui.get_quick_engine_index(),
    )
}
pub fn index(ui: &Studio, source: i32, key: &str) -> i32 {
    available(&ui.get_engines(), source)
        .iter()
        .position(|(k, _)| *k == key)
        .unwrap_or(0) as i32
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
    if engine == OMNI_LOCAL {
        let _lease = super::voices::lease(&ctx.workspace, false)?;
        let store = reader_speech::PresetStore::new(ctx.workspace.join("voices"))?;
        let voices = store
            .list_user_presets()?
            .into_iter()
            .map(|preset| preset.to_base_voice())
            .filter(|voice| voice.supports_language(language))
            .map(|voice| (voice.id, voice.label))
            .collect();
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
    Ok(Audio {
        destination: Default::default(),
        format,
        stereo: ui.get_stereo(),
        engine: engine(ui)?.into(),
        voice: ui.get_quick_voice().trim().into(),
        markup: ui.get_quick_markup(),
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
