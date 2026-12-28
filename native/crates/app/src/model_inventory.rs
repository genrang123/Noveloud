//! Read-only runtime inventory shared by the installer and Studio. No downloads or worker launches.
use anyhow::{Result, ensure};
use reader_runtime::{
    DescribeQuery, DeviceKind, DownloadArtifact, EngineId, HfRepoManifest, InstallStatus,
    ManifestBundle, SystemHardwareProbe, describe_install, discover_profile_in_root,
    hardware::inspect_site_packages_fs, paths, sha256_file_cancellable, verify_installation,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const UV_HASH: &str = "45c687af6312f73abf226c5ac9f5cb982511106ffd129e1116126db670feb607";
pub(super) const PYTHON: &str = "3.12.16";
pub(crate) const WORKER: [(&str, &[u8]); 4] = [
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
pub(super) fn wheels(id: EngineId) -> &'static [u8] {
    match id {
        EngineId::Vieneu => include_bytes!("../tts/pylock.vieneu.toml"),
        EngineId::Kokoro => include_bytes!("../tts/pylock.kokoro.toml"),
        EngineId::Omnivoice => include_bytes!("../tts/pylock.omnivoice.toml"),
        EngineId::Espeak => include_bytes!("../tts/pylock.espeak.toml"),
        EngineId::Supertonic => include_bytes!("../tts/pylock.supertonic.toml"),
    }
}

pub(super) fn verify_private_python(exe: &Path, cancel: &AtomicBool) -> Result<()> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallHealth {
    NotInstalled,
    Ready,
    NeedsRepair,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EnvInspection {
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
pub(crate) struct ModelInspection {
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
pub(crate) struct EngineInspection {
    pub id: EngineId,
    pub health: InstallHealth,
    pub env: EnvInspection,
    pub model: ModelInspection,
}

pub(super) fn environment(root: &Path, id: EngineId) -> PathBuf {
    root.join(format!("env-{id}"))
}
pub(super) fn stamp(id: EngineId) -> String {
    runtime_stamp(wheels(id))
}
pub(super) fn runtime_stamp(lock: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(PYTHON);
    digest.update(lock);
    format!("{:x}", digest.finalize())
}

// Older releases included worker bytes in the environment receipt. Reconstruct it
// with the installed scripts so upgrading a worker never implies a package change.
fn matches_legacy_stamp(env: &Path, lock: &[u8], saved: &str) -> bool {
    let mut digest = Sha256::new();
    digest.update(PYTHON);
    digest.update(lock);
    let mut bundled = digest.clone();
    for (_, data) in WORKER {
        bundled.update(data);
    }
    if saved == format!("{:x}", bundled.finalize()) {
        return true;
    }
    for (name, _) in WORKER {
        let file = env.join(name);
        let path = paths::extended_fs_path(&file);
        if paths::check_no_reparse_point(&file).is_err()
            || !fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
        {
            return false;
        }
        let Ok(data) = fs::read(path) else {
            return false;
        };
        digest.update(data);
    }
    saved == format!("{:x}", digest.finalize())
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
fn check_ready_marker(env: &Path, id: EngineId, device: &str) -> bool {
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
        m.engine.as_deref() == Some(id.as_str()) && m.device.as_deref() == Some(device)
    })
}
pub(super) fn inspect_env(bundle: &ManifestBundle, root: &Path, id: EngineId) -> EnvInspection {
    inspect_environment(
        bundle,
        environment(root, id),
        id,
        DeviceKind::Cpu,
        wheels(id),
    )
}
pub(super) fn inspect_environment(
    bundle: &ManifestBundle,
    env: PathBuf,
    id: EngineId,
    device: DeviceKind,
    lock: &[u8],
) -> EnvInspection {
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
    let ready_marker_ok = check_ready_marker(&env, id, device.as_str());
    let proof = env.join(".native-ready");
    let fs_proof = paths::extended_fs_path(&proof);
    let native_stamp_ok = paths::check_no_reparse_point(&proof).is_ok()
        && fs_proof.is_file()
        && fs::metadata(&fs_proof).is_ok_and(|m| m.len() == 64)
        && fs::read_to_string(&fs_proof).is_ok_and(|text| {
            text == runtime_stamp(lock) || matches_legacy_stamp(&env, lock, &text)
        });
    let worker_scripts_ok = WORKER.iter().all(|(name, bytes)| {
        let file = env.join(name);
        let fs_file = paths::extended_fs_path(&file);
        paths::check_no_reparse_point(&file).is_ok()
            && fs_file.is_file()
            && fs::metadata(&fs_file).is_ok_and(|m| m.len() == bytes.len() as u64)
            && fs::read(&fs_file).is_ok_and(|raw| raw == *bytes)
    });
    let py = env.join("Scripts/python.exe");
    let python_ok =
        paths::ensure_safe_root_ancestors(&py).is_ok() && paths::extended_fs_path(&py).is_file();
    let req_pkgs = required_packages(bundle, id);
    let (packages_ok, missing_packages) = if python_ok {
        let cuda = device == DeviceKind::Cuda;
        let (ok, missing, wrong_backend) = inspect_site_packages_fs(&py, &req_pkgs, cuda, false);
        let dlls_ok = !cuda
            || ["torch_cuda.dll", "c10_cuda.dll"].iter().all(|name| {
                let dll = env.join("Lib/site-packages/torch/lib").join(name);
                paths::ensure_safe_root_ancestors(&dll).is_ok()
                    && fs::metadata(paths::extended_fs_path(&dll))
                        .is_ok_and(|m| m.is_file() && m.len() > 0)
            });
        (ok && !wrong_backend && dlls_ok, missing)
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
// The managed runtime lives in <data>/TTS/v1. Keep its models separate from
// user profiles, including when an older standalone runtime is still in use.
pub(super) fn voice_library(runtime: &Path) -> PathBuf {
    if let Some(root) = runtime.parent().and_then(Path::parent) {
        if runtime == crate::data_location::managed(root) {
            return root.join("voices");
        }
        if runtime == root.join("StoryAudiobookNativeTTS/v1") {
            return root.join(crate::data_location::NAME).join("voices");
        }
    }
    // Standalone model installation fixtures own only their isolated root.
    runtime.join("voices")
}

pub(super) fn inspect_model(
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
    let voices = (id == EngineId::Omnivoice).then(|| voice_library(root));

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
pub(super) fn overall_health(env: &EnvInspection, model: &ModelInspection) -> InstallHealth {
    if env.healthy && model.healthy {
        InstallHealth::Ready
    } else if !env.exists && !model.has_any_assets {
        InstallHealth::NotInstalled
    } else {
        InstallHealth::NeedsRepair
    }
}
pub(crate) fn inspect(root: &Path, id: EngineId, cancel: &AtomicBool) -> Result<EngineInspection> {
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
impl EnvInspection {
    pub fn needs_rebuild(&self) -> bool {
        !(self.healthy || self.exists && self.native_stamp_ok && self.python_ok && self.packages_ok)
    }
}
