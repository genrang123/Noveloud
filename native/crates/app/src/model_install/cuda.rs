//! Optional OmniVoice accelerator. Both environments use the same model and presets.
use super::*;
use reader_runtime::HardwareCapabilities;
use std::sync::LazyLock;

const ID: EngineId = EngineId::Omnivoice;
const PATCH: &str = include_str!("../../tts/omnivoice-cu128.toml");
static LOCK: LazyLock<String> = LazyLock::new(|| {
    let cpu = include_str!("../../tts/pylock.omnivoice.toml");
    // Reuse all other pinned versions and hashes, including OmniVoice itself.
    let mut out = cpu
        .split("[[packages]]")
        .filter(|block| {
            !matches!(
                block.trim_start().lines().next(),
                Some("name = \"torch\"" | "name = \"torchaudio\"")
            )
        })
        .collect::<Vec<_>>()
        .join("[[packages]]");
    out.push('\n');
    out.push_str(PATCH);
    out
});
static STAMP: LazyLock<String> = LazyLock::new(|| runtime_stamp(LOCK.as_bytes()));

pub(super) fn hardware() -> &'static HardwareCapabilities {
    static CAPS: LazyLock<HardwareCapabilities> =
        LazyLock::new(reader_runtime::detect_system_hardware);
    &CAPS
}

fn compatible(caps: &HardwareCapabilities) -> bool {
    // The worker uses cuda:0. Check that card, not the largest card on the machine.
    let Some(gpu) = caps.gpus.first() else {
        return false;
    };
    let version = |v: &str| -> Option<(u32, u32)> {
        let (major, minor) = v.split_once('.')?;
        Some((major.parse().ok()?, minor.split('.').next()?.parse().ok()?))
    };
    caps.cuda_driver_dll_present
        && gpu.vram_total_mb.is_some_and(|n| n >= 4096)
        && version(&gpu.driver_version).is_some_and(|v| v >= (570, 65))
        && gpu
            .compute_capability
            .as_deref()
            .and_then(version)
            .is_some_and(|v| v >= (6, 1))
}
pub(crate) fn supported() -> bool {
    compatible(hardware())
}
pub(super) fn directory(root: &Path) -> PathBuf {
    root.join("env-omnivoice-cuda")
}
fn check(env: PathBuf) -> EnvInspection {
    inspect_environment(
        &ManifestBundle::builtin(),
        env,
        ID,
        DeviceKind::Cuda,
        LOCK.as_bytes(),
    )
}
pub(crate) fn installed(root: &Path) -> bool {
    check(directory(root)).healthy
}

fn config_at(root: &Path, env: &Path) -> Result<WorkerConfig> {
    let mut cfg = super::ready(root, ID)?;
    cfg.python = env.join("Scripts/python.exe");
    cfg.worker_script = env.join("tts_worker.py");
    cfg.device = reader_speech::Device::Cuda;
    cfg.normalized_and_validated()
}
pub(super) fn ready(root: &Path) -> Result<WorkerConfig> {
    ensure!(
        supported() && installed(root),
        "OmniVoice GPU · Settings → Audio → NVIDIA CUDA"
    );
    config_at(root, &directory(root))
}

// No book, user sample or network access is required to exercise inference.
fn verify(mut cfg: WorkerConfig, scratch: &Path, cancel: &AtomicBool) -> Result<()> {
    let voices = scratch.join("test-voices");
    fs::create_dir(&voices)?;
    cfg.voice_dir = Some(voices);
    let mut worker = TtsWorker::spawn(cfg, cancel)?;
    let voice = worker.create_voice(
        reader_speech::CreateVoiceRequest::from_instruct(
            "Test",
            "en",
            "The harbor was quiet and the moon was bright.",
            "female, young adult, british accent",
        ),
        cancel,
    )?;
    let audio = worker.synthesize(
        "en",
        &voice.voice.id,
        "The lantern shone across the water.",
        &scratch.join("check.wav"),
        cancel,
    )?;
    ensure!(audio.wav_info.frame_count > 0, "Empty CUDA audio");
    worker.close()
}

// uv does not provide a byte counter for pip sync. Use the same resumable
// downloader as the model, then let uv re-check the locked hashes locally.
fn wheel_plan() -> Result<(String, Vec<DownloadArtifact>)> {
    #[derive(serde::Deserialize)]
    struct Patch {
        packages: Vec<Package>,
    }
    #[derive(serde::Deserialize)]
    struct Package {
        wheels: [Wheel; 1],
    }
    #[derive(serde::Deserialize)]
    struct Wheel {
        url: String,
        size: u64,
        hashes: Hashes,
    }
    #[derive(serde::Deserialize)]
    struct Hashes {
        sha256: String,
    }

    let mut local = LOCK.clone();
    let mut artifacts = Vec::new();
    for package in toml::from_str::<Patch>(PATCH)?.packages {
        let [wheel] = package.wheels;
        let name = wheel
            .url
            .rsplit('/')
            .next()
            .context("Wheel name")?
            .replace("%2B", "+");
        ensure!(
            name.ends_with(".whl") && !name.contains(['"', '\\']),
            "Invalid wheel"
        );
        let key = format!("url = {:?}", wheel.url);
        ensure!(local.matches(&key).count() == 1, "CUDA lock mismatch");
        // pylock.toml lives in a temporary child of the runtime root.
        local = local.replace(&key, &format!("path = \"../cuda-wheels/{name}\""));
        let artifact = DownloadArtifact {
            rel_path: name,
            url: wheel.url,
            size_bytes: wheel.size,
            sha256: wheel.hashes.sha256,
            archive_format: ArchiveFormat::File,
        };
        artifact.validate(&HostAllowlist::pytorch_wheel())?;
        artifacts.push(artifact);
    }
    Ok((local, artifacts))
}

fn cached_wheel(path: &Path, wheel: &DownloadArtifact, cancel: &AtomicBool) -> Result<bool> {
    paths::check_no_reparse_point(path)?;
    let path = paths::extended_fs_path(path);
    Ok(
        fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == wheel.size_bytes)
            && sha256_file_cancellable(&path, cancel)? == wheel.sha256,
    )
}

pub(super) fn download_wheels(
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Step),
) -> Result<String> {
    let (lock, wheels) = wheel_plan()?;
    let total = wheels.iter().map(|w| w.size_bytes).sum();
    let config = DownloadConfig {
        allowlist: HostAllowlist::pytorch_wheel(),
        timeout: Duration::from_secs(3600),
        ..Default::default()
    };
    let cache = root.join("cuda-wheels");
    paths::ensure_safe_dir(&cache)?;
    let mut done = 0;
    let mut missing = Vec::new();
    for wheel in wheels {
        let path = cache.join(&wheel.rel_path);
        if cached_wheel(&path, &wheel, cancel)? {
            done += wheel.size_bytes;
        } else {
            missing.push((wheel, path));
        }
    }
    if !missing.is_empty() {
        progress(Step::CudaDownload(done, total));
    }
    for (wheel, path) in missing {
        download_artifact_resumable(
            &wheel,
            &path,
            &root.join(".dl-cache"),
            (done, total),
            &config,
            Some(&mut |ev| progress(Step::CudaDownload(ev.downloaded_bytes, total))),
            cancel,
        )
        .map_err(classify_runtime_error)?;
        done += wheel.size_bytes;
    }
    Ok(lock)
}

pub(super) fn install(
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Step),
) -> Result<()> {
    ensure!(supported(), "CUDA");
    let env = directory(root);
    let state = check(env.clone());
    ensure!(!state.unsafe_path, "Unsafe CUDA runtime path");
    if state.healthy {
        return Ok(());
    }
    #[cfg(windows)]
    if state.exists {
        check_worker_sharing(&env)?;
    }
    if !state.needs_rebuild() {
        let scratch = tempfile::tempdir_in(root)?;
        progress(Step::CudaTest);
        sync_workers(&env, &STAMP, cancel)?;
        verify(config_at(root, &env)?, scratch.path(), cancel).context("CUDA")?;
        publish_ready(&env, ID, DeviceKind::Cuda, cancel)?;
        ensure!(installed(root), "CUDA");
        return Ok(());
    }
    // Include room for the wheel cache and the new environment during a repair.
    reader_runtime::ensure_sufficient_disk_space(
        root,
        12_000_000_000,
        reader_runtime::DEFAULT_DISK_SAFETY_MARGIN_BYTES,
        &reader_runtime::SystemHardwareProbe,
    )
    .map_err(classify_runtime_error)?;
    let stage = stage_environment(root, Packages::OmniCuda, cancel, progress)?;
    let dir = stage.path().join("env");
    progress(Step::CudaTest);
    let cfg = config_at(root, &dir)?;
    verify(cfg, stage.path(), cancel).context("CUDA")?;
    ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
    write_file(&dir.join(".native-ready"), STAMP.as_bytes())?;
    publish_ready(&dir, ID, DeviceKind::Cuda, cancel)?;
    ensure!(check(dir.clone()).healthy, "CUDA");
    paths::atomic_publish_dir_swap(&dir, &env)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuda_lock_replaces_only_torch_and_audio() {
        let cpu = include_str!("../../tts/pylock.omnivoice.toml");
        assert_eq!(
            LOCK.matches("[[packages]]").count(),
            cpu.matches("[[packages]]").count()
        );
        assert_eq!(
            LOCK.matches("https://download-r2.pytorch.org/whl/cu128/")
                .count(),
            2
        );
        assert!(!LOCK.contains("torch-2.8.0-cp312"));
        assert!(!LOCK.contains("torchaudio-2.8.0-cp312"));
        assert_ne!(*STAMP, stamp(ID));
        let (local, artifacts) = wheel_plan().unwrap();
        assert_eq!(
            artifacts.iter().map(|a| a.size_bytes).sum::<u64>(),
            3_466_057_854
        );
        assert_eq!(artifacts.len(), 2);
        assert!(!local.contains("download-r2.pytorch.org"));
        for art in artifacts {
            assert!(local.contains(&format!("path = \"../cuda-wheels/{}\"", art.rel_path)));
            assert!(local.contains(&art.sha256));
            assert!(
                HostAllowlist::official()
                    .validate_url(&art.url, false)
                    .is_err()
            );
        }
    }
    #[test]
    fn wheel_cache_checks_length_and_digest_before_reuse() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let mut wheel = wheel_plan()?.1.remove(0);
        let path = tmp.path().join(&wheel.rel_path);
        wheel.size_bytes = 4;
        wheel.sha256 = format!("{:x}", Sha256::digest(b"data"));
        assert!(!cached_wheel(&path, &wheel, &cancel)?);
        for bytes in [b"bad".as_slice(), b"fake", b"data"] {
            fs::write(&path, bytes)?;
            assert_eq!(cached_wheel(&path, &wheel, &cancel)?, bytes == b"data");
        }
        Ok(())
    }

    #[test]
    fn auto_requires_supported_driver_card_and_memory() {
        let mut caps = reader_runtime::StaticHardwareProbe::with_cuda_gpu(0, 16311).hardware;
        assert!(!compatible(&caps));
        caps.gpus[0].driver_version = "621.47".into();
        caps.gpus[0].compute_capability = Some("12.0".into());
        assert!(compatible(&caps));
        caps.gpus[0].compute_capability = Some("5.2".into());
        assert!(!compatible(&caps));
        caps.gpus[0].compute_capability = Some("8.6".into());
        caps.gpus[0].vram_total_mb = Some(2048);
        assert!(!compatible(&caps));
        caps.gpus.clear();
        assert!(!compatible(&caps));
    }
    fn seed_cuda(root: &Path) -> Result<PathBuf> {
        let env = directory(root);
        let sp = env.join("Lib/site-packages");
        fs::create_dir_all(env.join("Scripts"))?;
        fs::write(env.join("Scripts/python.exe"), b"test")?;
        for pkg in &ManifestBundle::builtin()
            .engine(ID)?
            .plan(DeviceKind::Cpu)?
            .runtime
            .required_packages_fs
        {
            fs::create_dir_all(sp.join(pkg.replace('-', "_")))?;
        }
        for (name, data) in WORKER {
            fs::write(env.join(name), data)?;
        }
        fs::write(env.join(".native-ready"), STAMP.as_bytes())?;
        let marker = env.join(paths::ready_marker_name());
        fs::write(marker, br#"{"engine":"omnivoice","device":"cuda"}"#)?;
        fs::create_dir_all(sp.join("torch/lib"))?;
        fs::write(sp.join("torch/lib/c10_cuda.dll"), b"test")?;
        fs::write(sp.join("torch/lib/torch_cuda.dll"), b"test")?;
        Ok(env)
    }

    #[test]
    fn legacy_cuda_worker_upgrade_is_local_and_recoverable() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let env = seed_cuda(root)?;
        let cancel = AtomicBool::new(false);
        let legacy = |lock: &[u8]| -> Result<String> {
            let mut hash = Sha256::new();
            hash.update(PYTHON);
            hash.update(lock);
            for (name, _) in WORKER {
                hash.update(fs::read(env.join(name))?);
            }
            Ok(format!("{:x}", hash.finalize()))
        };
        let proof = env.join(".native-ready");
        fs::write(&proof, legacy(LOCK.as_bytes())?)?;
        assert!(installed(root));
        fs::write(env.join("tts_worker.py"), b"old worker")?;
        fs::write(&proof, legacy(b"different lock")?)?;
        assert!(check(env.clone()).needs_rebuild());
        fs::write(&proof, legacy(LOCK.as_bytes())?)?;
        assert!(!installed(root));
        assert!(!check(env.clone()).needs_rebuild());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            let marker = env.join(paths::ready_marker_name());
            let original = fs::read(&marker)?;
            let _reader = fs::File::options()
                .read(true)
                .share_mode(1)
                .open(env.join("tts_worker.py"))?;
            assert!(sync_workers(&env, &STAMP, &cancel).is_err());
            assert_eq!(fs::read(&marker)?, original);
            assert_eq!(fs::read_to_string(&proof)?, legacy(LOCK.as_bytes())?);
            assert!(!installed(root));
        }
        sync_workers(&env, &STAMP, &cancel)?;
        assert_eq!(fs::read(env.join("tts_worker.py"))?, WORKER[0].1);
        assert!(!installed(root));
        assert!(!check(env.clone()).needs_rebuild());
        publish_ready(&env, ID, DeviceKind::Cuda, &cancel)?;
        assert!(installed(root));
        assert_eq!(fs::read_to_string(proof)?, *STAMP);
        assert_eq!(
            fs::read(env.join("Lib/site-packages/torch/lib/torch_cuda.dll"))?,
            b"test"
        );
        Ok(())
    }

    #[test]
    fn cuda_readiness_rejects_cpu_marker_missing_libraries_and_interruption() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let env = seed_cuda(root)?;
        let sp = env.join("Lib/site-packages");
        let marker = env.join(paths::ready_marker_name());
        fs::write(&marker, br#"{"engine":"omnivoice","device":"cpu"}"#)?;
        assert!(!installed(root));
        fs::write(&marker, br#"{"engine":"omnivoice","device":"cuda"}"#)?;
        assert!(installed(root));
        let partial = env.join(paths::incomplete_marker_name());
        fs::write(&partial, b"interrupted")?;
        assert!(!installed(root));
        fs::remove_file(partial)?;
        fs::remove_file(sp.join("torch/lib/torch_cuda.dll"))?;
        assert!(!installed(root));
        assert!(check(env).needs_rebuild());
        assert!(!environment(root, ID).exists());
        Ok(())
    }

    #[test]
    #[ignore = "Opt-in: download pinned CUDA wheels into a temporary dev environment"]
    fn cuda_transfer_and_offline_worker() -> Result<()> {
        ensure!(crate::DEV_DATA.is_some() && supported(), "dev only");
        let root = super::super::root()?;
        let cancel = AtomicBool::new(false);
        let mut samples = 0;
        let mut last = 0;
        let mut last_report = 0;
        let stage = stage_environment(&root, Packages::OmniCuda, &cancel, &mut |step| {
            if let Step::CudaDownload(done, total) = step {
                assert!(done <= total && total == 3_466_057_854);
                samples += 1;
                last = done;
                if done >= last_report + total / 10 || done == total {
                    eprintln!("{step}");
                    last_report = done;
                }
            }
        })?;
        if samples > 0 {
            assert_eq!(last, 3_466_057_854);
        }
        download_wheels(&root, &cancel, &mut |_| panic!("cache should be warm"))?;
        let cfg = config_at(&root, &stage.path().join("env"))?;
        verify(cfg, stage.path(), &cancel)?;
        eprintln!("CUDA verified with {samples} progress events");
        Ok(())
    }

    #[test]
    #[ignore = "Opt-in: installs pinned CUDA packages alongside an existing dev CPU install"]
    fn managed_cuda_upgrade_and_reuse() -> Result<()> {
        let data = crate::workspace_dir()?;
        ensure!(
            crate::DEV_DATA.is_some()
                && data
                    .parent()
                    .is_some_and(|d| d.join(".noveloud-dev").is_file()),
            "dev only"
        );
        let root = super::super::root()?;
        ensure!(
            root == crate::data_location::managed(&data) && supported(),
            "Requires managed CUDA-capable dev machine"
        );
        let cpu = super::super::ready(&root, ID)?;
        let cpu_stamp = fs::metadata(&cpu.python)?.modified()?;
        let model = cpu.model_path.join("model.safetensors");
        let modified = fs::metadata(&model)?.modified()?;
        let cancel = AtomicBool::new(false);
        let before = check(directory(&root));
        for fresh in [!before.healthy, false] {
            let mut stages = Vec::new();
            let report = super::super::install(&root, &[ID], &cancel, |_, s| {
                eprintln!("{s}");
                stages.push(s);
            })?;
            let (_, status) = report.into_iter().next().context("No result")?;
            status?;
            assert_eq!(stages.contains(&Step::CudaTest), fresh);
            assert_eq!(
                stages.contains(&Step::CudaPackages),
                fresh && before.needs_rebuild()
            );
            assert!(
                !stages
                    .iter()
                    .any(|s| matches!(s, Step::Download(..) | Step::Repair | Step::Worker))
            );
            assert_eq!(stages.last(), Some(&Step::Ready));
        }
        let gpu = super::super::config("omnivoice", true)?;
        assert_eq!(gpu.device, reader_speech::Device::Cuda);
        assert_eq!(gpu.voice_dir, cpu.voice_dir);
        assert_eq!(gpu.model_path, cpu.model_path);
        assert_ne!(gpu.python, cpu.python);
        assert_eq!(fs::metadata(&model)?.modified()?, modified);
        assert_eq!(fs::metadata(&cpu.python)?.modified()?, cpu_stamp);
        assert!(super::super::choose_cuda("omnivoice", 0));
        assert!(!super::super::choose_cuda("omnivoice", 2));
        assert_eq!(super::super::config("omnivoice", false)?.python, cpu.python);
        Ok(())
    }
}
