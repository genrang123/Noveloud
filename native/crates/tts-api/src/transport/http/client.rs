//! Drive a single HTTP session on the calling thread. Dropping the session tears
//! down its connections, including any interrupted upload or response body.

use crate::Failure;
use bytes::{Buf, Bytes};
use reqwest::{
    RequestBuilder, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{ACCEPT, HeaderMap},
};
use std::{
    collections::HashMap,
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{runtime::Runtime, sync::Semaphore};
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_POLL: Duration = Duration::from_millis(25);

// Sessions have independent runtimes. Bound outstanding system lookups across
// all of them, including those still running after their session shut down.
const MAX_LOOKUPS: usize = 8;
static DNS_SLOTS: Semaphore = Semaphore::const_new(MAX_LOOKUPS);

// Leave half the process capacity available to other providers if a single
// hostname keeps hanging. Only live lookups and waiters own the semaphores.
fn host_slots(name: &str) -> Arc<Semaphore> {
    static HOSTS: LazyLock<Mutex<HashMap<String, Weak<Semaphore>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    // Share capacity across spellings with and without a DNS root dot. Pass the
    // original name to getaddrinfo so its search-suffix rules stay intact.
    let key = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    let mut hosts = HOSTS.lock().unwrap_or_else(|err| err.into_inner());
    hosts.retain(|_, slots| slots.strong_count() > 0);
    let entry = hosts.entry(key).or_default();
    entry.upgrade().unwrap_or_else(|| {
        let slots = Arc::new(Semaphore::new(MAX_LOOKUPS / 2));
        *entry = Arc::downgrade(&slots);
        slots
    })
}

struct SystemDns;

impl Resolve for SystemDns {
    fn resolve(&self, name: Name) -> Resolving {
        resolve_with(&DNS_SLOTS, name, |name| {
            // Match Hyper's getaddrinfo path, including address order and port handling.
            Ok(Box::new((name.as_str(), 0).to_socket_addrs()?) as Addrs)
        })
    }
}

fn resolve_with(
    slots: &'static Semaphore,
    name: Name,
    lookup: impl FnOnce(Name) -> io::Result<Addrs> + Send + 'static,
) -> Resolving {
    Box::pin(async move {
        // Wait for this hostname first so its backlog cannot occupy global slots.
        let host = host_slots(name.as_str()).acquire_owned().await?;
        let permit = slots.acquire().await?;
        Ok(tokio::task::spawn_blocking(move || {
            // Cancellation drops the awaiting future but cannot stop getaddrinfo.
            let _permits = (host, permit);
            lookup(name)
        })
        .await??)
    })
}

pub(crate) struct HttpClient {
    pub(super) inner: reqwest::Client,
    runtime: Option<Runtime>,
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // The request and response borrow this client and are already gone.
            // Hyper's blocking getaddrinfo may still be running. Shut down all
            // HTTP tasks, but give that lookup only one poll interval to exit.
            runtime.shutdown_timeout(CANCEL_POLL);
        }
    }
}

impl HttpClient {
    pub(crate) fn new(base: &Url, timeout: Duration) -> Result<Self, Failure> {
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .dns_resolver(Arc::new(SystemDns))
            .connect_timeout(timeout.min(CONNECT_TIMEOUT))
            // Like blocking reqwest, time out headers and each body read separately.
            .read_timeout(timeout);
        if base.scheme() == "http" && base.host_str() == Some("localhost") {
            builder = builder.resolve("localhost", SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
        }
        let inner = builder.build().map_err(|_| Failure::Unsupported)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Failure::Unsupported)?;
        Ok(Self {
            inner,
            runtime: Some(runtime),
        })
    }

    pub(crate) fn download<'a>(
        &'a self,
        url: &Url,
        cancel: &'a AtomicBool,
    ) -> Result<Response<'a>, Failure> {
        self.send(
            self.inner.get(url.clone()).header(ACCEPT, "*/*"),
            Some(cancel),
        )
    }

    pub(super) fn send<'a>(
        &'a self,
        req: RequestBuilder,
        cancel: Option<&'a AtomicBool>,
    ) -> Result<Response<'a>, Failure> {
        // Construct the request future inside the runtime, after checking cancellation.
        let runtime = self
            .runtime
            .as_ref()
            .expect("runtime is present until drop");
        let inner = wait(runtime, cancel, async {
            req.send().await.map_err(|err| {
                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    Failure::Cancelled
                } else if err.is_connect() {
                    Failure::Unsent
                } else {
                    Failure::Uncertain
                }
            })
        })?;
        Ok(Response {
            inner,
            runtime,
            cancel,
            pending: Bytes::new(),
        })
    }
}

// Only the timer is restarted. Pin the same operation across checks so we never
// resend a billable POST or reset the read timeout while the provider is slow.
fn wait<T>(
    runtime: &Runtime,
    cancel: Option<&AtomicBool>,
    operation: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    runtime.block_on(async {
        let Some(flag) = cancel else {
            return operation.await;
        };
        let mut operation = std::pin::pin!(operation);
        // An I/O wakeup (notably DNS completion) can beat the timer. Check before
        // every poll so a cancelled request cannot advance on that wakeup.
        let mut checked = std::future::poll_fn(|cx| {
            if flag.load(Ordering::Acquire) {
                return std::task::Poll::Ready(Err(Failure::Cancelled));
            }
            operation.as_mut().poll(cx)
        });
        loop {
            if let Ok(result) = tokio::time::timeout(CANCEL_POLL, &mut checked).await {
                return result;
            }
        }
    })
}

pub(crate) struct Response<'a> {
    inner: reqwest::Response,
    runtime: &'a Runtime,
    cancel: Option<&'a AtomicBool>,
    pending: Bytes,
}

impl Response<'_> {
    pub(crate) fn status(&self) -> StatusCode {
        self.inner.status()
    }

    pub(crate) fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    pub(super) fn content_length(&self) -> Option<u64> {
        self.inner.content_length()
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Acquire))
    }
}

// Keep bounded reads and MiniMax's line-oriented SSE parser on the same path.
impl Read for Response<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pending.is_empty() {
            let chunk = wait(self.runtime, self.cancel, async {
                // A read failure after headers can never prove the request was unsent.
                self.inner.chunk().await.map_err(|_| Failure::Uncertain)
            })
            .map_err(io::Error::other)?;
            let Some(chunk) = chunk else { return Ok(0) };
            self.pending = chunk;
        }
        let n = self.pending.len().min(buf.len());
        self.pending.copy_to_slice(&mut buf[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::mpsc};

    struct CancelBeforeAnswer(Arc<AtomicBool>);

    impl Resolve for CancelBeforeAnswer {
        fn resolve(&self, _: Name) -> Resolving {
            let cancel = self.0.clone();
            Box::pin(async move {
                // Simulate a DNS result waking the request before the next timer tick.
                cancel.store(true, Ordering::Release);
                tokio::task::yield_now().await;
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
                Ok(Box::new(std::iter::once(addr)) as Addrs)
            })
        }
    }

    #[test]
    fn dns_wakeup_after_cancellation_cannot_start_a_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = Url::parse(&format!(
            "http://localhost:{}/speech",
            listener.local_addr().unwrap().port()
        ))
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut client = HttpClient::new(&url, Duration::from_secs(3)).unwrap();
        client.inner = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(CancelBeforeAnswer(cancel.clone())))
            .build()
            .unwrap();
        let req = client.inner.post(url).body("synthetic");
        assert!(matches!(
            client.send(req, Some(&cancel)),
            Err(Failure::Cancelled)
        ));
        drop(client);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn cancelled_lookups_for_one_host_leave_capacity_for_another() {
        static SLOTS: Semaphore = Semaphore::const_new(MAX_LOOKUPS);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let mut releases = Vec::new();
        runtime.block_on(async {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            for i in 0..MAX_LOOKUPS {
                let name = if i % 2 == 0 {
                    "stalled.localhost"
                } else {
                    "STALLED.localhost."
                };
                let (release, gate) = mpsc::channel();
                releases.push(release);
                let mut lookup = resolve_with(&SLOTS, name.parse().unwrap(), move |_| {
                    gate.recv_timeout(Duration::from_secs(5))
                        .map_err(io::Error::other)?;
                    Ok(Box::new(std::iter::empty()) as Addrs)
                });
                assert!(lookup.as_mut().poll(&mut cx).is_pending());
                // Drop the future as on cancellation, keeping started lookups blocked.
            }
            assert_eq!(SLOTS.available_permits(), MAX_LOOKUPS / 2);
            let other = resolve_with(&SLOTS, "healthy.localhost".parse().unwrap(), |_| {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
                Ok(Box::new(std::iter::once(addr)) as Addrs)
            });
            let mut addrs = tokio::time::timeout(Duration::from_secs(2), other)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(addrs.next().unwrap().ip(), Ipv4Addr::LOCALHOST);
        });
        drop(releases);
        drop(runtime);
        assert_eq!(SLOTS.available_permits(), MAX_LOOKUPS);
        assert_eq!(
            host_slots("stalled.localhost").available_permits(),
            MAX_LOOKUPS / 2
        );
    }

    #[test]
    fn cancelling_a_global_wait_returns_the_shared_hostname_slot() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let held = SLOTS.try_acquire().unwrap();
        let host = host_slots("queued.localhost");
        let name = "queued.localhost.".parse().unwrap();
        let mut queued = resolve_with(&SLOTS, name, |_| panic!("cancelled lookup ran"));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(queued.as_mut().poll(&mut cx).is_pending());
        assert_eq!(host.available_permits(), MAX_LOOKUPS / 2 - 1);
        drop(queued);
        assert_eq!(host.available_permits(), MAX_LOOKUPS / 2);
        drop(held);
        assert_eq!(SLOTS.available_permits(), 1);
    }

    static TEST_SLOTS: Semaphore = Semaphore::const_new(1);

    struct StalledResolver {
        cancel: Option<Arc<AtomicBool>>,
        started: mpsc::Sender<mpsc::Sender<()>>,
        finished: mpsc::Sender<()>,
    }

    impl Resolve for StalledResolver {
        fn resolve(&self, name: Name) -> Resolving {
            let cancel = self.cancel.clone();
            let started = self.started.clone();
            let finished = self.finished.clone();
            resolve_with(&TEST_SLOTS, name, move |_| {
                let (release, gate) = mpsc::channel();
                started.send(release).unwrap();
                if let Some(flag) = cancel {
                    flag.store(true, Ordering::Release);
                }
                let released = gate.recv_timeout(Duration::from_secs(3));
                finished.send(()).unwrap();
                released.map_err(io::Error::other)?;
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
                Ok(Box::new(std::iter::once(addr)) as Addrs)
            })
        }
    }

    #[test]
    fn cancellation_and_timeout_drop_the_post_before_the_lookup_finishes() {
        for cancel_during_lookup in [true, false] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let url = Url::parse(&format!(
                "http://localhost:{}/speech",
                listener.local_addr().unwrap().port()
            ))
            .unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (started, start) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let resolver = Arc::new(StalledResolver {
                cancel: cancel_during_lookup.then(|| cancel.clone()),
                started,
                finished,
            });
            let retained = Arc::downgrade(&resolver);
            let timeout = Duration::from_millis(250);
            let mut client = HttpClient::new(&url, timeout).unwrap();
            client.inner = reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .read_timeout(timeout)
                .dns_resolver(resolver)
                .build()
                .unwrap();
            let req = client.inner.post(url).body("synthetic");
            let failure = client.send(req, Some(&cancel)).err().unwrap();
            drop(client);

            // The session must be gone while the lookup is still waiting. A late
            // answer must have no live HTTP client to continue the cancelled POST.
            let release = start.recv_timeout(Duration::from_secs(1)).unwrap();
            // A second session must wait for the blocking lookup, even though
            // the first session is gone. Cancelling that wait must not queue work.
            assert_eq!(TEST_SLOTS.available_permits(), 0);
            let mut queued = resolve_with(&TEST_SLOTS, "localhost".parse().unwrap(), |_| {
                panic!("cancelled lookup ran")
            });
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(queued.as_mut().poll(&mut cx).is_pending());
            drop(queued);
            release.send(()).expect("session shutdown waited for DNS");
            done.recv_timeout(Duration::from_secs(1)).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            runtime.block_on(async {
                let _available = tokio::time::timeout(Duration::from_secs(1), TEST_SLOTS.acquire())
                    .await
                    .unwrap()
                    .unwrap();
            });
            assert!(retained.upgrade().is_none());
            assert_eq!(
                failure,
                if cancel_during_lookup {
                    Failure::Cancelled
                } else {
                    Failure::Uncertain
                }
            );
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
    }
}
