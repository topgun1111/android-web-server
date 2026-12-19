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
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http::{serve_listener, serve_listener_observed};
use web_server_engine::observe;
use web_server_engine::php::process::{free_loopback_port, php_cgi_command};
use web_server_engine::php::{
    FastCgiPool, PhpBackend, PhpError, PhpFuture, PhpRequest, PhpStreamFuture, PhpWorkers,
};
use web_server_engine::status::{self, exit, State};
use web_server_engine::supervisor::{
    bind_exit_code, supervise, BudgetExhausted, RestartPolicy, WorkerSet,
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
    /// P3: `RWS_STATE_DIR` ortam değişkeni (logs/, telemetry.json); yoksa gözlem kapalı.
    state_dir: Option<PathBuf>,
    /// P5: `RWS_ALLOWED_HOST` — doluysa yalnızca bu Host adı (ve IP/localhost) kabul edilir.
    allowed_host: Option<String>,
}

fn main() -> ExitCode {
    // P3: `--logs <state-dir> tail|export|clear ...` arayüzün log sorgusudur; sunucu başlatmaz.
    let mut raw = env::args_os().skip(1);
    if raw.next().is_some_and(|first| first == "--logs") {
        let args: Vec<String> = raw.map(|a| a.to_string_lossy().into_owned()).collect();
        return match web_server_engine::logging::cli::run(&args, &mut io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // P4: `--db <db-dir> list|check|backup|restore ...` arayüzün veritabanı komutudur.
    let mut raw = env::args_os().skip(1);
    if raw.next().is_some_and(|first| first == "--db") {
        let args: Vec<String> = raw.map(|a| a.to_string_lossy().into_owned()).collect();
        return match web_server_engine::database::cli::run(&args, &mut io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // P5: `--sites <ayar-klasörü> init|list|add|edit|enable|disable|remove|paths|port ...`.
    let mut raw = env::args_os().skip(1);
    let first = raw.next();
    let backup = first.as_ref().is_some_and(|f| f == "--backup");
    if backup || first.as_ref().is_some_and(|f| f == "--sites") {
        let args: Vec<String> = raw.map(|a| a.to_string_lossy().into_owned()).collect();
        let result = if backup {
            web_server_engine::backup::cli::run(&args, &mut io::stdout().lock())
        } else {
            web_server_engine::sites::cli::run(&args, &mut io::stdout().lock())
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let options = match parse(env::args_os().skip(1).collect()) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("Error: {error}");
            return ExitCode::from(exit::STARTUP_ERROR);
        }
    };
    // P4: RWS_DB_DIR (SQLite klasörü) site dışında değilse PHP'ye verilmez. php-cgi işçileri bu
    // ortamı miras alır; PHP sayfaları getenv('RWS_DB_DIR') ile yolu okur.
    if let Some(dir) = env::var_os(web_server_engine::database::ENV_DIR).filter(|d| !d.is_empty()) {
        match web_server_engine::database::prepare(Path::new(&dir), &options.site) {
            // Ortam değişkeni olduğu gibi kalır: kanonik Windows yolu `\\?\` önekli olur, SQLite/PHP sevmez.
            Ok(_) => {}
            Err(error) => {
                eprintln!("Warning: database folder disabled: {error}");
                env::remove_var(web_server_engine::database::ENV_DIR);
            }
        }
    }
    // Alt süreçlerden önce: çalıştırıcı nasıl biterse bitsin PHP işçileri de kapanır.
    if let Err(error) = job::kill_children_with_runner() {
        eprintln!("Warning: PHP process cleanup job unavailable: {error}");
    }
    if options.legacy {
        return match run_legacy(&options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    ExitCode::from(run_engine(&options))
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
        state_dir: env::var_os("RWS_STATE_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
        allowed_host: env::var("RWS_ALLOWED_HOST")
            .ok()
            .filter(|host| web_server_engine::sites::valid_host(host)),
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

/// Motor modu; çıkış kodunu döndürür (status.rs): 0 durduruldu, 1 başlatma hatası,
/// 3 PHP yeniden başlatma bütçesi bitti, 4 port dolu, 5 HTTP sunucusu durdu.
fn run_engine(options: &Options) -> u8 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Error: {error}");
            status::emit(State::Starting, "");
            status::emit(State::Stopped, "startup error");
            return exit::STARTUP_ERROR;
        }
    };
    let stop = stdin_stop();
    let code = runtime.block_on(async {
        let stop = async move {
            match tokio::task::spawn_blocking(move || stop.recv()).await {
                Ok(Ok(Err(error))) => eprintln!("Warning: input error, stopping: {error}"),
                Ok(Err(_)) | Err(_) => eprintln!("Warning: input closed, stopping"),
                Ok(Ok(Ok(_))) => {}
            }
        };
        serve_engine(options, RestartPolicy::default(), stop).await
    });
    // stdin okuyan iş parçacığını beklemeden kapat.
    runtime.shutdown_background();
    code
}

/// Başlatma + denetim + durdurma. Sıra: port → işçiler → READY.
async fn serve_engine(
    options: &Options,
    policy: RestartPolicy,
    stop: impl std::future::Future<Output = ()>,
) -> u8 {
    status::emit(State::Starting, "");
    let started = match prepare(options).await {
        Ok(started) => started,
        Err(Startup::PortInUse(message)) => {
            eprintln!("Error: {message}");
            status::emit(State::Stopped, "port in use");
            return exit::PORT_IN_USE;
        }
        Err(Startup::Failed(error)) => {
            eprintln!("Error: {error}");
            status::emit(State::Stopped, "startup error");
            return exit::STARTUP_ERROR;
        }
    };
    let Started {
        listener,
        mut workers,
        config,
        address,
    } = started;
    let backend = workers.backend.clone();
    let (shutdown, shutdown_signal) = tokio::sync::oneshot::channel::<()>();
    // P3: log + telemetri. Kurulamazsa sunucu gözlemsiz devam eder (yalnızca uyarı).
    let observed = options.state_dir.as_ref().and_then(|dir| {
        observe::start(dir, &config.document_root)
            .map_err(|error| eprintln!("Warning: observability disabled: {error}"))
            .ok()
    });
    let shutdown_future = async {
        let _ = shutdown_signal.await;
    };
    let mut server = match &observed {
        Some(o) => tokio::spawn(serve_listener_observed(
            listener,
            config,
            backend,
            shutdown_future,
            web_server_engine::http::Observability {
                telemetry: o.observability.telemetry.clone(),
                access_log: o.observability.access_log.clone(),
            },
        )),
        None => tokio::spawn(serve_listener(listener, config, backend, shutdown_future)),
    };
    status::emit(State::Ready, "");
    eprintln!("PHP address: http://{address}/ . Press Enter to stop.");

    let outcome = tokio::select! {
        _ = stop => None,
        _ = supervise(&mut workers, policy) => Some(BudgetExhausted::EXIT_CODE),
        result = &mut server => {
            let detail = match result {
                Ok(Ok(())) => "stopped unexpectedly".to_owned(),
                Ok(Err(error)) => error.to_string(),
                Err(error) => error.to_string(),
            };
            eprintln!("Error: HTTP server failed: {detail}");
            Some(exit::HTTP_FAILED)
        }
    };
    if outcome.is_none() {
        status::emit(State::Stopping, "");
    }

    // Yeni bağlantı alma, açık istekleri kısa süre bitir, sonra işçileri kapat.
    let _ = shutdown.send(());
    if !server.is_finished() && tokio::time::timeout(STOP_GRACE, &mut server).await.is_err() {
        server.abort();
        let _ = server.await;
    }
    for index in 0..workers.count() {
        workers.stop(index);
    }
    let code = match outcome {
        None => {
            status::emit(State::Stopped, "");
            exit::STOPPED
        }
        Some(code) => {
            let reason = if code == exit::HTTP_FAILED {
                "http server failed"
            } else {
                eprintln!("Error: PHP workers keep exiting, giving up");
                "php restart budget exhausted"
            };
            status::emit(State::Stopped, reason);
            code
        }
    };
    if let Some(observed) = &observed {
        observed.sink.flush();
    }
    drop(observed);
    code
}

enum Startup {
    PortInUse(String),
    Failed(Box<dyn std::error::Error>),
}

impl<E: Into<Box<dyn std::error::Error>>> From<E> for Startup {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

struct Started {
    listener: tokio::net::TcpListener,
    workers: CgiWorkers,
    config: ServerConfig,
    address: SocketAddrV4,
}

async fn prepare(options: &Options) -> Result<Started, Startup> {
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
    let count = worker_count()?;
    let address = SocketAddrV4::new(options.bind, options.port);

    // Önce bağlantı noktasını al: doluysa işçi başlatmadan hemen hata ver.
    let listener = match tokio::net::TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            let message = format!("cannot listen on {address}: {error}");
            return Err(if bind_exit_code(&error) == exit::PORT_IN_USE {
                Startup::PortInUse(message)
            } else {
                Startup::Failed(message.into())
            });
        }
    };
    let limits = Limits::default();
    let workers = CgiWorkers::start(php_cgi, site.clone(), count, &limits).await?;
    let config = ServerConfig {
        bind: address.into(),
        document_root: site,
        php_document_root: php_root,
        windows_paths: true,
        limits,
        trusted_proxy_headers: false,
        allowed_host: options.allowed_host.clone(),
    };
    Ok(Started {
        listener,
        workers,
        config,
        address,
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
/// Ölen işçiyi yalnızca o işçi için yeniden açar; diğerleri hizmete devam eder.
struct CgiWorkers {
    php_cgi: PathBuf,
    site: PathBuf,
    processes: Vec<Option<PhpWorkers>>,
    ports: Vec<u16>,
    backend: Arc<WorkerBackend>,
}

impl CgiWorkers {
    async fn start(
        php_cgi: PathBuf,
        site: PathBuf,
        count: usize,
        limits: &Limits,
    ) -> io::Result<Self> {
        let mut ports = Vec::with_capacity(count);
        let mut starting = tokio::task::JoinSet::new();
        for index in 0..count {
            let port = free_port_except(&ports)?;
            ports.push(port);
            let address = SocketAddr::from(([127, 0, 0, 1], port));
            let command = worker_command(&php_cgi, &site, address)?;
            starting.spawn(async move {
                let worker =
                    PhpWorkers::spawn(command, FastCgiEndpoint::Tcp(address), WORKER_READY_TIMEOUT)
                        .await;
                (index, worker)
            });
        }
        let mut processes: Vec<Option<PhpWorkers>> = (0..count).map(|_| None).collect();
        while let Some(joined) = starting.join_next().await {
            // Hata olursa başlamış olanlar `processes` düşürülünce (Drop) durdurulur.
            let (index, worker) = joined.map_err(io::Error::other)?;
            processes[index] = Some(worker?);
        }
        let endpoints = ports
            .iter()
            .map(|&port| FastCgiEndpoint::Tcp(SocketAddr::from(([127, 0, 0, 1], port))))
            .collect();
        Ok(Self {
            php_cgi,
            site,
            processes,
            ports,
            backend: Arc::new(WorkerBackend::new(endpoints, limits)),
        })
    }
}

impl WorkerSet for CgiWorkers {
    fn count(&self) -> usize {
        self.processes.len()
    }

    fn is_alive(&mut self, index: usize) -> bool {
        self.processes[index]
            .as_mut()
            .is_some_and(PhpWorkers::is_alive)
    }

    fn endpoint(&self, index: usize) -> Option<FastCgiEndpoint> {
        self.processes[index].as_ref().map(|w| w.endpoint().clone())
    }

    fn stop(&mut self, index: usize) {
        // Önce dağıtıcıdan çıkar: yeni istekler bu işçiye gitmez (gerekirse hızlı 502).
        self.backend.set_down(index);
        if let Some(mut worker) = self.processes[index].take() {
            let _ = worker.stop();
        }
    }

    async fn start(&mut self, index: usize) -> io::Result<()> {
        // Aynı portu yeniden kullan; başka biri aldıysa yeni boş port seç.
        let old = self.ports[index];
        let port = if port_is_free(old) {
            old
        } else {
            let others: Vec<u16> = self.ports.clone();
            let port = free_port_except(&others)?;
            eprintln!("AWS-ENGINE PHP worker {index}: port {old} taken, using {port}");
            port
        };
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let command = worker_command(&self.php_cgi, &self.site, address)?;
        let worker =
            PhpWorkers::spawn(command, FastCgiEndpoint::Tcp(address), WORKER_READY_TIMEOUT).await?;
        self.ports[index] = port;
        self.backend.set_up(index, worker.endpoint().clone());
        self.processes[index] = Some(worker);
        Ok(())
    }
}

fn worker_command(php_cgi: &Path, site: &Path, address: SocketAddr) -> io::Result<Command> {
    let mut command = php_cgi_command(php_cgi, address, 1)?;
    command
        // Tek süreç: alt süreç açma. Tek süreçli php-cgi MAX_REQUESTS'e ulaşınca ÇIKAR;
        // onu yeniden başlatacak ana süreç olmadığından sınır kapatılır (0 = sınırsız).
        .env_remove("PHP_FCGI_CHILDREN")
        .env("PHP_FCGI_MAX_REQUESTS", "0")
        .current_dir(site);
    php_settings(&mut command, php_cgi);
    // P5: her site kendi oturum klasörünü kullanır (RWS_SESSION_DIR); yoksa PHP varsayılanı.
    if let Some(dir) = env::var_os("RWS_SESSION_DIR").filter(|d| !d.is_empty()) {
        if std::fs::create_dir_all(&dir).is_ok() {
            let mut setting = OsString::from("session.save_path=");
            setting.push(&dir);
            command.arg("-d").arg(setting);
        }
    }
    // Windows OPcache aynı cache_id'yi kullanan süreçler arasında paylaşılan belleği yeniden
    // bağlamaya çalışır; yeni/yeniden başlatılan php-cgi farklı adrese düşünce 0xc0000005 ile
    // çöküyordu (CI 50384810330). Her işçiye ayrı, benzersiz bir önbellek: paylaşım yok, çökme yok.
    static NEXT_CACHE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT_CACHE.fetch_add(1, Ordering::Relaxed);
    command
        .arg("-d")
        .arg(format!("opcache.cache_id=rws{}w{id}", std::process::id()))
        .arg("-d")
        .arg("opcache.memory_consumption=48");
    Ok(command)
}

fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn free_port_except(used: &[u16]) -> io::Result<u16> {
    loop {
        let port = free_loopback_port()?;
        if !used.contains(&port) {
            return Ok(port);
        }
    }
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
/// Bir işçide yavaş bir sayfa, diğer işçilere giden istekleri bekletmez. Yeniden başlatılan
/// işçinin yuvası (`Slot`) güvenle değiştirilir; süren istekler eski havuzun Arc'ını tutar.
struct WorkerBackend {
    slots: Vec<Mutex<Slot>>,
    idle: Arc<Mutex<Vec<usize>>>,
    permits: Arc<Semaphore>,
    timeout: Duration,
    max_response_bytes: usize,
    next: AtomicUsize,
}

struct Slot {
    pool: Arc<FastCgiPool>,
    up: bool,
}

impl WorkerBackend {
    fn new(endpoints: Vec<FastCgiEndpoint>, limits: &Limits) -> Self {
        let count = endpoints.len();
        let backend = Self {
            slots: Vec::new(),
            idle: Arc::new(Mutex::new((0..count).collect())),
            permits: Arc::new(Semaphore::new(count)),
            timeout: limits.php_timeout,
            max_response_bytes: limits.max_php_response_bytes,
            next: AtomicUsize::new(0),
        };
        let slots = endpoints
            .into_iter()
            .map(|endpoint| {
                Mutex::new(Slot {
                    pool: backend.pool(endpoint),
                    up: true,
                })
            })
            .collect();
        Self { slots, ..backend }
    }

    /// Tek süreçli php-cgi aynı anda tek isteğe bakar.
    fn pool(&self, endpoint: FastCgiEndpoint) -> Arc<FastCgiPool> {
        Arc::new(FastCgiPool::new(
            endpoint,
            1,
            self.timeout,
            self.max_response_bytes,
        ))
    }

    fn set_down(&self, index: usize) {
        if let Ok(mut slot) = self.slots[index].lock() {
            slot.up = false;
        }
    }

    fn set_up(&self, index: usize, endpoint: FastCgiEndpoint) {
        let pool = self.pool(endpoint);
        if let Ok(mut slot) = self.slots[index].lock() {
            *slot = Slot { pool, up: true };
        }
    }

    fn slot(&self, index: usize) -> Option<(Arc<FastCgiPool>, bool)> {
        let slot = self.slots[index].lock().ok()?;
        Some((slot.pool.clone(), slot.up))
    }

    /// Shared worker selection for buffered tools and production streaming.
    async fn acquire_worker(
        &self,
        deadline: Instant,
    ) -> Result<(Arc<FastCgiPool>, Lease), PhpError> {
        let begin = Instant::now();
        let permit = tokio::time::timeout_at(deadline, self.permits.clone().acquire_owned())
            .await
            .map_err(|_| PhpError::Timeout)?
            .map_err(|_| PhpError::Unavailable("pool closed".into()))?;
        let queued = begin.elapsed();
        if queued >= Duration::from_millis(50) {
            eprintln!("AWS-ENGINE PHP queue wait {} ms", queued.as_millis());
        }
        // İzin alındıysa en az bir işçi boştadır. Sıra ile seç ki yük dağılsın;
        // yeniden başlatılan işçiler yalnızca başka boş işçi yoksa seçilir.
        let index = {
            let mut idle = self
                .idle
                .lock()
                .map_err(|_| PhpError::Unavailable("worker list poisoned".into()))?;
            if idle.is_empty() {
                return Err(PhpError::Unavailable("no idle worker".into()));
            }
            let up: Vec<usize> = (0..idle.len())
                .filter(|&i| self.slot(idle[i]).is_some_and(|(_, up)| up))
                .collect();
            let turn = self.next.fetch_add(1, Ordering::Relaxed);
            let position = if up.is_empty() {
                turn % idle.len()
            } else {
                up[turn % up.len()]
            };
            idle.swap_remove(position)
        };
        let lease = Lease {
            idle: self.idle.clone(),
            index,
            _permit: permit,
        };
        let (pool, up) = self
            .slot(index)
            .ok_or_else(|| PhpError::Unavailable("worker slot poisoned".into()))?;
        if !up {
            return Err(PhpError::Unavailable("PHP worker restarting".into()));
        }
        Ok((pool, lease))
    }

    #[cfg(all(test, unix))]
    fn endpoint(&self, index: usize) -> FastCgiEndpoint {
        self.slot(index).unwrap().0.endpoint().clone()
    }
}

/// İşçiyi istek bitince (iptal/zaman aşımı dahil) boşta listesine geri koyar.
struct Lease {
    idle: Arc<Mutex<Vec<usize>>>,
    index: usize,
    // Drop::drop returns the slot before this owned permit's destructor releases it.
    _permit: OwnedSemaphorePermit,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut idle) = self.idle.lock() {
            idle.push(self.index);
        }
    }
}

impl PhpBackend for WorkerBackend {
    fn handle(&self, request: PhpRequest) -> PhpFuture<'_> {
        Box::pin(async move {
            let deadline = Instant::now() + self.timeout;
            let (pool, _lease) = self.acquire_worker(deadline).await?;
            tokio::time::timeout_at(deadline, pool.handle(request))
                .await
                .map_err(|_| PhpError::Timeout)?
        })
    }

    fn handle_stream(&self, request: PhpRequest) -> PhpStreamFuture<'_> {
        Box::pin(async move {
            let deadline = Instant::now() + self.timeout;
            let (pool, lease) = self.acquire_worker(deadline).await?;
            let mut response = pool.handle_stream_until(request, deadline).await?;
            // The CGI worker must not become idle while the client's response is still pending.
            response.body.retain(lease);
            Ok(response)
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

    // ---- P2.1: gerçek php-cgi ile denetim testleri (Unix'te; php-cgi yoksa atlanır) ----

    #[cfg(unix)]
    mod real_php {
        use super::super::*;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        const PHP: &str = "/usr/bin/php";
        const PHP_CGI: &str = "/usr/bin/php-cgi";

        fn available() -> bool {
            let ok = Path::new(PHP).is_file() && Path::new(PHP_CGI).is_file();
            if !ok {
                eprintln!("skipped: {PHP_CGI} not found");
            }
            ok
        }

        struct Site(PathBuf);

        impl Site {
            fn new(name: &str) -> Self {
                let dir =
                    std::env::temp_dir().join(format!("win-runner-{name}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(dir.join("www")).unwrap();
                std::fs::write(dir.join("www/index.php"), "<?php echo 'ok';").unwrap();
                std::fs::write(dir.join("router.php"), "<?php").unwrap();
                Self(dir)
            }
            fn options(&self, port: u16) -> Options {
                Options {
                    php: PHP.into(),
                    site: self.0.join("www"),
                    router: self.0.join("router.php"),
                    port,
                    bind: Ipv4Addr::LOCALHOST,
                    legacy: false,
                    state_dir: None,
                    allowed_host: None,
                }
            }
        }

        impl Drop for Site {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }

        fn sigkill(pid: u32) {
            // SAFETY: plain libc call on a test-owned php-cgi process.
            unsafe {
                kill(pid as i32, 9);
            }
        }

        fn fast() -> RestartPolicy {
            RestartPolicy {
                initial_backoff: Duration::from_millis(50),
                max_backoff: Duration::from_millis(200),
                max_restarts: 5,
                window: Duration::from_secs(60),
                poll_interval: Duration::from_millis(50),
                probe_interval: None,
                probe_strikes: 3,
            }
        }

        async fn get(port: u16, path: &str) -> Option<(u16, String)> {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .ok()?;
            // HTTP/1.0: akışlı PHP yanıtı chunked kodlanmaz.
            let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\n\r\n");
            s.write_all(req.as_bytes()).await.ok()?;
            let mut data = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut data))
                .await
                .ok()?
                .ok()?;
            let text = String::from_utf8_lossy(&data).into_owned();
            let status = text.split(' ').nth(1)?.parse().ok()?;
            Some((status, text.split_once("\r\n\r\n")?.1.to_owned()))
        }

        fn port_of(endpoint: &FastCgiEndpoint) -> u16 {
            match endpoint {
                FastCgiEndpoint::Tcp(addr) => addr.port(),
                FastCgiEndpoint::Unix(_) => unreachable!(),
            }
        }

        /// Bir işçi öldürülür: yalnızca o yeniden açılır (aynı port), diğeri hiç kesilmez.
        /// Sonra port başkası tarafından alınır: yeni port seçilir ve dağıtıcı güncellenir.
        #[tokio::test]
        async fn dead_worker_restarts_alone_on_same_then_new_port() {
            if !available() {
                return;
            }
            let site = Site::new("restart");
            let limits = Limits::default();
            let mut workers = CgiWorkers::start(PHP_CGI.into(), site.0.join("www"), 2, &limits)
                .await
                .unwrap();
            let backend = workers.backend.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let config = ServerConfig {
                bind: listener.local_addr().unwrap(),
                document_root: site.0.join("www"),
                php_document_root: site.0.join("www").to_string_lossy().into_owned(),
                windows_paths: false,
                limits,
                trusted_proxy_headers: false,
                allowed_host: None,
            };
            tokio::spawn(serve_listener(
                listener,
                config,
                backend.clone(),
                std::future::pending(),
            ));
            let pid0 = workers.processes[0].as_ref().unwrap().id();
            let pid1 = workers.processes[1].as_ref().unwrap().id();
            let port0 = workers.ports[0];
            let port1 = workers.ports[1];

            // Yuva yeniden kurulunca havuz nesnesi değişir.
            let replaced = |index: usize, old: &Arc<FastCgiPool>| {
                let (pool, up) = backend.slot(index).unwrap();
                up && !Arc::ptr_eq(&pool, old)
            };
            let (pool0, _) = backend.slot(0).unwrap();
            let (pool1, _) = backend.slot(1).unwrap();
            let checks = async {
                assert_eq!(get(port, "/index.php").await, Some((200, "ok".into())));
                sigkill(pid0);
                // İşçi 1 hizmete devam eder; işçi 0 aynı portta geri gelir.
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !replaced(0, &pool0) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "worker 0 not restarted"
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_eq!(port_of(&backend.endpoint(0)), port0, "same port reused");
                for _ in 0..6 {
                    assert_eq!(get(port, "/index.php").await, Some((200, "ok".into())));
                }

                // İşçi 1'i öldür ve portunu hemen kap.
                sigkill(pid1);
                let mut squatter = None;
                for _ in 0..100 {
                    if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port1)) {
                        squatter = Some(l);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert!(squatter.is_some(), "could not grab port {port1}");
                // Ölüm fark edilene kadar işçi 1'e giden istek hızlı 502 alabilir (kabul edilir).
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !replaced(1, &pool1) {
                    assert!(std::time::Instant::now() < deadline, "worker 1 not moved");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                assert_ne!(port_of(&backend.endpoint(1)), port1, "new port chosen");
                for _ in 0..6 {
                    assert_eq!(get(port, "/index.php").await, Some((200, "ok".into())));
                }
                drop(squatter);
            };
            tokio::select! {
                _ = supervise(&mut workers, fast()) => panic!("budget exhausted"),
                _ = checks => {}
            }
            assert_ne!(workers.ports[1], port1);
            assert_eq!(workers.ports[0], port0);
            for i in 0..workers.count() {
                workers.stop(i);
            }
        }

        #[tokio::test]
        async fn port_in_use_exits_4_and_stop_exits_0() {
            if !available() {
                return;
            }
            let site = Site::new("exit");
            let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let busy_port = busy.local_addr().unwrap().port();
            assert_eq!(
                serve_engine(&site.options(busy_port), fast(), std::future::pending()).await,
                exit::PORT_IN_USE
            );
            drop(busy);

            let port = free_loopback_port().unwrap();
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let options = site.options(port);
            let run = serve_engine(&options, fast(), async {
                let _ = stop_rx.await;
            });
            let client = async {
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                while get(port, "/index.php").await != Some((200, "ok".into())) {
                    assert!(std::time::Instant::now() < deadline, "not ready");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let _ = stop_tx.send(());
            };
            let (code, ()) = tokio::join!(run, client);
            assert_eq!(code, exit::STOPPED);
            assert!(get(port, "/").await.is_none(), "listener closed");

            // Eksik php-cgi / site = başlatma hatası (1).
            let mut bad = site.options(free_loopback_port().unwrap());
            bad.site = site.0.join("missing");
            assert_eq!(
                serve_engine(&bad, fast(), std::future::pending()).await,
                exit::STARTUP_ERROR
            );
        }
    }
}
