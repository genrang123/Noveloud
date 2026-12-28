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
    runtime: Runtime,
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
        Ok(Self { inner, runtime })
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
        let inner = wait(&self.runtime, cancel, async {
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
            runtime: &self.runtime,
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
