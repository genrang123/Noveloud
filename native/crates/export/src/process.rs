use anyhow::{Context, Result, bail, ensure};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(crate) fn checkpoint(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        bail!("audio export cancelled");
    }
    Ok(())
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        // Also reap on errors (including a failed try_wait), avoiding orphan FFmpeg processes.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Drain continuously, retaining a bounded prefix so a noisy process cannot deadlock or exhaust RAM.
fn drain(mut pipe: impl Read, capacity: usize) -> std::io::Result<Vec<u8>> {
    let mut retained = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = pipe.read(&mut chunk)?;
        if n == 0 {
            return Ok(retained);
        }
        let take = n.min(capacity.saturating_sub(retained.len()));
        retained.extend_from_slice(&chunk[..take]);
    }
}

pub(crate) fn run(
    command: &mut Command,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    checkpoint(cancel)?;
    ensure!(!timeout.is_zero(), "process timeout must be positive");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = Running(
        command
            .spawn()
            .with_context(|| format!("start {program}"))?,
    );
    let stdout = child.0.stdout.take().context("missing child stdout")?;
    let stderr = child.0.stderr.take().context("missing child stderr")?;
    thread::scope(|scope| {
        let out = scope.spawn(|| drain(stdout, 16 * 1024 * 1024));
        let err = scope.spawn(|| drain(stderr, 65_536));
        let started = Instant::now();
        let result = loop {
            if let Err(error) = checkpoint(cancel) {
                break Err(error);
            }
            if started.elapsed() >= timeout {
                break Err(anyhow::anyhow!("{program} timed out after {timeout:?}"));
            }
            match child.0.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(error) => break Err(error.into()),
            }
        };
        // Close the pipes before joining readers on cancellation or timeout.
        if result.is_err() {
            let _ = child.0.kill();
            let _ = child.0.wait();
        }
        let output = out
            .join()
            .map_err(|_| anyhow::anyhow!("stdout reader panicked"))??;
        let diagnostic = err
            .join()
            .map_err(|_| anyhow::anyhow!("stderr reader panicked"))??;
        let status = result?;
        ensure!(
            status.success(),
            "{program} failed ({status}): {}",
            String::from_utf8_lossy(&diagnostic)
        );
        checkpoint(cancel)?;
        Ok(output)
    })
}
