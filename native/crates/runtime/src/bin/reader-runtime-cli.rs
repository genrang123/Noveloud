//! CLI tool for testing and inspecting `reader-runtime` offline and locally.

use anyhow::{Context, Result, bail};
use reader_runtime::{
    DescribeQuery, DeviceKind, DownloadConfig, EngineId, HostAllowlist, InstallOptions,
    ManifestBundle, RuntimeManager, RuntimeProfile, SystemHardwareProbe, default_user_runtime_root,
    describe_install, detect_system_hardware, discover_profile_in_root, manifest_gaps,
    manifest_gaps_markdown, query_disk_space, recommend_device, verify_installation,
};
use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

#[derive(Serialize)]
struct HardwareOutput {
    capabilities: reader_runtime::HardwareCapabilities,
    recommendations: Vec<reader_runtime::DeviceRecommendation>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(());
    };
    let rest = &args[1..];
    match cmd {
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        "hardware" => cmd_hardware(rest),
        "disk-space" => cmd_disk_space(rest),
        "manifests" => cmd_manifests(rest),
        "gaps" => cmd_gaps(rest),
        "describe" => cmd_describe(rest),
        "verify" => cmd_verify(rest),
        "install" => cmd_install_or_repair(rest, false),
        "repair" => cmd_install_or_repair(rest, true),
        other => bail!("Unknown subcommand {other:?}. Run with --help for usage."),
    }
}

fn print_usage() {
    println!(
        "\
reader-runtime-cli — M6 Windows user-local TTS runtime & model packaging tool

USAGE:
  reader-runtime-cli hardware [--json]
  reader-runtime-cli disk-space [--path <dir>] [--required-bytes <n>] [--json]
  reader-runtime-cli manifests [--engine <engine>] [--manifest <json>] [--json]
  reader-runtime-cli gaps [--json]
  reader-runtime-cli describe --engine <engine> [--device <cpu|cuda>] [--root <dir>]
                              [--python <exe>] [--model <dir>] [--hf-cache <dir>]
                              [--voice-dir <dir>] [--lang <tag>] [--probe-runtime] [--json]
  reader-runtime-cli verify --engine <engine> [--device <cpu|cuda>] [--root <dir>]
                            [--python <exe>] [--model <dir>] [--hf-cache <dir>]
                            [--manifest <json>] [--probe-runtime] [--json]
  reader-runtime-cli install --engine <engine> [--device <cpu|cuda>] [--root <dir>]
                             [--voice-dir <dir>] [--manifest <json>] [--model-only]
                             [--allow-loopback-http] [--dry-run] [--json]
  reader-runtime-cli repair --engine <engine> [--device <cpu|cuda>] [--root <dir>]
                            [--voice-dir <dir>] [--manifest <json>] [--model-only]
                            [--allow-loopback-http] [--dry-run] [--json]"
    );
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn opt_val<'a>(args: &'a [String], flag: &str) -> Result<Option<&'a str>> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .with_context(|| format!("Missing value for {flag}"))?;
            return Ok(Some(val.as_str()));
        }
        i += 1;
    }
    Ok(None)
}

fn req_val<'a>(args: &'a [String], flag: &str) -> Result<&'a str> {
    opt_val(args, flag)?.with_context(|| format!("Missing required flag {flag}"))
}

fn load_bundle(args: &[String], allow_loopback: bool) -> Result<ManifestBundle> {
    if let Some(path) = opt_val(args, "--manifest")? {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read manifest file {path}"))?;
        let allowlist = if allow_loopback {
            HostAllowlist::loopback_for_tests(None)
        } else {
            HostAllowlist::official()
        };
        return ManifestBundle::from_json_str(&raw, &allowlist).map_err(Into::into);
    }
    Ok(ManifestBundle::builtin())
}

fn cmd_hardware(args: &[String]) -> Result<()> {
    let json_mode = has_flag(args, "--json");
    let caps = detect_system_hardware();
    let bundle = ManifestBundle::builtin();
    let recommendations: Vec<_> = EngineId::ALL
        .iter()
        .filter_map(|id| bundle.engine(*id).ok())
        .map(|spec| recommend_device(spec, &caps))
        .collect();

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&HardwareOutput {
                capabilities: caps,
                recommendations,
            })?
        );
        return Ok(());
    }

    println!(
        "OS: {} | Arch: {} | Logical cores: {} | AVX2: {}",
        caps.os, caps.cpu.arch, caps.cpu.logical_cores, caps.cpu.has_avx2
    );
    println!(
        "CUDA driver DLL: {} | nvidia-smi: {} | GPUs: {}",
        caps.cuda_driver_dll_present,
        caps.nvidia_smi_available,
        caps.gpus.len()
    );
    for gpu in &caps.gpus {
        println!(
            "  GPU: {} (driver {}, VRAM total={:?} MiB, free={:?} MiB)",
            gpu.name, gpu.driver_version, gpu.vram_total_mb, gpu.vram_free_mb
        );
    }
    for rec in &recommendations {
        println!(
            "  {}: recommend {} ({})",
            rec.engine, rec.recommended, rec.reason
        );
    }
    Ok(())
}

fn cmd_disk_space(args: &[String]) -> Result<()> {
    let json_mode = has_flag(args, "--json");
    let target = match opt_val(args, "--path")? {
        Some(p) => PathBuf::from(p),
        None => default_user_runtime_root()?,
    };
    let required = opt_val(args, "--required-bytes")?
        .map(|s| s.parse::<u64>())
        .transpose()
        .context("--required-bytes must be an unsigned integer")?
        .unwrap_or(0);

    let info = query_disk_space(&target)?;
    let sufficient = info.available_bytes >= required;

    if json_mode {
        #[derive(Serialize)]
        struct DiskOut {
            anchor_path: PathBuf,
            available_bytes: u64,
            total_bytes: u64,
            required_bytes: u64,
            sufficient: bool,
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&DiskOut {
                anchor_path: info.anchor_path,
                available_bytes: info.available_bytes,
                total_bytes: info.total_bytes,
                required_bytes: required,
                sufficient,
            })?
        );
    } else {
        println!(
            "Anchor: {} | Available: {} bytes | Total: {} bytes | Required: {} bytes | Sufficient: {}",
            info.anchor_path.display(),
            info.available_bytes,
            info.total_bytes,
            required,
            sufficient
        );
    }
    if !sufficient {
        bail!(
            "Insufficient disk space: need {required} bytes, available {} bytes",
            info.available_bytes
        );
    }
    Ok(())
}

fn cmd_manifests(args: &[String]) -> Result<()> {
    let json_mode = has_flag(args, "--json");
    let bundle = load_bundle(args, has_flag(args, "--allow-loopback-http"))?;
    let filter: Option<EngineId> = opt_val(args, "--engine")?.map(|s| s.parse()).transpose()?;

    if json_mode {
        if let Some(id) = filter {
            println!("{}", serde_json::to_string_pretty(bundle.engine(id)?)?);
        } else {
            println!("{}", serde_json::to_string_pretty(&bundle)?);
        }
        return Ok(());
    }

    for (id, spec) in &bundle.engines {
        if filter.is_some_and(|f| f != *id) {
            continue;
        }
        println!(
            "{} ({}) — {} | license={:?}",
            spec.engine, spec.label, spec.source_label, spec.provenance.status
        );
        for (dev, plan) in &spec.plans {
            println!(
                "  device={dev} supported={} estimated_bytes={} env={}",
                plan.supported,
                plan.estimated_bytes(),
                plan.runtime.env_name
            );
        }
    }
    Ok(())
}

fn cmd_gaps(args: &[String]) -> Result<()> {
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&manifest_gaps())?);
    } else {
        print!("{}", manifest_gaps_markdown());
    }
    Ok(())
}

fn resolve_profile_from_args(
    args: &[String],
    bundle: &ManifestBundle,
    engine: EngineId,
    device: DeviceKind,
) -> Result<RuntimeProfile> {
    let mut prof = if let Some(root) = opt_val(args, "--root")? {
        discover_profile_in_root(bundle, Path::new(root), engine, device)
    } else {
        RuntimeProfile {
            device: device.to_string(),
            ..Default::default()
        }
    };
    if let Some(py) = opt_val(args, "--python")? {
        prof.python = py.to_string();
    }
    if let Some(model) = opt_val(args, "--model")? {
        prof.model = model.to_string();
    }
    if let Some(hf) = opt_val(args, "--hf-cache")? {
        prof.hf_cache = hf.to_string();
    }
    Ok(prof)
}

fn cmd_describe(args: &[String]) -> Result<()> {
    let engine_raw = req_val(args, "--engine")?;
    let device_raw = opt_val(args, "--device")?.unwrap_or("cpu");
    let bundle = load_bundle(args, false)?;
    let profile = if let Ok(eng) = engine_raw.parse::<EngineId>()
        && let Ok(dev) = device_raw.parse::<DeviceKind>()
    {
        resolve_profile_from_args(args, &bundle, eng, dev)?
    } else {
        RuntimeProfile {
            device: device_raw.to_string(),
            ..Default::default()
        }
    };
    let voice_dir = opt_val(args, "--voice-dir")?.map(PathBuf::from);
    let target_lang = opt_val(args, "--lang")?;
    let probe_rt = has_flag(args, "--probe-runtime");
    let probe = SystemHardwareProbe;

    let report = describe_install(
        &bundle,
        engine_raw,
        DescribeQuery {
            profile: Some(&profile),
            device_override: Some(device_raw),
            voice_dir: voice_dir.as_deref(),
            target_language: target_lang,
            probe_runtime: probe_rt,
        },
        &probe,
    );
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "status={:?} needed={} available={} verification={:?} reason={}",
            report.status, report.needed, report.available, report.verification, report.reason
        );
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<()> {
    let engine: EngineId = req_val(args, "--engine")?.parse()?;
    let device: DeviceKind = opt_val(args, "--device")?.unwrap_or("cpu").parse()?;
    let bundle = load_bundle(args, has_flag(args, "--allow-loopback-http"))?;
    let profile = resolve_profile_from_args(args, &bundle, engine, device)?;
    let probe = SystemHardwareProbe;
    let cancel = AtomicBool::new(false);

    let report = verify_installation(
        &bundle,
        engine,
        device,
        &profile,
        has_flag(args, "--probe-runtime"),
        &probe,
        &cancel,
    )?;
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "engine={} device={} healthy={} repairable={} verified={} missing={} corrupt={}",
            report.engine,
            report.device,
            report.healthy,
            report.repairable,
            report.verified_files.len(),
            report.missing_files.len(),
            report.size_mismatches.len()
                + report.hash_mismatches.len()
                + report.corrupt_configs.len()
        );
    }
    if !report.healthy {
        bail!("Verification found missing or corrupted runtime/model files");
    }
    Ok(())
}

fn cmd_install_or_repair(args: &[String], is_repair: bool) -> Result<()> {
    let engine: EngineId = req_val(args, "--engine")?.parse()?;
    let device: DeviceKind = opt_val(args, "--device")?.unwrap_or("cpu").parse()?;
    let allow_loopback = has_flag(args, "--allow-loopback-http");
    let bundle = load_bundle(args, allow_loopback)?;
    let root = match opt_val(args, "--root")? {
        Some(r) => PathBuf::from(r),
        None => default_user_runtime_root()?,
    };
    let mut opts = InstallOptions::new(&root, device);
    opts.voice_dir = opt_val(args, "--voice-dir")?.map(PathBuf::from);
    opts.model_only = has_flag(args, "--model-only");
    if allow_loopback {
        opts.download_config = DownloadConfig {
            allowlist: HostAllowlist::loopback_for_tests(None),
            ..DownloadConfig::default()
        };
    }

    let mgr = RuntimeManager::with_system_defaults(&bundle);
    let cancel = AtomicBool::new(false);

    if has_flag(args, "--dry-run") {
        let plan = mgr.plan_install(engine, &opts, &cancel)?;
        if has_flag(args, "--json") {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            println!(
                "dry-run: engine={} device={} download_bytes={} required_disk={} available_disk={} sufficient={}",
                plan.engine,
                plan.device,
                plan.download_bytes_needed,
                plan.required_disk_bytes,
                plan.available_disk_bytes,
                plan.disk_sufficient
            );
        }
        return Ok(());
    }

    if is_repair {
        let rep = mgr.repair(engine, &opts, None, &cancel)?;
        if has_flag(args, "--json") {
            println!("{}", serde_json::to_string_pretty(&rep)?);
        } else {
            println!(
                "repaired {} ({}): repaired={} reused={} healthy={}",
                rep.engine,
                rep.device,
                rep.repaired_files.len(),
                rep.reused_files.len(),
                rep.verification_after.healthy
            );
        }
    } else {
        let res = mgr.install(engine, &opts, None, &cancel)?;
        if has_flag(args, "--json") {
            println!("{}", serde_json::to_string_pretty(&res)?);
        } else {
            println!(
                "installed {} ({}): downloaded={} reused={} model={}",
                engine, device, res.downloaded_artifacts, res.reused_artifacts, res.profile.model
            );
        }
    }
    Ok(())
}
