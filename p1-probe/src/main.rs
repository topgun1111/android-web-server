//! Test-only loopback HTTP -> FastCGI integration. Never packaged in releases.
//! Fixed synthetic GET fixture; not a web server or a general-purpose proxy.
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
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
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

// Minimal, bounded protocol adapter for the fixed test fixture, following the
// FastCGI v1 protocol. No request multiplexing, external hosts, or arbitrary paths.
// Deliberately separate from production: streaming, general header forwarding,
// body dispatch, worker supervision and cancellation are still P1.2 tasks.
fn encode_length(out: &mut Vec<u8>, len: usize) -> Result<()> {
    if len < 128 {
        out.push(len as u8);
    } else {
        let n = u32::try_from(len)?;
        if n >= 0x8000_0000 {
            return Err("FastCGI parameter too long".into());
        }
        out.extend_from_slice(&(n | 0x8000_0000).to_be_bytes());
    }
    Ok(())
}

fn record(out: &mut Vec<u8>, kind: u8, content: &[u8]) -> Result<()> {
    let len = u16::try_from(content.len())?.to_be_bytes();
    let padding = (8 - content.len() % 8) % 8;
    out.extend_from_slice(&[1, kind, 0, 1, len[0], len[1], padding as u8, 0]);
    out.extend_from_slice(content);
    out.resize(out.len() + padding, 0);
    Ok(())
}

fn encode_request(cfg: &Config) -> Result<Vec<u8>> {
    let pairs = [
        ("GATEWAY_INTERFACE", "CGI/1.1"),
        ("SERVER_SOFTWARE", "p1-feasibility-probe"),
        ("SERVER_PROTOCOL", "HTTP/1.1"),
        ("REQUEST_METHOD", "GET"),
        ("SCRIPT_FILENAME", cfg.script.as_str()),
        ("SCRIPT_NAME", FIXTURE),
        ("DOCUMENT_ROOT", cfg.document_root.as_str()),
        ("DOCUMENT_URI", FIXTURE),
        ("REQUEST_URI", FIXTURE),
        ("QUERY_STRING", ""),
        ("REMOTE_ADDR", "127.0.0.1"),
        ("REMOTE_PORT", "12345"),
        ("SERVER_ADDR", "127.0.0.1"),
        ("SERVER_PORT", "80"),
        ("SERVER_NAME", "localhost"),
        ("CONTENT_LENGTH", "0"),
        ("REDIRECT_STATUS", "200"),
    ];
    let mut params = Vec::new();
    for (name, value) in pairs {
        encode_length(&mut params, name.len())?;
        encode_length(&mut params, value.len())?;
        params.extend_from_slice(name.as_bytes());
        params.extend_from_slice(value.as_bytes());
    }
    let mut wire = Vec::new();
    record(&mut wire, 1, &[0, 1, 0, 0, 0, 0, 0, 0])?;
    for chunk in params.chunks(u16::MAX as usize) {
        record(&mut wire, 4, chunk)?;
    }
    record(&mut wire, 4, &[])?;
    // One and only one empty STDIN terminator. Sending another can reset
    // a completed FastCGI connection on Windows.
    record(&mut wire, 5, &[])?;
    Ok(wire)
}

async fn read_response<S: AsyncRead + Unpin>(reader: S) -> Result<Vec<u8>> {
    let mut reader = reader.take(MAX_WIRE);
    let mut stdout = Vec::new();
    let mut stdout_ended = false;
    loop {
        let mut header = [0; 8];
        reader.read_exact(&mut header).await?;
        if header[0] != 1 || header[2..4] != [0, 1] || header[7] != 0 {
            return Err("invalid FastCGI response header".into());
        }
        let len = u16::from_be_bytes([header[4], header[5]]) as usize;
        let mut data = vec![0; len + header[6] as usize];
        reader.read_exact(&mut data).await?;
        let content = &data[..len];
        match header[1] {
            6 if stdout_ended => return Err("STDOUT after terminator".into()),
            6 if content.is_empty() => stdout_ended = true,
            6 => stdout.extend_from_slice(content),
            7 if content.is_empty() => (),
            7 => return Err("PHP reported FastCGI stderr in probe".into()),
            // PHP 8.4 can emit END_REQUEST immediately after the last data record.
            // Treat that valid success marker as completion regardless of empty STDOUT.
            3 if len == 8 && content[..5] == [0; 5] => return Ok(stdout),
            3 => return Err("invalid or failed FastCGI END_REQUEST".into()),
            _ => return Err("unexpected FastCGI response record".into()),
        }
    }
}

async fn request_php<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    cfg: &Config,
) -> Result<Response<Full<Bytes>>> {
    stream.write_all(&encode_request(cfg)?).await?;
    stream.flush().await?;
    let raw = read_response(stream).await?;
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing CGI headers")?;
    let mut response = Response::builder();
    let headers = std::str::from_utf8(&raw[..header_end])?;
    let mut status = StatusCode::OK;
    let mut content_type = None;
    for line in headers.split("\r\n") {
        let (name, value) = line.split_once(':').ok_or("invalid CGI header")?;
        if name.eq_ignore_ascii_case("status") {
            status = StatusCode::from_bytes(
                value
                    .trim()
                    .split_whitespace()
                    .next()
                    .ok_or("invalid status")?
                    .as_bytes(),
            )?;
        } else if name.eq_ignore_ascii_case("content-type") {
            if content_type.replace(value.trim()).is_some() {
                return Err("duplicate CGI content type".into());
            }
        }
    }
    // Only the content type and status are relevant for this fixed fixture.
    // Never forward other unvalidated CGI headers from a test-only proxy.
    if let Some(value) = content_type {
        response = response.header("content-type", value);
    }
    Ok(response
        .status(status)
        .body(Full::new(Bytes::copy_from_slice(&raw[header_end + 4..])))?)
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
    #[test]
    fn emits_one_stdin_terminator_and_correct_length_encoding() -> Result<()> {
        let cfg = Config {
            backend: Backend::Tcp("127.0.0.1:9000".parse()?),
            script: "/site/rust_probe.php".into(),
            document_root: "/site".into(),
        };
        let wire = encode_request(&cfg)?;
        let mut pos = 0;
        let mut kinds = Vec::new();
        while pos < wire.len() {
            let h = &wire[pos..pos + 8];
            let size = u16::from_be_bytes([h[4], h[5]]) as usize;
            kinds.push((h[1], size));
            pos += 8 + size + h[6] as usize;
        }
        assert_eq!(kinds[0], (1, 8));
        assert_eq!(kinds[kinds.len() - 2..], [(4, 0), (5, 0)]);
        assert_eq!(kinds.iter().filter(|(kind, _)| *kind == 5).count(), 1);
        let mut bytes = Vec::new();
        encode_length(&mut bytes, 127)?;
        encode_length(&mut bytes, 128)?;
        assert_eq!(bytes, [127, 128, 0, 0, 128]);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_incomplete_and_wrong_request_id() -> Result<()> {
        let mut wire = Vec::new();
        record(&mut wire, 6, b"Content-Type: text/plain\r\n\r\nfixture")?;
        assert!(read_response(wire.as_slice()).await.is_err());
        wire[3] = 2;
        assert!(read_response(wire.as_slice()).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn accepts_php_end_request_without_empty_stdout_and_rejects_oversize() -> Result<()> {
        let mut wire = Vec::new();
        record(&mut wire, 6, b"fixture")?;
        record(&mut wire, 3, &[0; 8])?;
        assert_eq!(read_response(wire.as_slice()).await?, b"fixture");
        let mut wire = Vec::new();
        for _ in 0..3 {
            record(&mut wire, 6, &vec![0; 65535])?;
        }
        record(&mut wire, 3, &[0; 8])?;
        assert!(read_response(wire.as_slice()).await.is_err());
        Ok(())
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
        socket.shutdown().await?;
        let mut extra = [0; 1];
        assert_eq!(
            socket.read(&mut extra).await?,
            0,
            "unexpected extra request data"
        );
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
