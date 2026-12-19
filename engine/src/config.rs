//! Shared configuration contract (owned by the lead). Adapters build this; modules read it.
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

/// Where PHP workers listen. Always local: loopback TCP (Windows php-cgi -b) or a private Unix socket (Android php-fpm).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FastCgiEndpoint {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Limits {
    /// Max total bytes of request line + headers.
    pub max_header_bytes: usize,
    /// Max request body (uploads/forms). Larger bodies get 413.
    pub max_body_bytes: usize,
    /// Maximum PHP response bytes, including CGI output.
    pub max_php_response_bytes: usize,
    /// Aggregate reserved upload bytes (1 MiB units). Large/chunked requests
    /// reserve before reading the body, including while PHP is queued.
    pub max_queued_body_bytes: usize,
    /// Cap admitted PHP requests so a burst cannot queue hundreds of requests.
    pub max_pending_php: usize,
    /// Whole-request deadline for PHP. Expiry gives 504.
    pub php_timeout: Duration,
    /// Concurrent client connections. Extra connections wait in the accept queue.
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_header_bytes: 64 * 1024,
            max_body_bytes: 64 * 1024 * 1024,
            max_php_response_bytes: 64 * 1024 * 1024,
            max_queued_body_bytes: 128 * 1024 * 1024,
            max_pending_php: 32,
            php_timeout: Duration::from_secs(120),
            max_connections: 256,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Listener address. Default loopback; LAN only when the user opts in.
    pub bind: SocketAddr,
    /// Site directory as the HOST (Rust) sees it. Static files are served from here.
    pub document_root: PathBuf,
    /// The same directory as PHP sees it: "/site" inside Android PRoot, the real path on Windows.
    pub php_document_root: String,
    /// Windows path rules from router.php (":", "~", trailing dot/space are blocked).
    pub windows_paths: bool,
    pub limits: Limits,
    /// P2.2: Forwarded başlıklarına (CF-Connecting-IP, X-Forwarded-For...) güven. Varsayılan false:
    /// bu başlıklar PHP'ye geçmeden silinir (taklit edilebilir). true yalnızca Cloudflare tüneli
    /// arkasındaki loopback dinleyici içindir; o zaman da yalnızca TCP eşi loopback ise başlıklar
    /// korunur ve PHP'nin REMOTE_ADDR'ı CF-Connecting-IP'den alınır.
    pub trusted_proxy_headers: bool,
    /// P5.2: doluysa yalnızca bu Host adı (ve IP/localhost adresleri) kabul edilir; diğerleri 421.
    /// `None` = Host denetimi yok (tek site, eski davranış).
    pub allowed_host: Option<String>,
}
