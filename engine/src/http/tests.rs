//! Gerçek TCP istemcisiyle uçtan uca testler (sahte PhpBackend + geçici site klasörü).
use super::*;
use crate::config::Limits;
use crate::php::{PhpFuture, PhpResponse};
use std::fs;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Davranışı script_name'e göre değişen sahte PHP.
struct FakePhp;

impl PhpBackend for FakePhp {
    fn handle(&self, r: PhpRequest) -> PhpFuture<'_> {
        Box::pin(async move {
            let ok = |headers: Vec<(&str, &str)>, body: String| PhpResponse {
                status: 200,
                headers: headers
                    .into_iter()
                    .map(|(n, v)| (n.to_owned(), v.as_bytes().to_vec()))
                    .collect(),
                body: Bytes::from(body),
            };
            match r.script_name.as_str() {
                "/cookies.php" => Ok(PhpResponse {
                    status: 201,
                    ..ok(
                        vec![
                            ("Set-Cookie", "a=1; Path=/"),
                            ("Connection", "close"),
                            ("Transfer-Encoding", "chunked"),
                            ("Set-Cookie", "b=2; HttpOnly"),
                            ("X-Custom", "yes"),
                        ],
                        "cookies".into(),
                    )
                }),
                "/down.php" => Err(PhpError::Unavailable("connect refused".into())),
                "/bad.php" => Err(PhpError::BadResponse("garbage".into())),
                "/timeout.php" => Err(PhpError::Timeout),
                "/hang.php" => std::future::pending().await,
                "/slow.php" => {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    Ok(ok(vec![("Content-Type", "text/plain")], "slow".into()))
                }
                _ => {
                    if r.script_name == "/echo.php" {
                        let mut out = format!("remote={}\n", r.remote.ip());
                        for (n, v) in &r.headers {
                            out.push_str(&format!("{n}: {}\n", String::from_utf8_lossy(v)));
                        }
                        return Ok(ok(vec![("X-Frame-Options", "DENY")], out));
                    }
                    let headers: Vec<String> = r.headers.iter().map(|(n, _)| n.clone()).collect();
                    Ok(ok(
                        vec![("Content-Type", "text/plain")],
                        format!(
                            "method={}\nuri={}\nquery={}\nscript={}\nfile={}\nroot={}\nheaders={}\nbody={}",
                            r.method,
                            r.request_uri,
                            r.query,
                            r.script_name,
                            r.script_filename,
                            r.document_root,
                            headers.join(","),
                            String::from_utf8_lossy(&r.body)
                        ),
                    ))
                }
            }
        })
    }
}

struct Server {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<io::Result<()>>>,
    dir: PathBuf,
}

impl Server {
    async fn start(name: &str, tune: impl FnOnce(&mut Limits)) -> Self {
        Self::start_full(name, tune, false, Tuning::default()).await
    }

    /// P5: Host'a bağlı site.
    async fn start_host(name: &str, host: &str) -> Self {
        Self::start_inner(
            name,
            |_| {},
            false,
            Tuning::default(),
            Some(host.to_owned()),
        )
        .await
    }

    async fn start_full(
        name: &str,
        tune: impl FnOnce(&mut Limits),
        trusted_proxy_headers: bool,
        tuning: Tuning,
    ) -> Self {
        Self::start_inner(name, tune, trusted_proxy_headers, tuning, None).await
    }

    async fn start_inner(
        name: &str,
        tune: impl FnOnce(&mut Limits),
        trusted_proxy_headers: bool,
        tuning: Tuning,
        allowed_host: Option<String>,
    ) -> Self {
        let dir = std::env::temp_dir().join(format!("http-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let site = dir.join("site");
        fs::create_dir_all(site.join("data")).unwrap();
        for f in [
            "index.php",
            "save.php",
            "homework.php",
            "portal.php",
            "cookies.php",
            "down.php",
            "bad.php",
            "timeout.php",
            "hang.php",
            "slow.php",
            "echo.php",
            "data/x.json",
        ] {
            fs::write(site.join(f), b"<?php").unwrap();
        }
        fs::write(site.join("style.css"), b"body{color:red}").unwrap();
        fs::write(site.join("empty.css"), b"").unwrap();
        // Birden çok parça gerektiren büyük dosya.
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(site.join("big.pdf"), &big).unwrap();

        let mut limits = Limits {
            php_timeout: Duration::from_secs(5),
            ..Limits::default()
        };
        tune(&mut limits);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = ServerConfig {
            bind: addr,
            document_root: site,
            php_document_root: "/site/".into(),
            windows_paths: false,
            limits,
            trusted_proxy_headers,
            allowed_host,
        };
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(serve_tuned(
            listener,
            config,
            Arc::new(FakePhp),
            async {
                let _ = rx.await;
            },
            tuning,
        ));
        Self {
            addr,
            stop: Some(tx),
            task: Some(task),
            dir,
        }
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        let _ = self.stop.take().unwrap().send(());
        self.task.take().unwrap().await.unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.all(name).into_iter().next()
    }
    fn all(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Ham HTTP/1.1 isteği gönderir (Connection: close), yanıtı sonuna kadar okur.
async fn raw(addr: SocketAddr, request: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).await.unwrap();
    parse(&data)
}

fn parse(data: &[u8]) -> Reply {
    let split = data
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("complete head");
    let head = String::from_utf8(data[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|l| {
            let (n, v) = l.split_once(':').unwrap();
            (n.to_owned(), v.trim().to_owned())
        })
        .collect();
    Reply {
        status,
        headers,
        body: data[split + 4..].to_vec(),
    }
}

async fn req(addr: SocketAddr, method: &str, target: &str) -> Reply {
    raw(
        addr,
        format!("{method} {target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
}

#[tokio::test]
async fn static_get_head_404_405() {
    let mut s = Server::start("static", |_| {}).await;
    let r = req(s.addr, "GET", "/style.css").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"body{color:red}");
    assert_eq!(r.header("content-type"), Some("text/css"));
    assert_eq!(r.header("content-length"), Some("15"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(r.header("x-android-web-server"), Some("1"));
    assert!(r.header("last-modified").unwrap().ends_with(" GMT"));

    let r = req(s.addr, "HEAD", "/style.css").await;
    assert_eq!(r.status, 200);
    assert!(r.body.is_empty());
    assert_eq!(r.header("content-length"), Some("15"));

    let r = req(s.addr, "GET", "/empty.css").await;
    assert_eq!((r.status, r.body.len()), (200, 0));
    assert_eq!(r.header("content-length"), Some("0"));

    let r = req(s.addr, "GET", "/big.pdf").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), 200_000);
    assert!(r
        .body
        .iter()
        .enumerate()
        .all(|(i, &b)| b == (i % 251) as u8));

    let r = req(s.addr, "GET", "/missing.css").await;
    assert_eq!((r.status, r.text().as_str()), (404, "Not found"));
    assert_eq!(r.header("x-android-web-server"), Some("1"));

    let r = req(s.addr, "POST", "/style.css").await;
    assert_eq!(r.status, 405);
    assert_eq!(r.header("allow"), Some("GET, HEAD"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn check_endpoint() {
    let mut s = Server::start("check", |_| {}).await;
    let r = req(s.addr, "GET", "/_android_server_check").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.text(), "PHP hazır");
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(r.header("content-type"), Some("text/plain; charset=UTF-8"));
    assert_eq!(r.header("x-android-web-server"), Some("1"));
    // router.php: sorgulu ya da GET olmayan istek normal yönlendirmeye düşer.
    assert_eq!(
        req(s.addr, "GET", "/_android_server_check?x").await.status,
        404
    );
    assert_eq!(
        req(s.addr, "HEAD", "/_android_server_check").await.status,
        404
    );
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn blocked_paths_are_404() {
    let mut s = Server::start("blocked", |_| {}).await;
    for p in [
        "/data/x.json",
        "/DATA/x.json",
        "/../etc/passwd",
        "/%2e%2e/%2e%2e/etc/passwd",
        "/.env",
        "/config.php",
        "/a//b",
        "/save.php%00",
    ] {
        let r = req(s.addr, "GET", p).await;
        assert_eq!(r.status, 404, "{p}");
        assert_eq!(r.text(), "Not found");
    }
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn rewrites_reach_php() {
    let mut s = Server::start("rewrite", |_| {}).await;
    let r = req(s.addr, "GET", "/api/save?x=1&y=%20").await;
    assert_eq!(r.status, 200);
    let t = r.text();
    assert!(t.contains("script=/save.php\n"), "{t}");
    assert!(t.contains("file=/site/save.php\n"), "{t}");
    assert!(t.contains("root=/site/\n"), "{t}");
    assert!(t.contains("uri=/api/save?x=1&y=%20\n"), "{t}");
    assert!(t.contains("query=x=1&y=%20\n"), "{t}");

    let t = req(s.addr, "GET", "/5b/hmwrk/abcdefghABCDEFGH/")
        .await
        .text();
    assert!(t.contains("script=/homework.php\n"), "{t}");
    let t = req(s.addr, "GET", "/").await.text();
    assert!(t.contains("script=/index.php\n"), "{t}");
    // PHP her metodu alır.
    let t = req(s.addr, "DELETE", "/save.php").await.text();
    assert!(t.contains("method=DELETE\n"), "{t}");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn post_body_and_headers_arrive() {
    let mut s = Server::start("post", |_| {}).await;
    let r = raw(
        s.addr,
        b"POST /save.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-Test: 1\r\nCookie: a=1\r\nCookie: b=2\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\n\r\nname=G%C3%B6",
    )
    .await;
    let t = r.text();
    assert_eq!(r.status, 200);
    assert!(t.contains("method=POST\n"), "{t}");
    assert!(t.ends_with("body=name=G%C3%B6"), "{t}");
    assert!(t.contains("x-test"), "{t}");
    assert!(t.contains("cookie,cookie"), "{t}");

    // Chunked gövde de toplanır.
    let r = raw(
        s.addr,
        b"POST /save.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
    )
    .await;
    assert!(r.text().ends_with("body=abcde"), "{}", r.text());
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn oversize_body_is_413() {
    let mut s = Server::start("413", |l| l.max_body_bytes = 1024).await;
    let r = raw(
        s.addr,
        b"POST /save.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 2000\r\n\r\n",
    )
    .await;
    assert_eq!(r.status, 413);
    assert_eq!(r.header("x-android-web-server"), Some("1"));

    // Content-Length olmadan (chunked) sınır aşımı.
    let mut request =
        b"POST /save.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n800\r\n".to_vec();
    request.extend(vec![b'a'; 0x800]);
    request.extend(b"\r\n0\r\n\r\n");
    assert_eq!(raw(s.addr, &request).await.status, 413);

    // Sınırın altı geçer.
    let mut request =
        b"POST /save.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 1024\r\n\r\n"
            .to_vec();
    request.extend(vec![b'a'; 1024]);
    assert_eq!(raw(s.addr, &request).await.status, 200);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn php_headers_mapped() {
    let mut s = Server::start("cookies", |_| {}).await;
    let r = req(s.addr, "GET", "/cookies.php").await;
    assert_eq!(r.status, 201);
    assert_eq!(r.all("set-cookie"), vec!["a=1; Path=/", "b=2; HttpOnly"]);
    assert_eq!(r.header("x-custom"), Some("yes"));
    assert_eq!(r.header("transfer-encoding"), None);
    // Varsayılan içerik türü ve gövde.
    assert_eq!(r.header("content-type"), Some("text/html; charset=UTF-8"));
    assert_eq!(r.header("content-length"), Some("7"));
    assert_eq!(r.text(), "cookies");
    assert_eq!(r.header("x-android-web-server"), Some("1"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn php_errors_mapped() {
    let mut s = Server::start("errors", |l| l.php_timeout = Duration::from_millis(300)).await;
    assert_eq!(req(s.addr, "GET", "/down.php").await.status, 502);
    assert_eq!(req(s.addr, "GET", "/bad.php").await.status, 502);
    assert_eq!(req(s.addr, "GET", "/timeout.php").await.status, 504);
    let started = Instant::now();
    let r = req(s.addr, "GET", "/hang.php").await;
    assert_eq!(r.status, 504);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(r.header("x-android-web-server"), Some("1"));
    // Gövde genel kalır; iç hata metni sızmaz.
    assert!(!req(s.addr, "GET", "/down.php")
        .await
        .text()
        .contains("refused"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn slow_php_does_not_block_static() {
    let mut s = Server::start("concurrency", |_| {}).await;
    let addr = s.addr;
    let slow = tokio::spawn(async move { req(addr, "GET", "/slow.php").await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    assert_eq!(req(addr, "GET", "/style.css").await.status, 200);
    assert!(started.elapsed() < Duration::from_millis(1000));
    assert!(!slow.is_finished());
    assert_eq!(slow.await.unwrap().text(), "slow");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn keep_alive_serves_multiple_requests() {
    let mut s = Server::start("keepalive", |_| {}).await;
    let mut stream = TcpStream::connect(s.addr).await.unwrap();
    stream
        .write_all(b"GET /style.css HTTP/1.1\r\nHost: x\r\n\r\nGET /empty.css HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).await.unwrap();
    let text = String::from_utf8_lossy(&data);
    assert_eq!(text.matches("HTTP/1.1 200 OK").count(), 2, "{text}");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn max_connections_queues_extra_clients() {
    let mut s = Server::start("maxconn", |l| l.max_connections = 1).await;
    // İlk bağlantı boşta açık kalır ve tek izni tutar.
    let mut idle = TcpStream::connect(s.addr).await.unwrap();
    idle.write_all(b"GET /style.css HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buf = [0u8; 512];
    let _ = idle.read(&mut buf).await.unwrap();
    let addr = s.addr;
    let second = tokio::spawn(async move { req(addr, "GET", "/style.css").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished());
    drop(idle);
    let r = tokio::time::timeout(Duration::from_secs(3), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.status, 200);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn graceful_shutdown_drains_in_flight() {
    let mut s = Server::start("shutdown", |_| {}).await;
    let addr = s.addr;
    // Boşta keep-alive bağlantısı kapanışı geciktirmemeli.
    let _idle = TcpStream::connect(addr).await.unwrap();
    let slow = tokio::spawn(async move { req(addr, "GET", "/slow.php").await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(5), s.shutdown())
        .await
        .expect("drain finished")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    let r = slow.await.unwrap();
    assert_eq!((r.status, r.text().as_str()), (200, "slow"));
    // Dinleyici kapandı.
    assert!(TcpStream::connect(addr).await.is_err());
}

#[test]
fn http_date_format() {
    assert_eq!(
        http_date(UNIX_EPOCH + Duration::from_secs(784_111_777)).unwrap(),
        "Sun, 06 Nov 1994 08:49:37 GMT"
    );
    assert_eq!(
        http_date(UNIX_EPOCH + Duration::from_secs(951_782_400)).unwrap(),
        "Tue, 29 Feb 2000 00:00:00 GMT"
    );
}

#[test]
fn request_ids_are_8_hex() {
    let a = request_id();
    assert_eq!(a.len(), 8);
    assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(a, request_id());
}

// ---- P2.2 sertleştirme ----

#[tokio::test]
async fn security_headers_on_every_response_unless_php_set_them() {
    let mut s = Server::start("sechdr", |_| {}).await;
    for target in [
        "/style.css",
        "/missing.css",
        "/save.php",
        "/_android_server_check",
    ] {
        let r = req(s.addr, "GET", target).await;
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{target}"
        );
        assert_eq!(r.header("referrer-policy"), Some("same-origin"), "{target}");
        assert_eq!(r.header("x-frame-options"), Some("SAMEORIGIN"), "{target}");
        assert_eq!(r.all("x-content-type-options").len(), 1, "{target}");
        assert_eq!(r.header("strict-transport-security"), None);
        assert_eq!(r.header("content-security-policy"), None);
    }
    // PHP kendi değerini koyduysa ezilmez.
    let r = req(s.addr, "GET", "/echo.php").await;
    assert_eq!(r.all("x-frame-options"), vec!["DENY"]);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn trace_and_connect_are_405_other_methods_reach_php() {
    let mut s = Server::start("methods", |_| {}).await;
    assert_eq!(req(s.addr, "TRACE", "/save.php").await.status, 405);
    assert_eq!(req(s.addr, "TRACE", "/style.css").await.status, 405);
    let r = raw(
        s.addr,
        b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(r.status, 405);
    for m in ["PUT", "PATCH", "OPTIONS", "PROPFIND"] {
        let t = req(s.addr, m, "/save.php").await.text();
        assert!(t.contains(&format!("method={m}\n")), "{t}");
    }
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_uri_is_414_and_headers_are_431() {
    let mut s = Server::start("limits", |l| l.max_header_bytes = 16 * 1024).await;
    let ok = format!("/save.php?{}", "a".repeat(8000));
    assert_eq!(req(s.addr, "GET", &ok).await.status, 200);
    let long = format!("/save.php?{}", "a".repeat(8200));
    let r = req(s.addr, "GET", &long).await;
    assert_eq!(r.status, 414);
    assert_eq!(r.header("x-android-web-server"), Some("1"));

    // Toplam başlık boyutu sınırı.
    let big = format!(
        "GET /style.css HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-Big: {}\r\n\r\n",
        "b".repeat(20 * 1024)
    );
    assert_eq!(raw(s.addr, big.as_bytes()).await.status, 431);

    // 100'den fazla başlık.
    let mut many = String::from("GET /style.css HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    for i in 0..120 {
        many.push_str(&format!("X-H{i}: 1\r\n"));
    }
    many.push_str("\r\n");
    assert_eq!(raw(s.addr, many.as_bytes()).await.status, 431);
    // Sınırın altı çalışır.
    let mut fine = String::from("GET /style.css HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    for i in 0..90 {
        fine.push_str(&format!("X-H{i}: 1\r\n"));
    }
    fine.push_str("\r\n");
    assert_eq!(raw(s.addr, fine.as_bytes()).await.status, 200);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn nul_and_encoded_nul_paths_rejected() {
    let mut s = Server::start("nul", |_| {}).await;
    for p in [
        "/save.php%00",
        "/save.php%00.css",
        "/%00/save.php",
        "/style.css%00",
    ] {
        assert_eq!(req(s.addr, "GET", p).await.status, 404, "{p}");
    }
    // Ham NUL baytı: ayrıştırıcı reddeder (400), asla 200 değil.
    let r = raw(
        s.addr,
        b"GET /save.php\0 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(r.status, 400);
    s.shutdown().await.unwrap();
}

const SPOOF: &[u8] = b"GET /echo.php HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-Forwarded-For: 6.6.6.6\r\nX-Forwarded-Proto: https\r\nX-Forwarded-Host: evil\r\nForwarded: for=6.6.6.6\r\nX-Real-IP: 6.6.6.6\r\nCF-Connecting-IP: 6.6.6.6\r\nX-Other: kept\r\n\r\n";

#[tokio::test]
async fn forwarded_headers_stripped_by_default() {
    let mut s = Server::start("spoof", |_| {}).await;
    let t = raw(s.addr, SPOOF).await.text();
    assert!(t.contains("remote=127.0.0.1\n"), "{t}");
    assert!(t.contains("x-other: kept\n"), "{t}");
    assert!(!t.contains("6.6.6.6"), "{t}");
    assert!(!t.contains("x-forwarded"), "{t}");
    assert!(!t.contains("evil"), "{t}");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn trusted_proxy_keeps_headers_and_sets_remote_from_cf() {
    let mut s = Server::start_full("trusted", |_| {}, true, Tuning::default()).await;
    let t = raw(s.addr, SPOOF).await.text();
    assert!(t.contains("remote=6.6.6.6\n"), "{t}");
    assert!(t.contains("x-forwarded-for: 6.6.6.6\n"), "{t}");
    assert!(t.contains("cf-connecting-ip: 6.6.6.6\n"), "{t}");
    s.shutdown().await.unwrap();
}

#[test]
fn trusted_proxy_ignored_for_non_loopback_peer() {
    let mut headers = hyper::HeaderMap::new();
    headers.insert("cf-connecting-ip", HeaderValue::from_static("6.6.6.6"));
    headers.insert("x-forwarded-for", HeaderValue::from_static("6.6.6.6"));
    let lan: SocketAddr = "192.168.1.20:5000".parse().unwrap();
    let (list, remote) = php_headers(&headers, lan, true);
    assert!(list.is_empty());
    assert_eq!(remote, lan);
    // Bozuk CF değeri: gerçek eş kalır.
    let mut bad = hyper::HeaderMap::new();
    bad.insert("cf-connecting-ip", HeaderValue::from_static("not-an-ip"));
    let lo: SocketAddr = "127.0.0.1:5000".parse().unwrap();
    assert_eq!(php_headers(&bad, lo, true).1, lo);
}

fn short(header_read: Duration) -> Tuning {
    Tuning {
        header_read_timeout: header_read,
        write_stall_timeout: Duration::from_millis(500),
        ..Tuning::default()
    }
}

#[tokio::test]
async fn slow_header_client_is_dropped() {
    let mut s = Server::start_full(
        "slowloris",
        |_| {},
        false,
        short(Duration::from_millis(600)),
    )
    .await;
    let mut stream = TcpStream::connect(s.addr).await.unwrap();
    let started = Instant::now();
    // Saniyede bir bayt (testte 150 ms'de bir): başlık hiç bitmez.
    let request = b"GET /style.css HTTP/1.1\r\nHost: x\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaa";
    let mut closed = false;
    for b in request {
        if stream.write_all(&[*b]).await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        if started.elapsed() > Duration::from_secs(3) {
            break;
        }
    }
    if !closed {
        let mut buf = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf)).await;
        closed = matches!(read, Ok(Ok(_)) | Ok(Err(_)));
    }
    assert!(closed, "slow client must be disconnected");
    assert!(started.elapsed() < Duration::from_secs(4));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn idle_keep_alive_is_closed() {
    let mut s = Server::start_full("idle", |_| {}, false, short(Duration::from_millis(400))).await;
    let mut stream = TcpStream::connect(s.addr).await.unwrap();
    stream
        .write_all(b"GET /style.css HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buf = Vec::new();
    // Yanıt gelir, sonra bağlantı boşta kalınca sunucu kapatır (EOF).
    let read = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "idle keep-alive not closed");
    assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 200"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn client_that_stops_reading_is_dropped() {
    let mut s = Server::start_full("stall", |_| {}, false, short(Duration::from_secs(5))).await;
    // Büyük yanıtı iste ama hiç okuma: soket tamponları dolar, yazma ilerlemez.
    let big: Vec<u8> = vec![b'z'; 32 * 1024 * 1024];
    fs::write(s.dir.join("site/huge.pdf"), &big).unwrap();
    let stream = std::net::TcpStream::connect(s.addr).unwrap();
    use std::io::Write as _;
    (&stream)
        .write_all(b"GET /huge.pdf HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    // Sunucu ~0,5 sn sonra vazgeçer; kapanış bağlantıyı (ve izni) bırakır.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(4), s.shutdown())
        .await
        .expect("stalled connection must not block drain")
        .unwrap();
    // Boşaltma 10 sn beklemeden bitti: bağlantı zaten kapanmıştı.
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(stream);
}

#[tokio::test]
async fn per_ip_cap_skips_loopback_and_limits_others() {
    let s = Server::start_full(
        "perip",
        |_| {},
        false,
        Tuning {
            max_connections_per_ip: 1,
            ..Tuning::default()
        },
    )
    .await;
    // Loopback sınırsız: iki açık bağlantı da hizmet alır.
    let _a = TcpStream::connect(s.addr).await.unwrap();
    assert_eq!(req(s.addr, "GET", "/style.css").await.status, 200);
    // Doğrudan sayaç: loopback dışı IP'de ikinci yuva verilmez, ilki bırakılınca açılır.
    let state = Arc::new(State {
        config: ServerConfig {
            bind: s.addr,
            document_root: s.dir.clone(),
            php_document_root: String::new(),
            windows_paths: false,
            limits: Limits::default(),
            trusted_proxy_headers: false,
            allowed_host: None,
        },
        php: Arc::new(FakePhp),
        tuning: Tuning {
            max_connections_per_ip: 1,
            ..Tuning::default()
        },
        per_ip: Mutex::new(HashMap::new()),
        bots: crate::bots::Bots::default(),
        root: s.dir.clone(),
        php_admission: Arc::new(Semaphore::new(32)),
        upload_budget: Arc::new(Semaphore::new(128)),
    });
    let ip: IpAddr = "10.0.0.5".parse().unwrap();
    let first = IpSlot::take(&state, ip).unwrap();
    assert!(IpSlot::take(&state, ip).is_none());
    assert!(IpSlot::take(&state, "10.0.0.6".parse().unwrap()).is_some());
    drop(first);
    assert!(IpSlot::take(&state, ip).is_some());
    assert!(matches!(
        IpSlot::take(&state, "127.0.0.1".parse().unwrap()),
        Some(None)
    ));
}

#[tokio::test]
async fn php_admission_rejects_overload_and_keeps_static_responsive() {
    let mut s = Server::start("php-admission", |l| l.max_pending_php = 1).await;
    let addr = s.addr;
    let slow = tokio::spawn(async move { req(addr, "GET", "/slow.php").await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let excess = req(addr, "GET", "/save.php").await;
    assert_eq!(excess.status, 503);
    assert_eq!(excess.header("retry-after"), Some("1"));
    assert_eq!(req(addr, "GET", "/style.css").await.status, 200);
    assert_eq!(slow.await.unwrap().status, 200);
    assert_eq!(req(addr, "GET", "/save.php").await.status, 200);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn static_validators_and_ranges_over_http() {
    let mut s = Server::start("validators", |_| {}).await;
    let response = req(s.addr, "GET", "/style.css").await;
    let etag = response.header("etag").unwrap();
    let revalidated = raw(s.addr, format!("GET /style.css HTTP/1.1\r\nHost: x\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n").as_bytes()).await;
    assert_eq!(revalidated.status, 304);
    assert!(revalidated.body.is_empty());
    let part = raw(
        s.addr,
        b"GET /big.pdf HTTP/1.1\r\nHost: x\r\nRange: bytes=10-19\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range"), Some("bytes 10-19/200000"));
    assert_eq!(part.body, (10u8..20).collect::<Vec<_>>());
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn dynamic_compression_respects_all_cache_control_fields() {
    let mut request_headers = hyper::HeaderMap::new();
    request_headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    for restrictive in ["private", "no-store", "no-cache", "no-transform"] {
        let original = Bytes::from(vec![b'x'; 4096]);
        let mut response = Response::new(ResBody::full(original.clone()));
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        headers.append(header::CACHE_CONTROL, HeaderValue::from_static("public"));
        headers.append(header::CACHE_CONTROL, HeaderValue::from_static(restrictive));
        let response = maybe_compress_public_php(
            &Method::GET,
            "/public.php",
            false,
            &request_headers,
            response,
        )
        .await;
        assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            original
        );
    }
}

/// `X-Compress: ok` opt-in: özel/oturumlu/sorgulu sayfa sıkışır; işaret istemciye sızmaz;
/// işaretsiz, hassas yol, no-transform, Range ve "ok" dışı değer sıkıştırılmaz.
#[tokio::test]
async fn dynamic_compression_opt_in_header() {
    fn page(opt: Option<&'static str>, cache: &'static str) -> Response<ResBody> {
        let mut response = Response::new(ResBody::full(Bytes::from(vec![b'x'; 4096])));
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=UTF-8"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        headers.append(header::SET_COOKIE, HeaderValue::from_static("a=1"));
        if let Some(value) = opt {
            headers.insert(COMPRESS_OPT_IN_HEADER, HeaderValue::from_static(value));
        }
        response
    }
    let mut browser = hyper::HeaderMap::new();
    browser.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    browser.insert(header::COOKIE, HeaderValue::from_static("PHPSESSID=abc"));

    // Opt-in: private + cookie + query yine de sıkışır, Vary eklenir, işaret silinir.
    let r = maybe_compress_public_php(
        &Method::GET,
        "/page.php",
        true,
        &browser,
        page(Some("ok"), "private, no-store"),
    )
    .await;
    assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(r.headers()[header::VARY], "Accept-Encoding");
    assert!(!r.headers().contains_key(COMPRESS_OPT_IN_HEADER));
    assert!(r.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("no-store"));
    let body = r.into_body().collect().await.unwrap().to_bytes();
    assert!(body.len() < 100);

    // Reddedilen durumlar: gövde aynen, işaret yine de silinir.
    let mut ranged = browser.clone();
    ranged.insert(header::RANGE, HeaderValue::from_static("bytes=0-9"));
    let cases: Vec<(&str, Option<&'static str>, &str, &hyper::HeaderMap)> = vec![
        ("no opt-in", None, "/page.php", &browser),
        ("wrong value", Some("yes"), "/page.php", &browser),
        ("auth path", Some("ok"), "/auth.php", &browser),
        ("portal path", Some("ok"), "/portal.php", &browser),
        ("homework dir", Some("ok"), "/hmwrk/a.php", &browser),
        ("range request", Some("ok"), "/page.php", &ranged),
    ];
    for (name, opt, path, req_headers) in cases {
        let r = maybe_compress_public_php(
            &Method::GET,
            path,
            false,
            req_headers,
            page(opt, "private, no-store"),
        )
        .await;
        assert!(
            !r.headers().contains_key(header::CONTENT_ENCODING),
            "{name} was compressed"
        );
        assert!(!r.headers().contains_key(COMPRESS_OPT_IN_HEADER), "{name}");
        assert_eq!(
            r.into_body().collect().await.unwrap().to_bytes().len(),
            4096,
            "{name}"
        );
    }
    // no-transform ve HEAD/POST opt-in ile bile sıkışmaz.
    let r = maybe_compress_public_php(
        &Method::GET,
        "/page.php",
        false,
        &browser,
        page(Some("ok"), "private, no-transform"),
    )
    .await;
    assert!(!r.headers().contains_key(header::CONTENT_ENCODING));
    for method in [Method::HEAD, Method::POST] {
        let r = maybe_compress_public_php(
            &method,
            "/page.php",
            false,
            &browser,
            page(Some("ok"), "private"),
        )
        .await;
        assert!(!r.headers().contains_key(header::CONTENT_ENCODING));
    }
    // Küçük gövde (eşik altı) sıkışmaz ama Vary yine de doğru.
    let mut tiny = page(Some("ok"), "private");
    *tiny.body_mut() = ResBody::full(Bytes::from_static(b"hi"));
    let r = maybe_compress_public_php(&Method::GET, "/page.php", false, &browser, tiny).await;
    assert!(!r.headers().contains_key(header::CONTENT_ENCODING));
}

/// P2.QA: site klasörü çalışırken kaybolursa (depolama izni geri alındı, SD kart çıktı) sunucu
/// çökmez, yol sızdırmaz, 5xx/404 ile genel yanıt verir; klasör dönünce kendiliğinden düzelir.
#[tokio::test]
async fn site_folder_vanishing_is_survived_and_recovers() {
    let mut s = Server::start("vanish", |_| {}).await;
    let site = s.dir.join("site");
    let parked = s.dir.join("site-parked");
    assert_eq!(req(s.addr, "GET", "/style.css").await.status, 200);

    fs::rename(&site, &parked).unwrap();
    for target in ["/style.css", "/big.pdf", "/index.php", "/"] {
        let r = req(s.addr, "GET", target).await;
        assert!(
            matches!(r.status, 404 | 500 | 502 | 503),
            "{target} gave {}",
            r.status
        );
        let text = r.text();
        assert!(
            !text.contains(s.dir.to_string_lossy().as_ref()),
            "{target} leaked a host path: {text}"
        );
    }
    // Sağlık ucu dinleyicinin ayakta olduğunu söylemeye devam eder.
    assert_eq!(
        req(s.addr, "GET", "/_android_server_check").await.status,
        200
    );

    fs::rename(&parked, &site).unwrap();
    let r = req(s.addr, "GET", "/style.css").await;
    assert_eq!(
        (r.status, r.body.as_slice()),
        (200, &b"body{color:red}"[..])
    );
    s.shutdown().await.unwrap();
}

/// P3.1: sabit bir istek setinde sayaçlar doğru, aktif istek sıfıra döner, JSON içerik sızdırmaz.
#[tokio::test]
async fn telemetry_counts_a_fixed_request_set() {
    let telemetry = crate::telemetry::Telemetry::new();
    let mut s = Server::start_full(
        "telemetry",
        |_| {},
        false,
        Tuning {
            telemetry: telemetry.clone(),
            ..Tuning::default()
        },
    )
    .await;
    assert_eq!(telemetry.snapshot().p95_ms, None);
    let plan = [
        ("GET", "/style.css", 200),
        ("GET", "/style.css", 200),
        ("GET", "/index.php", 200),
        ("GET", "/portal.php", 200),
        ("GET", "/nope.txt", 404),
        ("TRACE", "/index.php", 405),
        ("GET", "/bad.php", 502),
        ("GET", "/slow.php", 200),
    ];
    for (method, target, want) in plan {
        assert_eq!(req(s.addr, method, target).await.status, want, "{target}");
    }
    let mut snapshot = telemetry.snapshot();
    for _ in 0..50 {
        if snapshot.requests_finished == plan.len() as u64 && snapshot.active_requests == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        snapshot = telemetry.snapshot();
    }
    assert_eq!(snapshot.requests_started, plan.len() as u64);
    assert_eq!(snapshot.requests_finished, plan.len() as u64);
    assert_eq!(snapshot.active_requests, 0);
    assert_eq!(
        (
            snapshot.status_2xx,
            snapshot.status_4xx,
            snapshot.status_5xx
        ),
        (5, 2, 1)
    );
    assert_eq!(snapshot.kind_static, 2);
    assert_eq!(snapshot.kind_portal, 1);
    assert_eq!(snapshot.kind_php, 3);
    assert_eq!(snapshot.kind_other, 2, "404 ve 405 'other' sayılır");
    assert_eq!(snapshot.slow, 1, "yalnızca slow.php >= 1 sn");
    assert!(snapshot.body_bytes_handed >= 2 * b"body{color:red}".len() as u64);
    assert_eq!(snapshot.dropped_samples, 0);
    let json = snapshot.to_json();
    assert!(!json.contains("style.css") && !json.contains("index.php"));
    s.shutdown().await.unwrap();
}

/// P3.2: access.log gerçek HTTP isteklerinden yazılır ve yol/sorgu/çerez/IP içermez.
#[tokio::test]
async fn access_log_has_no_request_content() {
    use crate::logging::{self, Category, Filter, LogConfig, LogSink};
    let logs = std::env::temp_dir().join(format!("http-accesslog-{}", std::process::id()));
    let _ = fs::remove_dir_all(&logs);
    let sink = LogSink::open(LogConfig::new(&logs), None).unwrap();
    let mut s = Server::start_full(
        "accesslog",
        |_| {},
        false,
        Tuning {
            access_log: Some(sink.clone()),
            ..Tuning::default()
        },
    )
    .await;
    // Sorguda ve çerezde sahte gizli değerler: log dosyasında hiçbiri bulunmamalı.
    assert_eq!(
        req(s.addr, "GET", "/style.css?token=SECRETQ1").await.status,
        200
    );
    let raw_reply = raw(
        s.addr,
        b"GET /index.php HTTP/1.1\r\nHost: x\r\nCookie: PHPSESSID=SECRETC2\r\nAuthorization: Bearer SECRETA3\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(raw_reply.status, 200);
    assert_eq!(req(s.addr, "GET", "/gizli-dosya-adi.txt").await.status, 404);
    assert_eq!(req(s.addr, "TRACE", "/index.php").await.status, 405);
    // Gövde bitince yazılır: kısa bekle.
    let mut lines = Vec::new();
    for _ in 0..40 {
        sink.flush();
        lines = logging::tail(&logs, Category::Access, 0, 100, &Filter::default()).unwrap();
        if lines.len() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lines.len(), 4, "{lines:?}");
    let text = lines.join("\n");
    for forbidden in [
        "SECRET",
        "style.css",
        "index.php",
        "gizli",
        "127.0.0.1",
        "token",
        "PHPSESSID",
        "Bearer",
    ] {
        assert!(!text.contains(forbidden), "{forbidden} sızdı: {text}");
    }
    let statuses: Vec<&str> = lines
        .iter()
        .map(|l| l.split('\t').nth(4).unwrap())
        .collect();
    for want in ["200", "404", "405"] {
        assert!(statuses.contains(&want), "{statuses:?}");
    }
    s.shutdown().await.unwrap();
    drop(sink);
    let _ = fs::remove_dir_all(logs);
}

/// P3.QA: gerçek HTTP üzerinden yük: sayaçlar ve log satırları istek sayısıyla birebir tutmalı.
#[tokio::test]
async fn observed_load_counts_match_and_nothing_stalls() {
    use crate::logging::{self, Category, Filter, LogConfig, LogSink};
    const TOTAL: usize = 2000;
    let logs = std::env::temp_dir().join(format!("http-load-{}", std::process::id()));
    let _ = fs::remove_dir_all(&logs);
    let sink = LogSink::open(LogConfig::new(&logs), None).unwrap();
    let telemetry = crate::telemetry::Telemetry::new();
    let mut s = Server::start_full(
        "load",
        |_| {},
        false,
        Tuning {
            telemetry: telemetry.clone(),
            access_log: Some(sink.clone()),
            ..Tuning::default()
        },
    )
    .await;
    let addr = s.addr;
    let started = std::time::Instant::now();
    let mut tasks = Vec::new();
    for worker in 0..20 {
        tasks.push(tokio::spawn(async move {
            for i in 0..TOTAL / 20 {
                let target = if (worker + i) % 10 == 0 {
                    "/yok.txt"
                } else {
                    "/style.css"
                };
                let want = if target == "/yok.txt" { 404 } else { 200 };
                assert_eq!(req(addr, "GET", target).await.status, want);
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert!(started.elapsed() < Duration::from_secs(60));
    let mut snapshot = telemetry.snapshot();
    for _ in 0..100 {
        if snapshot.requests_finished == TOTAL as u64 && snapshot.active_requests == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        snapshot = telemetry.snapshot();
    }
    assert_eq!(snapshot.requests_started, TOTAL as u64);
    assert_eq!(snapshot.requests_finished, TOTAL as u64);
    assert_eq!(snapshot.active_requests, 0);
    assert_eq!(snapshot.status_2xx + snapshot.status_4xx, TOTAL as u64);
    assert_eq!(snapshot.status_4xx, TOTAL as u64 / 10);
    sink.flush();
    let written = logging::tail(&logs, Category::Access, 0, usize::MAX, &Filter::default())
        .unwrap()
        .len() as u64;
    assert_eq!(written + sink.stats().dropped, TOTAL as u64);
    assert!(!sink.stats().degraded);
    s.shutdown().await.unwrap();
    drop(sink);
    let _ = fs::remove_dir_all(logs);
}

/// P5: Host'a bağlı site yanlış Host adını 421 ile reddeder; doğru ad, IP ve localhost geçer.
#[tokio::test]
async fn host_bound_site_rejects_wrong_host() {
    let mut s = Server::start_host("hostbound", "a.example").await;
    let get = |host: &str| {
        format!("GET /style.css HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
    };
    assert_eq!(raw(s.addr, get("a.example").as_bytes()).await.status, 200);
    assert_eq!(
        raw(s.addr, get("A.Example:8080").as_bytes()).await.status,
        200
    );
    assert_eq!(
        raw(s.addr, get("127.0.0.1:8080").as_bytes()).await.status,
        200
    );
    assert_eq!(raw(s.addr, get("localhost").as_bytes()).await.status, 200);
    assert_eq!(raw(s.addr, get("[::1]:8080").as_bytes()).await.status, 200);
    for wrong in ["b.example", "a.example.evil.com", "evil.com:8080"] {
        let reply = raw(s.addr, get(wrong).as_bytes()).await;
        assert_eq!(reply.status, 421, "{wrong}");
        assert!(!reply.text().contains("color:red"), "no content leaks");
    }
    // PHP yolu da aynı denetimden geçer (PHP'ye hiç ulaşmaz).
    let php = raw(
        s.addr,
        b"GET /index.php HTTP/1.1\r\nHost: b.example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(php.status, 421);
    s.shutdown().await.unwrap();
}

/// A folder-based browser game uses relative URLs for JS, modules and artwork.
/// Verify redirects, content types, full bytes, and concurrent downloads over
/// actual TCP, including files much larger than the streaming chunk size.
/// WILLOWLIGHT_TEST_ROOT optionally points at the original exported 2d/3d
/// game folders; the default fixtures make this regression runnable in CI.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nested_browser_game_assets() {
    let mut s = Server::start("nested-game", |_| {}).await;
    let root = s.dir.join("site");
    let source = std::env::var_os("WILLOWLIGHT_TEST_ROOT").map(PathBuf::from);
    let mut assets = Vec::new();
    let definitions = [
        ("2d/apple.webp", "image/webp", 10_548),
        ("2d/book.webp", "image/webp", 11_494),
        ("2d/explorer_idle.webp", "image/webp", 68_684),
        ("2d/explorer_run.webp", "image/webp", 87_774),
        ("2d/explorer_walk.webp", "image/webp", 88_262),
        ("2d/feather.webp", "image/webp", 9_794),
        ("2d/foreground.webp", "image/webp", 154_478),
        ("2d/forest.webp", "image/webp", 591_556),
        ("2d/game.js", "text/javascript", 13_988),
        ("2d/key.webp", "image/webp", 10_194),
        ("2d/lantern.webp", "image/webp", 11_608),
        ("2d/leaf.webp", "image/webp", 10_738),
        ("2d/multiplayer/apple.webp", "image/webp", 10_548),
        ("2d/multiplayer/book.webp", "image/webp", 11_494),
        ("2d/multiplayer/explorer_idle.webp", "image/webp", 68_684),
        ("2d/multiplayer/explorer_run.webp", "image/webp", 87_774),
        ("2d/multiplayer/explorer_walk.webp", "image/webp", 88_262),
        ("2d/multiplayer/feather.webp", "image/webp", 9_794),
        ("2d/multiplayer/foreground.webp", "image/webp", 154_478),
        ("2d/multiplayer/forest.webp", "image/webp", 569_374),
        ("2d/multiplayer/game.js", "text/javascript", 15_389),
        ("2d/multiplayer/key.webp", "image/webp", 10_194),
        ("2d/multiplayer/lantern.webp", "image/webp", 11_608),
        ("2d/multiplayer/leaf.webp", "image/webp", 10_738),
        ("2d/multiplayer/village.webp", "image/webp", 550_936),
        ("2d/village.webp", "image/webp", 572_556),
        ("3d/game.js", "text/javascript", 35_921),
        ("3d/three.module.js", "text/javascript", 1_272_972),
    ];
    for dir in ["2d", "3d", "2d/multiplayer"] {
        fs::create_dir_all(root.join("game").join(dir)).unwrap();
        fs::write(
            root.join("game").join(dir).join("index.php"),
            b"<!doctype html><script src='game.js'></script>",
        )
        .unwrap();
    }
    for (relative, mime, size) in definitions {
        let bytes = if let Some(source) = &source {
            fs::read(source.join(relative)).unwrap()
        } else {
            (0..size).map(|i| (i % 251) as u8).collect()
        };
        fs::write(root.join("game").join(relative), &bytes).unwrap();
        assets.push((format!("/game/{relative}"), mime, bytes));
    }
    for (target, expected) in [
        ("/game/2d", "/game/2d/"),
        ("/game/3d?level=1", "/game/3d/?level=1"),
        ("/game/2d%2f?level=2", "/game/2d/?level=2"),
        ("/game/2d/multiplayer", "/game/2d/multiplayer/"),
    ] {
        let reply = req(s.addr, "GET", target).await;
        assert_eq!(reply.status, 308, "{target}");
        assert_eq!(reply.header("location"), Some(expected));
        assert_eq!(reply.header("cache-control"), Some("private, no-store"));
        assert!(reply.body.is_empty());
    }
    let r = req(s.addr, "HEAD", "/game/2d").await;
    assert_eq!(r.status, 308);
    assert!(r.body.is_empty());
    let r = req(s.addr, "GET", "/game/2d/").await;
    assert_eq!(r.status, 200);
    assert!(r.text().contains("script=/game/2d/index.php"));
    let mut jobs = JoinSet::new();
    for (path, mime, expected) in assets {
        let addr = s.addr;
        jobs.spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(15), req(addr, "GET", &path))
                .await
                .expect("asset request stalled");
            assert_eq!(result.status, 200, "{path}");
            assert_eq!(result.header("content-type"), Some(mime), "{path}");
            assert_eq!(
                result.header("content-length"),
                Some(expected.len().to_string().as_str()),
                "{path}"
            );
            assert_eq!(result.body, expected, "{path}");
        });
    }
    while let Some(job) = jobs.join_next().await {
        job.unwrap();
    }
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn game_asset_http_mime_and_ranges() {
    let mut s = Server::start("game-mime", |_| {}).await;
    let root = s.dir.join("site");
    fs::create_dir_all(root.join("game/ski/assets")).unwrap();
    let payload = [0_u8, 1, 2, 3, 128, 255];
    for (ext, mime) in [
        ("glb", "model/gltf-binary"),
        ("gltf", "model/gltf+json"),
        ("mjs", "text/javascript"),
        ("wasm", "application/wasm"),
        ("json", "application/json"),
        ("ktx2", "image/ktx2"),
        ("ogg", "audio/ogg"),
    ] {
        let path = format!("/game/ski/assets/mesh.{ext}");
        fs::write(root.join(path.trim_start_matches('/')), payload).unwrap();
        let get = req(s.addr, "GET", &path).await;
        assert_eq!(get.status, 200);
        assert_eq!(get.header("content-type"), Some(mime));
        assert_eq!(get.body, payload);
        let head = req(s.addr, "HEAD", &path).await;
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert_eq!(head.header("content-length"), Some("6"));
    }
    let range = raw(s.addr, b"GET /game/ski/assets/mesh.glb HTTP/1.1\r\nHost: localhost\r\nRange: bytes=2-4\r\nConnection: close\r\n\r\n").await;
    assert_eq!(range.status, 206);
    assert_eq!(range.body, payload[2..5]);
    fs::write(root.join("private.json"), b"secret").unwrap();
    assert_eq!(req(s.addr, "GET", "/private.json").await.status, 404);
    s.shutdown().await.unwrap();
}

/// Eşitlenen oyun yayını: kısa adres, eski uzun adresten yönlendirme, PHP'ye verilen adres ve saklama.
#[tokio::test]
async fn synced_release_is_served_at_the_root() {
    let mut s = Server::start("release", |_| {}).await;
    let id = "0123456789abcdef0123456789abcdef01234567";
    let site = s.dir.join("site");
    let release = site.join("game/releases").join(id);
    fs::create_dir_all(release.join("games/taxi")).unwrap();
    fs::create_dir_all(release.join("assets")).unwrap();
    for f in ["index.php", "index.html", "games/taxi/index.html"] {
        fs::write(release.join(f), b"x").unwrap();
    }
    fs::write(release.join("assets/a-B1c2D3e4.js"), b"1").unwrap();
    // Kökte index.php varken (okul portalı) hiçbir şey değişmez.
    let selector = format!("<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0; url=game/releases/{id}/index.html\"><title>ESL Games</title></head><body><a href=\"game/releases/{id}/index.html\">ESL Games</a></body></html>");
    fs::write(site.join("index.html"), selector).unwrap();
    assert_eq!(req(s.addr, "GET", "/games/taxi/").await.status, 404);
    fs::remove_file(site.join("index.php")).unwrap();

    let home = req(s.addr, "GET", "/?sinif=2").await;
    let body = home.text();
    assert_eq!(home.status, 200);
    assert!(body.contains("script=/index.php\n"), "{body}");
    assert!(
        body.contains(&format!("/game/releases/{id}/index.php\n")),
        "{body}"
    );
    let game = req(s.addr, "GET", "/games/taxi/").await;
    assert_eq!(
        (game.status, game.header("cache-control")),
        (200, Some("public, no-cache"))
    );
    assert_eq!(
        req(s.addr, "GET", "/assets/a-B1c2D3e4.js")
            .await
            .header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    let old = req(
        s.addr,
        "GET",
        &format!("/game/releases/{id}/games/taxi/?grade=2&unit=3"),
    )
    .await;
    assert_eq!(
        (old.status, old.header("location")),
        (301, Some("/games/taxi/?grade=2&unit=3"))
    );
    // Sitenin kendi sayfaları ve kapalı klasörü.
    assert_eq!(req(s.addr, "GET", "/save.php").await.status, 200);
    assert_eq!(req(s.addr, "GET", "/data/x.json").await.status, 404);
    s.shutdown().await.unwrap();
}
