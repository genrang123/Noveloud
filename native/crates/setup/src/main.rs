#![windows_subsystem = "windows"]

#[path = "../../data_location.rs"]
mod data_location;
mod engine;
#[cfg(windows)]
mod removal;
#[path = "../../setup_channel.rs"]
mod setup_channel;
use setup_channel::{CANCEL, Event, Issue, LEAVE, RETRY, Step};
use std::{
    cell::RefCell,
    sync::mpsc::{self, Receiver},
};
#[path = "../../setup_locale.rs"]
mod locale;
use locale::{CODES, MODELS, size, text};
#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, VecModel};
use std::{cell::Cell, path::Path, rc::Rc};

slint::include_modules!();

fn code(ui: &Setup) -> &'static str {
    CODES
        .get(ui.get_language() as usize)
        .copied()
        .unwrap_or("en")
}

fn mask(ui: &Setup) -> u8 {
    ui.get_choices()
        .iter()
        .enumerate()
        .fold(0, |bits, (i, item)| bits | ((item.selected as u8) << i))
}

fn update(ui: &Setup) {
    let bits = mask(ui);
    let total = MODELS
        .iter()
        .enumerate()
        .filter(|(i, _)| bits & (1 << i) != 0)
        .map(|(_, m)| m.mb)
        .sum::<i32>();
    ui.set_total(size(if total == 0 { 0 } else { total + 40 }, code(ui)).into());
    ui.set_disclosure(bits & 16 != 0);
    ui.set_count(bits.count_ones() as i32);
}

fn choices(ui: &Setup) {
    let bits = mask(ui);
    let items = MODELS
        .iter()
        .enumerate()
        .map(|(i, model)| {
            let (preview, detail) = model.help(code(ui));
            TtsChoice {
                title: model.title.into(),
                badge: model.download(code(ui)).into(),
                preview: preview.into(),
                detail: detail.into(),
                selected: bits & (1 << i) != 0,
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    ui.set_choices(ModelRc::new(VecModel::from(items)));
    update(ui);
}

fn validate(ui: &Setup) -> bool {
    if engine::layout(&ui.get_folder()).is_ok() {
        return true;
    }
    ui.set_error(text(code(ui), "invalid").into());
    false
}

fn finish(ui: &Setup, result: i32) {
    ui.set_waiting_tts(false);
    ui.set_stopping(false);
    if matches!(result, 0 | 17) {
        ui.set_incomplete(result == 17);
        ui.set_page(5);
    } else {
        ui.set_page(3);
        let message = text(code(ui), if result == 7 { "blocked" } else { "failed" });
        ui.set_error(format!("{message} ({result})").into());
    }
}

fn progress(ui: &Setup, event: Event) {
    if ui.get_page() != 4 {
        return;
    }
    let lang = code(ui);
    match event {
        Event::Paused(problem) => {
            let reason = match problem {
                Issue::Busy => text(lang, "busy"),
                Issue::Space => text(lang, "space"),
                Issue::Cancelled => text(lang, "stopped"),
                Issue::Python => "Python",
                Issue::Packages => "PyPI",
                Issue::Digest => "SHA-256",
                Issue::Worker => "TTS",
                Issue::Other => "",
            };
            ui.set_reason(reason.into());
            ui.set_stopping(false);
            ui.set_active_model(-1);
            ui.set_page(6);
        }
        Event::Model(index, step) => {
            let rows = ui.get_choices();
            let Some(mut row) = rows.row_data(index).filter(|row| row.selected) else {
                return;
            };
            let finished = matches!(step, Step::Ready | Step::Failed);
            row.installed = step == Step::Ready;
            row.repair = step == Step::Failed;
            rows.set_row_data(index, row.clone());
            ui.set_completed(rows.iter().filter(|r| r.installed).count() as i32);
            ui.set_active_model(if finished { -1 } else { index as i32 });
            let ratio = match step {
                Step::Download(n, total) if total > 0 && n <= total => {
                    (n as f64 / total as f64) as f32
                }
                _ => -1.,
            };
            ui.set_fraction(ratio);
            let phase = match step {
                Step::Worker => "TTS".to_owned(),
                Step::Repair | Step::Inspect => "…".to_owned(),
                Step::Download(_, 0) => "…".to_owned(),
                _ => step.to_string(),
            };
            ui.set_activity(format!("{}  ·  {phase}", row.title).into());
        }
    }
    ui.set_waiting_tts(true);
}

fn install(ui: &Setup, commands: Receiver<u8>) {
    let Ok(args) = engine::layout(&ui.get_folder())
        .and_then(|layout| engine::interactive(&layout, code(ui), ui.get_desktop(), mask(ui)))
    else {
        ui.set_page(1);
        validate(ui);
        return;
    };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = engine::run(&args, Some(commands), |event| {
            let _ = weak.upgrade_in_event_loop(move |ui| progress(&ui, event));
        });
        let _ = weak.upgrade_in_event_loop(move |ui| finish(&ui, result.unwrap_or(-1)));
    });
}

fn connect(ui: &Setup, start: impl Fn(&Setup, Receiver<u8>) + 'static) -> Rc<Cell<i32>> {
    let sender = Rc::new(RefCell::new(None::<mpsc::Sender<u8>>));
    let tx = sender.clone();
    let send = move |cmd| tx.borrow().as_ref().is_some_and(|s| s.send(cmd).is_ok());
    let cancel = send.clone();
    ui.on_translate(|index, key| {
        text(CODES.get(index as usize).copied().unwrap_or("en"), &key).into()
    });
    ui.set_languages(ModelRc::new(VecModel::from(
        CODES
            .iter()
            .map(|c| text(c, "name").into())
            .collect::<Vec<_>>(),
    )));
    ui.global::<Sk>().on_filter(|items, query| {
        let needle = query.trim().to_lowercase();
        ModelRc::new(VecModel::from(
            items
                .iter()
                .enumerate()
                .filter_map(|(i, name)| {
                    (name.to_lowercase().contains(&needle) || CODES[i].starts_with(&needle))
                        .then_some(i as i32)
                })
                .collect::<Vec<_>>(),
        ))
    });
    let exit = Rc::new(Cell::new(2));
    let status = exit.clone();
    let weak = ui.as_weak();
    ui.on_next(move || {
        let ui = weak.unwrap();
        ui.set_error("".into());
        match ui.get_page() {
            0 if CODES.get(ui.get_language() as usize).is_some() => {
                ui.set_locale_font(locale::font(code(&ui)).into());
                choices(&ui);
                ui.set_page(1);
            }
            1 if validate(&ui) => ui.set_page(2),
            2 if mask(&ui) != 0 => ui.set_page(3),
            3 if mask(&ui) != 0 && validate(&ui) => {
                let (tx, rx) = mpsc::channel();
                sender.replace(Some(tx));
                ui.set_page(4);
                start(&ui, rx);
            }
            6 if send(RETRY) => {
                ui.set_fraction(-1.);
                ui.set_activity("".into());
                ui.set_reason("".into());
                let rows = ui.get_choices();
                for index in 0..rows.row_count() {
                    let mut row = rows.row_data(index).unwrap();
                    row.repair = false;
                    rows.set_row_data(index, row);
                }
                ui.set_page(4);
            }
            5 => {
                if ui.get_launch()
                    && engine::layout(&ui.get_folder())
                        .and_then(|layout| engine::launch(&layout.app))
                        .is_err()
                {
                    ui.set_launch(false);
                    ui.set_error(text(code(&ui), "open_failed").into());
                    return;
                }
                status.set(0);
                let _ = ui.hide();
            }
            _ => (),
        }
    });
    let weak = ui.as_weak();
    ui.on_back(move || {
        let ui = weak.unwrap();
        if (1..=3).contains(&ui.get_page()) {
            ui.set_error("".into());
            ui.set_page(ui.get_page() - 1);
        }
    });
    let weak = ui.as_weak();
    ui.on_toggle(move |index| {
        let ui = weak.unwrap();
        if ui.get_page() != 2 {
            return;
        }
        let rows = ui.get_choices();
        if let Some(mut row) = rows.row_data(index as usize) {
            row.selected = !row.selected;
            rows.set_row_data(index as usize, row);
            update(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_clear_error(move || weak.unwrap().set_error("".into()));
    #[cfg(windows)]
    {
        let weak = ui.as_weak();
        ui.on_browse(move || {
            let ui = weak.unwrap();
            let current = ui.get_folder();
            let mut picker = rfd::FileDialog::new().set_title(text(code(&ui), "folder"));
            if data_location::valid_folder(&current)
                && let Some(parent) = Path::new(current.as_str()).parent()
            {
                picker = picker.set_directory(parent);
            }
            if let Some(mut folder) = picker.pick_folder() {
                if engine::layout(&folder.to_string_lossy()).is_err()
                    && !folder
                        .file_name()
                        .is_some_and(|v| v.eq_ignore_ascii_case(engine::DEFAULT_NAME))
                {
                    folder.push(engine::DEFAULT_NAME);
                }
                ui.set_folder(folder.to_string_lossy().as_ref().into());
                ui.set_error("".into());
            }
        });
    }
    let weak = ui.as_weak();
    ui.on_cancel(move || {
        let ui = weak.unwrap();
        match ui.get_page() {
            0..=3 => {
                let _ = ui.hide();
            }
            4 if ui.get_waiting_tts() && !ui.get_stopping() && cancel(CANCEL) => {
                ui.set_stopping(true)
            }
            6 if cancel(LEAVE) => {
                ui.set_stopping(true);
                ui.set_activity("".into());
                ui.set_fraction(-1.);
                ui.set_page(4);
            }
            _ => (),
        }
    });
    let weak = ui.as_weak();
    let status = exit.clone();
    ui.window().on_close_requested(move || {
        match weak.unwrap().get_page() {
            4 | 6 => {
                weak.unwrap().invoke_cancel();
                return CloseRequestResponse::KeepWindowShown;
            }
            5 => status.set(0),
            _ => (),
        }
        CloseRequestResponse::HideWindow
    });
    exit
}

fn reduced(local: &Path) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SystemParametersInfoW(action: u32, param: u32, value: *mut i32, flags: u32) -> i32;
        }
        let mut enabled = 1;
        // SPI_GETCLIENTAREAANIMATION takes an output BOOL.
        if unsafe { SystemParametersInfoW(0x1042, 0, &mut enabled, 0) } != 0 && enabled == 0 {
            return true;
        }
    }
    data_location::saved()
        .and_then(|saved| data_location::resolve(local, saved))
        .ok()
        .and_then(|p| std::fs::File::open(p.join("preferences.json")).ok())
        .and_then(|f| {
            serde_json::from_reader::<_, serde_json::Value>(std::io::Read::take(f, 1048576)).ok()
        })
        .is_some_and(|v| v["reduce_motion"] == true)
}

fn run() -> Result<i32> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    #[cfg(windows)]
    if !engine::has_payload() {
        // The separately staged wizard cannot launch a blank installation flow.
        anyhow::ensure!(
            args.first()
                .is_some_and(|a| a == "--removal-ui" || a == "--reopen"),
            "Missing wizard session"
        );
        return removal::run(&args);
    }
    let local = dirs::data_local_dir().context("LocalAppData unavailable")?;
    let previous = engine::Previous::load()?;
    if engine::unattended(&args)? {
        let args = engine::deployment(&args, &previous, &local)?;
        return engine::run(&args, None, |_| {});
    }
    let ui = Setup::new()?;
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_reduced(reduced(&local));
    ui.set_folder(previous.initial(&local).into());
    let exit = connect(&ui, install);
    ui.run()?;
    Ok(exit.get())
}

fn main() {
    std::process::exit(run().unwrap_or(1));
}
