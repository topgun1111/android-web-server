//! Real PHP integration tests (php-cgi, php-fpm). Skipped when the binary is missing.
use bytes::Bytes;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use web_server_engine::config::FastCgiEndpoint;
use web_server_engine::php::process::{free_loopback_port, php_cgi_command};
use web_server_engine::php::{FastCgiPool, PhpBackend, PhpRequest, PhpResponse, PhpWorkers};

const PHP_CGI: &str = "/usr/bin/php-cgi";
#[cfg(unix)]
const PHP_FPM: &str = "/usr/sbin/php-fpm8.3";

const SCRIPTS: &[(&str, &str)] = &[
    ("get.php", "<?php echo 'q=' . $_GET['q'] . ';uri=' . $_SERVER['REQUEST_URI'] . ';self=' . $_SERVER['PHP_SELF'] . ';host=' . $_SERVER['SERVER_NAME'];"),
    ("post.php", "<?php echo $_SERVER['REQUEST_METHOD'] . ':' . $_POST['name'] . ':' . $_POST['city'];"),
    ("upload.php", "<?php $f = $_FILES['doc']; echo $f['error'] . ':' . $f['name'] . ':' . file_get_contents($f['tmp_name']) . ':' . $_POST['note'];"),
    ("session.php", "<?php session_start(); $_SESSION['n'] = ($_SESSION['n'] ?? 0) + 1; echo 'n=' . $_SESSION['n'];"),
    ("redirect.php", "<?php header('Location: /x'); exit;"),
    ("cookies.php", "<?php setcookie('a', '1'); setcookie('b', '2'); echo 'cookies';"),
    ("missing.php", "<?php http_response_code(404); echo 'not here';"),
    ("big.php", "<?php echo str_repeat('x', 2 * 1024 * 1024);"),
    ("warn.php", "<?php echo $undefined_variable; trigger_error('test notice', E_USER_NOTICE); echo 'still ok';"),
    ("slow.php", "<?php usleep(300000); echo 'slow ' . getmypid();"),
];

struct Site {
    dir: PathBuf,
}

impl Site {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("php-real-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("www")).unwrap();
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        std::fs::create_dir_all(dir.join("uploads")).unwrap();
        for (file, code) in SCRIPTS {
            std::fs::write(dir.join("www").join(file), code).unwrap();
        }
        Self { dir }
    }

    fn root(&self) -> String {
        self.dir.join("www").to_string_lossy().into_owned()
    }

    fn request(
        &self,
        method: &str,
        target: &str,
        headers: &[(&str, &[u8])],
        body: &[u8],
    ) -> PhpRequest {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut all: Vec<(String, Vec<u8>)> = vec![("host".into(), b"localhost:8090".to_vec())];
        all.extend(headers.iter().map(|(n, v)| (n.to_string(), v.to_vec())));
        PhpRequest {
            method: method.into(),
            request_uri: target.into(),
            query: query.into(),
            script_name: path.into(),
            script_filename: format!("{}{path}", self.root()),
            document_root: self.root(),
            headers: all,
            remote: "127.0.0.1:40000".parse().unwrap(),
            local: "127.0.0.1:8090".parse().unwrap(),
            body: Bytes::copy_from_slice(body),
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn header<'a>(r: &'a PhpResponse, name: &str) -> Vec<&'a [u8]> {
    r.headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_slice())
        .collect()
}

fn text(r: &PhpResponse) -> &str {
    std::str::from_utf8(&r.body).unwrap()
}

async fn start_php_cgi(site: &Site) -> (PhpWorkers, SocketAddr) {
    let addr: SocketAddr = ([127, 0, 0, 1], free_loopback_port().unwrap()).into();
    let mut cmd = php_cgi_command(Path::new(PHP_CGI), addr, 2).unwrap();
    let sessions = site.dir.join("sessions");
    let uploads = site.dir.join("uploads");
    cmd.args([
        "-d",
        "display_errors=Off",
        "-d",
        "log_errors=On",
        "-d",
        "error_log=",
    ])
    .arg("-d")
    .arg(format!("session.save_path={}", sessions.display()))
    .arg("-d")
    .arg(format!("upload_tmp_dir={}", uploads.display()))
    .current_dir(site.dir.join("www"));
    let workers = PhpWorkers::spawn(cmd, FastCgiEndpoint::Tcp(addr), Duration::from_secs(10))
        .await
        .unwrap();
    (workers, addr)
}

async fn exercise(pool: Arc<FastCgiPool>, site: &Site) {
    // GET + query
    let r = pool
        .handle(site.request("GET", "/get.php?q=merhaba", &[], b""))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(
        text(&r),
        "q=merhaba;uri=/get.php?q=merhaba;self=/get.php;host=localhost"
    );

    // POST form
    let r = pool
        .handle(site.request(
            "POST",
            "/post.php",
            &[("content-type", b"application/x-www-form-urlencoded")],
            b"name=Ali+Veli&city=G%C3%B6lkent",
        ))
        .await
        .unwrap();
    assert_eq!(text(&r), "POST:Ali Veli:Gölkent");

    // multipart upload
    let boundary = "----rustboundary";
    let body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nodev\r\n\
         --{b}\r\nContent-Disposition: form-data; name=\"doc\"; filename=\"a.txt\"\r\n\
         Content-Type: text/plain\r\n\r\ndosya icerigi\r\n--{b}--\r\n",
        b = boundary
    );
    let ct = format!("multipart/form-data; boundary={boundary}");
    let r = pool
        .handle(site.request(
            "POST",
            "/upload.php",
            &[("content-type", ct.as_bytes())],
            body.as_bytes(),
        ))
        .await
        .unwrap();
    assert_eq!(text(&r), "0:a.txt:dosya icerigi:odev");

    // session round trip
    let r = pool
        .handle(site.request("GET", "/session.php", &[], b""))
        .await
        .unwrap();
    assert_eq!(text(&r), "n=1");
    let cookie = header(&r, "set-cookie")[0];
    let cookie = cookie.split(|&b| b == b';').next().unwrap().to_vec();
    let r = pool
        .handle(site.request("GET", "/session.php", &[("cookie", &cookie)], b""))
        .await
        .unwrap();
    assert_eq!(text(&r), "n=2");

    // redirect
    let r = pool
        .handle(site.request("GET", "/redirect.php", &[], b""))
        .await
        .unwrap();
    assert_eq!(r.status, 302);
    assert_eq!(header(&r, "location"), vec![&b"/x"[..]]);

    // two Set-Cookie
    let r = pool
        .handle(site.request("GET", "/cookies.php", &[], b""))
        .await
        .unwrap();
    let cookies = header(&r, "set-cookie");
    assert_eq!(cookies.len(), 2);
    assert!(cookies[0].starts_with(b"a=1") && cookies[1].starts_with(b"b=2"));

    // 404 from PHP
    let r = pool
        .handle(site.request("GET", "/missing.php", &[], b""))
        .await
        .unwrap();
    assert_eq!((r.status, text(&r)), (404, "not here"));

    // 2 MB output
    let r = pool
        .handle(site.request("GET", "/big.php", &[], b""))
        .await
        .unwrap();
    assert_eq!(r.body.len(), 2 * 1024 * 1024);

    // warnings/notices do not fail the request
    let r = pool
        .handle(site.request("GET", "/warn.php", &[], b""))
        .await
        .unwrap();
    assert_eq!((r.status, text(&r)), (200, "still ok"));

    // 4 concurrent slow requests on 2 workers
    let tasks: Vec<_> = (0..4)
        .map(|_| {
            let pool = pool.clone();
            let req = site.request("GET", "/slow.php", &[], b"");
            tokio::spawn(async move { pool.handle(req).await })
        })
        .collect();
    for t in tasks {
        let r = t.await.unwrap().unwrap();
        assert!(text(&r).starts_with("slow "));
    }
}

#[tokio::test]
async fn php_cgi_end_to_end() {
    if !Path::new(PHP_CGI).exists() {
        eprintln!("skipped: {PHP_CGI} not found");
        return;
    }
    let site = Site::new("cgi");
    let (mut workers, addr) = start_php_cgi(&site).await;
    let pool = Arc::new(FastCgiPool::new(
        FastCgiEndpoint::Tcp(addr),
        2,
        Duration::from_secs(30),
        8 * 1024 * 1024,
    ));
    exercise(pool.clone(), &site).await;

    // Limit smaller than the 2 MB page -> BadResponse.
    let small = FastCgiPool::new(
        FastCgiEndpoint::Tcp(addr),
        1,
        Duration::from_secs(30),
        1024 * 1024,
    );
    let err = small
        .handle(site.request("GET", "/big.php", &[], b""))
        .await
        .unwrap_err();
    assert!(
        matches!(err, web_server_engine::php::PhpError::BadResponse(_)),
        "{err}"
    );

    assert!(workers.is_alive());
    workers.stop().unwrap();
    workers.stop().unwrap();
    assert!(!workers.is_alive());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err(),
        "port still listening after stop"
    );
    let err = pool
        .handle(site.request("GET", "/get.php?q=1", &[], b""))
        .await
        .unwrap_err();
    assert!(
        matches!(err, web_server_engine::php::PhpError::Unavailable(_)),
        "{err}"
    );
}

#[cfg(unix)]
fn is_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

#[cfg(unix)]
#[tokio::test]
async fn php_fpm_unix_socket() {
    if !Path::new(PHP_FPM).exists() {
        eprintln!("skipped: {PHP_FPM} not found");
        return;
    }
    let site = Site::new("fpm");
    let socket = site.dir.join("f.sock");
    let root = is_root();
    // Same shape as the Android probe config; logs go to a file in the temp dir.
    let conf = format!(
        "[global]\ndaemonize = no\nerror_log = {log}\n[test]\n{user}listen = {sock}\nlisten.mode = 0600\n\
         pm = static\npm.max_children = 2\npm.max_requests = 30\ncatch_workers_output = yes\nclear_env = yes\n\
         security.limit_extensions = .php\nphp_admin_flag[display_errors] = off\nphp_admin_flag[log_errors] = on\n\
         php_value[session.save_path] = {sessions}\nphp_value[upload_tmp_dir] = {uploads}\n",
        log = site.dir.join("fpm.log").display(),
        user = if root { "user = root\ngroup = root\n" } else { "" },
        sock = socket.display(),
        sessions = site.dir.join("sessions").display(),
        uploads = site.dir.join("uploads").display(),
    );
    let conf_path = site.dir.join("fpm.conf");
    std::fs::write(&conf_path, conf).unwrap();
    let mut cmd = std::process::Command::new(PHP_FPM);
    cmd.arg("-F").arg("-y").arg(&conf_path);
    if root {
        cmd.arg("-R");
    }
    let endpoint = FastCgiEndpoint::Unix(socket.clone());
    let mut workers = match PhpWorkers::spawn(cmd, endpoint.clone(), Duration::from_secs(10)).await
    {
        Ok(w) => w,
        Err(e) => {
            let log = std::fs::read_to_string(site.dir.join("fpm.log")).unwrap_or_default();
            panic!("php-fpm failed: {e}\n{log}");
        }
    };
    let pool = Arc::new(FastCgiPool::new(
        endpoint,
        2,
        Duration::from_secs(30),
        8 * 1024 * 1024,
    ));
    exercise(pool, &site).await;
    workers.stop().unwrap();
    assert!(!socket.exists(), "socket file left behind");
}
