//! End-to-end offline tests for M6 `reader-runtime` packaging, resume, repair, and CLI.

use reader_runtime::download::hex_lower;
use reader_runtime::{
    ArchiveFormat, DescribeQuery, DeviceKind, DownloadArtifact, DownloadConfig, EngineDevicePlan,
    EngineId, EngineSpec, HfRepoManifest, HostAllowlist, InstallOptions, LicenseReviewStatus,
    ManifestBundle, ProvenanceNotice, RuntimeError, RuntimeManager, RuntimeRequirement,
    StaticHardwareProbe, StructuralValidator, WindowsMsiExtractor, describe_install,
    verify_installation,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

struct LocalTestHttp {
    port: u16,
    hits: Arc<AtomicUsize>,
    ranges_seen: Arc<Mutex<Vec<Option<u64>>>>,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    drop_after_bytes: Arc<Mutex<Option<usize>>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl LocalTestHttp {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let ranges_seen = Arc::new(Mutex::new(Vec::new()));
        let files = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
        let drop_after_bytes = Arc::new(Mutex::new(None::<usize>));

        let hits_c = Arc::clone(&hits);
        let ranges_c = Arc::clone(&ranges_seen);
        let files_c = Arc::clone(&files);
        let drop_c = Arc::clone(&drop_after_bytes);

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
                ranges_c.lock().unwrap().push(range_start);

                let maybe_data = files_c.lock().unwrap().get(&path).cloned();
                if let Some(data) = maybe_data {
                    let drop_cap = drop_c.lock().unwrap().take();
                    if let Some(start) = range_start {
                        let s = start as usize;
                        let slice = &data[s..];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{}/{}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            data.len() - 1,
                            data.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(slice);
                    } else if let Some(cap) = drop_cap {
                        // Advertise full Content-Length, then truncate TCP stream early to test .part resume!
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&data[..cap.min(data.len())]);
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&data);
                    }
                } else {
                    let _ =
                        stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                }
                let _ = stream.flush();
            }
        });

        Self {
            port,
            hits,
            ranges_seen,
            files,
            drop_after_bytes,
            join: Some(join),
        }
    }
}

impl Drop for LocalTestHttp {
    fn drop(&mut self) {
        let _ = reqwest::blocking::get(format!("http://127.0.0.1:{}/__shutdown", self.port));
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn make_fake_venv(env_dir: &Path, packages: &[&str], cuda_torch: bool) -> PathBuf {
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
        let dir = sp.join(pkg.replace('-', "_"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("__init__.py"), b"").unwrap();
        if *pkg == "torch" {
            let ver = if cuda_torch {
                "cuda = '12.8'\n"
            } else {
                "cuda = None\n"
            };
            fs::write(dir.join("version.py"), ver).unwrap();
        }
    }
    py
}

fn synthetic_vieneu_and_kokoro_bundle(port: u16) -> (ManifestBundle, BTreeMap<String, Vec<u8>>) {
    let mut files = BTreeMap::new();
    let mut art = |repo: &str, rev: &str, rel: &str, body: &[u8]| -> DownloadArtifact {
        let url_path = format!("/{repo}/{rev}/{rel}");
        files.insert(url_path.clone(), body.to_vec());
        DownloadArtifact {
            rel_path: rel.to_string(),
            url: format!("http://127.0.0.1:{port}{url_path}"),
            size_bytes: body.len() as u64,
            sha256: sha256_hex(body),
            archive_format: ArchiveFormat::File,
        }
    };

    let v_rev = "61b85e3d937fbbacb387714180e8182823512523";
    let m_onnx_rev = "ceff0d0749bfb3fa2d61149794ec6feef0d1e1ae";
    let m_pt_rev = "6aa02b01e445cc585582cf0ba480bc3ea6c8dd68";

    let v_cpu = HfRepoManifest {
        repo_id: "pnnbao-ump/VieNeu-TTS-v3-Turbo".into(),
        revision: v_rev.into(),
        files: vec![
            art("v", v_rev, "config.json", br#"{"model":"vieneu"}"#),
            art("v", v_rev, "onnx_update/config.json", br#"{"n_vq":16}"#),
            art("v", v_rev, "onnx_update/tokenizer.json", b"{}"),
            art("v", v_rev, "onnx_update/vieneu_acoustic_cached.onnx", b"ac"),
            art("v", v_rev, "onnx_update/vieneu_backbone_shared.data", b"bb"),
            art("v", v_rev, "onnx_update/vieneu_decode_step.onnx", b"dec"),
            art("v", v_rev, "onnx_update/vieneu_prefill.onnx", b"pre"),
            art("v", v_rev, "onnx_update/vieneu_v3_heads.npz", b"heads"),
        ],
    };
    let moss_onnx = HfRepoManifest {
        repo_id: "OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano-ONNX".into(),
        revision: m_onnx_rev.into(),
        files: vec![
            art("mo", m_onnx_rev, "codec_browser_onnx_meta.json", b"{}"),
            art(
                "mo",
                m_onnx_rev,
                "moss_audio_tokenizer_decode_full.onnx",
                b"df",
            ),
            art(
                "mo",
                m_onnx_rev,
                "moss_audio_tokenizer_decode_shared.data",
                b"ds",
            ),
            art(
                "mo",
                m_onnx_rev,
                "moss_audio_tokenizer_decode_step.onnx",
                b"dt",
            ),
            art("mo", m_onnx_rev, "moss_audio_tokenizer_encode.data", b"ed"),
            art("mo", m_onnx_rev, "moss_audio_tokenizer_encode.onnx", b"eo"),
        ],
    };

    let v_cuda = HfRepoManifest {
        repo_id: "pnnbao-ump/VieNeu-TTS-v3-Turbo".into(),
        revision: v_rev.into(),
        files: vec![
            art("v", v_rev, "config.json", br#"{"model":"vieneu"}"#),
            art("v", v_rev, "denoiser.onnx", b"den"),
            art("v", v_rev, "speaker_encoder.onnx", b"spk"),
            art("v", v_rev, "update/config.json", b"{}"),
            art("v", v_rev, "update/model.safetensors", b"pt-weights"),
            art("v", v_rev, "update/special_tokens_map.json", b"{}"),
            art("v", v_rev, "update/tokenizer.json", b"{}"),
            art("v", v_rev, "update/tokenizer_config.json", b"{}"),
        ],
    };
    let moss_pt = HfRepoManifest {
        repo_id: "OpenMOSS-Team/MOSS-Audio-Tokenizer-Nano".into(),
        revision: m_pt_rev.into(),
        files: vec![
            art("mp", m_pt_rev, "__init__.py", b"#"),
            art("mp", m_pt_rev, "config.json", b"{}"),
            art(
                "mp",
                m_pt_rev,
                "configuration_moss_audio_tokenizer.py",
                b"x=1",
            ),
            art(
                "mp",
                m_pt_rev,
                "model-00001-of-00001.safetensors",
                b"moss-pt",
            ),
            art("mp", m_pt_rev, "model.safetensors.index.json", b"{}"),
            art("mp", m_pt_rev, "modeling_moss_audio_tokenizer.py", b"y=2"),
        ],
    };

    let mut v_plans = BTreeMap::new();
    v_plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "venv".into(),
                required_imports: vec!["vieneu".into(), "onnxruntime".into()],
                required_packages_fs: vec!["vieneu".into(), "onnxruntime".into()],
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![v_cpu, moss_onnx],
            direct_files: vec![],
            archive: None,
            model_subdir: String::new(),
            unsupported_reason: String::new(),
        },
    );
    v_plans.insert(
        DeviceKind::Cuda,
        EngineDevicePlan {
            device: DeviceKind::Cuda,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "venv".into(),
                required_imports: vec!["vieneu".into(), "torch".into()],
                required_packages_fs: vec!["vieneu".into(), "torch".into()],
                pip_steps: vec![],
                require_cuda_torch: true,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![v_cuda, moss_pt],
            direct_files: vec![],
            archive: None,
            model_subdir: String::new(),
            unsupported_reason: String::new(),
        },
    );

    let kokoro_tar_bz2: Vec<u8> = vec![
        0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x26, 0x08, 0x94, 0x72, 0x00,
        0x01, 0x7a, 0xff, 0x84, 0xc3, 0x90, 0x00, 0x80, 0x40, 0x03, 0xff, 0xd0, 0x80, 0x20, 0x00,
        0x00, 0xfe, 0xef, 0xdf, 0x40, 0x00, 0x01, 0x07, 0xa8, 0x30, 0x01, 0x58, 0x00, 0x60, 0x34,
        0x64, 0x34, 0x18, 0x40, 0x34, 0x03, 0x4d, 0x00, 0x01, 0x80, 0xd1, 0x90, 0xd0, 0x61, 0x00,
        0xd0, 0x0d, 0x34, 0x00, 0x02, 0x29, 0x13, 0x41, 0x1a, 0x35, 0x47, 0xb4, 0x4f, 0x54, 0xda,
        0x9e, 0x93, 0xd4, 0xf5, 0x3c, 0x8c, 0xa7, 0x8a, 0x68, 0xf2, 0x9c, 0x97, 0xd7, 0xa5, 0xfd,
        0xbe, 0x27, 0x3c, 0x0d, 0x64, 0x36, 0x2f, 0x94, 0xb4, 0xd1, 0x28, 0x86, 0xdc, 0xc8, 0x0e,
        0x42, 0xc0, 0x89, 0xe9, 0xb0, 0x9e, 0xcc, 0xa5, 0x41, 0x68, 0x97, 0x95, 0x2e, 0xab, 0x2c,
        0xa4, 0xec, 0xd1, 0x6c, 0x2c, 0x23, 0xad, 0x61, 0x12, 0x4b, 0xca, 0xc9, 0xad, 0x4b, 0xfb,
        0x59, 0x26, 0x10, 0x53, 0xdf, 0xae, 0xcf, 0x82, 0x55, 0x2e, 0xb5, 0xe6, 0x63, 0x45, 0xa7,
        0x49, 0xcb, 0x36, 0x94, 0x88, 0x34, 0x26, 0x99, 0x0b, 0xc5, 0x60, 0x17, 0x1f, 0xd3, 0xc3,
        0x8f, 0x1c, 0x51, 0x2b, 0x16, 0x16, 0xbd, 0x80, 0x71, 0x5a, 0x85, 0xdb, 0x9e, 0xfd, 0xed,
        0x56, 0xac, 0x27, 0x75, 0xba, 0xeb, 0x29, 0x4b, 0x77, 0x1b, 0xa4, 0xb2, 0xcf, 0x25, 0x89,
        0x27, 0x0b, 0x2f, 0x2e, 0x33, 0x44, 0xd6, 0x16, 0xe2, 0x2b, 0x59, 0xb0, 0x93, 0x5c, 0xc9,
        0x75, 0x05, 0xaa, 0x56, 0xd7, 0x72, 0xdb, 0x59, 0x3b, 0x56, 0x73, 0x16, 0xd2, 0x05, 0x98,
        0xb2, 0x1a, 0x96, 0x17, 0x83, 0xfc, 0x83, 0xa9, 0xf6, 0x59, 0x2f, 0x54, 0xe7, 0xcf, 0x7b,
        0xba, 0x51, 0x06, 0xf9, 0x0b, 0xdc, 0xae, 0xaf, 0xcf, 0x63, 0xa1, 0x9e, 0xc4, 0x32, 0xd3,
        0x71, 0x2e, 0x5a, 0x56, 0xf3, 0x97, 0x63, 0x89, 0x3f, 0x17, 0x1f, 0xef, 0x1e, 0x3c, 0xd6,
        0xb9, 0x6b, 0x5d, 0x5e, 0x56, 0x24, 0xb9, 0x14, 0xa4, 0x00, 0x4c, 0xbd, 0x64, 0x4f, 0x13,
        0x21, 0x7b, 0xaf, 0x9f, 0x73, 0x5e, 0xd5, 0xdb, 0x91, 0xdc, 0x5d, 0xde, 0x94, 0x59, 0x9f,
        0x59, 0xe0, 0xb8, 0x2e, 0x1a, 0xa3, 0xe9, 0xec, 0xbe, 0x16, 0x65, 0x4b, 0xf7, 0x2c, 0x4c,
        0xcb, 0xf8, 0x5c, 0xfa, 0x0d, 0x4b, 0xb3, 0xca, 0xc2, 0xe1, 0x4d, 0x25, 0xf8, 0x98, 0x22,
        0x7f, 0xc5, 0xdc, 0x91, 0x4e, 0x14, 0x24, 0x09, 0x82, 0x25, 0x1c, 0x80,
    ];
    files.insert("/kokoro.tar.bz2".into(), kokoro_tar_bz2.clone());
    let kokoro_arch = DownloadArtifact {
        rel_path: "kokoro-multi-lang-v1_0.tar.bz2".into(),
        url: format!("http://127.0.0.1:{port}/kokoro.tar.bz2"),
        size_bytes: kokoro_tar_bz2.len() as u64,
        sha256: sha256_hex(&kokoro_tar_bz2),
        archive_format: ArchiveFormat::TarBz2,
    };

    let mut k_plans = BTreeMap::new();
    k_plans.insert(
        DeviceKind::Cpu,
        EngineDevicePlan {
            device: DeviceKind::Cpu,
            supported: true,
            runtime: RuntimeRequirement {
                env_name: "kokoro".into(),
                required_imports: vec!["sherpa_onnx".into()],
                required_packages_fs: vec!["sherpa_onnx".into()],
                pip_steps: vec![],
                require_cuda_torch: false,
                require_cuda_ort: false,
                supported_python_versions: vec![],
            },
            hf_repos: vec![],
            direct_files: vec![],
            archive: Some(kokoro_arch),
            model_subdir: "Kokoro".into(),
            unsupported_reason: String::new(),
        },
    );

    let mut engines = BTreeMap::new();
    engines.insert(
        EngineId::Vieneu,
        EngineSpec {
            engine: EngineId::Vieneu,
            label: "VieNeu v3 Turbo".into(),
            summary: "test".into(),
            languages: vec!["vi".into()],
            supports_any_language: false,
            requires_hf_cache: true,
            requires_voice_presets: false,
            supported_devices: vec![DeviceKind::Cpu, DeviceKind::Cuda],
            source_label: "local".into(),
            provenance: ProvenanceNotice {
                spdx_or_license: "test".into(),
                status: LicenseReviewStatus::PendingLicenseReview,
                output_rights_note: "test".into(),
                pending_review_items: vec![],
            },
            plans: v_plans,
        },
    );
    engines.insert(
        EngineId::Kokoro,
        EngineSpec {
            engine: EngineId::Kokoro,
            label: "Kokoro".into(),
            summary: "test".into(),
            languages: vec!["en-US".into()],
            supports_any_language: false,
            requires_hf_cache: false,
            requires_voice_presets: false,
            supported_devices: vec![DeviceKind::Cpu],
            source_label: "local".into(),
            provenance: ProvenanceNotice {
                spdx_or_license: "Apache-2.0".into(),
                status: LicenseReviewStatus::CopyleftReviewRequired,
                output_rights_note: "test".into(),
                pending_review_items: vec![],
            },
            plans: k_plans,
        },
    );

    (
        ManifestBundle {
            schema_version: 1,
            engines,
        },
        files,
    )
}

#[test]
fn vieneu_cpu_then_cuda_preserves_custom_files_and_idempotent() {
    let server = LocalTestHttp::start();
    let (bundle, files) = synthetic_vieneu_and_kokoro_bundle(server.port);
    *server.files.lock().unwrap() = files;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("runtime");
    make_fake_venv(
        &root.join("venv"),
        &["vieneu", "onnxruntime", "torch"],
        true,
    );

    let probe = StaticHardwareProbe::with_cuda_gpu(4_000_000_000, 8192);
    let msi = WindowsMsiExtractor;
    let val = StructuralValidator;
    let mgr = RuntimeManager {
        bundle: &bundle,
        probe: &probe,
        msi_extractor: &msi,
        validator: &val,
    };
    let cancel = AtomicBool::new(false);

    let mut cpu_opts = InstallOptions::new(&root, DeviceKind::Cpu);
    cpu_opts.download_config = DownloadConfig {
        allowlist: HostAllowlist::loopback_for_tests(Some(server.port)),
        timeout: Duration::from_secs(5),
        max_attempts: 2,
        retry_base_delay: Duration::from_millis(5),
    };

    let cpu_res = mgr
        .install(EngineId::Vieneu, &cpu_opts, None, &cancel)
        .unwrap();
    assert_eq!(cpu_res.downloaded_artifacts, 14);
    for repo in &bundle
        .engine(EngineId::Vieneu)
        .unwrap()
        .plan(DeviceKind::Cpu)
        .unwrap()
        .hf_repos
    {
        let reference = root
            .join("models")
            .join(repo.cache_dir_name().unwrap())
            .join("refs/main");
        assert_eq!(fs::read(reference).unwrap(), repo.revision.as_bytes());
    }
    assert_eq!(server.hits.load(Ordering::SeqCst), 14);

    // Custom user voice config inside snapshot must survive re-run and CUDA install
    let custom = PathBuf::from(&cpu_res.profile.model).join("voices_v3_turbo.json");
    fs::write(&custom, b"{\"custom\":true}").unwrap();

    let cpu_res2 = mgr
        .install(EngineId::Vieneu, &cpu_opts, None, &cancel)
        .unwrap();
    assert_eq!(cpu_res2.downloaded_artifacts, 0);
    assert_eq!(cpu_res2.reused_artifacts, 14);
    assert_eq!(server.hits.load(Ordering::SeqCst), 14);
    assert_eq!(fs::read(&custom).unwrap(), b"{\"custom\":true}");

    let mut cuda_opts = cpu_opts.clone();
    cuda_opts.device = DeviceKind::Cuda;
    let cuda_res = mgr
        .install(EngineId::Vieneu, &cuda_opts, None, &cancel)
        .unwrap();
    // config.json already verified -> 13 new files downloaded (7 model + 6 MOSS PT)
    assert_eq!(cuda_res.downloaded_artifacts, 13);
    assert_eq!(cuda_res.reused_artifacts, 1);
    assert_eq!(fs::read(&custom).unwrap(), b"{\"custom\":true}");
    assert!(
        PathBuf::from(&cuda_res.profile.model)
            .join("onnx_update/vieneu_prefill.onnx")
            .is_file()
    );
    assert!(
        PathBuf::from(&cuda_res.profile.model)
            .join("update/model.safetensors")
            .is_file()
    );

    let ver_cpu = verify_installation(
        &bundle,
        EngineId::Vieneu,
        DeviceKind::Cpu,
        &cpu_res.profile,
        false,
        &probe,
        &cancel,
    )
    .unwrap();
    assert!(ver_cpu.healthy);

    let ver_cuda = verify_installation(
        &bundle,
        EngineId::Vieneu,
        DeviceKind::Cuda,
        &cuda_res.profile,
        false,
        &probe,
        &cancel,
    )
    .unwrap();
    assert!(ver_cuda.healthy);
}

#[test]
fn kokoro_tar_bz2_install_and_truncated_stream_resume() {
    let server = LocalTestHttp::start();
    let (bundle, files) = synthetic_vieneu_and_kokoro_bundle(server.port);
    *server.files.lock().unwrap() = files;
    // Truncate first HTTP response after 120 bytes so .dl-cache/*.part is written and resumed via Range on retry!
    *server.drop_after_bytes.lock().unwrap() = Some(120);

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("runtime");
    make_fake_venv(&root.join("kokoro"), &["sherpa_onnx"], false);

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
        timeout: Duration::from_secs(5),
        max_attempts: 3,
        retry_base_delay: Duration::from_millis(5),
    };
    let cancel = AtomicBool::new(false);

    let res = mgr.install(EngineId::Kokoro, &opts, None, &cancel).unwrap();
    assert_eq!(server.hits.load(Ordering::SeqCst), 2);
    assert_eq!(*server.ranges_seen.lock().unwrap(), vec![None, Some(120)]);

    let desc = describe_install(
        &bundle,
        "kokoro",
        DescribeQuery {
            profile: Some(&res.profile),
            target_language: Some("en-US"),
            ..Default::default()
        },
        &probe,
    );
    assert!(!desc.needed);
    assert_eq!(desc.detected_languages, vec!["en-US"]);
}

#[test]
fn omnivoice_rejects_voice_dir_inside_model_dir() {
    let bundle = ManifestBundle::builtin();
    let probe = StaticHardwareProbe::cpu_only(20_000_000_000);
    let msi = WindowsMsiExtractor;
    let val = StructuralValidator;
    let mgr = RuntimeManager {
        bundle: &bundle,
        probe: &probe,
        msi_extractor: &msi,
        validator: &val,
    };

    let tmp = TempDir::new().unwrap();
    let mut opts = InstallOptions::new(tmp.path().join("rt"), DeviceKind::Cpu);
    opts.voice_dir = Some(tmp.path().join("rt/models/OmniVoice/voices"));
    opts.model_only = true;
    let cancel = AtomicBool::new(false);

    let err = mgr
        .install(EngineId::Omnivoice, &opts, None, &cancel)
        .unwrap_err();
    assert!(matches!(err, RuntimeError::UnsafePath(_)));
}

#[test]
fn cli_binary_runs_offline_commands_cleanly() {
    let bin = env!("CARGO_BIN_EXE_reader-runtime-cli");

    let hw = Command::new(bin)
        .args(["hardware", "--json"])
        .output()
        .unwrap();
    assert!(
        hw.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&hw.stderr)
    );
    let hw_json: serde_json::Value = serde_json::from_slice(&hw.stdout).unwrap();
    assert!(
        hw_json["capabilities"]["cpu"]["logical_cores"]
            .as_u64()
            .unwrap()
            >= 1
    );

    let gaps = Command::new(bin).args(["gaps", "--json"]).output().unwrap();
    assert!(gaps.status.success());
    let gaps_json: serde_json::Value = serde_json::from_slice(&gaps.stdout).unwrap();
    assert!(gaps_json.as_array().unwrap().len() >= 4);

    let tmp = TempDir::new().unwrap();
    let dry = Command::new(bin)
        .args([
            "install",
            "--engine",
            "supertonic",
            "--device",
            "cpu",
            "--root",
            tmp.path().to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_json: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["engine"], "supertonic");
    assert_eq!(dry_json["artifacts_total"], 18);
}
