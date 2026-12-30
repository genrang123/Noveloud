//! Zero-network runtime/model inspection, language matching, and deep SHA-256 bundle verification.

use crate::download::artifact_matches_disk;
use crate::error::Result;
use crate::hardware::{HardwareProbe, inspect_site_packages_fs};
use crate::manifest::{
    DeviceKind, DownloadArtifact, ESPEAK_LOCALE_SPECS, ESPEAK_REQUIRED_DATA_FILES,
    EngineDevicePlan, EngineId, EngineSpec, HfRepoManifest, ManifestBundle, RuntimeRequirement,
    SUPERTONIC_STOCK_PRESET_PATHS,
};
use crate::paths::{
    existing_venv_python, extended_fs_path, incomplete_marker_name, ready_marker_name,
    safe_join_rel,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Profile identifying a provisioned or user-configured TTS engine installation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProfile {
    pub python: String,
    pub model: String,
    pub hf_cache: String,
    pub device: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    Ready,
    MissingRuntimeAndModel,
    MissingRuntime,
    MissingModel,
    IncompleteModel,
    UnsupportedEngine,
    UnsupportedDevice,
    UnsupportedPlatform,
    EmptyVoiceCatalog,
    UnsupportedLanguage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMarkerState {
    Missing,
    Incomplete,
    Corrupt,
    Ready,
    WrongBackend,
    Unmanaged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationLevel {
    Unverified,
    InstalledMarker,
    RuntimeProbed,
    UnverifiedFiles,
    VerifiedDigests,
}

/// Status report analogous to Python `describe_tts_install`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DescribeReport {
    pub available: bool,
    pub needed: bool,
    pub reason: String,
    pub estimated_bytes: Option<u64>,
    pub status: InstallStatus,
    pub missing_parts: Vec<String>,
    pub runtime_marker: RuntimeMarkerState,
    pub runtime_probed: bool,
    pub verified: bool,
    pub verification: VerificationLevel,
    pub detected_languages: Vec<String>,
}

/// Result of deep manifest verification against files on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationReport {
    pub engine: EngineId,
    pub device: DeviceKind,
    pub healthy: bool,
    pub repairable: bool,
    pub runtime_ok: bool,
    pub runtime_marker: RuntimeMarkerState,
    pub runtime_issues: Vec<String>,
    pub verified_files: Vec<String>,
    pub missing_files: Vec<String>,
    pub size_mismatches: Vec<String>,
    pub hash_mismatches: Vec<String>,
    pub corrupt_configs: Vec<String>,
    pub missing_bytes: u64,
}

const VIENEU_ONNX_REQUIRED: &[&str] = &[
    "config.json",
    "tokenizer.json",
    "vieneu_acoustic_cached.onnx",
    "vieneu_backbone_shared.data",
    "vieneu_decode_step.onnx",
    "vieneu_prefill.onnx",
    "vieneu_v3_heads.npz",
];

const VIENEU_CUDA_REQUIRED: &[&str] = &[
    "speaker_encoder.onnx",
    "update/config.json",
    "update/model.safetensors",
    "update/tokenizer.json",
    "update/tokenizer_config.json",
];

const MOSS_ONNX_REQUIRED: &[&str] = &[
    "moss_audio_tokenizer_decode_full.onnx",
    "moss_audio_tokenizer_decode_shared.data",
    "moss_audio_tokenizer_decode_step.onnx",
    "moss_audio_tokenizer_encode.data",
    "moss_audio_tokenizer_encode.onnx",
];

const MOSS_PYTORCH_REQUIRED: &[&str] = &[
    "config.json",
    "configuration_moss_audio_tokenizer.py",
    "modeling_moss_audio_tokenizer.py",
    "model-00001-of-00001.safetensors",
];

const OMNIVOICE_REQUIRED_FILES: &[&str] = &[
    "config.json",
    "model.safetensors",
    "tokenizer.json",
    "tokenizer_config.json",
    "audio_tokenizer/config.json",
    "audio_tokenizer/model.safetensors",
    "audio_tokenizer/preprocessor_config.json",
];

const OMNIVOICE_JSON_FILES: &[&str] = &[
    "config.json",
    "tokenizer_config.json",
    "audio_tokenizer/config.json",
    "audio_tokenizer/preprocessor_config.json",
];

const SUPERTONIC_CORE_REQUIRED: &[&str] = &[
    "onnx/tts.json",
    "onnx/unicode_indexer.json",
    "onnx/duration_predictor.onnx",
    "onnx/text_encoder.onnx",
    "onnx/vector_estimator.onnx",
    "onnx/vocoder.onnx",
];

const SUPERTONIC_JSON_FILES: &[&str] = &["config.json", "onnx/tts.json"];

/// Discovers an existing [`RuntimeProfile`] inside `runtime_root` according to manifest layout.
pub fn discover_profile_in_root(
    bundle: &ManifestBundle,
    runtime_root: &Path,
    engine: EngineId,
    device: DeviceKind,
) -> RuntimeProfile {
    let Ok(spec) = bundle.engine(engine) else {
        return RuntimeProfile {
            device: device.to_string(),
            ..Default::default()
        };
    };
    let Ok(plan) = spec.plan(device) else {
        return RuntimeProfile {
            device: device.to_string(),
            ..Default::default()
        };
    };

    let py_candidates = [
        runtime_root.join(&plan.runtime.env_name),
        runtime_root.join(format!("{}-{}", plan.runtime.env_name, device.as_str())),
        runtime_root.join(format!(
            "{}-{}-managed",
            plan.runtime.env_name,
            device.as_str()
        )),
    ];
    let python = py_candidates
        .iter()
        .find_map(|env| existing_venv_python(env))
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let models_dir = runtime_root.join("models");
    let (model, hf_cache) = match engine {
        EngineId::Vieneu => {
            let repo = plan.hf_repos.first();
            let snap = repo
                .and_then(|r| {
                    r.cache_dir_name()
                        .ok()
                        .map(|d| models_dir.join(d).join("snapshots").join(&r.revision))
                })
                .filter(|p| p.is_dir())
                .or_else(|| find_direct_vieneu_dir(&models_dir));
            (
                snap.map(|p| p.display().to_string()).unwrap_or_default(),
                if models_dir.is_dir() {
                    models_dir.display().to_string()
                } else {
                    String::new()
                },
            )
        }
        EngineId::Kokoro => {
            let dir = find_kokoro_dir(&models_dir).unwrap_or_else(|| models_dir.join("Kokoro"));
            (
                if dir.is_dir() {
                    dir.display().to_string()
                } else {
                    String::new()
                },
                String::new(),
            )
        }
        EngineId::Omnivoice | EngineId::Espeak | EngineId::Supertonic => {
            let dir = models_dir.join(&plan.model_subdir);
            (
                if dir.is_dir() {
                    dir.display().to_string()
                } else {
                    String::new()
                },
                String::new(),
            )
        }
    };

    RuntimeProfile {
        python,
        model,
        hf_cache,
        device: device.to_string(),
    }
}

fn find_direct_vieneu_dir(models_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(extended_fs_path(models_dir)).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("VieNeu"))
        })
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

fn find_kokoro_dir(models_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(extended_fs_path(models_dir)).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.to_ascii_lowercase().starts_with("kokoro"))
        })
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

/// Optional query parameters for [`describe_install`].
#[derive(Debug, Default, Clone, Copy)]
pub struct DescribeQuery<'a> {
    pub profile: Option<&'a RuntimeProfile>,
    pub device_override: Option<&'a str>,
    pub voice_dir: Option<&'a Path>,
    pub target_language: Option<&'a str>,
    pub probe_runtime: bool,
}

/// Cheap inspection matching `tts_installer.describe_tts_install`.
/// Never downloads anything and only runs a Python subprocess if `query.probe_runtime` is `true`.
pub fn describe_install(
    bundle: &ManifestBundle,
    engine_raw: &str,
    query: DescribeQuery<'_>,
    probe: &dyn HardwareProbe,
) -> DescribeReport {
    let profile = query.profile;
    let device_override = query.device_override;
    let voice_dir = query.voice_dir;
    let target_language = query.target_language;
    let probe_runtime = query.probe_runtime;
    let Ok(engine) = engine_raw.parse::<EngineId>() else {
        return DescribeReport {
            available: false,
            needed: false,
            reason: format!("Engine {engine_raw:?} is not supported by the runtime manager."),
            estimated_bytes: None,
            status: InstallStatus::UnsupportedEngine,
            missing_parts: vec![],
            runtime_marker: RuntimeMarkerState::Missing,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: vec![],
        };
    };

    let prof = profile.cloned().unwrap_or_default();
    let raw_dev = device_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if prof.device.trim().is_empty() {
                "cpu"
            } else {
                prof.device.trim()
            }
        });

    let Ok(device) = raw_dev.parse::<DeviceKind>() else {
        return DescribeReport {
            available: false,
            needed: false,
            reason: format!("Unsupported device {raw_dev:?}; expected 'cpu' or 'cuda'."),
            estimated_bytes: None,
            status: InstallStatus::UnsupportedDevice,
            missing_parts: vec![],
            runtime_marker: RuntimeMarkerState::Missing,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: vec![],
        };
    };

    let Ok(spec) = bundle.engine(engine) else {
        return DescribeReport {
            available: false,
            needed: false,
            reason: format!("Engine {engine} is missing from the manifest bundle."),
            estimated_bytes: None,
            status: InstallStatus::UnsupportedEngine,
            missing_parts: vec![],
            runtime_marker: RuntimeMarkerState::Missing,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: vec![],
        };
    };

    let Ok(plan) = spec.plan(device) else {
        return DescribeReport {
            available: false,
            needed: false,
            reason: format!("No manifest plan defined for {engine} ({device})."),
            estimated_bytes: None,
            status: InstallStatus::UnsupportedDevice,
            missing_parts: vec![],
            runtime_marker: RuntimeMarkerState::Missing,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: vec![],
        };
    };

    if matches!(engine, EngineId::Espeak | EngineId::Supertonic) && !plan.supported {
        return DescribeReport {
            available: false,
            needed: true,
            reason: plan.unsupported_reason.clone(),
            estimated_bytes: None,
            status: InstallStatus::UnsupportedDevice,
            missing_parts: vec![],
            runtime_marker: RuntimeMarkerState::WrongBackend,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: vec![],
        };
    }

    let native_kokoro = engine == EngineId::Kokoro && uses_native_kokoro(&prof.model);
    let (mut runtime_ok, mut runtime_marker, mut runtime_missing) =
        inspect_runtime_fs(&prof.python, spec, device, plan, native_kokoro);

    let mut runtime_probed = false;
    if probe_runtime && runtime_ok && !prof.python.trim().is_empty() {
        let probe_req = if native_kokoro {
            RuntimeRequirement {
                env_name: plan.runtime.env_name.clone(),
                required_imports: vec!["kokoro".into(), "torch".into()],
                required_packages_fs: vec!["kokoro".into(), "torch".into()],
                pip_steps: vec![],
                require_cuda_torch: device == DeviceKind::Cuda,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            }
        } else {
            plan.runtime.clone()
        };
        let outcome = probe.probe_python(Path::new(prof.python.trim()), engine, device, &probe_req);
        if outcome.ok {
            runtime_probed = true;
        } else {
            runtime_ok = false;
            if !outcome.cuda_detail.is_empty() {
                runtime_marker = RuntimeMarkerState::WrongBackend;
            }
            runtime_missing = vec![if outcome.detail.is_empty() {
                format!(
                    "Python runtime probe failed for {} ({})",
                    spec.label, device
                )
            } else {
                outcome.detail
            }];
        }
    }

    let model_inspect = inspect_model_fs(engine, &prof.model, &prof.hf_cache, device, spec, plan);

    if !runtime_ok || !model_inspect.complete {
        let mut all_missing = Vec::new();
        all_missing.extend(runtime_missing.clone());
        all_missing.extend(model_inspect.missing.clone());

        if !model_inspect.complete
            && plan
                .archive
                .as_ref()
                .is_some_and(|a| matches!(a.archive_format, crate::manifest::ArchiveFormat::Msi))
            && !cfg!(windows)
        {
            return DescribeReport {
                available: false,
                needed: true,
                reason: "eSpeak NG MSI installer requires Windows x64; provide pre-extracted espeak-ng-data.".into(),
                estimated_bytes: None,
                status: InstallStatus::UnsupportedPlatform,
                missing_parts: all_missing,
                runtime_marker,
                runtime_probed: false,
                verified: false,
                verification: VerificationLevel::Unverified,
                detected_languages: model_inspect.detected_languages,
            };
        }

        let (status, estimated_bytes, reason) = if !runtime_ok && !model_inspect.complete {
            let est = if model_inspect.missing_bytes > 0 {
                model_inspect.missing_bytes
            } else {
                plan.estimated_bytes()
            };
            (
                InstallStatus::MissingRuntimeAndModel,
                Some(est),
                format!(
                    "Need runtime and model for {} ({}): {}",
                    spec.label,
                    device,
                    all_missing.join("; ")
                ),
            )
        } else if !runtime_ok {
            (
                InstallStatus::MissingRuntime,
                None,
                format!(
                    "Model is present for {}, but isolated Python runtime needs setup: {}",
                    spec.label,
                    runtime_missing.join("; ")
                ),
            )
        } else {
            let est = if model_inspect.missing_bytes > 0 {
                model_inspect.missing_bytes
            } else {
                plan.estimated_bytes()
            };
            let st = if model_inspect.partial_present {
                InstallStatus::IncompleteModel
            } else {
                InstallStatus::MissingModel
            };
            (
                st,
                Some(est),
                format!(
                    "Model {} for {} ({}): {}",
                    if model_inspect.partial_present {
                        "incomplete or corrupt"
                    } else {
                        "missing"
                    },
                    spec.label,
                    device,
                    model_inspect.missing.join("; ")
                ),
            )
        };

        return DescribeReport {
            available: true,
            needed: true,
            reason,
            estimated_bytes,
            status,
            missing_parts: all_missing,
            runtime_marker,
            runtime_probed: false,
            verified: false,
            verification: VerificationLevel::Unverified,
            detected_languages: model_inspect.detected_languages,
        };
    }

    let verification = if runtime_probed {
        VerificationLevel::RuntimeProbed
    } else if runtime_marker == RuntimeMarkerState::Ready {
        VerificationLevel::InstalledMarker
    } else {
        VerificationLevel::UnverifiedFiles
    };

    let clean_lang = target_language.unwrap_or("").trim();
    if engine == EngineId::Omnivoice
        && let Some(vdir) = voice_dir
    {
        let voices = scan_omnivoice_voice_languages(vdir, clean_lang);
        if voices.is_empty() {
            return DescribeReport {
                available: true,
                needed: false,
                reason: "OmniVoice model and runtime are present, but voice preset folder is empty; no model re-download needed.".into(),
                estimated_bytes: Some(0),
                status: InstallStatus::EmptyVoiceCatalog,
                missing_parts: vec![],
                runtime_marker,
                runtime_probed,
                verified: false,
                verification,
                detected_languages: model_inspect.detected_languages,
            };
        }
        if !clean_lang.is_empty() && !voices.iter().any(|l| language_matches(l, clean_lang)) {
            return DescribeReport {
                available: true,
                needed: false,
                reason: format!(
                    "OmniVoice model is present, but no voice preset matches language {clean_lang:?}; no model re-download needed."
                ),
                estimated_bytes: Some(0),
                status: InstallStatus::UnsupportedLanguage,
                missing_parts: vec![],
                runtime_marker,
                runtime_probed,
                verified: false,
                verification,
                detected_languages: voices,
            };
        }
    }

    if !clean_lang.is_empty()
        && !spec.supports_any_language
        && !model_inspect
            .detected_languages
            .iter()
            .any(|l| language_matches(l, clean_lang))
    {
        if engine == EngineId::Espeak
            && let Some(locale) = find_espeak_spec_for_language(clean_lang)
        {
            let desc = format!(
                "language data {} ({}, {}) in espeak-ng-data",
                locale.language,
                locale.dict_name,
                locale.lang_rel.join("/")
            );
            if !cfg!(windows) {
                return DescribeReport {
                    available: false,
                    needed: true,
                    reason: format!(
                        "eSpeak NG bundle lacks {desc}; Windows x64 MSI auto-install unavailable on this OS."
                    ),
                    estimated_bytes: None,
                    status: InstallStatus::UnsupportedPlatform,
                    missing_parts: vec![desc],
                    runtime_marker,
                    runtime_probed,
                    verified: false,
                    verification: VerificationLevel::Unverified,
                    detected_languages: model_inspect.detected_languages,
                };
            }
            return DescribeReport {
                available: true,
                needed: true,
                reason: format!("eSpeak NG bundle is incomplete for {clean_lang}: missing {desc}."),
                estimated_bytes: Some(plan.estimated_bytes()),
                status: InstallStatus::IncompleteModel,
                missing_parts: vec![desc],
                runtime_marker,
                runtime_probed,
                verified: false,
                verification: VerificationLevel::Unverified,
                detected_languages: model_inspect.detected_languages,
            };
        }

        return DescribeReport {
            available: true,
            needed: false,
            reason: format!(
                "{} is installed ({}) and does not support target language {clean_lang:?}; no re-download needed.",
                spec.label,
                model_inspect.detected_languages.join(", ")
            ),
            estimated_bytes: Some(0),
            status: InstallStatus::UnsupportedLanguage,
            missing_parts: vec![],
            runtime_marker,
            runtime_probed,
            verified: false,
            verification,
            detected_languages: model_inspect.detected_languages,
        };
    }

    DescribeReport {
        available: true,
        needed: false,
        reason: format!(
            "{} ({}) runtime and model files are present.",
            spec.label, device
        ),
        estimated_bytes: Some(0),
        status: InstallStatus::Ready,
        missing_parts: vec![],
        runtime_marker,
        runtime_probed,
        verified: false,
        verification,
        detected_languages: model_inspect.detected_languages,
    }
}

/// Performs deep SHA-256, byte-size, and JSON integrity verification of an installed bundle against `bundle`.
pub fn verify_installation(
    bundle: &ManifestBundle,
    engine: EngineId,
    device: DeviceKind,
    profile: &RuntimeProfile,
    probe_runtime: bool,
    probe: &dyn HardwareProbe,
    cancel: &AtomicBool,
) -> Result<VerificationReport> {
    let spec = bundle.engine(engine)?;
    let plan = spec.plan(device)?;
    let native_kokoro = engine == EngineId::Kokoro && uses_native_kokoro(&profile.model);
    let (mut runtime_ok, mut runtime_marker, mut runtime_issues) =
        inspect_runtime_fs(&profile.python, spec, device, plan, native_kokoro);

    if probe_runtime && runtime_ok && !profile.python.trim().is_empty() {
        let outcome = probe.probe_python(
            Path::new(profile.python.trim()),
            engine,
            device,
            &plan.runtime,
        );
        if !outcome.ok {
            runtime_ok = false;
            if !outcome.cuda_detail.is_empty() {
                runtime_marker = RuntimeMarkerState::WrongBackend;
            }
            runtime_issues.push(outcome.detail);
        }
    }

    let mut verified_files = Vec::new();
    let mut missing_files = Vec::new();
    let mut size_mismatches = Vec::new();
    let mut hash_mismatches = Vec::new();
    let mut corrupt_configs = Vec::new();
    let mut missing_bytes = 0u64;

    if !plan.hf_repos.is_empty() {
        let model_dir = Path::new(profile.model.trim());
        let hf_cache = Path::new(profile.hf_cache.trim());
        if let Some(main_repo) = plan.hf_repos.first() {
            verify_artifact_list(
                model_dir,
                &main_repo.files,
                "",
                &mut verified_files,
                &mut missing_files,
                &mut size_mismatches,
                &mut hash_mismatches,
                &mut corrupt_configs,
                &mut missing_bytes,
                cancel,
            )?;
        }
        if let Some(moss_repo) = plan.hf_repos.get(1) {
            let snap = if profile.hf_cache.trim().is_empty() {
                None
            } else {
                hf_repo_snapshot_dir(hf_cache, &moss_repo.repo_id)
            };
            let prefix = format!("{}/", moss_repo.repo_id);
            if let Some(snap_dir) = snap {
                verify_artifact_list(
                    &snap_dir,
                    &moss_repo.files,
                    &prefix,
                    &mut verified_files,
                    &mut missing_files,
                    &mut size_mismatches,
                    &mut hash_mismatches,
                    &mut corrupt_configs,
                    &mut missing_bytes,
                    cancel,
                )?;
            } else {
                for art in &moss_repo.files {
                    missing_files.push(format!("{prefix}{}", art.rel_path));
                    missing_bytes = missing_bytes.saturating_add(art.size_bytes);
                }
            }
        }
    } else if !plan.direct_files.is_empty() {
        let model_dir = Path::new(profile.model.trim());
        verify_artifact_list(
            model_dir,
            &plan.direct_files,
            "",
            &mut verified_files,
            &mut missing_files,
            &mut size_mismatches,
            &mut hash_mismatches,
            &mut corrupt_configs,
            &mut missing_bytes,
            cancel,
        )?;
    } else if plan.archive.is_some() {
        let inspect = inspect_model_fs(
            engine,
            &profile.model,
            &profile.hf_cache,
            device,
            spec,
            plan,
        );
        if inspect.complete {
            verified_files.push(profile.model.clone());
        } else {
            missing_files.extend(inspect.missing);
            missing_bytes = inspect.missing_bytes;
        }
    }

    let model_healthy = missing_files.is_empty()
        && size_mismatches.is_empty()
        && hash_mismatches.is_empty()
        && corrupt_configs.is_empty();
    let healthy = runtime_ok && model_healthy;

    Ok(VerificationReport {
        engine,
        device,
        healthy,
        repairable: plan.supported && !model_healthy,
        runtime_ok,
        runtime_marker,
        runtime_issues,
        verified_files,
        missing_files,
        size_mismatches,
        hash_mismatches,
        corrupt_configs,
        missing_bytes,
    })
}

#[allow(clippy::too_many_arguments)]
fn verify_artifact_list(
    base_dir: &Path,
    artifacts: &[DownloadArtifact],
    label_prefix: &str,
    verified_files: &mut Vec<String>,
    missing_files: &mut Vec<String>,
    size_mismatches: &mut Vec<String>,
    hash_mismatches: &mut Vec<String>,
    corrupt_configs: &mut Vec<String>,
    missing_bytes: &mut u64,
    cancel: &AtomicBool,
) -> Result<()> {
    let dir_ok = !base_dir.as_os_str().is_empty() && extended_fs_path(base_dir).is_dir();
    for art in artifacts {
        let label = format!("{label_prefix}{}", art.rel_path);
        if !dir_ok {
            missing_files.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        let path = safe_join_rel(base_dir, &art.rel_path)?;
        let fs_path = extended_fs_path(&path);
        let Ok(meta) = fs::symlink_metadata(&fs_path) else {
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
            size_mismatches.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        if !artifact_matches_disk(&path, art, cancel)? {
            hash_mismatches.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        if art.rel_path.ends_with(".json")
            && !art.rel_path.ends_with("tokenizer.json")
            && !is_valid_json_dict(&path)
        {
            corrupt_configs.push(label);
            *missing_bytes = missing_bytes.saturating_add(art.size_bytes);
            continue;
        }
        verified_files.push(label);
    }
    Ok(())
}

pub(crate) fn inspect_runtime_fs(
    python_str: &str,
    spec: &EngineSpec,
    device: DeviceKind,
    plan: &EngineDevicePlan,
    native_kokoro: bool,
) -> (bool, RuntimeMarkerState, Vec<String>) {
    let trimmed = python_str.trim();
    if trimmed.is_empty() {
        return (
            false,
            RuntimeMarkerState::Missing,
            vec![format!("Python runtime for {}", spec.label)],
        );
    }
    let py_path = Path::new(trimmed);
    if !extended_fs_path(py_path).is_file() {
        return (
            false,
            RuntimeMarkerState::Missing,
            vec![format!("Python runtime for {}", spec.label)],
        );
    }

    let (marker_state, marker_device) = read_runtime_marker(py_path);
    match marker_state {
        RuntimeMarkerState::Incomplete => {
            return (
                false,
                RuntimeMarkerState::Incomplete,
                vec![format!("Incomplete Python runtime for {}", spec.label)],
            );
        }
        RuntimeMarkerState::Corrupt => {
            return (
                false,
                RuntimeMarkerState::Corrupt,
                vec![format!("Corrupt installer marker for {}", spec.label)],
            );
        }
        RuntimeMarkerState::Ready
            if device == DeviceKind::Cuda && marker_device.as_deref() == Some("cpu") =>
        {
            return (
                false,
                RuntimeMarkerState::WrongBackend,
                vec![format!(
                    "Python runtime for {} is CPU-only, cannot run CUDA",
                    spec.label
                )],
            );
        }
        _ => {}
    }

    let packages: Vec<String> = if native_kokoro {
        vec!["kokoro".into(), "torch".into()]
    } else {
        plan.runtime.required_packages_fs.clone()
    };

    let require_cuda_torch =
        plan.runtime.require_cuda_torch || (native_kokoro && device == DeviceKind::Cuda);
    let require_cuda_ort = !native_kokoro && plan.runtime.require_cuda_ort;

    let (_, missing_pkgs, wrong_backend) =
        inspect_site_packages_fs(py_path, &packages, require_cuda_torch, require_cuda_ort);

    if !missing_pkgs.is_empty() {
        let marker = if marker_state == RuntimeMarkerState::Ready {
            RuntimeMarkerState::Corrupt
        } else {
            RuntimeMarkerState::Missing
        };
        return (
            false,
            marker,
            vec![format!(
                "Missing Python packages for {}: {}",
                spec.label,
                missing_pkgs.join(", ")
            )],
        );
    }

    if wrong_backend {
        return (
            false,
            RuntimeMarkerState::WrongBackend,
            vec![format!(
                "Installed Python runtime for {} does not have CUDA support",
                spec.label
            )],
        );
    }

    let final_marker = if marker_state == RuntimeMarkerState::Ready {
        RuntimeMarkerState::Ready
    } else {
        RuntimeMarkerState::Unmanaged
    };
    (true, final_marker, vec![])
}

fn read_runtime_marker(python_path: &Path) -> (RuntimeMarkerState, Option<String>) {
    let Some(scripts_dir) = python_path.parent() else {
        return (RuntimeMarkerState::Unmanaged, None);
    };
    let Some(env_dir) = scripts_dir.parent() else {
        return (RuntimeMarkerState::Unmanaged, None);
    };
    if extended_fs_path(&env_dir.join(incomplete_marker_name())).is_file() {
        return (RuntimeMarkerState::Incomplete, None);
    }
    let ready_file = env_dir.join(ready_marker_name());
    if !extended_fs_path(&ready_file).is_file() {
        return (RuntimeMarkerState::Unmanaged, None);
    }
    let Ok(raw) = fs::read_to_string(extended_fs_path(&ready_file)) else {
        return (RuntimeMarkerState::Corrupt, None);
    };
    #[derive(Deserialize)]
    struct ReadyMarker {
        engine: Option<String>,
        device: Option<String>,
    }
    let Ok(parsed) = serde_json::from_str::<ReadyMarker>(&raw) else {
        return (RuntimeMarkerState::Corrupt, None);
    };
    let eng_ok = parsed
        .engine
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty());
    let dev_ok = matches!(parsed.device.as_deref(), Some("cpu") | Some("cuda"));
    if !eng_ok || !dev_ok {
        return (RuntimeMarkerState::Corrupt, None);
    }
    (RuntimeMarkerState::Ready, parsed.device)
}

struct ModelFsInspection {
    complete: bool,
    partial_present: bool,
    missing: Vec<String>,
    missing_bytes: u64,
    detected_languages: Vec<String>,
}

fn inspect_model_fs(
    engine: EngineId,
    model_str: &str,
    hf_cache_str: &str,
    device: DeviceKind,
    spec: &EngineSpec,
    plan: &EngineDevicePlan,
) -> ModelFsInspection {
    match engine {
        EngineId::Vieneu => inspect_vieneu_fs(model_str, hf_cache_str, device, spec, plan),
        EngineId::Kokoro => inspect_kokoro_fs(model_str, plan),
        EngineId::Omnivoice => inspect_omnivoice_fs(model_str, spec, plan),
        EngineId::Espeak => inspect_espeak_fs(model_str, plan),
        EngineId::Supertonic => inspect_supertonic_fs(model_str, spec, plan),
    }
}

fn inspect_vieneu_fs(
    model_str: &str,
    hf_cache_str: &str,
    device: DeviceKind,
    spec: &EngineSpec,
    plan: &EngineDevicePlan,
) -> ModelFsInspection {
    let model_repo = &plan.hf_repos[0];
    let moss_repo = &plan.hf_repos[1];
    let mut missing = Vec::new();
    let mut has_any = false;
    let mut missing_bytes = 0u64;
    let mut model_ok = false;

    let model_dir = Path::new(model_str.trim());
    if model_str.trim().is_empty() || !extended_fs_path(model_dir).is_dir() {
        missing.push("VieNeu v3 Turbo model directory".into());
        missing_bytes += model_repo.total_bytes();
    } else {
        has_any = true;
        if device == DeviceKind::Cpu {
            let onnx_sub = if extended_fs_path(&model_dir.join("onnx_update")).is_dir() {
                Some(model_dir.join("onnx_update"))
            } else if extended_fs_path(&model_dir.join("onnx_int8")).is_dir() {
                Some(model_dir.join("onnx_int8"))
            } else {
                None
            };
            if let Some(sub) = onnx_sub {
                let missing_files: Vec<&str> = VIENEU_ONNX_REQUIRED
                    .iter()
                    .copied()
                    .filter(|rel| !file_nonempty(&sub.join(rel)))
                    .collect();
                if !missing_files.is_empty() {
                    missing.push(format!(
                        "Missing VieNeu ONNX files ({})",
                        missing_files.join(", ")
                    ));
                    missing_bytes += missing_bytes_for_repo(model_dir, model_repo, &[]);
                } else {
                    let mut bad_cfg = Vec::new();
                    if !is_valid_json_dict(&sub.join("config.json")) {
                        bad_cfg.push("onnx_update/config.json");
                    }
                    if extended_fs_path(&model_dir.join("config.json")).exists()
                        && !is_valid_json_dict(&model_dir.join("config.json"))
                    {
                        bad_cfg.push("config.json");
                    }
                    if bad_cfg.is_empty() {
                        model_ok = true;
                    } else {
                        missing.push(format!("Corrupt VieNeu config ({})", bad_cfg.join(", ")));
                        missing_bytes += missing_bytes_for_repo(model_dir, model_repo, &bad_cfg);
                    }
                }
            } else {
                missing.push("VieNeu CPU ONNX directory (onnx_update)".into());
                missing_bytes += model_repo.total_bytes();
            }
        } else {
            let missing_files: Vec<&str> = VIENEU_CUDA_REQUIRED
                .iter()
                .copied()
                .filter(|rel| !file_nonempty(&model_dir.join(rel)))
                .collect();
            if !missing_files.is_empty() {
                missing.push(format!(
                    "Missing VieNeu CUDA files ({})",
                    missing_files.join(", ")
                ));
                missing_bytes += missing_bytes_for_repo(model_dir, model_repo, &[]);
            } else {
                let mut bad_cfg = Vec::new();
                for rel in ["update/config.json", "update/tokenizer_config.json"] {
                    if !is_valid_json_dict(&model_dir.join(rel)) {
                        bad_cfg.push(rel);
                    }
                }
                if bad_cfg.is_empty() {
                    model_ok = true;
                } else {
                    missing.push(format!(
                        "Corrupt VieNeu CUDA config ({})",
                        bad_cfg.join(", ")
                    ));
                    missing_bytes += missing_bytes_for_repo(model_dir, model_repo, &bad_cfg);
                }
            }
        }
    }

    let mut cache_ok = false;
    let hf_cache = Path::new(hf_cache_str.trim());
    if hf_cache_str.trim().is_empty() || !extended_fs_path(hf_cache).is_dir() {
        missing.push(format!("Hugging Face cache ({})", moss_repo.repo_id));
        missing_bytes += moss_repo.total_bytes();
    } else {
        has_any = true;
        if let Some(snap) = hf_repo_snapshot_dir(hf_cache, &moss_repo.repo_id) {
            let req = if device == DeviceKind::Cpu {
                MOSS_ONNX_REQUIRED
            } else {
                MOSS_PYTORCH_REQUIRED
            };
            let miss: Vec<&str> = req
                .iter()
                .copied()
                .filter(|rel| !file_nonempty(&snap.join(rel)))
                .collect();
            if !miss.is_empty() {
                missing.push(format!(
                    "Incomplete {} ({})",
                    moss_repo.repo_id,
                    miss.join(", ")
                ));
                missing_bytes += missing_bytes_for_repo(&snap, moss_repo, &[]);
            } else {
                let corrupt = if device == DeviceKind::Cuda {
                    !is_valid_json_dict(&snap.join("config.json"))
                } else {
                    extended_fs_path(&snap.join("codec_browser_onnx_meta.json")).exists()
                        && !is_valid_json_dict(&snap.join("codec_browser_onnx_meta.json"))
                };
                if corrupt {
                    missing.push(format!("Corrupt {} config JSON", moss_repo.repo_id));
                    missing_bytes += missing_bytes_for_repo(
                        &snap,
                        moss_repo,
                        &["config.json", "codec_browser_onnx_meta.json"],
                    );
                } else {
                    cache_ok = true;
                }
            }
        } else {
            missing.push(format!("Missing {} in HF cache", moss_repo.repo_id));
            missing_bytes += moss_repo.total_bytes();
        }
    }

    let complete = model_ok && cache_ok;
    ModelFsInspection {
        complete,
        partial_present: has_any,
        missing,
        missing_bytes: if complete { 0 } else { missing_bytes },
        detected_languages: if complete {
            spec.languages.clone()
        } else {
            vec![]
        },
    }
}

pub(crate) fn uses_native_kokoro(model_path: &str) -> bool {
    let trimmed = model_path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let model = Path::new(trimmed);
    if !extended_fs_path(&model.join("config.json")).is_file()
        || !extended_fs_path(&model.join("voices")).is_dir()
    {
        return false;
    }
    let has_onnx = extended_fs_path(&model.join("model.onnx")).is_file()
        || extended_fs_path(&model.join("model.int8.onnx")).is_file();
    if has_onnx
        && extended_fs_path(&model.join("voices.bin")).is_file()
        && extended_fs_path(&model.join("tokens.txt")).is_file()
    {
        return false;
    }
    fs::read_dir(extended_fs_path(model))
        .ok()
        .is_some_and(|entries| {
            entries.flatten().any(|e| {
                let p = e.path();
                p.extension().is_some_and(|ext| ext == "pth") && p.is_file()
            })
        })
}

#[test]
fn native_kokoro_requires_a_lowercase_pth_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("config.json"), b"{}").unwrap();
    fs::create_dir(path.join("voices")).unwrap();
    fs::create_dir(path.join("empty.pth")).unwrap();
    fs::write(path.join("upper.PTH"), []).unwrap();
    assert!(!uses_native_kokoro(path.to_str().unwrap()));
    fs::write(path.join("model.pth"), []).unwrap();
    assert!(uses_native_kokoro(path.to_str().unwrap()));
}

fn inspect_kokoro_fs(model_str: &str, plan: &EngineDevicePlan) -> ModelFsInspection {
    let model_dir = Path::new(model_str.trim());
    if model_str.trim().is_empty() || !extended_fs_path(model_dir).is_dir() {
        return ModelFsInspection {
            complete: false,
            partial_present: false,
            missing: vec!["Kokoro ONNX model directory".into()],
            missing_bytes: plan.estimated_bytes(),
            detected_languages: vec![],
        };
    }

    let onnx_file = if extended_fs_path(&model_dir.join("model.onnx")).is_file() {
        model_dir.join("model.onnx")
    } else {
        model_dir.join("model.int8.onnx")
    };
    let voices_bin = model_dir.join("voices.bin");
    let tokens_txt = model_dir.join("tokens.txt");

    if file_nonempty(&onnx_file) && file_nonempty(&voices_bin) && file_nonempty(&tokens_txt) {
        let langs = detect_kokoro_onnx_languages(model_dir, &onnx_file);
        return ModelFsInspection {
            complete: true,
            partial_present: true,
            missing: vec![],
            missing_bytes: 0,
            detected_languages: langs,
        };
    }

    // Native PyTorch Kokoro fallback
    let has_pth = fs::read_dir(extended_fs_path(model_dir))
        .ok()
        .is_some_and(|entries| {
            entries.flatten().any(|e| {
                let p = e.path();
                p.extension().is_some_and(|ext| ext == "pth") && file_nonempty(&p)
            })
        });
    let has_pt = fs::read_dir(extended_fs_path(&model_dir.join("voices")))
        .ok()
        .is_some_and(|entries| {
            entries.flatten().any(|e| {
                let p = e.path();
                p.extension().is_some_and(|ext| ext == "pt") && file_nonempty(&p)
            })
        });
    if is_valid_json_dict(&model_dir.join("config.json")) && has_pth && has_pt {
        return ModelFsInspection {
            complete: true,
            partial_present: true,
            missing: vec![],
            missing_bytes: 0,
            detected_languages: vec!["en-US".into(), "en-GB".into()],
        };
    }

    let has_any = fs::read_dir(extended_fs_path(model_dir))
        .ok()
        .is_some_and(|mut it| it.next().is_some());
    ModelFsInspection {
        complete: false,
        partial_present: has_any,
        missing: vec!["Kokoro ONNX files (model.onnx, voices.bin, tokens.txt)".into()],
        missing_bytes: plan.estimated_bytes(),
        detected_languages: vec![],
    }
}

fn inspect_omnivoice_fs(
    model_str: &str,
    spec: &EngineSpec,
    plan: &EngineDevicePlan,
) -> ModelFsInspection {
    let model_dir = Path::new(model_str.trim());
    if model_str.trim().is_empty() || !extended_fs_path(model_dir).is_dir() {
        return ModelFsInspection {
            complete: false,
            partial_present: false,
            missing: vec!["OmniVoice model directory".into()],
            missing_bytes: plan.estimated_bytes(),
            detected_languages: vec![],
        };
    }

    let miss_files: Vec<&str> = OMNIVOICE_REQUIRED_FILES
        .iter()
        .copied()
        .filter(|rel| !file_nonempty(&model_dir.join(rel)))
        .collect();
    let bad_cfg: Vec<&str> = OMNIVOICE_JSON_FILES
        .iter()
        .copied()
        .filter(|rel| {
            extended_fs_path(&model_dir.join(rel)).exists()
                && !is_valid_json_dict(&model_dir.join(rel))
        })
        .collect();

    if miss_files.is_empty() && bad_cfg.is_empty() {
        return ModelFsInspection {
            complete: true,
            partial_present: true,
            missing: vec![],
            missing_bytes: 0,
            detected_languages: spec.languages.clone(),
        };
    }

    let mut bad_set: HashSet<&str> = HashSet::new();
    bad_set.extend(miss_files.iter().copied());
    bad_set.extend(bad_cfg.iter().copied());
    let mut missing_bytes = 0u64;
    for art in &plan.direct_files {
        if bad_set.contains(art.rel_path.as_str()) || !file_nonempty(&model_dir.join(&art.rel_path))
        {
            missing_bytes += art.size_bytes;
        }
    }
    if missing_bytes == 0 {
        missing_bytes = plan.estimated_bytes();
    }

    let mut issues = Vec::new();
    if !miss_files.is_empty() {
        issues.push(format!(
            "Missing OmniVoice files ({})",
            miss_files.join(", ")
        ));
    }
    if !bad_cfg.is_empty() {
        issues.push(format!("Corrupt OmniVoice JSON ({})", bad_cfg.join(", ")));
    }
    let has_any = fs::read_dir(extended_fs_path(model_dir))
        .ok()
        .is_some_and(|mut it| it.next().is_some());

    ModelFsInspection {
        complete: false,
        partial_present: has_any,
        missing: issues,
        missing_bytes,
        detected_languages: vec![],
    }
}

fn inspect_espeak_fs(model_str: &str, plan: &EngineDevicePlan) -> ModelFsInspection {
    let model_dir = Path::new(model_str.trim());
    if model_str.trim().is_empty() || !extended_fs_path(model_dir).is_dir() {
        return ModelFsInspection {
            complete: false,
            partial_present: false,
            missing: vec!["eSpeak NG directory (espeak-ng + espeak-ng-data)".into()],
            missing_bytes: plan.estimated_bytes(),
            detected_languages: vec![],
        };
    }

    let has_bin = [
        model_dir.to_path_buf(),
        model_dir.join("bin"),
        model_dir.join("lib"),
        model_dir.join("eSpeak NG"),
        model_dir.join("eSpeak NG").join("bin"),
    ]
    .iter()
    .any(|base| {
        [
            "espeak-ng.exe",
            "espeak-ng",
            "libespeak-ng.dll",
            "espeak-ng.dll",
            "libespeak-ng.so",
            "libespeak-ng.so.1",
            "libespeak-ng.dylib",
        ]
        .iter()
        .any(|name| file_nonempty(&base.join(name)))
    });

    let data_dir = [
        model_dir.join("espeak-ng-data"),
        model_dir.join("eSpeak NG").join("espeak-ng-data"),
    ]
    .into_iter()
    .find(|d| extended_fs_path(d).is_dir());

    let mut missing = Vec::new();
    if !has_bin {
        missing.push("espeak-ng executable or library".into());
    }
    let mut langs = Vec::new();
    match data_dir {
        None => missing.push("espeak-ng-data directory".into()),
        Some(data) => {
            let missing_core: Vec<&str> = ESPEAK_REQUIRED_DATA_FILES
                .iter()
                .copied()
                .filter(|f| !file_nonempty(&data.join(f)))
                .collect();
            if !missing_core.is_empty() {
                missing.push(format!("espeak-ng-data ({})", missing_core.join(", ")));
            }
            for locale in ESPEAK_LOCALE_SPECS {
                let mut lang_path = data.clone();
                for seg in locale.lang_rel {
                    lang_path.push(seg);
                }
                if file_nonempty(&data.join(locale.dict_name)) && file_nonempty(&lang_path) {
                    langs.push(locale.language.to_string());
                }
            }
            if langs.is_empty() {
                missing.push("espeak-ng-data language dictionary files".into());
            }
        }
    }

    let has_any = fs::read_dir(extended_fs_path(model_dir))
        .ok()
        .is_some_and(|mut it| it.next().is_some());

    let complete = missing.is_empty();
    ModelFsInspection {
        complete,
        partial_present: has_any,
        missing,
        missing_bytes: if complete { 0 } else { plan.estimated_bytes() },
        detected_languages: if complete { langs } else { vec![] },
    }
}

fn inspect_supertonic_fs(
    model_str: &str,
    spec: &EngineSpec,
    plan: &EngineDevicePlan,
) -> ModelFsInspection {
    let model_dir = Path::new(model_str.trim());
    if model_str.trim().is_empty() || !extended_fs_path(model_dir).is_dir() {
        return ModelFsInspection {
            complete: false,
            partial_present: false,
            missing: vec!["Supertonic 3 ONNX directory".into()],
            missing_bytes: plan.estimated_bytes(),
            detected_languages: vec![],
        };
    }

    let miss_files: Vec<&str> = SUPERTONIC_CORE_REQUIRED
        .iter()
        .copied()
        .filter(|rel| !file_nonempty(&model_dir.join(rel)))
        .collect();
    let bad_cfg: Vec<&str> = SUPERTONIC_JSON_FILES
        .iter()
        .copied()
        .filter(|rel| {
            extended_fs_path(&model_dir.join(rel)).exists()
                && !is_valid_json_dict(&model_dir.join(rel))
        })
        .collect();
    let has_stock = SUPERTONIC_STOCK_PRESET_PATHS
        .iter()
        .any(|(_, rel)| file_nonempty(&model_dir.join(rel)));

    if miss_files.is_empty() && bad_cfg.is_empty() && has_stock {
        return ModelFsInspection {
            complete: true,
            partial_present: true,
            missing: vec![],
            missing_bytes: 0,
            detected_languages: spec.languages.clone(),
        };
    }

    let mut issues = Vec::new();
    if !miss_files.is_empty() {
        issues.push(format!(
            "Missing Supertonic 3 files ({})",
            miss_files.join(", ")
        ));
    }
    if !bad_cfg.is_empty() {
        issues.push(format!(
            "Corrupt Supertonic 3 JSON ({})",
            bad_cfg.join(", ")
        ));
    }
    if !has_stock {
        issues.push("Missing Supertonic 3 stock voice presets (voice_styles/F1..M5)".into());
    }

    let mut missing_bytes = 0u64;
    for art in &plan.direct_files {
        if !file_nonempty(&model_dir.join(&art.rel_path)) {
            missing_bytes += art.size_bytes;
        }
    }
    if missing_bytes == 0 {
        missing_bytes = plan.estimated_bytes();
    }

    let has_any = fs::read_dir(extended_fs_path(model_dir))
        .ok()
        .is_some_and(|mut it| it.next().is_some());

    ModelFsInspection {
        complete: false,
        partial_present: has_any,
        missing: issues,
        missing_bytes,
        detected_languages: vec![],
    }
}

fn missing_bytes_for_repo(base_dir: &Path, repo: &HfRepoManifest, bad_paths: &[&str]) -> u64 {
    let mut sum = 0u64;
    for item in &repo.files {
        if bad_paths.contains(&item.rel_path.as_str())
            || !file_nonempty(&base_dir.join(&item.rel_path))
        {
            sum += item.size_bytes;
        }
    }
    if sum == 0 { repo.total_bytes() } else { sum }
}

#[test]
fn snapshot_fallback_ignores_files_and_prefers_the_main_revision() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("models--org--name");
    let snaps = repo.join("snapshots");
    let rev = "f".repeat(40);
    fs::create_dir_all(snaps.join(&rev)).unwrap();
    fs::create_dir(snaps.join("b")).unwrap();
    fs::write(snaps.join("a"), []).unwrap();
    let find = || hf_repo_snapshot_dir(root.path(), "org/name").unwrap();
    assert_eq!(find().file_name().unwrap(), "b");
    fs::create_dir(repo.join("refs")).unwrap();
    fs::write(repo.join("refs/main"), &rev).unwrap();
    assert_eq!(find().file_name().unwrap(), rev.as_str());
}

pub(crate) fn hf_repo_snapshot_dir(hf_cache: &Path, repo_id: &str) -> Option<PathBuf> {
    let (org, name) = repo_id.split_once('/')?;
    let repo_dir = hf_cache.join(format!("models--{org}--{name}"));
    let ref_file = repo_dir.join("refs").join("main");
    if let Ok(rev) = fs::read_to_string(extended_fs_path(&ref_file)) {
        let rev = rev.trim();
        if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            let snap = repo_dir.join("snapshots").join(rev);
            if extended_fs_path(&snap).is_dir() {
                return Some(snap);
            }
        }
    }
    let snaps = repo_dir.join("snapshots");
    if let Ok(entries) = fs::read_dir(extended_fs_path(&snaps)) {
        let mut best: Option<PathBuf> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if best.as_ref().is_none_or(|current| path < *current) && path.is_dir() {
                best = Some(path);
            }
        }
        return best;
    }
    None
}

// A successful report only needs the first match. On failure the caller
// still reports every detected language in directory order.
fn scan_omnivoice_voice_languages(voice_dir: &Path, target: &str) -> Vec<String> {
    let mut langs = Vec::new();
    let Ok(entries) = fs::read_dir(extended_fs_path(voice_dir)) else {
        return langs;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let has_ref = extended_fs_path(&dir.join("reference.wav")).is_file();
        let voice_json = dir.join("voice.json");
        if !has_ref || !extended_fs_path(&voice_json).is_file() {
            continue;
        }
        #[derive(Deserialize)]
        struct VoiceMeta {
            language: Option<String>,
        }
        if let Ok(raw) = fs::read_to_string(extended_fs_path(&voice_json))
            && let Ok(meta) = serde_json::from_str::<VoiceMeta>(&raw)
            && let Some(lang) = meta.language
        {
            let trimmed = lang.trim().to_string();
            if !trimmed.is_empty() {
                let found = target.is_empty() || language_matches(&trimmed, target);
                langs.push(trimmed);
                if found {
                    break;
                }
            }
        }
    }
    langs
}

#[test]
fn voice_scan_keeps_all_languages_for_an_unsupported_request() {
    let dir = tempfile::tempdir().unwrap();
    for language in ["vi-VN", "en-US", "fr"] {
        let folder = dir.path().join(language);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("reference.wav"), []).unwrap();
        fs::write(
            folder.join("voice.json"),
            format!(r#"{{"language":"{language}"}}"#),
        )
        .unwrap();
    }
    let scan = |lang| scan_omnivoice_voice_languages(dir.path(), lang);
    assert_eq!(scan("").len(), 1);
    assert!(scan("vi").last().is_some_and(|s| s == "vi-VN"));
    let mut languages = scan("de");
    languages.sort();
    assert_eq!(languages, ["en-US", "fr", "vi-VN"]);
}

fn detect_kokoro_onnx_languages(model_dir: &Path, onnx_file: &Path) -> Vec<String> {
    let mut langs = Vec::new();
    if let Some(speaker_names) = read_onnx_metadata_key(onnx_file, "speaker_names") {
        for speaker in speaker_names.split(',') {
            let s = speaker.trim();
            if let Some(prefix) = s.chars().next() {
                let lang = match prefix.to_ascii_lowercase() {
                    'a' => Some("en-US"),
                    'b' => Some("en-GB"),
                    'e' => Some("es"),
                    'f' => Some("fr"),
                    'h' => Some("hi"),
                    'i' => Some("it"),
                    'j' => Some("ja"),
                    'p' => Some("pt-BR"),
                    'z' => Some("zh"),
                    _ => None,
                };
                if let Some(l) = lang
                    && !langs.iter().any(|existing| existing == l)
                {
                    langs.push(l.to_string());
                }
            }
        }
    }
    if langs.is_empty() {
        if let Ok(entries) = fs::read_dir(extended_fs_path(model_dir)) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("lexicon") && name.ends_with(".txt") {
                    if name.contains("us-en") && !langs.iter().any(|l| l == "en-US") {
                        langs.push("en-US".into());
                    } else if name.contains("gb-en") && !langs.iter().any(|l| l == "en-GB") {
                        langs.push("en-GB".into());
                    } else if name.contains("zh") && !langs.iter().any(|l| l == "zh") {
                        langs.push("zh".into());
                    }
                }
            }
        }
        if langs.is_empty() {
            langs.push("en-US".into());
        }
    }
    langs
}

/// Minimal ONNX protobuf metadata reader extracting a StringStringEntryProto value without loading weights.
fn read_onnx_metadata_key(onnx_path: &Path, target_key: &str) -> Option<String> {
    let mut file = File::open(extended_fs_path(onnx_path)).ok()?;
    let mut buf = Vec::new();
    // Metadata sits near the end or in small synthetic files; cap read to 8 MiB for safety in inspect.
    let len = file.metadata().ok()?.len();
    if len > 8 * 1024 * 1024 {
        return None;
    }
    file.read_to_end(&mut buf).ok()?;
    let mut pos = 0usize;
    while pos < buf.len() {
        let tag = read_varint_slice(&buf, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        match wire_type {
            0 => {
                read_varint_slice(&buf, &mut pos)?;
            }
            2 => {
                let len = read_varint_slice(&buf, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                let slice = buf.get(pos..end)?;
                pos = end;
                if field_num == 14 {
                    // ModelProto.metadata_props (field 14): key=1, value=2
                    if let Some((k, v)) = parse_pb_kv(slice)
                        && k == target_key
                    {
                        return Some(v);
                    }
                }
            }
            _ => return None,
        }
    }
    None
}

fn parse_pb_kv(slice: &[u8]) -> Option<(String, String)> {
    let mut pos = 0usize;
    let mut key = String::new();
    let mut val = String::new();
    while pos < slice.len() {
        let tag = read_varint_slice(slice, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if wire_type != 2 {
            return None;
        }
        let len = read_varint_slice(slice, &mut pos)? as usize;
        let end = pos.checked_add(len)?;
        let bytes = slice.get(pos..end)?;
        pos = end;
        if field_num == 1 {
            key = String::from_utf8_lossy(bytes).into_owned();
        } else if field_num == 2 {
            val = String::from_utf8_lossy(bytes).into_owned();
        }
    }
    Some((key, val))
}

fn read_varint_slice(slice: &[u8], pos: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut val = 0u64;
    while *pos < slice.len() {
        let b = slice[*pos];
        *pos += 1;
        val |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
    None
}

fn find_espeak_spec_for_language(
    target_lang: &str,
) -> Option<&'static crate::manifest::EspeakLocaleSpec> {
    ESPEAK_LOCALE_SPECS
        .iter()
        .find(|spec| language_matches(spec.language, target_lang))
}

/// Language matching compatible with `tts_installer.py` and `reader-speech` (`cmn` <-> `zh`).
pub fn language_matches(voice_lang: &str, requested_lang: &str) -> bool {
    let v = normalize_lang_parts(voice_lang);
    let r = normalize_lang_parts(requested_lang);
    if v.first().is_none_or(String::is_empty) || r.first().is_none_or(String::is_empty) {
        return false;
    }
    if v[0] != r[0] {
        return false;
    }
    if v.len() == 1 || r.len() == 1 {
        return true;
    }
    v[1..] == r[1..]
}

fn normalize_lang_parts(tag: &str) -> Vec<String> {
    let norm = tag.trim().replace('_', "-").to_ascii_lowercase();
    let parts: Vec<String> = norm.split('-').map(str::to_string).collect();
    if parts.first().is_some_and(|p| p == "cmn") {
        return vec!["zh".into()];
    }
    if parts.len() >= 2 && parts[0] == "zh" && parts[1] == "cmn" {
        return vec!["zh".into()];
    }
    parts
}

pub(crate) fn file_nonempty(path: &Path) -> bool {
    let fs_path = extended_fs_path(path);
    fs::symlink_metadata(&fs_path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub(crate) fn is_valid_json_dict(path: &Path) -> bool {
    let fs_path = extended_fs_path(path);
    let Ok(meta) = fs::symlink_metadata(&fs_path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > 2 * 1024 * 1024 {
        return false;
    }
    let Ok(raw) = fs::read_to_string(&fs_path) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&raw).is_ok_and(|v| v.is_object())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::StaticHardwareProbe;
    use tempfile::TempDir;

    fn make_fake_venv(env_dir: &Path, packages: &[&str]) -> PathBuf {
        let py = if cfg!(windows) {
            env_dir.join("Scripts/python.exe")
        } else {
            env_dir.join("bin/python")
        };
        fs::create_dir_all(py.parent().unwrap()).unwrap();
        fs::write(&py, b"fake-python").unwrap();
        fs::write(env_dir.join("pyvenv.cfg"), b"home = C:/Python312\n").unwrap();
        let sp = if cfg!(windows) {
            env_dir.join("Lib/site-packages")
        } else {
            env_dir.join("lib/python3.12/site-packages")
        };
        fs::create_dir_all(&sp).unwrap();
        for pkg in packages {
            let dir = sp.join(pkg.replace('-', "_"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("__init__.py"), b"").unwrap();
        }
        py
    }

    #[test]
    fn direct_model_discovery_preserves_prefix_rules_and_path_order() {
        let tmp = TempDir::new().unwrap();
        let models = tmp.path();
        for name in ["VieNeu-0", "KOKORO-0"] {
            fs::write(models.join(name), b"").unwrap();
        }
        fs::create_dir(models.join("VIENEU-1")).unwrap();
        fs::create_dir(models.join("models--org--Kokoro")).unwrap();
        assert_eq!(find_direct_vieneu_dir(models), None);
        assert_eq!(find_kokoro_dir(models), None);

        for name in ["VieNeu-z", "VieNeu-a", "kokoro-a", "KoKoRo-z"] {
            fs::create_dir(models.join(name)).unwrap();
        }

        assert_eq!(
            find_direct_vieneu_dir(models),
            Some(models.join("VieNeu-a"))
        );
        assert_eq!(find_kokoro_dir(models), Some(models.join("KoKoRo-z")));
    }

    #[test]
    fn describe_distinguishes_empty_omni_catalog_and_missing_model() {
        let tmp = TempDir::new().unwrap();
        let bundle = ManifestBundle::builtin();
        let probe = StaticHardwareProbe::cpu_only(10_000_000_000);

        let omni_py = make_fake_venv(
            &tmp.path().join("omnivoice"),
            &[
                "omnivoice",
                "torch",
                "transformers",
                "safetensors",
                "soundfile",
            ],
        );
        let omni_model = tmp.path().join("models/OmniVoice");
        for art in &bundle
            .engine(EngineId::Omnivoice)
            .unwrap()
            .plan(DeviceKind::Cpu)
            .unwrap()
            .direct_files
        {
            let target = omni_model.join(&art.rel_path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(
                &target,
                if art.rel_path.ends_with(".json") {
                    b"{}".as_slice()
                } else {
                    b"weights".as_slice()
                },
            )
            .unwrap();
        }
        let voice_dir = tmp.path().join("omnivoice-voices");
        fs::create_dir_all(&voice_dir).unwrap();

        let prof = RuntimeProfile {
            python: omni_py.display().to_string(),
            model: omni_model.display().to_string(),
            hf_cache: String::new(),
            device: "cpu".into(),
        };
        let empty = describe_install(
            &bundle,
            "omnivoice",
            DescribeQuery {
                profile: Some(&prof),
                voice_dir: Some(&voice_dir),
                target_language: Some("vi"),
                ..Default::default()
            },
            &probe,
        );
        assert!(!empty.needed);
        assert_eq!(empty.status, InstallStatus::EmptyVoiceCatalog);

        // Remove one file -> incomplete_model with exact missing file bytes
        fs::remove_file(omni_model.join("audio_tokenizer/model.safetensors")).unwrap();
        let partial = describe_install(
            &bundle,
            "omnivoice",
            DescribeQuery {
                profile: Some(&prof),
                voice_dir: Some(&voice_dir),
                ..Default::default()
            },
            &probe,
        );
        assert!(partial.needed);
        assert_eq!(partial.status, InstallStatus::IncompleteModel);
        assert_eq!(partial.estimated_bytes, Some(805_665_628));
    }

    #[test]
    fn language_matching_covers_cmn_zh_and_regions() {
        assert!(language_matches("en-US", "en"));
        assert!(language_matches("cmn", "zh"));
        assert!(language_matches("zh-cmn", "zh"));
        assert!(!language_matches("en-US", "en-GB"));
        assert!(!language_matches("vi", "en"));
    }
}
