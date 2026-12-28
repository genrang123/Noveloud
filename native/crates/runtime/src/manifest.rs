//! Verified TTS runtime and model manifests, official URL allowlist, and gap/license reporting.

use crate::error::{Result, RuntimeError};
use crate::paths::validate_rel_path;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use url::Url;

/// Supported local TTS engine identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineId {
    Vieneu,
    Kokoro,
    Omnivoice,
    Espeak,
    Supertonic,
}

impl EngineId {
    pub const ALL: [Self; 5] = [
        Self::Vieneu,
        Self::Kokoro,
        Self::Omnivoice,
        Self::Espeak,
        Self::Supertonic,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vieneu => "vieneu",
            Self::Kokoro => "kokoro",
            Self::Omnivoice => "omnivoice",
            Self::Espeak => "espeak",
            Self::Supertonic => "supertonic",
        }
    }
}

impl fmt::Display for EngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EngineId {
    type Err = RuntimeError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vieneu" => Ok(Self::Vieneu),
            "kokoro" => Ok(Self::Kokoro),
            "omnivoice" => Ok(Self::Omnivoice),
            "espeak" => Ok(Self::Espeak),
            "supertonic" => Ok(Self::Supertonic),
            other => Err(RuntimeError::UnsupportedEngine(other.to_string())),
        }
    }
}

/// Execution device target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Cpu,
    Cuda,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Cuda => "cuda",
        }
    }
}

impl fmt::Display for DeviceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DeviceKind {
    type Err = RuntimeError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cpu" => Ok(Self::Cpu),
            "cuda" => Ok(Self::Cuda),
            other => Err(RuntimeError::UnsupportedDevice {
                engine: "*".into(),
                device: other.to_string(),
                reason: "Only 'cpu' and 'cuda' devices are supported.".into(),
            }),
        }
    }
}

/// Artifact packaging format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    File,
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "tar.bz2")]
    TarBz2,
    Msi,
}

/// Licensing and provenance review state for a packaged component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseReviewStatus {
    VerifiedWithObligations,
    RequiresDisclosureGate,
    CopyleftReviewRequired,
    PendingLicenseReview,
}

/// Provenance and license summary attached to each curated engine manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceNotice {
    pub spdx_or_license: String,
    pub status: LicenseReviewStatus,
    pub output_rights_note: String,
    pub pending_review_items: Vec<String>,
}

/// Documented manifest or licensing gap before public M6 distribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestGap {
    pub id: String,
    pub area: String,
    pub severity: String,
    pub summary: String,
    pub required_before_release: String,
}

/// Strict URL allowlist controlling permitted initial and redirect download hosts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAllowlist {
    initial_hosts: Vec<String>,
    redirect_exact_hosts: Vec<String>,
    redirect_suffixes: Vec<String>,
    allow_loopback_http: bool,
    loopback_port: Option<u16>,
}

impl HostAllowlist {
    /// Production official host allowlist matching `tts_manifests.py`:
    /// HTTPS only, no credentials, `huggingface.co` / `github.com` initially, plus official CDNs on redirect.
    pub fn official() -> Self {
        Self {
            initial_hosts: vec!["huggingface.co".into(), "github.com".into()],
            redirect_exact_hosts: vec![
                "huggingface.co".into(),
                "hf.co".into(),
                "github.com".into(),
                "objects.githubusercontent.com".into(),
                "release-assets.githubusercontent.com".into(),
                "codeload.github.com".into(),
            ],
            redirect_suffixes: vec![".huggingface.co".into(), ".hf.co".into()],
            allow_loopback_http: false,
            loopback_port: None,
        }
    }

    /// Separate from the model host policy. Only the hash-pinned uv wheel uses this origin.
    pub fn python_wheel() -> Self {
        Self {
            initial_hosts: vec!["files.pythonhosted.org".into()],
            redirect_exact_hosts: vec![],
            redirect_suffixes: vec![],
            allow_loopback_http: false,
            loopback_port: None,
        }
    }

    /// CUDA wheels are pinned separately from model files and the Python bootstrap.
    pub fn pytorch_wheel() -> Self {
        Self {
            initial_hosts: vec!["download-r2.pytorch.org".into()],
            ..Self::python_wheel()
        }
    }

    /// Test-only allowlist permitting local HTTP (`127.0.0.1` / `localhost`) for offline integration tests.
    pub fn loopback_for_tests(port: Option<u16>) -> Self {
        let mut policy = Self::official();
        policy.allow_loopback_http = true;
        policy.loopback_port = port;
        policy
    }

    /// Validates a download or redirect URL against scheme, credential, and host rules.
    pub fn validate_url(&self, raw_url: &str, allow_redirect_hosts: bool) -> Result<Url> {
        let parsed = Url::parse(raw_url.trim())
            .map_err(|_| RuntimeError::UntrustedUrl(raw_url.to_string()))?;

        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(RuntimeError::UntrustedUrl(format!(
                "Credentials in URL are forbidden: {raw_url}"
            )));
        }

        let Some(host_raw) = parsed.host_str() else {
            return Err(RuntimeError::UntrustedUrl(raw_url.to_string()));
        };
        let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();

        if self.allow_loopback_http
            && parsed.scheme() == "http"
            && (host == "127.0.0.1" || host == "localhost")
        {
            if let Some(expected_port) = self.loopback_port
                && parsed.port_or_known_default() != Some(expected_port)
            {
                return Err(RuntimeError::UntrustedUrl(format!(
                    "Loopback port mismatch in {raw_url}"
                )));
            }
            return Ok(parsed);
        }

        if parsed.scheme() != "https" {
            return Err(RuntimeError::UntrustedUrl(format!(
                "Only HTTPS URLs are permitted: {raw_url}"
            )));
        }

        if self.initial_hosts.iter().any(|h| h == &host) {
            return Ok(parsed);
        }

        if allow_redirect_hosts {
            if self.redirect_exact_hosts.iter().any(|h| h == &host) {
                return Ok(parsed);
            }
            if self
                .redirect_suffixes
                .iter()
                .any(|suffix| host.ends_with(suffix) && host.len() > suffix.len())
            {
                return Ok(parsed);
            }
        }

        Err(RuntimeError::UntrustedUrl(raw_url.to_string()))
    }
}

impl Default for HostAllowlist {
    fn default() -> Self {
        Self::official()
    }
}

/// Single curated downloadable artifact with pinned byte size and SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadArtifact {
    pub rel_path: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default = "default_archive_format")]
    pub archive_format: ArchiveFormat,
}

fn default_archive_format() -> ArchiveFormat {
    ArchiveFormat::File
}

impl DownloadArtifact {
    pub fn validate(&self, allowlist: &HostAllowlist) -> Result<()> {
        let normalized_rel = validate_rel_path(&self.rel_path)?;
        if normalized_rel != self.rel_path {
            return Err(RuntimeError::InvalidManifest(format!(
                "rel_path {:?} must be normalized as {:?}",
                self.rel_path, normalized_rel
            )));
        }
        allowlist.validate_url(&self.url, false)?;
        if self.size_bytes == 0 {
            return Err(RuntimeError::InvalidManifest(format!(
                "Artifact {} has zero size_bytes",
                self.rel_path
            )));
        }
        validate_sha256_hex(&self.sha256)?;
        Ok(())
    }
}

/// Pinned Hugging Face repository snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HfRepoManifest {
    pub repo_id: String,
    pub revision: String,
    pub files: Vec<DownloadArtifact>,
}

impl HfRepoManifest {
    pub fn cache_dir_name(&self) -> Result<String> {
        let Some((org, name)) = self.repo_id.split_once('/') else {
            return Err(RuntimeError::InvalidManifest(format!(
                "Invalid HF repo_id {:?}",
                self.repo_id
            )));
        };
        if org.is_empty() || name.is_empty() || name.contains('/') {
            return Err(RuntimeError::InvalidManifest(format!(
                "Invalid HF repo_id {:?}",
                self.repo_id
            )));
        }
        Ok(format!("models--{org}--{name}"))
    }

    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }

    pub fn validate(&self, allowlist: &HostAllowlist) -> Result<()> {
        let _ = self.cache_dir_name()?;
        validate_git_sha1(&self.revision)?;
        if self.files.is_empty() {
            return Err(RuntimeError::InvalidManifest(format!(
                "HF repo {} must list at least one file",
                self.repo_id
            )));
        }
        for file in &self.files {
            file.validate(allowlist)?;
        }
        Ok(())
    }
}

/// Python worker environment requirements for one engine + device pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRequirement {
    pub env_name: String,
    pub required_imports: Vec<String>,
    pub required_packages_fs: Vec<String>,
    pub pip_steps: Vec<Vec<String>>,
    #[serde(default)]
    pub require_cuda_torch: bool,
    #[serde(default)]
    pub require_cuda_ort: bool,
    #[serde(default)]
    pub supported_python_versions: Vec<(u16, u16)>,
}

/// Concrete install plan for one `(engine, device)` combination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDevicePlan {
    pub device: DeviceKind,
    pub supported: bool,
    pub runtime: RuntimeRequirement,
    #[serde(default)]
    pub hf_repos: Vec<HfRepoManifest>,
    #[serde(default)]
    pub direct_files: Vec<DownloadArtifact>,
    #[serde(default)]
    pub archive: Option<DownloadArtifact>,
    #[serde(default)]
    pub model_subdir: String,
    #[serde(default)]
    pub unsupported_reason: String,
}

impl EngineDevicePlan {
    pub fn estimated_bytes(&self) -> u64 {
        let hf: u64 = self.hf_repos.iter().map(HfRepoManifest::total_bytes).sum();
        let direct: u64 = self.direct_files.iter().map(|f| f.size_bytes).sum();
        let arch: u64 = self.archive.as_ref().map_or(0, |a| a.size_bytes);
        hf.saturating_add(direct).saturating_add(arch)
    }

    pub fn validate(&self, allowlist: &HostAllowlist) -> Result<()> {
        for repo in &self.hf_repos {
            repo.validate(allowlist)?;
        }
        for file in &self.direct_files {
            file.validate(allowlist)?;
        }
        if let Some(arch) = &self.archive {
            arch.validate(allowlist)?;
        }
        if !self.model_subdir.is_empty() {
            validate_rel_path(&self.model_subdir)?;
        }
        Ok(())
    }
}

/// Curated specification for a local TTS engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSpec {
    pub engine: EngineId,
    pub label: String,
    pub summary: String,
    pub languages: Vec<String>,
    pub supports_any_language: bool,
    pub requires_hf_cache: bool,
    pub requires_voice_presets: bool,
    pub supported_devices: Vec<DeviceKind>,
    pub source_label: String,
    pub provenance: ProvenanceNotice,
    pub plans: BTreeMap<DeviceKind, EngineDevicePlan>,
}

impl EngineSpec {
    pub fn plan(&self, device: DeviceKind) -> Result<&EngineDevicePlan> {
        self.plans
            .get(&device)
            .ok_or_else(|| RuntimeError::UnsupportedDevice {
                engine: self.engine.to_string(),
                device: device.to_string(),
                reason: "No plan defined for device.".into(),
            })
    }

    pub fn validate(&self, allowlist: &HostAllowlist) -> Result<()> {
        if self.plans.is_empty() {
            return Err(RuntimeError::InvalidManifest(format!(
                "Engine {} has no device plans",
                self.engine
            )));
        }
        for (dev, plan) in &self.plans {
            if *dev != plan.device {
                return Err(RuntimeError::InvalidManifest(format!(
                    "Engine {} plan key {:?} does not match plan.device {:?}",
                    self.engine, dev, plan.device
                )));
            }
            plan.validate(allowlist)?;
        }
        Ok(())
    }
}

/// Complete manifest bundle containing all curated engine specifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestBundle {
    pub schema_version: u32,
    pub engines: BTreeMap<EngineId, EngineSpec>,
}

impl ManifestBundle {
    /// Parses and strictly validates a JSON manifest bundle against `allowlist`.
    pub fn from_json_str(json: &str, allowlist: &HostAllowlist) -> Result<Self> {
        let bundle: Self = serde_json::from_str(json)
            .map_err(|e| RuntimeError::InvalidManifest(format!("Invalid JSON manifest: {e}")))?;
        bundle.validate(allowlist)?;
        Ok(bundle)
    }

    pub fn validate(&self, allowlist: &HostAllowlist) -> Result<()> {
        if self.schema_version == 0 {
            return Err(RuntimeError::InvalidManifest(
                "schema_version must be >= 1".into(),
            ));
        }
        for (id, spec) in &self.engines {
            if *id != spec.engine {
                return Err(RuntimeError::InvalidManifest(format!(
                    "Engine map key {:?} does not match spec.engine {:?}",
                    id, spec.engine
                )));
            }
            spec.validate(allowlist)?;
        }
        Ok(())
    }

    pub fn engine(&self, id: EngineId) -> Result<&EngineSpec> {
        self.engines
            .get(&id)
            .ok_or_else(|| RuntimeError::UnsupportedEngine(id.to_string()))
    }

    /// Returns the curated built-in manifest bundle matching `tts_manifests.py`, `espeak_spec.py`, and `supertonic_spec.py`.
    pub fn builtin() -> Self {
        let mut engines = BTreeMap::new();
        engines.insert(EngineId::Vieneu, build_vieneu_spec());
        engines.insert(EngineId::Kokoro, build_kokoro_spec());
        engines.insert(EngineId::Omnivoice, build_omnivoice_spec());
        engines.insert(EngineId::Espeak, build_espeak_spec());
        engines.insert(EngineId::Supertonic, build_supertonic_spec());
        Self {
            schema_version: 1,
            engines,
        }
    }
}

/// eSpeak NG 1.52.0 locale asset specification (matching `espeak_spec.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EspeakLocaleSpec {
    pub dict_name: &'static str,
    pub lang_rel: &'static [&'static str],
    pub language: &'static str,
}

pub const ESPEAK_REQUIRED_DATA_FILES: [&str; 4] =
    ["phondata", "phontab", "phonindex", "intonations"];

pub const ESPEAK_LOCALE_SPECS: &[EspeakLocaleSpec] = &[
    EspeakLocaleSpec {
        dict_name: "en_dict",
        lang_rel: &["lang", "gmw", "en-US"],
        language: "en-US",
    },
    EspeakLocaleSpec {
        dict_name: "cmn_dict",
        lang_rel: &["lang", "sit", "cmn"],
        language: "zh",
    },
    EspeakLocaleSpec {
        dict_name: "ja_dict",
        lang_rel: &["lang", "jpx", "ja"],
        language: "ja",
    },
    EspeakLocaleSpec {
        dict_name: "ko_dict",
        lang_rel: &["lang", "ko"],
        language: "ko",
    },
    EspeakLocaleSpec {
        dict_name: "fr_dict",
        lang_rel: &["lang", "roa", "fr"],
        language: "fr",
    },
    EspeakLocaleSpec {
        dict_name: "de_dict",
        lang_rel: &["lang", "gmw", "de"],
        language: "de",
    },
    EspeakLocaleSpec {
        dict_name: "es_dict",
        lang_rel: &["lang", "roa", "es"],
        language: "es",
    },
    EspeakLocaleSpec {
        dict_name: "it_dict",
        lang_rel: &["lang", "roa", "it"],
        language: "it",
    },
    EspeakLocaleSpec {
        dict_name: "pt_dict",
        lang_rel: &["lang", "roa", "pt"],
        language: "pt",
    },
    EspeakLocaleSpec {
        dict_name: "ru_dict",
        lang_rel: &["lang", "zle", "ru"],
        language: "ru",
    },
    EspeakLocaleSpec {
        dict_name: "hi_dict",
        lang_rel: &["lang", "inc", "hi"],
        language: "hi",
    },
    EspeakLocaleSpec {
        dict_name: "th_dict",
        lang_rel: &["lang", "tai", "th"],
        language: "th",
    },
    EspeakLocaleSpec {
        dict_name: "id_dict",
        lang_rel: &["lang", "poz", "id"],
        language: "id",
    },
];

/// Supertonic 3 stock voice preset metadata (matching `supertonic_spec.py`).
pub const SUPERTONIC_STOCK_PRESET_PATHS: &[(&str, &str)] = &[
    ("supertonic_en_f1", "voice_styles/F1.json"),
    ("supertonic_en_f2", "voice_styles/F2.json"),
    ("supertonic_en_f3", "voice_styles/F3.json"),
    ("supertonic_en_f4", "voice_styles/F4.json"),
    ("supertonic_en_f5", "voice_styles/F5.json"),
    ("supertonic_en_m1", "voice_styles/M1.json"),
    ("supertonic_en_m2", "voice_styles/M2.json"),
    ("supertonic_en_m3", "voice_styles/M3.json"),
    ("supertonic_en_m4", "voice_styles/M4.json"),
    ("supertonic_en_m5", "voice_styles/M5.json"),
];

pub fn validate_sha256_hex(digest: &str) -> Result<String> {
    let clean = digest.trim().to_ascii_lowercase();
    if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(RuntimeError::InvalidManifest(format!(
            "Invalid SHA-256 digest: {digest:?}"
        )));
    }
    Ok(clean)
}

pub fn validate_git_sha1(revision: &str) -> Result<String> {
    let clean = revision.trim().to_ascii_lowercase();
    if clean.len() != 40 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(RuntimeError::InvalidManifest(format!(
            "Invalid 40-char commit revision: {revision:?}"
        )));
    }
    Ok(clean)
}

/// Returns the full Markdown report documenting what still needs real manifests and licensing review.
pub fn manifest_gaps_markdown() -> &'static str {
    include_str!("../MANIFEST_AND_LICENSING_GAPS.md")
}

/// Structured list of manifest and licensing gaps remaining before public M6 distribution.
pub fn manifest_gaps() -> Vec<ManifestGap> {
    vec![
        ManifestGap {
            id: "GAP-PYTHON-RUNTIME".into(),
            area: "Standalone Python Runtime".into(),
            severity: "critical".into(),
            summary: "Worker virtualenvs rely on a pre-installed local Python interpreter; no pinned standalone Windows x64 Python archive URL/SHA-256 is defined yet.".into(),
            required_before_release: "Pin official redistributable Windows x64 Python archive + SHA-256 + license notice.".into(),
        },
        ManifestGap {
            id: "GAP-PIP-WHEELHOUSE".into(),
            area: "Python Package Hash Lockfile".into(),
            severity: "critical".into(),
            summary: "Engine pip steps pin top-level package versions (vieneu, sherpa-onnx, omnivoice, supertonic, torch) without transitive wheel SHA-256 hashes.".into(),
            required_before_release: "Generate and pin Windows x64 CPU and CUDA wheel lockfiles with --require-hashes.".into(),
        },
        ManifestGap {
            id: "GAP-SIGNED-INDEX".into(),
            area: "Signed Manifest Distribution".into(),
            severity: "high".into(),
            summary: "Manifests are currently compiled in or loaded from local JSON without detached cryptographic signature verification.".into(),
            required_before_release: "Add Ed25519/Authenticode manifest index signature verification with pinned public key and anti-rollback version check.".into(),
        },
        ManifestGap {
            id: "GAP-FFMPEG-MANIFEST".into(),
            area: "FFmpeg / FFprobe Sidecar".into(),
            severity: "high".into(),
            summary: "FFmpeg/FFprobe binary archive URL, SHA-256, and LGPL/GPL codec build compliance are not yet manifested.".into(),
            required_before_release: "Select redistributable Windows x64 FFmpeg build, audit codecs, and pin archive manifest + notices.".into(),
        },
        ManifestGap {
            id: "GAP-MODEL-LICENSING".into(),
            area: "Model & Voice Consent Licenses".into(),
            severity: "high".into(),
            summary: "VieNeu, OmniVoice, Kokoro, and eSpeak NG upstream licenses/voice consent terms need bundled license texts and UI obligations; Supertonic Open RAIL-M requires machine-generated audio disclosure.".into(),
            required_before_release: "Complete legal/owner license inventory, bundle upstream LICENSE/NOTICE files, and enforce UI consent/disclosure gates.".into(),
        },
    ]
}

fn hf_artifact(
    repo_id: &str,
    revision: &str,
    rel_path: &str,
    size_bytes: u64,
    sha256: &str,
) -> DownloadArtifact {
    DownloadArtifact {
        rel_path: rel_path.to_string(),
        url: format!("https://huggingface.co/{repo_id}/resolve/{revision}/{rel_path}"),
        size_bytes,
        sha256: sha256.to_string(),
        archive_format: ArchiveFormat::File,
    }
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

fn build_vieneu_spec() -> EngineSpec {
    const VIENEU_REPO: &str = "pnnbao-ump/VieNeu-TTS-v3-Turbo";
    const VIENEU_REV: &str = "61b85e3d937fbbacb387714180e8182823512523";
    const MOSS_ONNX_REPO: &str = "OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano-ONNX";
    const MOSS_ONNX_REV: &str = "ceff0d0749bfb3fa2d61149794ec6feef0d1e1ae";
    const MOSS_PT_REPO: &str = "OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano";
    const MOSS_PT_REV: &str = "6aa02b01e445cc585582cf0ba480bc3ea6c8dd68";
    const PYTORCH_CUDA_INDEX: &str = "https://download.pytorch.org/whl/cu128";

    let cpu_model_repo = HfRepoManifest {
        repo_id: VIENEU_REPO.into(),
        revision: VIENEU_REV.into(),
        files: vec![
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "config.json",
                1_553,
                "eee8e032cb936a60312f594a8156c086173a9c0255a545bd11a448f22a7c77ae",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/config.json",
                2_152,
                "17d89d414ee302a82db7b330bf57b4cdf8541569392119c81f552178cafcb79b",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/tokenizer.json",
                22_320,
                "6cc6bcbe380b8c37bd9f2514e37c5dfa3e00e122c6e3125dae5c4afe48e39158",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/vieneu_acoustic_cached.onnx",
                7_207_223,
                "f631e3387c788c3d8b9a5ac5df94952af5bc4c4d1049ff8a751e76a246fff2d4",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/vieneu_backbone_shared.data",
                415_319_040,
                "c7c072193db33d0542457e2612c7272c44c4279d1cafaf0aa4c379964911db2f",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/vieneu_decode_step.onnx",
                306_134,
                "bedc379cea61ea5d616312750d95ad3924e055856662d19187a889a5edc24ceb",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/vieneu_prefill.onnx",
                324_499,
                "27f8b064f6b57b5448e95d095f1959588c005d614678045c2b97ecccf3b7a0f7",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "onnx_update/vieneu_v3_heads.npz",
                52_219_622,
                "fb22484baa424bbb775133a6e5f0d00d6299b2b256fbe3312a864b85b9aed01e",
            ),
        ],
    };

    let moss_onnx_repo = HfRepoManifest {
        repo_id: MOSS_ONNX_REPO.into(),
        revision: MOSS_ONNX_REV.into(),
        files: vec![
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "codec_browser_onnx_meta.json",
                17_036,
                "3e291c883bb7d11ff2fe8e964e3e495519760358859f35c951254c7741592731",
            ),
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "moss_audio_tokenizer_decode_full.onnx",
                681_902,
                "0fbbafe3fd4afa2a019af5c5ced204af6e2d1db044fa40f021525d2aee95b4ac",
            ),
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "moss_audio_tokenizer_decode_shared.data",
                44_198_912,
                "e69d52e0f4e84ca27850557ee54face46632d3a5a16c89bd246c7c408466dcad",
            ),
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "moss_audio_tokenizer_decode_step.onnx",
                351_400,
                "9527c86a29e1837edec1f74db57d5eeaadb3a715af3382703566460afed25855",
            ),
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "moss_audio_tokenizer_encode.data",
                44_507_136,
                "aa751265b2bab2887eac224484546b194875aa7494b607115439b3dc6b228a2c",
            ),
            hf_artifact(
                MOSS_ONNX_REPO,
                MOSS_ONNX_REV,
                "moss_audio_tokenizer_encode.onnx",
                815_775,
                "eadea4a645abdcf98714c7aead122ee2ce7da6e080f9f80b977cd1ca8e19473a",
            ),
        ],
    };

    let cuda_model_repo = HfRepoManifest {
        repo_id: VIENEU_REPO.into(),
        revision: VIENEU_REV.into(),
        files: vec![
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "config.json",
                1_553,
                "eee8e032cb936a60312f594a8156c086173a9c0255a545bd11a448f22a7c77ae",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "denoiser.onnx",
                42_661_414,
                "b7621953291cfe05e695a9c0ff4255aa2f93239fc17c26627e18b7b6b8f72f0b",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "speaker_encoder.onnx",
                28_303_423,
                "a6ac6a63997761ae2997373e2ee1c47040854b4b759ea41ec48e4e42df0f4d73",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "update/config.json",
                2_152,
                "a9f8d9c4b4736448ab355d1a98cfe48f5e39aecf2916c37b0806c228612e9a2d",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "update/model.safetensors",
                247_974_928,
                "119003a9e121760d1c3b9b50bd675bfde8d5f3de2b12641cf97a17d3883a5da7",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "update/special_tokens_map.json",
                1_108,
                "e7ad7c838b1e3c669a85e7caf940c01267e4d2448c99a14228e6d1708d7e99e6",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "update/tokenizer.json",
                22_320,
                "6cc6bcbe380b8c37bd9f2514e37c5dfa3e00e122c6e3125dae5c4afe48e39158",
            ),
            hf_artifact(
                VIENEU_REPO,
                VIENEU_REV,
                "update/tokenizer_config.json",
                8_617,
                "92275a9c86820184aef42a27439b1aab4605d96a694a1cc6e23970c6152c3fa6",
            ),
        ],
    };

    let moss_pt_repo = HfRepoManifest {
        repo_id: MOSS_PT_REPO.into(),
        revision: MOSS_PT_REV.into(),
        files: vec![
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "__init__.py",
                52,
                "ed0b4910a5e53b1dfc3234cfcf96e2c6890d339f9134a3dfed8481d01b3768fd",
            ),
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "config.json",
                7_385,
                "b38892f8ba00efc18af2ad9eca999c7603f871548c2e7f99258cb1cefc70ee06",
            ),
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "configuration_moss_audio_tokenizer.py",
                19_249,
                "b2d67dc4581e70f4b69b2d7eccefe32581d0c5192fe4d97fe1830e94a255b8aa",
            ),
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "model-00001-of-00001.safetensors",
                87_922_568,
                "34d9880d805eecb21bde975202b1c256dbd0eb98c8680b9d3aeffd2bc6ac2f67",
            ),
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "model.safetensors.index.json",
                34_346,
                "2bf639e2c37c8502b1d0d92bf616b8108cb9975d42f587487a103682575b1d6d",
            ),
            hf_artifact(
                MOSS_PT_REPO,
                MOSS_PT_REV,
                "modeling_moss_audio_tokenizer.py",
                138_814,
                "b14af7c188944da5101adbd4aaa9c3617d66b83507f0efbd6eb416381a105930",
            ),
        ],
    };

    let mut plans = BTreeMap::new();
    plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "venv".into(),
                required_imports: s(&[
                    "vieneu",
                    "onnxruntime",
                    "tokenizers",
                    "huggingface_hub",
                    "numpy",
                    "soundfile",
                ]),
                required_packages_fs: s(&[
                    "vieneu",
                    "onnxruntime",
                    "tokenizers",
                    "huggingface_hub",
                    "numpy",
                ]),
                pip_steps: vec![s(&["vieneu==3.8.4"])],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![cpu_model_repo, moss_onnx_repo],
            direct_files: vec![],
            archive: None,
            model_subdir: String::new(),
            unsupported_reason: String::new(),
        },
    );
    plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "venv".into(),
                required_imports: s(&[
                    "vieneu",
                    "torch",
                    "transformers",
                    "safetensors",
                    "onnxruntime",
                    "huggingface_hub",
                    "numpy",
                    "soundfile",
                ]),
                required_packages_fs: s(&[
                    "vieneu",
                    "torch",
                    "transformers",
                    "safetensors",
                    "onnxruntime",
                    "huggingface_hub",
                ]),
                pip_steps: vec![
                    s(&[
                        "--index-url",
                        PYTORCH_CUDA_INDEX,
                        "torch==2.8.0",
                        "torchaudio==2.8.0",
                    ]),
                    s(&["vieneu[cuda]==3.8.4"]),
                ],
                require_cuda_torch: true,
                require_cuda_ort: false,
                supported_python_versions: vec![(3, 12), (3, 11), (3, 13)],
            },
            hf_repos: vec![cuda_model_repo, moss_pt_repo],
            direct_files: vec![],
            archive: None,
            model_subdir: String::new(),
            unsupported_reason: String::new(),
        },
    );

    EngineSpec {
        engine: EngineId::Vieneu,
        label: "VieNeu v3 Turbo".into(),
        summary: "Vietnamese offline TTS with 25 built-in voices (CPU ONNX or CUDA PyTorch).".into(),
        languages: s(&["vi"]),
        supports_any_language: false,
        requires_hf_cache: true,
        requires_voice_presets: false,
        supported_devices: vec![DeviceKind::Cpu, DeviceKind::Cuda],
        source_label: "Hugging Face (pnnbao-ump/VieNeu-TTS-v3-Turbo + OpenMOSS-Team)".into(),
        provenance: ProvenanceNotice {
            spdx_or_license: "Pending upstream license verification".into(),
            status: LicenseReviewStatus::PendingLicenseReview,
            output_rights_note: "Upstream license, preset speaker consent, and commercial redistribution terms are not yet bundled.".into(),
            pending_review_items: s(&[
                "Verify upstream VieNeu-TTS-v3-Turbo and MOSS-Audio-Tokenizer-Nano licenses",
                "Pin transitive wheel SHA-256 lockfile for vieneu==3.8.4 and CUDA torch==2.8.0",
            ]),
        },
        plans,
    }
}

fn build_kokoro_spec() -> EngineSpec {
    let archive = DownloadArtifact {
        rel_path: "kokoro-multi-lang-v1_0.tar.bz2".into(),
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2".into(),
        size_bytes: 349_886_476,
        sha256: "60703707bc05ccd48d60e1eb723f38b07d6e474795a0b6a588d7220400e0f7a4".into(),
        archive_format: ArchiveFormat::TarBz2,
    };

    let mut plans = BTreeMap::new();
    plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "kokoro".into(),
                required_imports: s(&["sherpa_onnx", "numpy"]),
                required_packages_fs: s(&["sherpa_onnx", "numpy"]),
                pip_steps: vec![s(&["sherpa-onnx==2.0.3", "numpy>=1.26,<3"])],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: vec![],
            archive: Some(archive.clone()),
            model_subdir: "Kokoro".into(),
            unsupported_reason: String::new(),
        },
    );
    plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: false,
            runtime: RuntimeRequirement {
                env_name: "kokoro".into(),
                required_imports: s(&["sherpa_onnx", "numpy"]),
                required_packages_fs: s(&["sherpa_onnx", "numpy"]),
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: true,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: vec![],
            archive: Some(archive),
            model_subdir: "Kokoro".into(),
            unsupported_reason: "Managed Kokoro ONNX installer currently supports CPU only; select CPU or configure an existing sherpa-onnx CUDA environment.".into(),
        },
    );

    EngineSpec {
        engine: EngineId::Kokoro,
        label: "Kokoro (sherpa-onnx)".into(),
        summary: "Multilingual offline TTS (en-US, en-GB, zh) via sherpa-onnx.".into(),
        languages: s(&["en-US", "en-GB", "zh"]),
        supports_any_language: false,
        requires_hf_cache: false,
        requires_voice_presets: false,
        supported_devices: vec![DeviceKind::Cpu],
        source_label: "GitHub Releases (k2-fsa/sherpa-onnx kokoro-multi-lang-v1_0)".into(),
        provenance: ProvenanceNotice {
            spdx_or_license: "Apache-2.0 (model/sherpa-onnx) + GPL-3.0-or-later (embedded espeak-ng-data)".into(),
            status: LicenseReviewStatus::CopyleftReviewRequired,
            output_rights_note: "Includes bundled espeak-ng-data inside archive; requires bundled upstream notices and GPL review.".into(),
            pending_review_items: s(&[
                "Bundle sherpa-onnx, Kokoro-82M, and espeak-ng-data notices in distribution",
                "Pin extracted member hashes and sherpa-onnx==2.0.3 wheel hashes",
            ]),
        },
        plans,
    }
}

fn build_omnivoice_spec() -> EngineSpec {
    const REPO: &str = "k2-fsa/OmniVoice";
    const REV: &str = "3fc979d1cd72492cd679c5ac2611e0d7ac047ba1";
    const PYTORCH_CUDA_INDEX: &str = "https://download.pytorch.org/whl/cu128";

    let files = vec![
        hf_artifact(
            REPO,
            REV,
            "config.json",
            2_238,
            "5e359117e13b420c5e0c925d4aba650d624767131f1d1746928f8b850d5dc372",
        ),
        hf_artifact(
            REPO,
            REV,
            "chat_template.jinja",
            4_168,
            "a55ee1b1660128b7098723e0abcd92caa0788061051c62d51cbe87d9cf1974d8",
        ),
        hf_artifact(
            REPO,
            REV,
            "tokenizer_config.json",
            533,
            "49f78845596a82bf15c83673794bdf9f76f812b11f60ab6a2239d9be65b00676",
        ),
        hf_artifact(
            REPO,
            REV,
            "tokenizer.json",
            11_423_986,
            "408f669b7e2b045fdf54201d815bd364e6667dbd845115da81239c40bc6dcfd1",
        ),
        hf_artifact(
            REPO,
            REV,
            "model.safetensors",
            2_450_344_112,
            "730839316de585f4c8298ec0e1712efc10fb19c6fa4e36eb741cb8d51ebcf6aa",
        ),
        hf_artifact(
            REPO,
            REV,
            "audio_tokenizer/config.json",
            2_531,
            "eefb20806f7104e77c9a5277c9df0f9bb8826b08eb1d4e8ab2b9829b6ef9fac1",
        ),
        hf_artifact(
            REPO,
            REV,
            "audio_tokenizer/preprocessor_config.json",
            206,
            "ae61eea88558608ee2fa86d2aec9fce8d99a5ff75d09cb7651ccce21ae1d9084",
        ),
        hf_artifact(
            REPO,
            REV,
            "audio_tokenizer/model.safetensors",
            805_665_628,
            "fe7c5e8785e0a05833e1bfc3e002ec7f55af21e306b2e7154a448c1f54ccfb0d",
        ),
    ];

    let req_imports = s(&[
        "omnivoice",
        "torch",
        "transformers",
        "safetensors",
        "soundfile",
        "numpy",
    ]);
    let req_pkgs = s(&[
        "omnivoice",
        "torch",
        "transformers",
        "safetensors",
        "soundfile",
    ]);

    let mut plans = BTreeMap::new();
    plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "omnivoice".into(),
                required_imports: req_imports.clone(),
                required_packages_fs: req_pkgs.clone(),
                pip_steps: vec![s(&["omnivoice==0.2.1"])],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: files.clone(),
            archive: None,
            model_subdir: "OmniVoice".into(),
            unsupported_reason: String::new(),
        },
    );
    plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "omnivoice".into(),
                required_imports: req_imports,
                required_packages_fs: req_pkgs,
                pip_steps: vec![
                    s(&[
                        "--index-url",
                        PYTORCH_CUDA_INDEX,
                        "torch==2.8.0",
                        "torchaudio==2.8.0",
                    ]),
                    s(&["omnivoice==0.2.1"]),
                ],
                require_cuda_torch: true,
                require_cuda_ort: false,
                supported_python_versions: vec![(3, 12), (3, 11), (3, 13)],
            },
            hf_repos: vec![],
            direct_files: files,
            archive: None,
            model_subdir: "OmniVoice".into(),
            unsupported_reason: String::new(),
        },
    );

    EngineSpec {
        engine: EngineId::Omnivoice,
        label: "OmniVoice".into(),
        summary: "Multilingual voice-preset TTS supporting Vietnamese; preserves omnivoice-voices/.".into(),
        languages: s(&[
            "vi", "en", "zh", "ja", "ko", "fr", "de", "es", "it", "pt", "ru", "hi", "th", "id",
        ]),
        supports_any_language: true,
        requires_hf_cache: false,
        requires_voice_presets: true,
        supported_devices: vec![DeviceKind::Cpu, DeviceKind::Cuda],
        source_label: "Hugging Face (k2-fsa/OmniVoice)".into(),
        provenance: ProvenanceNotice {
            spdx_or_license: "Pending upstream license & voice-cloning consent review".into(),
            status: LicenseReviewStatus::PendingLicenseReview,
            output_rights_note: "Uses external user/preset reference voices; voice consent and non-impersonation UI notices require review.".into(),
            pending_review_items: s(&[
                "Verify k2-fsa/OmniVoice weight license and commercial rights",
                "Pin omnivoice==0.2.1 and CUDA torch==2.8.0 wheel hashes",
            ]),
        },
        plans,
    }
}

fn build_espeak_spec() -> EngineSpec {
    let archive = DownloadArtifact {
        rel_path: "espeak-ng-1.52.0-x64.msi".into(),
        url: "https://github.com/espeak-ng/espeak-ng/releases/download/1.52.0/espeak-ng.msi".into(),
        size_bytes: 12_765_862,
        sha256: "7f673c709ea5dd579d3b5ebb98688cc575328a6ab7438d2bc405b88cedaeafb9".into(),
        archive_format: ArchiveFormat::Msi,
    };

    let langs: Vec<String> = ESPEAK_LOCALE_SPECS
        .iter()
        .map(|l| l.language.to_string())
        .collect();

    let mut plans = BTreeMap::new();
    plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "espeak".into(),
                required_imports: s(&["wave", "struct"]),
                required_packages_fs: vec![],
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: vec![],
            archive: Some(archive.clone()),
            model_subdir: "eSpeakNG".into(),
            unsupported_reason: String::new(),
        },
    );
    plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: false,
            runtime: RuntimeRequirement {
                env_name: "espeak".into(),
                required_imports: s(&["wave", "struct"]),
                required_packages_fs: vec![],
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: vec![],
            archive: Some(archive),
            model_subdir: "eSpeakNG".into(),
            unsupported_reason: "eSpeak NG only runs deterministic formant synthesis on CPU and does not support CUDA.".into(),
        },
    );

    EngineSpec {
        engine: EngineId::Espeak,
        label: "eSpeak NG (Formant)".into(),
        summary: "Deterministic CPU formant synthesis without voice actors (Windows x64 MSI extract).".into(),
        languages: langs,
        supports_any_language: false,
        requires_hf_cache: false,
        requires_voice_presets: false,
        supported_devices: vec![DeviceKind::Cpu],
        source_label: "GitHub Releases (espeak-ng/espeak-ng 1.52.0 Windows x64 MSI)".into(),
        provenance: ProvenanceNotice {
            spdx_or_license: "GPL-3.0-or-later".into(),
            status: LicenseReviewStatus::CopyleftReviewRequired,
            output_rights_note: "Source code is GPL-3.0-or-later with no explicit upstream output copyright waiver; redistributing binaries triggers GPL-3.0 obligations.".into(),
            pending_review_items: s(&[
                "Complete GPL-3.0-or-later redistribution and source-offer review before public release",
                "Pin extracted file list/hashes from espeak-ng.msi",
            ]),
        },
        plans,
    }
}

fn build_supertonic_spec() -> EngineSpec {
    const REPO: &str = "Supertone/supertonic-3";
    const REV: &str = "3cadd1ee6394adea1bd021217a0e650ede09a323";

    let files = vec![
        hf_artifact(
            REPO,
            REV,
            "LICENSE",
            15_007,
            "0d944a9110fed9a9602d60e0423a272903e7bd21ab060490774efc77c2275e9f",
        ),
        hf_artifact(
            REPO,
            REV,
            "config.json",
            174,
            "4099082b107a9d4029849ac76b89eca65e03732660969c2babe5bf308c7357f2",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/tts.json",
            8_253,
            "42078d3aef1cd43ab43021f3c54f47d2d75ceb4e75f627f118890128b06a0d09",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/unicode_indexer.json",
            277_676,
            "9bf7346e43883a81f8645c81224f786d43c5b57f3641f6e7671a7d6c493cb24f",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/duration_predictor.onnx",
            3_700_147,
            "c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/text_encoder.onnx",
            36_416_150,
            "c7befd5ea8c3119769e8a6c1486c4edc6a3bc8365c67621c881bbb774b9902ff",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/vector_estimator.onnx",
            256_534_781,
            "883ac868ea0275ef0e991524dc64f16b3c0376efd7c320af6b53f5b780d7c61c",
        ),
        hf_artifact(
            REPO,
            REV,
            "onnx/vocoder.onnx",
            101_424_195,
            "085de76dd8e8d5836d6ca66826601f615939218f90e519f70ee8a36ed2a4c4ba",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/F1.json",
            292_046,
            "bbdec6ee00231c2c742ad05483df5334cab3b52fda3ba38e6a07059c4563dbc2",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/F2.json",
            292_423,
            "7c722c6a72707b1a77f035d67f0d1351ba187738e06f7683e8c72b1df3477fc6",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/F3.json",
            290_794,
            "12f6ef2573baa2defa1128069cb59f203e3ab67c92af77b42df8a0e3a2f7c6ab",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/F4.json",
            291_808,
            "c2fa764c1225a76dfc3e2c73e8aa4f70d9ee48793860eb34c295fff01c2e032b",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/F5.json",
            291_479,
            "45966e73316415626cf41a7d1c6f3b4c70dbc1ba2bee5c1978ef0ce33244fc8d",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/M1.json",
            291_748,
            "e35604687f5d23694b8e91593a93eec0e4eca6c0b02bb8ed69139ab2ea6b0a5b",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/M2.json",
            292_055,
            "b76cbf62bac707c710cf0ae5aba5e31eea1a6339a9734bfae33ab98499534a50",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/M3.json",
            290_198,
            "ea1ac35ccb91b0d7ecad533a2fbd0eec10c91513d8951e3b25fbba99954e159b",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/M4.json",
            291_522,
            "ca8eefad4fcd989c9379032ff3e50738adc547eeb5e221b82593a6d7b3bac303",
        ),
        hf_artifact(
            REPO,
            REV,
            "voice_styles/M5.json",
            291_469,
            "dd22b92740314321f8ae11c5e87f8dd60d060f15dd3a632b5adf77f471f77af2",
        ),
    ];

    let req_imports = s(&["supertonic", "onnxruntime", "numpy", "soundfile"]);
    let req_pkgs = s(&["supertonic", "onnxruntime", "numpy", "soundfile"]);

    let mut plans = BTreeMap::new();
    plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "supertonic".into(),
                required_imports: req_imports.clone(),
                required_packages_fs: req_pkgs.clone(),
                pip_steps: vec![s(&["supertonic==1.3.1"])],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: files.clone(),
            archive: None,
            model_subdir: "Supertonic3".into(),
            unsupported_reason: String::new(),
        },
    );
    plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: false,
            runtime: RuntimeRequirement {
                env_name: "supertonic".into(),
                required_imports: req_imports,
                required_packages_fs: req_pkgs,
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: files,
            archive: None,
            model_subdir: "Supertonic3".into(),
            unsupported_reason: "Managed Supertonic 3 (ONNX) installer supports CPU only.".into(),
        },
    );

    EngineSpec {
        engine: EngineId::Supertonic,
        label: "Supertonic 3 (ONNX)".into(),
        summary: "Offline CPU English ONNX TTS with 10 official stock presets (F1–F5, M1–M5).".into(),
        languages: s(&["en"]),
        supports_any_language: false,
        requires_hf_cache: false,
        requires_voice_presets: false,
        supported_devices: vec![DeviceKind::Cpu],
        source_label: "Hugging Face (Supertone/supertonic-3 ONNX, Open RAIL-M)".into(),
        provenance: ProvenanceNotice {
            spdx_or_license: "BigScience Open RAIL-M (weights/presets) + MIT (supertonic==1.3.1 SDK)".into(),
            status: LicenseReviewStatus::RequiresDisclosureGate,
            output_rights_note: "Section 6 disclaims output rights subject to Attachment A: must disclose machine-generated audio (A(e)) and keep custom/cloned voice styles disabled (A(g)).".into(),
            pending_review_items: s(&[
                "Verify UI surfaces mandatory machine-generated audio disclosure for Supertonic exports",
                "Pin supertonic==1.3.1 and onnxruntime wheel hashes",
            ]),
        },
        plans,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_bundle_validates_strictly_against_official_allowlist() {
        let bundle = ManifestBundle::builtin();
        let allowlist = HostAllowlist::official();
        bundle.validate(&allowlist).unwrap();
        assert_eq!(bundle.engines.len(), 5);
        assert!(
            bundle
                .engine(EngineId::Vieneu)
                .unwrap()
                .plan(DeviceKind::Cpu)
                .unwrap()
                .estimated_bytes()
                > 500_000_000
        );
    }

    #[test]
    fn host_allowlist_blocks_untrusted_urls_credentials_and_http() {
        let allowlist = HostAllowlist::official();
        assert!(
            allowlist
                .validate_url(
                    "https://huggingface.co/k2-fsa/OmniVoice/resolve/main/config.json",
                    false
                )
                .is_ok()
        );
        assert!(
            allowlist
                .validate_url("https://cdn-lfs.hf.co/foo", true)
                .is_ok()
        );
        assert!(
            allowlist
                .validate_url("https://cdn-lfs.hf.co/foo", false)
                .is_err()
        );
        assert!(
            allowlist
                .validate_url("http://huggingface.co/file", false)
                .is_err()
        );
        assert!(
            allowlist
                .validate_url("https://user:pass@huggingface.co/file", false)
                .is_err()
        );
        assert!(
            allowlist
                .validate_url("https://evil.example.com/model.bin", true)
                .is_err()
        );
    }

    #[test]
    fn json_manifest_round_trip_and_rejection() {
        let bundle = ManifestBundle::builtin();
        let json = serde_json::to_string_pretty(&bundle).unwrap();
        let parsed = ManifestBundle::from_json_str(&json, &HostAllowlist::official()).unwrap();
        assert_eq!(parsed, bundle);

        let bad_json = json.replace("https://huggingface.co", "https://evil.invalid");
        assert!(ManifestBundle::from_json_str(&bad_json, &HostAllowlist::official()).is_err());
    }
}
