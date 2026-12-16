//! The registered Inno uninstaller owns its log and all deletion decisions.
//! Its verified Slint companion runs from the uninstaller's private temp folder.
use super::{Removal, locale, reduced};
use anyhow::{Context, Result, ensure};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{collections::BTreeMap, sync::LazyLock};
use std::{
    ffi::{OsString, c_void},
    fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Command,
    time::Duration,
};

type Catalog = BTreeMap<String, BTreeMap<String, String>>;
static MESSAGES: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../ui/removal-locales.json")).expect("removal catalog")
});

pub(super) fn localize(ui: &Removal, lang: &'static str) {
    ui.set_locale_font(locale::font(lang).into());
    ui.on_message(move |key| {
        MESSAGES[lang]
            .get(key.as_str())
            .map_or_else(|| locale::text(lang, &key), String::as_str)
            .into()
    });
}

#[test]
fn complete_removal_catalog() {
    assert_eq!(MESSAGES.len(), locale::CODES.len());
    for code in locale::CODES {
        let row = &MESSAGES[code];
        assert!(row.keys().eq(MESSAGES["en"].keys()));
        assert!(row.values().all(|s| !s.trim().is_empty()));
        assert!(row["consent"].contains("TTS"));
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
}

fn parent(pid: &str) -> Result<OwnedHandle> {
    // SYNCHRONIZE only. Loss of the backend must never imply success or consent.
    let handle = unsafe { OpenProcess(0x00100000, 0, pid.parse()?) };
    ensure!(!handle.is_null(), "Missing uninstaller");
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn waiting(process: &OwnedHandle, millis: u32) -> bool {
    unsafe { WaitForSingleObject(process.as_raw_handle(), millis) == 258 }
}

// Direct double-clicks on the private Inno engine have no switches. Let its
// initial clone release the uninstall log before reopening in UI-host mode.
pub(super) fn reopen(
    dir: &Path,
    name: &str,
    legacy: bool,
    process: Option<OwnedHandle>,
) -> Result<i32> {
    ensure!(dir.ends_with("Maintenance"), "Invalid wizard directory");
    let number = name
        .strip_prefix("unins")
        .and_then(|n| n.strip_suffix(".exe"));
    ensure!(
        number.is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit())),
        "Invalid uninstaller"
    );
    if let Some(process) = process {
        ensure!(!waiting(&process, 15000), "Uninstall still running");
    }
    let base = if legacy {
        dir.parent().context("Missing app directory")?
    } else {
        dir
    };
    let exe = base.join(name);
    ensure!(exe.with_extension("dat").is_file(), "Missing uninstall log");
    Command::new(exe)
        .args(["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES", "/STORYUI"])
        .current_dir(std::env::temp_dir())
        .spawn()?;
    Ok(0)
}

pub fn run(args: &[OsString]) -> Result<i32> {
    let [mode, pid, lang, scope] = args else {
        anyhow::bail!("Invalid arguments")
    };
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("Invalid wizard")?.to_path_buf();
    let owner = parent(pid.to_str().context("Missing owner")?);
    if mode == "--reopen" {
        return reopen(
            &dir,
            lang.to_str().context("Invalid name")?,
            scope == "legacy",
            owner.ok(),
        );
    }
    let owner = owner?;
    ensure!(exe.ends_with("removal-ui.exe"), "Invalid UI host");
    let code = locale::CODES
        .into_iter()
        .find(|&code| lang == code)
        .context("Invalid language")?;
    ensure!(scope == "app" || scope == "models", "Invalid scope");
    let ui = Removal::new()?;
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    localize(&ui, code);
    ui.set_reduced(reduced(&dirs::data_local_dir().context("No LocalAppData")?));
    ui.set_has_models(scope == "models");
    let weak = ui.as_weak();
    let session = dir.clone();
    ui.on_commit(move |models| {
        let ui = weak.unwrap();
        if !ui.get_status().is_empty() || (models && !ui.get_has_models()) {
            return;
        }
        ui.set_status("working".into());
        let choice = if models {
            "confirmed-models"
        } else {
            "confirmed-app"
        };
        if fs::File::create_new(session.join(choice)).is_err() {
            ui.set_status("error".into());
        }
    });
    let weak = ui.as_weak();
    ui.on_dismiss(move || {
        let _ = weak.unwrap().hide();
    });
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if weak.unwrap().get_status() == "working" {
            CloseRequestResponse::KeepWindowShown
        } else {
            CloseRequestResponse::HideWindow
        }
    });
    let timer = Timer::default();
    let weak = ui.as_weak();
    ui.show()?;
    fs::write(dir.join("wizard.pid"), std::process::id().to_string())?;
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let ui = weak.unwrap();
        if !matches!(ui.get_status().as_str(), "" | "working") {
            return;
        }
        if let Ok(result) = fs::read_to_string(dir.join("result"))
            && matches!(
                result.as_str(),
                "open" | "busy" | "done" | "partial" | "error"
            )
        {
            ui.set_status(result.into());
        } else if !waiting(&owner, 0) {
            ui.set_status("error".into());
        }
    });
    slint::run_event_loop()?;
    Ok(0)
}
