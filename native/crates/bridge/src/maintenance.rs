//! Both packaged binaries pin their directory while running. The updater holds
//! an exclusive sibling file across swap, verification and rollback.
#[cfg(windows)]
pub fn startup_guard() -> anyhow::Result<std::fs::File> {
    use anyhow::Context;
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    let exe = std::env::current_exe()?;
    let root = exe.parent().context("Missing application directory")?;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
    // No FILE_SHARE_DELETE. The directory cannot move between the update check
    // and application shutdown, including when no updater was initially present.
    let pin = File::options()
        .read(true)
        .share_mode(3)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)?;
    if let Some(parent) = root.parent() {
        let gate = parent.join(".StoryAudiobookNative.updating");
        match File::open(gate) {
            Ok(_) => (), // Inactive marker left after an interrupted update.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e).context("Application maintenance in progress"),
        }
    }
    Ok(pin)
}
