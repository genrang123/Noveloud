//! Inno remains responsible for installation, rollback and the registered uninstaller.
use super::setup_channel::{CONTROL, EVENTS, Event, OWNER, SESSION};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    path::Path,
    process::Command,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

include!(concat!(env!("OUT_DIR"), "/payload.rs"));
#[cfg(windows)]
pub fn has_payload() -> bool {
    !ENGINE.is_empty()
}

pub const DEFAULT_NAME: &str = "Noveloud";
const STUDIO: &str = "Noveloud.exe";

use super::data_location::{self, valid_folder};

const SETTINGS: &str = r"Software\StoryAudiobook\NativePreview";

const REGISTRATION: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{E064FE16-92EF-4B61-AB0B-4BC083FF32AB}_is1";
pub const VERSION: &str = env!("PACKAGE_VERSION");

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    pub app: Option<String>,
    pub root: Option<String>,
    pub data: Option<String>,
    pub version: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Fresh,
    Update,
    Maintain,
    Downgrade,
    Invalid,
}

fn parse_version(value: &str) -> Option<[u16; 4]> {
    let mut numbers = value.split('.');
    let mut result = [0; 4];
    for n in &mut result {
        let field = numbers.next()?;
        if !field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = field.parse().ok()?;
    }
    numbers.next().is_none().then_some(result)
}

impl Previous {
    pub fn load() -> Result<Self> {
        // The isolated Inno recorder must never read a real user registration.
        if cfg!(setup_fixture) {
            return Ok(Self::default());
        }
        Ok(Self {
            app: data_location::registry_string(REGISTRATION, "Inno Setup: App Path")?,
            version: data_location::registry_string(SETTINGS, "PackageVersion")?,
            language: data_location::registry_string(SETTINGS, "SetupLanguage")?,
            root: data_location::registry_string(SETTINGS, "InstallRoot")?
                .filter(|s| !s.is_empty()),
            data: data_location::saved()?,
        })
    }

    pub fn mode(&self) -> Mode {
        let Some(value) = &self.version else {
            return if self.app.is_some() {
                Mode::Invalid
            } else {
                Mode::Fresh
            };
        };
        let Some(old) = parse_version(value) else {
            return Mode::Invalid;
        };
        let current = parse_version(VERSION).expect("Cargo package version");
        if current < old {
            return Mode::Downgrade;
        }
        if self.app.is_none() {
            return Mode::Fresh;
        }
        if current == old {
            Mode::Maintain
        } else {
            Mode::Update
        }
    }

    pub fn initial(&self, local: &Path) -> String {
        self.root
            .as_ref()
            .or(self.app.as_ref())
            .cloned()
            .unwrap_or_else(|| {
                local
                    .join("Programs")
                    .join(DEFAULT_NAME)
                    .to_string_lossy()
                    .into_owned()
            })
    }

    pub fn layout(&self, root: &str, local: &Path) -> Result<Layout> {
        ensure!(valid_folder(root), "Invalid folder");
        let base = Path::new(root);
        if self.app.is_some() {
            ensure!(
                self.initial(local).eq_ignore_ascii_case(root),
                "Locked root"
            );
        }
        let same = |path: &str| {
            path.eq_ignore_ascii_case(root)
                || comparable(base).is_some_and(|p| Some(p) == comparable(Path::new(path)))
        };
        // Never change the directory containing an installed Inno journal during repair.
        let repair = self
            .app
            .as_deref()
            .is_some_and(|p| same(p) && valid_folder(p));
        let old = self.root.is_none()
            && (repair
                || (self.app.is_none() && self.data.is_some() && same(&self.initial(local))));
        // Never nest another installation inside a live app or its workspace.
        for existing in [&self.app, &self.data].into_iter().flatten() {
            if let (Some(candidate), Some(parent)) =
                (comparable(base), comparable(Path::new(existing)))
            {
                ensure!(
                    !candidate.starts_with(&parent) || (old && repair && candidate == parent),
                    "Nested installation"
                );
            }
        }
        let (app, data) = if old {
            ensure!(repair || empty_or_absent(base), "Folder already in use");
            (
                root.to_owned(),
                self.data.clone().unwrap_or_else(|| {
                    local
                        .join(data_location::NAME)
                        .to_string_lossy()
                        .into_owned()
                }),
            )
        } else {
            let app = format!(r"{root}\App");
            let data = format!(r"{root}\Data");
            ensure!(
                valid_folder(&app) && valid_folder(&data),
                "Invalid subfolder"
            );
            let installed = self
                .app
                .as_ref()
                .is_some_and(|v| v.eq_ignore_ascii_case(&app));
            ensure!(
                self.app.is_none() || installed,
                "Inconsistent data location"
            );
            if self.root.as_deref().is_some_and(same) {
                ensure!(
                    self.data
                        .as_deref()
                        .is_some_and(|p| p.to_uppercase() == data.to_uppercase()),
                    "Inconsistent data location"
                );
            }
            if !installed {
                ensure!(
                    empty_or_absent(Path::new(&app)),
                    "Application folder in use"
                );
                if base.try_exists()? {
                    for entry in std::fs::read_dir(base)? {
                        let name = entry?.file_name();
                        ensure!(
                            name.eq_ignore_ascii_case("App") || name.eq_ignore_ascii_case("Data"),
                            "Folder already in use"
                        );
                    }
                }
            }
            (app, data)
        };
        ensure!(valid_data(&app, &data), "Invalid data folder");
        if self
            .data
            .as_deref()
            .is_some_and(|v| v.to_uppercase() == data.to_uppercase())
        {
            ensure!(
                data_location::marked(Path::new(&data)),
                "Saved data unavailable"
            );
        }
        Ok(Layout { app, data })
    }
}

fn empty_or_absent(path: &Path) -> bool {
    matches!(path.try_exists(), Ok(false))
        || std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[cfg(test)]
mod location_tests {
    use super::*;

    #[test]
    fn one_root_for_install_repair_and_reinstall() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let local = tmp.path();
        let root = local.join("Sách 日本");
        let folder = root.to_str().unwrap();
        let fresh = Previous::default();
        let plan = fresh.layout(folder, local)?;
        assert_eq!(Path::new(&plan.app), root.join("App"));
        assert_eq!(Path::new(&plan.data), root.join("Data"));
        assert!(!root.exists());
        std::fs::create_dir_all(&plan.app)?;
        std::fs::write(root.join("App/foreign.exe"), b"unrelated")?;
        assert!(fresh.layout(folder, local).is_err());
        std::fs::remove_file(root.join("App/foreign.exe"))?;
        std::fs::create_dir(&plan.data)?;
        let book = root.join("Data/book.txt");
        std::fs::write(&book, b"keep")?;
        assert!(fresh.layout(folder, local).is_err());
        let marker = root.join("Data/.storyaudiobook-data-v1");
        std::fs::write(&marker, b"StoryAudiobook Native data v1")?;
        let mut saved = Previous {
            app: Some(plan.app.clone()),
            root: Some(folder.to_owned()),
            data: Some(plan.data.clone()),
            ..Default::default()
        };
        assert_eq!(saved.initial(local), folder);
        assert_eq!(saved.layout(folder, local)?.app, plan.app);
        assert!(saved.layout(&plan.app, local).is_err());
        assert!(saved.layout(&plan.data, local).is_err());
        saved.app = None;
        assert_eq!(saved.initial(local), folder);
        assert_eq!(saved.layout(folder, local)?.data, plan.data);
        std::fs::remove_file(marker)?;
        assert!(saved.layout(folder, local).is_err());
        assert_eq!(std::fs::read(book)?, b"keep");
        Ok(())
    }

    #[test]
    fn legacy_repair_preserves_both_registered_paths() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let app = tmp.path().join("Old");
        let data = tmp.path().join("Books and models");
        std::fs::create_dir(&app)?;
        std::fs::create_dir(&data)?;
        std::fs::write(
            data.join(".storyaudiobook-data-v1"),
            b"StoryAudiobook Native data v1",
        )?;
        let saved = Previous {
            app: Some(app.to_str().unwrap().into()),
            root: None,
            data: Some(data.to_str().unwrap().into()),
            version: Some(VERSION.into()),
            ..Default::default()
        };
        let plan = saved.layout(&saved.initial(tmp.path()), tmp.path())?;
        assert_eq!(Path::new(&plan.app), app);
        assert_eq!(Path::new(&plan.data), data);
        let args = deployment(&["/silent".into()], &saved, tmp.path())?;
        assert!(args.contains(&format!("/STORYDATA={}", data.display()).into()));
        Ok(())
    }
}

pub struct Layout {
    pub app: String,
    pub data: String,
}

impl Layout {
    fn arguments(&self) -> [OsString; 2] {
        [
            format!("/DIR={}", self.app).into(),
            format!("/STORYDATA={}", self.data).into(),
        ]
    }
}

pub fn deployment(args: &[OsString], previous: &Previous, local: &Path) -> Result<Vec<OsString>> {
    ensure!(
        !matches!(previous.mode(), Mode::Downgrade | Mode::Invalid),
        "Blocked package version"
    );
    let mut result = Vec::new();
    let mut root = None;
    let mut lang = None;
    let mut has_inno_silent = false;
    let mut has_quiet_alias = false;
    let mut has_suppress = false;
    let mut has_norestart = false;
    for arg in args {
        let s = arg.to_str().context("Invalid argument")?;
        let key = s.split('=').next().unwrap_or_default();
        if key.eq_ignore_ascii_case("/dir") {
            ensure!(root.is_none(), "Duplicate directory");
            root = Some(s.split_once('=').context("Missing directory")?.1.to_owned());
        } else if key.eq_ignore_ascii_case("/lang") {
            ensure!(lang.is_none(), "Duplicate language");
            let value = s
                .split_once('=')
                .context("Missing language")?
                .1
                .to_ascii_lowercase();
            ensure!(
                super::CODES.contains(&value.as_str()),
                "Unsupported language"
            );
            lang = Some(value);
        } else if key.eq_ignore_ascii_case("/quiet")
            || key.eq_ignore_ascii_case("/q")
            || key.eq_ignore_ascii_case("--quiet")
        {
            has_quiet_alias = true;
        } else {
            if key.eq_ignore_ascii_case("/silent") || key.eq_ignore_ascii_case("/verysilent") {
                has_inno_silent = true;
            } else if key.eq_ignore_ascii_case("/suppressmsgboxes") {
                has_suppress = true;
            } else if key.eq_ignore_ascii_case("/norestart") {
                has_norestart = true;
            }
            result.push(arg.clone());
        }
    }
    if has_quiet_alias {
        if !has_inno_silent {
            result.push("/VERYSILENT".into());
        }
        if !has_suppress {
            result.push("/SUPPRESSMSGBOXES".into());
        }
        if !has_norestart {
            result.push("/NORESTART".into());
        }
    }
    if let Some(code) = lang {
        result.push(if code == "vi" { "/LANG=vi" } else { "/LANG=en" }.into());
        result.push(format!("/STORYLANG={code}").into());
    }
    let root = root.unwrap_or_else(|| previous.initial(local));
    result.extend(previous.layout(&root, local)?.arguments());
    Ok(result)
}

// Resolve existing components, including DOS short names, before comparing trees.
fn comparable(path: &Path) -> Option<std::path::PathBuf> {
    let mut tail = Vec::new();
    let mut p = path;
    while !p.try_exists().ok()? {
        tail.push(p.file_name()?);
        p = p.parent()?;
    }
    let mut full = p.canonicalize().ok()?;
    for name in tail.into_iter().rev() {
        full.push(name);
    }
    Some(full.to_str()?.to_uppercase().into())
}

pub fn valid_data(app: &str, data: &str) -> bool {
    if !valid_folder(data) || data.encode_utf16().count() > 150 {
        return false;
    }
    let path = Path::new(data);
    let (Some(a), Some(d)) = (comparable(Path::new(app)), comparable(path)) else {
        return false;
    };
    if a.starts_with(&d) || d.starts_with(&a) {
        return false;
    }
    if !path.exists() {
        return true;
    }
    if !valid_folder(&data_location::managed(path).to_string_lossy())
        || !valid_folder(&path.join("Books").to_string_lossy())
    {
        return false;
    }
    if data_location::marked(path) {
        return true;
    }
    if path
        .join(".storyaudiobook-data-v1")
        .symlink_metadata()
        .is_ok()
    {
        return false;
    }
    // Only the fixed pre-23 workspace can be adopted without a marker.
    if dirs::data_local_dir().is_some_and(|p| p.join(data_location::NAME) == path)
        && !path.join("TTS").exists()
    {
        return true;
    }
    std::fs::read_dir(path).is_ok_and(|mut files| files.next().is_none())
}

pub fn interactive(layout: &Layout, lang: &str, desktop: bool) -> Result<Vec<OsString>> {
    ensure!(
        super::CODES.contains(&lang)
            && valid_folder(&layout.app)
            && valid_data(&layout.app, &layout.data),
        "Invalid selection"
    );
    let [dir, data] = layout.arguments();
    Ok(vec![
        "/VERYSILENT".into(),
        "/NORESTART".into(),
        "/SUPPRESSMSGBOXES".into(),
        if lang == "vi" { "/LANG=vi" } else { "/LANG=en" }.into(),
        format!("/STORYLANG={lang}").into(),
        dir,
        data,
        if desktop {
            "/TASKS=desktopicon"
        } else {
            "/TASKS=!desktopicon"
        }
        .into(),
        "/STORYTTS=0".into(),
    ])
}

pub fn unattended(args: &[OsString]) -> Result<bool> {
    let silent = args.iter().any(|s| {
        s.eq_ignore_ascii_case("/SILENT")
            || s.eq_ignore_ascii_case("/VERYSILENT")
            || s.eq_ignore_ascii_case("/QUIET")
            || s.eq_ignore_ascii_case("/Q")
            || s.eq_ignore_ascii_case("--quiet")
    });
    if silent {
        // The UI's private switches are never accepted from a deployment.
        for arg in args {
            let s = arg.to_str().context("Invalid switch")?.to_ascii_lowercase();
            let key = s.split('=').next().unwrap_or_default();
            ensure!(
                matches!(
                    key,
                    "/silent"
                        | "/verysilent"
                        | "/quiet"
                        | "/q"
                        | "--quiet"
                        | "/suppressmsgboxes"
                        | "/norestart"
                        | "/restartexitcode"
                        | "/sp-"
                        | "/dir"
                        | "/lang"
                        | "/log"
                        | "/tasks"
                        | "/mergetasks"
                        | "/noicons"
                        | "/group"
                        | "/currentuser"
                        | "/loadinf"
                        | "/saveinf"
                        | "/nocancel"
                ),
                "Unsupported deployment argument"
            );
        }
    }
    Ok(silent)
}

fn verified_file(path: &Path, expected: &str) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut file = options.open(path)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected),
        "Invalid file digest"
    );
    Ok(file)
}

pub fn launch(folder: &str, models: bool) -> Result<()> {
    ensure!(valid_folder(folder), "Invalid folder");
    let exe = Path::new(folder).join(STUDIO);
    let _guard = verified_file(&exe, STUDIO_HASH)?;
    let mut cmd = Command::new(exe);
    if models {
        cmd.arg("--tts-models");
    }
    cmd.current_dir(folder).spawn()?;
    Ok(())
}

// Resolve only the registered Inno journal for this installation. Never execute
// command text or flags from the registry.
#[cfg(windows)]
fn registered_uninstaller(app: &str) -> Result<(std::path::PathBuf, String, bool)> {
    let command = data_location::registry_string(REGISTRATION, "UninstallString")?
        .context("No registered uninstaller")?;
    let path = if let Some(rest) = command.strip_prefix('"') {
        rest.split_once('"').context("Invalid uninstaller")?.0
    } else {
        command
            .strip_suffix(" /VERYSILENT /NORESTART /SUPPRESSMSGBOXES /STORYUI")
            .unwrap_or(&command)
    };
    let exe = Path::new(path);
    let parent = exe.parent().context("Invalid uninstaller path")?;
    let maintenance = Path::new(app).join("Maintenance");
    ensure!(
        valid_folder(app) && (parent == maintenance || parent == Path::new(app)),
        "Wrong installation"
    );
    reader_runtime::paths::ensure_safe_root_ancestors(exe)?;
    reader_runtime::paths::check_no_reparse_point(exe)?;
    reader_runtime::paths::check_no_reparse_point(&exe.with_extension("dat"))?;
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid name")?
        .to_owned();
    let number = name
        .strip_prefix("unins")
        .and_then(|n| n.strip_suffix(".exe"));
    ensure!(
        number.is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit())),
        "Invalid uninstaller"
    );
    ensure!(exe.with_extension("dat").is_file(), "Missing uninstall log");
    let legacy = parent != maintenance;
    Ok((maintenance, name, legacy))
}

#[cfg(windows)]
pub fn uninstall(app: &str) -> Result<()> {
    let (maintenance, name, legacy) = registered_uninstaller(app)?;
    super::removal::reopen(&maintenance, &name, legacy, None)?;
    Ok(())
}

#[cfg(windows)]
pub fn uninstall_keep_data(app: &str) -> Result<i32> {
    let (maintenance, name, legacy) = registered_uninstaller(app)?;
    let base = if legacy {
        maintenance.parent().context("Missing app directory")?
    } else {
        maintenance.as_path()
    };
    let exe = base.join(&name);
    let status = Command::new(exe)
        .args(["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"])
        .current_dir(std::env::temp_dir())
        .status()?;
    status.code().context("Uninstall stopped")
}

// Read only complete, bounded JSON lines. The worker appends while we read.
#[derive(Default)]
struct Updates {
    input: Option<File>,
    line: Vec<u8>,
}

impl Updates {
    fn poll(&mut self, dir: &Path, notify: &mut impl FnMut(Event)) -> Result<()> {
        if self.input.is_none() {
            match File::open(dir.join(EVENTS)) {
                Ok(file) => self.input = Some(file),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        let mut data = [0; 4096];
        let size = self.input.as_mut().unwrap().read(&mut data)?;
        for &b in &data[..size] {
            if b == b'\n' {
                notify(serde_json::from_slice(&self.line)?);
                self.line.clear();
            } else {
                ensure!(self.line.len() < 160, "Invalid Setup event");
                self.line.push(b);
            }
        }
        Ok(())
    }
}

pub fn run(
    args: &[OsString],
    commands: Option<Receiver<u8>>,
    mut notify: impl FnMut(Event),
) -> Result<i32> {
    ensure!(
        ENGINE.starts_with(b"MZ"),
        "Build the installer with Build-Packages.ps1"
    );
    let temp = tempfile::Builder::new().prefix("story-setup-").tempdir()?;
    let exe = temp.path().join("install.exe");
    let mut out = File::create_new(&exe)?;
    out.write_all(ENGINE)?;
    out.sync_all()?;
    drop(out);
    let _guard = verified_file(&exe, &format!("{:x}", Sha256::digest(ENGINE)))?;
    let mut command = Command::new(&exe);
    command
        .args(args)
        .current_dir(temp.path())
        .env_remove(SESSION);
    let Some(commands) = commands else {
        return command.status()?.code().context("Setup stopped");
    };
    let owner = File::create_new(temp.path().join(OWNER))?;
    owner.lock()?;
    let mut controls = File::create_new(temp.path().join(CONTROL))?;
    let mut updates = Updates::default();
    let mut child = command.env(SESSION, temp.path()).spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return status.code().context("Setup stopped");
        }
        let sent = match commands.try_recv() {
            Ok(cmd) => controls.write_all(&[cmd]).is_ok(),
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => false,
        };
        if !sent || updates.poll(temp.path(), &mut notify).is_err() {
            // Loss of the lock makes the worker cancel and release Inno, even
            // if it was waiting for a retry. Never race Inno's cleanup.
            drop(owner);
            return child.wait()?.code().context("Setup stopped");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn progress_handles_split_frames_and_rejects_untyped_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut updates = Updates::default();
    let mut data = File::create_new(dir.path().join(EVENTS))?;
    let mut list = Vec::new();
    let event = Event::Model(2, super::setup_channel::Step::Download(1, 2));
    let bytes = serde_json::to_vec(&event)?;
    data.write_all(&bytes[..6])?;
    updates.poll(dir.path(), &mut |e| list.push(e))?;
    assert!(list.is_empty());
    data.write_all(&bytes[6..])?;
    data.write_all(b"\n")?;
    updates.poll(dir.path(), &mut |e| list.push(e))?;
    assert_eq!(list, [event]);
    data.write_all(b"private URL\n")?;
    assert!(updates.poll(dir.path(), &mut |_| panic!()).is_err());
    Ok(())
}
