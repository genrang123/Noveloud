//! Optional, per-user CPU and CUDA runtimes shared by Setup and Studio. Keep large downloads
//! outside Books, workspace backups, the application directory and the WebApp runtime.
use super::setup_channel::Step;
use anyhow::{Context, Result, bail, ensure};
use reader_runtime::{
    ArchiveFormat, DeviceKind, DownloadArtifact, DownloadConfig, EngineId, HostAllowlist,
    InstallLock, InstallOptions, ManifestBundle, ProgressEvent, ProgressPhase, RuntimeError,
    RuntimeManager, discover_profile_in_root, download_artifact_resumable, paths,
    sha256_file_cancellable,
};
pub(super) mod cuda;
#[path = "model_inventory.rs"]
mod inventory;
pub(crate) use inventory::*;
use reader_speech::{TtsWorker, WorkerConfig};
#[cfg(test)]
#[path = "../../../test-support/long_cpu.rs"]
mod workload;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[cfg(test)]
pub(super) fn test_stamp(id: EngineId) -> String {
    stamp(id)
}
pub fn root() -> Result<PathBuf> {
    let local = dirs::data_local_dir().context("LocalAppData unavailable")?;
    resolve_runtime(&local, super::selected_data()?)
}

fn resolve_runtime(local: &Path, saved: Option<String>) -> Result<PathBuf> {
    let legacy = local.join("StoryAudiobookNativeTTS/v1");
    if saved.is_none() && legacy.try_exists()? {
        paths::ensure_safe_root_ancestors(&legacy)?;
        return Ok(legacy);
    }
    let data = crate::data_location::resolve(local, saved)?;
    let runtime = crate::data_location::managed(&data);
    paths::ensure_safe_root_ancestors(&runtime)?;
    Ok(runtime)
}
fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Invalid runtime path")?)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
fn bootstrap(root: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(Step)) -> Result<PathBuf> {
    let uv = root.join("uv-0.13.15.exe");
    paths::check_no_reparse_point(&uv)?;
    if uv.is_file() && sha256_file_cancellable(&uv, cancel)? == UV_HASH {
        return Ok(uv);
    }
    let artifact = DownloadArtifact {
        rel_path: "uv-0.13.15-py3-none-win_amd64.whl".into(),
        url: concat!(
            "https://files.pythonhosted.org/packages/c6/3b/",
            "0c1e2fe29bb0d87f6ba80b278c70f1d6b773646b548c56e8c99c5e48ac4c/",
            "uv-0.13.15-py3-none-win_amd64.whl"
        )
        .into(),
        size_bytes: 16_156_297,
        sha256: "6183584b554ee33119f58fde4fb7b30bbabc31515a8b4f6bcc7933dc9810c97b".into(),
        archive_format: ArchiveFormat::File,
    };
    let stage = tempfile::tempdir_in(root)?;
    let archive = stage.path().join(&artifact.rel_path);
    let config = DownloadConfig {
        allowlist: HostAllowlist::python_wheel(),
        ..Default::default()
    };
    download_artifact_resumable(
        &artifact,
        &archive,
        &root.join(".dl-cache"),
        (0, artifact.size_bytes),
        &config,
        Some(&mut |ev| {
            progress(Step::BootstrapDownload(
                ev.downloaded_bytes,
                artifact.size_bytes,
            ))
        }),
        cancel,
    )?;
    progress(Step::Python);
    let mut zip =
        reader_importer::BudgetedZipReader::open(&archive, artifact.size_bytes, 40_000_000)?;
    let content = zip.read("uv-0.13.15.data/scripts/uv.exe", 40_000_000)?;
    ensure!(
        format!("{:x}", Sha256::digest(&content)) == UV_HASH,
        "Invalid uv executable"
    );
    write_file(&uv, &content)?;
    Ok(uv)
}
// uv 0.13.15 creates a minor-version junction even with --no-bin. Inno's
// RedirectionGuard denies traversal of that junction. Only recognize that
// exact diagnostic, then verify the real, patch-specific installation.
fn minor_link_blocked(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    text.contains("Failed to create Python minor version link directory")
        && text.contains("(os error 448)")
}

fn run_uv(root: &Path, uv: &Path, store: &Path, args: &[&str], cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    let mut cmd = Command::new(uv);
    // Never resolve packages from a user's private indexes or inherit a mirror override.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("UV_")
            || name.starts_with("PIP_")
            || name.starts_with("PYTHON")
            || name == "VIRTUAL_ENV"
        {
            cmd.env_remove(key);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    // Keep diagnostics private and bounded. Never pipe verbose pip output or
    // include URLs, paths or arbitrary stderr in the user-visible error.
    let mut diagnostic = if args.starts_with(&["python", "install"]) {
        Some(tempfile::tempfile_in(root)?)
    } else {
        None
    };
    let mut child = cmd
        .current_dir(root)
        .env("UV_PYTHON_INSTALL_DIR", store)
        .env("UV_CACHE_DIR", root.join("cache"))
        .env("UV_HTTP_TIMEOUT", "1800")
        .args(["--no-config", "--no-progress"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(match &diagnostic {
            Some(file) => Stdio::from(file.try_clone()?),
            None => Stdio::null(),
        })
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success()
                && let Some(file) = diagnostic.as_mut()
            {
                file.rewind()?;
                let mut buf = Vec::new();
                file.take(8192).read_to_end(&mut buf)?;
                if status.code() == Some(2) && minor_link_blocked(&buf) {
                    return Ok(()); // The caller must still verify the pinned EXE and DLL.
                }
            }
            ensure!(status.success(), "Python setup failed ({status})");
            return Ok(());
        }
        if cancel.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(3600) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Python setup cancelled or timed out");
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}
pub(super) fn inspect_fast(root: &Path, id: EngineId) -> EngineInspection {
    let bundle = ManifestBundle::builtin();
    let env = inspect_env(&bundle, root, id);
    let model =
        inspect_model(&bundle, root, id, false, &AtomicBool::new(false)).unwrap_or_else(|_| {
            ModelInspection {
                has_any_assets: env.exists,
                ..Default::default()
            }
        });
    let health = overall_health(&env, &model);
    EngineInspection {
        id,
        health,
        env,
        model,
    }
}
pub(super) fn inspect_all(
    root: &Path,
    cancel: &AtomicBool,
    mut notify: impl FnMut(EngineId, &str),
) -> Result<Vec<EngineInspection>> {
    let mut reports = Vec::with_capacity(EngineId::ALL.len());
    for id in EngineId::ALL {
        if cancel.load(Ordering::Acquire) {
            bail!("Cancelled");
        }
        notify(id, "SHA-256");
        reports.push(inspect(root, id, cancel)?);
    }
    Ok(reports)
}
fn configure(root: &Path, id: EngineId) -> Result<WorkerConfig> {
    let bundle = ManifestBundle::builtin();
    let profile = discover_profile_in_root(&bundle, root, id, DeviceKind::Cpu);
    ensure!(!profile.model.is_empty(), "Missing model");
    let env = environment(root, id);
    let mut cfg = WorkerConfig::new(
        id.as_str().parse()?,
        env.join("Scripts/python.exe"),
        env.join("tts_worker.py"),
        &profile.model,
    );
    if !profile.hf_cache.is_empty() {
        cfg.hf_cache = Some(profile.hf_cache.into());
    }
    if id == EngineId::Omnivoice {
        cfg.voice_dir = Some(voice_library(root));
    }
    if id == EngineId::Espeak {
        cfg.kana_python = Some(cfg.python.clone());
    }
    cfg.timeout = Duration::from_secs(300);
    cfg.normalized_and_validated()
}
pub(super) fn ready(root: &Path, id: EngineId) -> Result<WorkerConfig> {
    let report = inspect_fast(root, id);
    ensure!(
        !report.env.unsafe_path && !report.model.unsafe_path,
        "Unsafe runtime path"
    );
    ensure!(report.env.exists, "Not installed");
    ensure!(!report.env.incomplete_marker, "Incomplete runtime");
    ensure!(report.env.native_stamp_ok, "Runtime changed");
    ensure!(report.env.worker_scripts_ok, "Worker changed");
    ensure!(report.env.ready_marker_ok, "Runtime marker invalid");
    ensure!(
        report.env.python_ok && report.env.packages_ok,
        "Python environment incomplete"
    );
    ensure!(report.model.healthy, "Model assets incomplete");
    let cfg = configure(root, id)?;
    paths::ensure_safe_root_ancestors(&cfg.python)?;
    paths::ensure_safe_root_ancestors(&cfg.model_path)?;
    if let Some(hf) = &cfg.hf_cache {
        paths::ensure_safe_root_ancestors(hf)?;
    }
    if let Some(voices) = &cfg.voice_dir {
        paths::ensure_safe_root_ancestors(voices)?;
    }
    Ok(cfg)
}

pub(super) fn choose_cuda(engine: &str, mode: i32) -> bool {
    let engine = super::jobs::canonical_engine(engine);
    if !matches!(engine, "omnivoice" | "vieneu") || mode == 2 {
        return false;
    }
    if mode == 1 {
        return true;
    }
    if engine == super::jobs::OMNI_LOCAL
        && let Ok(path) = root()
        && cuda::directory(&path).exists()
    {
        return cuda::ready(&path).is_ok();
    }
    // Preserve support for explicitly configured standalone engines.
    if super::DEV_DATA.is_some() {
        return false;
    }
    let Ok(id) = engine.parse::<EngineId>() else {
        return false;
    };
    let bundle = ManifestBundle::builtin();
    let Ok(spec) = bundle.engine(id) else {
        return false;
    };
    reader_runtime::recommend_device(spec, cuda::hardware()).recommended == DeviceKind::Cuda
        && external_config(engine).is_ok_and(|cfg| {
            cfg.python.parent().is_some_and(|p| {
                p.join("Lib/site-packages/torch/lib/torch_cuda.dll")
                    .is_file()
                    || p.join("../Lib/site-packages/torch/lib/torch_cuda.dll")
                        .is_file()
            })
        })
}
fn external_config(engine: &str) -> Result<WorkerConfig> {
    ensure!(
        super::DEV_DATA.is_none(),
        "Engine unavailable in the development workspace"
    );
    reader_speech::discover_engine_config_in(&super::jobs::runtime()?, engine.parse()?)
}
pub fn config(engine: &str, cuda: bool) -> Result<WorkerConfig> {
    let engine = super::jobs::canonical_engine(engine);
    if cuda && engine == super::jobs::OMNI_LOCAL {
        let root = root()?;
        if cuda::directory(&root).try_exists()? {
            return cuda::ready(&root);
        }
        return external_config(engine).context("OmniVoice GPU · Settings → Audio → NVIDIA CUDA");
    }
    if !cuda && let Ok(cfg) = root().and_then(|p| ready(&p, engine.parse()?)) {
        return Ok(cfg);
    }
    external_config(engine)
}
pub fn engines() -> Vec<String> {
    let mut engines = if super::DEV_DATA.is_some() {
        Vec::new()
    } else {
        super::jobs::runtime()
            .map(|path| reader_speech::available_engines_in(&path))
            .unwrap_or_default()
    };
    if let Ok(path) = root() {
        for id in EngineId::ALL {
            if !engines.iter().any(|s| s == id.as_str()) && ready(&path, id).is_ok() {
                engines.push(id.to_string());
            }
        }
    }
    engines
}

fn classify_runtime_error(err: RuntimeError) -> anyhow::Error {
    match err {
        RuntimeError::InsufficientDiskSpace { .. } => anyhow::anyhow!("Not enough free space"),
        RuntimeError::ChecksumMismatch { .. } | RuntimeError::SizeMismatch { .. } => {
            anyhow::anyhow!("SHA-256")
        }
        RuntimeError::LockBusy { .. } => anyhow::anyhow!("Lock"),
        RuntimeError::Cancelled => anyhow::anyhow!("Cancelled"),
        RuntimeError::RuntimeProbeFailed { .. } | RuntimeError::WorkerValidationFailed { .. } => {
            anyhow::anyhow!("TTS")
        }
        _ => anyhow::anyhow!("Download or extraction"),
    }
}

enum Packages {
    Cpu(EngineId),
    OmniCuda,
}

fn stage_environment(
    root: &Path,
    packages: Packages,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Step),
) -> Result<tempfile::TempDir> {
    progress(Step::Python);
    let uv = bootstrap(root, cancel, progress).context("Python")?;
    for name in ["cache", "python"] {
        paths::ensure_safe_dir(&root.join(name))?;
    }
    let store = root.join("python");
    let python = store
        .join(format!("cpython-{PYTHON}-windows-x86_64-none"))
        .join("python.exe");
    paths::ensure_safe_root_ancestors(&python).context("Python")?;
    if !python.is_file() {
        run_uv(
            root,
            &uv,
            &store,
            &["python", "install", PYTHON, "--no-bin", "--no-registry"],
            cancel,
        )
        .context("Python")?;
    }
    verify_private_python(&python, cancel).context("SHA-256")?;
    let stage = tempfile::Builder::new().prefix(".env-").tempdir_in(root)?;
    let dir = stage.path().join("env");
    // Even with an absolute --python, uv writes the 3.12 junction into
    // pyvenv.cfg if it recognizes a managed store. Keep discovery empty.
    let empty_store = stage.path().join("empty-store");
    fs::create_dir(&empty_store)?;
    let as_text = |p: &Path| p.to_str().map(str::to_owned).context("Invalid Python path");
    run_uv(
        root,
        &uv,
        &empty_store,
        &[
            "venv",
            "--no-managed-python",
            "--no-python-downloads",
            "--python",
            &as_text(&python)?,
            "--relocatable",
            &as_text(&dir)?,
        ],
        cancel,
    )
    .context("Python")?;
    let lock = stage.path().join("pylock.toml");
    match packages {
        Packages::Cpu(id) => {
            progress(Step::Packages);
            fs::write(&lock, wheels(id))?;
        }
        Packages::OmniCuda => {
            let local = cuda::download_wheels(root, cancel, progress)?;
            progress(Step::CudaPackages);
            fs::write(&lock, local)?;
        }
    }
    run_uv(
        root,
        &uv,
        &empty_store,
        &[
            "pip",
            "sync",
            "--no-index",
            "--no-python-downloads",
            "--only-binary",
            ":all:",
            "--require-hashes",
            "--python",
            &as_text(&dir.join("Scripts/python.exe"))?,
            &as_text(&lock)?,
        ],
        cancel,
    )
    .context("PyPI")?;
    for (name, data) in WORKER {
        fs::write(dir.join(name), data)?;
    }
    Ok(stage)
}

// Inventory treats unreadable receipts and legacy worker bytes as invalid.
// A Windows sharing violation is temporary, so stop before rebuilding packages
// or removing the activation marker. Missing files still follow normal repair.
#[cfg(windows)]
fn check_worker_sharing(env: &Path) -> Result<()> {
    for name in std::iter::once(".native-ready").chain(WORKER.map(|(name, _)| name)) {
        let file = env.join(name);
        paths::check_no_reparse_point(&file)?;
        if let Err(err) = fs::File::open(paths::extended_fs_path(&file))
            && matches!(err.raw_os_error(), Some(32 | 33))
        {
            return Err(err).context("TTS");
        }
    }
    Ok(())
}

fn worker_file_matches(file: &Path, data: &[u8]) -> Result<bool> {
    paths::check_no_reparse_point(file)?;
    let path = paths::extended_fs_path(file);
    let same_size = fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == data.len() as u64);
    Ok(same_size && fs::read(path).is_ok_and(|raw| raw == data))
}

// The package stamp survives a cancelled worker update. Only publish the ready
// marker after the replacement scripts pass the device-specific smoke test.
fn sync_workers(env: &Path, package_stamp: &str, cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
    paths::ensure_safe_root_ancestors(env)?;
    let marker = env.join(paths::ready_marker_name());
    paths::check_no_reparse_point(&marker)?;
    let receipt = (".native-ready", package_stamp.as_bytes());
    let files = std::iter::once(receipt).chain(WORKER);
    if paths::extended_fs_path(&marker).try_exists()? {
        #[cfg(windows)]
        for (name, data) in files.clone() {
            use std::os::windows::fs::OpenOptionsExt;

            // A reader may allow reads but deny replacement. Request DELETE access
            // without deleting anything, and only for files that need updating.
            const DELETE: u32 = 0x0001_0000;
            let file = env.join(name);
            if !worker_file_matches(&file, data)?
                && let Err(err) = fs::File::options()
                    .access_mode(DELETE)
                    .open(paths::extended_fs_path(&file))
                && matches!(err.raw_os_error(), Some(32 | 33))
            {
                return Err(err).context("TTS");
            }
        }
        fs::remove_file(paths::extended_fs_path(&marker))?;
    }
    // Recheck paths and bytes at write time. Migrate legacy receipts first.
    for (name, data) in files {
        let file = env.join(name);
        if !worker_file_matches(&file, data)? {
            write_file(&file, data)?;
        }
    }
    Ok(())
}

fn publish_ready(env: &Path, id: EngineId, device: DeviceKind, cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
    let incomplete = env.join(paths::incomplete_marker_name());
    paths::check_no_reparse_point(&incomplete)?;
    if paths::extended_fs_path(&incomplete).is_file() {
        fs::remove_file(paths::extended_fs_path(&incomplete))?;
    }
    let marker = serde_json::to_vec(&serde_json::json!({"engine":id,"device":device.as_str()}))?;
    write_file(&env.join(paths::ready_marker_name()), &marker)
}

fn install_one(
    root: &Path,
    id: EngineId,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Step),
) -> Result<()> {
    install_one_with(root, id, cancel, progress, &mut |cfg, cancel| {
        let worker = TtsWorker::spawn(cfg, cancel)?;
        worker.close()
    })
}

fn install_one_with(
    root: &Path,
    id: EngineId,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Step),
    verify_worker: &mut dyn FnMut(WorkerConfig, &AtomicBool) -> Result<()>,
) -> Result<()> {
    let inspection = inspect(root, id, cancel)?;
    ensure!(
        !inspection.env.unsafe_path && !inspection.model.unsafe_path,
        "Unsafe path"
    );
    if inspection.health == InstallHealth::Ready {
        return Ok(());
    }

    let env = environment(root, id);
    paths::ensure_safe_root_ancestors(&env)?;
    #[cfg(windows)]
    if inspection.env.exists {
        check_worker_sharing(&env)?;
    }
    let bundle = ManifestBundle::builtin();
    let manager = RuntimeManager::with_system_defaults(&bundle);
    let mut options = InstallOptions::new(root, DeviceKind::Cpu);
    // The environment lives outside the model manager. Verify with the actual
    // embedded worker below before publishing the activation receipt.
    options.model_only = true;
    options.download_config.timeout = Duration::from_secs(1800);
    if id == EngineId::Omnivoice {
        let voices = voice_library(root);
        paths::ensure_safe_dir(&voices)?;
        options.voice_dir = Some(voices);
    }

    let need_model_repair = !inspection.model.healthy;
    if need_model_repair {
        let plan = manager
            .plan_install(id, &options, cancel)
            .map_err(classify_runtime_error)?;
        ensure!(plan.disk_sufficient, "Not enough free space");
    }

    let need_env_rebuild = inspection.env.needs_rebuild();
    let staged_env = if need_env_rebuild {
        Some(stage_environment(
            root,
            Packages::Cpu(id),
            cancel,
            progress,
        )?)
    } else {
        None
    };

    if need_model_repair {
        let mut notify = |event: ProgressEvent| {
            progress(match event.phase {
                ProgressPhase::Downloading => Step::Download(
                    event.downloaded_bytes,
                    event.total_bytes.unwrap_or_default(),
                ),
                ProgressPhase::Extracting => Step::Extract,
                ProgressPhase::Repairing => Step::Repair,
                _ => Step::Verify,
            });
        };
        manager
            .repair(id, &options, Some(&mut notify), cancel)
            .map_err(classify_runtime_error)?;
        if let Some(dir) = inspection.model.active_dir.or_else(|| {
            let model = discover_profile_in_root(&bundle, root, id, DeviceKind::Cpu).model;
            (!model.is_empty()).then(|| PathBuf::from(model))
        }) {
            let incomplete = dir.join(paths::incomplete_marker_name());
            if paths::extended_fs_path(&incomplete).is_file() {
                let _ = fs::remove_file(paths::extended_fs_path(&incomplete));
            }
        }
    }

    if let Some(stage) = staged_env {
        paths::atomic_publish_dir_swap(&stage.path().join("env"), &env)?;
    }

    progress(Step::Worker);
    sync_workers(&env, &stamp(id), cancel)?;
    let cfg = configure(root, id).context("TTS")?;
    verify_worker(cfg, cancel).context("TTS")?;
    publish_ready(&env, id, DeviceKind::Cpu, cancel)
}

pub fn install(
    root: &Path,
    selected: &[EngineId],
    cancel: &AtomicBool,
    notify: impl FnMut(EngineId, Step),
) -> Result<Vec<(EngineId, Result<()>)>> {
    install_selected(
        root,
        selected,
        selected.contains(&EngineId::Omnivoice) && cuda::supported(),
        cancel,
        notify,
    )
}

pub(super) fn install_selected(
    root: &Path,
    selected: &[EngineId],
    add_cuda: bool,
    cancel: &AtomicBool,
    mut notify: impl FnMut(EngineId, Step),
) -> Result<Vec<(EngineId, Result<()>)>> {
    ensure!(!selected.is_empty(), "Select at least one model");
    let _lock = InstallLock::acquire(root, "setup")?;
    // A portable-only installation has no Inno registration. Mark its default
    // workspace when the user explicitly installs a model, never on inspection.
    if let Some(data) = dirs::data_local_dir().map(|d| d.join(crate::data_location::NAME))
        && root == crate::data_location::managed(&data)
        && !crate::data_location::marked(&data)
    {
        let mut file = tempfile::NamedTempFile::new_in(&data)?;
        file.write_all(b"StoryAudiobook Native data v1")?;
        file.persist_noclobber(data.join(".storyaudiobook-data-v1"))?;
    }
    let mut results = Vec::new();
    for &id in selected {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        notify(id, Step::Inspect);
        let status = install_one(root, id, cancel, &mut |msg| notify(id, msg))
            .and_then(|()| ready(root, id).map(|_| ()))
            .and_then(|()| {
                if id == EngineId::Omnivoice && add_cuda {
                    cuda::install(root, cancel, &mut |msg| notify(id, msg))?;
                }
                Ok(())
            });
        if cancel.load(Ordering::Acquire) && status.is_err() {
            break;
        }
        #[cfg(test)]
        eprintln!("{id} result: {status:?}");
        notify(
            id,
            if status.is_ok() {
                Step::Ready
            } else {
                Step::Failed
            },
        );
        results.push((id, status));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn configured_storage_overrides_legacy_without_moving_it() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let local = tmp.path();
        let legacy = local.join("StoryAudiobookNativeTTS/v1");
        let custom = local.join("Dữ liệu mới");
        let saved = || Some(custom.to_string_lossy().into_owned());
        assert_eq!(
            resolve_runtime(local, None)?,
            local.join("StoryAudiobookNative/TTS/v1")
        );
        fs::create_dir_all(legacy.join("models"))?;
        fs::write(legacy.join("models/original"), b"legacy")?;
        assert_eq!(resolve_runtime(local, None)?, legacy);
        assert!(resolve_runtime(local, saved()).is_err());
        fs::create_dir(&custom)?;
        fs::write(
            custom.join(".storyaudiobook-data-v1"),
            b"StoryAudiobook Native data v1",
        )?;
        let root = resolve_runtime(local, saved())?;
        assert_eq!(root, custom.join("TTS/v1"));
        assert_eq!(voice_library(&root), custom.join("voices"));
        assert_eq!(
            voice_library(&legacy),
            local.join("StoryAudiobookNative/voices")
        );
        seed_valid_env(&root, EngineId::Espeak, &["pykakasi"])?;
        seed_valid_espeak_model(&root)?;
        assert!(inspect_fast(&root, EngineId::Espeak).model.healthy);
        assert_eq!(fs::read(legacy.join("models/original"))?, b"legacy");
        Ok(())
    }

    fn seed_valid_env(root: &Path, id: EngineId, packages: &[&str]) -> Result<()> {
        let env = environment(root, id);
        fs::create_dir_all(env.join("Scripts"))?;
        fs::write(env.join("Scripts/python.exe"), b"stub-python")?;
        let sp = env.join("Lib/site-packages");
        for pkg in packages {
            fs::create_dir_all(sp.join(pkg))?;
        }
        for (name, data) in WORKER {
            fs::write(env.join(name), data)?;
        }
        let marker = serde_json::to_vec(&serde_json::json!({"engine": id, "device": "cpu"}))?;
        fs::write(env.join(paths::ready_marker_name()), marker)?;
        fs::write(env.join(".native-ready"), stamp(id).as_bytes())?;
        Ok(())
    }

    fn seed_valid_espeak_model(root: &Path) -> Result<()> {
        let dir = root.join("models/eSpeakNG");
        let data = dir.join("espeak-ng-data");
        fs::create_dir_all(&data)?;
        fs::write(dir.join("espeak-ng.exe"), b"espeak-bin")?;
        for rel in reader_runtime::ESPEAK_REQUIRED_DATA_FILES {
            let file = data.join(rel);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(file, b"data")?;
        }
        let locale = &reader_runtime::ESPEAK_LOCALE_SPECS[0];
        fs::write(data.join(locale.dict_name), b"dict")?;
        let mut lang_path = data;
        for seg in locale.lang_rel {
            lang_path.push(seg);
        }
        if let Some(parent) = lang_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(lang_path, b"lang")?;
        Ok(())
    }

    fn seed_valid_kokoro_model(root: &Path) -> Result<()> {
        let dir = root.join("models/Kokoro");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("model.onnx"), b"kokoro-onnx")?;
        fs::write(dir.join("voices.bin"), b"kokoro-voices")?;
        fs::write(dir.join("tokens.txt"), b"kokoro-tokens")?;
        Ok(())
    }

    #[test]
    fn python_alias_failure_requires_exact_error_and_verified_interpreter() -> Result<()> {
        let msg = b"error: Failed to create Python minor version link directory\n  cause: untrusted mount point (os error 448)";
        assert!(minor_link_blocked(msg));
        assert!(!minor_link_blocked(b"untrusted mount point (os error 448)"));
        assert!(!minor_link_blocked(
            b"error: Failed to create Python minor version link directory (os error 5)"
        ));
        let temp = tempfile::tempdir()?;
        let py = temp.path().join("python.exe");
        let cancel = AtomicBool::new(false);
        assert!(verify_private_python(&py, &cancel).is_err());
        fs::write(&py, b"not the pinned interpreter")?;
        fs::write(temp.path().join("python312.dll"), b"unverified")?;
        assert!(verify_private_python(&py, &cancel).is_err());
        Ok(())
    }

    #[test]
    fn selection_is_explicit_and_installation_is_exclusive() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("runtime");
        let cancel = AtomicBool::new(false);
        for id in EngineId::ALL {
            assert_eq!(inspect_fast(&root, id).health, InstallHealth::NotInstalled);
            assert_eq!(
                inspect(&root, id, &cancel)?.health,
                InstallHealth::NotInstalled
            );
        }
        assert!(!root.exists());
        assert!(install(&root, &[], &cancel, |_, _| unreachable!()).is_err());
        assert!(!root.exists());
        let guard = InstallLock::acquire(&root, "setup")?;
        assert!(install(&root, &EngineId::ALL, &cancel, |_, _| unreachable!()).is_err());
        drop(guard);
        cancel.store(true, Ordering::Release);
        assert!(install(&root, &EngineId::ALL, &cancel, |_, _| unreachable!())?.is_empty());
        assert!(inspect(&root, EngineId::Espeak, &cancel).is_err());
        for id in EngineId::ALL {
            assert!(ready(&root, id).is_err());
        }
        Ok(())
    }

    #[test]
    fn deep_inspection_detects_env_and_model_corruption_offline() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("runtime");
        let cancel = AtomicBool::new(false);

        seed_valid_env(&root, EngineId::Espeak, &["pykakasi"])?;
        seed_valid_espeak_model(&root)?;
        seed_valid_env(&root, EngineId::Kokoro, &["sherpa_onnx", "numpy"])?;
        seed_valid_kokoro_model(&root)?;

        // Partial Supertonic with corrupt JSON and missing files.
        let sup_dir = root.join("models/Supertonic3");
        fs::create_dir_all(&sup_dir)?;
        fs::write(sup_dir.join("config.json"), b"{bad-json")?;

        let all = inspect_all(&root, &cancel, |_, _| {})?;
        assert_eq!(all.len(), EngineId::ALL.len());
        assert!(ready(&root, EngineId::Espeak).is_ok());
        assert!(ready(&root, EngineId::Kokoro).is_ok());

        let espeak = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(espeak.health, InstallHealth::Ready);
        assert!(espeak.env.healthy && espeak.model.healthy && espeak.model.deep_verified);

        let sup = inspect(&root, EngineId::Supertonic, &cancel)?;
        assert_eq!(sup.health, InstallHealth::NeedsRepair);
        assert!(!sup.model.healthy);
        assert!(!sup.model.missing_files.is_empty());
        assert!(!sup.model.invalid_files.is_empty());
        assert!(sup.model.missing_bytes > 0);

        let env = environment(&root, EngineId::Espeak);

        // 1. .incomplete marker
        fs::write(env.join(paths::incomplete_marker_name()), b"1")?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(r.env.incomplete_marker && r.model.healthy);
        assert!(ready(&root, EngineId::Espeak).is_err());
        fs::remove_file(env.join(paths::incomplete_marker_name()))?;

        // 2. Wrong device in .ready.json
        fs::write(
            env.join(paths::ready_marker_name()),
            br#"{"engine":"espeak","device":"cuda"}"#,
        )?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(!r.env.ready_marker_ok);
        assert!(ready(&root, EngineId::Espeak).is_err());
        fs::write(
            env.join(paths::ready_marker_name()),
            br#"{"engine":"espeak","device":"cpu"}"#,
        )?;

        // 3. Outdated .native-ready stamp
        fs::write(env.join(".native-ready"), "0".repeat(64).as_bytes())?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(!r.env.native_stamp_ok);
        assert!(ready(&root, EngineId::Espeak).is_err());
        fs::write(
            env.join(".native-ready"),
            stamp(EngineId::Espeak).as_bytes(),
        )?;

        // 4. Tampered worker script
        fs::write(env.join("tts_worker.py"), b"# tampered")?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(!r.env.worker_scripts_ok);
        assert!(ready(&root, EngineId::Espeak).is_err());
        fs::write(env.join("tts_worker.py"), WORKER[0].1)?;

        // 5. Missing Python package (pykakasi)
        fs::remove_dir_all(env.join("Lib/site-packages/pykakasi"))?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(!r.env.packages_ok);
        assert_eq!(r.env.missing_packages, vec!["pykakasi".to_string()]);
        assert!(ready(&root, EngineId::Espeak).is_err());
        fs::create_dir_all(env.join("Lib/site-packages/pykakasi"))?;

        // 6. Missing python.exe
        fs::remove_file(env.join("Scripts/python.exe"))?;
        let r = inspect(&root, EngineId::Espeak, &cancel)?;
        assert_eq!(r.health, InstallHealth::NeedsRepair);
        assert!(!r.env.python_ok);
        assert!(ready(&root, EngineId::Espeak).is_err());

        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn worker_sync_preserves_only_byte_identical_receipts_held_by_a_reader() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let tmp = tempfile::tempdir()?;
        let id = EngineId::Espeak;
        let cancel = AtomicBool::new(false);
        seed_valid_env(tmp.path(), id, &["pykakasi"])?;
        let env = environment(tmp.path(), id);
        let script = env.join("tts_worker.py");
        fs::write(&script, b"# old worker")?;
        let _reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ, no replacement
            .open(env.join(".native-ready"))?;

        // A different receipt of the same length must be written before any script.
        let marker = env.join(paths::ready_marker_name());
        let original = fs::read(&marker)?;
        assert!(sync_workers(&env, &stamp(EngineId::Kokoro), &cancel).is_err());
        assert_eq!(fs::read(&marker)?, original);
        assert_eq!(fs::read(&script)?, b"# old worker");
        sync_workers(&env, &stamp(id), &cancel)?;
        assert_eq!(fs::read(&script)?, WORKER[0].1);
        assert!(!env.join(paths::ready_marker_name()).exists());
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn worker_sync_checks_changed_scripts_before_removing_activation() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let tmp = tempfile::tempdir()?;
        let id = EngineId::Espeak;
        let cancel = AtomicBool::new(false);
        seed_valid_env(tmp.path(), id, &["pykakasi"])?;
        let env = environment(tmp.path(), id);
        let marker = env.join(paths::ready_marker_name());
        let original = fs::read(&marker)?;
        let script = env.join(WORKER[0].0);
        let mut stale = WORKER[0].1.to_vec();
        stale[0] ^= 1; // Same length, different bytes.
        fs::write(&script, &stale)?;
        let reader = fs::File::options().read(true).share_mode(1).open(&script)?;
        let _unchanged = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(env.join(WORKER[1].0))?;

        assert!(sync_workers(&env, &stamp(id), &cancel).is_err());
        assert_eq!(fs::read(&marker)?, original);
        assert_eq!(fs::read(&script)?, stale);
        drop(reader);
        sync_workers(&env, &stamp(id), &cancel)?;
        assert_eq!(fs::read(&script)?, WORKER[0].1);
        assert!(!marker.exists());
        Ok(())
    }

    #[test]
    fn legacy_cpu_worker_upgrade_reuses_packages_and_verifies_before_activation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let id = EngineId::Espeak;
        let cancel = AtomicBool::new(false);
        seed_valid_env(root, id, &["pykakasi"])?;
        seed_valid_espeak_model(root)?;
        let env = environment(root, id);
        fs::write(env.join("tts_worker.py"), b"# old worker")?;
        let mut legacy = Sha256::new();
        legacy.update(PYTHON);
        legacy.update(wheels(id));
        for (name, _) in WORKER {
            legacy.update(fs::read(env.join(name))?);
        }
        let proof = env.join(".native-ready");
        fs::write(&proof, format!("{:x}", legacy.finalize()))?;

        let before = inspect(root, id, &cancel)?;
        assert_eq!(before.health, InstallHealth::NeedsRepair);
        assert!(before.model.healthy && !before.env.needs_rebuild());
        assert!(!before.env.worker_scripts_ok && ready(root, id).is_err());
        #[cfg(windows)]
        for file in [
            &proof,
            &env.join("tts_worker.py"),
            &env.join("espeak_spec.py"),
        ] {
            use std::os::windows::fs::OpenOptionsExt;

            let _reader = fs::File::options().read(true).share_mode(0).open(file)?;
            let result = install_one_with(
                root,
                id,
                &cancel,
                &mut |step| panic!("Locked receipt or script triggered {step:?}"),
                &mut |_, _| panic!("Worker must not run during a sharing violation"),
            );
            assert!(result.is_err());
            assert!(env.join(paths::ready_marker_name()).exists());
        }
        let mut verified = false;
        install_one_with(
            root,
            id,
            &cancel,
            &mut |step| assert_eq!(step, Step::Worker),
            &mut |cfg, _| {
                assert_eq!(fs::read(cfg.worker_script)?, WORKER[0].1);
                assert!(!env.join(paths::ready_marker_name()).exists());
                verified = true;
                Ok(())
            },
        )?;
        assert!(verified && ready(root, id).is_ok());
        assert_eq!(fs::read_to_string(proof)?, stamp(id));
        Ok(())
    }

    #[test]
    fn repair_explicit_selection_safely_keeps_valid_installs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("runtime");
        let cancel = AtomicBool::new(false);

        seed_valid_env(&root, EngineId::Espeak, &["pykakasi"])?;
        seed_valid_espeak_model(&root)?;

        seed_valid_env(&root, EngineId::Kokoro, &["sherpa_onnx", "numpy"])?;
        seed_valid_kokoro_model(&root)?;

        // Break only Kokoro's worker script and markers, keeping model files and valid Espeak intact.
        let kokoro_env = environment(&root, EngineId::Kokoro);
        fs::write(kokoro_env.join("tts_worker.py"), b"corrupt")?;
        fs::write(kokoro_env.join(paths::incomplete_marker_name()), b"1")?;
        fs::remove_file(kokoro_env.join(paths::ready_marker_name()))?;

        // Leave an unselected partial Supertonic directory untouched.
        let sup_dir = root.join("models/Supertonic3");
        fs::create_dir_all(&sup_dir)?;
        fs::write(sup_dir.join("config.json"), b"{bad")?;

        // Healthy Espeak is skipped without calling worker verification or modifying files.
        install_one_with(
            &root,
            EngineId::Espeak,
            &cancel,
            &mut |_| {},
            &mut |_, _| panic!("Valid install must not be rebuilt or re-verified"),
        )?;

        // Failed worker verification during Kokoro repair must not publish a ready marker.
        let err = install_one_with(
            &root,
            EngineId::Kokoro,
            &cancel,
            &mut |_| {},
            &mut |_, _| bail!("worker smoke failed"),
        );
        assert!(err.is_err());
        assert!(ready(&root, EngineId::Kokoro).is_err());

        // Succeeding local repair restores Kokoro env while keeping model payloads untouched.
        let mut verified = 0usize;
        install_one_with(
            &root,
            EngineId::Kokoro,
            &cancel,
            &mut |_| {},
            &mut |cfg, _| {
                assert_eq!(cfg.model_path, root.join("models/Kokoro"));
                verified += 1;
                Ok(())
            },
        )?;
        assert_eq!(verified, 1);
        assert!(ready(&root, EngineId::Kokoro).is_ok());
        assert!(ready(&root, EngineId::Espeak).is_ok());
        assert_eq!(
            fs::read(root.join("models/Kokoro/model.onnx"))?,
            b"kokoro-onnx"
        );
        assert_eq!(fs::read(kokoro_env.join("tts_worker.py"))?, WORKER[0].1);
        assert!(!kokoro_env.join(paths::incomplete_marker_name()).exists());
        assert_eq!(
            inspect(&root, EngineId::Supertonic, &cancel)?.health,
            InstallHealth::NeedsRepair
        );
        assert_eq!(fs::read(sup_dir.join("config.json"))?, b"{bad");

        Ok(())
    }
    // Network smoke is opt-in even in the hardware suite. Never install into a user's runtime.
    #[test]
    #[ignore = "Set NATIVE_TTS_SMOKE to a comma-separated list to download into a temporary directory"]
    fn online_tts_install() -> Result<()> {
        let ids = std::env::var("NATIVE_TTS_SMOKE")
            .context("Online test requires explicit NATIVE_TTS_SMOKE selection")?;
        let selected = ids
            .split(',')
            .map(str::parse)
            .collect::<reader_runtime::Result<Vec<EngineId>>>()?;
        let temp = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let root = temp.path().join("TTS thử");
        // The optional Slint fixture uses this same test executable and an
        // isolated root even when the developer has an installed runtime.
        if std::env::var_os(super::super::setup_channel::SESSION).is_some() {
            super::super::setup_worker::run_in(&root, &selected)?;
        }
        let results = install(&root, &selected, &cancel, |id, msg| {
            eprintln!("{id}: {msg}")
        })?;
        assert_eq!(results.len(), selected.len());
        for (id, status) in results {
            status?;
            let home = fs::read_to_string(environment(&root, id).join("pyvenv.cfg"))?;
            assert!(
                home.lines()
                    .any(|line| line == format!("version_info = {PYTHON}"))
            );
            let cfg = ready(&root, id)?;
            if matches!(id, EngineId::Kokoro | EngineId::Supertonic)
                && std::env::var("READER_LONG_CPU").as_deref() == Ok("1")
            {
                super::workload::measure(cfg)?;
            } else if id != EngineId::Omnivoice {
                let mut w = TtsWorker::spawn(cfg, &cancel)?;
                let (lang, text) = if id == EngineId::Vieneu {
                    ("vi", "Chào bạn, hôm nay trời đẹp quá.")
                } else {
                    ("en", "A light across the water.")
                };
                let audio = w.synthesize(
                    lang,
                    "",
                    text,
                    &temp.path().join(format!("{id}.wav")),
                    &cancel,
                )?;
                assert!(audio.wav_info.frame_count > 0);
                eprintln!("{id} frames: {}", audio.wav_info.frame_count);
            }
            install_one(&root, id, &cancel, &mut |_| panic!("Unexpected reinstall"))?;
        }
        Ok(())
    }
}
