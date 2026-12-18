//! PHP backend contract (owned by the lead). Implementation: helper B (fastcgi.rs, pool.rs, process.rs).
use bytes::Bytes;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;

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

/// The HTTP layer only knows this trait. Tests use fakes; production uses the FastCGI pool.
pub trait PhpBackend: Send + Sync + 'static {
    fn handle(&self, request: PhpRequest) -> PhpFuture<'_>;
}

pub mod fastcgi;
pub mod pool;
pub mod process;

pub use pool::FastCgiPool;
pub use process::PhpWorkers;
