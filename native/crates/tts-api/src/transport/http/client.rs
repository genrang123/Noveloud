//! Drive a single HTTP session on the calling thread. Dropping the session tears
//! down its connections, including any interrupted upload or response body.

use crate::Failure;
use bytes::{Buf, Bytes};
use reqwest::{
    RequestBuilder, StatusCode,
    header::{ACCEPT, HeaderMap},
};
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::runtime::Runtime;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_POLL: Duration = Duration::from_millis(25);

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
        while !flag.load(Ordering::Acquire) {
            if let Ok(result) = tokio::time::timeout(CANCEL_POLL, &mut operation).await {
                return result;
            }
        }
        Err(Failure::Cancelled)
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
    use reqwest::dns::{Addrs, Name, Resolve, Resolving};
    use std::{
        net::TcpListener,
        sync::{Arc, mpsc},
    };

    struct StalledResolver {
        cancel: Option<Arc<AtomicBool>>,
        started: mpsc::Sender<mpsc::Sender<()>>,
        finished: mpsc::Sender<()>,
    }

    impl Resolve for StalledResolver {
        fn resolve(&self, _: Name) -> Resolving {
            let cancel = self.cancel.clone();
            let started = self.started.clone();
            let finished = self.finished.clone();
            Box::pin(async move {
                // Like hyper's getaddrinfo, a running blocking task cannot be
                // stopped by dropping its future. Only return a loopback address.
                let addr = tokio::task::spawn_blocking(move || {
                    let (release, gate) = mpsc::channel();
                    started.send(release).unwrap();
                    if let Some(flag) = cancel {
                        flag.store(true, Ordering::Release);
                    }
                    let released = gate.recv_timeout(Duration::from_secs(3));
                    finished.send(()).unwrap();
                    released.map(|_| SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                })
                .await??;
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
            release.send(()).expect("session shutdown waited for DNS");
            done.recv_timeout(Duration::from_secs(1)).unwrap();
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
