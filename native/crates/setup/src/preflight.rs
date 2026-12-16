//! The installer never invokes Python or downloads files during inspection.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Scan(RefCell<Option<Arc<AtomicBool>>>);

impl Scan {
    pub fn cancel(&self) {
        if let Some(stop) = self.0.take() {
            stop.store(true, Ordering::Release);
        }
    }

    pub fn begin(&self, ui: &Setup, data: &str) {
        self.cancel();
        let changed = ui.get_data_path() != data;
        ui.set_data_path(data.into());
        ui.set_installed_models("0".into());
        ui.set_voice_count(0);
        ui.set_scan_failed(false);
        ui.set_checking(false);
        let data = std::path::PathBuf::from(data);
        let root = data_location::managed(&data);
        if changed || root.exists() {
            ui.set_choices(ModelRc::default());
        }
        choices(ui);
        if !data_location::marked(&data) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if cfg!(test) {
            ui.set_voice_count(voice_count(&data, &stop));
            match inspect(&root, &stop) {
                Ok(rows) => apply(ui, &rows),
                Err(_) => ui.set_scan_failed(true),
            }
            return;
        }
        self.0.replace(Some(stop.clone()));
        ui.set_checking(true);
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let voices = voice_count(&data, &stop);
            let result = inspect(&root, &stop);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                // A previously selected directory must never affect a new selection.
                if stop.load(Ordering::Acquire) {
                    return;
                }
                ui.set_checking(false);
                ui.set_voice_count(voices);
                match result {
                    Ok(rows) => apply(&ui, &rows),
                    Err(_) => ui.set_scan_failed(true),
                }
            });
        });
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn voice_count(data: &Path, stop: &AtomicBool) -> i32 {
    let folder = data.join("voices");
    if reader_runtime::paths::ensure_safe_root_ancestors(&folder).is_err() {
        return 0;
    }
    let Ok(dirs) = std::fs::read_dir(folder) else {
        return 0;
    };
    dirs.flatten()
        .take_while(|_| !stop.load(Ordering::Acquire))
        .filter(|dir| {
            let file = dir.path().join("voice.json");
            reader_runtime::paths::ensure_safe_root_ancestors(&file).is_ok() && file.is_file()
        })
        .count() as i32
}

use inventory::InstallHealth::{self, NeedsRepair, Ready};
use reader_runtime::{DeviceKind, EngineId, ManifestBundle, paths, sha256_file_cancellable};

pub struct Estimate {
    pub health: InstallHealth,
    pub mb: i32,
    pub tools: bool,
}

// CPU guide totals include the environment, but exclude common Python and uv.
// Archive engines repair the whole archive. Direct files use the SHA-256 report.
fn estimate(
    item: &inventory::EngineInspection,
    full_mb: i32,
    model_bytes: u64,
    archive: bool,
    shared: bool,
) -> Estimate {
    let rebuild = item.env.needs_rebuild();
    let missing = if item.model.healthy {
        0
    } else if archive {
        model_bytes
    } else {
        item.model.missing_bytes
    };
    let rounded = |bytes: u64| bytes.div_ceil(1_000_000) as i32;
    let packages = if rebuild {
        (full_mb - rounded(model_bytes)).max(1)
    } else {
        0
    };
    Estimate {
        health: item.health,
        mb: rounded(missing) + packages,
        tools: rebuild && shared,
    }
}

fn inspect(root: &Path, stop: &AtomicBool) -> Result<Vec<Estimate>> {
    paths::ensure_safe_root_ancestors(root)?;
    let uv = root.join("uv-0.13.15.exe");
    let python = root
        .join("python")
        .join(format!("cpython-{}-windows-x86_64-none", inventory::PYTHON))
        .join("python.exe");
    let shared = !(paths::check_no_reparse_point(&uv).is_ok()
        && uv.is_file()
        && sha256_file_cancellable(&uv, stop)? == inventory::UV_HASH
        && inventory::verify_private_python(&python, stop).is_ok());
    let bundle = ManifestBundle::builtin();
    EngineId::ALL
        .into_iter()
        .zip(MODELS)
        .map(|(id, model)| {
            anyhow::ensure!(model.id == id.as_str(), "Unexpected model order");
            let item = inventory::inspect(root, id, stop)?;
            anyhow::ensure!(
                !item.env.unsafe_path && !item.model.unsafe_path,
                "Unsafe path"
            );
            let plan = bundle.engine(id)?.plan(DeviceKind::Cpu)?;
            Ok(estimate(
                &item,
                model.mb,
                plan.estimated_bytes(),
                plan.archive.is_some(),
                shared,
            ))
        })
        .collect()
}

pub fn apply(ui: &Setup, estimates: &[Estimate]) {
    let mut shared = 0;
    let mut installed = Vec::new();
    let mut costs = Vec::new();
    let rows = ui.get_choices();
    let lang = code(ui);
    for (i, &Estimate { health, mb, tools }) in estimates.iter().enumerate() {
        let ready = health == Ready;
        let repair = health == NeedsRepair;
        let Some(mut row) = rows.row_data(i) else {
            continue;
        };
        if tools {
            shared |= 1 << i;
        }
        costs.push(mb);
        row.installed = ready;
        row.selected &= !ready;
        row.repair = repair;
        let amount = size(mb, lang);
        row.badge = if ready {
            installed.push(MODELS[i].title);
            format!("{} · 0 MB", text(lang, "ready_model"))
        } else if repair {
            format!("{} · {amount}", text(lang, "repair_model"))
        } else {
            amount
        }
        .into();
        rows.set_row_data(i, row);
    }
    ui.set_installed_models(if installed.is_empty() {
        "0".into()
    } else {
        installed.join(", ").into()
    });
    ui.set_tools_mask(shared);
    ui.set_costs(ModelRc::new(VecModel::from(costs)));
    update(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repair_estimates_only_requested_files_and_shared_tools() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut item =
            inventory::inspect(dir.path(), EngineId::Omnivoice, &AtomicBool::new(false))?;
        let bytes = item.model.missing_bytes;
        assert!(bytes > 3_000_000_000);
        assert_eq!(estimate(&item, 3710, bytes, false, true).mb, 3710);
        item.env.healthy = true;
        item.model.missing_bytes = 1_000_001;
        let partial = estimate(&item, 3710, bytes, false, true);
        assert_eq!(partial.mb, 2);
        assert!(!partial.tools);
        assert_eq!(estimate(&item, 3710, bytes, true, false).mb, 3268);
        item.model.healthy = true;
        assert_eq!(estimate(&item, 3710, bytes, false, true).mb, 0);
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    #[ignore = "requires a dev workspace with the offline OmniVoice fixture"]
    fn offline_omnivoice_reuse() -> Result<()> {
        let data = Path::new(option_env!("NOVELOUD_DEV_DATA").context("dev only")?);
        anyhow::ensure!(
            data.parent()
                .is_some_and(|p| p.join(".noveloud-dev").is_file()),
            "missing dev marker"
        );
        let cancel = AtomicBool::new(false);
        let list = inspect(&data_location::managed(data), &cancel)?;
        let count = voice_count(data, &cancel);
        eprintln!(
            "Profiles {count}, OmniVoice {:?} {} MB",
            list[2].health, list[2].mb
        );
        assert_eq!(list[2].health, Ready);
        assert_eq!(list[2].mb, 0);
        assert!(!list[2].tools);
        assert!(count > 0);
        Ok(())
    }
}
