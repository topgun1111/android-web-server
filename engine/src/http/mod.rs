//! Rust HTTP server (helper A). Contract: `serve` runs until `shutdown` resolves, then drains.
//!
//! Statik dosyaları kendisi akıtır, PHP sayfalarını `PhpBackend` üzerinden gönderir.
//! Yol kuralları `crate::routes` içindedir (router.php'nin birebir karşılığı).
use crate::config::ServerConfig;
use crate::php::{PhpBackend, PhpError, PhpRequest, PhpResponse};
use crate::routes::{self, Route};
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Limited};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

#[cfg(test)]
mod tests;

/// İstemci başlıkları bu sürede gelmezse bağlantı kapanır (boşta keep-alive dahil:
/// hyper bu sayacı bir sonraki isteği beklerken de çalıştırır).
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// İstemci yanıtı okumazsa (yazma bu kadar süre hiç ilerlemezse) bağlantı kapanır.
const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// İstek hedefi (yol + sorgu) üst sınırı; aşınca 414.
const MAX_REQUEST_TARGET: usize = 8 * 1024;
/// Loopback olmayan tek bir IP'den aynı anda en çok bağlantı (fazlası hemen kapatılır).
/// Loopback hariç: Cloudflare tüneli tüm ziyaretçileri 127.0.0.1'den getirir.
const MAX_CONNECTIONS_PER_IP: usize = 64;
// Başlık sayısı: hyper varsayılanı 100; aşınca 431 (max_headers çağrısı yığın yerine heap kullanır).
/// Güvenilmeyen ortamda PHP'ye geçirilmeyen, taklit edilebilir vekil başlıkları.
const FORWARDED_HEADERS: [&str; 6] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-real-ip",
    "cf-connecting-ip",
];

/// Testlerde kısaltılabilen zamanlayıcı/sınır ayarları (sözleşmenin parçası değil).
#[derive(Clone, Debug)]
pub(crate) struct Tuning {
    pub header_read_timeout: Duration,
    pub write_stall_timeout: Duration,
    pub max_connections_per_ip: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            header_read_timeout: HEADER_READ_TIMEOUT,
            write_stall_timeout: WRITE_STALL_TIMEOUT,
            max_connections_per_ip: MAX_CONNECTIONS_PER_IP,
        }
    }
}
/// Kapanışta süren isteklerin bitmesi için beklenen en uzun süre.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Statik dosya akışında parça boyutu.
const CHUNK: usize = 64 * 1024;

/// Binds `config.bind` and serves until `shutdown` resolves, then drains.
pub async fn serve(
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    let listener = TcpListener::bind(config.bind).await?;
    serve_listener(listener, config, php, shutdown).await
}

/// Same as [`serve`] on an already-bound listener (`config.bind` is ignored).
/// Use `listener.local_addr()` beforehand to learn the real port (e.g. after binding port 0).
pub async fn serve_listener(
    listener: TcpListener,
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    serve_tuned(listener, config, php, shutdown, Tuning::default()).await
}

pub(crate) async fn serve_tuned(
    listener: TcpListener,
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
    tuning: Tuning,
) -> io::Result<()> {
    let state = Arc::new(State {
        config,
        php,
        tuning,
        per_ip: Mutex::new(HashMap::new()),
    });
    let permits = Arc::new(Semaphore::new(state.config.limits.max_connections.max(1)));
    let (drain_tx, drain_rx) = watch::channel(false);
    let mut connections = JoinSet::new();
    tokio::pin!(shutdown);

    loop {
        // Önce izin al: sınır doluysa yeni bağlantılar çekirdeğin kabul kuyruğunda bekler.
        let permit = tokio::select! {
            _ = &mut shutdown => break,
            permit = permits.clone().acquire_owned() => permit.expect("semaphore never closed"),
        };
        let (stream, remote) = tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(error) => {
                    // EMFILE gibi geçici hatalar: kısa bekle, döngüyü bozma.
                    eprintln!("AWS-ENGINE accept error: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        while connections.try_join_next().is_some() {}
        // Tek IP'nin tüm bağlantıları tüketmesini engelle (izin ve soket burada bırakılır).
        let Some(ip_slot) = IpSlot::take(&state, remote.ip()) else {
            continue;
        };
        let state = state.clone();
        let drain = drain_rx.clone();
        connections.spawn(async move {
            let _permit = permit;
            let _ip_slot = ip_slot;
            serve_connection(state, stream, remote, drain).await;
        });
    }

    // Yeni bağlantı kabul etme; açık olanlara "bitince kapan" de.
    drop(listener);
    let _ = drain_tx.send(true);
    let drained = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
    Ok(())
}

struct State {
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    tuning: Tuning,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
}

/// IP başına açık bağlantı sayacı; düşünce azaltır.
struct IpSlot {
    state: Arc<State>,
    ip: IpAddr,
}

impl IpSlot {
    fn take(state: &Arc<State>, ip: IpAddr) -> Option<Option<Self>> {
        if ip.is_loopback() {
            return Some(None);
        }
        let mut map = state.per_ip.lock().ok()?;
        let count = map.entry(ip).or_insert(0);
        if *count >= state.tuning.max_connections_per_ip.max(1) {
            return None;
        }
        *count += 1;
        Some(Some(Self {
            state: state.clone(),
            ip,
        }))
    }
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        if let Ok(mut map) = self.state.per_ip.lock() {
            if let Some(count) = map.get_mut(&self.ip) {
                *count -= 1;
                if *count == 0 {
                    map.remove(&self.ip);
                }
            }
        }
    }
}

async fn serve_connection(
    state: Arc<State>,
    stream: tokio::net::TcpStream,
    remote: SocketAddr,
    mut drain: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let Ok(local) = stream.local_addr() else {
        return;
    };
    let max_head = state.config.limits.max_header_bytes.max(8192);
    let tuning = state.tuning.clone();
    let service = service_fn(move |request| {
        let state = state.clone();
        async move { Ok::<_, Infallible>(handle(&state, request, remote, local).await) }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(tuning.header_read_timeout)
        .keep_alive(true)
        .max_buf_size(max_head)
        // Başlık bölümü sınırı aşılırsa hyper 431 yanıtı verip bağlantıyı kapatır.
        .max_header_size(max_head)
        .serve_connection(
            TokioIo::new(StallGuard::new(stream, tuning.write_stall_timeout)),
            service,
        );
    tokio::pin!(connection);
    let draining = async move {
        let _ = drain.wait_for(|draining| *draining).await;
    };
    tokio::select! {
        _ = connection.as_mut() => {}
        _ = draining => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

async fn handle(
    state: &State,
    request: Request<Incoming>,
    remote: SocketAddr,
    local: SocketAddr,
) -> Response<ResBody> {
    let started = Instant::now();
    let config = &state.config;
    // TRACE yansıtma saldırıları, CONNECT vekil tüneli: hiçbir zaman desteklenmez.
    if matches!(*request.method(), Method::TRACE | Method::CONNECT) {
        return finish(text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"));
    }
    let target_len = request
        .uri()
        .path_and_query()
        .map_or(0, |pq| pq.as_str().len());
    if target_len > MAX_REQUEST_TARGET {
        return finish(text(StatusCode::URI_TOO_LONG, "URI too long"));
    }
    let path = request.uri().path().to_owned();
    // Yol çözümleme dosya sistemi çağrıları yapar (realpath/stat); Android'in paylaşılan
    // depolamasında (FUSE) yavaş olabilir. Ağ iş parçacığını bloklamaması için ayrı havuzda.
    let mut route = {
        let (path, root, windows) = (
            path.clone(),
            config.document_root.clone(),
            config.windows_paths,
        );
        tokio::task::spawn_blocking(move || routes::resolve(&path, &root, windows))
            .await
            .unwrap_or(Route::NotFound)
    };
    if route == Route::Check {
        // router.php tüm REQUEST_URI'yi karşılaştırır: yalnızca sorgusuz GET.
        if request.method() == Method::GET && request.uri().query().is_none() {
            // Bilinçli seçim: kontrol PHP'ye gitmez. "Dinleyici hazır" anlamına gelir;
            // PHP sağlığı ayrı bir yoklama/denetleyici (P1.3/P2.1) işidir.
            let mut response = text(StatusCode::OK, "PHP hazır");
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return finish(response);
        }
        route = routes::resolve_file(&path, &config.document_root, config.windows_paths);
    }

    let kind = match &route {
        Route::Php { script_name, .. } if script_name == "/portal.php" => "portal",
        Route::Php { .. } => "php",
        Route::Static { .. } => "static",
        // router.php 404 için kayıt yazmaz.
        Route::NotFound | Route::Check => return finish(text(StatusCode::NOT_FOUND, "Not found")),
    };
    let method = match *request.method() {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        _ => "OTHER",
    };
    let id = request_id();
    if method == "POST" {
        eprintln!("[AWS] POST {kind} başladı #{id}");
    }

    let response = match route {
        Route::Php { script_name, .. } => {
            php_response(state, request, script_name, remote, local).await
        }
        Route::Static {
            host_path,
            content_type,
        } => static_response(request.method(), &host_path, content_type).await,
        Route::NotFound | Route::Check => unreachable!("handled above"),
    };
    let ms = started.elapsed().as_millis();
    eprintln!(
        "[AWS] {method} {kind} HTTP {} · {ms} ms #{id}",
        response.status().as_u16()
    );
    finish(response)
}

/// Her yanıtta uygulamaların aradığı başlık + PHP koymadıysa güvenli varsayılanlar.
/// HSTS/CSP bilinçli olarak eklenmez (mevcut siteyi bozabilir).
fn finish(mut response: Response<ResBody>) -> Response<ResBody> {
    let headers = response.headers_mut();
    headers.insert("x-android-web-server", HeaderValue::from_static("1"));
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
    ] {
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

/// PHP'ye gidecek başlıklar ve REMOTE_ADDR. Vekil başlıkları yalnızca güvenilen modda ve
/// TCP eşi loopback (Cloudflare tüneli) iken korunur; aksi halde silinir.
fn php_headers(
    headers: &hyper::HeaderMap,
    remote: SocketAddr,
    trusted_proxy: bool,
) -> (Vec<(String, Vec<u8>)>, SocketAddr) {
    let trusted = trusted_proxy && remote.ip().is_loopback();
    // HeaderMap adları zaten küçük harflidir; aynı adın tekrarları sırasıyla korunur.
    let list = headers
        .iter()
        .filter(|(name, _)| trusted || !FORWARDED_HEADERS.contains(&name.as_str()))
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect();
    let client = trusted
        .then(|| headers.get("cf-connecting-ip"))
        .flatten()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .map_or(remote, |ip| SocketAddr::new(ip, remote.port()));
    (list, client)
}

fn text(status: StatusCode, body: &'static str) -> Response<ResBody> {
    let mut response = Response::new(ResBody::full(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}

async fn static_response(
    method: &Method,
    path: &std::path::Path,
    content_type: &'static str,
) -> Response<ResBody> {
    if method != Method::GET && method != Method::HEAD {
        let mut response = text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }
    let opened = async {
        let file = tokio::fs::File::open(path).await?;
        let meta = file.metadata().await?;
        Ok::<_, io::Error>((file, meta))
    }
    .await;
    let Ok((file, meta)) = opened else {
        // Yönlendirme ile açma arasında silinmiş olabilir.
        return text(StatusCode::NOT_FOUND, "Not found");
    };
    let len = meta.len();
    let body = if method == Method::HEAD {
        ResBody::empty()
    } else {
        ResBody::File(FileBody {
            file,
            remaining: len,
        })
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Some(date) = meta.modified().ok().and_then(http_date) {
        if let Ok(value) = HeaderValue::from_str(&date) {
            headers.insert(header::LAST_MODIFIED, value);
        }
    }
    response
}

async fn php_response(
    state: &State,
    request: Request<Incoming>,
    script_name: String,
    remote: SocketAddr,
    local: SocketAddr,
) -> Response<ResBody> {
    let limits = &state.config.limits;
    let max_body = limits.max_body_bytes;
    // Content-Length sınırı aşıyorsa gövdeyi okumadan reddet.
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|len| len > max_body as u64) {
        return text(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large");
    }

    let (parts, body) = request.into_parts();
    let deadline = tokio::time::Instant::now() + limits.php_timeout;
    let body = match tokio::time::timeout_at(deadline, Limited::new(body, max_body).collect()).await
    {
        Ok(Ok(collected)) => collected.to_bytes(),
        Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
            return text(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large");
        }
        Ok(Err(_)) => return text(StatusCode::BAD_REQUEST, "Bad request"),
        Err(_) => return text(StatusCode::REQUEST_TIMEOUT, "Request timeout"),
    };

    let php_root = &state.config.php_document_root;
    let script_filename = format!("{}{}", php_root.trim_end_matches(['/', '\\']), script_name);
    let request_uri = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    let (headers, remote) = php_headers(&parts.headers, remote, state.config.trusted_proxy_headers);
    let php_request = PhpRequest {
        method: parts.method.as_str().to_owned(),
        request_uri,
        query: parts.uri.query().unwrap_or("").to_owned(),
        script_name,
        script_filename,
        document_root: php_root.clone(),
        headers,
        remote,
        local,
        body,
    };

    match tokio::time::timeout_at(deadline, state.php.handle(php_request)).await {
        Ok(Ok(response)) => map_php(response),
        Ok(Err(PhpError::Timeout)) | Err(_) => text(StatusCode::GATEWAY_TIMEOUT, "Gateway timeout"),
        Ok(Err(error)) => {
            // Ayrıntı yalnızca sunucu kaydına; istemciye genel metin.
            eprintln!("AWS-ENGINE {error}");
            text(StatusCode::BAD_GATEWAY, "Bad gateway")
        }
    }
}

/// Bağlantıya özgü başlıklar PHP'den geçirilmez. Content-Length'i hyper gövdeden hesaplar.
fn is_dropped_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "content-length"
            | "status"
    )
}

fn map_php(php: PhpResponse) -> Response<ResBody> {
    let status = match StatusCode::from_u16(php.status) {
        Ok(status) if !status.is_informational() => status,
        _ => return text(StatusCode::BAD_GATEWAY, "Bad gateway"),
    };
    let mut response = Response::new(ResBody::full(php.body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    for (name, value) in php.headers {
        let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(&value),
        ) else {
            continue;
        };
        if !is_dropped_header(&name) {
            headers.append(name, value);
        }
    }
    if !headers.contains_key(header::CONTENT_TYPE) {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=UTF-8"),
        );
    }
    response
}

/// 8 hex karakterlik istek kimliği (rand crate olmadan).
fn request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    format!("{:08x}", hasher.finish() as u32)
}

/// IMF-fixdate, ör. "Sun, 06 Nov 1994 08:49:37 GMT".
fn http_date(time: SystemTime) -> Option<String> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    Some(format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[(days % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    ))
}

/// Yazma `limit` boyunca hiç ilerlemezse (istemci okumuyor) G/Ç hatası verir; hyper bağlantıyı kapatır.
/// Okuma tarafı hyper'ın başlık zaman aşımı ve PHP süresiyle sınırlıdır.
struct StallGuard<S> {
    inner: S,
    limit: Duration,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<S> StallGuard<S> {
    fn new(inner: S, limit: Duration) -> Self {
        Self {
            inner,
            limit,
            stalled: None,
        }
    }

    /// Yazma Pending ise sayacı başlat/yokla; ilerleme olunca sıfırla.
    fn check<T>(&mut self, cx: &mut Context<'_>, poll: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if poll.is_ready() {
            self.stalled = None;
            return poll;
        }
        let limit = self.limit;
        let sleep = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        if sleep.as_mut().poll(cx).is_ready() {
            self.stalled = None;
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "client stopped reading",
            )));
        }
        Poll::Pending
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for StallGuard<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for StallGuard<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_write(cx, buf);
        this.check(cx, poll)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_write_vectored(cx, bufs);
        this.check(cx, poll)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_flush(cx);
        this.check(cx, poll)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_shutdown(cx);
        this.check(cx, poll)
    }
}

/// Response body: buffered bytes or a streamed file.
pub enum ResBody {
    Bytes(Option<Bytes>),
    File(FileBody),
}

impl ResBody {
    fn full(bytes: Bytes) -> Self {
        Self::Bytes((!bytes.is_empty()).then_some(bytes))
    }
    fn empty() -> Self {
        Self::Bytes(None)
    }
}

/// Dosyayı parça parça okur; tamamı belleğe alınmaz.
pub struct FileBody {
    file: tokio::fs::File,
    remaining: u64,
}

impl Body for ResBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        match self.get_mut() {
            Self::Bytes(bytes) => Poll::Ready(bytes.take().map(|b| Ok(Frame::data(b)))),
            Self::File(body) => {
                if body.remaining == 0 {
                    return Poll::Ready(None);
                }
                let want = body.remaining.min(CHUNK as u64) as usize;
                let mut buf = BytesMut::zeroed(want);
                let mut read = ReadBuf::new(&mut buf);
                match Pin::new(&mut body.file).poll_read(cx, &mut read) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Err(error)) => Poll::Ready(Some(Err(error))),
                    Poll::Ready(Ok(())) => {
                        let n = read.filled().len();
                        if n == 0 {
                            // Dosya akış sırasında küçüldü: bağlantı kesilir.
                            body.remaining = 0;
                            return Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())));
                        }
                        body.remaining -= n as u64;
                        buf.truncate(n);
                        Poll::Ready(Some(Ok(Frame::data(buf.freeze()))))
                    }
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Bytes(bytes) => bytes.is_none(),
            Self::File(body) => body.remaining == 0,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Bytes(bytes) => {
                SizeHint::with_exact(bytes.as_ref().map_or(0, |b| b.len() as u64))
            }
            Self::File(body) => SizeHint::with_exact(body.remaining),
        }
    }
}
