//! CPU, GPU/CUDA, Python runtime probing, and Windows disk-space checks (zero-network, read-only).

use crate::error::{Result, RuntimeError};
use crate::manifest::{DeviceKind, EngineId, EngineSpec, RuntimeRequirement};
use crate::paths::{ensure_safe_root_ancestors, extended_fs_path, site_packages_dirs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

/// Default extra disk safety headroom reserved beyond staged + published payload bytes (64 MiB).
pub const DEFAULT_DISK_SAFETY_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// Detected CPU capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub arch: String,
    pub logical_cores: usize,
    pub has_avx2: bool,
}

/// Detected NVIDIA GPU adapter via local driver / `nvidia-smi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDeviceInfo {
    pub name: String,
    pub driver_version: String,
    #[serde(default)]
    pub compute_capability: Option<String>,
    pub vram_total_mb: Option<u64>,
    pub vram_free_mb: Option<u64>,
}

/// Aggregated local CPU and GPU hardware capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareCapabilities {
    pub os: String,
    pub cpu: CpuInfo,
    pub cuda_driver_dll_present: bool,
    pub nvidia_smi_available: bool,
    pub gpus: Vec<GpuDeviceInfo>,
}

impl HardwareCapabilities {
    pub fn has_cuda_gpu(&self) -> bool {
        !self.gpus.is_empty() && (self.cuda_driver_dll_present || self.nvidia_smi_available)
    }

    pub fn max_vram_total_mb(&self) -> Option<u64> {
        self.gpus.iter().filter_map(|g| g.vram_total_mb).max()
    }
}

/// Device selection recommendation for a specific TTS engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecommendation {
    pub engine: EngineId,
    pub recommended: DeviceKind,
    pub cuda_capable: bool,
    pub reason: String,
}

/// Free and total disk space on the volume hosting a target directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpaceInfo {
    pub anchor_path: PathBuf,
    pub available_bytes: u64,
    pub total_bytes: u64,
}

/// Result of probing an existing local Python interpreter for engine dependencies and CUDA support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PythonProbeOutcome {
    pub ok: bool,
    pub cuda_detail: String,
    pub missing_imports: Vec<String>,
    pub detail: String,
}

/// Abstraction over OS hardware, disk, and subprocess Python probes so tests remain offline & deterministic.
pub trait HardwareProbe: Send + Sync {
    fn detect_hardware(&self) -> HardwareCapabilities;
    fn disk_space(&self, target_dir: &Path) -> Result<DiskSpaceInfo>;
    fn probe_python(
        &self,
        python_path: &Path,
        engine: EngineId,
        device: DeviceKind,
        requirement: &RuntimeRequirement,
    ) -> PythonProbeOutcome;
}

/// Real read-only OS hardware & disk probe.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemHardwareProbe;

impl HardwareProbe for SystemHardwareProbe {
    fn detect_hardware(&self) -> HardwareCapabilities {
        detect_system_hardware()
    }

    fn disk_space(&self, target_dir: &Path) -> Result<DiskSpaceInfo> {
        query_disk_space(target_dir)
    }

    fn probe_python(
        &self,
        python_path: &Path,
        engine: EngineId,
        device: DeviceKind,
        requirement: &RuntimeRequirement,
    ) -> PythonProbeOutcome {
        probe_python_runtime_subprocess(python_path, engine, device, requirement)
    }
}

/// Deterministic mock probe for offline unit and integration tests.
#[derive(Debug, Clone)]
pub struct StaticHardwareProbe {
    pub hardware: HardwareCapabilities,
    pub available_disk_bytes: u64,
    pub total_disk_bytes: u64,
    pub python_ok: bool,
    pub python_cuda_detail: String,
}

impl StaticHardwareProbe {
    pub fn cpu_only(available_disk_bytes: u64) -> Self {
        Self {
            hardware: HardwareCapabilities {
                os: std::env::consts::OS.to_string(),
                cpu: CpuInfo {
                    arch: std::env::consts::ARCH.to_string(),
                    logical_cores: 8,
                    has_avx2: true,
                },
                cuda_driver_dll_present: false,
                nvidia_smi_available: false,
                gpus: vec![],
            },
            available_disk_bytes,
            total_disk_bytes: available_disk_bytes.saturating_mul(2).max(1),
            python_ok: true,
            python_cuda_detail: String::new(),
        }
    }

    pub fn with_cuda_gpu(available_disk_bytes: u64, vram_total_mb: u64) -> Self {
        Self {
            hardware: HardwareCapabilities {
                os: std::env::consts::OS.to_string(),
                cpu: CpuInfo {
                    arch: std::env::consts::ARCH.to_string(),
                    logical_cores: 12,
                    has_avx2: true,
                },
                cuda_driver_dll_present: true,
                nvidia_smi_available: true,
                gpus: vec![GpuDeviceInfo {
                    name: "NVIDIA GeForce RTX Test".into(),
                    driver_version: "560.94".into(),
                    compute_capability: Some("8.9".into()),
                    vram_total_mb: Some(vram_total_mb),
                    vram_free_mb: Some(vram_total_mb.saturating_sub(512)),
                }],
            },
            available_disk_bytes,
            total_disk_bytes: available_disk_bytes.saturating_mul(2).max(1),
            python_ok: true,
            python_cuda_detail: String::new(),
        }
    }
}

impl HardwareProbe for StaticHardwareProbe {
    fn detect_hardware(&self) -> HardwareCapabilities {
        self.hardware.clone()
    }

    fn disk_space(&self, target_dir: &Path) -> Result<DiskSpaceInfo> {
        Ok(DiskSpaceInfo {
            anchor_path: target_dir.to_path_buf(),
            available_bytes: self.available_disk_bytes,
            total_bytes: self.total_disk_bytes,
        })
    }

    fn probe_python(
        &self,
        python_path: &Path,
        engine: EngineId,
        device: DeviceKind,
        _requirement: &RuntimeRequirement,
    ) -> PythonProbeOutcome {
        if !python_path.is_file() {
            return PythonProbeOutcome {
                ok: false,
                cuda_detail: String::new(),
                missing_imports: vec![],
                detail: format!("Python interpreter not found: {}", python_path.display()),
            };
        }
        if !self.python_ok {
            return PythonProbeOutcome {
                ok: false,
                cuda_detail: self.python_cuda_detail.clone(),
                missing_imports: vec![],
                detail: format!("Mock python probe failed for {engine} ({device})"),
            };
        }
        PythonProbeOutcome {
            ok: true,
            cuda_detail: String::new(),
            missing_imports: vec![],
            detail: String::new(),
        }
    }
}

/// Detects local CPU features and NVIDIA CUDA GPU availability without modifying system state.
pub fn detect_system_hardware() -> HardwareCapabilities {
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    let has_avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    let has_avx2 = false;

    let cuda_driver_dll_present = detect_nvcuda_dll();
    let (nvidia_smi_available, gpus) = query_nvidia_smi();

    HardwareCapabilities {
        os: std::env::consts::OS.to_string(),
        cpu: CpuInfo {
            arch: std::env::consts::ARCH.to_string(),
            logical_cores,
            has_avx2,
        },
        cuda_driver_dll_present,
        nvidia_smi_available,
        gpus,
    }
}

fn detect_nvcuda_dll() -> bool {
    #[cfg(windows)]
    {
        if let Some(sys_root) = std::env::var_os("SystemRoot") {
            let dll = PathBuf::from(sys_root).join("System32").join("nvcuda.dll");
            if dll.is_file() {
                return true;
            }
        }
        Path::new(r"C:\Windows\System32\nvcuda.dll").is_file()
    }
    #[cfg(not(windows))]
    {
        Path::new("/usr/lib/x86_64-linux-gnu/libcuda.so.1").is_file()
            || Path::new("/usr/lib64/libcuda.so.1").is_file()
    }
}

fn find_nvidia_smi() -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let exe_name = if cfg!(windows) {
            "nvidia-smi.exe"
        } else {
            "nvidia-smi"
        };
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut fixed = Vec::new();
        if let Some(sys_root) = std::env::var_os("SystemRoot") {
            fixed.push(
                PathBuf::from(sys_root)
                    .join("System32")
                    .join("nvidia-smi.exe"),
            );
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            fixed.push(
                PathBuf::from(pf)
                    .join("NVIDIA Corporation")
                    .join("NVSMI")
                    .join("nvidia-smi.exe"),
            );
        }
        for candidate in fixed {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn query_nvidia_smi() -> (bool, Vec<GpuDeviceInfo>) {
    let Some(bin) = find_nvidia_smi() else {
        return (false, vec![]);
    };
    let mut cmd = Command::new(&bin);
    cmd.args([
        "--query-gpu=name,driver_version,memory.total,memory.free,compute_cap",
        "--format=csv,noheader,nounits",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW_FLAG);
    }

    let Ok(output) = cmd.output() else {
        return (false, vec![]);
    };
    if !output.status.success() {
        return (true, vec![]);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    (true, parse_nvidia_smi_csv(&text))
}

pub(crate) fn parse_nvidia_smi_csv(csv: &str) -> Vec<GpuDeviceInfo> {
    let mut out = Vec::new();
    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if cols.len() < 2 {
            continue;
        }
        let vram_total_mb = cols.get(2).and_then(|s| s.parse::<u64>().ok());
        let vram_free_mb = cols.get(3).and_then(|s| s.parse::<u64>().ok());
        out.push(GpuDeviceInfo {
            name: cols[0].to_string(),
            driver_version: cols[1].to_string(),
            compute_capability: cols.get(4).map(|s| s.to_string()),
            vram_total_mb,
            vram_free_mb,
        });
    }
    out
}

/// Recommends `Cpu` or `Cuda` for `spec` based on detected local hardware.
pub fn recommend_device(spec: &EngineSpec, caps: &HardwareCapabilities) -> DeviceRecommendation {
    let cuda_supported = spec
        .plans
        .get(&DeviceKind::Cuda)
        .is_some_and(|p| p.supported);
    if !cuda_supported {
        return DeviceRecommendation {
            engine: spec.engine,
            recommended: DeviceKind::Cpu,
            cuda_capable: caps.has_cuda_gpu(),
            reason: format!("{} managed packaging targets CPU execution.", spec.label),
        };
    }

    if !caps.has_cuda_gpu() {
        return DeviceRecommendation {
            engine: spec.engine,
            recommended: DeviceKind::Cpu,
            cuda_capable: false,
            reason: "No NVIDIA CUDA GPU/driver detected; recommending CPU.".into(),
        };
    }

    let min_vram_mb = match spec.engine {
        EngineId::Omnivoice => 4096,
        _ => 2048,
    };
    if let Some(vram) = caps.max_vram_total_mb()
        && vram < min_vram_mb
    {
        return DeviceRecommendation {
            engine: spec.engine,
            recommended: DeviceKind::Cpu,
            cuda_capable: true,
            reason: format!(
                "Detected NVIDIA GPU has {vram} MiB VRAM (< {min_vram_mb} MiB recommended for {}); recommending CPU.",
                spec.label
            ),
        };
    }

    DeviceRecommendation {
        engine: spec.engine,
        recommended: DeviceKind::Cuda,
        cuda_capable: true,
        reason: format!("Detected CUDA-capable NVIDIA GPU for {}.", spec.label),
    }
}

/// Queries available and total bytes on the filesystem containing `target_dir` (or its nearest existing ancestor).
pub fn query_disk_space(target_dir: &Path) -> Result<DiskSpaceInfo> {
    let abs = ensure_safe_root_ancestors(target_dir)?;
    let anchor = abs
        .ancestors()
        .find(|p| extended_fs_path(p).exists())
        .ok_or_else(|| {
            RuntimeError::UnsafePath(format!(
                "No existing ancestor directory found for {}",
                target_dir.display()
            ))
        })?
        .to_path_buf();

    query_volume_bytes(&anchor)
}

/// Verifies `target_dir` has at least `required_bytes + safety_margin_bytes` available.
pub fn ensure_sufficient_disk_space(
    target_dir: &Path,
    required_bytes: u64,
    safety_margin_bytes: u64,
    probe: &dyn HardwareProbe,
) -> Result<DiskSpaceInfo> {
    let info = probe.disk_space(target_dir)?;
    let needed = required_bytes.saturating_add(safety_margin_bytes);
    if info.available_bytes < needed {
        return Err(RuntimeError::InsufficientDiskSpace {
            path: info.anchor_path,
            required_bytes: needed,
            available_bytes: info.available_bytes,
        });
    }
    Ok(info)
}

#[cfg(windows)]
fn query_volume_bytes(anchor: &Path) -> Result<DiskSpaceInfo> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let fs_anchor = extended_fs_path(anchor);
    let wide: Vec<u16> = fs_anchor
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_available: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: wide is NUL-terminated UTF-16 and output pointers are valid writable u64s.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            &mut total_bytes,
            &mut total_free,
        )
    };
    if ok == 0 {
        return Err(RuntimeError::io(anchor, std::io::Error::last_os_error()));
    }
    Ok(DiskSpaceInfo {
        anchor_path: anchor.to_path_buf(),
        available_bytes: free_available,
        total_bytes,
    })
}

#[cfg(not(windows))]
fn query_volume_bytes(anchor: &Path) -> Result<DiskSpaceInfo> {
    let out = Command::new("df")
        .arg("-kP")
        .arg(anchor)
        .output()
        .map_err(|e| RuntimeError::io(anchor, e))?;
    if !out.status.success() {
        return Err(RuntimeError::io(
            anchor,
            std::io::Error::other("df -kP failed"),
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .nth(1)
        .ok_or_else(|| RuntimeError::io(anchor, std::io::Error::other("unexpected df output")))?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return Err(RuntimeError::io(
            anchor,
            std::io::Error::other("malformed df columns"),
        ));
    }
    let total_kb = cols[1].parse::<u64>().unwrap_or(0);
    let avail_kb = cols[3].parse::<u64>().unwrap_or(0);
    Ok(DiskSpaceInfo {
        anchor_path: anchor.to_path_buf(),
        available_bytes: avail_kb.saturating_mul(1024),
        total_bytes: total_kb.saturating_mul(1024),
    })
}

/// Checks site-packages on disk without spawning Python (fast inspection helper).
pub fn inspect_site_packages_fs(
    python_path: &Path,
    required_packages: &[String],
    require_cuda_torch: bool,
    require_cuda_ort: bool,
) -> (bool, Vec<String>, bool) {
    let site_dirs = site_packages_dirs(python_path);
    let mut missing = Vec::new();
    for pkg in required_packages {
        let norm = pkg.replace('-', "_");
        let found = site_dirs
            .iter()
            .any(|sp| sp.join(&norm).is_dir() || sp.join(format!("{norm}.py")).is_file());
        if !found {
            missing.push(pkg.clone());
        }
    }

    let mut wrong_backend = false;
    if require_cuda_torch {
        for sp in &site_dirs {
            let ver = sp.join("torch").join("version.py");
            if let Ok(text) = fs::read_to_string(&ver) {
                let sample = &text[..text.len().min(8192)];
                let cpu_only = sample.lines().any(|line| {
                    let t = line.trim_start();
                    t.starts_with("cuda")
                        && t.split_once('=').is_some_and(|(lhs, rhs)| {
                            lhs.trim() == "cuda" && rhs.trim().starts_with("None")
                        })
                });
                if cpu_only {
                    wrong_backend = true;
                    break;
                }
            }
        }
    }

    if require_cuda_ort {
        let mut checked_bundled = false;
        let mut has_cuda = false;
        for sp in &site_dirs {
            let lib_dir = sp.join("sherpa_onnx").join("lib");
            if let Ok(entries) = fs::read_dir(&lib_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.contains("providers_cuda") {
                        has_cuda = true;
                    } else if name.contains("onnxruntime") {
                        checked_bundled = true;
                    }
                }
            }
        }
        if !has_cuda {
            if checked_bundled {
                wrong_backend = true;
            } else {
                let has_ort = site_dirs.iter().any(|sp| {
                    sp.join("onnxruntime").is_dir() || sp.join("onnxruntime.py").is_file()
                });
                if !has_ort {
                    wrong_backend = true;
                }
            }
        }
    }

    (missing.is_empty() && !wrong_backend, missing, wrong_backend)
}

fn probe_python_runtime_subprocess(
    python_path: &Path,
    engine: EngineId,
    device: DeviceKind,
    requirement: &RuntimeRequirement,
) -> PythonProbeOutcome {
    if !python_path.is_file() {
        return PythonProbeOutcome {
            ok: false,
            cuda_detail: String::new(),
            missing_imports: vec![],
            detail: format!("Python executable not found: {}", python_path.display()),
        };
    }

    let mods_json =
        serde_json::to_string(&requirement.required_imports).unwrap_or_else(|_| "[]".into());
    let probe_code = format!(
        r"import importlib, importlib.util, json, pathlib
mods = {mods_json}
missing = []
for m in mods:
    try:
        importlib.import_module(m)
    except Exception as exc:
        missing.append(f'{{m}}: {{exc}}')
cuda_ok = True
cuda_detail = ''
if not missing and {req_torch}:
    import torch
    cuda_ok = bool(torch.cuda.is_available())
    if not cuda_ok:
        has_cuda_build = bool(getattr(getattr(torch, 'version', None), 'cuda', None))
        cuda_detail = 'hardware' if has_cuda_build else 'cpu_wheel'
if not missing and {req_ort}:
    cuda_ok = False
    cuda_detail = 'ort_provider'
    checked_bundled = False
    sherpa = importlib.import_module('sherpa_onnx')
    pkg_file = getattr(sherpa, '__file__', None)
    if isinstance(pkg_file, str) and pkg_file:
        lib_dir = pathlib.Path(pkg_file).resolve().parent / 'lib'
        if lib_dir.is_dir():
            entries = list(lib_dir.iterdir())
            if any('providers_cuda' in c.name.lower() and c.is_file() for c in entries):
                cuda_ok = True
                cuda_detail = ''
                checked_bundled = True
            elif any('onnxruntime' in c.name.lower() and c.is_file() for c in entries):
                checked_bundled = True
    if not checked_bundled and importlib.util.find_spec('onnxruntime') is not None:
        import onnxruntime as ort
        if 'CUDAExecutionProvider' in ort.get_available_providers():
            cuda_ok = True
            cuda_detail = ''
print(json.dumps({{'ok': (not missing) and cuda_ok, 'missing': missing, 'cuda_detail': cuda_detail}}))
",
        req_torch = if requirement.require_cuda_torch {
            "True"
        } else {
            "False"
        },
        req_ort = if requirement.require_cuda_ort {
            "True"
        } else {
            "False"
        },
    );

    let mut cmd = Command::new(python_path);
    cmd.args(["-P", "-s", "-c", &probe_code])
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW_FLAG);
    }

    let output = match cmd.output() {
        Ok(o) => o,
        Err(err) => {
            return PythonProbeOutcome {
                ok: false,
                cuda_detail: String::new(),
                missing_imports: vec![],
                detail: format!("Failed to spawn Python for {engine} ({device}): {err}"),
            };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail = stderr.trim();
        return PythonProbeOutcome {
            ok: false,
            cuda_detail: String::new(),
            missing_imports: vec![],
            detail: format!("Python probe exited with {}: {tail}", output.status),
        };
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let last_line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");

    #[derive(Deserialize)]
    struct RawProbe {
        ok: bool,
        #[serde(default)]
        missing: Vec<String>,
        #[serde(default)]
        cuda_detail: String,
    }

    match serde_json::from_str::<RawProbe>(last_line) {
        Ok(parsed) => PythonProbeOutcome {
            ok: parsed.ok,
            cuda_detail: parsed.cuda_detail,
            missing_imports: parsed.missing,
            detail: String::new(),
        },
        Err(_) => PythonProbeOutcome {
            ok: false,
            cuda_detail: String::new(),
            missing_imports: vec![],
            detail: "Invalid JSON output from Python runtime probe".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ManifestBundle;
    use tempfile::TempDir;

    #[test]
    fn python_probe_reports_actual_import_results() {
        let executable = if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        };
        let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(executable))
            .find(|p| p.is_file())
            .expect("Python 3.11+ on PATH");
        let bundle = ManifestBundle::builtin();
        let engine = EngineId::Espeak;
        let device = DeviceKind::Cpu;
        let mut req = bundle
            .engine(engine)
            .unwrap()
            .plan(device)
            .unwrap()
            .runtime
            .clone();
        req.required_imports = vec!["json".into()];
        let probe = |req: &RuntimeRequirement| {
            probe_python_runtime_subprocess(&python, engine, device, req)
        };
        let ok = probe(&req);
        assert!(ok.ok, "{}", ok.detail);
        req.required_imports
            .push("_noveloud_missing_test_module".into());
        let missing = probe(&req);
        assert!(!missing.ok);
        assert_eq!(missing.missing_imports.len(), 1, "{}", missing.detail);
        assert!(missing.missing_imports[0].starts_with("_noveloud_missing_test_module:"));
    }

    #[test]
    fn parses_nvidia_smi_csv_rows() {
        let csv = "NVIDIA GeForce RTX 4070, 560.94, 12282, 11800, 8.9\n\
                   NVIDIA GeForce GTX 1650, 560.94, 4096, 3900\n";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "NVIDIA GeForce RTX 4070");
        assert_eq!(gpus[0].vram_total_mb, Some(12282));
        assert_eq!(gpus[0].compute_capability.as_deref(), Some("8.9"));
        assert_eq!(gpus[1].compute_capability, None);
        assert_eq!(gpus[1].vram_free_mb, Some(3900));
    }

    #[test]
    fn device_recommendation_respects_engine_and_vram() {
        let bundle = ManifestBundle::builtin();
        let cpu_caps = StaticHardwareProbe::cpu_only(10_000_000_000).hardware;
        let gpu_caps = StaticHardwareProbe::with_cuda_gpu(10_000_000_000, 8192).hardware;
        let small_gpu_caps = StaticHardwareProbe::with_cuda_gpu(10_000_000_000, 2048).hardware;

        assert_eq!(
            recommend_device(bundle.engine(EngineId::Vieneu).unwrap(), &cpu_caps).recommended,
            DeviceKind::Cpu
        );
        assert_eq!(
            recommend_device(bundle.engine(EngineId::Vieneu).unwrap(), &gpu_caps).recommended,
            DeviceKind::Cuda
        );
        // Kokoro only supports CPU even with a GPU.
        assert_eq!(
            recommend_device(bundle.engine(EngineId::Kokoro).unwrap(), &gpu_caps).recommended,
            DeviceKind::Cpu
        );
        // OmniVoice needs >= 4096 MiB VRAM for CUDA recommendation.
        assert_eq!(
            recommend_device(bundle.engine(EngineId::Omnivoice).unwrap(), &small_gpu_caps)
                .recommended,
            DeviceKind::Cpu
        );
    }

    #[test]
    fn disk_space_check_queries_real_volume_and_enforces_margin() {
        let tmp = TempDir::new().unwrap();
        let missing_sub = tmp.path().join("nested").join("runtime");
        let real = query_disk_space(&missing_sub).unwrap();
        assert!(real.total_bytes > 0);
        assert!(real.available_bytes > 0);

        let low = StaticHardwareProbe::cpu_only(1_000);
        let err = ensure_sufficient_disk_space(&missing_sub, 900, 200, &low).unwrap_err();
        assert!(matches!(err, RuntimeError::InsufficientDiskSpace { .. }));

        let ok = ensure_sufficient_disk_space(&missing_sub, 800, 200, &low).unwrap();
        assert_eq!(ok.available_bytes, 1_000);
    }
}
