//! Rust HTTP server (helper A). Contract: `serve` runs until `shutdown` resolves, then drains.
//!
//! Statik dosyaları kendisi akıtır, PHP sayfalarını `PhpBackend` üzerinden gönderir.
//! Yol kuralları `crate::routes` içindedir (router.php'nin birebir karşılığı).
use crate::config::ServerConfig;
use crate::logging::{AccessRecord, LogSink};
use crate::php::{PhpBackend, PhpBody, PhpError, PhpRequest, PhpStreamResponse};
use crate::release::{self, Resolved};
use crate::routes::{self, Route};
use crate::telemetry::{ActiveGuard, Kind, Telemetry};
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Limited};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::{HashMap, VecDeque};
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

mod compression;
mod static_files;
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
    pub telemetry: Arc<Telemetry>,
    /// P3.2: kişisel veri içermeyen istek logu (yoksa yazılmaz).
    pub access_log: Option<Arc<LogSink>>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            header_read_timeout: HEADER_READ_TIMEOUT,
            write_stall_timeout: WRITE_STALL_TIMEOUT,
            max_connections_per_ip: MAX_CONNECTIONS_PER_IP,
            telemetry: Telemetry::new(),
            access_log: None,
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

/// [`serve_listener`] plus a caller-owned [`Telemetry`] (P3.1): read `telemetry.snapshot()` anytime.
pub async fn serve_listener_with_telemetry(
    listener: TcpListener,
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
    telemetry: Arc<Telemetry>,
) -> io::Result<()> {
    let tuning = Tuning {
        telemetry,
        ..Tuning::default()
    };
    serve_tuned(listener, config, php, shutdown, tuning).await
}

/// P3: sayaçlar + isteğe bağlı log dosyası.
pub struct Observability {
    pub telemetry: Arc<Telemetry>,
    pub access_log: Option<Arc<LogSink>>,
}

/// [`serve_listener`] plus telemetry and (optionally) the rotating access log.
pub async fn serve_listener_observed(
    listener: TcpListener,
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
    observability: Observability,
) -> io::Result<()> {
    let tuning = Tuning {
        telemetry: observability.telemetry,
        access_log: observability.access_log,
        ..Tuning::default()
    };
    serve_tuned(listener, config, php, shutdown, tuning).await
}

pub(crate) async fn serve_tuned(
    listener: TcpListener,
    config: ServerConfig,
    php: Arc<dyn PhpBackend>,
    shutdown: impl Future<Output = ()> + Send,
    tuning: Tuning,
) -> io::Result<()> {
    let root = routes::canonical_root(&config.document_root)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "site directory unavailable"))?;
    let state = Arc::new(State {
        php_admission: Arc::new(Semaphore::new(config.limits.max_pending_php.max(1))),
        upload_budget: Arc::new(Semaphore::new(upload_units(
            config.limits.max_queued_body_bytes,
        ))),
        root,
        config,
        php,
        tuning,
        per_ip: Mutex::new(HashMap::new()),
        bots: crate::bots::Bots::default(),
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
    bots: crate::bots::Bots,
    root: std::path::PathBuf,
    php_admission: Arc<Semaphore>,
    upload_budget: Arc<Semaphore>,
}

const UPLOAD_UNIT: usize = 1024 * 1024;
fn upload_units(bytes: usize) -> usize {
    bytes.div_ceil(UPLOAD_UNIT).max(1).min(u32::MAX as usize)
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

/// İsteği işler; Google botu olduğunu söyleyenleri sonuçla birlikte uygulamaya bildirir.
async fn handle(
    state: &State,
    request: Request<Incoming>,
    remote: SocketAddr,
    local: SocketAddr,
) -> Response<ResBody> {
    let bot = state.bots.claim(
        request.headers(),
        request.uri().path(),
        remote,
        Instant::now(),
    );
    let response = respond(state, request, remote, local).await;
    if let Some((visit, path)) = bot {
        eprintln!("{visit} {} {path}", response.status().as_u16());
    }
    response
}

async fn respond(
    state: &State,
    request: Request<Incoming>,
    remote: SocketAddr,
    local: SocketAddr,
) -> Response<ResBody> {
    let started = Instant::now();
    let active = state.tuning.telemetry.begin();
    let config = &state.config;
    let method = method_label(request.method());
    // TRACE yansıtma saldırıları, CONNECT vekil tüneli: hiçbir zaman desteklenmez.
    if matches!(*request.method(), Method::TRACE | Method::CONNECT) {
        return record_other(
            state,
            started,
            method,
            finish(text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed")),
        );
    }
    // P5.2: Host'a bağlı sitede başka bir Host adıyla gelen istek (yanlış yönlendirme) reddedilir.
    if let Some(allowed) = &config.allowed_host {
        let host = request
            .headers()
            .get(header::HOST)
            .and_then(|value| value.to_str().ok());
        if !crate::sites::host_allowed(allowed, host) {
            return record_other(
                state,
                started,
                method,
                finish(text(StatusCode::MISDIRECTED_REQUEST, "Wrong host")),
            );
        }
    }
    let target_len = request
        .uri()
        .path_and_query()
        .map_or(0, |pq| pq.as_str().len());
    if target_len > MAX_REQUEST_TARGET {
        return record_other(
            state,
            started,
            method,
            finish(text(StatusCode::URI_TOO_LONG, "URI too long")),
        );
    }
    let path = request.uri().path().to_owned();
    // Yol çözümleme dosya sistemi çağrıları yapar (realpath/stat); Android'in paylaşılan
    // depolamasında (FUSE) yavaş olabilir. Ağ iş parçacığını bloklamaması için ayrı havuzda.
    let reading = matches!(*request.method(), Method::GET | Method::HEAD);
    let resolved = if path == routes::CHECK_PATH {
        Route::Check.into()
    } else {
        let (path, root, windows) = (path.clone(), state.root.clone(), config.windows_paths);
        tokio::task::spawn_blocking(move || release::resolve(&path, &root, windows, reading))
            .await
            .unwrap_or_else(|_| Route::NotFound.into())
    };
    let Resolved {
        mut route,
        public_script,
        redirect,
        sharing,
    } = resolved;
    if let Some(short) = redirect {
        return record_other(state, started, method, finish(moved(&request, short)));
    }
    if route == Route::Check {
        // router.php tüm REQUEST_URI'yi karşılaştırır: yalnızca sorgusuz GET.
        if request.method() == Method::GET && request.uri().query().is_none() {
            // Bilinçli seçim: kontrol PHP'ye gitmez. "Dinleyici hazır" anlamına gelir;
            // PHP sağlığı ayrı bir yoklama/denetleyici (P1.3/P2.1) işidir.
            let mut response = text(StatusCode::OK, "PHP hazır");
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return record_other(state, started, method, finish(response));
        }
        let root = state.root.clone();
        let windows = config.windows_paths;
        route = tokio::task::spawn_blocking(move || routes::resolve_file(&path, &root, windows))
            .await
            .unwrap_or(Route::NotFound);
    }

    if route == Route::DirectoryRedirect {
        // Preserve the original encoded path and query (never build from decoded
        // user input or Host). Replace an encoded terminal slash with a literal
        // slash so the redirected path does not decode to a forbidden double slash.
        let raw = request.uri().path();
        let base = raw
            .get(raw.len().saturating_sub(3)..)
            .filter(|tail| tail.eq_ignore_ascii_case("%2f"))
            .map_or(raw, |_| &raw[..raw.len() - 3]);
        let mut location = format!("{base}/");
        if let Some(query) = request.uri().query() {
            location.push('?');
            location.push_str(query);
        }
        let Ok(location) = HeaderValue::from_str(&location) else {
            return record_other(
                state,
                started,
                method,
                finish(text(StatusCode::BAD_REQUEST, "Invalid directory URL")),
            );
        };
        let mut response = Response::new(ResBody::empty());
        *response.status_mut() = StatusCode::PERMANENT_REDIRECT;
        response.headers_mut().insert(header::LOCATION, location);
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return record_other(state, started, method, finish(response));
    }

    let kind = match &route {
        Route::Php { script_name, .. } if script_name == "/portal.php" => "portal",
        Route::Php { .. } => "php",
        Route::Static { .. } => "static",
        // router.php 404 için kayıt yazmaz.
        Route::NotFound | Route::Check | Route::DirectoryRedirect => {
            return record_other(
                state,
                started,
                method,
                finish(text(StatusCode::NOT_FOUND, "Not found")),
            )
        }
    };
    let id = request_id();
    if method == "POST" {
        eprintln!("[AWS] POST {kind} başladı #{id}");
    }

    let route_ms = started.elapsed().as_millis();
    let response = match route {
        Route::Php { script_name, .. } => {
            php_response(state, request, script_name, public_script, remote, local).await
        }
        Route::Static {
            host_path,
            content_type,
        } => static_files::static_response(&request, &host_path, content_type, sharing).await,
        Route::NotFound | Route::Check | Route::DirectoryRedirect => unreachable!("handled above"),
    };
    let ms = started.elapsed().as_millis();
    eprintln!(
        "[AWS] {method} {kind} HTTP {} · {ms} ms #{id}",
        response.status().as_u16()
    );
    let mut response = finish(response);
    let status = response.status().as_u16();
    let body = std::mem::replace(response.body_mut(), ResBody::empty());
    let complete = body.is_end_stream() || method == "HEAD";
    *response.body_mut() = ResBody::Measured(
        Box::new(body),
        BodyMeasurement {
            started,
            route_ms,
            head_ms: ms,
            bytes: 0,
            kind,
            id,
            status,
            complete,
            telemetry: state.tuning.telemetry.clone(),
            access_log: state.tuning.access_log.clone(),
            method,
            _active: active,
        },
    );
    response
}

/// Eski uzun oyun adresinden kalıcı kısa adrese (sorgu korunur).
fn moved(request: &Request<Incoming>, mut location: String) -> Response<ResBody> {
    if let Some(query) = request.uri().query() {
        // `index.php?sinif=2` ana adreste `/?sinif=2` olur; ikisi de aynı sayfadır.
        location.push('?');
        location.push_str(query);
    }
    let Ok(location) = HeaderValue::from_str(&location) else {
        return text(StatusCode::NOT_FOUND, "Not found");
    };
    let mut response = Response::new(ResBody::empty());
    *response.status_mut() = StatusCode::MOVED_PERMANENTLY;
    response.headers_mut().insert(header::LOCATION, location);
    // Eski bir uygulama sürümüne dönülürse tarayıcıda takılı kalmasın.
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// İçerik sunmayan erken yanıtlar (reddedilen yöntem, 404, kontrol ucu) telemetriye `Other` olarak girer.
fn record_other(
    state: &State,
    started: Instant,
    method: &'static str,
    response: Response<ResBody>,
) -> Response<ResBody> {
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let status = response.status().as_u16();
    state
        .tuning
        .telemetry
        .finish(Kind::Other, status, 0, ms, true);
    if let Some(log) = &state.tuning.access_log {
        log.access(&AccessRecord {
            id: "-",
            method,
            kind: "other",
            status,
            body_bytes: 0,
            ms,
            complete: true,
        });
    }
    response
}

/// Günlüğe yazılacak güvenli yöntem etiketi (bilinmeyen yöntemler `OTHER`).
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        _ => "OTHER",
    }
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

async fn php_response(
    state: &State,
    request: Request<Incoming>,
    script_name: String,
    public_script: Option<String>,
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

    let Ok(admission) = state.php_admission.clone().try_acquire_owned() else {
        return busy_response();
    };
    // Reserve maximum for chunked/unknown requests; GET with a proven empty
    // body uses only one unit. Never reserve based only on a forged header.
    let expected = request
        .body()
        .size_hint()
        .exact()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(max_body);
    let Ok(budget) = state
        .upload_budget
        .clone()
        .try_acquire_many_owned(upload_units(expected.min(max_body)) as u32)
    else {
        return busy_response();
    };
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
        script_name: public_script.unwrap_or(script_name),
        script_filename,
        document_root: php_root.clone(),
        headers,
        remote,
        local,
        body,
    };

    match tokio::time::timeout_at(deadline, state.php.handle_stream(php_request)).await {
        Ok(Ok(mut response)) => {
            response.body.retain(admission);
            response.body.retain(budget);
            let response = map_php(response);
            maybe_compress_public_php(
                &parts.method,
                parts.uri.path(),
                parts.uri.query().is_some(),
                &parts.headers,
                response,
            )
            .await
        }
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

fn busy_response() -> Response<ResBody> {
    let mut response = text(StatusCode::SERVICE_UNAVAILABLE, "Server busy");
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn map_php(php: PhpStreamResponse) -> Response<ResBody> {
    let status = match StatusCode::from_u16(php.status) {
        Ok(status) if !status.is_informational() => status,
        _ => return text(StatusCode::BAD_GATEWAY, "Bad gateway"),
    };
    let mut response = Response::new(ResBody::Php(php.body));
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
    if let Some(length) = php.head_content_length {
        if status != StatusCode::NO_CONTENT && status != StatusCode::NOT_MODIFIED {
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        }
    }
    if !headers.contains_key(header::CONTENT_TYPE) {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=UTF-8"),
        );
    }
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

/// PHP'nin kendi yanıtında koyabileceği, "bu sayfa token/yansıtılan girdi içermiyor, sıkıştır"
/// işareti. İstemciye ASLA iletilmez (her durumda silinir). Değer tam olarak `ok` olmalı.
const COMPRESS_OPT_IN_HEADER: &str = "x-compress";

/// Otomatik sıkıştırma iki yoldan biriyle olur:
/// 1) Açıkça public, anonim, sorgusuz içerik (eski kural, değişmedi).
/// 2) PHP betiği kendisi `X-Compress: ok` gönderdiyse (özel/oturumlu sayfalar dahil). Betik
///    yazarı sayfada CSRF/oturum sırrı ile istemci kontrollü yansıyan girdiyi bir arada
///    bulundurmadığını üstlenir (BREACH). Hassas yollar, no-transform ve Range yine hariçtir.
async fn maybe_compress_public_php(
    method: &Method,
    path: &str,
    has_query: bool,
    request_headers: &hyper::HeaderMap,
    mut response: Response<ResBody>,
) -> Response<ResBody> {
    let opt_in = response
        .headers_mut()
        .remove(COMPRESS_OPT_IN_HEADER)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"ok"));
    let h = response.headers();
    // Multiple Cache-Control fields are legal. Reject malformed values and
    // honor a restrictive directive even if another field advertises public.
    let Some(cache_fields) = h
        .get_all(header::CACHE_CONTROL)
        .iter()
        .map(|value| value.to_str().ok())
        .collect::<Option<Vec<_>>>()
    else {
        return response;
    };
    let directives: Vec<_> = cache_fields
        .iter()
        .flat_map(|field| field.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    let content_type = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let media = content_type.split(';').next().unwrap_or("").trim();
    let has_directive = |name: &str| {
        directives
            .iter()
            .any(|v| v.split('=').next().unwrap_or("").trim() == name)
    };
    let common = method == Method::GET
        && !path.contains("/hmwrk/")
        && !matches!(path, "/portal.php" | "/homework.php" | "/auth.php")
        && !path.contains('%')
        && response.status() == StatusCode::OK
        && !has_directive("no-transform")
        && !request_headers.contains_key(header::RANGE)
        && ![header::CONTENT_ENCODING, header::CONTENT_RANGE]
            .iter()
            .any(|key| h.contains_key(key))
        && matches!(
            media,
            "text/html"
                | "text/plain"
                | "text/css"
                | "text/javascript"
                | "application/json"
                | "image/svg+xml"
        );
    let public_ok = common
        && !has_query
        && directives.iter().any(|v| v == "public")
        && !(has_directive("private") || has_directive("no-store") || has_directive("no-cache"))
        && ![header::COOKIE, header::AUTHORIZATION]
            .iter()
            .any(|key| request_headers.contains_key(key))
        && !request_headers
            .keys()
            .any(|name| name.as_str().starts_with("cf-access-"))
        && !h.contains_key(header::SET_COOKIE)
        && !h.contains_key(header::VARY);
    let eligible = public_ok || (opt_in && common);
    if !eligible {
        return response;
    }
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if !matches!(
        compression::preferences(request_headers).select(true),
        Some(compression::Encoding::Gzip | compression::Encoding::Brotli)
    ) {
        return response;
    }
    let mut body = std::mem::replace(response.body_mut(), ResBody::empty());
    let mut prefix = VecDeque::new();
    let mut size = 0;
    // At most 128 KiB + a single FastCGI frame. Large responses continue
    // streaming without buffering everything or changing the representation.
    while size <= compression::MAX_COMPRESS_BYTES as usize {
        match body.frame().await {
            Some(Ok(frame)) => {
                if let Ok(bytes) = frame.into_data() {
                    size += bytes.len();
                    prefix.push_back(bytes);
                }
            }
            Some(Err(_)) => return text(StatusCode::BAD_GATEWAY, "Bad gateway"),
            None => {
                let mut plain = BytesMut::with_capacity(size);
                for chunk in prefix {
                    plain.extend_from_slice(&chunk);
                }
                let plain = plain.freeze();
                if let Some((encoding, encoded)) =
                    compression::compress_public_bytes(request_headers, &plain, &content_type).await
                {
                    response.headers_mut().insert(
                        header::CONTENT_ENCODING,
                        HeaderValue::from_static(encoding.name()),
                    );
                    response.headers_mut().remove(header::ETAG);
                    response.headers_mut().remove("content-md5");
                    response.headers_mut().remove("digest");
                    response.headers_mut().remove("content-digest");
                    *response.body_mut() = ResBody::full(encoded);
                } else {
                    *response.body_mut() = ResBody::full(plain);
                }
                return response;
            }
        }
    }
    *response.body_mut() = ResBody::Prefix(prefix, Box::new(body));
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
    Php(PhpBody),
    Measured(Box<ResBody>, BodyMeasurement),
    Prefix(VecDeque<Bytes>, Box<ResBody>),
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
            Self::Php(body) => match body.poll_chunk(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(chunk) => {
                    Poll::Ready(chunk.map(|r| r.map(Frame::data).map_err(io::Error::other)))
                }
            },
            Self::Measured(inner, meter) => {
                let result = Pin::new(inner.as_mut()).poll_frame(cx);
                match &result {
                    Poll::Ready(Some(Ok(frame))) => {
                        meter.bytes += frame.data_ref().map_or(0, |b| b.len() as u64);
                        meter.complete = inner.is_end_stream();
                    }
                    Poll::Ready(None) => meter.complete = true,
                    _ => {}
                }
                result
            }
            Self::Prefix(prefix, inner) => match prefix.pop_front() {
                Some(chunk) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
                None => Pin::new(inner.as_mut()).poll_frame(cx),
            },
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
            Self::Php(body) => body.is_end_stream(),
            Self::Measured(inner, _) => inner.is_end_stream(),
            Self::Prefix(prefix, inner) => prefix.is_empty() && inner.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Bytes(bytes) => {
                SizeHint::with_exact(bytes.as_ref().map_or(0, |b| b.len() as u64))
            }
            Self::File(body) => SizeHint::with_exact(body.remaining),
            Self::Php(body) => body.size_hint(),
            Self::Measured(inner, _) => inner.size_hint(),
            Self::Prefix(_, _) => SizeHint::default(),
        }
    }
}

/// Counts body bytes handed to Hyper, not confirmed TCP/visitor delivery.
pub struct BodyMeasurement {
    started: Instant,
    route_ms: u128,
    head_ms: u128,
    bytes: u64,
    kind: &'static str,
    id: String,
    status: u16,
    complete: bool,
    telemetry: Arc<Telemetry>,
    access_log: Option<Arc<LogSink>>,
    method: &'static str,
    /// Gövde bitene/bırakılana kadar aktif istek sayısını tutar.
    _active: ActiveGuard,
}

impl Drop for BodyMeasurement {
    fn drop(&mut self) {
        let kind = match self.kind {
            "static" => Kind::Static,
            "portal" => Kind::Portal,
            "php" => Kind::Php,
            _ => Kind::Other,
        };
        let total_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.telemetry
            .finish(kind, self.status, self.bytes, total_ms, self.complete);
        if let Some(log) = &self.access_log {
            log.access(&AccessRecord {
                id: &self.id,
                method: self.method,
                kind: self.kind,
                status: self.status,
                body_bytes: self.bytes,
                ms: total_ms,
                complete: self.complete,
            });
        }
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        if self.kind != "static" || count.is_multiple_of(16) || self.status >= 500 {
            eprintln!(
                "AWS_PERF {} {} route={}ms head={}ms body={}B total={}ms end={} #{}",
                self.kind,
                self.status,
                self.route_ms,
                self.head_ms,
                self.bytes,
                self.started.elapsed().as_millis(),
                self.complete,
                self.id
            );
        }
    }
}
