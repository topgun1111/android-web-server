//! Test-only loopback HTTP -> FastCGI integration. Never packaged in releases.
//! Fixed synthetic GET fixture; not a web server or a general-purpose proxy.
use fastcgi_client::{Client, Params, Request as CgiRequest};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1 as client_http1,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{convert::Infallible, error::Error, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    net::{TcpListener, TcpStream},
    time::timeout,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const FIXTURE: &str = "/rust_probe.php";
const EXPECTED: &str = "rust-fastcgi-probe";
const DEADLINE: Duration = Duration::from_secs(12);
const MAX_WIRE: u64 = 128 * 1024;

#[derive(Clone, Debug)]
enum Backend {
    Tcp(SocketAddr),
    #[cfg(unix)]
    Unix(String),
}

#[derive(Debug)]
struct Config {
    backend: Backend,
    script: String,
    document_root: String,
}

impl Config {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut args = args.into_iter();
        let mut backend = None;
        let mut script = None;
        let mut document_root = None;
        while let Some(key) = args.next() {
            let value = args.next().ok_or("missing flag value")?;
            match key.as_str() {
                "--tcp" if backend.is_none() => {
                    let addr: SocketAddr = value.parse()?;
                    if !addr.ip().is_loopback() || addr.port() == 0 {
                        return Err("FastCGI test endpoint must be loopback".into());
                    }
                    backend = Some(Backend::Tcp(addr));
                }
                #[cfg(unix)]
                "--unix" if backend.is_none() => {
                    if !value.starts_with('/') {
                        return Err("Unix socket path must be absolute".into());
                    }
                    backend = Some(Backend::Unix(value));
                }
                "--script" if script.is_none() => script = Some(value),
                "--document-root" if document_root.is_none() => document_root = Some(value),
                _ => return Err("invalid or duplicate flag".into()),
            }
        }
        let script = script.ok_or("missing --script")?;
        let document_root = document_root.ok_or("missing --document-root")?;
        // Runtime-visible paths are intentionally not canonicalized by the host:
        // Android's /site exists inside PRoot, not outside it.
        let path = |s: &str| s.replace('\\', "/");
        let expected = format!(
            "{}/rust_probe.php",
            path(&document_root).trim_end_matches('/')
        );
        if path(&script) != expected || document_root.is_empty() {
            return Err("only the exact synthetic rust_probe.php fixture is accepted".into());
        }
        Ok(Self {
            backend: backend.ok_or("missing --tcp or --unix")?,
            script,
            document_root,
        })
    }
}

async fn request_php<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    cfg: &Config,
) -> Result<Response<Full<Bytes>>> {
    let (read, write) = tokio::io::split(stream);
    // The library's public buffered API is adequate only for this tiny,
    // trusted fixture. Cap network bytes before the library can allocate.
    let stream = tokio::io::join(read.take(MAX_WIRE), write);
    let params = Params::default()
        .gateway_interface("CGI/1.1")
        .server_software("p1-feasibility-probe")
        .server_protocol("HTTP/1.1")
        .request_method("GET")
        .script_filename(cfg.script.as_str())
        .script_name(FIXTURE)
        .document_root(cfg.document_root.as_str())
        .document_uri(FIXTURE)
        .request_uri(FIXTURE)
        .query_string("")
        .remote_addr("127.0.0.1")
        .remote_port(12345)
        .server_addr("127.0.0.1")
        .server_port(80)
        .server_name("localhost")
        .content_length(0)
        .custom("REDIRECT_STATUS", "200");
    let raw = Client::new_tokio(stream)
        .execute_once(CgiRequest::new_tokio(params, tokio::io::empty()))
        .await?;
    if raw.stderr.as_ref().is_some_and(|s| !s.is_empty()) {
        return Err("PHP reported FastCGI stderr in probe".into());
    }
    let response: Response<Vec<u8>> = raw.try_into()?;
    Ok(response.map(|body| Full::new(Bytes::from(body))))
}

async fn backend(cfg: &Config) -> Result<Response<Full<Bytes>>> {
    match &cfg.backend {
        Backend::Tcp(addr) => request_php(TcpStream::connect(addr).await?, cfg).await,
        #[cfg(unix)]
        Backend::Unix(path) => request_php(tokio::net::UnixStream::connect(path).await?, cfg).await,
    }
}

fn simple(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .unwrap()
}

async fn serve(
    req: Request<Incoming>,
    cfg: Arc<Config>,
) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
    if req.method() != hyper::Method::GET
        || req.uri().path() != FIXTURE
        || req.uri().query().is_some()
    {
        return Ok(simple(StatusCode::NOT_FOUND, "fixture not found"));
    }
    Ok(match timeout(DEADLINE, backend(&cfg)).await {
        Ok(Ok(response)) => response,
        Ok(Err(err)) => {
            eprintln!("P1 backend probe: {err}");
            simple(StatusCode::BAD_GATEWAY, "probe backend error")
        }
        Err(_) => simple(StatusCode::GATEWAY_TIMEOUT, "probe backend timeout"),
    })
}

async fn probe(cfg: Config) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let cfg = Arc::new(cfg);
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await?;
        http1::Builder::new()
            .keep_alive(false)
            .serve_connection(
                TokioIo::new(socket),
                service_fn(move |req| serve(req, cfg.clone())),
            )
            .await?;
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    });
    let socket = TcpStream::connect(addr).await?;
    let (mut client, connection) = client_http1::handshake(TokioIo::new(socket)).await?;
    let connection = tokio::spawn(connection);
    let response = client
        .send_request(
            Request::builder()
                .uri(FIXTURE)
                .header("Host", "localhost")
                .body(Full::<Bytes>::new(Bytes::new()))?,
        )
        .await?;
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain"));
    let body = Limited::new(response.into_body(), MAX_WIRE as usize)
        .collect()
        .await?
        .to_bytes();
    drop(client);
    connection.await??;
    server.await??;
    if status != StatusCode::OK || !content_type || body.as_ref() != EXPECTED.as_bytes() {
        return Err(format!(
            "unexpected HTTP probe response: status={status}, type_valid={content_type}, bytes={}",
            body.len()
        )
        .into());
    }
    println!(
        "P1_RUST_HTTP_FASTCGI_OK fixture={EXPECTED} loopback_http={:?} bytes={}",
        addr,
        body.len()
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cfg = Config::parse(std::env::args().skip(1))?;
    timeout(DEADLINE + Duration::from_secs(4), probe(cfg)).await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &[&str]) -> Result<Config> {
        Config::parse(args.iter().map(|s| s.to_string()))
    }
    #[test]
    fn accepts_only_fixture() {
        assert!(
            parse(&[
                "--tcp",
                "127.0.0.1:9000",
                "--script",
                "/site/rust_probe.php",
                "--document-root",
                "/site"
            ])
            .is_ok()
        );
        assert!(
            parse(&[
                "--tcp",
                "0.0.0.0:9000",
                "--script",
                "/site/rust_probe.php",
                "--document-root",
                "/site"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--tcp",
                "127.0.0.1:9000",
                "--script",
                "/site/other.php",
                "--document-root",
                "/site"
            ])
            .is_err()
        );
    }

    #[test]
    fn windows_runtime_path_with_spaces() {
        assert!(
            parse(&[
                "--tcp",
                "127.0.0.1:9000",
                "--script",
                r"C:\site files\rust_probe.php",
                "--document-root",
                r"C:\site files"
            ])
            .is_ok()
        );
    }
    // A tiny in-process FastCGI responder verifies the real Hyper -> FastCGI
    // round trip on developers' machines without installed PHP.
    async fn fixture<S: AsyncRead + AsyncWrite + Unpin>(mut socket: S) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let mut params = Vec::new();
        loop {
            let mut header = [0u8; 8];
            socket.read_exact(&mut header).await?;
            assert_eq!(header[0], 1);
            assert_eq!(&header[2..4], &[0, 1]);
            let size = u16::from_be_bytes([header[4], header[5]]) as usize;
            let mut data = vec![0; size + header[6] as usize];
            socket.read_exact(&mut data).await?;
            if header[1] == 4 {
                params.extend_from_slice(&data[..size]);
            }
            if header[1] == 5 && size == 0 {
                break;
            }
        }
        for expected in [
            b"SCRIPT_FILENAME/site/rust_probe.php".as_slice(),
            b"REQUEST_METHODGET",
        ] {
            assert!(params.windows(expected.len()).any(|part| part == expected));
        }
        let body = b"Content-Type: text/plain\r\n\r\nrust-fastcgi-probe";
        for (kind, part) in [(6, body.as_slice()), (6, &[]), (3, &[0; 8])] {
            let len = (part.len() as u16).to_be_bytes();
            socket
                .write_all(&[1, kind, 0, 1, len[0], len[1], 0, 0])
                .await?;
            socket.write_all(part).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn hyper_tcp_fastcgi_round_trip() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let cfg = Config {
            backend: Backend::Tcp(listener.local_addr()?),
            script: "/site/rust_probe.php".into(),
            document_root: "/site".into(),
        };
        let server = tokio::spawn(async move { fixture(listener.accept().await?.0).await });
        timeout(DEADLINE, probe(cfg)).await??;
        server.await??;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hyper_unix_fastcgi_round_trip() -> Result<()> {
        use tokio::net::UnixListener;
        let path = std::env::temp_dir().join(format!("p1-fastcgi-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path)?;
        let cfg = Config {
            backend: Backend::Unix(path.to_string_lossy().into_owned()),
            script: "/site/rust_probe.php".into(),
            document_root: "/site".into(),
        };
        let server = tokio::spawn(async move { fixture(listener.accept().await?.0).await });
        let result = timeout(DEADLINE, probe(cfg)).await;
        std::fs::remove_file(path)?;
        result??;
        server.await??;
        Ok(())
    }
}
