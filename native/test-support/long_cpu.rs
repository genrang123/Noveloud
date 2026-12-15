//! Shared workload for offline CPU checks and fresh installations in a temporary store.
use anyhow::{Result, ensure};
use reader_speech::{Device, Engine, TtsWorker, WorkerConfig, validate_wav};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const OPENERS: &[&str] = &[
    "Before sunrise",
    "In the quiet afternoon",
    "After the evening bell",
    "During the first light of morning",
    "At the end of a windy day",
    "While the town clock was striking",
    "As the mist lifted from the water",
];

const ACTORS: &[&str] = &[
    "the harbor keeper",
    "a careful engineer",
    "the village baker",
    "a young cartographer",
    "the station master",
    "a visiting botanist",
    "the river pilot",
    "a patient clockmaker",
];

const ACTIONS: &[&str] = &[
    "checked the wooden crates along the pier",
    "wrote a short note in a small field journal",
    "measured the bright copper pipes in the workshop",
    "sorted fresh apples into three woven baskets",
    "polished the brass compass on the oak table",
    "repaired the loose hinge on the garden gate",
    "labeled every jar on the top shelf",
    "counted the blue boats near the stone bridge",
    "arranged the paper maps beside the sunny window",
];

const DETAILS: &[&str] = &[
    "and marked each result with a neat pencil line",
    "while a soft breeze moved the curtains by the window",
    "then shared a warm cup of tea with the neighbors",
    "and listened to the rain tapping gently on the roof",
    "before the afternoon train arrived at the station",
    "and placed the finished list beside the lamp",
    "then walked slowly home along the quiet river road",
    "while the small radio played a familiar melody",
    "and smiled at the bright clouds above the hills",
    "then closed the heavy notebook with a quiet sigh",
    "while the kettle began to sing in the next room",
];

pub fn measure(mut cfg: WorkerConfig) -> Result<()> {
    ensure!(
        matches!(cfg.engine, Engine::Kokoro | Engine::Supertonic),
        "Expected a CPU test engine"
    );
    cfg.device = Device::Cpu;
    cfg.timeout = Duration::from_secs(900);
    for name in [
        "PYTHONDONTWRITEBYTECODE",
        "HF_HUB_OFFLINE",
        "TRANSFORMERS_OFFLINE",
        "HF_DATASETS_OFFLINE",
    ] {
        cfg.env.push((name.into(), "1".into()));
    }
    let tmp = tempfile::tempdir()?;
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let name = cfg.engine.as_str();
    let mut worker = TtsWorker::spawn(cfg, &cancel)?;
    let pid = worker.pid();
    ensure!(
        pid.is_some() && worker.device() == Device::Cpu,
        "Expected a live CPU worker"
    );
    let voice = worker.resolve_voice("", "en", &cancel)?.id.clone();
    let load = start.elapsed().as_secs_f64();
    let mut total_audio = 0.;
    let mut chars = 0;
    let mut total_wall = 0.;
    for batch in 0..12 {
        let text = synthetic_batch(batch, 4);
        chars += text.chars().count();
        let dest = tmp.path().join(format!("{batch}.wav"));
        let began = Instant::now();
        let audio = worker.synthesize("en", &voice, &text, &dest, &cancel)?;
        let wall = began.elapsed().as_secs_f64();
        ensure!(worker.is_alive() && worker.pid() == pid, "Worker restarted");
        let info = validate_wav(&dest)?;
        ensure!(
            info == audio.wav_info
                && info.sample_rate == worker.sample_rate()
                && info.sample_rate == audio.sample_rate,
            "Mismatched WAV metadata"
        );
        ensure!(
            info.channels == 1
                && info.bits_per_sample == 16
                && info.peak_abs > 0
                && info.rms_pcm > 0.,
            "Invalid PCM signal"
        );
        let seconds = info.frame_count as f64 / f64::from(info.sample_rate);
        ensure!(seconds >= 0.25, "Truncated batch");
        total_audio += seconds;
        total_wall += wall;
        eprintln!(
            "{name} batch {} · {:.3}s audio · {:.3}s synthesis · {} Hz",
            batch + 1,
            seconds,
            wall,
            info.sample_rate
        );
    }
    worker.close()?;
    let elapsed = start.elapsed().as_secs_f64();
    tmp.close()?;
    eprintln!(
        "{name} · 12 batches · {chars} characters · {load:.3}s load · {total_audio:.3}s audio · {total_wall:.3}s synthesis · {elapsed:.3}s overall · RTF {:.3}",
        total_wall / total_audio
    );
    Ok(())
}

fn synthetic_sentence(index: usize) -> String {
    let opener = OPENERS[index % OPENERS.len()];
    let actor = ACTORS[(index * 3) % ACTORS.len()];
    let action = ACTIONS[(index * 5) % ACTIONS.len()];
    let detail = DETAILS[(index * 7) % DETAILS.len()];
    format!("{opener}, {actor} {action} {detail}.")
}

fn synthetic_batch(batch_index: usize, sentences_per_batch: usize) -> String {
    let mut out = String::new();
    for slot in 0..sentences_per_batch {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&synthetic_sentence(
            batch_index * sentences_per_batch + slot,
        ));
    }
    out
}
