//! Keep user presets separate from all pre-existing worker stores.
use super::{jobs, local::Casting};
use anyhow::{Context, Result, ensure};
use reader_speech::{PresetLockCheck, PresetLockStatus, PresetMutationOp, PresetStore};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

/// Shared across Native processes. Hold for the whole lifetime of the worker.
pub fn lease(root: &Path, exclusive: bool) -> Result<File> {
    fs::create_dir_all(root)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("native-voices.lock"))?;
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .context("Native voice store is busy")?;
    Ok(file)
}
struct References<'a> {
    root: &'a Path,
    draft: &'a str,
}
impl PresetLockCheck for References<'_> {
    fn check_preset_mutation(
        &self,
        id: &str,
        related: &[String],
        _: PresetMutationOp,
    ) -> Result<PresetLockStatus> {
        let mut ids = related.to_vec();
        ids.push(id.into());
        let assigned =
            |s: &str| -> Result<bool> { Ok(jobs::roles(s)?.values().any(|v| ids.contains(v))) };
        let busy = || PresetLockStatus::InUse {
            reason: "Remove saved voice assignments before archiving".to_owned(),
        };
        if assigned(self.draft)? || reader_storage::voice_in_use(&self.root.join("Books"), &ids)? {
            return Ok(busy());
        }
        let collections = self.root.join("Migrations");
        if collections.try_exists()? {
            for item in fs::read_dir(collections)? {
                let item = item?;
                if item.file_name().to_string_lossy().len() == 24
                    && reader_storage::voice_in_use(&item.path().join("Books"), &ids)?
                {
                    return Ok(busy());
                }
            }
        }
        let folder = self.root.join("casting");
        if folder.try_exists()? {
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                if !entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                {
                    continue;
                }
                ensure!(
                    entry.file_type()?.is_file() && entry.metadata()?.len() < 1024 * 1024,
                    "Invalid saved cast"
                );
                let cast: Casting = serde_json::from_reader(File::open(entry.path())?)?;
                if ids.iter().any(|v| v == cast.voice.trim()) || assigned(&cast.speakers)? {
                    return Ok(busy());
                }
            }
        }
        Ok(PresetLockStatus::Available)
    }
}
pub fn inspect(root: &Path, id: &str) -> Result<(String, String)> {
    let _lease = lease(root, false)?;
    let preset = PresetStore::new(root.join("voices"))?.get_user_preset(id)?;
    Ok((preset.label, preset.revision))
}
pub fn archive(root: &Path, id: &str, revision: &str, draft: &str) -> Result<PathBuf> {
    ensure!(!revision.is_empty(), "Select the voice again");
    let _lease = lease(root, true)?;
    let result = PresetStore::new(root.join("voices"))?.delete_user_preset(
        id,
        Some(revision),
        &References { root, draft },
    )?;
    Ok(result.archived_to)
}
