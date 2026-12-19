//! P5.QA: iki site AYNI ANDA, gerçek php-cgi ile. Her site ayrı süreç/port/klasör olarak
//! çalışır (üretimde ayrı runner süreçleri); burada aynı kopyalar süreç içinde kurulur.
//! php-cgi yoksa test atlanır.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http::serve_listener;
use web_server_engine::php::process::{free_loopback_port, php_cgi_command};
use web_server_engine::php::{FastCgiPool, PhpWorkers};

fn php_cgi() -> Option<PathBuf> {
    [
        std::env::var_os("PHP_CGI").map(PathBuf::from),
        Some(PathBuf::from("/usr/bin/php-cgi")),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.is_file())
}

struct Site {
    addr: std::net::SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    server: Option<JoinHandle<std::io::Result<()>>>,
    workers: PhpWorkers,
    root: PathBuf,
    run: PathBuf,
}

impl Site {
    async fn start(base: &Path, id: &str, php: &Path, allowed_host: Option<&str>) -> Self {
        let root = base.join(format!("{id}-www"));
        let run = base.join(format!("{id}-run"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(run.join("sessions")).unwrap();
        std::fs::write(root.join("kimlik.css"), format!("site={id}")).unwrap();
        std::fs::write(
            root.join("index.php"),
            format!(
                "<?php session_start(); $_SESSION['n'] = ($_SESSION['n'] ?? 0) + 1; \
                 echo '{id} n=' . $_SESSION['n'] . ' path=' . session_save_path();"
            ),
        )
        .unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let php_addr = ([127, 0, 0, 1], free_loopback_port().unwrap()).into();
        let endpoint = FastCgiEndpoint::Tcp(php_addr);
        let mut command = php_cgi_command(php, php_addr, 1).unwrap();
        command.arg("-d").arg(format!(
            "session.save_path={}",
            run.join("sessions").display()
        ));
        let workers = PhpWorkers::spawn(command, endpoint.clone(), Duration::from_secs(15))
            .await
            .unwrap();
        let limits = Limits::default();
        let pool = FastCgiPool::new(
            endpoint,
            1,
            limits.php_timeout,
            limits.max_php_response_bytes,
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = ServerConfig {
            bind: addr,
            document_root: root.clone(),
            php_document_root: root.to_string_lossy().into_owned(),
            windows_paths: cfg!(windows),
            limits,
            trusted_proxy_headers: false,
            allowed_host: allowed_host.map(str::to_owned),
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_listener(listener, config, Arc::new(pool), async {
            let _ = stopped.await;
        }));
        Self {
            addr,
            stop: Some(stop),
            server: Some(server),
            workers,
            root,
            run,
        }
    }

    /// Bu siteyi durdurur (kapatma ya da çökme benzetimi): dinleyici ve PHP işçileri gider.
    async fn stop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.server.take().unwrap().await.unwrap().unwrap();
        self.workers.stop().unwrap();
    }
}

async fn get(addr: std::net::SocketAddr, path: &str, host: &str, cookie: Option<&str>) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let cookie = cookie
        .map(|c| format!("Cookie: {c}\r\n"))
        .unwrap_or_default();
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n{cookie}Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut out))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

fn session_cookie(reply: &str) -> String {
    reply
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with("set-cookie: ")
                .then(|| l[12..].to_owned())
        })
        .and_then(|c| c.split(';').next().map(str::to_owned))
        .expect("session cookie")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_sites_run_together_without_leaking() {
    let Some(php) = php_cgi() else {
        eprintln!("skipped: php-cgi not installed");
        return;
    };
    let base = std::env::temp_dir().join(format!("multi-site-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut a = Site::start(&base, "a", &php, Some("a.example")).await;
    let mut b = Site::start(&base, "b", &php, Some("b.example")).await;
    assert_ne!(a.addr.port(), b.addr.port());

    // Her site kendi içeriğini verir; site klasörleri karışmaz.
    let a_id = get(a.addr, "/kimlik.css", "a.example", None).await;
    let b_id = get(b.addr, "/kimlik.css", "b.example", None).await;
    assert!(
        a_id.ends_with("site=a") && b_id.ends_with("site=b"),
        "{a_id}{b_id}"
    );

    // Route/Host uyuşmazlığı: A'nın adı B'ye, B'nin adı A'ya gelirse reddedilir (içerik sızmaz).
    let wrong_b = get(b.addr, "/kimlik.css", "a.example", None).await;
    assert!(
        wrong_b.starts_with("HTTP/1.1 421") && !wrong_b.contains("site="),
        "{wrong_b}"
    );
    let wrong_a = get(a.addr, "/index.php", "b.example", None).await;
    assert!(
        wrong_a.starts_with("HTTP/1.1 421") && !wrong_a.contains("n="),
        "{wrong_a}"
    );

    // Oturum ayrımı: A'nın çerezi B'de geçersizdir; sayaçlar bağımsız artar.
    let a1 = get(a.addr, "/index.php", "a.example", None).await;
    assert!(a1.contains("a n=1"), "{a1}");
    let a_cookie = session_cookie(&a1);
    let a2 = get(a.addr, "/index.php", "a.example", Some(&a_cookie)).await;
    assert!(a2.contains("a n=2"), "{a2}");
    let b_with_a_cookie = get(b.addr, "/index.php", "b.example", Some(&a_cookie)).await;
    assert!(
        b_with_a_cookie.contains("b n=1"),
        "A oturumu B'ye sızdı: {b_with_a_cookie}"
    );
    let a_sessions = std::fs::read_dir(a.run.join("sessions")).unwrap().count();
    let b_sessions = std::fs::read_dir(b.run.join("sessions")).unwrap().count();
    assert_eq!(
        (a_sessions, b_sessions),
        (1, 1),
        "oturum dosyaları ayrı klasörlerde"
    );

    // A durunca B hizmet vermeye devam eder; A'nın portu kapanır.
    a.stop().await;
    assert!(TcpStream::connect(a.addr).await.is_err(), "A kapandı");
    let b_after = get(b.addr, "/index.php", "b.example", None).await;
    assert!(
        b_after.starts_with("HTTP/1.1 200") && b_after.contains("b n="),
        "{b_after}"
    );

    b.stop().await;
    for site in [&a, &b] {
        let _ = std::fs::remove_dir_all(&site.root);
    }
    let _ = std::fs::remove_dir_all(&base);
}
