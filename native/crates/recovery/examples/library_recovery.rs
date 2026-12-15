use anyhow::{Result, bail};
use reader_recovery::{
    Entry, Manifest, RestoreMode, backup_library, restore_library, verify_backup,
};
use std::{ffi::OsStr, path::Path};

fn print_summary(label: &str, manifest: &Manifest) {
    let files = manifest
        .entries
        .values()
        .filter(|entry| matches!(entry, Entry::File { .. }))
        .count();
    println!("{label} {files} files");
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, source, destination] if command == OsStr::new("backup") => {
            let manifest = backup_library(Path::new(source), Path::new(destination))?;
            print_summary("Backed up", &manifest);
        }
        [command, backup] if command == OsStr::new("verify") => {
            let manifest = verify_backup(Path::new(backup))?;
            print_summary("Verified", &manifest);
        }
        [command, backup, destination, flags @ ..] if command == OsStr::new("restore") => {
            let mode = match flags {
                [] => RestoreMode::Exact,
                [flag] if flag == OsStr::new("--upgrade-v12") => RestoreMode::UpgradeToV12,
                _ => bail!("Restore accepts only the optional --upgrade-v12 flag"),
            };
            let report = restore_library(Path::new(backup), Path::new(destination), mode)?;
            print_summary("Restored", &report.manifest);
            for upgrade in report.upgrades {
                println!(
                    "{} v{} → v{}",
                    upgrade.path.display(),
                    upgrade.from,
                    upgrade.to
                );
            }
        }
        _ => bail!(
            "Usage for a closed test library\n  library_recovery backup SOURCE NEW_BACKUP\n  library_recovery verify BACKUP\n  library_recovery restore BACKUP NEW_LIBRARY [--upgrade-v12]"
        ),
    }
    Ok(())
}
