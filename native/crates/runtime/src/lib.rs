//! Safe Windows user-local speech runtime and model packaging/install manager (M6).
//!
//! Provides verified curated manifests, strict official-host download/redirect policies,
//! resumable SHA-256-verified transfers, CPU/CUDA hardware detection, Windows disk space checks,
//! safe archive extraction (`.tar.gz`, `.tar.bz2`, `.msi`), zero-network status inspection,
//! deep digest verification, and surgical bundle repair.

pub mod archive;
pub mod bzip2;
pub mod download;
pub mod error;
pub mod hardware;
pub mod inspect;
pub mod install;
pub mod manifest;
pub mod paths;

pub use archive::{
    MAX_ARCHIVE_EXTRACTED_BYTES, MAX_ARCHIVE_MEMBERS, MsiExtractor, WindowsMsiExtractor,
    safe_extract_archive, safe_extract_tar_reader,
};
pub use download::{
    DownloadConfig, ProgressCallback, ProgressEvent, ProgressPhase, artifact_matches_disk,
    download_artifact_resumable, sha256_file_cancellable,
};
pub use error::{Result, RuntimeError};
pub use hardware::{
    CpuInfo, DEFAULT_DISK_SAFETY_MARGIN_BYTES, DeviceRecommendation, DiskSpaceInfo, GpuDeviceInfo,
    HardwareCapabilities, HardwareProbe, PythonProbeOutcome, StaticHardwareProbe,
    SystemHardwareProbe, detect_system_hardware, ensure_sufficient_disk_space, query_disk_space,
    recommend_device,
};
pub use inspect::{
    DescribeQuery, DescribeReport, InstallStatus, RuntimeMarkerState, RuntimeProfile,
    VerificationLevel, VerificationReport, describe_install, discover_profile_in_root,
    language_matches, verify_installation,
};
pub use install::{
    InstallOptions, InstallPlanSummary, InstallResult, RepairReport, RuntimeManager,
    StructuralValidator, WorkerValidator,
};
pub use manifest::{
    ArchiveFormat, DeviceKind, DownloadArtifact, ESPEAK_LOCALE_SPECS, ESPEAK_REQUIRED_DATA_FILES,
    EngineDevicePlan, EngineId, EngineSpec, EspeakLocaleSpec, HfRepoManifest, HostAllowlist,
    LicenseReviewStatus, ManifestBundle, ManifestGap, ProvenanceNotice, RuntimeRequirement,
    SUPERTONIC_STOCK_PRESET_PATHS, manifest_gaps, manifest_gaps_markdown,
};
pub use paths::{
    InstallLock, StagingDir, clean_absolute, default_user_runtime_root, default_user_voice_dir,
    validate_rel_path,
};
