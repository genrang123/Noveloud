//! Background TTS installation for Setup. No Slint window or event loop.
use super::{model_install, model_setup, setup_channel::*};
use anyhow::{Context, Result, bail, ensure};
use reader_runtime::{EngineId, RuntimeError, paths};
use std::{
    ffi::OsString,
    fs::{File, TryLockError},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Session {
    owner: File,
    commands: File,
    events: File,
}

impl Session {
    fn open(dir: &Path) -> Result<Self> {
        ensure!(
            dir.is_absolute()
                && dir
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("story-setup-")),
            "Invalid session"
        );
        paths::ensure_safe_root_ancestors(dir)?;
        for file in [OWNER, CONTROL] {
            paths::check_no_reparse_point(&dir.join(file))?;
        }
        let owner = File::open(dir.join(OWNER))?;
        check_owner(&owner)?;
        Ok(Self {
            owner,
            commands: File::open(dir.join(CONTROL))?,
            events: File::create_new(dir.join(EVENTS))?,
        })
    }
}

fn check_owner(owner: &File) -> Result<()> {
    match owner.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(()),
        Err(TryLockError::Error(e)) => Err(e.into()),
        Ok(()) => bail!("Setup exited"),
    }
}

fn command(owner: &File, commands: &mut File) -> Result<Option<u8>> {
    check_owner(owner)?;
    let mut byte = [0];
    if commands.read(&mut byte)? == 0 {
        return Ok(None);
    }
    Ok(Some(byte[0]))
}

fn send(out: &mut File, event: Event) -> Result<()> {
    let mut line = serde_json::to_vec(&event)?;
    line.push(b'\n');
    out.write_all(&line)?;
    Ok(())
}

fn issue(error: &anyhow::Error) -> Issue {
    if matches!(
        error.downcast_ref::<RuntimeError>(),
        Some(RuntimeError::LockBusy { .. })
    ) {
        return Issue::Busy;
    }
    match error.to_string().as_str() {
        "Lock" => Issue::Busy,
        "Not enough free space" => Issue::Space,
        "Python" => Issue::Python,
        "PyPI" => Issue::Packages,
        "SHA-256" => Issue::Digest,
        "TTS" | "CUDA" => Issue::Worker,
        _ => Issue::Other,
    }
}

pub fn run(args: Vec<OsString>) -> Result<()> {
    let [models] = args.as_slice() else {
        bail!("Invalid setup arguments")
    };
    let ids = model_setup::parse(models.to_str().context("Invalid selection")?)?;
    run_in(&model_install::root()?, &ids)
}

pub(super) fn run_in(root: &Path, ids: &[EngineId]) -> Result<()> {
    let dir = std::env::var_os(SESSION).context("Missing setup session")?;
    let session = Session::open(Path::new(&dir))?;
    drive(session, root, ids)
}

fn attempt(
    root: &Path,
    selected: &[EngineId],
    stop: &AtomicBool,
    events: &mut File,
) -> Result<Option<Issue>> {
    let mut last = None;
    let mut failed_write = None;
    let report = model_install::install(root, selected, stop, |id, step| {
        if failed_write.is_some() {
            return;
        }
        // Limit disk traffic during large transfers, but always send the final count.
        if step.transfer().is_some_and(|(n, total)| n > 0 && n < total)
            && last.is_some_and(|t: Instant| t.elapsed() < Duration::from_millis(140))
        {
            return;
        }
        last = if step.transfer().is_some() {
            Some(Instant::now())
        } else {
            None
        };
        let index = EngineId::ALL
            .iter()
            .position(|&x| x == id)
            .expect("known model");
        if let Err(e) = send(events, Event::Model(index, step)) {
            failed_write = Some(e);
            stop.store(true, Ordering::Release);
        }
    });
    if let Some(e) = failed_write {
        return Err(e);
    }
    let results = match report {
        Ok(rows) => rows,
        Err(e) => return Ok(Some(issue(&e))),
    };
    if stop.load(Ordering::Acquire) {
        return Ok(Some(Issue::Cancelled));
    }
    Ok(results
        .iter()
        .find_map(|(_, result)| result.as_ref().err().map(issue)))
}

fn drive(session: Session, root: &Path, selected: &[EngineId]) -> Result<()> {
    let Session {
        owner,
        mut commands,
        mut events,
    } = session;
    loop {
        let stop = AtomicBool::new(false);
        let failure = thread::scope(|scope| -> Result<Option<Issue>> {
            let task = scope.spawn(|| attempt(root, selected, &stop, &mut events));
            while !task.is_finished() {
                match command(&owner, &mut commands) {
                    Ok(None) => (),
                    Ok(Some(CANCEL)) => stop.store(true, Ordering::Release),
                    _ => {
                        stop.store(true, Ordering::Release);
                        bail!("Setup disconnected");
                    }
                }
                thread::sleep(Duration::from_millis(90));
            }
            task.join()
                .map_err(|_| anyhow::anyhow!("TTS installation stopped"))?
        })?;
        if let Some(problem) = failure {
            send(&mut events, Event::Paused(problem))?;
        } else if selected
            .iter()
            .all(|&id| model_install::ready(root, id).is_ok())
        {
            return Ok(());
        } else {
            send(&mut events, Event::Paused(Issue::Other))?;
        }
        // Release the runtime lock while awaiting a decision. Retry rechecks the
        // selection under the lock and skips intact installations.
        loop {
            match command(&owner, &mut commands)? {
                Some(RETRY) => break,
                Some(LEAVE) => bail!("Incomplete TTS installation"),
                None | Some(CANCEL) => thread::sleep(Duration::from_millis(90)),
                _ => bail!("Invalid command"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_requires_a_live_owner_and_does_not_expose_diagnostics() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("story-setup-").tempdir()?;
        let owner = File::create_new(dir.path().join(OWNER))?;
        let mut control = File::create_new(dir.path().join(CONTROL))?;
        assert!(Session::open(dir.path()).is_err());
        owner.lock()?;
        let mut session = Session::open(dir.path())?;
        assert!(Session::open(dir.path()).is_err());
        control.write_all(&[CANCEL])?;
        assert_eq!(
            command(&session.owner, &mut session.commands)?,
            Some(CANCEL)
        );
        drop(owner);
        assert!(command(&session.owner, &mut session.commands).is_err());
        assert_eq!(issue(&anyhow::anyhow!("private URL")), Issue::Other);
        Ok(())
    }

    #[test]
    fn busy_session_retries_in_place_or_leaves_without_a_download() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("story-setup-").tempdir()?;
        let owner = File::create_new(dir.path().join(OWNER))?;
        owner.lock()?;
        let mut control = File::create_new(dir.path().join(CONTROL))?;
        let root = dir.path().join("runtime");
        let _lock = reader_runtime::InstallLock::acquire(&root, "setup")?;
        let session = Session::open(dir.path())?;
        let path = dir.path().join(EVENTS);
        let task = thread::spawn(move || drive(session, &root, &[EngineId::Espeak]));
        for (count, cmd) in [(1, RETRY), (2, LEAVE)] {
            let start = Instant::now();
            loop {
                let data = std::fs::read_to_string(&path)?;
                if data
                    .lines()
                    .filter(|s| {
                        serde_json::from_str::<Event>(s).ok() == Some(Event::Paused(Issue::Busy))
                    })
                    .count()
                    == count
                {
                    break;
                }
                ensure!(
                    !task.is_finished() && start.elapsed() < Duration::from_secs(5),
                    "No busy event"
                );
                thread::sleep(Duration::from_millis(20));
            }
            control.write_all(&[cmd])?;
        }
        assert!(task.join().unwrap().is_err());
        Ok(())
    }
}
