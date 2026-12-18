//! Minimal FastCGI v1 client: one request per connection (FCGI_RESPONDER, request id 1, keep-conn 0).
//! Tested against php-cgi (Windows/Linux) and php-fpm (Android PRoot, Linux).
use super::{PhpBody, PhpError, PhpRequest, PhpResponse, PhpStreamResponse};
use crate::config::FastCgiEndpoint;
use bytes::Bytes;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const VERSION: u8 = 1;
const REQUEST_ID: u16 = 1;
const BEGIN_REQUEST: u8 = 1;
const END_REQUEST: u8 = 3;
const PARAMS: u8 = 4;
const STDIN: u8 = 5;
const STDOUT: u8 = 6;
const STDERR: u8 = 7;
const RESPONDER: u16 = 1;

/// Largest record content we send. PHP rejects records with content + padding > 65535,
/// so stay at the largest multiple of 8 (padding 0).
pub const MAX_RECORD_CONTENT: usize = 65528;
/// STDERR kept per request (rest is read and dropped). Only logged, never fails a request.
pub const MAX_STDERR_BYTES: usize = 8 * 1024;
/// Header bytes including their terminating blank line. Do not scan response bodies as headers.
pub const MAX_CGI_HEADER_BYTES: usize = 64 * 1024;
/// Backpressure: at most two 64 KiB records (plus one producer record) queued per response.
const STREAM_CHUNKS: usize = 2;

type ResponseHead = (u16, Vec<(String, Vec<u8>)>);

/// Aborting the waiter before headers arrive must also terminate the owned producer.
struct AbortOnDrop(Option<JoinHandle<Result<(), PhpError>>>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// Streaming FastCGI transaction, using one task that owns both the socket and the request body.
/// The permit is held by both producer and consumer until each is done or cancelled.
pub(crate) async fn send_request_stream(
    endpoint: FastCgiEndpoint,
    request: PhpRequest,
    max_response_bytes: usize,
    deadline: Instant,
    permit: Arc<OwnedSemaphorePermit>,
) -> Result<PhpStreamResponse, PhpError> {
    let (head_tx, head_rx) = oneshot::channel();
    let (tx, rx) = mpsc::channel(STREAM_CHUNKS);
    let producer_permit = permit.clone();
    let task = tokio::spawn(async move {
        let _permit = producer_permit;
        let work = async move {
            let unavailable = |e: std::io::Error| PhpError::Unavailable(format!("connect: {e}"));
            match endpoint {
                FastCgiEndpoint::Tcp(addr) => {
                    let stream = tokio::net::TcpStream::connect(addr)
                        .await
                        .map_err(unavailable)?;
                    let _ = stream.set_nodelay(true);
                    stream_on_socket(stream, request, max_response_bytes, head_tx, tx).await
                }
                #[cfg(unix)]
                FastCgiEndpoint::Unix(path) => {
                    let stream = tokio::net::UnixStream::connect(path)
                        .await
                        .map_err(unavailable)?;
                    stream_on_socket(stream, request, max_response_bytes, head_tx, tx).await
                }
            }
        };
        tokio::time::timeout_at(deadline, work)
            .await
            .map_err(|_| PhpError::Timeout)?
    });
    let mut task = AbortOnDrop(Some(task));
    match head_rx.await {
        Ok((status, headers)) => {
            let mut body = PhpBody::streamed(rx, task.0.take().expect("producer task"));
            body.retain(permit);
            Ok(PhpStreamResponse {
                status,
                headers,
                body,
                head_content_length: None,
            })
        }
        Err(_) => {
            // No headers were emitted: join to get the real error without turning it into an EOF.
            match task.0.as_mut().expect("producer task").await {
                Ok(Err(error)) => Err(error),
                _ => Err(PhpError::Unavailable(
                    "FastCGI stream ended before headers".into(),
                )),
            }
        }
    }
}

async fn stream_on_socket<S>(
    stream: S,
    request: PhpRequest,
    max_response_bytes: usize,
    head_tx: oneshot::Sender<ResponseHead>,
    tx: mpsc::Sender<Bytes>,
) -> Result<(), PhpError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin,
{
    let head = encode_head(&request)?;
    let (reader, writer) = tokio::io::split(stream);
    let write = write_request(writer, head, &request.body);
    let read = stream_response(reader, max_response_bytes, head_tx, tx);
    tokio::pin!(write, read);
    let mut write_error = None;
    let mut writing = true;
    let output = loop {
        tokio::select! {
            result = &mut write, if writing => {
                writing = false;
                write_error = result.err();
            }
            result = &mut read => break result,
        }
    };
    match (output, write_error) {
        (Err(PhpError::Unavailable(m)), Some(w)) => {
            Err(PhpError::Unavailable(format!("{m} (write: {w})")))
        }
        (output, _) => output,
    }
}

/// Read FastCGI records incrementally. Header buffering is capped; body chunks follow
/// the bounded channel into the HTTP response. EOF/errors after headers are NOT success.
async fn stream_response<R: AsyncRead + Unpin>(
    reader: R,
    max_stdout: usize,
    head_tx: oneshot::Sender<ResponseHead>,
    tx: mpsc::Sender<Bytes>,
) -> Result<(), PhpError> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    let mut content = vec![0u8; 65535 + 255];
    let mut head_tx = Some(head_tx);
    let mut header = Vec::new();
    let mut stderr = Vec::new();
    let mut stdout_bytes = 0usize;
    let mut seen_record = false;
    loop {
        let (kind, len) = read_record(&mut reader, &mut content, seen_record).await?;
        seen_record = true;
        let data = &content[..len];
        match kind {
            STDOUT => {
                stdout_bytes = stdout_bytes
                    .checked_add(len)
                    .ok_or_else(|| PhpError::BadResponse("PHP response too large".into()))?;
                if stdout_bytes > max_stdout {
                    return Err(PhpError::BadResponse(format!(
                        "PHP response larger than {max_stdout} bytes"
                    )));
                }
                if let Some(sender) = head_tx.take() {
                    // Retain only the header limit, not an entire record plus the entire limit.
                    let old = header.len();
                    let taken = data.len().min(MAX_CGI_HEADER_BYTES - old);
                    header.extend_from_slice(&data[..taken]);
                    let start = old.saturating_sub(3); // delimiter may cross records
                    if let Some((relative_end, sep)) = find_header_end(&header[start..]) {
                        let end = start + relative_end;
                        let parsed = parse_head(&header[..end])?;
                        sender.send(parsed).map_err(|_| {
                            PhpError::Unavailable("HTTP client closed before PHP headers".into())
                        })?;
                        send_chunk(&tx, &header[end + sep..]).await?;
                        header = Vec::new();
                        send_chunk(&tx, &data[taken..]).await?;
                    } else {
                        if header.len() == MAX_CGI_HEADER_BYTES {
                            return Err(PhpError::BadResponse("CGI headers too large".into()));
                        }
                        head_tx = Some(sender);
                    }
                } else {
                    send_chunk(&tx, data).await?;
                }
            }
            STDERR => {
                let room = MAX_STDERR_BYTES.saturating_sub(stderr.len());
                stderr.extend_from_slice(&data[..data.len().min(room)]);
            }
            END_REQUEST => {
                end_status(data)?;
                if head_tx.is_some() {
                    return Err(PhpError::BadResponse("missing CGI header end".into()));
                }
                if !stderr.is_empty() {
                    log_stderr(&stderr);
                }
                return Ok(());
            }
            kind => {
                return Err(PhpError::BadResponse(format!(
                    "unexpected FastCGI record type {kind}"
                )))
            }
        }
    }
}

async fn send_chunk(tx: &mpsc::Sender<Bytes>, data: &[u8]) -> Result<(), PhpError> {
    if !data.is_empty() {
        // The record buffer is reused; copy at most one record into the bounded channel.
        tx.send(Bytes::copy_from_slice(data))
            .await
            .map_err(|_| PhpError::Unavailable("HTTP client closed PHP response".into()))?;
    }
    Ok(())
}

/// Common bounded record decoder for the buffered and streaming APIs.
async fn read_record<R: AsyncRead + Unpin>(
    reader: &mut R,
    content: &mut [u8],
    seen_record: bool,
) -> Result<(u8, usize), PhpError> {
    let mut header = [0u8; 8];
    if let Err(e) = reader.read_exact(&mut header).await {
        return Err(if seen_record {
            PhpError::BadResponse(format!("truncated FastCGI response: {e}"))
        } else {
            PhpError::Unavailable(format!("worker closed connection: {e}"))
        });
    }
    if header[0] != VERSION {
        return Err(PhpError::BadResponse("bad FastCGI version".into()));
    }
    if u16::from_be_bytes([header[2], header[3]]) != REQUEST_ID {
        return Err(PhpError::BadResponse(
            "unexpected FastCGI request id".into(),
        ));
    }
    let len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let total = len + header[6] as usize;
    reader
        .read_exact(&mut content[..total])
        .await
        .map_err(|e| PhpError::BadResponse(format!("truncated FastCGI record: {e}")))?;
    Ok((header[1], len))
}

fn end_status(data: &[u8]) -> Result<(), PhpError> {
    if data.len() != 8 {
        return Err(PhpError::BadResponse("bad END_REQUEST length".into()));
    }
    match data[4] {
        0 => Ok(()),
        1 | 2 => Err(PhpError::Unavailable(format!(
            "worker refused request (protocol status {})",
            data[4]
        ))),
        s => Err(PhpError::BadResponse(format!(
            "FastCGI protocol status {s}"
        ))),
    }
}

/// Connects to the worker endpoint and runs one request on a fresh connection.
pub async fn send_request(
    endpoint: &FastCgiEndpoint,
    request: &PhpRequest,
    max_response_bytes: usize,
) -> Result<PhpResponse, PhpError> {
    let unavailable = |e: std::io::Error| PhpError::Unavailable(format!("connect: {e}"));
    match endpoint {
        FastCgiEndpoint::Tcp(addr) => {
            let stream = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(unavailable)?;
            let _ = stream.set_nodelay(true);
            run_on_stream(stream, request, max_response_bytes).await
        }
        #[cfg(unix)]
        FastCgiEndpoint::Unix(path) => {
            let stream = tokio::net::UnixStream::connect(path)
                .await
                .map_err(unavailable)?;
            run_on_stream(stream, request, max_response_bytes).await
        }
    }
}

/// Runs one request over an already connected stream. Writes and reads concurrently so a
/// script that answers before reading a large body cannot deadlock us.
pub async fn run_on_stream<S>(
    stream: S,
    request: &PhpRequest,
    max_response_bytes: usize,
) -> Result<PhpResponse, PhpError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin,
{
    let head = encode_head(request)?;
    let (reader, writer) = tokio::io::split(stream);
    let write = write_request(writer, head, &request.body);
    let read = read_response(reader, max_response_bytes);
    tokio::pin!(write, read);
    let mut write_error = None;
    let mut writing = true;
    let output = loop {
        tokio::select! {
            result = &mut write, if writing => {
                writing = false;
                // PHP may answer and close early; the reader decides the outcome.
                write_error = result.err();
            }
            result = &mut read => break result,
        }
    };
    let output = match (output, write_error) {
        (Err(PhpError::Unavailable(m)), Some(w)) => {
            return Err(PhpError::Unavailable(format!("{m} (write: {w})")))
        }
        (output, _) => output?,
    };
    if !output.stderr.is_empty() {
        log_stderr(&output.stderr);
    }
    parse_cgi_response(output.stdout)
}

fn log_stderr(stderr: &[u8]) {
    for line in String::from_utf8_lossy(stderr).lines() {
        if !line.trim().is_empty() {
            eprintln!("[PHP] {line}");
        }
    }
}

/// CGI/1.1 params for a request, in send order. Names are ASCII.
pub fn build_params(request: &PhpRequest) -> Vec<(String, Vec<u8>)> {
    let mut params: Vec<(String, Vec<u8>)> = Vec::with_capacity(24 + request.headers.len());
    let mut add = |name: &str, value: &[u8]| params.push((name.to_owned(), value.to_vec()));
    let remote_ip = request.remote.ip().to_canonical().to_string();
    let local_ip = request.local.ip().to_canonical().to_string();
    let content_type = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_slice());
    let host = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map(|(_, value)| server_name(value))
        .unwrap_or_else(|| "localhost".to_owned());

    add("GATEWAY_INTERFACE", b"CGI/1.1");
    add("SERVER_SOFTWARE", b"rust-web-server");
    add("SERVER_PROTOCOL", b"HTTP/1.1");
    add("REQUEST_METHOD", request.method.as_bytes());
    add("REQUEST_URI", request.request_uri.as_bytes());
    add("QUERY_STRING", request.query.as_bytes());
    add("SCRIPT_NAME", request.script_name.as_bytes());
    add("PHP_SELF", request.script_name.as_bytes());
    add("SCRIPT_FILENAME", request.script_filename.as_bytes());
    add("DOCUMENT_ROOT", request.document_root.as_bytes());
    add("DOCUMENT_URI", request.script_name.as_bytes());
    add("REMOTE_ADDR", remote_ip.as_bytes());
    add("REMOTE_PORT", request.remote.port().to_string().as_bytes());
    add("SERVER_ADDR", local_ip.as_bytes());
    add("SERVER_PORT", request.local.port().to_string().as_bytes());
    add("SERVER_NAME", host.as_bytes());
    add("CONTENT_LENGTH", request.body.len().to_string().as_bytes());
    if let Some(value) = content_type {
        add("CONTENT_TYPE", value);
    }
    add("REDIRECT_STATUS", b"200");

    // HTTP_* headers: repeated names joined in first-seen order.
    let mut http: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "content-type" | "content-length" | "proxy")
            || lower.is_empty()
            || !lower
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            continue; // httpoxy + ambiguous names ("_" would collide with "-")
        }
        let key = format!("HTTP_{}", lower.to_ascii_uppercase().replace('-', "_"));
        match http.iter_mut().find(|(k, _)| *k == key) {
            Some((_, joined)) => {
                joined.extend_from_slice(if lower == "cookie" { b"; " } else { b", " });
                joined.extend_from_slice(value);
            }
            None => http.push((key, value.clone())),
        }
    }
    params.extend(http);
    params
}

/// Host header value without port; "localhost" if empty or not text.
fn server_name(host: &[u8]) -> String {
    let Ok(host) = std::str::from_utf8(host) else {
        return "localhost".to_owned();
    };
    let host = host.trim();
    let name = if host.starts_with('[') {
        host.find(']').map_or(host, |end| &host[..=end])
    } else if host.matches(':').count() == 1 {
        host.split(':').next().unwrap_or(host)
    } else {
        host
    };
    if name.is_empty() {
        "localhost".to_owned()
    } else {
        name.to_owned()
    }
}

/// Name/value length: 1 byte below 128, else 4 bytes with the high bit set.
pub fn encode_length(out: &mut Vec<u8>, len: usize) {
    if len < 128 {
        out.push(len as u8);
    } else {
        out.extend_from_slice(&((len as u32) | 0x8000_0000).to_be_bytes());
    }
}

fn push_record(out: &mut Vec<u8>, kind: u8, content: &[u8]) {
    out.extend_from_slice(&record_header(kind, content.len()));
    out.extend_from_slice(content);
    out.resize(out.len() + padding(content.len()), 0);
}

fn padding(len: usize) -> usize {
    (8 - len % 8) % 8
}

fn record_header(kind: u8, len: usize) -> [u8; 8] {
    debug_assert!(len <= MAX_RECORD_CONTENT);
    let [l0, l1] = (len as u16).to_be_bytes();
    let [r0, r1] = REQUEST_ID.to_be_bytes();
    [VERSION, kind, r0, r1, l0, l1, padding(len) as u8, 0]
}

/// BEGIN_REQUEST + PARAMS records + empty PARAMS. PHP parses every PARAMS record on its own,
/// so a name/value pair never spans two records.
pub fn encode_head(request: &PhpRequest) -> Result<Vec<u8>, PhpError> {
    let mut out = Vec::with_capacity(1024);
    let [role0, role1] = RESPONDER.to_be_bytes();
    push_record(&mut out, BEGIN_REQUEST, &[role0, role1, 0, 0, 0, 0, 0, 0]);
    let mut chunk = Vec::with_capacity(4096);
    for (name, value) in build_params(request) {
        let mut pair = Vec::with_capacity(name.len() + value.len() + 8);
        encode_length(&mut pair, name.len());
        encode_length(&mut pair, value.len());
        pair.extend_from_slice(name.as_bytes());
        pair.extend_from_slice(&value);
        if pair.len() > MAX_RECORD_CONTENT {
            return Err(PhpError::BadResponse(format!(
                "request parameter {name} too large for FastCGI"
            )));
        }
        if chunk.len() + pair.len() > MAX_RECORD_CONTENT {
            push_record(&mut out, PARAMS, &chunk);
            chunk.clear();
        }
        chunk.extend_from_slice(&pair);
    }
    if !chunk.is_empty() {
        push_record(&mut out, PARAMS, &chunk);
    }
    push_record(&mut out, PARAMS, &[]);
    Ok(out)
}

async fn write_request<W: AsyncWrite + Unpin>(
    writer: W,
    head: Vec<u8>,
    body: &Bytes,
) -> std::io::Result<()> {
    let mut writer = BufWriter::with_capacity(64 * 1024, writer);
    writer.write_all(&head).await?;
    for chunk in body.chunks(MAX_RECORD_CONTENT) {
        writer.write_all(&record_header(STDIN, chunk.len())).await?;
        writer.write_all(chunk).await?;
        writer.write_all(&[0; 8][..padding(chunk.len())]).await?;
    }
    // Exactly one empty STDIN terminator (a second one resets php-cgi on Windows).
    writer.write_all(&record_header(STDIN, 0)).await?;
    writer.flush().await
}

/// Raw output of one request.
#[derive(Debug, Default)]
pub struct RawOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Reads records until END_REQUEST. STDOUT above `max_stdout` -> BadResponse.
pub async fn read_response<R: AsyncRead + Unpin>(
    reader: R,
    max_stdout: usize,
) -> Result<RawOutput, PhpError> {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    let mut out = RawOutput::default();
    let mut seen_record = false;
    let mut content = vec![0u8; 65535 + 255];
    loop {
        let (kind, len) = read_record(&mut reader, &mut content, seen_record).await?;
        seen_record = true;
        let data = &content[..len];
        match kind {
            STDOUT => {
                if out.stdout.len() + data.len() > max_stdout {
                    return Err(PhpError::BadResponse(format!(
                        "PHP response larger than {max_stdout} bytes"
                    )));
                }
                out.stdout.extend_from_slice(data);
            }
            STDERR => {
                let room = MAX_STDERR_BYTES.saturating_sub(out.stderr.len());
                out.stderr.extend_from_slice(&data[..data.len().min(room)]);
            }
            // PHP may send END_REQUEST right after data, without an empty STDOUT.
            END_REQUEST => {
                end_status(data)?;
                return Ok(out);
            }
            kind => {
                return Err(PhpError::BadResponse(format!(
                    "unexpected FastCGI record type {kind}"
                )))
            }
        }
    }
}

/// Splits CGI output into status, headers and body.
pub fn parse_cgi_response(stdout: Vec<u8>) -> Result<PhpResponse, PhpError> {
    let allowed = stdout.len().min(MAX_CGI_HEADER_BYTES);
    let (end, sep) = find_header_end(&stdout[..allowed]).ok_or_else(|| {
        PhpError::BadResponse(if stdout.len() >= MAX_CGI_HEADER_BYTES {
            "CGI headers too large".into()
        } else {
            "missing CGI header end".into()
        })
    })?;
    let (status, headers) = parse_head(&stdout[..end])?;
    let body = Bytes::from(stdout).slice(end + sep..);
    Ok(PhpResponse {
        status,
        headers,
        body,
    })
}

fn parse_head(head: &[u8]) -> Result<ResponseHead, PhpError> {
    let mut status = None;
    let mut has_location = false;
    let mut headers = Vec::new();
    for line in head.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or_else(|| PhpError::BadResponse("CGI header without ':'".into()))?;
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_token(b)) {
            return Err(PhpError::BadResponse("invalid CGI header name".into()));
        }
        let value = trim(&line[colon + 1..]);
        if hyper::header::HeaderValue::from_bytes(value).is_err() {
            return Err(PhpError::BadResponse("invalid CGI header value".into()));
        }
        let name = String::from_utf8_lossy(name).into_owned();
        if name.eq_ignore_ascii_case("status") {
            if status.is_some() {
                return Err(PhpError::BadResponse("duplicate CGI status".into()));
            }
            status = Some(parse_status(value)?);
            continue;
        }
        if name.eq_ignore_ascii_case("location") {
            has_location = true;
        }
        headers.push((name, value.to_vec()));
    }
    let status = status.unwrap_or(if has_location { 302 } else { 200 });
    Ok((status, headers))
}

/// Search once, ending as soon as either header terminator is seen.
fn find_header_end(bytes: &[u8]) -> Option<(usize, usize)> {
    for i in 0..bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(b"\r\n\r\n") {
            return Some((i, 4));
        }
        if rest.starts_with(b"\n\n") {
            return Some((i, 2));
        }
    }
    None
}

fn parse_status(value: &[u8]) -> Result<u16, PhpError> {
    let code = value.get(..3).filter(|c| c.iter().all(u8::is_ascii_digit));
    let ok_end = value.len() == 3 || value.get(3) == Some(&b' ');
    match code {
        Some(c) if ok_end => {
            let n = (c[0] - b'0') as u16 * 100 + (c[1] - b'0') as u16 * 10 + (c[2] - b'0') as u16;
            if (200..=999).contains(&n) {
                Ok(n)
            } else {
                Err(PhpError::BadResponse("invalid CGI status".into()))
            }
        }
        _ => Err(PhpError::BadResponse("invalid CGI status".into())),
    }
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn trim(mut v: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = v {
        v = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = v {
        v = rest;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use tokio::net::TcpListener;

    fn request(headers: &[(&str, &[u8])], body: &[u8]) -> PhpRequest {
        PhpRequest {
            method: "POST".into(),
            request_uri: "/a.php?x=1".into(),
            query: "x=1".into(),
            script_name: "/a.php".into(),
            script_filename: "/site/a.php".into(),
            document_root: "/site".into(),
            headers: headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_vec()))
                .collect(),
            remote: "127.0.0.1:5555".parse().unwrap(),
            local: "127.0.0.1:8090".parse().unwrap(),
            body: Bytes::copy_from_slice(body),
        }
    }

    /// (type, content) records from a byte stream; checks version, id and padding.
    fn records(mut wire: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        while !wire.is_empty() {
            let h = &wire[..8];
            assert_eq!(h[0], 1);
            assert_eq!(&h[2..4], &[0, 1]);
            let len = u16::from_be_bytes([h[4], h[5]]) as usize;
            assert!(len + h[6] as usize <= 65535);
            out.push((h[1], wire[8..8 + len].to_vec()));
            wire = &wire[8 + len + h[6] as usize..];
        }
        out
    }

    fn decode_pairs(mut data: &[u8]) -> Vec<(String, Vec<u8>)> {
        fn len(d: &mut &[u8]) -> usize {
            if d[0] < 128 {
                let n = d[0] as usize;
                *d = &d[1..];
                n
            } else {
                let n = u32::from_be_bytes([d[0] & 0x7f, d[1], d[2], d[3]]) as usize;
                *d = &d[4..];
                n
            }
        }
        let mut out = Vec::new();
        while !data.is_empty() {
            let n = len(&mut data);
            let v = len(&mut data);
            out.push((
                String::from_utf8(data[..n].to_vec()).unwrap(),
                data[n..n + v].to_vec(),
            ));
            data = &data[n + v..];
        }
        out
    }

    fn param<'a>(params: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
        params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_slice())
    }

    fn response_wire(parts: &[(u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (kind, content) in parts {
            for chunk in content.chunks(MAX_RECORD_CONTENT) {
                push_record(&mut out, *kind, chunk);
            }
            if content.is_empty() {
                push_record(&mut out, *kind, &[]);
            }
        }
        out
    }

    fn end_ok() -> (u8, &'static [u8]) {
        (END_REQUEST, &[0, 0, 0, 0, 0, 0, 0, 0])
    }

    /// Fake FastCGI server: reads the request up to the empty STDIN, answers `reply`,
    /// returns the request bytes it received.
    async fn fake_server(reply: Vec<u8>) -> (SocketAddr, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            loop {
                let mut h = [0u8; 8];
                sock.read_exact(&mut h).await.unwrap();
                let len = u16::from_be_bytes([h[4], h[5]]) as usize;
                let mut c = vec![0; len + h[6] as usize];
                sock.read_exact(&mut c).await.unwrap();
                got.extend_from_slice(&h);
                got.extend_from_slice(&c);
                if h[1] == STDIN && len == 0 {
                    break;
                }
            }
            sock.write_all(&reply).await.unwrap();
            sock.shutdown().await.unwrap();
            got
        });
        (addr, task)
    }

    async fn roundtrip(
        reply: Vec<u8>,
        req: &PhpRequest,
        max: usize,
    ) -> (Result<PhpResponse, PhpError>, Vec<u8>) {
        let (addr, task) = fake_server(reply).await;
        let result = send_request(&FastCgiEndpoint::Tcp(addr), req, max).await;
        (result, task.await.unwrap())
    }

    #[test]
    fn length_encoding_127_and_128() {
        let mut out = Vec::new();
        encode_length(&mut out, 127);
        encode_length(&mut out, 128);
        encode_length(&mut out, 70_000);
        assert_eq!(out, [127, 0x80, 0, 0, 128, 0x80, 0x01, 0x11, 0x70]);
    }

    #[test]
    fn params_split_on_pair_boundaries() {
        let big = vec![b'v'; 30_000];
        let headers: Vec<(&str, &[u8])> = vec![
            ("x-a", &big),
            ("x-b", &big),
            ("x-c", &big),
            ("x-long", &[b'L'; 200]),
        ];
        let req = request(&headers, b"");
        let recs = records(&encode_head(&req).unwrap());
        assert_eq!(recs[0], (BEGIN_REQUEST, vec![0, 1, 0, 0, 0, 0, 0, 0]));
        let params: Vec<_> = recs[1..].iter().filter(|(k, _)| *k == PARAMS).collect();
        assert!(params.len() >= 3, "expected several PARAMS records");
        assert!(params.last().unwrap().1.is_empty());
        let mut all = Vec::new();
        for (_, c) in &params {
            assert!(c.len() <= MAX_RECORD_CONTENT);
            // Every record decodes on its own (PHP parses them separately).
            all.extend(decode_pairs(c));
        }
        assert_eq!(param(&all, "HTTP_X_A").unwrap().len(), 30_000);
        assert_eq!(param(&all, "HTTP_X_LONG").unwrap(), &[b'L'; 200][..]);
    }

    #[test]
    fn oversized_single_param_is_rejected() {
        let huge = vec![b'v'; 70_000];
        let req = request(&[("x-huge", &huge)], b"");
        assert!(matches!(encode_head(&req), Err(PhpError::BadResponse(_))));
    }

    #[test]
    fn header_mapping_joining_and_httpoxy() {
        let req = request(
            &[
                ("host", b"example.test:8090"),
                ("accept", b"text/html"),
                ("accept", b"*/*"),
                ("cookie", b"a=1"),
                ("cookie", b"b=2"),
                ("proxy", b"http://evil"),
                ("x_under", b"no"),
                ("bad name", b"no"),
                ("content-type", b"application/x-www-form-urlencoded"),
                ("content-length", b"999"),
                ("x-custom-header", b"\xffraw"),
            ],
            b"abc",
        );
        let p = build_params(&req);
        assert_eq!(param(&p, "HTTP_ACCEPT").unwrap(), b"text/html, */*");
        assert_eq!(param(&p, "HTTP_COOKIE").unwrap(), b"a=1; b=2");
        assert_eq!(param(&p, "HTTP_HOST").unwrap(), b"example.test:8090");
        assert_eq!(param(&p, "SERVER_NAME").unwrap(), b"example.test");
        assert_eq!(param(&p, "HTTP_X_CUSTOM_HEADER").unwrap(), b"\xffraw");
        assert!(param(&p, "HTTP_PROXY").is_none());
        assert!(param(&p, "HTTP_X_UNDER").is_none());
        assert!(param(&p, "HTTP_CONTENT_TYPE").is_none());
        assert!(param(&p, "HTTP_CONTENT_LENGTH").is_none());
        assert_eq!(param(&p, "CONTENT_LENGTH").unwrap(), b"3");
        assert_eq!(
            param(&p, "CONTENT_TYPE").unwrap(),
            b"application/x-www-form-urlencoded"
        );
        assert_eq!(param(&p, "PHP_SELF").unwrap(), b"/a.php");
        assert_eq!(param(&p, "SCRIPT_FILENAME").unwrap(), b"/site/a.php");
        assert_eq!(param(&p, "QUERY_STRING").unwrap(), b"x=1");
        assert_eq!(param(&p, "REQUEST_URI").unwrap(), b"/a.php?x=1");
        assert_eq!(param(&p, "REMOTE_PORT").unwrap(), b"5555");
        assert_eq!(param(&p, "SERVER_PORT").unwrap(), b"8090");
        assert_eq!(param(&p, "REDIRECT_STATUS").unwrap(), b"200");
        assert!(param(&p, "HTTPS").is_none());
    }

    #[test]
    fn server_name_variants() {
        assert_eq!(server_name(b"[::1]:8080"), "[::1]");
        assert_eq!(server_name(b"localhost"), "localhost");
        assert_eq!(server_name(b""), "localhost");
        assert_eq!(server_name(b"\xff"), "localhost");
        let p = build_params(&request(&[], b""));
        assert_eq!(param(&p, "SERVER_NAME").unwrap(), b"localhost");
        assert_eq!(param(&p, "CONTENT_LENGTH").unwrap(), b"0");
        assert!(param(&p, "CONTENT_TYPE").is_none());
    }

    #[tokio::test]
    async fn body_chunks_and_single_stdin_terminator() {
        let body = vec![7u8; 150_000];
        let reply = response_wire(&[(STDOUT, b"Content-Type: text/plain\r\n\r\nok"), end_ok()]);
        let (result, sent) = roundtrip(reply, &request(&[], &body), 1 << 20).await;
        assert_eq!(result.unwrap().body.as_ref(), b"ok");
        let recs = records(&sent);
        let stdin: Vec<_> = recs.iter().filter(|(k, _)| *k == STDIN).collect();
        assert_eq!(stdin.iter().filter(|(_, c)| c.is_empty()).count(), 1);
        assert!(stdin.last().unwrap().1.is_empty());
        assert!(stdin.iter().all(|(_, c)| c.len() <= MAX_RECORD_CONTENT));
        let joined: Vec<u8> = stdin.iter().flat_map(|(_, c)| c.clone()).collect();
        assert_eq!(joined, body);
    }

    #[tokio::test]
    async fn empty_body_sends_one_terminator() {
        let reply = response_wire(&[(STDOUT, b"\r\n\r\n"), end_ok()]);
        let (_, sent) = roundtrip(reply, &request(&[], b""), 1024).await;
        let recs = records(&sent);
        assert_eq!(recs.last().unwrap(), &(STDIN, vec![]));
        assert_eq!(recs.iter().filter(|(k, _)| *k == STDIN).count(), 1);
    }

    #[tokio::test]
    async fn status_headers_and_repeated_cookies() {
        let out = b"Status: 404 Not Found\r\nSet-Cookie: a=1\r\nX-Powered-By: PHP\r\nSet-Cookie: b=2\r\nContent-type: text/html\r\n\r\nmissing";
        let reply = response_wire(&[(STDOUT, out), (STDOUT, b""), end_ok()]);
        let (result, _) = roundtrip(reply, &request(&[], b""), 1024).await;
        let r = result.unwrap();
        assert_eq!(r.status, 404);
        assert_eq!(
            r.headers,
            vec![
                ("Set-Cookie".to_string(), b"a=1".to_vec()),
                ("X-Powered-By".to_string(), b"PHP".to_vec()),
                ("Set-Cookie".to_string(), b"b=2".to_vec()),
                ("Content-type".to_string(), b"text/html".to_vec()),
            ]
        );
        assert_eq!(r.body.as_ref(), b"missing");
    }

    #[test]
    fn location_without_status_is_302_and_lf_separator() {
        let r = parse_cgi_response(b"Location: /x\nX-A:  b \n\nbody\r\n\r\nmore".to_vec()).unwrap();
        assert_eq!(r.status, 302);
        assert_eq!(r.headers[0], ("Location".to_string(), b"/x".to_vec()));
        assert_eq!(r.headers[1], ("X-A".to_string(), b"b".to_vec()));
        assert_eq!(r.body.as_ref(), b"body\r\n\r\nmore");
        let r = parse_cgi_response(b"Status: 301\r\nLocation: /y\r\n\r\n".to_vec()).unwrap();
        assert_eq!(r.status, 301);
        let r = parse_cgi_response(b"X-A: 1\r\n\r\n".to_vec()).unwrap();
        assert_eq!(r.status, 200);
        assert!(r.body.is_empty());
    }

    #[test]
    fn malformed_cgi_output_is_bad_response() {
        for raw in [
            &b"no headers at all"[..],
            b"Status: abc\r\n\r\n",
            b"Status: 99\r\n\r\n",
            b"bad header line\r\n\r\n",
            b"Bad Name: x\r\n\r\n",
            b"Status: 100\r\n\r\n",
            b"Status: 201\r\nStatus: 202\r\n\r\n",
            b"X-A: a\0b\r\n\r\n",
        ] {
            assert!(
                matches!(
                    parse_cgi_response(raw.to_vec()),
                    Err(PhpError::BadResponse(_))
                ),
                "{raw:?}"
            );
        }
    }

    #[tokio::test]
    async fn oversize_output_is_bad_response() {
        let big = vec![b'x'; 5000];
        let mut out = b"\r\n\r\n".to_vec();
        out.extend_from_slice(&big);
        let reply = response_wire(&[(STDOUT, &out), end_ok()]);
        let (result, _) = roundtrip(reply, &request(&[], b""), 4096).await;
        assert!(matches!(result, Err(PhpError::BadResponse(_))));
    }

    #[tokio::test]
    async fn end_request_without_empty_stdout_and_stderr_is_ok() {
        let reply = response_wire(&[
            (STDERR, b"PHP Warning:  Undefined variable $x"),
            (STDOUT, b"Content-Type: text/html\r\n\r\nhello"),
            end_ok(),
        ]);
        let (result, _) = roundtrip(reply, &request(&[], b""), 1024).await;
        let r = result.unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body.as_ref(), b"hello");
    }

    #[tokio::test]
    async fn stderr_is_bounded() {
        let noise = vec![b'e'; 40_000];
        let (addr, task) = fake_server(response_wire(&[
            (STDERR, &noise),
            (STDOUT, b"\r\n\r\nok"),
            end_ok(),
        ]))
        .await;
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (r, mut w) = tokio::io::split(stream);
        w.write_all(&encode_head(&request(&[], b"")).unwrap())
            .await
            .unwrap();
        w.write_all(&record_header(STDIN, 0)).await.unwrap();
        let raw = read_response(r, 1024).await.unwrap();
        assert_eq!(raw.stderr.len(), MAX_STDERR_BYTES);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn wrong_request_id_is_error() {
        let mut reply = response_wire(&[(STDOUT, b"\r\n\r\nok"), end_ok()]);
        reply[3] = 2;
        let (result, _) = roundtrip(reply, &request(&[], b""), 1024).await;
        assert!(matches!(result, Err(PhpError::BadResponse(_))));
    }

    #[tokio::test]
    async fn failed_protocol_status_and_truncation() {
        let overloaded = response_wire(&[(END_REQUEST, &[0, 0, 0, 0, 2, 0, 0, 0])]);
        let (result, _) = roundtrip(overloaded, &request(&[], b""), 1024).await;
        assert!(matches!(result, Err(PhpError::Unavailable(_))));

        let role = response_wire(&[(END_REQUEST, &[0, 0, 0, 0, 3, 0, 0, 0])]);
        let (result, _) = roundtrip(role, &request(&[], b""), 1024).await;
        assert!(matches!(result, Err(PhpError::BadResponse(_))));

        let truncated = response_wire(&[(STDOUT, b"\r\n\r\npartial")]);
        let (result, _) = roundtrip(truncated, &request(&[], b""), 1024).await;
        assert!(matches!(result, Err(PhpError::BadResponse(_))));

        let (result, _) = roundtrip(Vec::new(), &request(&[], b""), 1024).await;
        assert!(matches!(result, Err(PhpError::Unavailable(_))));
    }

    #[tokio::test]
    async fn connect_failure_is_unavailable() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let result = send_request(&FastCgiEndpoint::Tcp(port), &request(&[], b""), 10).await;
        assert!(matches!(result, Err(PhpError::Unavailable(_))));
    }

    async fn next_chunk(body: &mut PhpBody) -> Option<Result<Bytes, PhpError>> {
        std::future::poll_fn(|cx| body.poll_chunk(cx)).await
    }

    async fn stream_request(
        addr: SocketAddr,
        max: usize,
        deadline: Instant,
    ) -> (
        Result<PhpStreamResponse, PhpError>,
        Arc<tokio::sync::Semaphore>,
    ) {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = permits.clone().acquire_owned().await.unwrap();
        let result = send_request_stream(
            FastCgiEndpoint::Tcp(addr),
            request(&[], b""),
            max,
            deadline,
            Arc::new(permit),
        )
        .await;
        (result, permits)
    }

    #[tokio::test]
    async fn stream_headers_split_and_early_body() {
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (release, wait) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !got.ends_with(&record_header(STDIN, 0)) {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            let head = response_wire(&[
                (
                    STDOUT,
                    b"Status: 201 Created\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\r",
                ),
                (STDOUT, b"\nfirst"),
            ]);
            sock.write_all(&head).await.unwrap();
            // A buffered implementation would deadlock waiting for this release.
            wait.await.unwrap();
            sock.write_all(&response_wire(&[(STDOUT, b"second"), end_ok()]))
                .await
                .unwrap();
        });
        let (result, permits) =
            stream_request(addr, 1024, Instant::now() + Duration::from_secs(5)).await;
        let mut response = result
            .expect("headers returned before producer finished");
        assert_eq!(response.status, 201);
        assert_eq!(response.headers.len(), 2);
        assert_eq!(permits.available_permits(), 0);
        assert_eq!(
            next_chunk(&mut response.body)
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            b"first"
        );
        release.send(()).unwrap();
        assert_eq!(
            next_chunk(&mut response.body)
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            b"second"
        );
        worker.await.unwrap();
        assert!(next_chunk(&mut response.body).await.is_none());
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test]
    async fn stream_late_failure_and_limits() {
        use std::time::Duration;
        for (wire, max) in [
            (response_wire(&[(STDOUT, b"\r\n\r\nfirst")]), 1024),
            (
                response_wire(&[(STDOUT, b"\r\n\r\nfirst"), (STDOUT, b"too much"), end_ok()]),
                10,
            ),
        ] {
            let (addr, worker) = fake_server(wire).await;
            let (result, permits) =
                stream_request(addr, max, Instant::now() + Duration::from_secs(5)).await;
            let mut response = result.expect("valid initial header");
            assert_eq!(
                next_chunk(&mut response.body)
                    .await
                    .unwrap()
                    .unwrap()
                    .as_ref(),
                b"first"
            );
            assert!(matches!(
                next_chunk(&mut response.body).await,
                Some(Err(PhpError::BadResponse(_)))
            ));
            assert!(next_chunk(&mut response.body).await.is_none());
            assert_eq!(permits.available_permits(), 1);
            worker.await.unwrap();
        }
        let big_header = vec![b'x'; MAX_CGI_HEADER_BYTES + 4];
        let (addr, _) = fake_server(response_wire(&[(STDOUT, &big_header), end_ok()])).await;
        let (result, permits) = stream_request(
            addr,
            2 * MAX_CGI_HEADER_BYTES,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert!(matches!(result, Err(PhpError::BadResponse(_))));
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test]
    async fn stream_drop_releases_worker_and_closes_socket() {
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !got.ends_with(&record_header(STDIN, 0)) {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            sock.write_all(&response_wire(&[(STDOUT, b"\r\n\r\nstart")]))
                .await
                .unwrap();
            // The producer must close the socket rather than sit waiting for END_REQUEST.
            let n = sock.read(&mut buf).await.unwrap_or(0);
            assert_eq!(n, 0);
        });
        let (result, permits) =
            stream_request(addr, 1024, Instant::now() + Duration::from_secs(5)).await;
        let response = result.expect("stream");
        assert_eq!(permits.available_permits(), 0);
        drop(response);
        tokio::time::timeout(Duration::from_secs(2), worker)
            .await
            .unwrap()
            .unwrap();
        let permit = tokio::time::timeout(Duration::from_secs(2), permits.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);
        assert_eq!(permits.available_permits(), 1);
    }

    #[tokio::test]
    async fn stream_timeout_after_headers_is_not_clean_eof() {
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !got.ends_with(&record_header(STDIN, 0)) {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            sock.write_all(&response_wire(&[(STDOUT, b"\r\n\r\nfirst")]))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let (result, permits) =
            stream_request(addr, 1024, Instant::now() + Duration::from_millis(500)).await;
        let mut response = result.expect("stream");
        assert!(next_chunk(&mut response.body).await.unwrap().is_ok());
        assert!(matches!(
            next_chunk(&mut response.body).await,
            Some(Err(PhpError::Timeout))
        ));
        assert_eq!(permits.available_permits(), 1);
        worker.abort();
    }

    #[tokio::test]
    async fn stream_channel_backpressure_is_bounded() {
        use std::time::Duration;
        let (mut sender, receiver) = tokio::io::duplex(1024);
        let (head_tx, head_rx) = oneshot::channel();
        let (tx, mut rx) = mpsc::channel(STREAM_CHUNKS);
        let producer = tokio::spawn(stream_response(receiver, 512 * 1024, head_tx, tx));
        let mut writer = tokio::spawn(async move {
            sender
                .write_all(&response_wire(&[(STDOUT, b"\r\n\r\n")]))
                .await
                .unwrap();
            for _ in 0..6 {
                sender
                    .write_all(&response_wire(&[(STDOUT, &[b'x'; 16 * 1024])]))
                    .await
                    .unwrap();
            }
            sender.write_all(&response_wire(&[end_ok()])).await.unwrap();
        });
        assert_eq!(head_rx.await.unwrap().0, 200);
        // With only 2 buffered chunks and a 1 KiB socket, the writer cannot finish yet.
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut writer)
            .await
            .is_err());
        assert!(rx.len() <= STREAM_CHUNKS);
        let mut total = 0;
        while let Some(chunk) = rx.recv().await {
            total += chunk.len();
        }
        assert_eq!(total, 6 * 16 * 1024);
        producer.await.unwrap().unwrap();
        writer.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_socket_endpoint() {
        let dir = std::env::temp_dir().join(format!("fcgi-unix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let reply = response_wire(&[(STDOUT, b"\r\n\r\nunix"), end_ok()]);
        let task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            // Request is small: read until the empty STDIN record shows up.
            let mut got = Vec::new();
            while !got.ends_with(&record_header(STDIN, 0)) {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            sock.write_all(&reply).await.unwrap();
        });
        let r = send_request(&FastCgiEndpoint::Unix(path), &request(&[], b""), 1024)
            .await
            .unwrap();
        assert_eq!(r.body.as_ref(), b"unix");
        task.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
