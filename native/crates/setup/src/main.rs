#![windows_subsystem = "windows"]

#[path = "../../data_location.rs"]
mod data_location;
mod engine;
#[path = "../../app/src/model_inventory.rs"]
mod inventory;
mod preflight;
use engine::{Mode, Previous};
#[allow(dead_code)]
#[path = "../../setup_locale.rs"]
mod locale;
#[cfg(windows)]
mod removal;
#[allow(dead_code)]
#[path = "../../setup_channel.rs"]
mod setup_channel;
use locale::{CODES, MODELS, text};
#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
};

slint::include_modules!();

fn code(ui: &Setup) -> &'static str {
    CODES
        .get(ui.get_language() as usize)
        .copied()
        .unwrap_or("en")
}

fn preview_data_path(root: &str, previous: &Previous, local: &Path) -> String {
    if let Ok(layout) = previous.layout(root, local) {
        return layout.data;
    }
    if previous.root.is_none()
        && previous.app.is_none()
        && let Some(saved) = &previous.data
        && previous.initial(local).eq_ignore_ascii_case(root)
    {
        return saved.clone();
    }
    let trimmed = root.trim().trim_end_matches('\\');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!(r"{trimmed}\Data")
    }
}

pub(crate) fn sync_locale(ui: &Setup) {
    let lang = code(ui);
    ui.set_locale_font(locale::font(lang).into());
    let old = ui.get_installed_version();
    let ver = ui.get_version();
    let data = ui.get_data_path();
    ui.set_update_summary(
        text(lang, "update_note")
            .replace("{old}", old.as_str())
            .into(),
    );
    ui.set_maintenance_summary(
        text(lang, "maintenance_note")
            .replace("{ver}", ver.as_str())
            .into(),
    );
    ui.set_uninstalled_summary(
        text(lang, "uninstalled_body")
            .replace("{path}", data.as_str())
            .into(),
    );
}

fn validate(ui: &Setup, previous: &Previous, local: &Path) -> Option<engine::Layout> {
    match previous.layout(&ui.get_folder(), local) {
        Ok(layout) => Some(layout),
        Err(e) => {
            let key = match e.to_string().as_str() {
                "Folder already in use" | "Application folder in use" => "in_use",
                "Locked root" | "Nested installation" => "locked_root",
                "Saved data unavailable" | "Inconsistent data location" => "unsafe_data",
                "Invalid data folder"
                    if Path::new(ui.get_folder().as_str()).join("Data").exists() =>
                {
                    "unsafe_data"
                }
                _ => "invalid",
            };
            ui.set_error(text(code(ui), key).into());
            None
        }
    }
}

fn initial_page(ui: &Setup, previous: &Previous, local: &Path, scan: &preflight::Scan) {
    ui.set_version(engine::VERSION.into());
    ui.set_saved_data(previous.data.as_deref().unwrap_or_default().into());
    ui.set_uninstalling(false);
    ui.set_can_retry(false);
    ui.set_keep_existing(true);
    ui.set_keep_data_on_uninstall(true);
    let mode = previous.mode();
    if mode == Mode::Fresh {
        ui.set_data_path(preview_data_path(&ui.get_folder(), previous, local).into());
        sync_locale(ui);
        return;
    }
    let index = CODES
        .iter()
        .position(|&c| Some(c) == previous.language.as_deref())
        .unwrap_or(0);
    ui.set_language(index as i32);
    ui.set_installed_version(previous.version.as_deref().unwrap_or_default().into());
    if matches!(mode, Mode::Invalid | Mode::Downgrade) {
        ui.set_page(6);
        ui.set_can_retry(false);
        ui.set_error(
            text(
                code(ui),
                if mode == Mode::Invalid {
                    "invalid_version"
                } else {
                    "downgrade"
                },
            )
            .into(),
        );
        sync_locale(ui);
        return;
    }
    ui.set_upgrading(mode == Mode::Update);
    ui.set_maintaining(mode == Mode::Maintain);
    ui.set_page(if ui.get_upgrading() { 7 } else { 8 });
    if let Some(layout) = validate(ui, previous, local) {
        scan.begin(ui, &layout.data);
    } else {
        ui.set_can_retry(false);
        ui.set_page(6);
    }
    sync_locale(ui);
}

fn finish_install(ui: &Setup, result: i32) {
    ui.set_uninstalling(false);
    if matches!(result, 0 | 17) {
        ui.set_incomplete(result == 17);
        ui.set_can_retry(false);
        ui.set_error("".into());
        ui.set_page(5);
    } else {
        ui.set_can_retry(true);
        let message = text(code(ui), if result == 7 { "blocked" } else { "failed" });
        ui.set_error(format!("{message} ({result})").into());
        ui.set_page(6);
    }
}

fn finish_uninstall(ui: &Setup, result: i32) {
    if result == 0 {
        ui.set_uninstalling(false);
        ui.set_can_retry(false);
        ui.set_error("".into());
        sync_locale(ui);
        ui.set_page(13);
    } else {
        ui.set_can_retry(true);
        ui.set_error(text(code(ui), "uninstall_failed").into());
        ui.set_page(6);
    }
}

type SetupAction<T = ()> = Rc<dyn Fn(&Setup, &Previous, &Path) -> T>;
type LaunchAction = Rc<dyn Fn(&Setup, &Previous, &Path, bool) -> Result<()>>;
type StartInstall = Rc<dyn Fn(&Setup, i32)>;
struct Hooks {
    install: SetupAction,
    uninstall_keep_data: SetupAction,
    uninstall_wizard: SetupAction<Result<()>>,
    launch: LaunchAction,
}

impl Hooks {
    fn real() -> Self {
        Self {
            install: Rc::new(real_install),
            uninstall_keep_data: Rc::new(real_uninstall_keep_data),
            uninstall_wizard: Rc::new(real_uninstall_wizard),
            launch: Rc::new(real_launch),
        }
    }
}

fn real_install(ui: &Setup, previous: &Previous, local: &Path) {
    let args = (|| -> Result<_> {
        anyhow::ensure!(Previous::load()? == *previous, "Registration changed");
        let layout = previous.layout(&ui.get_folder(), local)?;
        anyhow::ensure!(
            ui.get_data_path() == layout.data.as_str(),
            "Data location changed"
        );
        let desktop = if previous.app.is_some() {
            false
        } else {
            ui.get_desktop()
        };
        let mut args = engine::interactive(&layout, code(ui), desktop)?;
        if previous.app.is_some() && ui.get_keep_existing() {
            // Let Inno keep the existing shortcut task choice on updates and repairs.
            args.retain(|arg| !arg.to_string_lossy().starts_with("/TASKS="));
        }
        Ok(args)
    })();
    let Ok(args) = args else {
        ui.set_can_retry(false);
        ui.set_page(6);
        ui.set_error(text(code(ui), "unsafe_data").into());
        return;
    };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = engine::run(&args, None, |_| {});
        let _ = weak.upgrade_in_event_loop(move |ui| finish_install(&ui, result.unwrap_or(-1)));
    });
}

fn real_uninstall_keep_data(ui: &Setup, previous: &Previous, local: &Path) {
    let app = (|| -> Result<String> {
        anyhow::ensure!(Previous::load()? == *previous, "Registration changed");
        let layout = previous.layout(&ui.get_folder(), local)?;
        anyhow::ensure!(
            ui.get_data_path() == layout.data.as_str(),
            "Data location changed"
        );
        Ok(layout.app)
    })();
    let Ok(app) = app else {
        ui.set_can_retry(false);
        ui.set_page(6);
        ui.set_error(text(code(ui), "unsafe_data").into());
        return;
    };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        #[cfg(windows)]
        let result = engine::uninstall_keep_data(&app).unwrap_or(-1);
        #[cfg(not(windows))]
        let result = -1;
        let _ = weak.upgrade_in_event_loop(move |ui| finish_uninstall(&ui, result));
    });
}

fn real_uninstall_wizard(ui: &Setup, previous: &Previous, local: &Path) -> Result<()> {
    anyhow::ensure!(Previous::load()? == *previous, "Registration changed");
    let layout = previous.layout(&ui.get_folder(), local)?;
    #[cfg(windows)]
    return engine::uninstall(&layout.app);
    #[cfg(not(windows))]
    {
        let _ = layout;
        anyhow::bail!("Unsupported platform")
    }
}

fn real_launch(ui: &Setup, previous: &Previous, local: &Path, models: bool) -> Result<()> {
    let layout = if ui.get_page() == 8 {
        anyhow::ensure!(Previous::load()? == *previous, "Registration changed");
        previous.layout(&ui.get_folder(), local)?
    } else {
        Previous::load()?.layout(&ui.get_folder(), local)?
    };
    engine::launch(&layout.app, models)
}

fn connect(ui: &Setup, previous: Previous, local: PathBuf, hooks: Hooks) -> Rc<Cell<i32>> {
    let scan = Rc::new(preflight::Scan::default());
    let return_page = Rc::new(Cell::new(1_i32));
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
    initial_page(ui, &previous, &local, &scan);

    let weak = ui.as_weak();
    ui.on_select_language(move |_| {
        sync_locale(&weak.unwrap());
    });

    let weak = ui.as_weak();
    let prev_edit = previous.clone();
    let local_edit = local.clone();
    ui.on_folder_edited(move |value| {
        let ui = weak.unwrap();
        ui.set_error("".into());
        ui.set_data_path(preview_data_path(&value, &prev_edit, &local_edit).into());
        sync_locale(&ui);
    });

    let start_install: StartInstall = {
        let active = scan.clone();
        let prev = previous.clone();
        let loc = local.clone();
        let install_fn = hooks.install.clone();
        let ret = return_page.clone();
        Rc::new(move |ui: &Setup, origin: i32| {
            let Some(layout) = validate(ui, &prev, &loc) else {
                return;
            };
            ret.set(origin);
            active.cancel();
            ui.set_checking(false);
            ui.set_data_path(layout.data.into());
            sync_locale(ui);
            ui.set_uninstalling(false);
            ui.set_can_retry(false);
            ui.set_page(4);
            install_fn(ui, &prev, &loc);
        })
    };

    let start_uninstall: Rc<dyn Fn(&Setup)> = {
        let active = scan.clone();
        let prev = previous.clone();
        let loc = local.clone();
        let keep_fn = hooks.uninstall_keep_data.clone();
        let wizard_fn = hooks.uninstall_wizard.clone();
        let status = exit.clone();
        let ret = return_page.clone();
        Rc::new(move |ui: &Setup| {
            let Some(layout) = validate(ui, &prev, &loc) else {
                return;
            };
            ret.set(12);
            active.cancel();
            ui.set_checking(false);
            ui.set_data_path(layout.data.into());
            sync_locale(ui);
            if ui.get_keep_data_on_uninstall() {
                ui.set_uninstalling(true);
                ui.set_can_retry(false);
                ui.set_page(4);
                keep_fn(ui, &prev, &loc);
            } else if wizard_fn(ui, &prev, &loc).is_ok() {
                status.set(0);
                let _ = ui.hide();
            } else {
                ui.set_error(text(code(ui), "unavailable_app").into());
            }
        })
    };

    let status = exit.clone();
    let weak = ui.as_weak();
    let prev_manage = previous.clone();
    let local_manage = local.clone();
    let launch_manage = hooks.launch.clone();
    let repair_install = start_install.clone();
    ui.on_manage(move |action| {
        let ui = weak.unwrap();
        ui.set_error("".into());
        match (ui.get_page(), action.as_str()) {
            (5, "audio" | "models") => {
                if launch_manage(&ui, &prev_manage, &local_manage, true).is_ok() {
                    status.set(0);
                    let _ = ui.hide();
                } else {
                    ui.set_error(text(code(&ui), "open_failed").into());
                }
            }
            (8, "repair") => repair_install(&ui, 8),
            (8, "remove") => {
                ui.set_uninstalling(false);
                ui.set_keep_data_on_uninstall(true);
                ui.set_page(12);
            }
            (8, "open" | "audio" | "models") => {
                if launch_manage(&ui, &prev_manage, &local_manage, action != "open").is_ok() {
                    status.set(0);
                    let _ = ui.hide();
                } else {
                    ui.set_error(text(code(&ui), "unavailable_app").into());
                }
            }
            _ => (),
        }
    });

    let status = exit.clone();
    let weak = ui.as_weak();
    let active = scan.clone();
    let prev_next = previous.clone();
    let local_next = local.clone();
    let launch_next = hooks.launch.clone();
    let begin_install = start_install.clone();
    let begin_uninstall = start_uninstall.clone();
    let ret_next = return_page.clone();
    ui.on_next(move || {
        let ui = weak.unwrap();
        ui.set_error("".into());
        match ui.get_page() {
            0 if CODES.get(ui.get_language() as usize).is_some() => {
                ui.set_data_path(
                    preview_data_path(&ui.get_folder(), &prev_next, &local_next).into(),
                );
                sync_locale(&ui);
                ui.set_page(1);
            }
            1 => {
                let Some(layout) = validate(&ui, &prev_next, &local_next) else {
                    return;
                };
                ui.set_data_path(layout.data.clone().into());
                sync_locale(&ui);
                let separate = prev_next
                    .data
                    .as_ref()
                    .is_some_and(|d| !d.eq_ignore_ascii_case(&layout.data));
                if separate {
                    ui.set_page(11);
                } else if data_location::marked(Path::new(&layout.data)) {
                    active.begin(&ui, &layout.data);
                    ui.set_page(10);
                } else {
                    begin_install(&ui, 1);
                }
            }
            10 | 11 => begin_install(&ui, 1),
            7 => begin_install(&ui, 7),
            8 => ui.invoke_manage("open".into()),
            12 => begin_uninstall(&ui),
            6 if ui.get_can_retry() => {
                if ui.get_uninstalling() {
                    begin_uninstall(&ui);
                } else {
                    begin_install(&ui, ret_next.get());
                }
            }
            5 => {
                if launch_next(&ui, &prev_next, &local_next, false).is_ok() {
                    status.set(0);
                    let _ = ui.hide();
                } else {
                    ui.set_error(text(code(&ui), "open_failed").into());
                }
            }
            13 => {
                status.set(0);
                let _ = ui.hide();
            }
            _ => (),
        }
    });

    let weak = ui.as_weak();
    let ret_back = return_page.clone();
    let scan_back = scan.clone();
    ui.on_back(move || {
        let ui = weak.unwrap();
        ui.set_error("".into());
        match ui.get_page() {
            1 => ui.set_page(0),
            10 | 11 => {
                scan_back.cancel();
                ui.set_checking(false);
                ui.set_page(1);
            }
            12 => {
                ui.set_uninstalling(false);
                ui.set_page(8);
            }
            6 if ui.get_can_retry() => {
                ui.set_uninstalling(false);
                ui.set_page(ret_back.get());
            }
            _ => (),
        }
    });

    let weak = ui.as_weak();
    ui.on_clear_error(move || weak.unwrap().set_error("".into()));

    #[cfg(windows)]
    {
        let weak = ui.as_weak();
        let prev_browse = previous.clone();
        let local_browse = local.clone();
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
                if prev_browse
                    .layout(&folder.to_string_lossy(), &local_browse)
                    .is_err()
                    && !folder
                        .file_name()
                        .is_some_and(|v| v.eq_ignore_ascii_case(engine::DEFAULT_NAME))
                {
                    folder.push(engine::DEFAULT_NAME);
                }
                let value = folder.to_string_lossy();
                ui.set_folder(value.as_ref().into());
                ui.set_data_path(preview_data_path(&value, &prev_browse, &local_browse).into());
                ui.set_error("".into());
                sync_locale(&ui);
            }
        });
    }

    let weak = ui.as_weak();
    let status = exit.clone();
    ui.on_cancel(move || {
        let ui = weak.unwrap();
        match ui.get_page() {
            4 => (),
            5 | 13 => {
                status.set(0);
                let _ = ui.hide();
            }
            _ => {
                let _ = ui.hide();
            }
        }
    });

    let weak = ui.as_weak();
    let status = exit.clone();
    ui.window().on_close_requested(move || {
        match weak.unwrap().get_page() {
            4 => return CloseRequestResponse::KeepWindowShown,
            5 | 13 => status.set(0),
            _ => (),
        }
        CloseRequestResponse::HideWindow
    });

    exit
}

fn reduced(local: &Path) -> bool {
    if cfg!(setup_fixture) {
        return true;
    }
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
    let local = if cfg!(setup_fixture) {
        std::env::current_exe()?
            .parent()
            .context("Fixture directory")?
            .to_owned()
    } else {
        dirs::data_local_dir().context("LocalAppData unavailable")?
    };
    let previous = match Previous::load() {
        Ok(previous) => previous,
        Err(_) => Previous {
            version: Some(String::new()),
            ..Previous::default()
        },
    };
    if engine::unattended(&args)? {
        let args = engine::deployment(&args, &previous, &local)?;
        return engine::run(&args, None, |_| {});
    }
    let ui = Setup::new()?;
    ui.set_reduced(reduced(&local));
    ui.set_folder(previous.initial(&local).into());
    let exit = connect(&ui, previous, local, Hooks::real());
    ui.run()?;
    Ok(exit.get())
}

fn main() {
    std::process::exit(run().unwrap_or(1));
}
