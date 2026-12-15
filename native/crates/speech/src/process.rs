//! Shared JSON-Lines Python subprocess transport, cancellation polling, and process-tree cleanup.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const STDERR_TAIL_LIMIT_BYTES: usize = 16 * 1024;
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Deserialize)]
struct WorkerReply {
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_type: Option<String>,
}

/// Manages a persistent JSON-Lines subprocess over `stdin`/`stdout` with a bounded
/// `stderr` tail, responsive `AtomicBool` cancellation, and process-tree cleanup.
pub(crate) struct JsonlSubprocess {
    label: &'static str,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout_rx: mpsc::Receiver<Option<String>>,
    stderr_tail: Arc<Mutex<VecDeque<u8>>>,
    threads: Vec<JoinHandle<()>>,
}

impl JsonlSubprocess {
    /// Configures `cmd` with offline environment flags and spawns the subprocess.
    pub fn spawn(mut cmd: Command, label: &'static str) -> Result<Self> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("HF_DATASETS_OFFLINE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUNBUFFERED", "1");

        configure_subprocess(&mut cmd);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {label} subprocess"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("{label} stdin pipe unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("{label} stdout pipe unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("{label} stderr pipe unavailable"))?;

        let (stdout_tx, stdout_rx) = mpsc::channel();
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_LIMIT_BYTES)));

        let stdout_thread = thread::Builder::new()
            .name(format!("{label}-stdout"))
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = stdout_tx.send(None);
                            break;
                        }
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&buf).into_owned();
                            if stdout_tx.send(Some(line)).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .context("Failed to spawn stdout reader thread")?;

        let stderr_buf = Arc::clone(&stderr_tail);
        let stderr_thread = thread::Builder::new()
            .name(format!("{label}-stderr"))
            .spawn(move || {
                let mut reader = stderr;
                let mut chunk = [0u8; 4096];
                while let Ok(n) = reader.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut tail) = stderr_buf.lock() {
                        for &byte in &chunk[..n] {
                            if tail.len() >= STDERR_TAIL_LIMIT_BYTES {
                                tail.pop_front();
                            }
                            tail.push_back(byte);
                        }
                    }
                }
            })
            .context("Failed to spawn stderr reader thread")?;

        Ok(Self {
            label,
            child: Some(child),
            stdin: Some(stdin),
            stdout_rx,
            stderr_tail,
            threads: vec![stdout_thread, stderr_thread],
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn is_alive(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    pub fn send_request(
        &mut self,
        payload: &Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        if cancel.load(Ordering::Acquire) {
            self.terminate_now();
            bail!("Speech operation cancelled");
        }
        if !self.is_alive() {
            let detail = self.stderr_summary();
            self.terminate_now();
            if detail.is_empty() {
                bail!("{} process is not running", self.label);
            }
            bail!("{} process is not running: {detail}", self.label);
        }

        let line = serde_json::to_string(payload)? + "\n";
        let write_result = if let Some(stdin) = self.stdin.as_mut() {
            stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.flush())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Subprocess stdin is closed",
            ))
        };
        if let Err(err) = write_result {
            self.terminate_now();
            if cancel.load(Ordering::Acquire) {
                bail!("Speech operation cancelled");
            }
            let detail = self.stderr_summary();
            if detail.is_empty() {
                return Err(err)
                    .with_context(|| format!("Failed to write command to {}", self.label));
            }
            return Err(err)
                .with_context(|| format!("Failed to write command to {}: {detail}", self.label));
        }

        let deadline = Instant::now() + timeout;
        let raw_line = loop {
            if cancel.load(Ordering::Acquire) {
                self.terminate_now();
                bail!("Speech operation cancelled");
            }
            let now = Instant::now();
            if now >= deadline {
                self.terminate_now();
                bail!(
                    "{} timed out after {:.1}s",
                    self.label,
                    timeout.as_secs_f64()
                );
            }
            let wait_for = CANCEL_POLL_INTERVAL.min(deadline - now);
            match self.stdout_rx.recv_timeout(wait_for) {
                Ok(Some(line)) => break line,
                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let detail = self.stderr_summary();
                    self.terminate_now();
                    if cancel.load(Ordering::Acquire) {
                        bail!("Speech operation cancelled");
                    }
                    if detail.is_empty() {
                        bail!("{} exited unexpectedly", self.label);
                    }
                    bail!("{} exited unexpectedly: {detail}", self.label);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        };

        let reply: WorkerReply = match serde_json::from_str(&raw_line) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.terminate_now();
                return Err(err).with_context(|| format!("{} returned invalid JSON", self.label));
            }
        };

        if !reply.ok {
            let msg = reply
                .error
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("{} request failed", self.label));
            if let Some(kind) = reply.error_type.filter(|s| !s.is_empty()) {
                bail!("{} {kind}: {msg}", self.label);
            }
            bail!("{msg}");
        }

        Ok(reply.result.unwrap_or(Value::Null))
    }

    pub fn shutdown_graceful(&mut self) {
        if let Some(child) = self.child.as_mut()
            && matches!(child.try_wait(), Ok(None))
            && let Some(mut stdin) = self.stdin.take()
        {
            let _ = stdin.write_all(b"{\"command\":\"close\"}\n");
            let _ = stdin.flush();
            drop(stdin);

            let deadline = Instant::now() + GRACEFUL_CLOSE_TIMEOUT;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.child = None;
                    self.join_threads();
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        self.terminate_now();
    }

    pub fn terminate_now(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            if matches!(child.try_wait(), Ok(None)) {
                kill_process_tree(&mut child);
            }
            let _ = child.wait();
        }
        self.join_threads();
    }

    fn stderr_summary(&self) -> String {
        let Ok(tail) = self.stderr_tail.lock() else {
            return String::new();
        };
        let bytes: Vec<u8> = tail.iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes);
        let trimmed = text.trim();
        if trimmed.len() <= 2000 {
            trimmed.to_owned()
        } else {
            let mut start = trimmed.len() - 2000;
            while !trimmed.is_char_boundary(start) {
                start += 1;
            }
            trimmed[start..].to_owned()
        }
    }

    fn join_threads(&mut self) {
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for JsonlSubprocess {
    fn drop(&mut self) {
        self.shutdown_graceful();
    }
}

#[cfg(windows)]
fn configure_subprocess(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn configure_subprocess(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn configure_subprocess(_cmd: &mut Command) {}

#[cfg(windows)]
fn kill_process_tree(child: &mut Child) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let pid = child.id().to_string();
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    let _ = child.kill();
}

#[cfg(unix)]
fn kill_process_tree(child: &mut Child) {
    let pgid = format!("-{}", child.id());
    let _ = Command::new("kill")
        .args(["-KILL", &pgid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

#[cfg(not(any(windows, unix)))]
fn kill_process_tree(child: &mut Child) {
    let _ = child.kill();
}
