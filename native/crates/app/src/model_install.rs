//! Optional, per-user CPU runtimes shared by Setup and Studio. Keep large downloads
//! outside Books, workspace backups, the application directory and the WebApp runtime.
use super::setup_channel::Step;
use anyhow::{Context, Result, bail, ensure};
use reader_runtime::{
    ArchiveFormat, DescribeQuery, DeviceKind, DownloadArtifact, DownloadConfig, EngineId,
    HfRepoManifest, HostAllowlist, InstallLock, InstallOptions, InstallStatus, ManifestBundle,
    ProgressEvent, ProgressPhase, RuntimeError, RuntimeManager, SystemHardwareProbe,
    describe_install, discover_profile_in_root, download_artifact_resumable,
    hardware::inspect_site_packages_fs, paths, sha256_file_cancellable, verify_installation,
};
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

const UV_HASH: &str = "45c687af6312f73abf226c5ac9f5cb982511106ffd129e1116126db670feb607";
const PYTHON: &str = "3.12.16";
pub(super) const WORKER: [(&str, &[u8]); 4] = [
    (
        "tts_worker.py",
        include_bytes!("../../../worker/tts_worker.py"),
    ),
    (
        "espeak_spec.py",
        include_bytes!("../../../worker/espeak_spec.py"),
    ),
    (
        "supertonic_spec.py",
        include_bytes!("../../../worker/supertonic_spec.py"),
    ),
    (
        "omni_presets.py",
        include_bytes!("../../../worker/omni_presets.py"),
    ),
];
fn wheels(id: EngineId) -> &'static [u8] {
    match id {
        EngineId::Vieneu => include_bytes!("../tts/pylock.vieneu.toml"),
        EngineId::Kokoro => include_bytes!("../tts/pylock.kokoro.toml"),
        EngineId::Omnivoice => include_bytes!("../tts/pylock.omnivoice.toml"),
        EngineId::Espeak => include_bytes!("../tts/pylock.espeak.toml"),
        EngineId::Supertonic => include_bytes!("../tts/pylock.supertonic.toml"),
    }
}

pub fn root() -> Result<PathBuf> {
    let local = dirs::data_local_dir().context("LocalAppData unavailable")?;
    resolve_runtime(&local, crate::data_location::saved()?)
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
fn bootstrap(root: &Path, cancel: &AtomicBool) -> Result<PathBuf> {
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
        None,
        cancel,
    )?;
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

fn verify_private_python(exe: &Path, cancel: &AtomicBool) -> Result<()> {
    // Windows x64 python-build-standalone pinned by the embedded uv release.
    for (file, hash) in [
        (
            exe.to_owned(),
            "5f34c15d636e1fedcc6c8de7e30b9f3a253f1a4d0b4470a509b3896f6900cdb9",
        ),
        (
            exe.with_file_name("python312.dll"),
            "114a74946db1d2351f410e01c3651065c213264cdb08d9eacbfc8362c9960126",
        ),
    ] {
        paths::ensure_safe_root_ancestors(&file)?;
        ensure!(
            sha256_file_cancellable(&file, cancel)? == hash,
            "Private Python hash mismatch"
        );
    }
    Ok(())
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InstallHealth {
    NotInstalled,
    Ready,
    NeedsRepair,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct EnvInspection {
    pub exists: bool,
    pub healthy: bool,
    pub unsafe_path: bool,
    pub incomplete_marker: bool,
    pub ready_marker_ok: bool,
    pub native_stamp_ok: bool,
    pub worker_scripts_ok: bool,
    pub python_ok: bool,
    pub packages_ok: bool,
    pub missing_packages: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ModelInspection {
    pub active_dir: Option<PathBuf>,
    pub has_any_assets: bool,
    pub healthy: bool,
    pub unsafe_path: bool,
    pub deep_verified: bool,
    pub verified_files: usize,
    pub missing_files: Vec<String>,
    pub invalid_files: Vec<String>,
    pub missing_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EngineInspection {
    pub id: EngineId,
    pub health: InstallHealth,
    pub env: EnvInspection,
    pub model: ModelInspection,
}

fn environment(root: &Path, id: EngineId) -> PathBuf {
    root.join(format!("env-{id}"))
}
fn env_python(root: &Path, id: EngineId) -> PathBuf {
    environment(root, id).join("Scripts/python.exe")
}
#[cfg(test)]
pub(super) fn test_stamp(id: EngineId) -> String {
    stamp(id)
}
fn stamp(id: EngineId) -> String {
    let mut digest = Sha256::new();
    digest.update(PYTHON);
    digest.update(wheels(id));
    for (_, data) in WORKER {
        digest.update(data);
    }
    format!("{:x}", digest.finalize())
}
fn required_packages(bundle: &ManifestBundle, id: EngineId) -> Vec<String> {
    let mut pkgs = bundle
        .engine(id)
        .ok()
        .and_then(|spec| spec.plan(DeviceKind::Cpu).ok())
        .map(|plan| plan.runtime.required_packages_fs.clone())
        .unwrap_or_default();
    if id == EngineId::Espeak && !pkgs.iter().any(|p| p == "pykakasi") {
        pkgs.push("pykakasi".into());
    }
    pkgs
}
fn check_ready_marker(env: &Path, id: EngineId) -> bool {
    let marker = env.join(paths::ready_marker_name());
    if paths::check_no_reparse_point(&marker).is_err() {
        return false;
    }
    let fs_marker = paths::extended_fs_path(&marker);
    if !fs_marker.is_file() || !fs::metadata(&fs_marker).is_ok_and(|m| m.len() <= 4096) {
        return false;
    }
    #[derive(serde::Deserialize)]
    struct ReadyMarker {
        engine: Option<String>,
        device: Option<String>,
    }
    let Ok(raw) = fs::read_to_string(&fs_marker) else {
        return false;
    };
    serde_json::from_str::<ReadyMarker>(&raw).is_ok_and(|m| {
        m.engine.as_deref() == Some(id.as_str()) && m.device.as_deref() == Some("cpu")
    })
}
fn inspect_env(bundle: &ManifestBundle, root: &Path, id: EngineId) -> EnvInspection {
    let env = environment(root, id);
    if paths::ensure_safe_root_ancestors(&env).is_err() {
        return EnvInspection {
            exists: true,
            unsafe_path: true,
            ..Default::default()
        };
    }
    let fs_env = paths::extended_fs_path(&env);
    match fs::symlink_metadata(&fs_env) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return EnvInspection::default(),
        Ok(meta) if meta.is_dir() => {}
        _ => {
            return EnvInspection {
                exists: true,
                ..Default::default()
            };
        }
    }

    let incomplete_marker =
        paths::extended_fs_path(&env.join(paths::incomplete_marker_name())).exists();
    let ready_marker_ok = check_ready_marker(&env, id);
    let proof = env.join(".native-ready");
    let fs_proof = paths::extended_fs_path(&proof);
    let native_stamp_ok = paths::check_no_reparse_point(&proof).is_ok()
        && fs_proof.is_file()
        && fs::metadata(&fs_proof).is_ok_and(|m| m.len() == 64)
        && fs::read_to_string(&fs_proof).is_ok_and(|text| text == stamp(id));
    let worker_scripts_ok = WORKER.iter().all(|(name, bytes)| {
        let file = env.join(name);
        let fs_file = paths::extended_fs_path(&file);
        paths::check_no_reparse_point(&file).is_ok()
            && fs_file.is_file()
            && fs::metadata(&fs_file).is_ok_and(|m| m.len() == bytes.len() as u64)
            && fs::read(&fs_file).is_ok_and(|raw| raw == *bytes)
    });
    let py = env_python(root, id);
    let python_ok =
        paths::ensure_safe_root_ancestors(&py).is_ok() && paths::extended_fs_path(&py).is_file();
    let req_pkgs = required_packages(bundle, id);
    let (packages_ok, missing_packages) = if python_ok {
        let (ok, missing, wrong_backend) = inspect_site_packages_fs(&py, &req_pkgs, false, false);
        (ok && !wrong_backend, missing)
    } else {
        (false, req_pkgs)
    };
    let healthy = !incomplete_marker
        && ready_marker_ok
        && native_stamp_ok
        && worker_scripts_ok
        && python_ok
        && packages_ok;

    EnvInspection {
        exists: true,
        healthy,
        unsafe_path: false,
        incomplete_marker,
        ready_marker_ok,
        native_stamp_ok,
        worker_scripts_ok,
        python_ok,
        packages_ok,
        missing_packages,
    }
}
fn hf_snapshot_dir(hf_cache: &Path, repo: &HfRepoManifest) -> Option<PathBuf> {
    let dir_name = repo.cache_dir_name().ok()?;
    let repo_dir = hf_cache.join(dir_name);
    let ref_file = repo_dir.join("refs").join("main");
    if let Ok(rev) = fs::read_to_string(paths::extended_fs_path(&ref_file)) {
        let rev = rev.trim();
        if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            let snap = repo_dir.join("snapshots").join(rev);
            if paths::extended_fs_path(&snap).is_dir() {
                return Some(snap);
            }
        }
    }
    let pinned = repo_dir.join("snapshots").join(&repo.revision);
    if paths::extended_fs_path(&pinned).is_dir() {
        return Some(pinned);
    }
    let snaps = repo_dir.join("snapshots");
    if let Ok(entries) = fs::read_dir(paths::extended_fs_path(&snaps)) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        return dirs.into_iter().next();
    }
    None
}
fn fast_check_artifacts(
    base_dir: &Path,
    artifacts: &[DownloadArtifact],
    prefix: &str,
    verified_files: &mut usize,
    missing_files: &mut Vec<String>,
    invalid_files: &mut Vec<String>,
    missing_bytes: &mut u64,
) {
    let dir_ok = !base_dir.as_os_str().is_empty() && paths::extended_fs_path(base_dir).is_dir();
    for art in artifacts {
        let label = format!("{prefix}{}", art.rel_path);
        if !dir_ok {
            missing_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        let Ok(path) = paths::safe_join_rel(base_dir, &art.rel_path) else {
            invalid_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(paths::extended_fs_path(&path)) else {
            missing_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        };
        if !meta.is_file() {
            missing_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        if meta.len() != art.size_bytes {
            invalid_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        *verified_files += 1;
    }
}
fn inspect_model(
    bundle: &ManifestBundle,
    root: &Path,
    id: EngineId,
    deep: bool,
    cancel: &AtomicBool,
) -> Result<ModelInspection> {
    if paths::ensure_safe_root_ancestors(root).is_err() {
        return Ok(ModelInspection {
            has_any_assets: true,
            unsafe_path: true,
            deep_verified: deep,
            ..Default::default()
        });
    }
    let spec = bundle.engine(id)?;
    let plan = spec.plan(DeviceKind::Cpu)?;
    let profile = discover_profile_in_root(bundle, root, id, DeviceKind::Cpu);
    let active_dir = (!profile.model.is_empty()).then(|| PathBuf::from(&profile.model));
    let active_hf_cache = (!profile.hf_cache.is_empty()).then(|| PathBuf::from(&profile.hf_cache));
    let voices = (id == EngineId::Omnivoice).then(|| root.join("voices"));

    let unsafe_path = active_dir
        .as_deref()
        .is_some_and(|p| paths::ensure_safe_root_ancestors(p).is_err())
        || active_hf_cache
            .as_deref()
            .is_some_and(|p| paths::ensure_safe_root_ancestors(p).is_err())
        || voices
            .as_deref()
            .is_some_and(|p| paths::ensure_safe_root_ancestors(p).is_err());
    if unsafe_path {
        return Ok(ModelInspection {
            active_dir,
            has_any_assets: true,
            unsafe_path: true,
            deep_verified: deep,
            ..Default::default()
        });
    }

    let models_dir = root.join("models");
    let has_any_assets = active_dir.is_some()
        || (!plan.model_subdir.is_empty()
            && paths::extended_fs_path(&models_dir.join(&plan.model_subdir)).exists())
        || plan.hf_repos.iter().any(|repo| {
            repo.cache_dir_name()
                .is_ok_and(|d| paths::extended_fs_path(&models_dir.join(d)).exists())
        });
    let model_incomplete = active_dir.as_deref().is_some_and(|d| {
        paths::extended_fs_path(&d.join(paths::incomplete_marker_name())).exists()
    });

    if deep {
        let vr = verify_installation(
            bundle,
            id,
            DeviceKind::Cpu,
            &profile,
            false,
            &SystemHardwareProbe,
            cancel,
        )?;
        let mut invalid_files = Vec::new();
        invalid_files.extend(vr.size_mismatches);
        invalid_files.extend(vr.hash_mismatches);
        invalid_files.extend(vr.corrupt_configs);
        let mut missing_files = vr.missing_files;
        if model_incomplete {
            missing_files.push(paths::incomplete_marker_name().into());
        }
        let healthy = !model_incomplete && missing_files.is_empty() && invalid_files.is_empty();
        return Ok(ModelInspection {
            active_dir,
            has_any_assets,
            healthy,
            unsafe_path: false,
            deep_verified: true,
            verified_files: vr.verified_files.len(),
            missing_files,
            invalid_files,
            missing_bytes: vr.missing_bytes,
        });
    }

    let desc = describe_install(
        bundle,
        id.as_str(),
        DescribeQuery {
            profile: Some(&profile),
            device_override: Some("cpu"),
            voice_dir: None,
            target_language: None,
            probe_runtime: false,
        },
        &SystemHardwareProbe,
    );
    let desc_model_ok = matches!(
        desc.status,
        InstallStatus::Ready | InstallStatus::MissingRuntime
    );
    let mut verified_files = 0usize;
    let mut missing_files = Vec::new();
    let mut invalid_files = Vec::new();
    let mut missing_bytes = 0u64;

    if !plan.hf_repos.is_empty() {
        let model_dir = Path::new(profile.model.trim());
        if let Some(main_repo) = plan.hf_repos.first() {
            fast_check_artifacts(
                model_dir,
                &main_repo.files,
                "",
                &mut verified_files,
                &mut missing_files,
                &mut invalid_files,
                &mut missing_bytes,
            );
        }
        if let Some(moss_repo) = plan.hf_repos.get(1) {
            let prefix = format!("{}/", moss_repo.repo_id);
            if let Some(snap) = active_hf_cache
                .as_deref()
                .and_then(|cache| hf_snapshot_dir(cache, moss_repo))
            {
                fast_check_artifacts(
                    &snap,
                    &moss_repo.files,
                    &prefix,
                    &mut verified_files,
                    &mut missing_files,
                    &mut invalid_files,
                    &mut missing_bytes,
                );
            } else {
                for art in &moss_repo.files {
                    missing_files.push(format!("{prefix}{}", art.rel_path));
                    missing_bytes = missing_bytes.saturating_add(art.size_bytes);
                }
            }
        }
    } else if !plan.direct_files.is_empty() {
        fast_check_artifacts(
            Path::new(profile.model.trim()),
            &plan.direct_files,
            "",
            &mut verified_files,
            &mut missing_files,
            &mut invalid_files,
            &mut missing_bytes,
        );
    } else if desc_model_ok {
        verified_files = 1;
    } else {
        missing_files = desc.missing_parts;
        missing_bytes = desc
            .estimated_bytes
            .unwrap_or_else(|| plan.estimated_bytes());
    }

    if model_incomplete {
        missing_files.push(paths::incomplete_marker_name().into());
    }
    let healthy =
        !model_incomplete && desc_model_ok && missing_files.is_empty() && invalid_files.is_empty();

    Ok(ModelInspection {
        active_dir,
        has_any_assets,
        healthy,
        unsafe_path: false,
        deep_verified: false,
        verified_files,
        missing_files,
        invalid_files,
        missing_bytes: if healthy { 0 } else { missing_bytes },
    })
}
fn overall_health(env: &EnvInspection, model: &ModelInspection) -> InstallHealth {
    if env.healthy && model.healthy {
        InstallHealth::Ready
    } else if !env.exists && !model.has_any_assets {
        InstallHealth::NotInstalled
    } else {
        InstallHealth::NeedsRepair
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
pub(super) fn inspect(root: &Path, id: EngineId, cancel: &AtomicBool) -> Result<EngineInspection> {
    ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
    let bundle = ManifestBundle::builtin();
    let env = inspect_env(&bundle, root, id);
    let model = inspect_model(&bundle, root, id, true, cancel)?;
    let health = overall_health(&env, &model);
    Ok(EngineInspection {
        id,
        health,
        env,
        model,
    })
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
        env_python(root, id),
        env.join("tts_worker.py"),
        &profile.model,
    );
    if !profile.hf_cache.is_empty() {
        cfg.hf_cache = Some(profile.hf_cache.into());
    }
    if id == EngineId::Omnivoice {
        cfg.voice_dir = Some(root.join("voices"));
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

pub fn config(engine: &str, cuda: bool) -> Result<WorkerConfig> {
    if !cuda && let Ok(cfg) = root().and_then(|p| ready(&p, engine.parse()?)) {
        return Ok(cfg);
    }
    reader_speech::discover_engine_config_in(&super::jobs::runtime()?, engine.parse()?)
}
pub fn engines() -> Vec<String> {
    let mut engines = super::jobs::runtime()
        .map(|path| reader_speech::available_engines_in(&path))
        .unwrap_or_default();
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
    let bundle = ManifestBundle::builtin();
    let manager = RuntimeManager::with_system_defaults(&bundle);
    let mut options = InstallOptions::new(root, DeviceKind::Cpu);
    // The environment lives outside the model manager. Verify with the actual
    // embedded worker below before publishing the activation receipt.
    options.model_only = true;
    options.download_config.timeout = Duration::from_secs(1800);
    if id == EngineId::Omnivoice {
        let voices = root.join("voices");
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

    let need_env_rebuild = !inspection.env.healthy
        && !(inspection.env.exists
            && inspection.env.native_stamp_ok
            && inspection.env.python_ok
            && inspection.env.packages_ok);

    let staged_env = if need_env_rebuild {
        progress(Step::Python);
        let uv = bootstrap(root, cancel).context("Python")?;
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
        progress(Step::Packages);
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
        fs::write(&lock, wheels(id))?;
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
        Some(stage)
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
    } else if !inspection.env.healthy {
        let ready_file = env.join(paths::ready_marker_name());
        if paths::extended_fs_path(&ready_file).is_file() {
            let _ = fs::remove_file(paths::extended_fs_path(&ready_file));
        }
        for (name, data) in WORKER {
            let file = env.join(name);
            let same = paths::check_no_reparse_point(&file).is_ok()
                && paths::extended_fs_path(&file).is_file()
                && fs::read(paths::extended_fs_path(&file)).is_ok_and(|raw| raw == *data);
            if !same {
                write_file(&file, data)?;
            }
        }
    }

    progress(Step::Worker);
    let ready_file = env.join(paths::ready_marker_name());
    if paths::extended_fs_path(&ready_file).is_file() {
        let _ = fs::remove_file(paths::extended_fs_path(&ready_file));
    }
    let cfg = configure(root, id).context("TTS")?;
    verify_worker(cfg, cancel).context("TTS")?;
    let incomplete = env.join(paths::incomplete_marker_name());
    if paths::extended_fs_path(&incomplete).is_file() {
        let _ = fs::remove_file(paths::extended_fs_path(&incomplete));
    }
    let marker = serde_json::to_vec(&serde_json::json!({"engine":id,"device":"cpu"}))?;
    write_file(&ready_file, &marker)?;
    write_file(&env.join(".native-ready"), stamp(id).as_bytes())?;
    Ok(())
}

pub fn install(
    root: &Path,
    selected: &[EngineId],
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
            .and_then(|()| ready(root, id).map(|_| ()));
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
