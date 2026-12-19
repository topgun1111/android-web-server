//! Uçtan uca: Rust HTTP sunucusu -> gerçek php-cgi (FastCGI) -> istemci.
//! php-cgi yoksa (ör. bazı CI makineleri) test atlanır.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use web_server_engine::config::{FastCgiEndpoint, Limits, ServerConfig};
use web_server_engine::http::serve_listener;
use web_server_engine::php::process::{free_loopback_port, php_cgi_command};
use web_server_engine::php::{FastCgiPool, PhpWorkers};

fn php_cgi() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("PHP_CGI").map(PathBuf::from),
        Some(PathBuf::from("/usr/bin/php-cgi")),
    ];
    candidates.into_iter().flatten().find(|p| p.is_file())
}

fn site(dir: &Path) {
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::create_dir_all(dir.join("css")).unwrap();
    std::fs::write(dir.join("data/secret.json"), "{}").unwrap();
    std::fs::write(dir.join("css/app.css"), "body{color:red}").unwrap();
    std::fs::write(
        dir.join("index.php"),
        "<?php session_start(); $_SESSION['n'] = ($_SESSION['n'] ?? 0) + 1; echo 'n=' . $_SESSION['n'];",
    )
    .unwrap();
    std::fs::write(
        dir.join("save.php"),
        "<?php echo $_SERVER['SCRIPT_NAME'] . ' ' . ($_POST['v'] ?? '');",
    )
    .unwrap();
    std::fs::write(
        dir.join("login.php"),
        "<?php setcookie('a','1'); setcookie('b','2'); header('Location: /'); ",
    )
    .unwrap();
}

async fn get(addr: std::net::SocketAddr, raw: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut out))
        .await
        .unwrap()
        .unwrap();
    // Decode wire chunk framing while retaining the raw header assertions.
    let Some(split) = out.windows(4).position(|w| w == b"\r\n\r\n") else {
        return String::from_utf8_lossy(&out).into_owned();
    };
    let head = String::from_utf8_lossy(&out[..split + 4]);
    if !head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        return String::from_utf8_lossy(&out).into_owned();
    }
    let mut body = &out[split + 4..];
    let mut decoded = Vec::new();
    loop {
        let end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .expect("chunk header");
        let length = usize::from_str_radix(std::str::from_utf8(&body[..end]).unwrap(), 16).unwrap();
        if length == 0 {
            break;
        }
        body = &body[end + 2..];
        decoded.extend_from_slice(&body[..length]);
        assert_eq!(&body[length..length + 2], b"\r\n");
        body = &body[length + 2..];
    }
    format!("{head}{}", String::from_utf8_lossy(&decoded))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rust_http_to_real_php_cgi() {
    let Some(php) = php_cgi() else {
        eprintln!("skipped: php-cgi not installed");
        return;
    };
    let root = std::env::temp_dir().join(format!("e2e-site-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    site(&root);
    let root = std::fs::canonicalize(&root).unwrap();

    let php_addr = ([127, 0, 0, 1], free_loopback_port().unwrap()).into();
    let endpoint = FastCgiEndpoint::Tcp(php_addr);
    let mut workers = PhpWorkers::spawn(
        php_cgi_command(&php, php_addr, 2).unwrap(),
        endpoint.clone(),
        Duration::from_secs(15),
    )
    .await
    .unwrap();
    let limits = Limits::default();
    let pool = FastCgiPool::new(
        endpoint,
        2,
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
        allowed_host: None,
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_listener(listener, config, Arc::new(pool), async {
        let _ = stopped.await;
    }));

    let close = "Connection: close\r\n\r\n";
    let check = get(
        addr,
        &format!("GET /_android_server_check HTTP/1.1\r\nHost: x\r\n{close}"),
    )
    .await;
    assert!(check.starts_with("HTTP/1.1 200"), "{check}");
    assert!(check.contains("x-android-web-server: 1"), "{check}");

    let css = get(
        addr,
        &format!("GET /css/app.css HTTP/1.1\r\nHost: x\r\n{close}"),
    )
    .await;
    assert!(
        css.starts_with("HTTP/1.1 200")
            && css.contains("text/css")
            && css.ends_with("body{color:red}")
    );

    let blocked = get(
        addr,
        &format!("GET /data/secret.json HTTP/1.1\r\nHost: x\r\n{close}"),
    )
    .await;
    assert!(blocked.starts_with("HTTP/1.1 404"), "{blocked}");

    // Oturum: ilk istek çerez verir, çerezle gelen ikinci istek sayacı artırır.
    let first = get(addr, &format!("GET / HTTP/1.1\r\nHost: x\r\n{close}")).await;
    assert!(first.ends_with("n=1"), "{first}");
    let cookie = first
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .and_then(|c| c.split(';').next())
        .expect("session cookie")
        .to_string();
    let second = get(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n{close}"),
    )
    .await;
    assert!(second.ends_with("n=2"), "{second}");

    let body = "v=merhaba+d%C3%BCnya";
    let saved = get(
        addr,
        &format!(
            "POST /api/save HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n{close}{body}",
            body.len()
        ),
    )
    .await;
    assert!(saved.ends_with("/save.php merhaba dünya"), "{saved}");

    let login = get(
        addr,
        &format!("GET /login.php HTTP/1.1\r\nHost: x\r\n{close}"),
    )
    .await;
    assert!(login.starts_with("HTTP/1.1 302"), "{login}");
    assert_eq!(login.matches("set-cookie:").count(), 2, "{login}");

    let _ = stop.send(());
    server.await.unwrap().unwrap();
    workers.stop().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
