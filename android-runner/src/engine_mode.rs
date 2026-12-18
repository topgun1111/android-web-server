//! Rust motoru modu: Rust 127.0.0.1:PORT dinler, statik dosyaları kendisi verir,
//! PHP sayfalarını PRoot içindeki php-fpm84'e (özel Unix soketi) FastCGI ile gönderir.
//!
//! Kullanım:
//! libwebserver_runner.so --engine --listen 127.0.0.1:PORT --site HOST_DIR --php-root /site
//!     --fpm-socket HOST_SOCK [--fpm-log HOST_LOG] [--workers N] [--exit-on-stdin-eof]
//!     -- PROOT_KOMUTU... php-fpm84 -F -R -y CONF
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::oneshot;
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http;
use web_server_engine::php::{FastCgiPool, PhpWorkers};

/// FPM'in soketi açması için en uzun bekleme (yavaş telefonlarda PRoot açılışı uzun sürebilir).
const FPM_READY_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_WORKERS: usize = 64;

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
    pub exit_on_stdin_eof: bool,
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
    let mut workers = 4;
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
            "--workers" => {
                workers = text()?
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_WORKERS).contains(n))
                    .ok_or_else(|| invalid("--workers must be 1..64"))?;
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
        exit_on_stdin_eof,
        command,
    })
}

pub fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let options = parse(args)?;
    // Smoke testi ve Java bu satırı arar.
    eprintln!("AWS_RUST_RUNNER=started");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve(options));
    // stdin okuyan iş parçacığını beklemeden kapat.
    runtime.shutdown_background();
    // Grupta kalan PRoot/FPM süreçlerini temizle (Java da grubu ayrıca öldürür).
    kill_own_group_except_self();
    result
}

enum Stop {
    Signal,
    StdinClosed,
    FpmExited,
    Server(io::Result<()>),
}

async fn serve(options: Options) -> io::Result<ExitCode> {
    let site = options.site.canonicalize()?;
    if !site.is_dir() {
        return Err(invalid("--site is not a directory"));
    }
    // SIGKILL sonrası kalan eski soket FPM'in bind etmesini engeller.
    let _ = std::fs::remove_file(&options.fpm_socket);
    kill_fpm_session(options.fpm_pid.as_deref());

    let mut command = Command::new(&options.command[0]);
    command.args(&options.command[1..]);
    rejoin_parent_group(&mut command);
    let endpoint = FastCgiEndpoint::Unix(options.fpm_socket.clone());
    let mut tail = options
        .fpm_log
        .as_ref()
        .map(|path| LogTail::new(path.clone()));
    let mut workers = match PhpWorkers::spawn(command, endpoint.clone(), FPM_READY_TIMEOUT).await {
        Ok(workers) => workers,
        Err(error) => {
            if let Some(tail) = tail.as_mut() {
                tail.forward();
            }
            return Err(io::Error::new(
                error.kind(),
                format!("PHP-FPM could not start: {error}"),
            ));
        }
    };

    let listener = match TcpListener::bind(options.listen).await {
        Ok(listener) => listener,
        Err(error) => {
            let _ = workers.stop();
            kill_fpm_session(options.fpm_pid.as_deref());
            return Err(io::Error::new(
                error.kind(),
                format!("cannot listen on {}: {error}", options.listen),
            ));
        }
    };
    let limits = Limits::default();
    let pool = FastCgiPool::new(
        endpoint,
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
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let mut server = tokio::spawn(http::serve_listener(
        listener,
        config,
        Arc::new(pool),
        async {
            let _ = stop_rx.await;
        },
    ));
    // Java hazır durumunu bu satırla anlar.
    eprintln!("AWS_RUST_HTTP=ready");

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let stdin_closed = stdin_eof(options.exit_on_stdin_eof);
    let stop = tokio::select! {
        _ = sigterm.recv() => Stop::Signal,
        _ = sigint.recv() => Stop::Signal,
        _ = stdin_closed => Stop::StdinClosed,
        _ = watch_fpm(&mut workers, tail.as_mut()) => Stop::FpmExited,
        result = &mut server => Stop::Server(result.unwrap_or_else(|e| Err(io::Error::other(e)))),
    };

    if !matches!(stop, Stop::Server(_)) {
        let _ = stop_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(12), &mut server).await;
    }
    let _ = workers.stop();
    kill_fpm_session(options.fpm_pid.as_deref());
    if let Some(tail) = tail.as_mut() {
        tail.forward();
    }
    match stop {
        Stop::Signal => Ok(ExitCode::SUCCESS),
        Stop::StdinClosed => {
            eprintln!("AWS_RUST_ENGINE=stdin closed, stopping");
            Ok(ExitCode::SUCCESS)
        }
        Stop::FpmExited => {
            eprintln!("AWS_RUST_ENGINE=php-fpm exited unexpectedly");
            Ok(ExitCode::from(3))
        }
        Stop::Server(Ok(())) => Ok(ExitCode::SUCCESS),
        Stop::Server(Err(error)) => Err(io::Error::new(
            error.kind(),
            format!("HTTP server stopped: {error}"),
        )),
    }
}

/// FPM ana süreci ölünce döner; bu arada FPM günlüğünü stderr'e aktarır.
async fn watch_fpm(workers: &mut PhpWorkers, mut tail: Option<&mut LogTail>) {
    loop {
        if let Some(tail) = tail.as_deref_mut() {
            tail.forward();
        }
        if !workers.is_alive() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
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
            "--exit-on-stdin-eof",
            "--",
            "proot",
            "--workers",
            "php-fpm84",
        ]))
        .unwrap();
        assert_eq!(options.listen.to_string(), "127.0.0.1:8090");
        assert_eq!(options.workers, 4);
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
        assert!(parse(args(&with_cmd)).is_ok());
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
}
