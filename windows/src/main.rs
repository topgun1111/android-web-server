//! Windows çalıştırıcısı. Komut satırı değişmedi (Program.cs ve start-server.cmd aynen çalışır):
//!   web-server-windows <php.exe> <site klasörü> <router.php> <port> [--lan] [--legacy]
//!
//! Varsayılan: Rust motoru dinler, statik dosyaları kendisi verir, PHP sayfalarını FastCGI ile
//! loopback'teki php-cgi.exe işçilerine gönderir. `--legacy` veya RWS_LEGACY_PHP=1 eski
//! `php -S` yolunu değiştirmeden çalıştırır (yedek).
mod job;

use std::env;
use std::ffi::OsString;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tokio::sync::Semaphore;
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http::serve_listener;
use web_server_engine::php::process::{free_loopback_port, php_cgi_command};
use web_server_engine::php::{
    FastCgiPool, PhpBackend, PhpError, PhpFuture, PhpRequest, PhpWorkers,
};
use web_server_engine::{native_php, Server};

const USAGE: &str =
    "usage: web-server-windows <php.exe> <site directory> <router.php> <port> [--lan] [--legacy]";
/// Varsayılan php-cgi.exe işçi sayısı (RWS_PHP_WORKERS ile 1..=16 arası değiştirilebilir).
const DEFAULT_WORKERS: usize = 4;
/// Her işçinin hazır olması için en uzun bekleme (Program.cs 12 sn bekler).
const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Durdururken açık isteklere verilen süre. Program.cs 8 sn bekler; bu yüzden motorun
/// 10 sn'lik boşaltma süresinden kısa tutulur.
const STOP_GRACE: Duration = Duration::from_secs(5);

struct Options {
    php: PathBuf,
    site: PathBuf,
    router: PathBuf,
    port: u16,
    bind: Ipv4Addr,
    legacy: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = parse(env::args_os().skip(1).collect())?;
    // Alt süreçlerden önce: çalıştırıcı nasıl biterse bitsin PHP işçileri de kapanır.
    if let Err(error) = job::kill_children_with_runner() {
        eprintln!("Warning: PHP process cleanup job unavailable: {error}");
    }
    if options.legacy {
        run_legacy(&options)
    } else {
        run_engine(&options)
    }
}

fn parse(args: Vec<OsString>) -> Result<Options, Box<dyn std::error::Error>> {
    let [php, site, router, port, flags @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let (mut lan, mut legacy) = (false, false);
    for flag in flags {
        match flag.to_str() {
            Some("--lan") if !lan => lan = true,
            Some("--legacy") if !legacy => legacy = true,
            _ => return Err(USAGE.into()),
        }
    }
    legacy |= env::var_os("RWS_LEGACY_PHP").is_some_and(|value| value == "1");
    Ok(Options {
        php: php.into(),
        site: site.into(),
        router: router.into(),
        port: port.to_str().ok_or("expected a numeric port")?.parse()?,
        bind: if lan {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        },
        legacy,
    })
}

/// Eski yol: `php -S` (önceki sürümün birebir aynısı).
fn run_legacy(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let (mut command, address) = native_php(
        &options.php,
        &options.site,
        options.port,
        &options.router,
        options.bind,
    )?;
    let mut server = Server::start(&mut command)?;

    eprintln!("PHP address: http://{address}/ . Press Enter to stop.");
    let receive = stdin_stop();
    loop {
        if let Some(status) = server.poll_exit()? {
            return Err(format!("PHP exited: {status}").into());
        }
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => {
                result?;
                server.stop()?;
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("input closed unexpectedly".into()),
        }
    }
}

/// Enter veya stdin'in kapanması (Program.cs StandardInput.Close) = düzenli durdurma.
fn stdin_stop() -> mpsc::Receiver<io::Result<usize>> {
    let (stop, receive) = mpsc::channel();
    thread::spawn(move || {
        let result = io::stdin().read_line(&mut String::new());
        let _ = stop.send(result);
    });
    receive
}

fn run_engine(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    if options.port == 0 {
        return Err("port must be nonzero".into());
    }
    // canonicalize değil: PHP Windows'ta \\?\ ile başlayan yolları açamaz.
    let php = std::path::absolute(&options.php)?;
    let site = std::path::absolute(&options.site)?;
    let router = std::path::absolute(&options.router)?;
    if !php.is_file() || !site.is_dir() || !router.is_file() {
        return Err("expected a PHP executable, a site directory, and a router file".into());
    }
    // router.php sözleşme gereği hâlâ istenir; yönlendirme kuralları artık motorda (routes.rs).
    let php_cgi = php.with_file_name(format!("php-cgi{}", env::consts::EXE_SUFFIX));
    if !php_cgi.is_file() {
        return Err(format!("php-cgi not found next to PHP: {}", php_cgi.display()).into());
    }
    let php_root = site
        .to_str()
        .ok_or("site directory path must be valid Unicode")?
        .to_owned();
    let workers = worker_count()?;
    let address = SocketAddrV4::new(options.bind, options.port);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        // Önce bağlantı noktasını al: doluysa işçi başlatmadan hemen hata ver.
        let listener = tokio::net::TcpListener::bind(address).await?;
        let mut processes = start_workers(&php_cgi, &site, workers).await?;
        let limits = Limits::default();
        let backend = Arc::new(WorkerBackend::new(
            processes.iter().map(|w| w.endpoint().clone()).collect(),
            &limits,
        ));
        let config = ServerConfig {
            bind: address.into(),
            document_root: site.clone(),
            php_document_root: php_root,
            windows_paths: true,
            limits,
            trusted_proxy_headers: false,
        };
        let (shutdown, shutdown_signal) = tokio::sync::oneshot::channel::<()>();
        let mut server = tokio::spawn(serve_listener(listener, config, backend, async {
            let _ = shutdown_signal.await;
        }));

        eprintln!("PHP address: http://{address}/ . Press Enter to stop.");
        let receive = stdin_stop();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let outcome: Result<(), Box<dyn std::error::Error>> = loop {
            tokio::select! {
                result = &mut server => break Err(match result {
                    Ok(Ok(())) => "HTTP server stopped unexpectedly".into(),
                    Ok(Err(error)) => format!("HTTP server failed: {error}").into(),
                    Err(error) => format!("HTTP server failed: {error}").into(),
                }),
                _ = tick.tick() => {}
            }
            if let Some(worker) = processes
                .iter_mut()
                .find_map(|w| (!w.is_alive()).then_some(w))
            {
                let status = worker.stop().ok().flatten();
                let status = status.map_or("unknown".to_owned(), |s| s.to_string());
                break Err(format!("PHP worker exited: {status}").into());
            }
            match receive.try_recv() {
                Ok(Ok(_)) => break Ok(()),
                Ok(Err(error)) => break Err(error.into()),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err("input closed unexpectedly".into())
                }
            }
        };

        // Yeni bağlantı alma, açık istekleri kısa süre bitir, sonra işçileri kapat.
        let _ = shutdown.send(());
        if !server.is_finished() && tokio::time::timeout(STOP_GRACE, &mut server).await.is_err() {
            server.abort();
            let _ = server.await;
        }
        for worker in &mut processes {
            let _ = worker.stop();
        }
        outcome
    })
}

fn worker_count() -> Result<usize, Box<dyn std::error::Error>> {
    match env::var("RWS_PHP_WORKERS") {
        Err(_) => Ok(DEFAULT_WORKERS),
        Ok(value) => match value.trim().parse::<usize>() {
            Ok(n @ 1..=16) => Ok(n),
            _ => Err("RWS_PHP_WORKERS must be a number from 1 to 16".into()),
        },
    }
}

/// Her işçi ayrı bir php-cgi.exe süreci ve kendi loopback bağlantı noktası.
/// Windows'ta php-cgi kendi alt süreçlerini güvenilir biçimde yönetmez; bu yüzden
/// PHP_FCGI_CHILDREN kullanılmaz ve süreç kendini hiç yeniden başlatmaz (MAX_REQUESTS=0).
async fn start_workers(
    php_cgi: &Path,
    site: &Path,
    count: usize,
) -> Result<Vec<PhpWorkers>, Box<dyn std::error::Error>> {
    let mut used = Vec::new();
    let mut starting = tokio::task::JoinSet::new();
    for _ in 0..count {
        let port = loop {
            let port = free_loopback_port()?;
            if !used.contains(&port) {
                used.push(port);
                break port;
            }
        };
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut command = php_cgi_command(php_cgi, address, 1)?;
        command
            // Tek süreç: alt süreç açma. Tek süreçli php-cgi MAX_REQUESTS'e ulaşınca ÇIKAR;
            // onu yeniden başlatacak ana süreç olmadığından sınır kapatılır (0 = sınırsız).
            .env_remove("PHP_FCGI_CHILDREN")
            .env("PHP_FCGI_MAX_REQUESTS", "0")
            .current_dir(site);
        php_settings(&mut command, php_cgi);
        starting.spawn(PhpWorkers::spawn(
            command,
            FastCgiEndpoint::Tcp(address),
            WORKER_READY_TIMEOUT,
        ));
    }
    let mut workers = Vec::with_capacity(count);
    while let Some(result) = starting.join_next().await {
        // Hata olursa başlamış olanlar `workers` düşürülünce (Drop) durdurulur.
        workers.push(result??);
    }
    Ok(workers)
}

/// native_php ile aynı ayarlar: paketteki ini ve eklenti klasörü.
fn php_settings(command: &mut std::process::Command, php_cgi: &Path) {
    if let Some(directory) = php_cgi.parent() {
        let config = directory.join("rust-web-server.ini");
        if config.is_file() {
            let mut extension_dir = OsString::from("extension_dir=");
            extension_dir.push(directory.join("ext"));
            command.arg("-c").arg(config).arg("-d").arg(extension_dir);
        }
    }
}

/// İşçiler arasında dağıtım: boşta olan bir php-cgi'ye gönder, hepsi meşgulse sırada bekle.
/// Bir işçide yavaş bir sayfa, diğer işçilere giden istekleri bekletmez.
struct WorkerBackend {
    pools: Vec<FastCgiPool>,
    idle: Mutex<Vec<usize>>,
    permits: Semaphore,
    timeout: Duration,
    next: AtomicUsize,
}

impl WorkerBackend {
    fn new(endpoints: Vec<FastCgiEndpoint>, limits: &Limits) -> Self {
        let pools: Vec<_> = endpoints
            .into_iter()
            .map(|endpoint| {
                // Tek süreçli php-cgi aynı anda tek isteğe bakar.
                FastCgiPool::new(
                    endpoint,
                    1,
                    limits.php_timeout,
                    limits.max_php_response_bytes,
                )
            })
            .collect();
        Self {
            idle: Mutex::new((0..pools.len()).collect()),
            permits: Semaphore::new(pools.len()),
            pools,
            timeout: limits.php_timeout,
            next: AtomicUsize::new(0),
        }
    }
}

/// İşçiyi istek bitince (iptal/zaman aşımı dahil) boşta listesine geri koyar.
struct Lease<'a> {
    idle: &'a Mutex<Vec<usize>>,
    index: usize,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Ok(mut idle) = self.idle.lock() {
            idle.push(self.index);
        }
    }
}

impl PhpBackend for WorkerBackend {
    fn handle(&self, request: PhpRequest) -> PhpFuture<'_> {
        Box::pin(async move {
            let work = async {
                let _permit = self
                    .permits
                    .acquire()
                    .await
                    .map_err(|_| PhpError::Unavailable("pool closed".into()))?;
                // İzin alındıysa en az bir işçi boştadır. Sıra ile seç ki yük dağılsın.
                let index = {
                    let mut idle = self
                        .idle
                        .lock()
                        .map_err(|_| PhpError::Unavailable("worker list poisoned".into()))?;
                    if idle.is_empty() {
                        return Err(PhpError::Unavailable("no idle worker".into()));
                    }
                    let turn = self.next.fetch_add(1, Ordering::Relaxed) % idle.len();
                    idle.swap_remove(turn)
                };
                // `_lease`, `_permit`'ten önce düşer: işçi geri konmadan izin bırakılmaz.
                let _lease = Lease {
                    idle: &self.idle,
                    index,
                };
                self.pools[index].handle(request).await
            };
            tokio::time::timeout(self.timeout, work)
                .await
                .map_err(|_| PhpError::Timeout)?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_same_cli_and_flags() {
        let o = parse(args(&["php", "site", "router.php", "8090"])).unwrap();
        assert_eq!(o.bind, Ipv4Addr::LOCALHOST);
        assert_eq!(o.port, 8090);
        assert!(!o.legacy || env::var_os("RWS_LEGACY_PHP").is_some());
        let o = parse(args(&["php", "s", "r", "1", "--legacy", "--lan"])).unwrap();
        assert!(o.legacy && o.bind == Ipv4Addr::UNSPECIFIED);
        assert!(parse(args(&["php", "s", "r", "1", "--lan", "--lan"])).is_err());
        assert!(parse(args(&["php", "s", "r", "1", "--other"])).is_err());
        assert!(parse(args(&["php", "s", "r"])).is_err());
        assert!(parse(args(&["php", "s", "r", "x"])).is_err());
    }
}
