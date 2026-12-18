//! Gerçek TCP istemcisiyle uçtan uca testler (sahte PhpBackend + geçici site klasörü).
use super::*;
use crate::config::Limits;
use crate::php::PhpFuture;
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
        };
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(serve_listener(listener, config, Arc::new(FakePhp), async {
            let _ = rx.await;
        }));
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
