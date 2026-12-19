//! Rust motoru modu: Rust 127.0.0.1:PORT dinler, statik dosyaları kendisi verir,
//! PHP sayfalarını PRoot içindeki php-fpm84'e (özel Unix soketi) FastCGI ile gönderir.
//!
//! Kullanım:
//! libwebserver_runner.so --engine --listen 127.0.0.1:PORT --site HOST_DIR --php-root /site
//!     --fpm-socket HOST_SOCK [--fpm-log HOST_LOG] [--fpm-pid HOST_PID] [--workers N] [--threads N] [--verify-opcache] [--exit-on-stdin-eof]
//!     -- PROOT_KOMUTU... php-fpm84 -F -R -y CONF
use std::ffi::OsString;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::oneshot;
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http;
use web_server_engine::observe;
use web_server_engine::php::{fastcgi, FastCgiPool, PhpRequest, PhpWorkers};
use web_server_engine::status::{self, exit, State};
use web_server_engine::supervisor::{
    bind_exit_code, supervise, BudgetExhausted, RestartPolicy, WorkerSet,
};

/// FPM'in soketi açması için en uzun bekleme (yavaş telefonlarda PRoot açılışı uzun sürebilir).
const FPM_READY_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_WORKERS: usize = 64;
const MAX_THREADS: usize = 8;
// Fixed private runtime path; not under /site and never mapped by the HTTP router.
const OPCACHE_PROBE: &str = "/tmp/aws-engine/opcache-probe.php";

#[derive(Debug, PartialEq)]
pub struct Options {
    pub listen: SocketAddr,
    pub site: PathBuf,
    pub php_root: String,
    pub fpm_socket: PathBuf,
    pub fpm_log: Option<PathBuf>,
    /// FPM ana sürecinin PID dosyası (host yolu). FPM setsid() yaptığı için kendi oturumunda çalışır.
    pub fpm_pid: Option<PathBuf>,
    pub workers: usize,
    pub threads: usize,
    pub verify_opcache: bool,
    pub exit_on_stdin_eof: bool,
    /// P3: uygulama-özel durum klasörü (logs/, telemetry.json). Site klasörünün dışında olmalı.
    pub state_dir: Option<PathBuf>,
    /// P4: SQLite klasörü (host yolu; PRoot içinde /db). Site klasörünün dışında olmalı.
    pub db_dir: Option<PathBuf>,
    /// P5: Host'a bağlı site; başka Host adları 421 alır (IP/localhost serbest).
    pub allowed_host: Option<String>,
    pub command: Vec<OsString>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub fn parse(args: Vec<OsString>) -> io::Result<Options> {
    let mut listen = None;
    let mut site = None;
    let mut php_root = None;
    let mut fpm_socket = None;
    let mut fpm_log = None;
    let mut fpm_pid = None;
    let mut state_dir = None;
    let mut db_dir = None;
    let mut allowed_host = None;
    let mut workers = 4;
    let mut threads = 2;
    let mut verify_opcache = false;
    let mut exit_on_stdin_eof = false;
    let mut iter = args.into_iter();
    let mut command = Vec::new();
    while let Some(arg) = iter.next() {
        let name = arg
            .to_str()
            .ok_or_else(|| invalid("non UTF-8 option"))?
            .to_owned();
        if name == "--" {
            command = iter.collect();
            break;
        }
        if name == "--verify-opcache" {
            verify_opcache = true;
            continue;
        }
        if name == "--exit-on-stdin-eof" {
            exit_on_stdin_eof = true;
            continue;
        }
        let value = iter
            .next()
            .ok_or_else(|| invalid(format!("{name} needs a value")))?;
        let text = || {
            value
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid(format!("{name} must be UTF-8")))
        };
        match name.as_str() {
            "--listen" => {
                let addr: SocketAddr = text()?
                    .parse()
                    .map_err(|_| invalid("--listen must be IP:PORT"))?;
                listen = Some(addr);
            }
            "--site" => site = Some(PathBuf::from(value)),
            "--php-root" => php_root = Some(text()?),
            "--fpm-socket" => fpm_socket = Some(PathBuf::from(value)),
            "--fpm-log" => fpm_log = Some(PathBuf::from(value)),
            "--fpm-pid" => fpm_pid = Some(PathBuf::from(value)),
            "--state-dir" => state_dir = Some(PathBuf::from(value)),
            "--db-dir" => db_dir = Some(PathBuf::from(value)),
            "--allowed-host" => {
                let host = text()?;
                if !web_server_engine::sites::valid_host(&host) {
                    return Err(invalid("--allowed-host must be a lowercase host name"));
                }
                allowed_host = Some(host);
            }
            "--workers" => {
                workers = text()?
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_WORKERS).contains(n))
                    .ok_or_else(|| invalid("--workers must be 1..64"))?;
            }
            "--threads" => {
                threads = text()?
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_THREADS).contains(n))
                    .ok_or_else(|| invalid("--threads must be 1..8"))?;
            }
            _ => return Err(invalid(format!("unknown option {name}"))),
        }
    }
    let listen = listen.ok_or_else(|| invalid("missing --listen"))?;
    if listen.port() == 0 {
        return Err(invalid("--listen port must be nonzero"));
    }
    let fpm_socket = fpm_socket.ok_or_else(|| invalid("missing --fpm-socket"))?;
    // sun_path sınırı (108 bayt, sondaki NUL dahil).
    if fpm_socket.as_os_str().len() >= 108 {
        return Err(invalid("--fpm-socket path is too long"));
    }
    if command.is_empty() {
        return Err(invalid("missing PHP-FPM command after --"));
    }
    Ok(Options {
        listen,
        site: site.ok_or_else(|| invalid("missing --site"))?,
        php_root: php_root.ok_or_else(|| invalid("missing --php-root"))?,
        fpm_socket,
        fpm_log,
        fpm_pid,
        workers,
        threads,
        verify_opcache,
        exit_on_stdin_eof,
        state_dir,
        db_dir,
        allowed_host,
        command,
    })
}

pub fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let options = parse(args)?;
    // Smoke testi ve Java bu satırı arar.
    eprintln!("AWS_RUST_RUNNER=started");
    // Default remains two threads; an explicit profile can select a bounded count.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(options.threads)
        .enable_all()
        .build()?;
    let exit_on_stdin_eof = options.exit_on_stdin_eof;
    let result = runtime.block_on(async {
        let stop = requested_stop(exit_on_stdin_eof)?;
        serve(options, RestartPolicy::default(), stop).await
    });
    // stdin okuyan iş parçacığını beklemeden kapat.
    runtime.shutdown_background();
    // Grupta kalan PRoot/FPM süreçlerini temizle (Java da grubu ayrıca öldürür).
    kill_own_group_except_self();
    result.map(ExitCode::from)
}

/// SIGTERM/SIGINT ya da (isteğe bağlı) stdin'in kapanması = istenen durdurma.
fn requested_stop(exit_on_stdin_eof: bool) -> io::Result<impl Future<Output = ()>> {
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = sigint.recv() => {}
            _ = stdin_eof(exit_on_stdin_eof) => {
                eprintln!("AWS_RUST_ENGINE=stdin closed, stopping");
            }
        }
    })
}

/// Durum sözleşmesi (status.rs) ile çalışır; çıkış kodunu döndürür. Err = başlatma hatası (1).
/// Sıra: STARTING → dinleyiciyi bağla (doluysa 4, PHP hiç açılmaz) → FPM → READY.
pub async fn serve(
    options: Options,
    policy: RestartPolicy,
    stop: impl Future<Output = ()>,
) -> io::Result<u8> {
    status::emit(State::Starting, "");
    let started = start(&options).await;
    let (listener, mut fpm, site) = match started {
        Ok(Ok(parts)) => parts,
        Ok(Err(code)) => {
            status::emit(State::Stopped, "port in use");
            return Ok(code);
        }
        Err(error) => {
            status::emit(State::Stopped, "startup error");
            return Err(error);
        }
    };

    let limits = Limits::default();
    let pool = FastCgiPool::new(
        fpm.endpoint.clone(),
        options.workers,
        limits.php_timeout,
        limits.max_php_response_bytes,
    );
    let config = ServerConfig {
        bind: options.listen,
        document_root: site,
        php_document_root: options.php_root.clone(),
        windows_paths: false,
        limits,
        trusted_proxy_headers: false,
        allowed_host: options.allowed_host.clone(),
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    // P4: veritabanı klasörü site dışında mı? Değilse uyarı verilir (PHP yine de /db'yi görür).
    if let Some(dir) = options.db_dir.as_ref() {
        match web_server_engine::database::prepare(dir, &config.document_root) {
            Ok(_) => eprintln!("AWS_RUST_ENGINE=database folder ready"),
            Err(error) => eprintln!("AWS_RUST_ENGINE=database folder problem: {error}"),
        }
    }
    // P3: log + telemetri. Kurulamazsa sunucu gözlemsiz devam eder (yalnızca uyarı).
    let observed = options.state_dir.as_ref().and_then(|dir| {
        observe::start(dir, &config.document_root)
            .map_err(|error| eprintln!("AWS_RUST_ENGINE=observability disabled: {error}"))
            .ok()
    });
    let observability = observed.as_ref().map(|o| http::Observability {
        telemetry: o.observability.telemetry.clone(),
        access_log: o.observability.access_log.clone(),
    });
    let shutdown = async {
        let _ = stop_rx.await;
    };
    let mut server = match observability {
        Some(observability) => tokio::spawn(http::serve_listener_observed(
            listener,
            config,
            Arc::new(pool),
            shutdown,
            observability,
        )),
        None => tokio::spawn(http::serve_listener(
            listener,
            config,
            Arc::new(pool),
            shutdown,
        )),
    };
    status::emit(State::Ready, "");
    // Java hazır durumunu bu satırla anlar (eski sürümlerle uyum).
    eprintln!("AWS_RUST_HTTP=ready");

    let outcome = tokio::select! {
        _ = stop => Outcome::Requested,
        _ = supervise(&mut fpm, policy) => Outcome::Budget,
        result = &mut server => Outcome::Http(result.unwrap_or_else(|e| Err(io::Error::other(e)))),
    };

    if matches!(outcome, Outcome::Requested) {
        status::emit(State::Stopping, "");
    }
    if !matches!(outcome, Outcome::Http(_)) {
        let _ = stop_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(12), &mut server).await;
    }
    fpm.stop(0);
    // Son durum satırı log dosyasına da düşsün; sonra telemetri dosyası running=false yazar.
    let code = match outcome {
        Outcome::Requested => {
            status::emit(State::Stopped, "");
            exit::STOPPED
        }
        Outcome::Budget => {
            eprintln!("AWS_RUST_ENGINE=php-fpm keeps exiting, giving up");
            status::emit(State::Stopped, "php restart budget exhausted");
            BudgetExhausted::EXIT_CODE
        }
        Outcome::Http(result) => {
            let detail = result.err().map_or("stopped".to_owned(), |e| e.to_string());
            eprintln!("AWS_RUST_ENGINE=HTTP server failed: {detail}");
            status::emit(State::Stopped, "http server failed");
            exit::HTTP_FAILED
        }
    };
    if let Some(observed) = &observed {
        observed.sink.flush();
    }
    drop(observed);
    Ok(code)
}

enum Outcome {
    Requested,
    Budget,
    Http(io::Result<()>),
}

/// Ok(Err(kod)) = dinleyici bağlanamadı (dolu port → 4); Err = diğer başlatma hataları.
async fn start(options: &Options) -> io::Result<Result<(TcpListener, Fpm, PathBuf), u8>> {
    let site = options.site.canonicalize()?;
    if !site.is_dir() {
        return Err(invalid("--site is not a directory"));
    }
    // Önce bağlantı noktası: doluysa FPM hiç başlatılmaz.
    let listener = match TcpListener::bind(options.listen).await {
        Ok(listener) => listener,
        Err(error) => {
            let message = format!("cannot listen on {}: {error}", options.listen);
            let code = bind_exit_code(&error);
            if code == exit::STARTUP_ERROR {
                return Err(io::Error::new(error.kind(), message));
            }
            eprintln!("Rust PHP runner: {message}");
            return Ok(Err(code));
        }
    };
    let mut fpm = Fpm {
        workers: None,
        command: options.command.clone(),
        endpoint: FastCgiEndpoint::Unix(options.fpm_socket.clone()),
        pid_file: options.fpm_pid.clone(),
        tail: options.fpm_log.clone().map(LogTail::new),
        verify_opcache: options.verify_opcache,
    };
    // SIGKILL sonrası kalan eski soket/oturum FPM'in açılmasını engeller.
    fpm.stop(0);
    if let Err(error) = fpm.start(0).await {
        fpm.stop(0);
        return Err(io::Error::new(
            error.kind(),
            format!("PHP-FPM could not start: {error}"),
        ));
    }
    Ok(Ok((listener, fpm, site)))
}

/// Tek FPM ana süreci (PRoot içinde). Yeniden başlatmada aynı komut ve aynı soket yolu kullanılır.
struct Fpm {
    workers: Option<PhpWorkers>,
    command: Vec<OsString>,
    endpoint: FastCgiEndpoint,
    pid_file: Option<PathBuf>,
    tail: Option<LogTail>,
    verify_opcache: bool,
}

impl WorkerSet for Fpm {
    fn count(&self) -> usize {
        1
    }

    fn is_alive(&mut self, _: usize) -> bool {
        self.workers.as_mut().is_some_and(PhpWorkers::is_alive)
    }

    fn endpoint(&self, _: usize) -> Option<FastCgiEndpoint> {
        self.workers.as_ref().map(|w| w.endpoint().clone())
    }

    /// FPM setsid() yaptığı için grup öldürmesi yetmez: PID dosyasıyla oturumu da öldür,
    /// eski soketi sil (PhpWorkers::stop da siler).
    fn stop(&mut self, _: usize) {
        if let Some(mut workers) = self.workers.take() {
            let _ = workers.stop();
        }
        kill_fpm_session(self.pid_file.as_deref());
        if let FastCgiEndpoint::Unix(path) = &self.endpoint {
            let _ = std::fs::remove_file(path);
        }
        self.tick();
    }

    async fn start(&mut self, _: usize) -> io::Result<()> {
        let mut command = Command::new(&self.command[0]);
        command.args(&self.command[1..]);
        rejoin_parent_group(&mut command);
        let spawned = PhpWorkers::spawn(command, self.endpoint.clone(), FPM_READY_TIMEOUT).await;
        self.tick();
        self.workers = Some(spawned?);
        if self.verify_opcache {
            verify_opcache(&self.endpoint).await;
        }
        Ok(())
    }

    fn tick(&mut self) {
        if let Some(tail) = self.tail.as_mut() {
            tail.forward();
        }
    }
}

/// Direct socket probe measures the real FastCGI SAPI after each startup, not CLI configuration.
/// No HTTP route, credentials, site data or PHP errors are exposed; failure is diagnostic only.
async fn verify_opcache(endpoint: &FastCgiEndpoint) {
    let started = Instant::now();
    let request = PhpRequest {
        method: "GET".into(),
        request_uri: OPCACHE_PROBE.into(),
        query: String::new(),
        script_name: OPCACHE_PROBE.into(),
        script_filename: OPCACHE_PROBE.into(),
        document_root: "/tmp/aws-engine".into(),
        headers: Vec::new(),
        remote: ([127, 0, 0, 1], 0).into(),
        local: ([127, 0, 0, 1], 0).into(),
        body: Default::default(),
    };
    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        fastcgi::send_request(endpoint, &request, 1024),
    )
    .await;
    let result = match outcome {
        Ok(Ok(response)) if response.status == 200 => match response.body.as_ref() {
            b"active" => "active",
            b"inactive" => "inactive",
            _ => "unavailable",
        },
        _ => "unavailable",
    };
    eprintln!(
        "AWS_RUNTIME_PROBE={result} {}",
        started.elapsed().as_millis()
    );
}

/// `enabled` ise stdin kapanınca (uygulama süreci öldü) tamamlanır; değilse hiç tamamlanmaz.
async fn stdin_eof(enabled: bool) {
    if !enabled {
        return std::future::pending().await;
    }
    let (tx, rx) = oneshot::channel::<()>();
    // Ayrı iş parçacığı: süreç çıkarken beklenmez.
    let spawned = std::thread::Builder::new()
        .name("stdin-eof".into())
        .spawn(move || {
            let mut buf = [0u8; 256];
            let mut stdin = io::stdin().lock();
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = tx.send(());
        });
    if spawned.is_err() {
        return std::future::pending().await;
    }
    let _ = rx.await;
}

/// FPM günlük dosyasının yeni satırlarını "AWS-FPM: ..." olarak stderr'e yazar
/// (Java "PHP Fatal error" satırlarını böyle görmeye devam eder).
struct LogTail {
    path: PathBuf,
    offset: u64,
}

impl LogTail {
    fn new(path: PathBuf) -> Self {
        // Önceki çalıştırmadan kalan satırları atla.
        let offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self { path, offset }
    }

    fn forward(&mut self) {
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return;
        };
        let Ok(len) = file.metadata().map(|m| m.len()) else {
            return;
        };
        if len < self.offset {
            self.offset = 0; // dosya kesildi
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut chunk = Vec::new();
        if file
            .take((len - self.offset).min(64 * 1024))
            .read_to_end(&mut chunk)
            .is_err()
        {
            return;
        }
        // Yalnızca tamamlanmış satırları al.
        let Some(end) = chunk.iter().rposition(|&b| b == b'\n') else {
            if chunk.len() == 64 * 1024 {
                self.offset += chunk.len() as u64;
            }
            return;
        };
        self.offset += end as u64 + 1;
        for line in String::from_utf8_lossy(&chunk[..end]).lines() {
            // PHP'nin kendi hataları zaten FastCGI üzerinden "[PHP] ..." olarak geliyor; tekrarlama.
            if !line.trim().is_empty() && !line.contains("said into stderr") {
                eprintln!("AWS-FPM: {line}");
            }
        }
    }
}

/// php-fpm başlarken setsid() çağırır; bu yüzden bizim süreç grubumuzda kalmaz ve
/// grup öldürmesiyle durmaz. PID dosyasındaki süreç gerçekten php-fpm ise tüm oturum grubunu öldürür.
pub fn kill_fpm_session(pid_file: Option<&std::path::Path>) {
    let Some(path) = pid_file else { return };
    let Some(pid) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    else {
        let _ = std::fs::remove_file(path);
        return;
    };
    if is_php_fpm(pid) {
        // SAFETY: plain libc calls; ESRCH/EPERM ignored.
        unsafe {
            kill(-pid, 9);
            kill(pid, 9);
        }
    }
    let _ = std::fs::remove_file(path);
}

/// PID yeniden kullanılmış olabilir: yalnızca komut satırı php-fpm olan süreci hedefle.
fn is_php_fpm(pid: i32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|cmdline| cmdline.windows(7).any(|w| w == b"php-fpm"))
        .unwrap_or(false)
}

extern "C" {
    fn getpgrp() -> i32;
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn getpid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

/// PhpWorkers FPM'i yeni bir süreç grubuna koyar. Java ise yalnızca bizim grubu
/// SIGKILL ile öldürür; bu yüzden çocuk exec öncesi yeniden bizim gruba katılır.
fn rejoin_parent_group(command: &mut Command) {
    // SAFETY: plain libc call without arguments.
    let group = unsafe { getpgrp() };
    // SAFETY: setpgid is async-signal-safe; runs in the child after fork, after std's own setpgid.
    unsafe {
        command.pre_exec(move || {
            if setpgid(0, group) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Kendi grubumuzdaki diğer süreçleri öldürür (/proc taraması; bizim UID'e ait olanlar görünür).
fn kill_own_group_except_self() {
    // SAFETY: plain libc calls.
    let (me, group) = unsafe { (getpid(), getpgrp()) };
    // Yalnızca grup lideriysek (Java'nın setsid + exec düzeni); elle çalıştırmada kabuğun grubuna dokunma.
    if group <= 1 || group != me {
        return;
    }
    for pid in group_members(group) {
        if pid != me {
            // SAFETY: plain libc call; errors (ESRCH/EPERM) ignored.
            unsafe {
                kill(pid, 9);
            }
        }
    }
}

fn group_members(group: i32) -> Vec<i32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.filter_map(|entry| {
        let pid: i32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // ")" sonrası alanlar: durum ppid pgrp ...
        let pgrp: i32 = stat
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(2)?
            .parse()
            .ok()?;
        (pgrp == group).then_some(pid)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_full_command_line() {
        let options = parse(args(&[
            "--listen",
            "127.0.0.1:8090",
            "--site",
            "/data/site",
            "--php-root",
            "/site",
            "--fpm-socket",
            "/r/tmp/aws-engine/fpm.sock",
            "--fpm-log",
            "/r/tmp/aws-engine/fpm-error.log",
            "--workers",
            "4",
            "--threads",
            "3",
            "--verify-opcache",
            "--exit-on-stdin-eof",
            "--",
            "proot",
            "--workers",
            "php-fpm84",
        ]))
        .unwrap();
        assert_eq!(options.listen.to_string(), "127.0.0.1:8090");
        assert_eq!(options.workers, 4);
        assert_eq!(options.threads, 3);
        assert!(options.verify_opcache);
        assert!(options.exit_on_stdin_eof);
        // "--" sonrası her şey komuttur, seçenek sayılmaz.
        assert_eq!(options.command, args(&["proot", "--workers", "php-fpm84"]));
    }

    #[test]
    fn rejects_bad_input() {
        let base = [
            "--listen",
            "127.0.0.1:8090",
            "--site",
            "/s",
            "--php-root",
            "/site",
            "--fpm-socket",
            "/f.sock",
        ];
        assert!(parse(args(&base)).is_err(), "missing command");
        let mut with_cmd = base.to_vec();
        with_cmd.extend(["--", "fpm"]);
        let defaults = parse(args(&with_cmd)).unwrap();
        assert_eq!(defaults.workers, 4);
        assert_eq!(defaults.threads, 2);
        assert!(!defaults.verify_opcache);
        for count in ["0", "9", "bad"] {
            let mut threads = with_cmd.clone();
            threads.splice(0..0, ["--threads", count]);
            assert!(parse(args(&threads)).is_err(), "invalid thread count");
        }
        let long = format!("/{}", "x".repeat(110));
        let mut long_sock = with_cmd.clone();
        long_sock[7] = &long;
        assert!(parse(args(&long_sock)).is_err(), "socket too long");
        let mut zero = with_cmd.clone();
        zero[1] = "127.0.0.1:0";
        assert!(parse(args(&zero)).is_err());
        let mut workers = with_cmd.clone();
        workers.splice(0..0, ["--workers", "0"]);
        assert!(parse(args(&workers)).is_err());
        assert!(parse(args(&["--bogus", "1", "--", "x"])).is_err());
    }

    #[test]
    fn kill_fpm_session_ignores_missing_and_foreign_pids() {
        let dir = std::env::temp_dir().join(format!("fpm-pid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("fpm.pid");
        kill_fpm_session(Some(&file));
        // Kendi PID'imiz php-fpm değil: öldürülmemeli, dosya silinmeli.
        std::fs::write(&file, std::process::id().to_string()).unwrap();
        kill_fpm_session(Some(&file));
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn child_rejoins_parent_group() {
        let mut command = Command::new("sleep");
        command.arg("5");
        rejoin_parent_group(&mut command);
        // PhpWorkers'ın yaptığı gibi önce yeni grup istenir; pre_exec sonra geri alır.
        web_server_engine::php::process::own_process_group(&mut command);
        let mut child = command.spawn().unwrap();
        let pid = child.id() as i32;
        // SAFETY: plain libc call.
        let ours = unsafe { getpgrp() };
        assert!(group_members(ours).contains(&pid));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn log_tail_reads_only_new_complete_lines() {
        let dir = std::env::temp_dir().join(format!("runner-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fpm.log");
        std::fs::write(&path, "old line\n").unwrap();
        let mut tail = LogTail::new(path.clone());
        assert_eq!(tail.offset, 9);
        std::fs::write(&path, "old line\nPHP Fatal error: x\npartial").unwrap();
        tail.forward();
        assert_eq!(tail.offset, 9 + 19);
        std::fs::write(&path, "new\n").unwrap();
        tail.forward(); // kesilen dosya baştan okunur
        assert_eq!(tail.offset, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- P2.1: gerçek php-fpm ile denetim testleri (yoksa atlanır) ----

    const PHP_FPM: &str = "/usr/sbin/php-fpm8.3";

    struct FpmSite {
        dir: PathBuf,
    }

    impl FpmSite {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("runner-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("www")).unwrap();
            std::fs::write(dir.join("www/index.php"), "<?php echo 'ok';").unwrap();
            // SAFETY: plain libc call.
            let root = unsafe { geteuid() } == 0;
            let conf = format!(
                "[global]\ndaemonize = no\npid = {pid}\nerror_log = {log}\n[w]\n{user}listen = {sock}\n\
                 listen.mode = 0600\npm = static\npm.max_children = 2\nclear_env = yes\n",
                pid = dir.join("fpm.pid").display(),
                log = dir.join("fpm.log").display(),
                user = if root { "user = root\ngroup = root\n" } else { "" },
                sock = dir.join("f.sock").display(),
            );
            std::fs::write(dir.join("fpm.conf"), conf).unwrap();
            Self { dir }
        }

        fn options(&self, port: u16, command: Vec<OsString>) -> Options {
            Options {
                listen: ([127, 0, 0, 1], port).into(),
                site: self.dir.join("www"),
                php_root: self.dir.join("www").to_string_lossy().into_owned(),
                fpm_socket: self.dir.join("f.sock"),
                fpm_log: Some(self.dir.join("fpm.log")),
                fpm_pid: Some(self.dir.join("fpm.pid")),
                workers: 2,
                threads: 2,
                verify_opcache: false,
                exit_on_stdin_eof: false,
                state_dir: None,
                allowed_host: None,
                db_dir: None,
                command,
            }
        }

        fn fpm_command(&self) -> Vec<OsString> {
            let mut c = args(&[PHP_FPM, "-F", "-y"]);
            c.push(self.dir.join("fpm.conf").into());
            // SAFETY: plain libc call.
            if unsafe { geteuid() } == 0 {
                c.push("-R".into());
            }
            c
        }

        fn master_pid(&self) -> Option<i32> {
            std::fs::read_to_string(self.dir.join("fpm.pid"))
                .ok()?
                .trim()
                .parse()
                .ok()
        }
    }

    impl Drop for FpmSite {
        fn drop(&mut self) {
            kill_fpm_session(Some(&self.dir.join("fpm.pid")));
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    extern "C" {
        fn geteuid() -> u32;
    }

    fn free_port() -> u16 {
        web_server_engine::php::process::free_loopback_port().unwrap()
    }

    fn fast_policy(max_restarts: usize) -> RestartPolicy {
        RestartPolicy {
            initial_backoff: Duration::from_millis(50),
            max_backoff: Duration::from_millis(200),
            max_restarts,
            window: Duration::from_secs(60),
            poll_interval: Duration::from_millis(50),
            probe_interval: Some(Duration::from_millis(500)),
            probe_strikes: 3,
        }
    }

    /// Basit HTTP GET; durum kodu ve gövde (bağlantı hatasında None).
    async fn get(port: u16, path: &str) -> Option<(u16, String)> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        // HTTP/1.0: akışlı PHP yanıtı chunked kodlanmaz; gövde doğrudan okunur.
        let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\n\r\n");
        s.write_all(req.as_bytes()).await.ok()?;
        let mut data = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut data))
            .await
            .ok()?
            .ok()?;
        let text = String::from_utf8_lossy(&data).into_owned();
        let status = text.split(' ').nth(1)?.parse().ok()?;
        let body = text.split_once("\r\n\r\n")?.1.to_owned();
        Some((status, body))
    }

    async fn wait_for_page(port: u16, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        while std::time::Instant::now() < deadline {
            if get(port, "/index.php").await == Some((200, "ok".into())) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    fn alive(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| {
                !s.rsplit_once(')')
                    .is_some_and(|(_, r)| r.trim_start().starts_with('Z'))
            })
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn fpm_killed_is_restarted_then_stop_exits_0() {
        if !std::path::Path::new(PHP_FPM).exists() {
            eprintln!("skipped: {PHP_FPM} not found");
            return;
        }
        let site = FpmSite::new("restart");
        let port = free_port();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(serve(
            site.options(port, site.fpm_command()),
            fast_policy(5),
            async {
                let _ = stop_rx.await;
            },
        ));
        assert!(
            wait_for_page(port, Duration::from_secs(15)).await,
            "first start"
        );
        let first = site.master_pid().expect("fpm pid file");
        // SAFETY: plain libc call; test-owned php-fpm master.
        unsafe {
            kill(first, 9);
        }
        // Statik/check uç noktası FPM yokken de çalışır.
        assert_eq!(
            get(port, "/_android_server_check").await.map(|r| r.0),
            Some(200)
        );
        // Yeni ana süreç PID dosyasını yazana dek bekle (eski çocuklar kısa süre yanıt verebilir).
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let second = loop {
            match site.master_pid() {
                Some(pid) if pid != first && alive(pid) => break pid,
                _ if std::time::Instant::now() > deadline => panic!("fpm not restarted"),
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        assert!(!alive(first), "old master reaped");
        assert!(
            wait_for_page(port, Duration::from_secs(15)).await,
            "after restart"
        );
        assert!(site.dir.join("f.sock").exists(), "same socket path");

        let _ = stop_tx.send(());
        let code = tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(code, exit::STOPPED);
        assert!(!site.dir.join("f.sock").exists(), "socket removed");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive(second), "fpm master left running");
        assert!(get(port, "/").await.is_none(), "listener closed");
    }

    #[tokio::test]
    async fn fpm_restart_budget_exhausted_exits_3() {
        if !std::path::Path::new(PHP_FPM).exists() {
            eprintln!("skipped: {PHP_FPM} not found");
            return;
        }
        let site = FpmSite::new("budget");
        let port = free_port();
        let task = tokio::spawn(serve(
            site.options(port, site.fpm_command()),
            fast_policy(2),
            std::future::pending(),
        ));
        assert!(wait_for_page(port, Duration::from_secs(15)).await);
        // Ayar dosyası bozulunca her yeniden başlatma başarısız olur.
        std::fs::write(site.dir.join("fpm.conf"), "[global]\nbroken = = =\n").unwrap();
        let pid = site.master_pid().unwrap();
        // SAFETY: plain libc call; test-owned php-fpm master.
        unsafe {
            kill(pid, 9);
        }
        let code = tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("must give up")
            .unwrap()
            .unwrap();
        assert_eq!(code, exit::PHP_RESTART_BUDGET);
        assert!(get(port, "/").await.is_none(), "listener closed");
    }

    #[tokio::test]
    async fn port_in_use_exits_4_before_spawning_php() {
        let site = FpmSite::new("busy");
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = busy.local_addr().unwrap().port();
        let marker = site.dir.join("spawned");
        let command = vec![
            OsString::from("/bin/sh"),
            "-c".into(),
            format!("touch '{}'; sleep 30", marker.display()).into(),
        ];
        let code = serve(
            site.options(port, command),
            fast_policy(1),
            std::future::pending(),
        )
        .await
        .unwrap();
        assert_eq!(code, exit::PORT_IN_USE);
        assert!(
            !marker.exists(),
            "PHP must not be spawned when the port is taken"
        );
    }

    #[tokio::test]
    async fn bad_site_or_php_is_startup_error() {
        let site = FpmSite::new("bad");
        let mut options = site.options(free_port(), args(&["/bin/false"]));
        let err = serve(options, fast_policy(1), std::future::pending())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("PHP-FPM could not start"), "{err}");
        options = site.options(free_port(), args(&["/bin/false"]));
        options.site = site.dir.join("missing");
        assert!(serve(options, fast_policy(1), std::future::pending())
            .await
            .is_err());
    }
}
