//! PHP backend contract (owned by the lead). Implementation: helper B (fastcgi.rs, pool.rs, process.rs).
use bytes::Bytes;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// One request for PHP, already routed and validated by the HTTP layer.
#[derive(Clone, Debug)]
pub struct PhpRequest {
    pub method: String,
    /// Original request target, path + optional "?query", exactly as received.
    pub request_uri: String,
    /// Raw query string without "?", "" if none.
    pub query: String,
    /// URL path of the script PHP runs, e.g. "/homework.php" (after rewrites).
    pub script_name: String,
    /// Script path as PHP sees it, e.g. "/site/homework.php" on Android.
    pub script_filename: String,
    /// Document root as PHP sees it.
    pub document_root: String,
    /// Request headers in order; repeated names allowed. Names are lower-case.
    pub headers: Vec<(String, Vec<u8>)>,
    pub remote: SocketAddr,
    pub local: SocketAddr,
    pub body: Bytes,
}

#[derive(Clone, Debug)]
pub struct PhpResponse {
    pub status: u16,
    /// CGI headers as sent by PHP (minus "Status"), in order; repeated Set-Cookie kept.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Bytes,
}

/// Headers are available before the entire PHP response body.
pub struct PhpStreamResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: PhpBody,
    /// Computed length from a fully drained HEAD transaction (never from CGI headers).
    pub head_content_length: Option<u64>,
}

impl From<PhpResponse> for PhpStreamResponse {
    fn from(response: PhpResponse) -> Self {
        Self {
            status: response.status,
            headers: response.headers,
            body: PhpBody::full(response.body),
            head_content_length: None,
        }
    }
}

enum PhpBodyKind {
    Full(Bytes),
    Stream {
        rx: mpsc::Receiver<Bytes>,
        // Producer errors after headers are surfaced to HTTP as a body error, not clean EOF.
        task: JoinHandle<Result<(), PhpError>>,
        done: bool,
    },
}

/// A bounded response body. Aborting/dropping it closes FastCGI and frees its leases.
/// Guards also allow the HTTP layer to tie an admission permit to the response lifetime.
pub struct PhpBody {
    inner: PhpBodyKind,
    guards: Vec<Box<dyn Send + 'static>>,
}

impl PhpBody {
    pub fn full(bytes: Bytes) -> Self {
        Self {
            inner: PhpBodyKind::Full(bytes),
            guards: Vec::new(),
        }
    }

    pub(crate) fn streamed(
        rx: mpsc::Receiver<Bytes>,
        task: JoinHandle<Result<(), PhpError>>,
    ) -> Self {
        Self {
            inner: PhpBodyKind::Stream {
                rx,
                task,
                done: false,
            },
            guards: Vec::new(),
        }
    }

    pub fn retain<T: Send + 'static>(&mut self, guard: T) {
        self.guards.push(Box::new(guard));
    }

    pub fn is_end_stream(&self) -> bool {
        match &self.inner {
            PhpBodyKind::Full(bytes) => bytes.is_empty(),
            PhpBodyKind::Stream { done, .. } => *done,
        }
    }

    pub fn size_hint(&self) -> hyper::body::SizeHint {
        match &self.inner {
            PhpBodyKind::Full(bytes) => hyper::body::SizeHint::with_exact(bytes.len() as u64),
            PhpBodyKind::Stream { done: true, .. } => hyper::body::SizeHint::with_exact(0),
            // Never trust a script-supplied Content-Length for an unverified stream.
            PhpBodyKind::Stream { .. } => hyper::body::SizeHint::default(),
        }
    }

    pub fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, PhpError>>> {
        match &mut self.inner {
            PhpBodyKind::Full(bytes) => {
                if bytes.is_empty() {
                    self.guards.clear();
                    Poll::Ready(None)
                } else {
                    Poll::Ready(Some(Ok(std::mem::take(bytes))))
                }
            }
            PhpBodyKind::Stream { rx, task, done } => {
                if *done {
                    return Poll::Ready(None);
                }
                match rx.poll_recv(cx) {
                    Poll::Ready(Some(chunk)) => return Poll::Ready(Some(Ok(chunk))),
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(None) => {}
                }
                match Pin::new(task).poll(cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(result) => {
                        *done = true;
                        self.guards.clear();
                        match result {
                            Ok(Ok(())) => Poll::Ready(None),
                            Ok(Err(error)) => Poll::Ready(Some(Err(error))),
                            Err(_) => Poll::Ready(Some(Err(PhpError::Unavailable(
                                "FastCGI stream task ended unexpectedly".into(),
                            )))),
                        }
                    }
                }
            }
        }
    }
}

impl Drop for PhpBody {
    fn drop(&mut self) {
        if let PhpBodyKind::Stream { task, done, .. } = &self.inner {
            if !done {
                task.abort();
            }
        }
    }
}

#[derive(Debug)]
pub enum PhpError {
    /// No worker reachable / worker died. HTTP 502 (or 503 when the queue is full).
    Unavailable(String),
    /// Deadline passed. HTTP 504.
    Timeout,
    /// PHP output malformed or larger than allowed. HTTP 502.
    BadResponse(String),
}

impl std::fmt::Display for PhpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(m) => write!(f, "PHP unavailable: {m}"),
            Self::Timeout => write!(f, "PHP timeout"),
            Self::BadResponse(m) => write!(f, "bad PHP response: {m}"),
        }
    }
}

impl std::error::Error for PhpError {}

pub type PhpFuture<'a> = Pin<Box<dyn Future<Output = Result<PhpResponse, PhpError>> + Send + 'a>>;
pub type PhpStreamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<PhpStreamResponse, PhpError>> + Send + 'a>>;

/// The HTTP layer only knows this trait. Tests use fakes; production uses the FastCGI pool.
pub trait PhpBackend: Send + Sync + 'static {
    fn handle(&self, request: PhpRequest) -> PhpFuture<'_>;

    /// Compatibility fallback for buffered/mock backends. Production pools override this.
    fn handle_stream(&self, request: PhpRequest) -> PhpStreamFuture<'_> {
        Box::pin(async move { self.handle(request).await.map(Into::into) })
    }
}

pub mod fastcgi;
pub mod pool;
pub mod process;

pub use pool::FastCgiPool;
pub use process::PhpWorkers;
