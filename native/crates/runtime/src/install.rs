//! Safe M6 installer, planner, and repair orchestrator under a user-local runtime root.

use crate::archive::{MsiExtractor, WindowsMsiExtractor, safe_extract_archive};
use crate::download::{
    DownloadConfig, ProgressCallback, ProgressEvent, ProgressPhase, artifact_matches_disk,
    download_artifact_resumable,
};
use crate::error::{Result, RuntimeError};
use crate::hardware::{
    DEFAULT_DISK_SAFETY_MARGIN_BYTES, DeviceRecommendation, HardwareProbe, SystemHardwareProbe,
    ensure_sufficient_disk_space, recommend_device,
};
use crate::inspect::{RuntimeProfile, VerificationReport, inspect_runtime_fs, verify_installation};
use crate::manifest::{
    DeviceKind, DownloadArtifact, EngineDevicePlan, EngineId, ManifestBundle, ProvenanceNotice,
};
use crate::paths::{
    InstallLock, StagingDir, atomic_publish_dir_swap, atomic_publish_file, check_no_reparse_point,
    cleanup_stale_staging, ensure_safe_dir, ensure_safe_root_ancestors, existing_venv_python,
    extended_fs_path, incomplete_marker_name, ready_marker_name, safe_join_rel,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const DL_CACHE_DIR: &str = ".dl-cache";
const MODEL_READY_RECEIPT: &str = ".model-ready.json";

/// Offline model/runtime validation hook called on staged artifacts before atomic publish.
pub trait WorkerValidator: Send + Sync {
    fn validate_bundle(
        &self,
        engine: EngineId,
        device: DeviceKind,
        python: Option<&Path>,
        model_path: &Path,
        hf_cache: Option<&Path>,
        voice_dir: Option<&Path>,
    ) -> Result<()>;
}

/// Default structural validator that performs no subprocess execution.
#[derive(Debug, Default, Clone, Copy)]
pub struct StructuralValidator;

impl WorkerValidator for StructuralValidator {
    fn validate_bundle(
        &self,
        _engine: EngineId,
        _device: DeviceKind,
        _python: Option<&Path>,
        model_path: &Path,
        _hf_cache: Option<&Path>,
        _voice_dir: Option<&Path>,
    ) -> Result<()> {
        if !extended_fs_path(model_path).is_dir() {
            return Err(RuntimeError::WorkerValidationFailed {
                engine: "runtime".into(),
                reason: format!(
                    "Staged model directory does not exist: {}",
                    model_path.display()
                ),
            });
        }
        Ok(())
    }
}

/// Options controlling planning, installation, and repair.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub runtime_root: PathBuf,
    pub device: DeviceKind,
    pub existing: RuntimeProfile,
    pub voice_dir: Option<PathBuf>,
    pub model_only: bool,
    pub download_config: DownloadConfig,
}

impl InstallOptions {
    pub fn new(runtime_root: impl Into<PathBuf>, device: DeviceKind) -> Self {
        Self {
            runtime_root: runtime_root.into(),
            device,
            existing: RuntimeProfile::default(),
            voice_dir: None,
            model_only: false,
            download_config: DownloadConfig::default(),
        }
    }
}

/// Dry-run plan produced prior to downloading or writing model payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallPlanSummary {
    pub engine: EngineId,
    pub device: DeviceKind,
    pub supported: bool,
    pub runtime_root: PathBuf,
    pub target_model_dir: PathBuf,
    pub target_hf_cache: Option<PathBuf>,
    pub artifacts_total: usize,
    pub artifacts_already_verified: usize,
    pub artifacts_to_download: usize,
    pub download_bytes_needed: u64,
    pub required_disk_bytes: u64,
    pub available_disk_bytes: u64,
    pub disk_sufficient: bool,
    pub recommendation: DeviceRecommendation,
    pub provenance: ProvenanceNotice,
}

/// Outcome returned by `install_engine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallResult {
    pub profile: RuntimeProfile,
    pub downloaded_artifacts: usize,
    pub reused_artifacts: usize,
    pub downloaded_bytes: u64,
    pub provenance: ProvenanceNotice,
}

/// Outcome returned by `repair_engine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairReport {
    pub engine: EngineId,
    pub device: DeviceKind,
    pub repaired_files: Vec<String>,
    pub reused_files: Vec<String>,
    pub removed_corrupt_markers: Vec<PathBuf>,
    pub verification_after: VerificationReport,
    pub profile: RuntimeProfile,
}

#[derive(Debug, Serialize, Deserialize)]
struct ModelReceipt {
    schema_version: u32,
    engine: EngineId,
    device: DeviceKind,
    verified_artifacts: usize,
}

/// Coordinates planning, installation, verification, and repair using injected OS/network/worker adapters.
pub struct RuntimeManager<'a> {
    pub bundle: &'a ManifestBundle,
    pub probe: &'a dyn HardwareProbe,
    pub msi_extractor: &'a dyn MsiExtractor,
    pub validator: &'a dyn WorkerValidator,
}

impl<'a> RuntimeManager<'a> {
    pub fn with_system_defaults(bundle: &'a ManifestBundle) -> Self {
        static SYS_PROBE: SystemHardwareProbe = SystemHardwareProbe;
        static SYS_MSI: WindowsMsiExtractor = WindowsMsiExtractor;
        static STRUCT_VAL: StructuralValidator = StructuralValidator;
        Self {
            bundle,
            probe: &SYS_PROBE,
            msi_extractor: &SYS_MSI,
            validator: &STRUCT_VAL,
        }
    }

    /// Computes a dry-run install plan without downloading or mutating files on disk.
    pub fn plan_install(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        cancel: &AtomicBool,
    ) -> Result<InstallPlanSummary> {
        let root_abs = ensure_safe_root_ancestors(&opts.runtime_root)?;
        let spec = self.bundle.engine(engine)?;
        let plan = spec.plan(opts.device)?;
        let caps = self.probe.detect_hardware();
        let recommendation = recommend_device(spec, &caps);

        let (target_model_dir, target_hf_cache) = target_paths(&root_abs, engine, plan);
        let pairs =
            planned_artifact_targets(engine, plan, &target_model_dir, target_hf_cache.as_deref())?;

        let mut already_verified = 0usize;
        let mut to_download = 0usize;
        let mut download_bytes_needed = 0u64;

        for (art, dest) in &pairs {
            if let Some(target_file) = dest {
                if artifact_matches_disk(target_file, art, cancel)? {
                    already_verified += 1;
                } else {
                    to_download += 1;
                    download_bytes_needed = download_bytes_needed.saturating_add(art.size_bytes);
                }
            } else {
                // Archive-backed plan: check if extracted model directory is already structurally complete.
                let profile = RuntimeProfile {
                    python: opts.existing.python.clone(),
                    model: target_model_dir.display().to_string(),
                    hf_cache: String::new(),
                    device: opts.device.to_string(),
                };
                let report = verify_installation(
                    self.bundle,
                    engine,
                    opts.device,
                    &profile,
                    false,
                    self.probe,
                    cancel,
                )?;
                if report.missing_files.is_empty() && report.corrupt_configs.is_empty() {
                    already_verified += 1;
                } else {
                    to_download += 1;
                    download_bytes_needed = download_bytes_needed.saturating_add(art.size_bytes);
                }
            }
        }

        // Archive plans need headroom for archive + extracted payload (~2.5x archive size).
        let required_disk_bytes = if plan.archive.is_some() {
            download_bytes_needed.saturating_mul(3)
        } else {
            download_bytes_needed
        };

        let disk = self.probe.disk_space(&root_abs)?;
        let needed_with_margin =
            required_disk_bytes.saturating_add(DEFAULT_DISK_SAFETY_MARGIN_BYTES);

        Ok(InstallPlanSummary {
            engine,
            device: opts.device,
            supported: plan.supported,
            runtime_root: root_abs,
            target_model_dir,
            target_hf_cache,
            artifacts_total: pairs.len(),
            artifacts_already_verified: already_verified,
            artifacts_to_download: to_download,
            download_bytes_needed,
            required_disk_bytes: needed_with_margin,
            available_disk_bytes: disk.available_bytes,
            disk_sufficient: disk.available_bytes >= needed_with_margin,
            recommendation,
            provenance: spec.provenance.clone(),
        })
    }

    /// Executes a safe, locked, staged, resumable, and SHA-256-verified installation under `opts.runtime_root`.
    pub fn install(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        progress: Option<ProgressCallback<'_>>,
        cancel: &AtomicBool,
    ) -> Result<InstallResult> {
        let mut noop = |_: ProgressEvent| {};
        let progress_cb: &mut dyn FnMut(ProgressEvent) = match progress {
            Some(cb) => cb,
            None => &mut noop,
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }

        let spec = self.bundle.engine(engine)?;
        let plan = spec.plan(opts.device)?;
        if !plan.supported {
            return Err(RuntimeError::UnsupportedDevice {
                engine: engine.to_string(),
                device: opts.device.to_string(),
                reason: plan.unsupported_reason.clone(),
            });
        }

        let root_abs = ensure_safe_root_ancestors(&opts.runtime_root)?;
        ensure_safe_dir(&root_abs)?;

        let resolved_voice_dir =
            validate_voice_dir_policy(engine, &root_abs, plan, opts.voice_dir.as_deref())?;

        let _lock = InstallLock::acquire(&root_abs, engine.as_str())?;
        let _ = cleanup_stale_staging(&root_abs);

        emit_phase(progress_cb, ProgressPhase::CheckingRuntime, "", 0, None);
        let python_path = if opts.model_only {
            resolve_python_optional(
                &root_abs,
                spec,
                opts.device,
                plan,
                &opts.existing,
                self.probe,
            )
        } else {
            Some(resolve_python_strict(
                &root_abs,
                spec,
                opts.device,
                plan,
                &opts.existing,
                self.probe,
            )?)
        };

        let models_root = root_abs.join("models");
        ensure_safe_dir(&models_root)?;
        let dl_cache = root_abs.join(DL_CACHE_DIR);
        ensure_safe_dir(&dl_cache)?;

        let plan_summary = self.plan_install(engine, opts, cancel)?;
        ensure_sufficient_disk_space(
            &root_abs,
            plan_summary
                .required_disk_bytes
                .saturating_sub(DEFAULT_DISK_SAFETY_MARGIN_BYTES),
            DEFAULT_DISK_SAFETY_MARGIN_BYTES,
            self.probe,
        )?;

        let staging = StagingDir::new(&root_abs)?;
        let total_bytes = plan_summary.download_bytes_needed;

        let result = match engine {
            EngineId::Vieneu => self.install_hf_repos(
                engine,
                opts,
                plan,
                &models_root,
                staging.path(),
                &dl_cache,
                python_path.as_deref(),
                total_bytes,
                progress_cb,
                cancel,
            )?,
            EngineId::Kokoro | EngineId::Espeak => self.install_archive_engine(
                engine,
                opts,
                plan,
                &models_root,
                staging.path(),
                &dl_cache,
                python_path.as_deref(),
                total_bytes,
                progress_cb,
                cancel,
            )?,
            EngineId::Omnivoice | EngineId::Supertonic => self.install_direct_files_engine(
                engine,
                opts,
                plan,
                &models_root,
                staging.path(),
                &dl_cache,
                python_path.as_deref(),
                resolved_voice_dir.as_deref(),
                total_bytes,
                progress_cb,
                cancel,
            )?,
        };

        emit_phase(
            progress_cb,
            ProgressPhase::Complete,
            "",
            total_bytes,
            Some(total_bytes),
        );
        Ok(InstallResult {
            provenance: spec.provenance.clone(),
            ..result
        })
    }

    /// Inspects and repairs missing or corrupted model files and stale installer markers.
    pub fn repair(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        progress: Option<ProgressCallback<'_>>,
        cancel: &AtomicBool,
    ) -> Result<RepairReport> {
        let mut noop = |_: ProgressEvent| {};
        let progress_cb: &mut dyn FnMut(ProgressEvent) = match progress {
            Some(cb) => cb,
            None => &mut noop,
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }

        let spec = self.bundle.engine(engine)?;
        let plan = spec.plan(opts.device)?;
        if !plan.supported {
            return Err(RuntimeError::UnsupportedDevice {
                engine: engine.to_string(),
                device: opts.device.to_string(),
                reason: plan.unsupported_reason.clone(),
            });
        }

        let root_abs = ensure_safe_root_ancestors(&opts.runtime_root)?;
        ensure_safe_dir(&root_abs)?;
        let _lock = InstallLock::acquire(&root_abs, engine.as_str())?;
        let _ = cleanup_stale_staging(&root_abs);

        emit_phase(progress_cb, ProgressPhase::Repairing, "", 0, None);

        // Clean stale incomplete/corrupt markers in managed env dirs without touching user custom venvs.
        let mut removed_corrupt_markers = Vec::new();
        for env_dir in managed_env_dirs(&root_abs, &plan.runtime.env_name, opts.device) {
            let incomplete = env_dir.join(incomplete_marker_name());
            if extended_fs_path(&incomplete).is_file() {
                let _ = fs::remove_file(extended_fs_path(&incomplete));
                removed_corrupt_markers.push(incomplete);
            }
            let ready = env_dir.join(ready_marker_name());
            if extended_fs_path(&ready).is_file() && !is_valid_ready_marker(&ready) {
                let _ = fs::remove_file(extended_fs_path(&ready));
                removed_corrupt_markers.push(ready);
            }
        }

        let (target_model_dir, target_hf_cache) = target_paths(&root_abs, engine, plan);
        let initial_profile = RuntimeProfile {
            python: opts.existing.python.clone(),
            model: if opts.existing.model.trim().is_empty() {
                target_model_dir.display().to_string()
            } else {
                opts.existing.model.clone()
            },
            hf_cache: if opts.existing.hf_cache.trim().is_empty() {
                target_hf_cache
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            } else {
                opts.existing.hf_cache.clone()
            },
            device: opts.device.to_string(),
        };

        let before = verify_installation(
            self.bundle,
            engine,
            opts.device,
            &initial_profile,
            false,
            self.probe,
            cancel,
        )?;

        let mut broken_set = Vec::new();
        broken_set.extend(before.missing_files.iter().cloned());
        broken_set.extend(before.size_mismatches.iter().cloned());
        broken_set.extend(before.hash_mismatches.iter().cloned());
        broken_set.extend(before.corrupt_configs.iter().cloned());

        let models_root = root_abs.join("models");
        ensure_safe_dir(&models_root)?;
        let dl_cache = root_abs.join(DL_CACHE_DIR);
        ensure_safe_dir(&dl_cache)?;

        let python_path = if opts.model_only {
            resolve_python_optional(
                &root_abs,
                spec,
                opts.device,
                plan,
                &opts.existing,
                self.probe,
            )
        } else {
            Some(resolve_python_strict(
                &root_abs,
                spec,
                opts.device,
                plan,
                &opts.existing,
                self.probe,
            )?)
        };

        let resolved_voice_dir =
            validate_voice_dir_policy(engine, &root_abs, plan, opts.voice_dir.as_deref())?;

        if !broken_set.is_empty() || before.healthy {
            let plan_summary = self.plan_install(engine, opts, cancel)?;
            ensure_sufficient_disk_space(
                &root_abs,
                plan_summary
                    .required_disk_bytes
                    .saturating_sub(DEFAULT_DISK_SAFETY_MARGIN_BYTES),
                DEFAULT_DISK_SAFETY_MARGIN_BYTES,
                self.probe,
            )?;
            let staging = StagingDir::new(&root_abs)?;
            let total_bytes = plan_summary.download_bytes_needed;
            match engine {
                EngineId::Vieneu => {
                    self.install_hf_repos(
                        engine,
                        opts,
                        plan,
                        &models_root,
                        staging.path(),
                        &dl_cache,
                        python_path.as_deref(),
                        total_bytes,
                        progress_cb,
                        cancel,
                    )?;
                }
                EngineId::Kokoro | EngineId::Espeak => {
                    self.install_archive_engine(
                        engine,
                        opts,
                        plan,
                        &models_root,
                        staging.path(),
                        &dl_cache,
                        python_path.as_deref(),
                        total_bytes,
                        progress_cb,
                        cancel,
                    )?;
                }
                EngineId::Omnivoice | EngineId::Supertonic => {
                    self.install_direct_files_engine(
                        engine,
                        opts,
                        plan,
                        &models_root,
                        staging.path(),
                        &dl_cache,
                        python_path.as_deref(),
                        resolved_voice_dir.as_deref(),
                        total_bytes,
                        progress_cb,
                        cancel,
                    )?;
                }
            }
        }

        let final_profile = RuntimeProfile {
            python: python_path
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            model: target_model_dir.display().to_string(),
            hf_cache: target_hf_cache
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            device: opts.device.to_string(),
        };
        let verification_after = verify_installation(
            self.bundle,
            engine,
            opts.device,
            &final_profile,
            false,
            self.probe,
            cancel,
        )?;
        if !verification_after.missing_files.is_empty()
            || !verification_after.hash_mismatches.is_empty()
            || !verification_after.size_mismatches.is_empty()
            || !verification_after.corrupt_configs.is_empty()
        {
            return Err(RuntimeError::RepairFailed {
                engine: engine.to_string(),
                reason: "Files remain missing or corrupted after repair".into(),
            });
        }

        emit_phase(progress_cb, ProgressPhase::Complete, "", 0, Some(0));
        Ok(RepairReport {
            engine,
            device: opts.device,
            repaired_files: broken_set,
            reused_files: before.verified_files,
            removed_corrupt_markers,
            verification_after,
            profile: final_profile,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install_hf_repos(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        plan: &EngineDevicePlan,
        models_root: &Path,
        staging_root: &Path,
        dl_cache: &Path,
        python_path: Option<&Path>,
        total_bytes: u64,
        progress: &mut dyn FnMut(ProgressEvent),
        cancel: &AtomicBool,
    ) -> Result<InstallResult> {
        let main_repo = plan.hf_repos.first().ok_or_else(|| {
            RuntimeError::InvalidManifest("VieNeu plan missing main HF repo".into())
        })?;
        let main_cache_name = main_repo.cache_dir_name()?;
        let target_model = models_root
            .join(&main_cache_name)
            .join("snapshots")
            .join(&main_repo.revision);
        let staged_model = staging_root
            .join(&main_cache_name)
            .join("snapshots")
            .join(&main_repo.revision);

        let mut to_publish: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut downloaded_artifacts = 0usize;
        let mut reused_artifacts = 0usize;
        let mut downloaded_so_far = 0u64;

        for repo in &plan.hf_repos {
            let repo_dir_name = repo.cache_dir_name()?;
            let target_repo = models_root.join(&repo_dir_name);
            let staged_repo = staging_root.join(&repo_dir_name);
            let target_snap = target_repo.join("snapshots").join(&repo.revision);
            let staged_snap = staged_repo.join("snapshots").join(&repo.revision);
            ensure_safe_dir(&staged_snap)?;

            let staged_ref = staged_repo.join("refs").join("main");
            ensure_safe_dir(staged_ref.parent().unwrap())?;
            fs::write(
                extended_fs_path(&staged_ref),
                // huggingface_hub reads refs/main verbatim as a directory name.
                repo.revision.as_bytes(),
            )
            .map_err(|e| RuntimeError::io(&staged_ref, e))?;
            to_publish.push((staged_ref, target_repo.join("refs").join("main")));

            for art in &repo.files {
                if cancel.load(Ordering::Relaxed) {
                    return Err(RuntimeError::Cancelled);
                }
                let final_file = safe_join_rel(&target_snap, &art.rel_path)?;
                let staged_file = safe_join_rel(&staged_snap, &art.rel_path)?;
                if let Some(parent) = staged_file.parent() {
                    ensure_safe_dir(parent)?;
                }

                if artifact_matches_disk(&final_file, art, cancel)? {
                    copy_or_hardlink(&final_file, &staged_file)?;
                    reused_artifacts += 1;
                    continue;
                }

                download_artifact_resumable(
                    art,
                    &staged_file,
                    dl_cache,
                    (downloaded_so_far, total_bytes),
                    &opts.download_config,
                    Some(progress),
                    cancel,
                )?;
                downloaded_so_far = downloaded_so_far.saturating_add(art.size_bytes);
                downloaded_artifacts += 1;
                to_publish.push((staged_file, final_file));
            }
        }

        emit_phase(
            progress,
            ProgressPhase::Validating,
            "",
            downloaded_so_far,
            Some(total_bytes),
        );
        self.validator.validate_bundle(
            engine,
            opts.device,
            python_path,
            &staged_model,
            Some(staging_root),
            None,
        )?;

        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        emit_phase(
            progress,
            ProgressPhase::Publishing,
            "",
            downloaded_so_far,
            Some(total_bytes),
        );
        for (staged_file, final_file) in to_publish {
            atomic_publish_file(&staged_file, &final_file)?;
        }
        write_model_receipt(
            &target_model,
            engine,
            opts.device,
            downloaded_artifacts + reused_artifacts,
        )?;

        Ok(InstallResult {
            profile: RuntimeProfile {
                python: python_path
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                model: target_model.display().to_string(),
                hf_cache: models_root.display().to_string(),
                device: opts.device.to_string(),
            },
            downloaded_artifacts,
            reused_artifacts,
            downloaded_bytes: downloaded_so_far,
            provenance: self.bundle.engine(engine)?.provenance.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install_archive_engine(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        plan: &EngineDevicePlan,
        models_root: &Path,
        staging_root: &Path,
        dl_cache: &Path,
        python_path: Option<&Path>,
        total_bytes: u64,
        progress: &mut dyn FnMut(ProgressEvent),
        cancel: &AtomicBool,
    ) -> Result<InstallResult> {
        let archive = plan.archive.as_ref().ok_or_else(|| {
            RuntimeError::InvalidManifest(format!("Engine {engine} missing archive manifest"))
        })?;
        let target_model = models_root.join(&plan.model_subdir);
        let staged_model = staging_root.join(&plan.model_subdir);
        let staged_archive = staging_root.join(&archive.rel_path);

        download_artifact_resumable(
            archive,
            &staged_archive,
            dl_cache,
            (0, total_bytes.max(archive.size_bytes)),
            &opts.download_config,
            Some(progress),
            cancel,
        )?;

        emit_phase(
            progress,
            ProgressPhase::Extracting,
            &archive.rel_path,
            archive.size_bytes,
            Some(total_bytes.max(archive.size_bytes)),
        );
        // The progress callback can cancel before the decoder reads its first block.
        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        safe_extract_archive(
            &staged_archive,
            archive.archive_format,
            &staged_model,
            self.msi_extractor,
            cancel,
        )?;

        emit_phase(
            progress,
            ProgressPhase::Validating,
            "",
            archive.size_bytes,
            Some(total_bytes.max(archive.size_bytes)),
        );
        self.validator.validate_bundle(
            engine,
            opts.device,
            python_path,
            &staged_model,
            None,
            None,
        )?;

        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        emit_phase(
            progress,
            ProgressPhase::Publishing,
            "",
            archive.size_bytes,
            Some(total_bytes.max(archive.size_bytes)),
        );
        atomic_publish_dir_swap(&staged_model, &target_model)?;
        write_model_receipt(&target_model, engine, opts.device, 1)?;

        Ok(InstallResult {
            profile: RuntimeProfile {
                python: python_path
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                model: target_model.display().to_string(),
                hf_cache: String::new(),
                device: opts.device.to_string(),
            },
            downloaded_artifacts: 1,
            reused_artifacts: 0,
            downloaded_bytes: archive.size_bytes,
            provenance: self.bundle.engine(engine)?.provenance.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install_direct_files_engine(
        &self,
        engine: EngineId,
        opts: &InstallOptions,
        plan: &EngineDevicePlan,
        models_root: &Path,
        staging_root: &Path,
        dl_cache: &Path,
        python_path: Option<&Path>,
        voice_dir: Option<&Path>,
        total_bytes: u64,
        progress: &mut dyn FnMut(ProgressEvent),
        cancel: &AtomicBool,
    ) -> Result<InstallResult> {
        let target_model = models_root.join(&plan.model_subdir);
        let staged_model = staging_root.join(&plan.model_subdir);
        ensure_safe_dir(&staged_model)?;

        let mut to_publish: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut downloaded_artifacts = 0usize;
        let mut reused_artifacts = 0usize;
        let mut downloaded_so_far = 0u64;

        for art in &plan.direct_files {
            if cancel.load(Ordering::Relaxed) {
                return Err(RuntimeError::Cancelled);
            }
            let final_file = safe_join_rel(&target_model, &art.rel_path)?;
            let staged_file = safe_join_rel(&staged_model, &art.rel_path)?;
            if let Some(parent) = staged_file.parent() {
                ensure_safe_dir(parent)?;
            }

            if artifact_matches_disk(&final_file, art, cancel)? {
                copy_or_hardlink(&final_file, &staged_file)?;
                reused_artifacts += 1;
                continue;
            }

            download_artifact_resumable(
                art,
                &staged_file,
                dl_cache,
                (downloaded_so_far, total_bytes),
                &opts.download_config,
                Some(progress),
                cancel,
            )?;
            downloaded_so_far = downloaded_so_far.saturating_add(art.size_bytes);
            downloaded_artifacts += 1;
            to_publish.push((staged_file, final_file));
        }

        emit_phase(
            progress,
            ProgressPhase::Validating,
            "",
            downloaded_so_far,
            Some(total_bytes),
        );
        self.validator.validate_bundle(
            engine,
            opts.device,
            python_path,
            &staged_model,
            None,
            voice_dir,
        )?;

        if cancel.load(Ordering::Relaxed) {
            return Err(RuntimeError::Cancelled);
        }
        emit_phase(
            progress,
            ProgressPhase::Publishing,
            "",
            downloaded_so_far,
            Some(total_bytes),
        );
        for (staged_file, final_file) in to_publish {
            atomic_publish_file(&staged_file, &final_file)?;
        }
        write_model_receipt(
            &target_model,
            engine,
            opts.device,
            downloaded_artifacts + reused_artifacts,
        )?;

        Ok(InstallResult {
            profile: RuntimeProfile {
                python: python_path
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                model: target_model.display().to_string(),
                hf_cache: String::new(),
                device: opts.device.to_string(),
            },
            downloaded_artifacts,
            reused_artifacts,
            downloaded_bytes: downloaded_so_far,
            provenance: self.bundle.engine(engine)?.provenance.clone(),
        })
    }
}

fn target_paths(
    root: &Path,
    engine: EngineId,
    plan: &EngineDevicePlan,
) -> (PathBuf, Option<PathBuf>) {
    let models_root = root.join("models");
    if engine == EngineId::Vieneu
        && let Some(main_repo) = plan.hf_repos.first()
        && let Ok(cache_name) = main_repo.cache_dir_name()
    {
        return (
            models_root
                .join(cache_name)
                .join("snapshots")
                .join(&main_repo.revision),
            Some(models_root),
        );
    }
    (models_root.join(&plan.model_subdir), None)
}

fn planned_artifact_targets(
    engine: EngineId,
    plan: &EngineDevicePlan,
    target_model_dir: &Path,
    target_hf_cache: Option<&Path>,
) -> Result<Vec<(DownloadArtifact, Option<PathBuf>)>> {
    let mut out = Vec::new();
    if engine == EngineId::Vieneu {
        let hf_root = target_hf_cache.unwrap_or(target_model_dir);
        for repo in &plan.hf_repos {
            let snap = hf_root
                .join(repo.cache_dir_name()?)
                .join("snapshots")
                .join(&repo.revision);
            for art in &repo.files {
                let p = safe_join_rel(&snap, &art.rel_path)?;
                out.push((art.clone(), Some(p)));
            }
        }
        return Ok(out);
    }
    if let Some(arch) = &plan.archive {
        out.push((arch.clone(), None));
        return Ok(out);
    }
    for art in &plan.direct_files {
        let p = safe_join_rel(target_model_dir, &art.rel_path)?;
        out.push((art.clone(), Some(p)));
    }
    Ok(out)
}

fn validate_voice_dir_policy(
    engine: EngineId,
    root: &Path,
    plan: &EngineDevicePlan,
    voice_dir: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let Some(raw) = voice_dir else {
        if engine == EngineId::Omnivoice {
            return Err(RuntimeError::UnsafePath(
                "OmniVoice requires an explicit voice_dir located outside the OmniVoice model directory.".into(),
            ));
        }
        return Ok(None);
    };
    let abs = ensure_safe_root_ancestors(raw)?;
    if extended_fs_path(&abs).exists() && !extended_fs_path(&abs).is_dir() {
        return Err(RuntimeError::UnsafePath(format!(
            "voice_dir is not a directory: {}",
            abs.display()
        )));
    }
    if engine == EngineId::Omnivoice {
        let planned_model = root.join("models").join(&plan.model_subdir);
        if abs.starts_with(&planned_model) {
            return Err(RuntimeError::UnsafePath(
                "OmniVoice voice_dir must be outside the OmniVoice model directory so model updates never touch user voice presets.".into(),
            ));
        }
    }
    Ok(Some(abs))
}

fn managed_env_dirs(root: &Path, env_name: &str, device: DeviceKind) -> Vec<PathBuf> {
    vec![
        root.join(env_name),
        root.join(format!("{env_name}-{}", device.as_str())),
        root.join(format!("{env_name}-{}-managed", device.as_str())),
    ]
}

fn candidate_pythons(
    root: &Path,
    env_name: &str,
    device: DeviceKind,
    existing: &RuntimeProfile,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let trimmed = existing.python.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if extended_fs_path(&p).is_file() {
            out.push(p);
        }
    }
    for env in managed_env_dirs(root, env_name, device) {
        if let Some(py) = existing_venv_python(&env)
            && !out.contains(&py)
        {
            out.push(py);
        }
    }
    out
}

fn resolve_python_optional(
    root: &Path,
    spec: &crate::manifest::EngineSpec,
    device: DeviceKind,
    plan: &EngineDevicePlan,
    existing: &RuntimeProfile,
    probe: &dyn HardwareProbe,
) -> Option<PathBuf> {
    for cand in candidate_pythons(root, &plan.runtime.env_name, device, existing) {
        let cand_str = cand.display().to_string();
        let (fs_ok, _, _) = inspect_runtime_fs(&cand_str, spec, device, plan, false);
        if fs_ok
            && probe
                .probe_python(&cand, spec.engine, device, &plan.runtime)
                .ok
        {
            return Some(cand);
        }
    }
    None
}

fn resolve_python_strict(
    root: &Path,
    spec: &crate::manifest::EngineSpec,
    device: DeviceKind,
    plan: &EngineDevicePlan,
    existing: &RuntimeProfile,
    probe: &dyn HardwareProbe,
) -> Result<PathBuf> {
    let candidates = candidate_pythons(root, &plan.runtime.env_name, device, existing);
    let mut last_reason = String::new();
    for cand in candidates {
        let cand_str = cand.display().to_string();
        let (fs_ok, _, fs_issues) = inspect_runtime_fs(&cand_str, spec, device, plan, false);
        if !fs_ok {
            last_reason = fs_issues.join("; ");
            continue;
        }
        let outcome = probe.probe_python(&cand, spec.engine, device, &plan.runtime);
        if outcome.ok {
            return Ok(cand);
        }
        last_reason = if outcome.detail.is_empty() {
            format!(
                "Python probe failed (cuda_detail={:?})",
                outcome.cuda_detail
            )
        } else {
            outcome.detail
        };
    }

    Err(RuntimeError::RuntimeProbeFailed {
        engine: spec.engine.to_string(),
        reason: if last_reason.is_empty() {
            format!(
                "No compatible user-local Python environment found under {} for {} ({}). Provision a standalone Python venv or pass --model-only.",
                root.display(),
                spec.label,
                device
            )
        } else {
            last_reason
        },
    })
}

fn is_valid_ready_marker(path: &Path) -> bool {
    #[derive(Deserialize)]
    struct Marker {
        engine: Option<String>,
        device: Option<String>,
    }
    let Ok(raw) = fs::read_to_string(extended_fs_path(path)) else {
        return false;
    };
    serde_json::from_str::<Marker>(&raw).is_ok_and(|m| {
        m.engine.as_deref().is_some_and(|s| !s.trim().is_empty())
            && matches!(m.device.as_deref(), Some("cpu") | Some("cuda"))
    })
}

fn write_model_receipt(
    model_dir: &Path,
    engine: EngineId,
    device: DeviceKind,
    verified_artifacts: usize,
) -> Result<()> {
    ensure_safe_dir(model_dir)?;
    let receipt = ModelReceipt {
        schema_version: 1,
        engine,
        device,
        verified_artifacts,
    };
    let tmp = model_dir.join(format!(".model-ready.{}.tmp", std::process::id()));
    let body = serde_json::to_string_pretty(&receipt)
        .map_err(|e| RuntimeError::InvalidManifest(e.to_string()))?;
    fs::write(extended_fs_path(&tmp), format!("{body}\n"))
        .map_err(|e| RuntimeError::io(&tmp, e))?;
    atomic_publish_file(&tmp, &model_dir.join(MODEL_READY_RECEIPT))
}

fn copy_or_hardlink(src: &Path, dst: &Path) -> Result<()> {
    check_no_reparse_point(src)?;
    if let Some(parent) = dst.parent() {
        ensure_safe_dir(parent)?;
    }
    let src_fs = extended_fs_path(src);
    let dst_fs = extended_fs_path(dst);
    let _ = fs::remove_file(&dst_fs);
    if fs::hard_link(&src_fs, &dst_fs).is_err() {
        fs::copy(&src_fs, &dst_fs).map_err(|e| RuntimeError::io(dst, e))?;
    }
    Ok(())
}

fn emit_phase(
    progress: &mut dyn FnMut(ProgressEvent),
    phase: ProgressPhase,
    artifact: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) {
    progress(ProgressEvent {
        phase,
        current_artifact: artifact.to_string(),
        downloaded_bytes,
        total_bytes,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::hex_lower;
    use crate::hardware::StaticHardwareProbe;
    use crate::manifest::{
        ArchiveFormat, HostAllowlist, LicenseReviewStatus, ProvenanceNotice, RuntimeRequirement,
    };
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    fn sha256_hex(data: &[u8]) -> String {
        hex_lower(&Sha256::digest(data))
    }

    struct MockServer {
        port: u16,
        hits: Arc<AtomicUsize>,
        files: Arc<std::sync::Mutex<BTreeMap<String, Vec<u8>>>>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_c = Arc::clone(&hits);
            let files = Arc::new(std::sync::Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
            let files_c = Arc::clone(&files);
            let join = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() || req_line.is_empty() {
                        continue;
                    }
                    let path = req_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_string();
                    let mut range_start = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                            break;
                        }
                        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("range: bytes=")
                            && let Some((s, _)) = rest.trim().split_once('-')
                        {
                            range_start = s.parse::<u64>().ok();
                        }
                    }
                    if path == "/__shutdown" {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                        break;
                    }
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    let maybe_data = files_c.lock().unwrap().get(&path).cloned();
                    if let Some(data) = maybe_data {
                        if let Some(start) = range_start {
                            let s = start as usize;
                            let slice = &data[s..];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{}/{}\r\nConnection: close\r\n\r\n",
                                slice.len(),
                                data.len() - 1,
                                data.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(slice);
                        } else {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&data);
                        }
                    } else {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    }
                    let _ = stream.flush();
                }
            });
            Self {
                port,
                hits,
                files,
                join: Some(join),
            }
        }

        fn set_files(&self, map: BTreeMap<String, Vec<u8>>) {
            *self.files.lock().unwrap() = map;
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            let _ = reqwest::blocking::get(format!("http://127.0.0.1:{}/__shutdown", self.port));
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn make_fake_venv(env_dir: &Path, packages: &[&str]) -> PathBuf {
        let py = if cfg!(windows) {
            env_dir.join("Scripts/python.exe")
        } else {
            env_dir.join("bin/python")
        };
        fs::create_dir_all(py.parent().unwrap()).unwrap();
        fs::write(&py, b"fake-python").unwrap();
        let sp = if cfg!(windows) {
            env_dir.join("Lib/site-packages")
        } else {
            env_dir.join("lib/python3.12/site-packages")
        };
        fs::create_dir_all(&sp).unwrap();
        for pkg in packages {
            let d = sp.join(pkg.replace('-', "_"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("__init__.py"), b"").unwrap();
        }
        py
    }

    fn synthetic_supertonic_bundle(port: u16) -> (ManifestBundle, BTreeMap<String, Vec<u8>>) {
        let mut payloads = BTreeMap::new();
        let mut add = |rel: &str, bytes: &[u8]| -> DownloadArtifact {
            let path = format!("/{rel}");
            payloads.insert(path.clone(), bytes.to_vec());
            DownloadArtifact {
                rel_path: rel.to_string(),
                url: format!("http://127.0.0.1:{port}{path}"),
                size_bytes: bytes.len() as u64,
                sha256: sha256_hex(bytes),
                archive_format: ArchiveFormat::File,
            }
        };

        let files = vec![
            add("LICENSE", b"Open RAIL-M"),
            add("config.json", br#"{"model":"supertonic"}"#),
            add("onnx/tts.json", br#"{"sr":24000}"#),
            add("onnx/unicode_indexer.json", br#"{"a":1}"#),
            add("onnx/duration_predictor.onnx", b"dp-onnx"),
            add("onnx/text_encoder.onnx", b"te-onnx"),
            add("onnx/vector_estimator.onnx", b"ve-onnx"),
            add("onnx/vocoder.onnx", b"voc-onnx"),
            add("voice_styles/F1.json", br#"{"style":"F1"}"#),
        ];

        let mut plans = BTreeMap::new();
        plans.insert(
            DeviceKind::Cpu,
            EngineDevicePlan {
                device: DeviceKind::Cpu,
                supported: true,
                runtime: RuntimeRequirement {
                    env_name: "supertonic".into(),
                    required_imports: vec!["supertonic".into(), "onnxruntime".into()],
                    required_packages_fs: vec!["supertonic".into(), "onnxruntime".into()],
                    pip_steps: vec![],
                    require_cuda_torch: false,
                    require_cuda_ort: false,
                    supported_python_versions: vec![],
                },
                hf_repos: vec![],
                direct_files: files,
                archive: None,
                model_subdir: "Supertonic3".into(),
                unsupported_reason: String::new(),
            },
        );

        let mut engines = BTreeMap::new();
        engines.insert(
            EngineId::Supertonic,
            crate::manifest::EngineSpec {
                engine: EngineId::Supertonic,
                label: "Supertonic 3".into(),
                summary: "Synthetic test".into(),
                languages: vec!["en".into()],
                supports_any_language: false,
                requires_hf_cache: false,
                requires_voice_presets: false,
                supported_devices: vec![DeviceKind::Cpu],
                source_label: "local-test".into(),
                provenance: ProvenanceNotice {
                    spdx_or_license: "Open RAIL-M".into(),
                    status: LicenseReviewStatus::RequiresDisclosureGate,
                    output_rights_note: "test".into(),
                    pending_review_items: vec![],
                },
                plans,
            },
        );
        (
            ManifestBundle {
                schema_version: 1,
                engines,
            },
            payloads,
        )
    }

    struct FailingValidator;
    impl WorkerValidator for FailingValidator {
        fn validate_bundle(
            &self,
            engine: EngineId,
            _device: DeviceKind,
            _python: Option<&Path>,
            _model_path: &Path,
            _hf_cache: Option<&Path>,
            _voice_dir: Option<&Path>,
        ) -> Result<()> {
            Err(RuntimeError::WorkerValidationFailed {
                engine: engine.to_string(),
                reason: "simulated worker load failure".into(),
            })
        }
    }

    #[test]
    fn offline_install_verify_corrupt_and_repair_cycle() {
        let server = MockServer::start();
        let (bundle, payloads) = synthetic_supertonic_bundle(server.port);
        server.set_files(payloads);

        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("runtime");
        make_fake_venv(&root.join("supertonic"), &["supertonic", "onnxruntime"]);

        let probe = StaticHardwareProbe::cpu_only(2_000_000_000);
        let msi = WindowsMsiExtractor;
        let val = StructuralValidator;
        let mgr = RuntimeManager {
            bundle: &bundle,
            probe: &probe,
            msi_extractor: &msi,
            validator: &val,
        };

        let mut opts = InstallOptions::new(&root, DeviceKind::Cpu);
        opts.download_config = DownloadConfig {
            allowlist: HostAllowlist::loopback_for_tests(Some(server.port)),
            timeout: std::time::Duration::from_secs(5),
            max_attempts: 2,
            retry_base_delay: std::time::Duration::from_millis(5),
        };
        let cancel = AtomicBool::new(false);

        let mut phases = Vec::new();
        let res = mgr
            .install(
                EngineId::Supertonic,
                &opts,
                Some(&mut |ev| phases.push(ev.phase)),
                &cancel,
            )
            .unwrap();
        assert_eq!(res.downloaded_artifacts, 9);
        assert_eq!(server.hits.load(Ordering::SeqCst), 9);
        assert!(phases.contains(&ProgressPhase::Downloading));
        assert!(phases.contains(&ProgressPhase::Validating));
        assert!(phases.contains(&ProgressPhase::Publishing));
        assert_eq!(phases.last().copied(), Some(ProgressPhase::Complete));

        // Second install reuses all 9 verified files with 0 HTTP hits
        let res2 = mgr
            .install(EngineId::Supertonic, &opts, None, &cancel)
            .unwrap();
        assert_eq!(res2.downloaded_artifacts, 0);
        assert_eq!(res2.reused_artifacts, 9);
        assert_eq!(server.hits.load(Ordering::SeqCst), 9);

        // Corrupt vocoder.onnx and delete config.json + plant stale .installer-incomplete
        let model_dir = PathBuf::from(&res.profile.model);
        fs::write(model_dir.join("onnx/vocoder.onnx"), b"CORRUPTED").unwrap();
        fs::remove_file(model_dir.join("config.json")).unwrap();
        fs::write(root.join("supertonic/.installer-incomplete"), b"1").unwrap();

        let report = verify_installation(
            &bundle,
            EngineId::Supertonic,
            DeviceKind::Cpu,
            &res.profile,
            false,
            &probe,
            &cancel,
        )
        .unwrap();
        assert!(!report.healthy);
        assert!(report.repairable);
        assert_eq!(report.missing_files, vec!["config.json"]);
        assert_eq!(report.size_mismatches, vec!["onnx/vocoder.onnx"]);

        // Repair fixes only the 2 broken files + cleans marker
        let repair = mgr
            .repair(EngineId::Supertonic, &opts, None, &cancel)
            .unwrap();
        assert!(repair.verification_after.healthy);
        assert_eq!(repair.reused_files.len(), 7);
        assert_eq!(repair.repaired_files.len(), 2);
        assert_eq!(repair.removed_corrupt_markers.len(), 1);
        assert_eq!(server.hits.load(Ordering::SeqCst), 11);
        assert_eq!(
            fs::read(model_dir.join("onnx/vocoder.onnx")).unwrap(),
            b"voc-onnx"
        );
    }

    #[test]
    fn worker_validation_failure_does_not_publish_staged_files() {
        let server = MockServer::start();
        let (bundle, payloads) = synthetic_supertonic_bundle(server.port);
        server.set_files(payloads);

        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("runtime");
        make_fake_venv(&root.join("supertonic"), &["supertonic", "onnxruntime"]);
        let probe = StaticHardwareProbe::cpu_only(2_000_000_000);
        let msi = WindowsMsiExtractor;
        let fail_val = FailingValidator;
        let mgr = RuntimeManager {
            bundle: &bundle,
            probe: &probe,
            msi_extractor: &msi,
            validator: &fail_val,
        };

        let mut opts = InstallOptions::new(&root, DeviceKind::Cpu);
        opts.download_config.allowlist = HostAllowlist::loopback_for_tests(Some(server.port));
        let cancel = AtomicBool::new(false);

        let err = mgr
            .install(EngineId::Supertonic, &opts, None, &cancel)
            .unwrap_err();
        assert!(matches!(err, RuntimeError::WorkerValidationFailed { .. }));
        assert!(!root.join("models/Supertonic3/onnx/vocoder.onnx").exists());
        assert!(!root.join(".stg").exists());
    }
}
