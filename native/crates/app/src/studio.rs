use super::{jobs::*, *};
mod connections;
mod ensemble;
pub(super) mod epub;
mod profiles;
mod projects;
mod series_panel;
pub(crate) use series_panel::library::Update as LibraryUpdate;
mod setup;
mod tasks;
mod translation;
mod tts;
use anyhow::{Context, bail, ensure};
use reader_storage::editing::{Directory, ProfileDraft};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use slint::Model;
const GENDERS: [&str; 5] = ["unknown", "male", "female", "other", "nonbinary"];
use std::{fs, path::Path, sync::RwLock};

pub(super) const MCP_APPROVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) enum McpEvent {
    Run {
        live: Arc<std::sync::atomic::AtomicBool>,
        id: u64,
        project_index: usize,
        edition: usize,
        volume_id: i64,
        phase: String,
        scope_token: String,
        book_run: i64,
        deadline: std::time::Instant,
        reply: std::sync::mpsc::SyncSender<Result<Value>>,
    },
    Expire {
        id: u64,
    },
    Paused {
        job_id: String,
        paused: bool,
    },
}

pub(super) struct PendingMcp {
    id: u64,
    expires: std::time::Instant,
    project_index: usize,
    edition: usize,
    volume_id: i64,
    phase: String,
    scope_token: String,
    book_run: i64,
    render: Option<Render>,
    reply: Option<std::sync::mpsc::SyncSender<Result<Value>>>,
}

pub(super) struct McpHost {
    pub(super) folder: PathBuf,
    pub(super) workspace: PathBuf,
    pub(super) books: Vec<Arc<Book>>,
    pub(super) selection: Arc<RwLock<(usize, i64, usize)>>,
    pub(super) job: metadata::SharedJob,
    pub(super) allow_controls: bool,
    pub(super) grant: Option<(usize, usize)>,
    pub(super) dispatch: std::sync::Mutex<Dispatcher>,
    pub(super) live: Arc<std::sync::atomic::AtomicBool>,
}

impl McpHost {
    fn send(&self, event: McpEvent) {
        if let Ok(dispatch) = self.dispatch.lock() {
            dispatch.send(Event::Mcp(event));
        }
    }
    pub(super) fn handle(&self, method: &str, args: Value) -> Result<Value> {
        ensure!(self.live.load(Ordering::Acquire), "MCP session expired");
        if matches!(method, "run_project" | "pause_job" | "resume_job") {
            ensure!(args["confirm"] == true, "Explicit confirmation required");
        }
        if method == "read_chapter" {
            let (index, edition) = self.grant.context("No text permission")?;
            return metadata::chapter_page(
                self.books.get(index).context("No book selected")?,
                index,
                edition,
                &args,
            );
        }
        if matches!(method, "pause_job" | "resume_job") {
            ensure!(self.allow_controls, "Control permission required");
            let result = metadata::control_job(
                &self.books,
                &self.selection,
                &self.job,
                &self.live,
                method,
                &args,
            )?;
            self.send(McpEvent::Paused {
                job_id: args["job_id"].as_str().context("Job ID")?.to_owned(),
                paused: method == "pause_job",
            });
            return Ok(result);
        }
        if method == "run_project" {
            ensure!(self.allow_controls, "Control permission required");
            return self.request_run(&args);
        }
        metadata::query(
            &self.folder,
            &self.workspace,
            &self.books,
            &self.job,
            &self.selection,
            || self.live.load(Ordering::Acquire),
            self.allow_controls,
            method,
            args,
        )
    }
    fn request_run(&self, args: &Value) -> Result<Value> {
        let id = args["project_id"].as_str().context("Missing project ID")?;
        let index = id.parse::<usize>()?.checked_sub(1).context("Invalid ID")?;
        let book = self.books.get(index).context("Unknown project")?;
        book.validate_active()?;
        let (selected, selected_volume, edition) = *self
            .selection
            .read()
            .map_err(|_| anyhow::anyhow!("Selection unavailable"))?;
        ensure!(selected == index, "Select this project in Studio");
        ensure!(edition < book.languages.len(), "Edition changed");
        let volume_id = args["volume_id"].as_i64().context("Missing volume")?;
        ensure!(
            volume_id == 0 || book.chapters.iter().any(|c| c.volume == volume_id),
            "Unknown volume"
        );
        ensure!(
            volume_id == 0 || volume_id == selected_volume,
            "Volume selection changed"
        );
        let phase = args["phase"].as_str().context("Missing phase")?;
        match phase {
            "synthesize_audio" | "merge_export" => {}
            "analyze" | "translate" | "continue" | "assign_voices" => {
                bail!("Paid AI or unsupported phases are unavailable through MCP")
            }
            _ => bail!("Unsupported phase"),
        }
        let state = self
            .job
            .lock()
            .map_err(|_| anyhow::anyhow!("Job unavailable"))?
            .clone();
        let job_view = state.public_for(index + 1);
        ensure!(
            !job_view["active"].as_bool().unwrap_or(false),
            "A job is already active"
        );
        let expected = metadata::scope_token(
            book,
            index,
            edition,
            volume_id,
            &self.workspace,
            (selected, selected_volume, edition),
            &job_view,
        )?;
        ensure!(
            args["scope_token"].as_str() == Some(expected.as_str()),
            "Scope changed"
        );
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + MCP_APPROVAL_TIMEOUT;
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.send(McpEvent::Run {
            live: self.live.clone(),
            id: request_id,
            project_index: index,
            edition,
            volume_id,
            phase: phase.to_owned(),
            scope_token: expected,
            book_run: book.run,
            deadline,
            reply,
        });
        match response.recv_timeout(MCP_APPROVAL_TIMEOUT) {
            Ok(result) => result,
            Err(_) => {
                self.send(McpEvent::Expire { id: request_id });
                bail!("Studio confirmation expired or was cancelled")
            }
        }
    }
}

pub(super) const LANGUAGES: [&str; 14] = [
    "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
];

#[derive(Serialize, Deserialize)]
struct Preferences {
    // Keep the old flag for previews which support only English and Vietnamese.
    en: bool,
    #[serde(default)]
    interface_language: Option<String>,
    size: f32,
    follow: bool,
    source: bool,
    continuous: bool,
    engine: String,
    format: i32,
    #[serde(default)]
    stereo: bool,
    #[serde(default)]
    reduce_motion: bool,
    input: i32,
    target: i32,
}
fn preferences(root: &Path) -> Option<Preferences> {
    let file = fs::File::open(root.join("preferences.json")).ok()?;
    serde_json::from_reader(std::io::BufReader::new(file)).ok()
}

fn preferred_language(prefs: Option<&Preferences>, installed: Option<&str>) -> &'static str {
    if let Some(p) = prefs {
        return p
            .interface_language
            .as_deref()
            .and_then(i18n::supported)
            .unwrap_or(if p.en { "en" } else { "vi" });
    }
    installed.and_then(i18n::supported).unwrap_or("vi")
}

#[test]
fn default_interface_language_follows_setup() {
    for lang in setup_locale::CODES {
        assert_eq!(preferred_language(None, Some(lang)), lang);
    }
    assert_eq!(preferred_language(None, Some("bogus")), "vi");
    assert_eq!(preferred_language(None, None), "vi");
}

fn installed_language() -> Option<String> {
    if super::DEV_DATA.is_some() {
        return None;
    }
    data_location::registry_string(r"Software\StoryAudiobook\NativePreview", "SetupLanguage")
        .ok()
        .flatten()
}

pub(super) fn interface_language(root: &Path) -> &'static str {
    preferred_language(preferences(root).as_ref(), installed_language().as_deref())
}

pub(super) fn reduce_motion(root: &Path) -> bool {
    preferences(root).is_some_and(|prefs| prefs.reduce_motion)
}

pub(super) fn connect_cast(ui: &Studio) {
    ui.on_voice_index(|voices, id| {
        if id.is_empty() {
            return 0;
        }
        voices
            .iter()
            .position(|voice| voice == id)
            .map_or(-1, |i| i as i32 + 1)
    });
    ui.on_voice_choices(|voices, default| {
        model(std::iter::once(default).chain(voices.iter()).collect())
    });
    ui.on_assigned_voices(|names, draft| {
        let Ok(roles) = roles(&draft) else {
            return Default::default();
        };
        model(
            names
                .iter()
                .map(|name| {
                    roles
                        .get(name.as_str())
                        .map_or_else(SharedString::default, |s| s.as_str().into())
                })
                .collect(),
        )
    });
    let window = ui.as_weak();
    ui.on_assign_role(move |name, index| {
        let Some(ui) = window.upgrade() else { return };
        if ui.get_busy()
            || ui.get_editing()
            || ui.get_panel() != 0
            || ui.get_lock_cast()
            || !ui.get_speakers().iter().any(|speaker| speaker == name)
            || ui.get_voices().row_count() == 0
        {
            return;
        }
        let voice = match index {
            0 => None,
            i if i > 0 => {
                let Some(id) = ui.get_voices().row_data((i - 1) as usize) else {
                    return;
                };
                Some(id)
            }
            _ => return,
        };
        match local::assign_role(&ui.get_casting(), &name, voice.as_deref()) {
            Ok(value) => {
                ui.set_casting(value.into());
                ui.set_cast_status(Default::default());
                ui.set_cast_error(false);
            }
            Err(_) => {
                ui.set_cast_status(tr(
                    &ui,
                    "Phân vai không hợp lệ",
                    "Invalid voice assignments",
                ));
                ui.set_cast_error(true);
            }
        }
    });
}

fn engine(ui: &Studio) -> String {
    ui.get_engines()
        .row_data(ui.get_engine_index() as usize)
        .unwrap_or_default()
        .to_string()
}
fn settings(ui: &Studio, root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    let prefs = Preferences {
        en: ui.get_en(),
        interface_language: Some(i18n::code(ui.global::<Locale>().get_current()).into()),
        size: ui.get_body_size(),
        follow: ui.get_follow(),
        source: ui.get_show_source(),
        continuous: ui.get_continuous(),
        engine: engine(ui),
        format: ui.get_format_index(),
        stereo: ui.get_stereo(),
        reduce_motion: ui.get_reduce_motion(),
        input: ui.get_source_index(),
        target: ui.get_target_index(),
    };
    serde_json::to_writer(&mut tmp, &prefs)?;
    tmp.as_file().sync_all()?;
    tmp.persist(root.join("preferences.json"))?;
    Ok(())
}

pub(super) struct StudioState {
    pub root: PathBuf,
    pub control: Arc<Control>,
    pub playback: player::PlaybackState,
    pub tray: Option<reader_tray::Tray>,
    bridge: Option<reader_bridge::Server>,
    archive_review: Option<(String, String)>,
    saved_cast: Option<local::Casting>,
    draft_catalog: casting::gender::DraftCatalog,
    cast_retry: Option<(Box<analysis::CastRequest>, i64)>,
    directory: Option<Arc<Directory>>,
    direction: Option<Arc<reader_storage::editing::Direction>>,
    job_started: Option<std::time::Instant>,
    job_seq: u64,
    pending_mcp: Option<PendingMcp>,
    pub(super) bridge_live: Arc<std::sync::atomic::AtomicBool>,
    pub job_status: metadata::SharedJob,
    pub selection: Arc<RwLock<(usize, i64, usize)>>,
    last_folder: Option<PathBuf>,
    direct_output: Option<PathBuf>,
    pub(crate) work: tasks::Work,
    defaults: preferences::SettingsV40,
    connections: connections::Profiles,
    tts: tts::State,
    translation: translation::Draft,
    migrations: Vec<String>,
    imports: Vec<PathBuf>,
    epub: epub::Picker,
    series_panel: series_panel::Panel,
    series_catalog: series_panel::library::Catalog,
    pub next_project: Option<PathBuf>,
    versions: Vec<reader_versions::Run>,
    prepared: Option<Arc<analysis::Prepared>>,
    ai_options: Option<analysis::Options>,
    retry: Option<reader_pipeline::Retry>,
}

// A rename changes display labels only. Keep the current playhead, audio,
// selection, and even unsaved casting lines untouched.
fn update_speakers(ui: &Studio, directory: &Directory) {
    let names: std::collections::HashMap<_, _> = directory
        .people()
        .iter()
        .map(|p| (p.voice_role.trim(), p.name.as_str()))
        .collect();
    let labels = ui.get_speaker_labels();
    let mut changes = std::collections::HashMap::new();
    for (i, role) in ui.get_speakers().iter().enumerate() {
        if let (Some(&name), Some(label)) = (names.get(role.as_str()), labels.row_data(i))
            && name != label.as_str()
        {
            labels.set_row_data(i, name.into());
            changes.insert(label.to_string(), name);
        }
    }
    if !changes.is_empty() {
        let rows = ui.get_rows();
        for (i, mut row) in rows.iter().enumerate() {
            if let Some(&name) = changes.get(row.speaker.trim()) {
                row.speaker = name.into();
                rows.set_row_data(i, row);
            }
        }
    }
}

fn refresh_engines(ui: &Studio) -> Vec<String> {
    let engines = model_install::engines();
    let cuda = engines.iter().any(|e| e == OMNI_LOCAL)
        && model_install::root().is_ok_and(|p| model_install::cuda::installed(&p))
        && model_install::cuda::supported();
    let devices = if cuda { "CPU + CUDA" } else { "CPU" };
    ui.set_prefs_models_summary(
        engines
            .iter()
            .map(|s| {
                if s == OMNI_LOCAL {
                    format!("OmniVoice ({devices})")
                } else {
                    s.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" · ")
            .into(),
    );
    ui.set_summary(
        format!(
            "Windows x64   ·   {devices}   ·   {}\n{}",
            env!("CARGO_PKG_VERSION"),
            engines.join("   ·   ")
        )
        .into(),
    );
    ui.set_engines(model(engines.iter().map(|s| s.as_str().into()).collect()));
    engines
}

impl StudioState {
    pub fn init(ui: &Studio, tx: &Dispatcher, root: PathBuf) -> Self {
        let prefs = preferences(&root);
        let code = preferred_language(prefs.as_ref(), installed_language().as_deref());
        i18n::bind(ui.global::<Locale>(), code);
        quick::bind(ui);
        let _ = tts::sources(ui, &root);
        ui.set_sample_text(analysis::SOURCE.into());
        analysis::restore_provider(ui, &root);
        analysis::bind_pricing(ui, &root);
        ui.set_language_list(model(
            LANGUAGES.iter().map(|l| language_name(l).into()).collect(),
        ));
        ui.set_library_path(root.join("Books").display().to_string().into());
        let migrations = migration::refresh(ui, &root);
        let engines = refresh_engines(ui);
        if let Some(p) = prefs {
            ui.set_body_size(p.size.clamp(13., 23.));
            ui.set_follow(p.follow);
            ui.set_show_source(p.source);
            ui.set_continuous(p.continuous);
            ui.set_format_index(p.format.clamp(0, FORMATS.len() as i32 - 1));
            ui.set_stereo(p.stereo);
            ui.set_reduce_motion(p.reduce_motion);
            ui.set_source_index(p.input.clamp(0, 13));
            ui.set_target_index(p.target.clamp(0, 13));
            ui.set_engine_index(
                engines
                    .iter()
                    .position(|e| e == canonical_engine(&p.engine))
                    .unwrap_or(0) as i32,
            );
        } else if let Some(i) = engines.iter().position(|e| e == "espeak") {
            ui.set_engine_index(i as i32);
        }
        let defaults = preferences::load_or_migrate(&root).unwrap_or_default();
        defaults::apply(ui, &defaults, &root);
        ui.set_prefs_app_version(env!("CARGO_PKG_VERSION").into());
        ui.set_source_index(ui.get_default_source());
        ui.set_target_index(ui.get_default_target());
        ui.set_quick_destination(ui.get_prefs_output_dir());
        let connections = connections::Profiles::load(ui, &root);
        let work = tasks::Work::open(&root, ui);
        let send = tx.clone();
        let tray = if cfg!(test) {
            None
        } else {
            reader_tray::Tray::start(ui.get_en(), move |action| send.send(Event::Tray(action))).ok()
        };
        if let Some(tray) = &tray {
            i18n::tray_labels(tray, code);
        }
        Self {
            root,
            control: Arc::default(),
            playback: player::PlaybackState::default(),
            tray,
            bridge: None,
            archive_review: None,
            saved_cast: None,
            draft_catalog: Default::default(),
            cast_retry: None,
            directory: None,
            direction: None,
            job_started: None,
            job_seq: 0,
            pending_mcp: None,
            bridge_live: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            selection: Arc::default(),
            job_status: Arc::new(std::sync::Mutex::new(metadata::JobStatus::idle())),
            last_folder: None,
            direct_output: None,
            work,
            defaults,
            connections,
            tts: Default::default(),
            translation: Default::default(),
            migrations,
            imports: vec![],
            epub: Default::default(),
            series_panel: Default::default(),
            series_catalog: Default::default(),
            next_project: None,
            versions: vec![],
            prepared: None,
            ai_options: None,
            retry: None,
        }
    }
    pub fn remember_cast(&mut self, ui: &Studio, saved: Option<local::Casting>) {
        let value = saved.as_ref();
        ui.set_saved_roles(value.map_or("", |v| v.speakers.as_str()).into());
        ui.set_saved_voice(value.map_or("", |v| v.voice.as_str()).into());
        ui.set_cast_error(false);
        ui.set_cast_status(Default::default());
        self.saved_cast = saved;
    }
    pub fn reset_versions(&mut self, ui: &Studio) {
        self.versions.clear();
        ui.set_versions(Default::default());
    }
    pub fn stop_bridge(&mut self, ui: &Studio) {
        {
            let _guard = self
                .job_status
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            self.bridge_live.store(false, Ordering::Release);
        }
        self.bridge = None;
        self.bridge_live = Arc::new(std::sync::atomic::AtomicBool::new(true));
        if let Some(mut pending) = self.pending_mcp.take()
            && let Some(reply) = pending.reply.take()
        {
            let _ = reply.send(Err(anyhow::anyhow!("MCP disabled in Studio")));
        }
        ui.set_mcp_request(Default::default());
        ui.set_bridge_enabled(false);
        ui.set_allow_text(false);
        ui.set_allow_controls(false);
    }
    fn message(&self, ui: &Studio, msg: SharedString, failed: bool) {
        if !failed {
            ui.set_technical_error(Default::default());
        }
        ui.set_failed(failed);
        if ui.get_panel() == 0 {
            ui.set_cast_status(msg.clone());
            ui.set_cast_error(failed);
        }
        ui.set_progress_text(msg);
    }
    pub fn update_progress(&self, ui: &Studio, value: f32, msg: String) {
        if !ui.get_paused() && !self.control.cancel.load(Ordering::Acquire) {
            self.message(ui, msg.into(), false);
        }
        ui.set_progress(value);
        if let Some(tray) = &self.tray {
            tray.status(&format!("Noveloud · {:.0}%", value * 100.));
        }
        if let Ok(mut state) = self.job_status.lock() {
            state.set_progress(value);
        }
    }
}

fn show_selection(ui: &Studio, paths: &[PathBuf]) {
    ui.set_import_title(Default::default());
    ui.set_can_choose_chapters(paths.iter().any(|p| epub::is_epub(p)));
    ui.set_batch_saved(false);
    ui.set_import_chapters(0);
    ui.set_language_detected(false);
    ui.set_can_translate_files(
        !paths.is_empty()
            && paths.iter().all(|p| {
                p.extension().is_some_and(|ext| {
                    reader_importer::BOOK_EXTENSIONS
                        .iter()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                })
            }),
    );
    ui.set_has_pdf(paths.iter().any(|p| {
        p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    }));
    ui.set_import_names(model(
        paths
            .iter()
            .map(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
                    .into()
            })
            .collect(),
    ));
    ui.set_import_path(selection(paths));
}
fn selection(paths: &[PathBuf]) -> SharedString {
    match paths {
        [] => Default::default(),
        [one] => one.display().to_string().into(),
        _ => format!(
            "{}  ·  {}",
            paths.len(),
            paths
                .iter()
                .take(4)
                .map(|p| p.file_name().unwrap_or_default().to_string_lossy())
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into(),
    }
}

#[cfg(windows)]
fn destination(ui: &Studio) -> Option<PathBuf> {
    choose_output(ui.get_format_index())
}
#[cfg(windows)]
fn choose_output(format: i32) -> Option<PathBuf> {
    let ext = extension(format).ok()?;
    rfd::FileDialog::new()
        .add_filter(ext, [ext].as_slice())
        .set_file_name(format!("Audiobook.{ext}"))
        .save_file()
        .map(|p| p.with_extension(ext))
}
#[cfg(not(windows))]
fn destination(_: &Studio) -> Option<PathBuf> {
    None
}

impl Reader {
    fn check_output(&self, ui: &Studio, path: &Path) -> Result<()> {
        ensure!(
            !path.try_exists()?,
            "{}",
            tr(
                ui,
                "Hãy chọn tên khác. Tệp này đã tồn tại.",
                "Choose a different name. The file already exists."
            )
        );
        let library = self.studio.root.join("Books");
        let parent = path.parent().context("No parent")?.canonicalize()?;
        for protected in [
            self.folder.clone(),
            Some(library),
            Some(self.studio.root.join("Migrations")),
            dirs::document_dir().map(|d| d.join("StoryAudiobook")),
        ]
        .into_iter()
        .flatten()
        {
            if let Ok(folder) = protected.canonicalize() {
                ensure!(
                    !parent.starts_with(folder),
                    "{}",
                    tr(
                        ui,
                        "Hãy lưu bên ngoài thư viện.",
                        "Save outside the library."
                    )
                );
            }
        }
        Ok(())
    }
    fn run_job(
        &mut self,
        ui: &Studio,
        interruptible: bool,
        task: impl FnOnce(&ContextJob) -> Result<Outcome> + Send + 'static,
    ) {
        let _ = self.start_job(ui, interruptible, None, task);
    }
    pub(super) fn start_job(
        &mut self,
        ui: &Studio,
        interruptible: bool,
        mcp: Option<(&str, &str)>,
        task: impl FnOnce(&ContextJob) -> Result<Outcome> + Send + 'static,
    ) -> String {
        if let Some(mut pending) = self.studio.pending_mcp.take()
            && let Some(reply) = pending.reply.take()
        {
            let _ = reply.send(Err(anyhow::anyhow!("Studio started another job")));
        }
        ui.set_mcp_request(Default::default());
        let control = Arc::new(Control::for_job(ui.get_ai_resend_interrupted()));
        self.studio.control = control.clone();
        self.studio.job_started = Some(std::time::Instant::now());
        self.studio.job_seq = self.studio.job_seq.wrapping_add(1);
        let job_id = format!("job-{}-{}", std::process::id(), self.studio.job_seq);
        let project_id = self.selected + 1;
        let run_number = self.books.get(self.selected).map_or(0, |book| book.run);
        if let Ok(mut state) = self.studio.job_status.lock() {
            *state = metadata::JobStatus::start(
                project_id,
                run_number,
                job_id.clone(),
                interruptible,
                control.clone(),
                mcp.map(|item| item.0),
                mcp.map(|item| item.1),
            );
        }
        if ui.get_playing() {
            let _ = self.audio.send(Command::Pause);
        }
        self.remember(ui, true);
        self.shelf.invalidate();
        ui.set_busy(true);
        ui.set_paused(false);
        ui.set_interruptible(interruptible);
        ui.set_audio_cancelled(false);
        ui.set_progress(0.);
        self.studio
            .message(ui, tr(ui, "Đang chuẩn bị…", "Preparing…"), false);
        let tx = self.tx.clone();
        let ctx = ContextJob {
            control: control.clone(),
            tx: Some(tx.clone()),
            workspace: self.studio.root.clone(),
            language: i18n::code(ui.global::<Locale>().get_current()),
        };
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(&ctx)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Task interrupted")));
            tx.send(Event::Finished(Box::new(
                if result.is_err() && control.cancel.load(Ordering::Acquire) {
                    Ok(Outcome::Cancelled)
                } else {
                    result
                },
            )));
        });
        job_id
    }
    pub fn finish(&mut self, ui: &Studio, result: Result<Outcome>) {
        ui.set_busy(false);
        ui.set_paused(false);
        if let Some(tray) = &self.studio.tray {
            tray.status("Noveloud");
        }
        let mut duration = None;
        let mut full_progress = false;
        if let Some(start) = self.studio.job_started.take() {
            duration = Some(start.elapsed().as_millis() as u64);
            full_progress = result.is_ok()
                && !matches!(&result,Ok(Outcome::Batch(r)) if r.cancelled || !r.errors.is_empty())
                && !matches!(
                    &result,
                    Ok(Outcome::Cancelled | Outcome::AudioIncomplete(..))
                );
        }
        let terminal = match &result {
            Ok(Outcome::Batch(r)) if r.cancelled => "cancelled",
            Ok(Outcome::Batch(r)) if !r.errors.is_empty() => "failed",
            Err(_) | Ok(Outcome::AudioIncomplete(..)) => "failed",
            Ok(Outcome::Cancelled) => "cancelled",
            _ => "done",
        };
        if let Ok(mut state) = self.studio.job_status.lock() {
            state.finish(terminal, duration, full_progress);
        }
        ui.set_audio_cancelled(terminal == "cancelled" && ui.get_panel() == 1);
        let msg = match result {
            Ok(Outcome::TranslationInput(src, title, lang, edition, chapters)) => {
                let reopening = self
                    .studio
                    .work
                    .reopening
                    .take()
                    .filter(|p| p.source_hash == src.direct_key());
                let saved = ui.get_default_target();
                let mut edition = edition;
                if let Some(plan) = &reopening {
                    ui.set_default_target(preferences::language_index(&plan.target_language));
                    edition = analysis::direct::Edition::load(
                        &self.studio.root,
                        src.direct_key(),
                        &plan.target_language,
                    )
                    .ok()
                    .flatten()
                    .filter(|e| e.is_valid_for_source(src.direct_key()))
                    .map(Box::new);
                }
                self.studio
                    .translation
                    .loaded(ui, src, title, lang, edition, chapters);
                ui.global::<SeriesLibrary>()
                    .set_translation_note(Default::default());
                self.series_badge(ui, "translation");
                ui.set_default_target(saved);
                if !ui.get_translation_ready() {
                    let tokens =
                        ui.invoke_forecast(ui.get_source_index(), ui.get_target_index(), 1, false);
                    ui.set_translation_tokens(
                        format!(
                            "~{} token · {} / {}",
                            tokens.total, tokens.input, tokens.output
                        )
                        .into(),
                    );
                }
                ui.set_translation_provider(
                    self.studio
                        .connections
                        .options(ui, 1)
                        .map(|p| p.model.into())
                        .unwrap_or_default(),
                );
                SharedString::default()
            }
            Ok(Outcome::Translated(edition, auto)) => {
                self.studio.last_folder = edition
                    .output
                    .as_ref()
                    .and_then(|p| p.parent())
                    .map(Path::to_owned);
                self.studio.translation.result(ui, edition);
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                if auto && !ui.get_translation_rebuild() {
                    self.tx.send(Event::Operation("edition-auto".into()));
                }
                tr(ui, "Bản dịch đã lưu", "Translation saved")
            }
            Ok(Outcome::NarrateEdition(path, language)) => {
                ui.invoke_studio_page(1);
                self.reset_chapters(ui);
                self.studio.imports = vec![path];
                show_selection(ui, &self.studio.imports);
                self.studio.work.project = None;
                self.studio.work.duplicate = None;
                ui.set_duplicate_title(Default::default());
                ui.set_quick_audio(true);
                ui.set_import_step(2);
                ui.set_source_index(preferences::language_index(&language));
                ui.set_language_detected(true);
                ui.set_import_title(ui.get_translation_title());
                ui.set_import_author(Default::default());
                ui.set_import_cover(Default::default());
                ui.set_source_format(language.to_uppercase().into());
                ui.set_import_characters(0);
                ui.set_import_chapters(
                    self.studio
                        .translation
                        .edition
                        .as_ref()
                        .map_or(0, |e| e.chapters.len() as i32),
                );
                self.apply_audio(ui);
                ui.set_multi(ui.get_translation_multi());
                let auto = std::mem::take(&mut self.studio.translation.auto);
                if auto
                    && let Some((engine, voice, format)) =
                        self.studio.translation.audio_choice.take()
                {
                    ui.set_quick_engine_index(quick::index(ui, ui.get_source_index(), &engine));
                    let _ = tts::audio_models(ui, &self.studio.root, Some(&engine));
                    ui.set_quick_voice(voice.into());
                    ui.set_quick_format(format);
                } else if auto && quick::engine(ui).is_ok_and(|k| k.starts_with("tts:")) {
                    ui.set_quick_engine_index(-1);
                }
                if auto
                    && ui.get_quick_engine_index() >= 0
                    && ui.get_quick_engines().row_count() > 0
                {
                    self.tx.send(Event::Operation(
                        if ui.get_multi() {
                            "review-source"
                        } else {
                            "import"
                        }
                        .into(),
                    ));
                }
                tr(ui, "Tạo Audio từ bản dịch", "Create audio from translation")
            }
            Ok(Outcome::CacheUsage(total, reclaimable, freed)) => {
                let gb = preferences::cache_limit_from_index(ui.get_prefs_cache_limit_index());
                let vi = i18n::code(ui.global::<Locale>().get_current()) == "vi";
                ui.set_prefs_cache_usage_label(
                    preferences::format_cache_usage(total, gb, vi).into(),
                );
                ui.set_prefs_cache_usage_ratio(
                    (total as f64 / (gb as f64 * 1073741824.)).min(1.) as f32
                );
                ui.set_prefs_cache_reclaimable_label(
                    preferences::format_gb(reclaimable, vi).into(),
                );
                ui.set_prefs_cache_note(
                    freed
                        .map(|n| {
                            format!(
                                "{} · {}",
                                tr(ui, "Đã dọn", "Removed"),
                                preferences::format_gb(n, vi)
                            )
                            .into()
                        })
                        .unwrap_or_default(),
                );
                SharedString::default()
            }
            Ok(Outcome::AutoCast(cast)) => {
                self.show_ensemble(ui, *cast);
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                tr(ui, "Xem phân vai", "Review cast")
            }
            Ok(Outcome::Enqueued(errors)) => {
                ui.set_import_errors(model(errors.into_iter().map(Into::into).collect()));
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                tr(ui, "Đã thêm vào hàng đợi", "Added to queue")
            }
            Ok(Outcome::Produced(plan, path)) => {
                if self.books.iter().all(|b| !b.belongs_to(&plan.project)) {
                    self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                }
                match self.completed(ui, *plan, path) {
                    Ok(s) => s,
                    Err(err) => {
                        self.studio.message(ui, err.to_string().into(), true);
                        return;
                    }
                }
            }
            Ok(Outcome::ProjectUpdated(project, removed)) => {
                if removed
                    && self
                        .studio
                        .translation
                        .edition
                        .as_ref()
                        .is_some_and(|e| !e.source.is_file())
                {
                    self.studio.translation = Default::default();
                    ui.set_translation_title(Default::default());
                    ui.set_translation_ready(false);
                    ui.set_translation_source(Default::default());
                    ui.set_translation_draft(Default::default());
                    ui.set_translation_saved(Default::default());
                }
                if removed {
                    if self
                        .studio
                        .work
                        .project
                        .as_ref()
                        .is_some_and(|(p, _)| p == &project)
                    {
                        self.reset_input(ui);
                    }
                    let _ = self.studio.work.refresh(ui);
                } else {
                    self.studio.next_project = Some(project);
                }
                self.handle(ui, Event::Refresh);
                tr(ui, "Đã cập nhật thư viện", "Library updated")
            }
            Ok(Outcome::Direction(d)) => {
                direction::show(ui, &d);
                self.studio.direction = Some(d);
                SharedString::default()
            }
            Ok(Outcome::Merged) => {
                ui.set_merging(false);
                ui.set_merge_confirmed(false);
                ui.set_merge_target(-1);
                self.operation(ui, "close-directory")
                    .expect("close directory");
                let voices = ui.get_voices();
                self.load(ui);
                ui.set_voices(voices);
                tr(ui, "Đã gộp nhân vật", "Characters merged")
            }
            Ok(Outcome::Directed) => {
                self.studio.direction = None;
                self.return_to = usize::try_from(ui.get_direction_index()).ok();
                direction::close(ui);
                let voices = ui.get_voices();
                self.load(ui);
                ui.set_voices(voices);
                tr(ui, "Đã lưu đoạn", "Passage saved")
            }
            Ok(Outcome::Directory(directory, index, saved)) => {
                let profiles = directory.people();
                ui.set_directory_editable(directory.editable());
                ui.set_character_names(model(
                    profiles.iter().map(|p| p.name.as_str().into()).collect(),
                ));
                ui.set_profiles(model(
                    profiles
                        .iter()
                        .map(|p| CharacterCard {
                            name: p.name.as_str().into(),
                            role: p.voice_role.as_str().into(),
                            aliases: p.aliases.join("\n").into(),
                            traits: p.traits.as_str().into(),
                            gender: GENDERS
                                .iter()
                                .position(|g| *g == p.gender)
                                .unwrap_or_default() as i32,
                            passages: i32::try_from(p.passages).unwrap_or(i32::MAX),
                            chapter_count: i32::try_from(p.chapter_count).unwrap_or(i32::MAX),
                        })
                        .collect(),
                ));
                ui.invoke_show_person(index.min(profiles.len() - 1) as i32);
                ui.set_person_saved(saved);
                if directory.editable() {
                    update_speakers(ui, &directory);
                }
                self.studio.draft_catalog.genders.update_people(profiles);
                self.studio.directory = Some(directory);
                if saved {
                    tr(ui, "Đã lưu hồ sơ", "Profile saved")
                } else {
                    SharedString::default()
                }
            }
            Ok(Outcome::ReviewSource(source)) => {
                ui.invoke_studio_page(4);
                source.show(ui);
                self.studio.prepared = Some(Arc::new(source));
                tr(ui, "Đã đọc tệp trên máy.", "File read locally.")
            }
            Ok(Outcome::Prepared(source)) => {
                source.show(ui);
                self.studio.prepared = Some(Arc::new(source));
                tr(ui, "Đã đọc tệp trên máy.", "File read locally.")
            }
            Ok(Outcome::AudioIncomplete(project, message)) => {
                self.studio.next_project = Some(project);
                ui.set_reuse(false);
                ui.set_format_index(1);
                ui.set_scope_index(2);
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                ui.invoke_studio_page(2);
                self.studio.message(
                    ui,
                    format!(
                        "{} · {message}",
                        tr(
                            ui,
                            "Đã lưu sách · Audio chưa hoàn tất",
                            "Book saved · Audio incomplete"
                        )
                    )
                    .into(),
                    true,
                );
                return;
            }
            Ok(Outcome::Analyzed(project, summary)) => {
                self.studio.next_project = Some(project);
                ui.set_reuse(false);
                let translated = ui.get_panel() == 4
                    && !ui.get_analysis_only()
                    && ui.get_source_index() != ui.get_target_index();
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                ui.invoke_studio_page(if translated { 4 } else { 2 });
                summary.into()
            }
            Ok(Outcome::SelectedFiles(selection)) => {
                self.studio.work.cast = None;
                ui.set_cast_review(false);
                ui.set_missing_groups(Default::default());
                self.studio
                    .epub
                    .selected
                    .retain(|path, _| selection.files.contains(path));
                self.studio.imports = selection.files;
                self.studio.epub.summary(ui);
                show_selection(ui, &self.studio.imports);
                ui.set_quick_audio(true);
                ui.set_import_step(2);
                ui.set_import_cover(tasks::cover_image(selection.cover));
                ui.set_import_author(selection.author.into());
                ui.set_import_characters(selection.characters.min(i32::MAX as usize) as i32);
                ui.set_duplicate_title(if selection.duplicate.is_some() {
                    selection.title.as_str().into()
                } else {
                    SharedString::default()
                });
                self.studio.work.duplicate = selection.duplicate;
                self.studio.work.project = None;
                ui.set_source_format(
                    self.studio
                        .imports
                        .first()
                        .and_then(|p| p.extension())
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_uppercase()
                        .into(),
                );
                ui.set_source_saved(false);
                ui.set_save_source(false);
                ui.set_multi(false);
                ui.set_result_chapters(Default::default());
                ui.set_import_title(selection.title.into());
                ui.set_import_chapters(selection.chapters as i32);
                ui.set_language_detected(false);
                if let Some(index) = selection.language {
                    ui.set_source_index(index as i32);
                    ui.set_language_detected(true);
                }
                self.apply_audio(ui);
                ui.global::<SeriesLibrary>()
                    .set_audio_note(Default::default());
                self.series_badge(ui, "audio");
                ui.set_pasting(false);
                ui.set_direct_file(Default::default());
                self.studio.direct_output = None;
                ui.set_ocr_pdf(false);
                ui.set_import_errors(Default::default());
                format!(
                    "{} {}",
                    self.studio.imports.len(),
                    tr(ui, "tệp đã chọn", "files selected")
                )
                .into()
            }
            Ok(Outcome::Batch(report)) => {
                let failed = report.errors.len();
                let output = report.folder.is_some();
                self.studio.direct_output = report.saved;
                ui.set_direct_file(
                    self.studio
                        .direct_output
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().as_ref().into())
                        .unwrap_or_default(),
                );
                if let Some(folder) = report.folder {
                    self.studio.last_folder = Some(folder);
                }
                if !report.pasted && self.studio.direct_output.is_none() {
                    self.studio.imports = report.remaining;
                    show_selection(ui, &self.studio.imports);
                }
                ui.set_batch_saved(output && self.studio.direct_output.is_none());
                ui.set_import_errors(model(report.errors.into_iter().map(Into::into).collect()));
                if output {
                    if let Some(path) = self
                        .studio
                        .direct_output
                        .as_ref()
                        .or(self.studio.last_folder.as_ref())
                    {
                        ui.set_quick_destination(path.display().to_string().into());
                    }
                    ui.set_source_saved(report.first.is_some());
                    // A library error must not ask the user to synthesize the same file again.
                    ui.set_import_step(
                        if self.studio.direct_output.is_some() || (failed == 0 && !report.cancelled)
                        {
                            3
                        } else {
                            2
                        },
                    );
                } else if let Some(project) = report.first {
                    self.studio.next_project = Some(project);
                    ui.set_reuse(false);
                    if failed == 0 && !report.cancelled {
                        if report.pasted {
                            ui.set_pasted_text(Default::default());
                        }
                        ui.invoke_studio_page(0);
                        self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                    }
                }
                let status = if report.cancelled {
                    tr(ui, "Đã dừng", "Stopped")
                } else if output {
                    tr(ui, "Đã tạo audio", "Audio created")
                } else {
                    tr(ui, "Hoàn tất", "Finished")
                };
                self.studio.message(
                    ui,
                    format!(
                        "{status} · {} {} · {failed} {}",
                        report.completed,
                        tr(ui, "thành công", "completed"),
                        tr(ui, "lỗi", "failed")
                    )
                    .into(),
                    failed > 0,
                );
                return;
            }
            Ok(Outcome::Imported(project)) => {
                self.studio.next_project = Some(project);
                ui.set_reuse(false);
                ui.invoke_studio_page(0);
                self.handle(ui, Event::Browse(self.studio.root.join("Books")));
                tr(ui, "Đã nhập sách.", "Book imported.")
            }
            Ok(Outcome::Restored(path)) => {
                self.handle(ui, Event::Browse(path));
                ui.invoke_studio_page(0);
                tr(ui, "Đã khôi phục.", "Restored.")
            }
            Ok(Outcome::Unindexed(path)) => format!(
                "{} · {}",
                tr(
                    ui,
                    "Đã lưu. Thiếu chỉ mục phát lại",
                    "Saved. Playback index unavailable"
                ),
                path.display()
            )
            .into(),
            Ok(Outcome::Backup(path)) | Ok(Outcome::Exported(path)) => {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
                    && self.selected < self.books.len()
                {
                    self.load(ui);
                }
                self.studio.last_folder = path.parent().map(Path::to_owned);
                ui.set_output_path(Default::default());
                format!("{}  ·  {}", tr(ui, "Đã lưu", "Saved"), path.display()).into()
            }
            Ok(Outcome::Changed) => {
                self.studio.versions.clear();
                ui.set_versions(Default::default());
                self.studio.next_project = self
                    .books
                    .get(self.selected)
                    .and_then(|b| b.project_root().ok())
                    .map(Path::to_owned);
                self.writer = if self.demo {
                    self.folder
                        .as_deref()
                        .and_then(|p| Demo::open(p).ok())
                        .map(Demo::writer)
                } else {
                    None
                };
                self.handle(ui, Event::Refresh);
                tr(ui, "Đã cập nhật phiên bản.", "Version updated.")
            }
            Ok(Outcome::Versions(rows)) => {
                self.studio.versions = rows;
                ui.set_versions(model(
                    self.studio
                        .versions
                        .iter()
                        .map(|row| {
                            let active = if row.active {
                                tr(ui, " · đang mở", " · active")
                            } else {
                                SharedString::default()
                            };
                            let main = if row.main {
                                tr(ui, " · chính", " · main")
                            } else {
                                SharedString::default()
                            };
                            format!("v{}{}{}", row.number, active, main).into()
                        })
                        .collect(),
                ));
                ui.set_run_index(
                    self.studio
                        .versions
                        .iter()
                        .position(|r| r.active)
                        .unwrap_or(0) as i32,
                );
                tr(ui, "Đã đọc danh sách phiên bản.", "Versions loaded.")
            }
            Ok(Outcome::History(rows)) => {
                let empty = rows.is_empty();
                ui.set_history(model(rows.into_iter().map(Into::into).collect()));
                if empty {
                    tr(
                        ui,
                        "Thư viện này chưa có lịch sử token.",
                        "No token history in this library.",
                    )
                } else {
                    tr(
                        ui,
                        "Tối đa 100 lần sản xuất gần đây.",
                        "Up to 100 recent productions.",
                    )
                }
            }
            Ok(Outcome::ArchiveReview(id, label, revision)) => {
                self.studio.archive_review = Some((id, revision));
                ui.set_archive_label(label.into());
                tr(
                    ui,
                    "Kiểm tra tên giọng trước khi lưu trữ.",
                    "Review the voice name before archiving.",
                )
            }
            Ok(Outcome::Archived(folder)) => {
                self.studio.last_folder = Some(folder);
                ui.set_voices(Default::default());
                ui.set_voice_id(Default::default());
                tr(
                    ui,
                    "Đã chuyển giọng vào thư mục lưu trữ.",
                    "Voice moved to the archive.",
                )
            }
            Ok(Outcome::CreatedVoice(id)) => {
                ui.set_voice_id(id.into());
                ui.set_emotion_index(0);
                ui.set_voice_reference(Default::default());
                ui.set_voice_prompt(Default::default());
                ui.set_voice_label(Default::default());
                ui.set_voice_text(Default::default());
                ui.set_voices(Default::default());
                tr(
                    ui,
                    "Đã lưu giọng mới trong Native.",
                    "Voice saved to the Native workspace.",
                )
            }
            Ok(Outcome::PublicVoices(id, page)) => {
                if let Err(e) = self.public_voices(ui, id, page) {
                    ui.set_tts_failed(true);
                    ui.set_tts_status(e.to_string().into());
                }
                ui.get_tts_status()
            }
            Ok(Outcome::TtsReady(id, page)) => {
                if let Err(e) = self.tts_ready(ui, id, page) {
                    ui.set_tts_failed(true);
                    ui.set_tts_status(e.to_string().into());
                }
                ui.get_tts_status()
            }
            Ok(Outcome::QuickVoices(voices)) => {
                if !ui.get_multi()
                    && quick::engine(ui).is_ok_and(|v| v.starts_with("tts:"))
                    && !voices
                        .iter()
                        .any(|(id, _)| id == ui.get_quick_voice().as_str())
                {
                    ui.set_quick_voice(
                        voices
                            .first()
                            .map(|(id, _)| id.as_str().into())
                            .unwrap_or_default(),
                    );
                }
                let n = voices.len();

                ui.set_quick_ids(model(
                    voices.iter().map(|(id, _)| id.as_str().into()).collect(),
                ));
                ui.set_quick_labels(model(
                    voices.into_iter().map(|(_, label)| label.into()).collect(),
                ));
                if n == 0 {
                    tr(
                        ui,
                        "Không có giọng tương thích. Hãy đổi bộ đọc hoặc cài thêm giọng.",
                        "No compatible voice. Choose another engine or install voices.",
                    )
                } else {
                    format!("{n} {}", tr(ui, "giọng tương thích", "compatible voices")).into()
                }
            }
            Ok(Outcome::Voices(voices, catalog)) => {
                self.studio.draft_catalog = catalog;
                let n = voices.len();
                ui.set_voices(model(voices.into_iter().map(Into::into).collect()));
                format!("{n} {}", tr(ui, "giọng tương thích", "compatible voices")).into()
            }
            Ok(Outcome::CastSuggestion(request, result)) => {
                let current = self.books.get(self.selected).and_then(|book| {
                    analysis::CastRequest::capture(
                        ui,
                        book,
                        self.chapter,
                        self.edition,
                        engine(ui),
                        &self.studio.draft_catalog,
                    )
                    .ok()
                });
                if current.as_ref() != Some(request.as_ref()) || ui.get_panel() != 2 {
                    tr(
                        ui,
                        "Phân vai đã thay đổi. Bỏ qua gợi ý cũ.",
                        "Cast changed. The suggestion was discarded.",
                    )
                } else {
                    match result {
                        Ok(draft) => {
                            ui.set_casting(draft.into());
                            tr(
                                ui,
                                "Đã điền bản nháp. Kiểm tra rồi lưu phân vai.",
                                "Draft filled. Review and save your cast.",
                            )
                        }
                        Err(id) => {
                            self.studio.cast_retry = Some((request, id));
                            ui.set_cast_retry(format!("#{id}").into());
                            tr(
                                ui,
                                "Xác nhận riêng trước khi gửi lại.",
                                "Approve a resend before trying again.",
                            )
                        }
                    }
                }
            }
            Ok(Outcome::Inspection(summary)) => summary.into(),
            Ok(Outcome::ModelsUpdated) => {
                let current = engine(ui);
                let list = refresh_engines(ui);
                ui.set_engine_index(list.iter().position(|v| v == &current).unwrap_or(0) as i32);
                ui.set_voices(Default::default());
                tr(
                    ui,
                    "Đã cập nhật danh sách bộ đọc.",
                    "Voice engines refreshed.",
                )
            }
            Ok(Outcome::Hardware(summary)) => {
                ui.set_summary(summary.into());
                tr(
                    ui,
                    "Đã kiểm tra máy. Không tải tệp.",
                    "System checked. No downloads.",
                )
            }
            Ok(Outcome::Preview) => tr(ui, "Đã phát mẫu.", "Sample played."),
            Ok(Outcome::Cancelled) => tr(
                ui,
                "Đã dừng. Những đoạn hoàn tất vẫn được giữ.",
                "Stopped. Completed clips are available for reuse.",
            ),
            Err(error) => {
                if matches!(ui.get_panel(), 5 | 6) {
                    let msg = match error.to_string().as_str() {
                        "Passage changed" => tr(ui, "Chương đã thay đổi", "Chapter changed"),
                        "Use self for this listener" => tr(
                            ui,
                            "Người nghe trùng người nói · Chọn Tự nói",
                            "Same speaker and listener · Choose Self",
                        ),
                        "Missing translation" => tr(ui, "Chưa có bản dịch", "Missing translation"),
                        "Missing address terms" => {
                            tr(ui, "Cần từ xưng hoặc từ gọi", "Enter at least one term")
                        }
                        "Invalid address terms" => tr(ui, "Xưng hô không hợp lệ", "Invalid terms"),
                        "Existing prescan" => tr(
                            ui,
                            "Chương có dữ liệu quét trước riêng",
                            "Chapter has separate prescan records",
                        ),
                        "Voice conflict" => tr(
                            ui,
                            "Hai vai có giọng khác nhau",
                            "Voice assignments conflict",
                        ),
                        "Dependent rules or checkpoints" => tr(
                            ui,
                            "Có quy tắc xưng hô hoặc kết quả đang tham chiếu",
                            "Address rules or checkpoints need review",
                        ),
                        "Manual speaker" => {
                            tr(ui, "Vai đã chốt thủ công", "Manual speaker override")
                        }
                        "Name already in use" => tr(
                            ui,
                            "Tên hoặc bí danh đã có chủ",
                            "Name or alias already in use",
                        ),
                        "Invalid character name" => {
                            tr(ui, "Tên hoặc bí danh không hợp lệ", "Invalid name or alias")
                        }
                        "Invalid character details" => {
                            tr(ui, "Hồ sơ không hợp lệ", "Invalid character details")
                        }
                        "Directory changed" => tr(
                            ui,
                            "Danh sách nhân vật đã thay đổi",
                            "Character list changed",
                        ),
                        "Project version changed" => {
                            tr(ui, "Phiên bản sách đã thay đổi", "Book version changed")
                        }
                        "Project busy" => tr(ui, "Sách đang được chỉnh sửa", "Book busy"),
                        _ => format!("{} · {error}", tr(ui, "Lỗi hồ sơ", "Profile error")).into(),
                    };
                    self.studio.message(ui, msg, true);
                    return;
                }
                use reader_ai::AiError;
                use reader_pipeline::{PipelineError, Retry};
                if let Some(PipelineError::Request { phase, source }) =
                    error.downcast_ref::<PipelineError>()
                    && let AiError::NeedsConfirmation(attempt) | AiError::NeedsRepair(attempt) =
                        source
                {
                    let repair = matches!(source, AiError::NeedsRepair(_));
                    self.studio.retry = Some(if repair {
                        Retry::Repair { attempt: *attempt }
                    } else {
                        Retry::Resend {
                            phase: *phase,
                            attempt: *attempt,
                        }
                    });
                    ui.set_repair_request(repair);
                    ui.set_retry_once(false);
                    ui.set_retry_label(
                        if repair {
                            format!("#{attempt}")
                        } else {
                            format!("{phase:?} #{attempt}")
                        }
                        .into(),
                    );
                    if repair {
                        self.studio.message(
                            ui,
                            tr(
                                ui,
                                "Đã lưu bản nháp. Xác nhận để sửa kịch bản và tiếp tục.",
                                "Draft saved. Approve a script repair to continue.",
                            ),
                            true,
                        );
                        return;
                    }
                }
                ui.set_technical_error(format!("{error:#}").into());
                if ui.get_panel() == 9 {
                    let reason = match error.to_string().as_str() {
                        "Project busy" | "Project has an active job" => {
                            tr(ui, "Dự án đang mở ở nơi khác.", "Project in use.")
                        }
                        "Read-only project" => tr(ui, "Chỉ đọc", "Read only"),
                        _ => error.to_string().into(),
                    };
                    let message: SharedString = format!(
                        "{} {reason}",
                        tr(
                            ui,
                            "Không cập nhật được sách.",
                            "Could not update this book."
                        )
                    )
                    .into();
                    ui.set_shelf_error(message.clone());
                    self.studio.message(ui, message, true);
                    return;
                }
                let advice = if ui.get_panel() == 4 {
                    tr(
                        ui,
                        "Hãy kiểm tra cấu hình AI và lịch sử gửi trước khi thử lại.",
                        "Check your AI settings and request history before trying again.",
                    )
                } else if ui.get_panel() == 1 && error.to_string().contains("EPUB") {
                    error.to_string().into()
                } else {
                    tr(
                        ui,
                        "Hãy kiểm tra tệp đã chọn, giọng đọc và thư mục xuất rồi thử lại.",
                        "Check the selected file, voice and output folder, then try again.",
                    )
                };
                self.studio.message(
                    ui,
                    format!(
                        "{} · {advice}",
                        tr(ui, "Không hoàn tất", "Unable to finish")
                    )
                    .into(),
                    true,
                );
                return;
            }
        };
        self.studio.message(ui, msg, false);
    }
    pub(super) fn select_files(&mut self, ui: &Studio, paths: Vec<PathBuf>) {
        self.run_job(ui, true, move |ctx| {
            let files = match paths.as_slice() {
                [folder] if folder.is_dir() => incoming::sources(folder, ctx)?,
                _ => paths,
            };
            ensure!(
                !files.is_empty()
                    && files.iter().all(|p| p.is_file()
                        && p.extension().is_some_and(|ext| {
                            reader_importer::BOOK_EXTENSIONS
                                .iter()
                                .chain(reader_importer::ARCHIVE_EXTENSIONS)
                                .chain(reader_importer::IMAGE_EXTENSIONS)
                                .any(|e| ext.eq_ignore_ascii_case(e))
                        })),
                "{}",
                ctx.local(
                    "Chọn tệp sách được hỗ trợ.",
                    "Choose a supported book file."
                )
            );
            Ok(Outcome::SelectedFiles(incoming::Selection::inspect(
                files, ctx,
            )?))
        });
    }

    pub fn operation(&mut self, ui: &Studio, action: &str) -> Result<()> {
        if matches!(action, "pause-exit" | "to-tray") && ui.get_busy() {
            if ui.get_remember_close() {
                let mode = if action == "to-tray" { 1 } else { 2 };
                ui.set_prefs_close_behavior(mode);
                self.studio.defaults.general.close_behavior =
                    preferences::CloseBehavior::from_index(mode);
                preferences::save(&self.studio.root, &self.studio.defaults)?;
            }
            ui.set_close_prompt(false);
            if action == "to-tray" {
                ensure!(self.studio.tray.is_some(), "System tray unavailable");
                ui.hide()?;
                return Ok(());
            }
            self.studio.work.queue()?.pause_for_exit()?;
            self.studio.work.exit = true;
            if let Some((_, ctrl)) = &self.studio.work.other {
                ctrl.cancel.store(true, Ordering::Release);
            }
            self.studio.control.cancel.store(true, Ordering::Release);
            return Ok(());
        }
        if !ui.get_preview_approval().is_empty() {
            if !self.demo && !ui.get_busy() && matches!(action, "preview-later" | "preview-resend")
            {
                ui.set_preview_approval(Default::default());
                let retry = self.studio.tts.retry.take().context("Missing preview")?;
                if action == "preview-resend" {
                    self.run_job(ui, true, move |ctx| retry.resend(ctx));
                }
            }
            return Ok(());
        }
        if let Some(cmd) = action.strip_prefix("tts:") {
            if !self.demo
                && !ui.get_busy()
                && let Err(e) = self.tts_command(ui, cmd)
            {
                ui.set_tts_status(e.to_string().into());
                ui.set_tts_failed(true);
            }
            return Ok(());
        }
        if let Some(cmd) = action.strip_prefix("volumes-") {
            if let Err(e) = self.series_shelf_action(ui, cmd) {
                ui.global::<SeriesLibrary>().set_error(e.to_string().into());
            }
            return Ok(());
        }
        if let Some(cmd) = action.strip_prefix("series-") {
            if let Err(e) = self.series_action(ui, cmd) {
                let u = ui.global::<SeriesUi>();
                u.set_error(e.to_string().into());
                u.set_opened(true);
            }
            return Ok(());
        }
        if let Some(cmd) = action.strip_prefix("epub-") {
            if let Err(e) = self.epub_action(ui, cmd) {
                self.epub_error(ui, e);
            }
            return Ok(());
        }
        if action == "queue-pause" {
            return self.operation(ui, "pause");
        }
        if let Some(cmd) = action.strip_prefix("queue-") {
            return self.queue_command(ui, cmd);
        }
        if matches!(action, "mcp-approve" | "mcp-deny") {
            return self.mcp_confirmation(ui, action == "mcp-approve");
        }
        if ui.get_busy() {
            if ui.get_interruptible() {
                let control = &self.studio.control;
                match action {
                    "cancel" => {
                        self.studio.work.note(ui, 0, AudioPhase::Stopping);
                        control.cancel.store(true, Ordering::Release);
                        if let Ok(mut state) = self.studio.job_status.lock() {
                            state.set_state("cancelling");
                        }
                        ui.set_interruptible(false);
                        self.studio
                            .message(ui, tr(ui, "Đang dừng…", "Stopping…"), false);
                    }
                    "pause" => {
                        let pause = !ui.get_paused();
                        self.studio.work.note(ui, 0, AudioPhase::Pause(pause));
                        control.pause.store(pause, Ordering::Release);
                        ui.set_paused(pause);
                        if let Ok(mut state) = self.studio.job_status.lock() {
                            let _ = state.set_paused(pause);
                        }
                        self.studio.message(
                            ui,
                            if pause {
                                tr(
                                    ui,
                                    "Tạm dừng sau bước hiện tại.",
                                    "Pausing after the current step.",
                                )
                            } else {
                                tr(ui, "Đang tiếp tục…", "Resuming…")
                            },
                            false,
                        );
                    }
                    _ => (),
                }
            }
            return Ok(());
        }
        let root = self.studio.root.clone();
        let library = root.join("Books");
        if self.profile_action(ui, action)?
            || self.ensemble_action(ui, action)?
            || self.workspace_action(ui, action)?
        {
            return Ok(());
        }
        match action {
            "direction" if ui.get_panel() == 0 => {
                let index = usize::try_from(ui.get_direction_index())?;
                ensure!(
                    ui.get_rows().row_data(index).is_some_and(|r| r.directable),
                    "Unavailable passage"
                );
                let span = self
                    .spans
                    .get(index)
                    .copied()
                    .flatten()
                    .context("Missing passage")?;
                let book = self.books[self.selected].clone();
                let chapter = book.chapters[self.chapter].id;
                let language = book.languages[self.edition].clone();
                ui.invoke_studio_page(6);
                self.run_job(ui, false, move |_| {
                    Ok(Outcome::Direction(Arc::new(
                        book.direction(&root, chapter, span, &language)?,
                    )))
                });
            }
            "address-default" | "address-marker" | "address-passage" | "address-close"
                if ui.get_panel() == 6 && !ui.get_profile_dirty() && ui.get_can_address() =>
            {
                let d = self.studio.direction.as_ref().context("Missing passage")?;
                let scope = match action {
                    "address-default" => 0,
                    "address-marker" => 1,
                    "address-passage" => 2,
                    _ => -1,
                };
                direction::show_address(ui, d, scope);
            }
            "save-address"
                if ui.get_panel() == 6 && ui.get_profile_dirty() && ui.get_can_address() =>
            {
                let d = self.studio.direction.clone().context("Missing passage")?;
                let (scope, terms) = direction::address_draft(ui)?;
                self.run_job(ui, false, move |_| {
                    d.save_address(&root, scope, terms)?;
                    Ok(Outcome::Directed)
                });
            }
            "save-direction" if ui.get_panel() == 6 && ui.get_profile_dirty() => {
                let d = self.studio.direction.clone().context("Missing passage")?;
                let draft = direction::draft(ui, &d)?;
                self.run_job(ui, false, move |_| {
                    d.save(&root, draft)?;
                    Ok(Outcome::Directed)
                });
            }
            "preview-direction" if ui.get_panel() == 6 => {
                let d = self.studio.direction.clone().context("Missing passage")?;
                let index = usize::try_from(ui.get_direction_index())?;
                let span = self
                    .spans
                    .get(index)
                    .copied()
                    .flatten()
                    .context("Missing passage")?;
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let preview = direction::preview_direction(
                    ui,
                    book,
                    self.chapter,
                    self.edition,
                    span,
                    &d,
                    engine(ui),
                )?;
                self.run_job(ui, true, move |ctx| preview.run(ctx));
            }
            "cancel-direction" if ui.get_panel() == 6 => {
                self.studio.direction = None;
                direction::close(ui);
                ui.set_failed(false);
                ui.set_progress_text(Default::default());
            }
            _ if ui.get_panel() == 6 => (),
            "directory" if matches!(ui.get_panel(), 0 | 5) && !ui.get_profile_dirty() => {
                let book = self.books.get(self.selected).context("No book")?.clone();
                let index = ui.get_person_index().max(0) as usize;
                ui.invoke_studio_page(5);
                self.run_job(ui, false, move |_| {
                    Ok(Outcome::Directory(
                        Arc::new(book.directory(&root)?),
                        index,
                        false,
                    ))
                });
            }
            "merge-person"
                if ui.get_panel() == 5
                    && ui.get_merging()
                    && ui.get_merge_confirmed()
                    && !ui.get_profile_dirty() =>
            {
                let directory = self.studio.directory.clone().context("Missing directory")?;
                let from = usize::try_from(ui.get_person_index())?;
                let to = usize::try_from(ui.get_merge_target())?;
                let draft = ui.get_casting().to_string();
                ui.set_merge_confirmed(false);
                self.run_job(ui, false, move |_| {
                    local::merge_people(&root, &directory, from, to, &draft)
                });
            }
            "save-person" if ui.get_panel() == 5 && ui.get_profile_dirty() => {
                let directory = self.studio.directory.clone().context("Missing directory")?;
                let index = usize::try_from(ui.get_person_index())?;
                let draft = ProfileDraft {
                    name: ui.get_person_name().to_string(),
                    aliases: ui.get_person_aliases().to_string(),
                    traits: ui.get_person_traits().to_string(),
                    gender: GENDERS
                        .get(ui.get_person_gender() as usize)
                        .context("Invalid gender")?
                        .to_string(),
                };
                self.run_job(ui, false, move |_| {
                    let (updated, backup) = directory.save(&root, index, draft)?;
                    Ok(Outcome::Directory(
                        Arc::new(updated),
                        index,
                        backup.is_some(),
                    ))
                });
            }
            "clear-profile-error" if ui.get_panel() == 5 => {
                self.studio.message(ui, SharedString::default(), false)
            }
            "close-directory" if ui.get_panel() == 5 && !ui.get_profile_dirty() => {
                self.studio.directory = None;
                ui.invoke_show_person(-1);
                ui.set_directory_editable(false);
                ui.set_profiles(Default::default());
                ui.set_character_names(Default::default());
                ui.invoke_studio_page(0);
                ui.set_progress_text(Default::default());
                ui.set_failed(false);
            }
            _ if ui.get_panel() == 5 => (),
            "install-models" => {
                let missing_language = (ui.get_panel() == 1
                    && ui.get_quick_audio()
                    && ui.get_quick_engines().row_count() == 0)
                    .then(|| LANGUAGES.get(ui.get_source_index() as usize).copied())
                    .flatten();
                let code = i18n::code(ui.global::<Locale>().get_current());
                self.run_job(ui, false, move |_| {
                    let mut picker = std::process::Command::new(std::env::current_exe()?);
                    picker.arg("--tts-models");
                    if let Some(lang) = missing_language {
                        picker.arg(format!("--for-language={lang}"));
                    }
                    let status = picker.arg(format!("--lang={code}")).status()?;
                    ensure!(status.success(), "Model setup could not finish");
                    Ok(Outcome::ModelsUpdated)
                })
            }
            "hardware" => self.run_job(ui, false, move |ctx| local::hardware(&root, ctx.language)),
            "verify-models" => self.run_job(ui, true, local::verify_models),
            "suggest-cast" if ui.get_panel() == 2 && ui.get_cast_consent() && !self.demo => {
                ui.set_cast_consent(false);
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let request = analysis::CastRequest::capture(
                    ui,
                    &book,
                    self.chapter,
                    self.edition,
                    engine(ui),
                    &self.studio.draft_catalog,
                )?;
                let retry = self
                    .studio
                    .cast_retry
                    .take()
                    .filter(|(old, id)| {
                        **old == request && ui.get_cast_retry().as_str() == format!("#{id}")
                    })
                    .map(|(_, id)| id);
                ui.set_cast_retry(Default::default());
                self.run_job(ui, false, move |ctx| {
                    book.validate_active()?;
                    request.suggest(ctx, retry)
                });
            }
            "auto-cast" => {
                let voices = ui
                    .get_voices()
                    .iter()
                    .filter(|v| self.studio.draft_catalog.allows(v, false))
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                let speakers = ui.get_speakers();
                let names = speakers.iter().map(|s| s.to_string());
                let cast = local::fill_roles(
                    &ui.get_casting(),
                    ui.get_lock_cast(),
                    &ui.get_voice_id(),
                    &voices,
                    names,
                    &self.studio.draft_catalog.genders,
                )?;
                ui.set_casting(cast.into());
            }
            "save-cast" | "load-cast" | "unlock-cast" => {
                let book = self.books.get(self.selected).context("Select a book")?;
                let engine = engine(ui);
                ensure!(!engine.is_empty(), "Select an engine");
                if action == "save-cast" {
                    let value = local::Casting {
                        voice: ui.get_voice_id().to_string(),
                        speakers: ui.get_casting().to_string(),
                        locked: ui.get_lock_cast(),
                    };
                    local::save_cast(
                        &root,
                        book,
                        self.edition,
                        &engine,
                        &value,
                        self.studio.saved_cast.as_ref(),
                        false,
                    )?;
                    self.studio.remember_cast(ui, Some(value));
                } else {
                    let mut value = local::load_cast(&root, book, self.edition, &engine)?;
                    if action == "unlock-cast" {
                        let previous = value.clone();
                        value.locked = false;
                        local::save_cast(
                            &root,
                            book,
                            self.edition,
                            &engine,
                            &value,
                            Some(&previous),
                            true,
                        )?;
                    }
                    self.studio.remember_cast(ui, Some(value.clone()));
                    ui.set_lock_cast(value.locked);
                    ui.set_voice_id(value.voice.into());
                    ui.set_casting(value.speakers.into());
                }
                self.studio.message(
                    ui,
                    tr(ui, "Đã cập nhật phân vai cục bộ.", "Local cast updated."),
                    false,
                );
            }

            "archive-demo" if self.demo || ui.get_migrated() => {
                let demo = self.demo;
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let run = book.run;
                let language = book.languages[self.edition].clone();
                let scope = if ui.get_volume_mode() {
                    reader_versions::ExportScope::Volume(
                        book.chapters
                            .get(self.chapter)
                            .context("Select a chapter")?
                            .volume,
                    )
                } else {
                    reader_versions::ExportScope::All
                };
                self.run_job(ui, false, move |ctx| {
                    let result = local::versions(&root, &book, demo)?
                        .archive_export(run, &language, scope)?;
                    Ok(Outcome::Inspection(match result.value {
                        Some(path) => path.display().to_string(),
                        None => ctx
                            .local(
                                "Chưa có MP3 ghép cho phạm vi này.",
                                "No current MP3 export for this scope.",
                            )
                            .into(),
                    }))
                });
            }
            "version-list" | "version-create" | "version-switch" | "version-main"
                if self.demo || ui.get_native_book() =>
            {
                let is_demo = self.demo;
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let expected = book.run;
                let volume = if ui.get_volume_mode() {
                    Some(
                        book.chapters
                            .get(self.chapter)
                            .context("Select a chapter")?
                            .volume,
                    )
                } else {
                    None
                };
                if action == "version-list" {
                    self.studio.reset_versions(ui);
                }
                let target = self
                    .studio
                    .versions
                    .get(ui.get_run_index() as usize)
                    .map(|v| v.number);
                let action = action.to_owned();
                self.run_job(ui, false, move |_| {
                    let demo = local::versions(&root, &book, is_demo)?;
                    match (action.as_str(), volume) {
                        ("version-list", None) => {
                            return Ok(Outcome::Versions(demo.project_runs()?));
                        }
                        ("version-list", Some(id)) => {
                            return Ok(Outcome::Versions(demo.volume_runs(expected, id)?));
                        }
                        ("version-create", None) => {
                            demo.create_project_run(expected)?;
                        }
                        ("version-create", Some(id)) => {
                            demo.create_volume_run(expected, id)?;
                        }
                        ("version-switch", None) => {
                            demo.switch_project_run(expected, target.context("Select a version")?)?;
                        }
                        ("version-switch", Some(id)) => {
                            demo.switch_volume_run(
                                expected,
                                id,
                                target.context("Select a version")?,
                            )?;
                        }
                        ("version-main", None) => {
                            demo.set_main_project_run(
                                expected,
                                target.context("Select a version")?,
                            )?;
                        }
                        ("version-main", Some(id)) => {
                            demo.set_main_volume_run(
                                expected,
                                id,
                                target.context("Select a version")?,
                            )?;
                        }
                        _ => bail!("Unknown version operation"),
                    }
                    Ok(Outcome::Changed)
                });
            }
            "reset-voices" => {
                self.studio.remember_cast(ui, None);
                ui.set_voices(Default::default());
            }
            "reset-output" => ui.set_output_path(Default::default()),
            "bridge" => {
                if self.studio.bridge.is_some() {
                    self.studio.stop_bridge(ui);
                } else {
                    let folder = self.folder.clone().context("Select a library")?;
                    let selection = self.studio.selection.clone();
                    let books = self.books.clone();
                    let job = self.studio.job_status.clone();
                    let grant = ui.get_allow_text().then_some((self.selected, self.edition));
                    let allow_controls = ui.get_allow_controls();
                    let permissions = reader_bridge::Permissions {
                        allow_text: grant.is_some(),
                        allow_controls,
                    };
                    let host = McpHost {
                        folder,
                        workspace: root.clone(),
                        books,
                        selection,
                        job,
                        allow_controls,
                        grant,
                        dispatch: std::sync::Mutex::new(self.tx.clone()),
                        live: self.studio.bridge_live.clone(),
                    };
                    self.studio.bridge = Some(reader_bridge::serve_with_options(
                        permissions,
                        move |method, args| host.handle(method, args),
                    )?);
                    ui.set_bridge_enabled(true);
                }
            }
            #[cfg(windows)]
            "ai-file" | "ai-sample" | "ai-project" if !self.demo && ui.get_panel() == 4 => {
                ui.set_ai_consent(false);
                ui.set_retry_once(false);
                ui.set_retry_label(Default::default());
                self.studio.retry = None;
                if action == "ai-project" {
                    let book = self
                        .books
                        .get(self.selected)
                        .context("Select a Native book")?
                        .as_ref()
                        .clone();
                    self.run_job(ui, false, move |_| {
                        Ok(Outcome::Prepared(analysis::Prepared::from_book(
                            book, &root,
                        )?))
                    });
                } else if action == "ai-sample" {
                    self.studio.prepared = None;
                    ui.set_ai_file(Default::default());
                } else if let Some(paths) = rfd::FileDialog::new()
                    .add_filter("Books", reader_importer::BOOK_EXTENSIONS)
                    .pick_files()
                {
                    self.run_job(ui, false, move |_| {
                        Ok(Outcome::Prepared(analysis::Prepared::series(paths, &root)?))
                    });
                }
            }
            "save-provider" | "probe-ai" | "save-key" | "delete-key"
                if !self.demo
                    && (ui.get_panel() == 4
                        || ui.get_panel() == 3 && ui.get_settings_section() == 2) =>
            {
                let options = analysis::Options::from_ui(ui);
                let confirmed = ui.get_confirm_key();
                let probe = ui.get_confirm_probe();
                let secret = ui.get_key_input().to_string();
                ui.set_key_input(Default::default());
                ui.set_confirm_key(false);
                ui.set_confirm_probe(false);
                ui.set_ai_consent(false);
                ui.set_retry_once(false);
                match action {
                    "save-provider" => {
                        self.run_job(ui, false, move |ctx| options.save_provider(ctx))
                    }
                    "probe-ai" if probe => self.run_job(ui, false, move |ctx| options.probe(ctx)),
                    "save-key" | "delete-key" if confirmed => {
                        let remove = action == "delete-key";
                        ui.set_ai_credential(false);
                        self.run_job(ui, false, move |ctx| {
                            options.update_key(ctx, remove, secret)
                        });
                    }
                    _ => bail!("Confirm this operation first"),
                }
            }
            "ai" if !self.demo && ui.get_panel() == 4 && ui.get_ai_consent() => {
                ui.set_ai_consent(false);
                let mode = match ui.get_start_mode() {
                    0 => reader_pipeline::StartMode::Continue,
                    1 if ui.get_confirm_rerun() => reader_pipeline::StartMode::Translate,
                    2 if ui.get_confirm_rerun() => reader_pipeline::StartMode::Analyze,
                    3 if ui.get_confirm_rerun() => reader_pipeline::StartMode::All,
                    _ => bail!("Confirm rerun first"),
                };
                ui.set_confirm_rerun(false);
                ui.set_start_mode(0);
                let options = analysis::Options::from_ui(ui);
                let retry = if ui.get_retry_once()
                    && !ui.get_retry_label().is_empty()
                    && self.studio.ai_options.as_ref() == Some(&options)
                {
                    self.studio.retry.take()
                } else {
                    None
                };
                self.studio.ai_options = Some(options.clone());
                self.studio.retry = None;
                ui.set_retry_once(false);
                ui.set_retry_label(Default::default());
                let source = self.studio.prepared.clone();
                ensure!(
                    source.as_ref().map(|s| s.label.as_str()).unwrap_or("")
                        == ui.get_ai_file().as_str(),
                    "Confirm source again"
                );
                let wording = ui.get_copy_edits();
                let directions = ui.get_copy_directions();
                let copy_from = if wording || directions {
                    let previous = self.books.get(self.selected).context("Select a book")?;
                    ensure!(
                        previous.can_direct(&self.studio.root)
                            && !options.analysis_only
                            && ui.get_edit_source().as_str()
                                == format!("{} · #{}", previous.title, self.selected + 1),
                        "Confirm previous book again"
                    );
                    Some(previous.clone())
                } else {
                    None
                };
                let narration = if ui.get_auto_audio() && !options.analysis_only {
                    let engine = engine(ui);
                    ensure!(!engine.is_empty(), "Select an engine");
                    #[cfg(windows)]
                    let Some(destination) = rfd::FileDialog::new()
                        .add_filter("M4B", &["m4b"])
                        .set_file_name("Audiobook.m4b")
                        .save_file()
                        .map(|p| p.with_extension("m4b"))
                    else {
                        return Ok(());
                    };
                    #[cfg(not(windows))]
                    let destination = PathBuf::new();
                    self.check_output(ui, &destination)?;
                    let cuda = ui.get_cuda() && matches!(engine.as_str(), OMNI_LOCAL | "vieneu");
                    Some(Narration {
                        engine,
                        cuda,
                        destination,
                    })
                } else {
                    None
                };
                self.run_job(ui, true, move |ctx| {
                    let result = options.produce(
                        ctx,
                        retry,
                        source.as_deref(),
                        mode,
                        copy_from.as_deref().filter(|_| wording),
                        copy_from.as_deref().filter(|_| directions),
                    )?;
                    if let (Some(narration), Outcome::Analyzed(project, summary)) =
                        (&narration, &result)
                    {
                        if let Err(error) = narration.finish(ctx, project, options.target) {
                            return Ok(Outcome::AudioIncomplete(
                                project.clone(),
                                error.to_string(),
                            ));
                        }
                        return Ok(Outcome::Analyzed(
                            project.clone(),
                            format!("{summary} · {}", narration.destination.display()),
                        ));
                    }
                    Ok(result)
                });
            }
            "native-productions" => {
                ui.set_history(Default::default());
                self.run_job(ui, false, move |ctx| {
                    Ok(Outcome::History(analysis::productions(
                        &root,
                        ctx.language != "vi",
                    )?))
                });
            }
            "native-history" => {
                ui.set_history(Default::default());
                self.run_job(ui, false, move |ctx| {
                    Ok(Outcome::History(analysis::usage_localized(
                        &root,
                        ctx.language != "vi",
                    )?))
                });
            }
            "mark" | "recall" if ui.get_playable() => {
                let book = &self.books[self.selected];
                let key = book.cache_id(book.chapters[self.chapter].id);
                let language = &book.languages[self.edition];
                let folder = root.join("bookmarks");
                let duration = self
                    .timeline
                    .as_ref()
                    .context("Audio unavailable")?
                    .duration()
                    .as_millis();
                let path = folder.join(format!("{key}-{language}-{duration}.json"));
                if action == "mark" {
                    fs::create_dir_all(&folder)?;
                    let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
                    serde_json::to_writer(&mut temp, &self.position)?;
                    temp.as_file().sync_all()?;
                    temp.persist(path)?;
                    ui.set_mark_time(clock(self.position).into());
                } else {
                    let value: Duration = serde_json::from_reader(fs::File::open(path)?)?;
                    ensure!(value.as_millis() <= duration, "Invalid bookmark");
                    self.seek(value.as_secs_f64(), false);
                }
            }
            "welcome-ai" | "welcome-import" if !self.demo && ui.get_panel() == 7 => {
                settings(ui, &root)?;
                ui.invoke_studio_page(if action == "welcome-ai" { 4 } else { 1 });
            }
            "sample" | "welcome-sample" if !self.demo => {
                if action == "welcome-sample" {
                    settings(ui, &root)?;
                }
                let en = ui.get_en();
                self.run_job(ui, false, move |_| {
                    Ok(Outcome::Imported(sample::create(&root, en)?))
                });
            }
            "open-migration" if !self.demo && ui.get_panel() == 3 => {
                ensure!(
                    !ui.get_cast_dirty(),
                    "Save or discard voice assignments first"
                );
                let folder =
                    migration::reopen(&root, &self.studio.migrations, ui.get_migration_index())?;
                self.handle(ui, Event::Browse(folder));
                ui.invoke_studio_page(0);
            }
            "startup-library" if !self.demo && ui.get_panel() == 3 && ui.get_native_book() => {
                migration::remember(&root, self.folder.as_deref().context("No library")?)?;
                self.studio.message(
                    ui,
                    tr(
                        ui,
                        "Sẽ mở thư viện này khi khởi động.",
                        "This library will open on startup.",
                    ),
                    false,
                );
            }
            "preferences" => {
                settings(ui, &root)?;
                self.studio
                    .message(ui, tr(ui, "Đã lưu tùy chọn.", "Preferences saved."), false);
            }
            "library" if !self.demo => {
                fs::create_dir_all(&library)?;
                self.handle(ui, Event::Browse(library));
                ui.invoke_studio_page(0);
            }
            #[cfg(windows)]
            "source-folder" if !self.demo && ui.get_panel() == 1 => {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.select_files(ui, vec![folder]);
                }
            }
            #[cfg(windows)]
            "source" | "welcome-open" if !self.demo => {
                if action == "welcome-open" {
                    settings(ui, &root)?;
                    ui.invoke_studio_page(1);
                    ui.set_pasting(false);
                }
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter(
                        "Books & images",
                        &[
                            reader_importer::BOOK_EXTENSIONS,
                            reader_importer::IMAGE_EXTENSIONS,
                            reader_importer::ARCHIVE_EXTENSIONS,
                        ]
                        .concat(),
                    )
                    .add_filter("Windows OCR", reader_importer::IMAGE_EXTENSIONS)
                    .pick_files()
                {
                    self.select_files(ui, paths);
                }
            }
            #[cfg(windows)]
            "play-direct" if ui.get_panel() == 1 => {
                let path = self
                    .studio
                    .direct_output
                    .as_ref()
                    .context("No saved audio")?;
                ensure!(
                    path.is_file()
                        && path
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy() == ui.get_direct_file().as_str()),
                    "Audio unavailable"
                );
                std::process::Command::new("explorer.exe")
                    .arg(path)
                    .spawn()?;
            }
            #[cfg(windows)]
            "results" => {
                let folder = self.studio.last_folder.as_ref().unwrap_or(&root);
                fs::create_dir_all(folder)?;
                std::process::Command::new("explorer.exe")
                    .arg(folder)
                    .spawn()?;
            }
            #[cfg(windows)]
            "backup" | "backup-workspace" | "restore" => {
                let backup = action != "restore";
                let workspace = action == "backup-workspace";
                let source = if workspace {
                    ensure!(
                        self.studio.prepared.is_none(),
                        "Clear the selected AI file before backing up this workspace"
                    );
                    ensure!(
                        library.is_dir() || root.join("Migrations").is_dir(),
                        "Create or import a Native book first"
                    );
                    root
                } else if backup {
                    if ui.get_current_library() {
                        self.folder.clone().context("Choose a library")?
                    } else {
                        library
                    }
                } else {
                    ensure!(!self.demo, "Demo mode");
                    let Some(path) = rfd::FileDialog::new()
                        .set_title(tr(ui, "Chọn bản sao lưu", "Choose a backup").as_str())
                        .pick_folder()
                    else {
                        return Ok(());
                    };
                    path
                };
                let Some(parent) = rfd::FileDialog::new()
                    .set_title(
                        tr(
                            ui,
                            "Chọn thư mục chứa bản mới",
                            "Choose parent folder for the new copy",
                        )
                        .as_str(),
                    )
                    .pick_folder()
                else {
                    return Ok(());
                };
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs();
                let target = parent.join(format!(
                    "Noveloud-{}-{stamp}",
                    if backup { "Backup" } else { "Restore" }
                ));
                let upgrade = ui.get_upgrade_copy();
                self.run_job(ui, false, move |_| {
                    if backup {
                        if workspace {
                            reader_recovery::backup_workspace(&source, &target)?;
                        } else {
                            reader_recovery::backup_library(&source, &target)?;
                        }
                        Ok(Outcome::Backup(target))
                    } else {
                        reader_recovery::restore_library(
                            &source,
                            &target,
                            if upgrade {
                                reader_recovery::RestoreMode::UpgradeToV12
                            } else {
                                reader_recovery::RestoreMode::Exact
                            },
                        )?;
                        Ok(Outcome::Restored(
                            if target.join("Books").is_dir()
                                && !target.join("Books/project.db").exists()
                            {
                                target.join("Books")
                            } else {
                                target
                            },
                        ))
                    }
                });
            }
            "destination" => {
                if let Some(path) = destination(ui) {
                    ui.set_output_path(path.display().to_string().into());
                }
            }
            "review-source"
                if !self.demo
                    && ui.get_panel() == 1
                    && !ui.get_pasting()
                    && ui.get_can_translate_files() =>
            {
                let paths = self.studio.imports.clone();
                ui.set_ai_consent(false);
                self.studio.retry = None;
                self.run_job(ui, false, move |_| {
                    Ok(Outcome::ReviewSource(analysis::Prepared::series(
                        paths, &root,
                    )?))
                });
            }
            "quick-voices" if !self.demo && ui.get_panel() == 1 && ui.get_quick_audio() => {
                let engine = quick::engine(ui)?;
                let lang = LANGUAGES[ui.get_source_index() as usize];
                self.run_job(ui, true, move |ctx| quick::voices(ctx, &engine, lang));
            }
            #[cfg(windows)]
            "quick-destination" | "choose-output-dir" if !self.demo => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.output_root(ui, &dir)?;
                    let value = dir.display().to_string().into();
                    if action == "quick-destination" {
                        ui.set_quick_destination(value);
                    } else {
                        ui.set_prefs_output_dir(value);
                    }
                }
            }
            "import" | "quick-preview" if !self.demo && ui.get_panel() == 1 => {
                let from = LANGUAGES[ui.get_source_index() as usize];
                let to = LANGUAGES[ui.get_target_index() as usize];
                let text = ui.get_pasting().then(|| ui.get_pasted_text().to_string());
                let paths = if text.is_some() {
                    Vec::new()
                } else {
                    self.studio.imports.clone()
                };
                let ocr_pdf = ui.get_ocr_pdf() && ui.get_has_pdf() && text.is_none();
                if action == "quick-preview" {
                    ensure!(ui.get_quick_audio(), "Select direct audio");
                    let audio = quick::options(ui)?;
                    let selection = paths
                        .first()
                        .and_then(|p| self.studio.epub.selected.get(p))
                        .cloned();
                    self.run_job(ui, true, move |ctx| {
                        incoming::preview(ctx, paths, text, from, audio, ocr_pdf, selection)
                    });
                    return Ok(());
                }
                if ui.get_quick_audio() {
                    return self.enqueue_audio(ui);
                }
                self.run_job(ui, true, move |ctx| {
                    Ok(Outcome::Batch(incoming::run(
                        ctx, paths, text, from, to, None, ocr_pdf,
                    )?))
                });
            }
            #[cfg(windows)]
            "reference" if engine(ui) == OMNI_LOCAL => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("WAV", &["wav"])
                    .pick_file()
                {
                    ui.set_voice_reference(p.display().to_string().into());
                    ui.set_voice_prompt(Default::default());
                }
            }
            "clear-reference" => ui.set_voice_reference(Default::default()),
            "archive-review" | "archive-voice"
                if ui.get_panel() == 2 && engine(ui) == OMNI_LOCAL =>
            {
                let id = ui.get_voice_id().to_string();
                if action == "archive-review" {
                    self.run_job(ui, false, move |_| {
                        let (label, revision) = super::voices::inspect(&root, &id)?;
                        Ok(Outcome::ArchiveReview(id, label, revision))
                    });
                } else {
                    let (expected, revision) = self
                        .studio
                        .archive_review
                        .take()
                        .context("Select voice again")?;
                    ensure!(
                        !ui.get_archive_label().is_empty() && expected == id && !ui.get_lock_cast(),
                        "Review voice first"
                    );
                    ui.set_archive_label(Default::default());
                    let draft = ui.get_casting().to_string();
                    self.run_job(ui, false, move |_| {
                        Ok(Outcome::Archived(super::voices::archive(
                            &root, &id, &revision, &draft,
                        )?))
                    });
                }
            }
            action if ui.get_panel() == 2 && action.starts_with("assign-role:") => {
                direction::assign_role_action(ui, action);
            }
            action if ui.get_panel() == 2 && action.starts_with("preview-role:") => {
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let preview = direction::preview_role(
                    ui,
                    book,
                    self.chapter,
                    self.edition,
                    action,
                    engine(ui),
                )?;
                self.run_job(ui, true, move |ctx| preview.run(ctx));
            }
            "voices" | "preview" | "export" | "create-voice" => {
                let book = self
                    .books
                    .get(self.selected)
                    .context("Select a book")?
                    .clone();
                let chapter = book
                    .chapters
                    .get(self.chapter)
                    .context("Select a chapter")?;
                let engine = engine(ui);
                let cuda = ui.get_cuda() && matches!(engine.as_str(), "vieneu" | OMNI_LOCAL);
                if matches!(action, "voices" | "create-voice") {
                    let lang = if ui.get_original() {
                        chapter.source_language.clone()
                    } else {
                        book.languages[self.edition].clone()
                    };
                    if action == "create-voice" {
                        ensure!(
                            engine == OMNI_LOCAL && ui.get_panel() == 2,
                            "Choose OmniVoice"
                        );
                        let label = ui.get_voice_label().to_string();
                        let text = ui.get_voice_text().to_string();
                        let reference = PathBuf::from(ui.get_voice_reference().as_str());
                        let prompt = ui.get_voice_prompt().to_string();
                        ensure!(
                            reference.as_os_str().is_empty() != prompt.trim().is_empty(),
                            "Choose a description or a WAV file"
                        );
                        let base = ui.get_voice_id().to_string();
                        let emotion = ui.get_emotion_index();
                        self.run_job(ui, true, move |ctx| {
                            use reader_speech::{CreateVoiceRequest, VoiceEmotion};
                            let _lease = super::voices::lease(&ctx.workspace, true)?;
                            let mut request = if reference.as_os_str().is_empty() {
                                CreateVoiceRequest::from_instruct(&label, &lang, &text, &prompt)
                            } else {
                                CreateVoiceRequest::from_reference(&label, &lang, &text, &reference)
                            };
                            if emotion > 0 {
                                request.base_voice_id = Some(&base);
                                request.emotion = Some(VoiceEmotion::ALL[emotion as usize]);
                            }
                            let mut w =
                                worker(OMNI_LOCAL, cuda, &ctx.control.cancel, &ctx.workspace)?;
                            ctx.control.checkpoint()?;
                            let created = w.create_voice(request, &ctx.control.cancel)?;
                            Ok(Outcome::CreatedVoice(created.voice.id))
                        });
                    } else {
                        // Only seed a fresh draft, never replace manual changes on reload.
                        if (ui.get_panel() == 0 || book.migrated())
                            && self.studio.saved_cast.is_none()
                            && ui.get_casting().is_empty()
                            && ui.get_voice_id().is_empty()
                            && !ui.get_lock_cast()
                        {
                            match local::load_cast(&root, &book, self.edition, &engine) {
                                Ok(saved) => {
                                    ui.set_casting(saved.speakers.as_str().into());
                                    ui.set_voice_id(saved.voice.as_str().into());
                                    ui.set_lock_cast(saved.locked);
                                    self.studio.remember_cast(ui, Some(saved));
                                }
                                Err(err)
                                    if err.downcast_ref::<std::io::Error>().is_some_and(|e| {
                                        e.kind() == std::io::ErrorKind::NotFound
                                    }) => {}
                                Err(err) => return Err(err),
                            }
                        }
                        self.run_job(ui, true, move |ctx| {
                            list_voices(&engine, &lang, cuda, &book, ctx)
                        });
                    }
                    return Ok(());
                }
                let preview = action == "preview";
                let format = ui.get_format_index();
                let dest = if preview {
                    fs::create_dir_all(&root)?;
                    PathBuf::new()
                } else {
                    let path = PathBuf::from(ui.get_output_path().as_str());
                    let path = if path.as_os_str().is_empty() {
                        let Some(p) = destination(ui) else {
                            return Ok(());
                        };
                        p
                    } else {
                        path
                    };
                    let ext = extension(format)?;
                    ensure!(
                        path.extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case(ext)),
                        "Invalid output extension"
                    );
                    self.check_output(ui, &path)?;
                    ui.set_output_path(path.display().to_string().into());
                    path
                };
                let render = Render {
                    book,
                    chapter: self.chapter,
                    edition: self.edition,
                    scope: if preview { 0 } else { ui.get_scope_index() },
                    format: if preview { 0 } else { format },
                    stereo: ui.get_stereo(),
                    markup: ui.get_markup(),
                    reuse: ui.get_reuse() && !preview,
                    preview,
                    preview_row: if preview {
                        usize::try_from(ui.get_preview_row()).ok()
                    } else {
                        None
                    },
                    engine,
                    cuda,
                    voice: ui.get_voice_id().trim().into(),
                    pause_ms: ui.get_pause_index().clamp(0, 4) as u32 * 250,
                    cover: ui.get_use_cover(),
                    roles: if (extension(format)? != "txt" && !ui.get_reuse()) || preview {
                        roles(&ui.get_casting())?
                    } else {
                        Default::default()
                    },
                    destination: dest,
                };
                self.run_job(ui, true, move |ctx| render.run(ctx));
            }
            _ => bail!("Unavailable in this session"),
        }
        Ok(())
    }
}

impl Reader {
    fn finish_mcp_request(&mut self, ui: &Studio, result: Result<Value>) {
        ui.set_mcp_request(Default::default());
        if let Some(mut pending) = self.studio.pending_mcp.take()
            && let Some(reply) = pending.reply.take()
        {
            let _ = reply.send(result);
        }
    }
    pub(super) fn mcp_event(&mut self, ui: &Studio, event: McpEvent) {
        match event {
            McpEvent::Expire { id } => {
                if self
                    .studio
                    .pending_mcp
                    .as_ref()
                    .is_some_and(|pending| pending.id == id)
                {
                    self.finish_mcp_request(ui, Err(anyhow::anyhow!("Confirmation expired")));
                }
            }
            McpEvent::Paused { job_id, paused } => {
                let current = self.studio.job_status.lock().ok().map(|s| s.public());
                if !current.is_some_and(|s| {
                    s["job_id"] == job_id && s["active"] == true && s["paused"] == paused
                }) {
                    return;
                }
                ui.set_paused(paused);
                self.studio.message(
                    ui,
                    if paused {
                        tr(ui, "MCP đã tạm dừng tác vụ.", "MCP paused the live job.")
                    } else {
                        tr(ui, "MCP đang tiếp tục tác vụ.", "MCP resumed the same job.")
                    },
                    false,
                );
            }
            McpEvent::Run {
                live,
                id,
                project_index,
                edition,
                volume_id,
                phase,
                scope_token,
                book_run,
                deadline,
                reply,
            } => {
                if self
                    .studio
                    .pending_mcp
                    .as_ref()
                    .is_some_and(|pending| std::time::Instant::now() > pending.expires)
                {
                    self.finish_mcp_request(ui, Err(anyhow::anyhow!("Confirmation expired")));
                }
                if self.studio.pending_mcp.is_some() {
                    let _ = reply.send(Err(anyhow::anyhow!(
                        "Another MCP request is waiting in Studio"
                    )));
                    return;
                }
                if !live.load(Ordering::Acquire) || std::time::Instant::now() > deadline {
                    let _ = reply.send(Err(anyhow::anyhow!("Confirmation expired")));
                    return;
                }
                let mut request = PendingMcp {
                    id,
                    expires: deadline,
                    project_index,
                    edition,
                    volume_id,
                    phase,
                    scope_token,
                    book_run,
                    render: None,
                    reply: None,
                };
                match self.prepare_mcp_run(ui, &request) {
                    Ok(render) => {
                        let summary = self.mcp_summary(ui, &render, &request.phase);
                        request.render = Some(render);
                        request.reply = Some(reply);
                        self.studio.pending_mcp = Some(request);
                        ui.set_mcp_request(summary.into());
                        if ui.get_panel() != 3
                            && !ui.get_busy()
                            && !ui.get_editing()
                            && !ui.get_profile_dirty()
                        {
                            ui.invoke_studio_page(3);
                        }
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
        }
    }
    fn mcp_confirmation(&mut self, ui: &Studio, approve: bool) -> Result<()> {
        let Some(mut pending) = self.studio.pending_mcp.take() else {
            ui.set_mcp_request(Default::default());
            return Ok(());
        };
        ui.set_mcp_request(Default::default());
        let outcome = if !approve {
            Err(anyhow::anyhow!("Denied in Studio"))
        } else if std::time::Instant::now() > pending.expires {
            Err(anyhow::anyhow!("Confirmation expired"))
        } else {
            self.start_mcp_approved(ui, &mut pending)
        };
        if let Some(reply) = pending.reply.take() {
            let _ = reply.send(outcome);
        }
        Ok(())
    }
    fn prepare_mcp_run(&self, ui: &Studio, request: &PendingMcp) -> Result<Render> {
        let PendingMcp {
            project_index,
            edition,
            volume_id,
            ref phase,
            ref scope_token,
            book_run,
            ..
        } = *request;
        let phase = phase.as_str();
        let scope_token = scope_token.as_str();
        ensure!(!ui.get_busy(), "Studio is busy");
        ensure!(
            !ui.get_editing() && !ui.get_profile_dirty(),
            "Finish editing in Studio before confirming an MCP request"
        );
        let book = self
            .books
            .get(project_index)
            .context("Project changed")?
            .clone();
        ensure!(
            self.selected == project_index
                && self.edition == edition
                && ui.get_edition_index() == edition as i32,
            "Selection changed"
        );
        ensure!(book.run == book_run, "Version changed");
        book.validate_active()?;
        ensure!(edition < book.languages.len(), "Edition changed");
        let selection = *self
            .studio
            .selection
            .read()
            .map_err(|_| anyhow::anyhow!("Selection unavailable"))?;
        ensure!(
            selection.0 == project_index
                && selection.2 == edition
                && (volume_id == 0 || volume_id == selection.1),
            "Selection changed"
        );
        let state = self
            .studio
            .job_status
            .lock()
            .map_err(|_| anyhow::anyhow!("Job unavailable"))?
            .clone();
        ensure!(!state.active(), "A job is already active");
        let job_view = state.public_for(project_index + 1);
        let expected = metadata::scope_token(
            &book,
            project_index,
            edition,
            volume_id,
            &self.studio.root,
            selection,
            &job_view,
        )?;
        ensure!(expected == scope_token, "Scope changed");
        let synth = match phase {
            "synthesize_audio" => true,
            "merge_export" => false,
            _ => bail!("Unsupported phase"),
        };
        book.chapters
            .get(self.chapter)
            .context("Select a chapter")?;
        let format = ui.get_format_index();
        let ext = extension(format)?;
        ensure!(ext != "txt", "Choose an audio format in Studio");
        let engine_name = engine(ui);
        if synth {
            ensure!(
                ui.get_engines().row_count() > 0
                    && !engine_name.is_empty()
                    && !engine_name.starts_with("tts:"),
                "Select a local speech engine in Studio"
            );
        }
        let destination = PathBuf::from(ui.get_output_path().as_str());
        ensure!(
            !destination.as_os_str().is_empty(),
            "Choose an output file in Studio first"
        );
        ensure!(
            destination
                .extension()
                .is_some_and(|value| value.eq_ignore_ascii_case(ext)),
            "Invalid output extension"
        );
        self.check_output(ui, &destination)?;
        ensure!(!destination.try_exists()?, "Choose a new filename");
        let cuda = ui.get_cuda() && matches!(engine_name.as_str(), "vieneu" | OMNI_LOCAL);
        let roles = if synth {
            roles(&ui.get_casting())?
        } else {
            Default::default()
        };
        Ok(Render {
            book,
            chapter: self.chapter,
            edition,
            scope: if volume_id == 0 { 2 } else { 1 },
            format,
            stereo: ui.get_stereo(),
            markup: ui.get_markup(),
            reuse: !synth,
            preview: false,
            preview_row: None,
            engine: engine_name,
            cuda,
            voice: ui.get_voice_id().trim().into(),
            pause_ms: ui.get_pause_index().clamp(0, 4) as u32 * 250,
            cover: ui.get_use_cover(),
            roles,
            destination,
        })
    }
    fn mcp_summary(&self, ui: &Studio, render: &Render, phase: &str) -> String {
        let action = if phase == "merge_export" {
            tr(ui, "Ghép MP3 chương có sẵn", "Merge existing chapter MP3s")
        } else {
            tr(ui, "Tạo audio cục bộ", "Local audio synthesis")
        };
        let scope = match render.scope {
            0 => tr(ui, "Chương hiện tại", "This chapter"),
            1 => tr(ui, "Tập hiện tại", "This volume"),
            _ => tr(ui, "Tất cả chương đã chọn", "All included chapters"),
        };
        let edition = render
            .book
            .languages
            .get(render.edition)
            .map_or("", |value| language_name(value));
        format!(
            "{} · {action} · {} · {edition} · {scope} · {} · {}. {}",
            tr(ui, "Yêu cầu MCP", "MCP request"),
            render.book.title,
            extension(render.format).unwrap_or("audio"),
            render.destination.display(),
            tr(
                ui,
                "Chỉ chạy trên máy. Không gọi AI hoặc API trả phí. Duyệt một lần để bắt đầu.",
                "Local only. No AI or paid API calls. Approve once to start."
            )
        )
    }
    fn start_mcp_approved(&mut self, ui: &Studio, pending: &mut PendingMcp) -> Result<Value> {
        let render = self.prepare_mcp_run(ui, pending)?;
        ensure!(
            pending.render.take().as_ref() == Some(&render),
            "Audio settings changed"
        );
        ensure!(
            std::time::Instant::now() <= pending.expires,
            "Confirmation expired"
        );
        let production_id = format!(
            "{:x}",
            Sha256::digest(format!(
                "native-mcp\0{}\0{}\0{}\0{}",
                pending.project_index + 1,
                pending.book_run,
                pending.edition,
                pending.phase
            ))
        )[..16]
            .to_owned();
        let job_id = self.start_job(
            ui,
            true,
            Some((pending.phase.as_str(), production_id.as_str())),
            move |ctx| render.run(ctx),
        );
        Ok(json!({
            "job_id": job_id,
            "production_id": production_id,
            "status": "started",
            "phase": pending.phase,
        }))
    }
}
