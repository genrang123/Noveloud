use super::{Locale, i18n, setup_locale as locale};
use super::{ModelSetup, TtsChoice, model, model_install};

fn language(ui: &ModelSetup) -> &'static str {
    i18n::code(ui.global::<Locale>().get_current())
}
use super::setup_channel::Step;
use anyhow::{Result, ensure};
use model_install::{EngineInspection, InstallHealth};
use reader_runtime::EngineId;
use slint::{CloseRequestResponse, ComponentHandle, Model};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

fn guide(id: EngineId) -> &'static locale::ModelGuide {
    locale::MODELS
        .iter()
        .find(|m| m.id == id.as_str())
        .expect("known TTS engine")
}

#[test]
fn model_guide_matches_cpu_manifest() {
    let bundle = reader_runtime::ManifestBundle::builtin();
    for (id, model) in EngineId::ALL.into_iter().zip(locale::MODELS) {
        assert_eq!(id.as_str(), model.id);
        let spec = bundle.engine(id).unwrap();
        assert!(
            spec.supported_devices
                .contains(&reader_runtime::DeviceKind::Cpu)
        );
        let mut expected = spec.languages.clone();
        expected.sort();
        let mut shown = model.languages.to_vec();
        shown.sort();
        assert_eq!(shown, expected, "{id}");
    }
}

pub(super) fn parse(raw: &str) -> Result<Vec<EngineId>> {
    let mut ids = vec![];
    for item in raw.split(',') {
        let id = item.parse::<EngineId>()?;
        ensure!(
            id.as_str() == item && !ids.contains(&id),
            "Invalid TTS selection"
        );
        ids.push(id);
    }
    Ok(ids)
}
fn selected(ui: &ModelSetup) -> Vec<EngineId> {
    EngineId::ALL
        .into_iter()
        .zip(ui.get_choices().iter())
        .filter_map(|(id, row)| {
            ((row.selected && !row.installed) || (id == EngineId::Omnivoice && gpu_requested(ui)))
                .then_some(id)
        })
        .collect()
}
fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.0} MB", (bytes as f64 / 1e6).max(1.0))
    } else if bytes > 0 {
        format!("{:.0} KB", (bytes as f64 / 1e3).max(1.0))
    } else {
        String::new()
    }
}
fn inspection_detail(item: &EngineInspection, subtitle: &str, lang: &str) -> String {
    match item.health {
        InstallHealth::Ready => {
            let note = if item.model.deep_verified {
                i18n::text(
                    lang,
                    "Verified: model assets and CPU Python environment are intact.",
                    "Đã xác minh: tệp model và môi trường Python CPU hợp lệ.",
                )
            } else {
                i18n::text(
                    lang,
                    "Ready: model assets and CPU Python environment are present.",
                    "Sẵn sàng: tệp model và môi trường Python CPU đã có.",
                )
            };
            format!("{subtitle}\n{note}")
        }
        InstallHealth::NotInstalled => {
            let note = i18n::text(
                lang,
                "Not installed. Select to download and set up locally.",
                "Chưa cài. Chọn để tải và thiết lập cục bộ.",
            );
            format!("{subtitle}\n{note}")
        }
        InstallHealth::NeedsRepair => {
            let mut notes = Vec::new();
            if !item.env.healthy {
                if item.env.unsafe_path {
                    notes.push(
                        i18n::text(
                            lang,
                            "Unsafe environment path",
                            "Đường dẫn môi trường không an toàn",
                        )
                        .to_owned(),
                    );
                } else if !item.env.exists {
                    notes.push(
                        i18n::text(
                            lang,
                            "CPU Python environment missing",
                            "Thiếu môi trường Python CPU",
                        )
                        .to_owned(),
                    );
                } else {
                    if item.env.incomplete_marker {
                        notes.push(
                            i18n::text(lang, "Interrupted setup marker", "Có dấu cài dở dang")
                                .to_owned(),
                        );
                    }
                    if !item.env.native_stamp_ok {
                        notes.push(
                            i18n::text(
                                lang,
                                "Environment or lockfile changed",
                                "Môi trường hoặc lockfile đã đổi",
                            )
                            .to_owned(),
                        );
                    }
                    if !item.env.worker_scripts_ok {
                        notes.push(
                            i18n::text(
                                lang,
                                "Worker script missing or changed",
                                "Thiếu hoặc khác tệp worker",
                            )
                            .to_owned(),
                        );
                    }
                    if !item.env.ready_marker_ok {
                        notes.push(
                            i18n::text(
                                lang,
                                "Ready marker invalid",
                                "Thiếu hoặc hỏng dấu sẵn sàng",
                            )
                            .to_owned(),
                        );
                    }
                    if !item.env.python_ok {
                        notes.push(
                            i18n::text(lang, "Python interpreter missing", "Thiếu Python riêng")
                                .to_owned(),
                        );
                    } else if !item.env.packages_ok {
                        if item.env.missing_packages.is_empty() {
                            notes.push(
                                i18n::text(lang, "Python packages incomplete", "Thiếu gói Python")
                                    .to_owned(),
                            );
                        } else {
                            let pkgs = item.env.missing_packages.join(", ");
                            notes.push({
                                i18n::text(lang, "Missing packages: {pkgs}", "Thiếu gói: {pkgs}")
                                    .replace("{pkgs}", &pkgs)
                            });
                        }
                    }
                }
            }
            if !item.model.healthy {
                if item.model.unsafe_path {
                    notes.push(
                        i18n::text(lang, "Unsafe model path", "Đường dẫn model không an toàn")
                            .to_owned(),
                    );
                } else {
                    let missing = item.model.missing_files.len();
                    let invalid = item.model.invalid_files.len();
                    if missing > 0 && invalid > 0 {
                        notes.push(
                            i18n::text(
                                lang,
                                "{missing} missing and {invalid} corrupted model file(s)",
                                "Thiếu {missing} và hỏng {invalid} tệp model",
                            )
                            .replace("{missing}", &missing.to_string())
                            .replace("{invalid}", &invalid.to_string()),
                        );
                    } else if invalid > 0 {
                        notes.push(
                            i18n::text(
                                lang,
                                "{invalid} corrupted or mismatched model file(s)",
                                "{invalid} tệp model bị hỏng hoặc sai lệch",
                            )
                            .replace("{invalid}", &invalid.to_string()),
                        );
                    } else {
                        notes.push(
                            i18n::text(
                                lang,
                                "Model files missing or incomplete",
                                "Tệp model bị thiếu hoặc chưa đủ",
                            )
                            .to_owned(),
                        );
                    }
                }
            }
            if item.model.healthy {
                notes.push(
                    i18n::text(
                        lang,
                        "Valid model assets will be kept.",
                        "Tệp model hợp lệ sẽ được giữ nguyên.",
                    )
                    .to_owned(),
                );
            } else if item.env.healthy {
                notes.push(
                    i18n::text(
                        lang,
                        "Valid CPU Python environment will be kept.",
                        "Môi trường Python CPU hợp lệ sẽ được giữ nguyên.",
                    )
                    .to_owned(),
                );
            } else if item.model.verified_files > 0 {
                notes.push(
                    i18n::text(
                        lang,
                        "Valid model files on disk will be reused.",
                        "Các tệp model hợp lệ trên máy sẽ được giữ lại.",
                    )
                    .to_owned(),
                );
            }
            format!("{subtitle}\n{}", notes.join(" · "))
        }
    }
}
fn choice_from_inspection(item: &EngineInspection, lang: &str, wanted: &[EngineId]) -> TtsChoice {
    let guide = guide(item.id);
    let size = guide.download(lang);
    let installed = item.health == InstallHealth::Ready;
    let repair = item.health == InstallHealth::NeedsRepair;
    let badge = if installed {
        i18n::text(lang, "Installed", "Đã cài").to_owned()
    } else if repair {
        if item.model.healthy {
            i18n::text(lang, "Repair env", "Sửa môi trường").to_owned()
        } else {
            let est = if item.model.missing_bytes > 0 {
                format_bytes(item.model.missing_bytes)
            } else {
                size.to_owned()
            };
            let prefix = i18n::text(lang, "Needs repair", "Cần sửa");
            if est.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix} · {est}")
            }
        }
    } else {
        size.to_owned()
    };
    let (preview, detail) = guide.help(lang);
    TtsChoice {
        title: guide.title.into(),
        languages: guide.language_caption(lang).into(),
        detail: inspection_detail(item, &detail, lang).into(),
        preview: preview.into(),
        badge: badge.into(),
        selected: !installed && wanted.contains(&item.id),
        installed,
        repair,
    }
}
fn update(ui: &ModelSetup) {
    let ids = selected(ui);
    ui.set_selected_count(ids.len() as i32);
    ui.set_disclosure(ids.contains(&EngineId::Supertonic));
    let repair_selected = ui
        .get_choices()
        .iter()
        .any(|row| row.selected && !row.installed && row.repair);
    ui.set_repair_selected(repair_selected);
}
fn apply_inspections(ui: &ModelSetup, items: &[EngineInspection], wanted: &[EngineId]) {
    let lang = language(ui);
    ui.set_choices(model(
        items
            .iter()
            .map(|item| choice_from_inspection(item, lang, wanted))
            .collect(),
    ));
    update(ui);
}
fn gpu_requested(ui: &ModelSetup) -> bool {
    ui.get_gpu_selected() && ui.get_gpu_available() && !ui.get_gpu_installed()
}
fn refresh_gpu(ui: &ModelSetup, root: &Path) {
    let available = model_install::cuda::supported();
    ui.set_gpu_available(available);
    ui.set_gpu_installed(available && model_install::cuda::installed(root));
    ui.set_gpu_size(locale::size(3670, language(ui)).into());
    if !available || ui.get_gpu_installed() {
        ui.set_gpu_selected(false);
    }
}
fn refresh(ui: &ModelSetup, root: &Path, wanted: &[EngineId]) {
    refresh_gpu(ui, root);
    ui.set_gpu_selected(
        ui.get_gpu_available() && !ui.get_gpu_installed() && wanted.contains(&EngineId::Omnivoice),
    );
    let lang = language(ui);
    let items: Vec<EngineInspection> = EngineId::ALL
        .into_iter()
        .map(|id| model_install::inspect_fast(root, id))
        .collect();
    apply_inspections(ui, &items, wanted);
    // An installer selection also requests verification. A fast size check can
    // miss damaged files. Let install_one check the digest on the worker thread.
    let choices = ui.get_choices();
    for (index, id) in EngineId::ALL.into_iter().enumerate() {
        if wanted.contains(&id)
            && let Some(mut row) = choices.row_data(index)
            && row.installed
        {
            row.installed = false;
            row.selected = true;
            row.badge = i18n::text(lang, "Pending verification", "Chờ kiểm tra").into();
            choices.set_row_data(index, row);
        }
    }
    update(ui);
}
fn reset_download(ui: &ModelSetup) {
    ui.set_download_percent(-1);
    ui.set_download_amount(Default::default());
}

fn show_progress(ui: &ModelSetup, id: EngineId, position: usize, count: usize, step: Step) {
    if !ui.get_busy() || ui.get_stopping() {
        return;
    }
    let lang = language(ui);
    let title = guide(id).title;
    let name = if count > 1 {
        format!("{position} / {count}   ·   {title}")
    } else {
        title.to_owned()
    };
    if let Some((done, total)) = step.transfer() {
        // Only display 100% after the last byte, including for multi-GB downloads.
        ui.set_download_percent(((u128::from(done) * 100) / u128::from(total)) as i32);
        let unit = if total >= 1_000_000_000 {
            ("GB", 1e9)
        } else if total >= 1_000_000 {
            ("MB", 1e6)
        } else {
            ("KB", 1e3)
        };
        let mut amount = format!(
            "{:.2} / {:.2} {}",
            done as f64 / unit.1,
            total as f64 / unit.1,
            unit.0
        );
        if matches!(lang, "vi" | "fr" | "de" | "es" | "pt" | "it" | "ru" | "id") {
            amount = amount.replace('.', ",");
        }
        ui.set_download_amount(amount.into());
        let suffix = match step {
            Step::CudaDownload(..) => " · NVIDIA CUDA",
            Step::BootstrapDownload(..) => " · uv",
            _ => "",
        };
        let label = i18n::text(lang, "Downloading ", "Đang tải ");
        ui.set_status(format!("{label}{name}{suffix}").into());
    } else {
        reset_download(ui);
        let phase = match step {
            Step::Inspect | Step::Verify => format!(
                "{} · SHA-256",
                i18n::text(lang, "Checking…", "Đang kiểm tra…")
            ),
            Step::Repair => locale::text(lang, "installing_tts").into(),
            Step::Extract => i18n::text(lang, "Extracting files…", "Đang giải nén…").into(),
            Step::CudaTest | Step::Worker => {
                i18n::text(lang, "Testing speech…", "Đang kiểm tra giọng đọc…").into()
            }
            Step::Packages | Step::CudaPackages => {
                format!("{} · {}", locale::text(lang, "installing_tts"), step)
            }
            _ => step.to_string(),
        };
        ui.set_status(format!("{name}   ·   {phase}").into());
    }
}

fn cancel(ui: &ModelSetup, flag: &AtomicBool) {
    if ui.get_busy() {
        flag.store(true, Ordering::Release);
        ui.set_stopping(true);
        reset_download(ui);
        ui.set_status(
            if ui.get_guided() {
                locale::text(&ui.get_locale(), "stopping")
            } else {
                i18n::text(language(ui), "Stopping…", "Đang dừng…")
            }
            .into(),
        );
    } else {
        let _ = ui.hide();
    }
}

// Setup opens the same picker as Settings. Preselect an upgrade, but always
// wait for the download button before fetching the optional GPU environment.
fn suggest_upgrade(ui: &ModelSetup) {
    if ui.get_gpu_available()
        && !ui.get_gpu_installed()
        && ui
            .get_choices()
            .row_data(2)
            .is_some_and(|row| row.installed)
    {
        ui.set_gpu_selected(true);
        update(ui);
    }
}
fn connect_choices(ui: &ModelSetup) {
    let weak = ui.as_weak();
    ui.on_toggle_gpu(move || {
        let ui = weak.unwrap();
        if ui.get_busy() || !ui.get_gpu_available() || ui.get_gpu_installed() {
            return;
        }
        let enable = !ui.get_gpu_selected();
        ui.set_gpu_selected(enable);
        let rows = ui.get_choices();
        if enable
            && let Some(mut row) = rows.row_data(2)
            && !row.installed
        {
            row.selected = true;
            rows.set_row_data(2, row);
        }
        update(&ui);
    });
    let weak = ui.as_weak();
    ui.on_toggle(move |index| {
        let ui = weak.unwrap();
        if ui.get_busy() {
            return;
        }
        let model = ui.get_choices();
        if let Some(mut row) = model.row_data(index as usize)
            && !row.installed
        {
            row.selected = !row.selected;
            if EngineId::ALL.get(index as usize) == Some(&EngineId::Omnivoice) {
                ui.set_gpu_selected(
                    row.selected && ui.get_gpu_available() && !ui.get_gpu_installed(),
                );
            }
            model.set_row_data(index as usize, row);
            update(&ui);
        }
    });
}

fn finish(
    ui: &ModelSetup,
    root: &Path,
    ids: &[EngineId],
    stopped: bool,
    report: Option<Vec<(EngineId, Result<()>)>>,
) {
    ui.set_busy(false);
    ui.set_stopping(false);
    reset_download(ui);
    // Keep deep inspection results on failure, cancellation and untouched rows.
    // A fast rescan alone must never turn a failed repair into a success.
    let lang = language(ui);
    let choices = ui.get_choices();
    if ids.contains(&EngineId::Omnivoice) {
        refresh_gpu(ui, root);
    }
    for (index, id) in EngineId::ALL.into_iter().enumerate() {
        if id == EngineId::Omnivoice
            && ids.contains(&id)
            && gpu_requested(ui)
            && model_install::ready(root, id).is_ok()
        {
            let item = model_install::inspect_fast(root, id);
            choices.set_row_data(index, choice_from_inspection(&item, lang, ids));
            continue;
        }
        if ids.contains(&id)
            && report.as_ref().is_some_and(|results| {
                results
                    .iter()
                    .any(|(done, result)| *done == id && result.is_ok())
            })
        {
            let item = model_install::inspect_fast(root, id);
            choices.set_row_data(index, choice_from_inspection(&item, lang, ids));
        }
    }
    update(ui);
    let pending = selected(ui);
    if ui.get_guided() {
        let code = ui.get_locale();
        let mut text = locale::text(
            &code,
            if pending.is_empty() {
                "ready"
            } else {
                "incomplete"
            },
        )
        .to_owned();
        if !pending.is_empty() && !stopped {
            let step = report
                .as_ref()
                .and_then(|results| results.iter().find_map(|(_, result)| result.as_ref().err()))
                .map(|e| e.to_string())
                .unwrap_or_default();
            let phase = match step.as_str() {
                "Python" | "PyPI" | "SHA-256" | "TTS" | "CUDA" => step.as_str(),
                "Lock" => locale::text(&code, "busy"),
                "Not enough free space" => locale::text(&code, "space"),
                _ => "",
            };
            if !phase.is_empty() {
                text.push_str(&format!(" ({phase})"));
            }
        }
        ui.set_problem(!pending.is_empty());
        ui.set_status(text.into());
        return;
    }
    let text = if pending.is_empty() {
        i18n::text(lang, "Ready to use.", "Đã cài xong.").to_owned()
    } else if stopped {
        i18n::text(lang, "Stopped.", "Đã dừng.").to_owned()
    } else if let Some(results) = report {
        let names = pending
            .iter()
            .map(|id| guide(*id).title)
            .collect::<Vec<_>>()
            .join(", ");
        let step = results
            .iter()
            .find_map(|(_, result)| result.as_ref().err())
            .map(|e| e.to_string())
            .unwrap_or_default();
        // Keep provider responses, private paths and signed URLs out of the dialog.
        let phase = match step.as_str() {
            "Python" | "PyPI" | "TTS" | "SHA-256" | "CUDA" => step.as_str(),
            "Lock" => i18n::text(
                lang,
                "Another setup is running",
                "Có trình cài đặt khác đang chạy",
            ),
            "Not enough free space" => {
                i18n::text(lang, "Insufficient disk space", "Không đủ dung lượng trống")
            }
            _ => i18n::text(lang, "Download or extraction", "Tải hoặc giải nén"),
        };
        {
            i18n::text(
                lang,
                "Could not install {names} ({phase}).",
                "Chưa cài được {names} ({phase}).",
            )
            .replace("{names}", &names)
            .replace("{phase}", phase)
        }
    } else {
        i18n::text(lang, "Setup unavailable.", "Chưa thể cài.").to_owned()
    };
    ui.set_problem(!pending.is_empty());
    ui.set_status(text.into());
}

fn finish_inspect(
    ui: &ModelSetup,
    report: Option<Vec<EngineInspection>>,
    stopped: bool,
    explicit: bool,
) {
    ui.set_busy(false);
    ui.set_stopping(false);
    let lang = language(ui);
    if stopped {
        ui.set_problem(false);
        ui.set_status(i18n::text(lang, "Stopped.", "Đã dừng.").into());
        return;
    }
    let Some(items) = report else {
        ui.set_problem(true);
        ui.set_status(i18n::text(lang, "Inspection unavailable.", "Chưa thể kiểm tra.").into());
        return;
    };
    let keep = selected(ui);
    apply_inspections(ui, &items, &keep);
    let ready_count = items
        .iter()
        .filter(|item| item.health == InstallHealth::Ready)
        .count();
    let repair_count = items
        .iter()
        .filter(|item| item.health == InstallHealth::NeedsRepair)
        .count();
    let missing_count = items
        .iter()
        .filter(|item| item.health == InstallHealth::NotInstalled)
        .count();
    ui.set_problem(repair_count > 0);
    let template = match (explicit, repair_count > 0) {
        (true, true) => i18n::text(
            lang,
            "Checked {} models: {ready_count} ready, {repair_count} to repair, {missing_count} not installed.",
            "Đã kiểm tra {} model: {ready_count} sẵn sàng, {repair_count} cần sửa, {missing_count} chưa cài.",
        ),
        (true, false) => i18n::text(
            lang,
            "Checked {} models: {ready_count} ready, {missing_count} not installed.",
            "Đã kiểm tra {} model: {ready_count} sẵn sàng, {missing_count} chưa cài.",
        ),
        (false, true) => i18n::text(
            lang,
            "Models needing repair: {repair_count}.",
            "Có {repair_count} model cần sửa.",
        ),
        (false, false) => "",
    };
    ui.set_status(
        template
            .replace("{}", &items.len().to_string())
            .replace("{ready_count}", &ready_count.to_string())
            .replace("{repair_count}", &repair_count.to_string())
            .replace("{missing_count}", &missing_count.to_string())
            .into(),
    );
}

fn start_inspect(ui: &ModelSetup, root: &Path, stop: &Arc<AtomicBool>, explicit: bool) {
    if ui.get_busy() {
        return;
    }
    reset_download(ui);
    ui.set_busy(true);
    ui.set_problem(false);
    stop.store(false, Ordering::Release);
    let lang = language(ui);
    ui.set_status(
        i18n::text(
            lang,
            "Inspecting local models and environments…",
            "Đang kiểm tra model và môi trường cục bộ…",
        )
        .into(),
    );
    let flag = stop.clone();
    let root = root.to_path_buf();
    let weak = ui.as_weak();
    thread::spawn(move || {
        let progress = |id, msg: &str| {
            let n = EngineId::ALL.iter().position(|x| *x == id).unwrap_or(0) + 1;
            let line = format!(
                "{n} / {}   ·   {}   ·   {msg}",
                EngineId::ALL.len(),
                guide(id).title
            );
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if !ui.get_stopping() {
                    ui.set_status(line.into());
                }
            });
        };
        let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            model_install::inspect_all(&root, &flag, progress)
        }))
        .ok()
        .and_then(Result::ok);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            refresh_gpu(&ui, &root);
            finish_inspect(&ui, report, flag.load(Ordering::Acquire), explicit);
        });
    });
}

pub fn run(args: Vec<std::ffi::OsString>, from_setup: bool) -> Result<()> {
    let mut args = args;
    let guided = if from_setup && args.len() == 2 {
        args.last()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("--setup-lang="))
            .and_then(|code| locale::CODES.iter().copied().find(|&c| c == code))
    } else {
        None
    };
    if guided.is_some() {
        args.pop();
    }
    let explicit = args.last().and_then(|s| s.to_str()).and_then(|s| {
        if s == "--en" {
            Some("en")
        } else if !from_setup {
            s.strip_prefix("--lang=").and_then(i18n::supported)
        } else {
            None
        }
    });
    if explicit.is_some() {
        args.pop();
    }
    let after_setup = !from_setup && args.len() == 1 && args[0] == "--after-setup";
    if after_setup {
        args.pop();
    }
    // A source-language hint only preselects an optional item in the interactive
    // picker. It never authorizes an installation or changes the Setup path.
    let suggested = if !from_setup && args.len() == 1 {
        args[0]
            .to_str()
            .and_then(|arg| arg.strip_prefix("--for-language="))
            .and_then(i18n::supported)
            .and_then(super::quick::suggested_install)
    } else {
        None
    };
    if suggested.is_some() {
        args.pop();
    }
    ensure!(
        args.len() == usize::from(from_setup),
        "Invalid setup arguments"
    );
    let wanted = if from_setup {
        parse(&args[0].to_string_lossy())?
    } else {
        Vec::new()
    };
    let root = model_install::root()?;
    let ui = ModelSetup::new()?;
    let workspace = super::workspace_dir()?;
    ui.set_system_reduced(
        super::system_reduced_motion() || super::studio::reduce_motion(&workspace),
    );
    let code = guided
        .or(explicit)
        .unwrap_or_else(|| super::studio::interface_language(&workspace));
    i18n::bind(ui.global::<Locale>(), code);
    ui.set_locale_font(locale::font(code).into());
    ui.set_locale(code.into());
    if let Some(code) = guided {
        ui.on_message(move |key| locale::text(code, &key).into());
        ui.set_guided(true);
    }
    refresh(&ui, &root, &wanted);
    let stop = Arc::new(AtomicBool::new(false));
    connect_choices(&ui);
    if after_setup {
        suggest_upgrade(&ui);
    }
    if let Some(index) = EngineId::ALL.iter().position(|id| Some(*id) == suggested) {
        ui.invoke_toggle(index as i32);
    }
    let weak = ui.as_weak();
    let flag = stop.clone();
    ui.on_cancel(move || cancel(&weak.unwrap(), &flag));
    let weak = ui.as_weak();
    let flag = stop.clone();
    ui.window().on_close_requested(move || {
        let ui = weak.unwrap();
        if ui.get_busy() {
            cancel(&ui, &flag);
            CloseRequestResponse::KeepWindowShown
        } else {
            CloseRequestResponse::HideWindow
        }
    });
    let weak = ui.as_weak();
    let dir = root.clone();
    let inspect_stop = stop.clone();
    ui.on_inspect(move || start_inspect(&weak.unwrap(), &dir, &inspect_stop, true));
    let init_stop = stop.clone();
    let weak = ui.as_weak();
    let dir = root.clone();
    ui.on_start(move || {
        let ui = weak.unwrap();
        let ids = selected(&ui);
        let add_cuda = gpu_requested(&ui);
        if ui.get_busy() || ids.is_empty() {
            return;
        }
        ui.set_busy(true);
        ui.set_problem(false);
        reset_download(&ui);
        ui.set_status(i18n::text(language(&ui), "Checking…", "Đang kiểm tra…").into());
        stop.store(false, Ordering::Release);
        let flag = stop.clone();
        let root = dir.clone();
        let weak = ui.as_weak();
        thread::spawn(move || {
            let mut last = None::<std::time::Instant>;
            let progress = |id, step: Step| {
                if matches!(step, Step::Ready | Step::Failed) {
                    return;
                }
                if let Some((done, total)) = step.transfer() {
                    if done > 0
                        && done < total
                        && last.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(100))
                    {
                        return;
                    }
                    last = Some(std::time::Instant::now());
                } else {
                    last = None;
                }
                let n = ids.iter().position(|x| *x == id).unwrap() + 1;
                let count = ids.len();
                let _ =
                    weak.upgrade_in_event_loop(move |ui| show_progress(&ui, id, n, count, step));
            };
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                model_install::install_selected(&root, &ids, add_cuda, &flag, progress)
            }))
            .ok()
            .and_then(Result::ok);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                finish(&ui, &root, &ids, flag.load(Ordering::Acquire), report);
            });
        });
    });
    if from_setup {
        ui.invoke_start();
    } else {
        start_inspect(&ui, &root, &init_stop, false);
    }
    ui.run()?;
    ensure!(
        !from_setup
            || EngineId::ALL
                .into_iter()
                .zip(ui.get_choices().iter())
                .all(|(id, row)| {
                    !wanted.contains(&id)
                        || (row.installed
                            && model_install::ready(&root, id).is_ok()
                            && (id != EngineId::Omnivoice || !gpu_requested(&ui)))
                }),
        "Incomplete TTS installation"
    );
    Ok(())
}

#[test]
fn tooltip_keyboard_and_pointer() -> Result<()> {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let ui = ModelSetup::new()?;
    ui.window().set_size(slint::LogicalSize::new(490., 420.));
    ui.show()?;
    let window = ui.window();
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(window)
            .active_popups()
            .len()
    };
    let key = |text: slint::SharedString| {
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };
    assert_eq!(popups(), 0);
    key(Key::Tab.into());
    for open in [Key::Return.into(), " ".into()] {
        key(open);
        assert_eq!(popups(), 1, "open the focused tip");
        key(Key::Escape.into());
        assert_eq!(popups(), 0, "dismiss and restore focus");
    }
    let tip = super::tests::info_button(window, "TTS");
    let description = || {
        tip.accessible_string_property(
            i_slint_core::accessibility::AccessibleStringProperty::Description,
        )
        .unwrap()
    };
    assert!(description().contains("cài thêm"));
    ui.set_en(true);
    assert!(description().contains("Settings"));
    let center = tip.map_to_window(tip.geometry().center());
    let position = slint::LogicalPosition::new(center.x, center.y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
    assert!(ui.get_showing_tip(), "hover tip");
    assert_eq!(popups(), 0, "hover must not steal focus");
    window.dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(5., 5.),
    });
    // Flush the deferred Slint changed handler for the pointer leaving the icon.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::ZERO);
    assert!(!ui.get_showing_tip(), "hover ended");
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(popups(), 1, "open tip with a click");
    key(Key::Escape.into());
    assert_eq!(popups(), 0);
    Ok(())
}

#[test]
fn compact_model_help_fits_window_and_keeps_selection() -> Result<()> {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
    use slint::platform::{Key, WindowEvent};
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let root = tempfile::tempdir()?;
    let ui = ModelSetup::new()?;
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(490., 420.));
    ui.show()?;
    for lang in ["en", "vi"] {
        ui.set_en(lang == "en");
        refresh(&ui, root.path(), &[EngineId::Kokoro]);
        let row = ui.get_choices().row_data(2).unwrap();
        assert!(row.preview.contains("8–16 GB RAM") && row.preview.contains("12 GB"));
        assert!(
            row.preview.contains("6–8 GB+ VRAM") && row.detail.starts_with(row.preview.as_str())
        );
        // The first accessible element with this label is the checkbox.
        let name = super::tests::info_button(window, "OmniVoice");
        let center = name.map_to_window(name.geometry().center());
        window.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(center.x, center.y),
        });
        mock_elapsed_time(std::time::Duration::from_millis(600));
        assert!(
            !ui.get_showing_tip(),
            "Hovering the model name must not show help"
        );
        let trigger = super::tests::accessible_item(
            window,
            "OmniVoice",
            Some(i_slint_core::items::AccessibleRole::Button),
        );
        let center = trigger.map_to_window(trigger.geometry().center());
        window.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(center.x, center.y),
        });
        mock_elapsed_time(std::time::Duration::from_millis(600));
        assert!(ui.get_showing_tip());
        let image = window.take_snapshot().unwrap();
        let mut count = 0;
        let mut ppm = format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
        for (index, p) in image.as_slice().iter().enumerate() {
            ppm.extend([p.r, p.g, p.b]);
            if (p.r, p.g, p.b) == (39, 33, 70) {
                assert!((10..480).contains(&(index % 490)) && (10..410).contains(&(index / 490)));
                count += 1;
            }
        }
        assert!(count > 5000);
        if let Some(dir) = std::env::var_os("READER_SCREENSHOTS") {
            std::fs::write(Path::new(&dir).join(format!("tts-guide-{lang}.ppm")), ppm)?;
        }
        window.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(2., 2.),
        });
        mock_elapsed_time(std::time::Duration::from_millis(20));
        assert!(!ui.get_showing_tip());
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        assert_eq!(selected(&ui), [EngineId::Kokoro]);
    }
    Ok(())
}

#[test]
fn model_picker_matches_the_setup_language() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir()?;
    let ui = ModelSetup::new()?;
    for code in locale::CODES {
        i18n::bind(ui.global::<Locale>(), code);
        refresh(&ui, dir.path(), &[EngineId::Kokoro]);
        for (i, guide) in locale::MODELS.iter().enumerate() {
            let row = ui.get_choices().row_data(i).unwrap();
            assert_eq!(row.preview.as_str(), guide.help(code).0);
            assert!(row.detail.starts_with(row.preview.as_str()));
        }
        assert_eq!(selected(&ui), [EngineId::Kokoro]);
    }
    Ok(())
}

#[test]
fn gpu_checkbox_selects_omni_and_upgrades_cpu_without_reinstalling_it() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let tmp = tempfile::tempdir()?;
    let ui = ModelSetup::new()?;
    connect_choices(&ui);
    refresh(&ui, tmp.path(), &[]);
    ui.set_gpu_available(false);
    ui.invoke_toggle(2);
    assert!(!gpu_requested(&ui));
    ui.invoke_toggle(2);
    ui.set_gpu_available(true);
    ui.invoke_toggle(2);
    assert!(gpu_requested(&ui));
    ui.invoke_toggle_gpu();
    assert!(!gpu_requested(&ui));
    assert_eq!(selected(&ui), [EngineId::Omnivoice]);
    ui.invoke_toggle(2);
    ui.invoke_toggle_gpu();
    assert!(ui.get_choices().row_data(2).unwrap().selected);
    ui.invoke_toggle(2);
    assert!(selected(&ui).is_empty());
    let mut cpu = ui.get_choices().row_data(2).unwrap();
    cpu.installed = true;
    ui.get_choices().set_row_data(2, cpu);
    suggest_upgrade(&ui);
    assert_eq!(ui.get_selected_count(), 1);
    ui.invoke_toggle_gpu();
    assert!(selected(&ui).is_empty());
    ui.invoke_toggle_gpu();
    assert!(gpu_requested(&ui));
    assert_eq!(selected(&ui), [EngineId::Omnivoice]);
    assert!(ui.get_choices().row_data(2).unwrap().installed);
    ui.set_gpu_installed(true);
    assert!(selected(&ui).is_empty());
    Ok(())
}

#[test]
fn model_progress_tracks_bytes_across_phases_and_cancel() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let ui = ModelSetup::new()?;
    i18n::bind(ui.global::<Locale>(), "vi");
    for guided in [false, true] {
        ui.set_guided(guided);
        ui.on_message(|key| locale::text("vi", &key).into());
        ui.set_locale("vi".into());
        ui.set_busy(true);
        ui.set_stopping(false);
        let send = |step| show_progress(&ui, EngineId::Omnivoice, 2, 3, step);
        send(Step::Download(0, 3_000_000_000));
        assert_eq!(ui.get_download_percent(), 0);
        send(Step::Download(1_500_000_000, 3_000_000_000));
        assert_eq!(ui.get_download_percent(), 50);
        assert_eq!(ui.get_download_amount(), "1,50 / 3,00 GB");
        assert!(ui.get_status().contains("OmniVoice"));
        send(Step::CudaDownload(3_466_057_853, 3_466_057_854));
        assert_eq!(ui.get_download_percent(), 99);
        assert!(ui.get_status().contains("CUDA"));
        send(Step::CudaDownload(u64::MAX, u64::MAX));
        assert_eq!(ui.get_download_percent(), 100);
        for step in [
            Step::Verify,
            Step::Extract,
            Step::Worker,
            Step::Download(0, 0),
        ] {
            send(step);
            assert_eq!(ui.get_download_percent(), -1);
            assert!(ui.get_download_amount().is_empty());
        }
        send(Step::BootstrapDownload(1, 4));
        assert_eq!(ui.get_download_percent(), 25);
        cancel(&ui, &AtomicBool::new(false));
        let stopped = ui.get_status();
        send(Step::Download(4, 4));
        assert_eq!(ui.get_status(), stopped);
        assert_eq!(ui.get_download_percent(), -1);
    }
    Ok(())
}

#[test]
fn selection_and_retry_in_setup_window() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir()?;
    let ui = ModelSetup::new()?;
    connect_choices(&ui);
    refresh(&ui, dir.path(), &[]);
    assert_eq!(ui.get_selected_count(), 0);
    ui.window().set_size(slint::LogicalSize::new(650., 555.));
    ui.show()?;
    let first = super::tests::info_button(ui.window(), "VieNeu v3 Turbo");
    let toggle =
        || first.accessible_action(&i_slint_core::accessibility::AccessibilityAction::Default);
    toggle();
    assert_eq!(ui.get_selected_count(), 1);
    toggle();
    assert_eq!(ui.get_selected_count(), 0);
    toggle();
    ui.invoke_toggle(4);
    assert_eq!(ui.get_selected_count(), 2);
    assert!(ui.get_disclosure());
    ui.invoke_toggle(0);
    ui.set_busy(true);
    ui.invoke_toggle(1);
    assert_eq!(selected(&ui), [EngineId::Supertonic]);
    let stop = AtomicBool::new(false);
    cancel(&ui, &stop);
    assert!(stop.load(Ordering::Acquire) && ui.get_stopping());
    finish(&ui, dir.path(), &selected(&ui), true, None);
    assert!(!ui.get_busy() && !ui.get_stopping());
    assert_eq!(selected(&ui), [EngineId::Supertonic]);
    ui.set_en(true);
    finish(
        &ui,
        dir.path(),
        &selected(&ui),
        false,
        Some(vec![(
            EngineId::Supertonic,
            Err(anyhow::anyhow!("private error")),
        )]),
    );
    assert!(ui.get_problem());
    assert!(ui.get_status().contains("Supertonic"));
    assert!(!ui.get_status().contains("private"));
    Ok(())
}

#[test]
fn localized_setup_retry_keeps_selected_models() -> Result<()> {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir()?;
    let ui = ModelSetup::new()?;
    ui.on_message(|key| locale::text("ja", &key).into());
    ui.set_locale("ja".into());
    ui.set_guided(true);
    refresh(&ui, dir.path(), &EngineId::ALL);
    ui.window().set_size(slint::LogicalSize::new(490., 420.));
    ui.set_busy(true);
    ui.show()?;
    let stop = AtomicBool::new(false);
    cancel(&ui, &stop);
    assert_eq!(ui.get_status(), "停止中…");
    finish(
        &ui,
        dir.path(),
        &EngineId::ALL,
        false,
        Some(vec![(EngineId::Kokoro, Err(anyhow::anyhow!("Lock")))]),
    );
    assert!(ui.get_status().contains(locale::text("ja", "busy")));
    assert!(ui.get_problem() && ui.get_disclosure());
    assert_eq!(selected(&ui), EngineId::ALL);
    super::tests::info_button(ui.window(), "再試行");
    finish(
        &ui,
        dir.path(),
        &EngineId::ALL,
        false,
        Some(vec![(
            EngineId::Kokoro,
            Err(anyhow::anyhow!("private URL")),
        )]),
    );
    assert_eq!(ui.get_status(), locale::text("ja", "incomplete"));
    Ok(())
}

#[test]
fn inspection_and_repair_badges_and_tooltips_in_setup_window() -> Result<()> {
    use slint::Model;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    // Seed valid eSpeak NG installation.
    let espeak_env = root.join("env-espeak");
    std::fs::create_dir_all(espeak_env.join("Scripts"))?;
    std::fs::write(espeak_env.join("Scripts/python.exe"), b"py")?;
    std::fs::create_dir_all(espeak_env.join("Lib/site-packages/pykakasi"))?;
    for (name, data) in model_install::WORKER {
        std::fs::write(espeak_env.join(name), data)?;
    }
    std::fs::write(
        espeak_env.join(reader_runtime::paths::ready_marker_name()),
        br#"{"engine":"espeak","device":"cpu"}"#,
    )?;
    std::fs::write(
        espeak_env.join(".native-ready"),
        model_install::test_stamp(EngineId::Espeak).as_bytes(),
    )?;
    let espeak_model = root.join("models/eSpeakNG");
    let espeak_data = espeak_model.join("espeak-ng-data");
    std::fs::create_dir_all(&espeak_data)?;
    std::fs::write(espeak_model.join("espeak-ng.exe"), b"bin")?;
    for rel in reader_runtime::ESPEAK_REQUIRED_DATA_FILES {
        let f = espeak_data.join(rel);
        if let Some(p) = f.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(f, b"d")?;
    }
    let loc = &reader_runtime::ESPEAK_LOCALE_SPECS[0];
    std::fs::write(espeak_data.join(loc.dict_name), b"dict")?;
    let mut lp = espeak_data;
    for seg in loc.lang_rel {
        lp.push(seg);
    }
    if let Some(p) = lp.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(lp, b"lang")?;

    // Seed Kokoro with intact model assets but missing env marker (NeedsRepair -> Repair env).
    let kokoro_model = root.join("models/Kokoro");
    std::fs::create_dir_all(&kokoro_model)?;
    std::fs::write(kokoro_model.join("model.onnx"), b"onnx")?;
    std::fs::write(kokoro_model.join("voices.bin"), b"voices")?;
    std::fs::write(kokoro_model.join("tokens.txt"), b"tokens")?;

    // Seed partial Supertonic model assets (NeedsRepair -> Cần sửa · ...).
    let supertonic_model = root.join("models/Supertonic3");
    std::fs::create_dir_all(&supertonic_model)?;
    std::fs::write(supertonic_model.join("config.json"), b"{bad")?;

    let ui = ModelSetup::new()?;
    connect_choices(&ui);
    refresh(&ui, root, &[]);

    // Never auto-select broken installs implicitly.
    assert_eq!(ui.get_selected_count(), 0);
    assert!(!ui.get_repair_selected());

    let choices = ui.get_choices();
    let kokoro = choices.row_data(1).unwrap();
    assert!(!kokoro.installed && kokoro.repair && !kokoro.selected);
    assert_eq!(kokoro.badge.as_str(), "Sửa môi trường");
    assert!(kokoro.detail.contains("giữ nguyên"));

    let espeak = choices.row_data(3).unwrap();
    assert!(espeak.installed && !espeak.repair && !espeak.selected);
    assert_eq!(espeak.badge.as_str(), "Đã cài");

    let supertonic = choices.row_data(4).unwrap();
    assert!(!supertonic.installed && supertonic.repair);
    assert!(supertonic.badge.contains("Cần sửa"));

    // Explicit user toggle updates repair_selected flag.
    ui.invoke_toggle(1);
    assert_eq!(ui.get_selected_count(), 1);
    assert!(ui.get_repair_selected());

    // Deep inspection summary in EN preserves user's checkbox selection.
    let cancel = AtomicBool::new(false);
    let report = model_install::inspect_all(root, &cancel, |_, _| {})?;
    ui.set_en(true);
    finish_inspect(&ui, Some(report), false, true);
    assert!(ui.get_problem());
    assert!(ui.get_status().contains("1 ready"));
    assert!(ui.get_status().contains("2 to repair"));
    assert_eq!(selected(&ui), [EngineId::Kokoro]);
    assert_eq!(
        ui.get_choices().row_data(1).unwrap().badge.as_str(),
        "Repair env"
    );
    assert_eq!(
        ui.get_choices().row_data(3).unwrap().badge.as_str(),
        "Installed"
    );
    assert!(
        ui.get_choices()
            .row_data(4)
            .unwrap()
            .badge
            .contains("Needs repair")
    );

    // Cancelled inspect stops cleanly.
    finish_inspect(&ui, None, true, true);
    assert!(!ui.get_problem());
    assert_eq!(ui.get_status().as_str(), "Stopped.");

    // Simulate a digest failure on a model which passes fast checks.
    let ids = [EngineId::Espeak];
    refresh(&ui, root, &ids);
    assert_eq!(selected(&ui), ids);
    let mut deep = model_install::inspect_all(root, &cancel, |_, _| {})?;
    deep[3].health = InstallHealth::NeedsRepair;
    deep[3].model.healthy = false;
    finish_inspect(&ui, Some(deep), false, false);
    assert_eq!(ui.get_status().as_str(), "Models needing repair: 3.");
    finish(
        &ui,
        root,
        &ids,
        false,
        Some(vec![(ids[0], Err(anyhow::anyhow!("SHA-256")))]),
    );
    assert!(ui.get_problem() && ui.get_status().contains("SHA-256"));
    assert!(ui.get_repair_selected());
    assert_eq!(selected(&ui), ids);
    finish(&ui, root, &ids, true, None);
    assert_eq!(selected(&ui), ids);
    finish(&ui, root, &ids, false, Some(vec![(ids[0], Ok(()))]));
    assert!(selected(&ui).is_empty());
    assert!(!ui.get_problem() && ui.get_choices().row_data(3).unwrap().installed);
    Ok(())
}

#[test]
fn installer_accepts_only_nonempty_distinct_known_models() {
    assert_eq!(parse("espeak").unwrap(), [EngineId::Espeak]);
    assert_eq!(
        parse("vieneu,kokoro,omnivoice,espeak,supertonic").unwrap(),
        EngineId::ALL
    );
    for bad in [
        "",
        "espeak,",
        "espeak,espeak",
        "kokoro,other",
        "--en",
        "../model",
    ] {
        assert!(parse(bad).is_err());
    }
}
