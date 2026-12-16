use crate::{Handler, MAX_FRAME_BYTES, Permissions, dispatch};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::mpsc,
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    runtime::{Builder, Runtime},
    sync::oneshot,
    task::JoinSet,
    time::timeout,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

const IO_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_CONNECTIONS: usize = 16;

fn win_ok(ok: i32) -> Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

fn process_sid(process: HANDLE) -> Result<String> {
    let mut token = ptr::null_mut();
    // SAFETY: process is a live/pseudo process handle, and token is writable.
    unsafe {
        win_ok(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
    }
    // SAFETY: OpenProcessToken returned ownership of a valid handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    // SAFETY: the first call asks Windows for the required buffer length.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut size,
        );
    }
    ensure!(
        size as usize >= size_of::<TOKEN_USER>(),
        "Invalid token user size"
    );
    // usize storage gives TOKEN_USER the alignment required by Windows.
    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    // SAFETY: buffer is aligned, writable, and at least size bytes long.
    unsafe {
        win_ok(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
    }
    // SAFETY: a successful TokenUser query initializes a TOKEN_USER in this buffer.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut sid_text = ptr::null_mut();
    // SAFETY: user SID points into the still-live token information buffer.
    unsafe {
        win_ok(ConvertSidToStringSidW(user.User.Sid, &mut sid_text))?;
    }
    // SAFETY: Windows returns a NUL-terminated UTF-16 SID allocated by LocalAlloc.
    let sid = unsafe {
        let mut len = 0;
        while *sid_text.add(len) != 0 {
            len += 1;
        }
        let result = String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, len));
        LocalFree(sid_text.cast());
        result
    };
    Ok(sid)
}

fn current_sid() -> Result<String> {
    // SAFETY: GetCurrentProcess returns a process pseudo handle; do not close it.
    process_sid(unsafe { GetCurrentProcess() })
}

/// Fixed local pipe name derived from the Windows token SID, never from caller paths.
pub fn pipe_name() -> Result<String> {
    Ok(format!(
        r"\\.\pipe\StoryAudiobook.Native.MCP.v1.{}{}",
        if option_env!("NOVELOUD_DEV_DATA").is_some() {
            "dev."
        } else {
            ""
        },
        current_sid()?
    ))
}

struct Descriptor(*mut c_void);
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: this allocation was returned by the SDDL conversion function.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn create_pipe(name: &str, first: bool) -> Result<NamedPipeServer> {
    // Protected DACL: grant only the current Windows account access, no inherited
    // Everyone/Users/Administrators ACEs. Remote clients are separately rejected.
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", current_sid()?)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: sddl is NUL terminated and descriptor is writable.
    unsafe {
        win_ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ))?;
    }
    let descriptor = Descriptor(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: descriptor and attributes stay alive through CreateNamedPipeW; Windows
    // copies the descriptor. Tokio owns the returned overlapped pipe handle.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(MAX_CONNECTIONS + 1)
            .create_with_security_attributes_raw(
                name,
                (&attributes as *const SECURITY_ATTRIBUTES)
                    .cast_mut()
                    .cast(),
            )
            .context("Cannot enable native MCP pipe (another Studio may already own it)")
    }
}

fn runtime() -> Result<Runtime> {
    Ok(Builder::new_multi_thread()
        .worker_threads(2)
        .enable_io()
        .enable_time()
        .build()?)
}

/// Explicitly owned listener. Drop or shutdown closes connected clients and stops
/// accepting new requests. Already-entered host callbacks cannot be rolled back.
pub struct Server {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn shutdown(mut self) {
        self.stop();
    }
    fn stop(&mut self) {
        if let Some(signal) = self.shutdown.take() {
            let _ = signal.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn start(permissions: Permissions, handler: Handler) -> Result<Server> {
    start_at(pipe_name()?, permissions, handler)
}

fn start_at(name: String, permissions: Permissions, handler: Handler) -> Result<Server> {
    let (signal, mut shutdown) = oneshot::channel();
    let (started_tx, started_rx) = mpsc::sync_channel(1);
    let thread = thread::Builder::new().name("reader-mcp-pipe".into()).spawn(move || {
        let rt = match runtime() {
            Ok(rt) => rt,
            Err(error) => { let _ = started_tx.send(Err(error)); return; }
        };
        rt.block_on(async move {
            let mut listener = match create_pipe(&name, true) {
                Ok(pipe) => pipe,
                Err(error) => { let _ = started_tx.send(Err(error)); return; }
            };
            if started_tx.send(Ok(())).is_err() { return; }
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut shutdown => break,
                    _ = clients.join_next(), if !clients.is_empty() => {},
                    connected = listener.connect(), if clients.len() < MAX_CONNECTIONS => {
                        if connected.is_err() { break; }
                        // Reserve another instance before handing off the connected
                        // one, so another process cannot claim the name in between.
                        let Ok(next) = create_pipe(&name, false) else { break; };
                        let pipe = std::mem::replace(&mut listener, next);
                        let handler = handler.clone();
                        clients.spawn(async move { let _ = session(pipe, permissions, handler).await; });
                    }
                }
            }
            clients.abort_all();
            while clients.join_next().await.is_some() {}
        });
        // Do not hang application exit if a host callback has blocked. Such a
        // callback may still finish; its owner must enforce cancellation itself.
        rt.shutdown_timeout(Duration::from_millis(100));
    })?;
    match started_rx
        .recv()
        .context("Native MCP listener failed to start")?
    {
        Ok(()) => Ok(Server {
            shutdown: Some(signal),
            thread: Some(thread),
        }),
        Err(error) => {
            let _ = thread.join();
            Err(error)
        }
    }
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    let count = timeout(
        IO_TIMEOUT,
        reader
            .take((MAX_FRAME_BYTES + 2) as u64)
            .read_until(b'\n', &mut bytes),
    )
    .await??;
    if count == 0 {
        return Ok(None);
    }
    ensure!(
        bytes.last() == Some(&b'\n'),
        "Incomplete or oversized pipe frame"
    );
    bytes.pop();
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    ensure!(bytes.len() <= MAX_FRAME_BYTES, "Oversized pipe frame");
    Ok(Some(serde_json::from_slice(&bytes)?))
}

async fn session(pipe: NamedPipeServer, permissions: Permissions, handler: Handler) -> Result<()> {
    let (read, mut write) = tokio::io::split(pipe);
    let mut read = BufReader::new(read);
    while let Some(request) = read_frame(&mut read).await? {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let response = if request.is_object() && id.is_u64() && request["method"].is_string() {
            let method = request["method"].as_str().unwrap().to_owned();
            let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
            let handler = handler.clone();
            let outcome = timeout(
                IO_TIMEOUT,
                tokio::task::spawn_blocking(move || {
                    dispatch(permissions, &handler, &method, params)
                }),
            )
            .await;
            match outcome {
                Ok(Ok(Ok(value))) if value.is_object() => json!({"id":id,"result":value}),
                _ => {
                    json!({"id":id,"error":"Studio did not confirm request; check get_job before retrying controls"})
                }
            }
        } else {
            json!({"id":id,"error":"Invalid pipe request"})
        };
        let mut bytes = serde_json::to_vec(&response)?;
        ensure!(bytes.len() <= MAX_FRAME_BYTES, "Oversized pipe response");
        bytes.push(b'\n');
        timeout(IO_TIMEOUT, write.write_all(&bytes)).await??;
        timeout(IO_TIMEOUT, write.flush()).await??;
    }
    Ok(())
}

/// A sequential request client. Each call uses one fresh local pipe connection;
/// requests are never automatically retried. No caller-supplied pipe/file path.
pub struct Client {
    runtime: Runtime,
    name: String,
    sid: String,
    next_id: u64,
}

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self {
            runtime: runtime()?,
            name: pipe_name()?,
            sid: current_sid()?,
            next_id: 0,
        })
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .context("Request ID exhausted")?;
        let id = self.next_id;
        self.runtime.block_on(async {
            // SECURITY_IDENTIFICATION prevents a server impersonating the client.
            let pipe = ClientOptions::new().security_qos_flags(0x0001_0000).open(&self.name)
                .context("Native Studio MCP is unavailable; enable it in the running Studio")?;
            let mut pid = 0;
            // SAFETY: pipe is a live named pipe and pid is writable.
            unsafe { win_ok(GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid))?; }
            // SAFETY: querying a PID grants only limited information access.
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            ensure!(!process.is_null(), "Cannot verify native Studio owner");
            // SAFETY: OpenProcess returned a new owned process handle.
            let process = unsafe { OwnedHandle::from_raw_handle(process) };
            ensure!(process_sid(process.as_raw_handle())? == self.sid, "Native Studio belongs to a different account");
            let mut reader = BufReader::new(pipe);
            let mut request = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))?;
            ensure!(request.len() <= MAX_FRAME_BYTES, "Oversized request");
            request.push(b'\n');
            timeout(IO_TIMEOUT, reader.get_mut().write_all(&request)).await??;
            timeout(IO_TIMEOUT, reader.get_mut().flush()).await??;
            let response = read_frame(&mut reader).await?.context("Studio disconnected; check get_job before retrying controls")?;
            ensure!(response["id"] == id, "Mismatched native Studio response");
            ensure!(response.get("error").is_none(), "Studio refused or did not confirm request; refresh get_project and check get_job before retrying controls");
            let result = response.get("result").context("Missing Studio result")?;
            ensure!(result.is_object(), "Invalid Studio result");
            Ok(result.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn windows_pipe_roundtrip_permissions_single_owner_and_shutdown() -> Result<()> {
        let mut client = Client::new()?;
        // Private test suffix avoids colliding with a Studio the user is running.
        client.name = format!("{}.test.{}", client.name, std::process::id());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let handler: Handler = Arc::new(move |name, args| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"method":name,"arguments":args,"title":"Tiếng Việt 日本語 🎧"}))
        });
        let server = start_at(client.name.clone(), Permissions::default(), handler.clone())?;
        assert!(start_at(client.name.clone(), Permissions::default(), handler).is_err());
        let result = client.call("list_projects", json!({}))?;
        assert_eq!(result["arguments"]["limit"], 20);
        assert_eq!(result["title"], "Tiếng Việt 日本語 🎧");
        assert!(client.call("run_project", json!({"confirm":true})).is_err());
        assert!(client.call("read_chapter", json!({})).is_err());
        assert!(
            client
                .call("open_file", json!({"path":"C:\\secret"}))
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(client.call("list_projects", json!({"limit":51})).is_err());
        assert!(client.call("list_projects", json!({})).is_ok());
        server.shutdown();
        assert!(client.call("list_projects", json!({})).is_err());
        Ok(())
    }

    #[test]
    fn windows_controls_require_confirmation_and_handler_errors_are_not_retried() -> Result<()> {
        let mut client = Client::new()?;
        client.name = format!("{}.controls.{}", client.name, std::process::id());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let server = start_at(
            client.name.clone(),
            Permissions {
                allow_text: false,
                allow_controls: true,
            },
            Arc::new(move |method, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                assert_eq!(method, "run_project");
                anyhow::bail!("SECRET provider credentials /private/path")
            }),
        )?;
        let mut args = json!({"project_id":"sample","volume_id":0,"scope_token":"fake","phase":"synthesize_audio"});
        for method in ["run_project", "pause_job", "resume_job"] {
            let mut unconfirmed = args.clone();
            if method != "run_project" {
                unconfirmed =
                    json!({"project_id":"sample","expected_run_number":1,"job_id":"job-1"});
            }
            assert!(client.call(method, unconfirmed).is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        args["confirm"] = json!(true);
        let error = client.call("run_project", args).unwrap_err().to_string();
        assert!(!error.contains("SECRET"));
        assert!(error.contains("check get_job"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.shutdown();
        Ok(())
    }

    #[test]
    fn windows_malformed_and_oversized_frames_do_not_reach_handler() -> Result<()> {
        let mut client = Client::new()?;
        client.name = format!("{}.frames.{}", client.name, std::process::id());
        let server = start_at(
            client.name.clone(),
            Permissions::default(),
            Arc::new(|_, _| Ok(json!({"ok":true}))),
        )?;
        client.runtime.block_on(async {
            for bytes in [b"{invalid}\n".to_vec(), vec![b'x'; MAX_FRAME_BYTES + 2]] {
                let mut pipe = ClientOptions::new().open(&client.name)?;
                pipe.write_all(&bytes).await?;
                let mut byte = [0u8; 1];
                let closed = timeout(IO_TIMEOUT, pipe.read(&mut byte)).await?;
                assert!(closed.is_err() || closed.is_ok_and(|count| count == 0));
            }
            Ok::<_, anyhow::Error>(())
        })?;
        assert!(client.call("list_projects", json!({})).is_ok());
        server.shutdown();
        Ok(())
    }

    #[test]
    fn windows_security_descriptor_is_protected_and_user_only() -> Result<()> {
        // Verify the SDDL applied to a real kernel pipe object, rather than only
        // asserting the string passed to CreateNamedPipeW.
        use windows_sys::Win32::Security::{
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
                SE_KERNEL_OBJECT,
            },
            DACL_SECURITY_INFORMATION,
        };
        let rt = runtime()?;
        let _entered = rt.enter();
        let name = format!("{}.acl.{}", pipe_name()?, std::process::id());
        let pipe = create_pipe(&name, true)?;
        let mut descriptor = ptr::null_mut();
        // SAFETY: live pipe handle, valid descriptor output; optional outputs null.
        let code = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        ensure!(code == 0, "GetSecurityInfo failed: {code}");
        let descriptor = Descriptor(descriptor);
        let mut text = ptr::null_mut();
        // SAFETY: descriptor is valid and text is writable.
        unsafe {
            win_ok(ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor.0,
                1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            ))?;
        }
        // SAFETY: Windows returns a LocalAlloc UTF-16 NUL-terminated SDDL string.
        let sddl = unsafe {
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            s
        };
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(sddl.matches("(A;").count(), 1, "{sddl}");
        assert!(sddl.contains(&current_sid()?), "{sddl}");
        Ok(())
    }
}
