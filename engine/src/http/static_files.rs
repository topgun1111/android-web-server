//! Static representations: privacy-first cache policy, weak validators, single byte
//! ranges and bounded compression. Paths have already passed routes::resolve.
use super::compression::{self, Encoding, COMPRESSION_SLOTS, MAX_COMPRESS_BYTES};
use super::{http_date, text, FileBody, ResBody};
use crate::release::Sharing;
use bytes::Bytes;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use std::fs::Metadata;
use std::io::SeekFrom;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const PRIVATE_REVALIDATE: HeaderValue = HeaderValue::from_static("private, no-cache");
const PRIVATE_NO_STORE: HeaderValue = HeaderValue::from_static("private, no-store");

fn cache_policy(content_type: &str, sharing: Sharing) -> HeaderValue {
    // Eşitlenen oyun sürümü herkese açıktır; tarayıcı ve Cloudflare saklayabilir.
    match sharing {
        Sharing::Forever => return HeaderValue::from_static("public, max-age=31536000, immutable"),
        Sharing::Hour => return HeaderValue::from_static("public, max-age=3600"),
        Sharing::Revalidate => return HeaderValue::from_static("public, no-cache"),
        Sharing::Private => {}
    }
    // These are ordinary frontend assets, but still never stored by a shared cache.
    // HTML, PDFs, photos and videos can contain student/private records.
    match content_type {
        "text/css" | "text/javascript" | "image/svg+xml" | "image/x-icon" | "font/woff2" => {
            PRIVATE_REVALIDATE
        }
        _ => PRIVATE_NO_STORE,
    }
}

struct Validators {
    modified: Option<SystemTime>,
    last_modified: Option<HeaderValue>,
    fingerprint: Option<String>,
}
impl Validators {
    fn new(meta: &Metadata) -> Self {
        let modified = meta.modified().ok();
        let last_modified = modified
            .and_then(http_date)
            .and_then(|v| HeaderValue::from_str(&v).ok());
        // Weak metadata validator: nanosecond mtime + size + file identity/change time where
        // supported. Atomic FTP replacements and in-place changes invalidate on Unix even
        // when a transfer preserves mtime. Windows creation time helps detect replacements.
        let fingerprint = modified.and_then(|date| {
            let duration = date.duration_since(UNIX_EPOCH).ok()?;
            let base = format!(
                "{:x}-{:x}-{:x}",
                meta.len(),
                duration.as_secs(),
                duration.subsec_nanos()
            );
            #[cfg(unix)]
            let base = {
                use std::os::unix::fs::MetadataExt;
                format!(
                    "{base}-{:x}-{:x}-{:x}-{:x}",
                    meta.dev(),
                    meta.ino(),
                    meta.ctime(),
                    meta.ctime_nsec()
                )
            };
            #[cfg(windows)]
            let base = {
                use std::os::windows::fs::MetadataExt;
                format!("{base}-{:x}", meta.creation_time())
            };
            Some(base)
        });
        Self {
            modified,
            last_modified,
            fingerprint,
        }
    }

    fn etag(&self, encoding: Encoding) -> Option<String> {
        // Encoded variants have distinct validators; never advertise a strong validator
        // based solely on metadata (e.g. for an If-Range resume).
        self.fingerprint
            .as_ref()
            .map(|base| format!("W/\"{base}-{}\"", encoding.name()))
    }

    fn add(&self, headers: &mut HeaderMap, encoding: Encoding) {
        if let Some(etag) = self
            .etag(encoding)
            .and_then(|v| HeaderValue::from_str(&v).ok())
        {
            headers.insert(header::ETAG, etag);
        }
        if let Some(date) = &self.last_modified {
            headers.insert(header::LAST_MODIFIED, date.clone());
        }
    }

    fn not_modified(&self, headers: &HeaderMap, encoding: Encoding) -> bool {
        if headers.contains_key(header::IF_NONE_MATCH) {
            // If-None-Match takes precedence over If-Modified-Since even on a mismatch.
            let etag = self.etag(encoding);
            return headers
                .get_all(header::IF_NONE_MATCH)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|value| tags_match(value, etag.as_deref()));
        }
        let (Some(modified), Some(date)) = (
            self.modified,
            date_header(headers, header::IF_MODIFIED_SINCE),
        ) else {
            return false;
        };
        seconds(modified)
            .zip(seconds(date))
            .is_some_and(|(a, b)| a <= b)
    }

    fn range_allowed(&self, headers: &HeaderMap) -> bool {
        let Some(value) = headers.get(header::IF_RANGE) else {
            return true;
        };
        // A weak ETag cannot satisfy If-Range's strong comparison; only a matching
        // modification date can be used with a metadata-based validator.
        let Some(date) = value
            .to_str()
            .ok()
            .and_then(|v| httpdate::parse_http_date(v).ok())
        else {
            return false;
        };
        self.modified
            .and_then(seconds)
            .zip(seconds(date))
            .is_some_and(|(a, b)| a == b)
    }
}

fn seconds(date: SystemTime) -> Option<u64> {
    date.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn date_header(headers: &HeaderMap, name: header::HeaderName) -> Option<SystemTime> {
    httpdate::parse_http_date(headers.get(name)?.to_str().ok()?).ok()
}

fn weak_tag(value: &str) -> &str {
    value.strip_prefix("W/").unwrap_or(value)
}

fn tags_match(value: &str, etag: Option<&str>) -> bool {
    // Commas inside opaque quoted tags are legal. Only split at top-level commas.
    let mut quoted = false;
    let mut start = 0;
    for (i, ch) in value.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                if single_tag_match(value[start..i].trim(), etag) {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    !quoted && single_tag_match(value[start..].trim(), etag)
}

fn single_tag_match(value: &str, etag: Option<&str>) -> bool {
    value == "*" || etag.is_some_and(|tag| weak_tag(value) == weak_tag(tag))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ByteRange {
    None,
    Valid { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_range(headers: &HeaderMap, len: u64) -> ByteRange {
    let Some(value) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return ByteRange::None;
    };
    let Some((unit, value)) = value.split_once('=') else {
        return ByteRange::None;
    };
    // Multiple ranges are not implemented; ignore them and return the full representation.
    if !unit.trim().eq_ignore_ascii_case("bytes")
        || value.contains(',')
        || headers.get_all(header::RANGE).iter().count() != 1
    {
        return ByteRange::None;
    }
    let Some((start, end)) = value.trim().split_once('-') else {
        return ByteRange::Unsatisfiable;
    };
    if len == 0 {
        return ByteRange::Unsatisfiable;
    }
    let limit = len - 1;
    if start.is_empty() {
        return match end.parse::<u64>() {
            Ok(suffix) if suffix > 0 => ByteRange::Valid {
                start: len.saturating_sub(suffix),
                end: limit,
            },
            _ => ByteRange::Unsatisfiable,
        };
    }
    let Ok(start) = start.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= len {
        return ByteRange::Unsatisfiable;
    }
    let end = if end.is_empty() {
        limit
    } else {
        let Ok(end) = end.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        end.min(limit)
    };
    if start > end {
        return ByteRange::Unsatisfiable;
    }
    ByteRange::Valid { start, end }
}

fn representation_headers(
    headers: &mut HeaderMap,
    validators: &Validators,
    encoding: Encoding,
    content_type: &'static str,
    sharing: Sharing,
    vary: bool,
) {
    validators.add(headers, encoding);
    headers.insert(header::CACHE_CONTROL, cache_policy(content_type, sharing));
    if vary {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if encoding != Encoding::Identity {
        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(encoding.name()),
        );
    }
    // Ranges are supported on identity representations, not the encoded variant.
    if encoding == Encoding::Identity {
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }
}

fn unchanged(
    validators: &Validators,
    encoding: Encoding,
    content_type: &'static str,
    sharing: Sharing,
    vary: bool,
) -> Response<ResBody> {
    let mut response = Response::new(ResBody::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    representation_headers(
        response.headers_mut(),
        validators,
        encoding,
        content_type,
        sharing,
        vary,
    );
    // No Content-Length: a 304 has no response body.
    response
}

pub(super) async fn static_response<B>(
    request: &Request<B>,
    path: &Path,
    content_type: &'static str,
    sharing: Sharing,
) -> Response<ResBody> {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        let mut response = text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return text(StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(meta) = file.metadata().await else {
        return text(StatusCode::NOT_FOUND, "Not found");
    };
    if !meta.is_file() {
        return text(StatusCode::NOT_FOUND, "Not found");
    }
    let len = meta.len();
    let validators = Validators::new(&meta);
    let headers = request.headers();
    let head = request.method() == Method::HEAD;
    let prefs = compression::preferences(headers);
    let vary = compression::eligible(content_type, len);
    let range = if !head && prefs.identity_allowed() && validators.range_allowed(headers) {
        parse_range(headers, len)
    } else {
        ByteRange::None
    };
    let mut encoding = if range != ByteRange::None {
        Encoding::Identity
    } else if let Some(encoding) = prefs.select(vary) {
        encoding
    } else {
        return text(StatusCode::NOT_ACCEPTABLE, "Not acceptable");
    };
    if validators.not_modified(headers, encoding) {
        return unchanged(&validators, encoding, content_type, sharing, vary);
    }

    if range == ByteRange::Unsatisfiable {
        let mut response = text(StatusCode::RANGE_NOT_SATISFIABLE, "Range not satisfiable");
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes */{len}")).expect("valid range header"),
        );
        response
            .headers_mut()
            .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, PRIVATE_NO_STORE);
        if vary {
            response
                .headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        return response;
    }

    let mut compressed = None;
    if encoding != Encoding::Identity {
        // Keep at most two input buffers/compression jobs at once. Every encoded
        // response is ≤128 KiB (plus tiny encoding overhead); even at the current
        // 256-connection cap the retained response buffers are bounded to ~32 MiB.
        if let Ok(permit) = COMPRESSION_SLOTS.try_acquire() {
            let mut input = Vec::with_capacity(len as usize);
            let read = (&mut file)
                .take(MAX_COMPRESS_BYTES + 1)
                .read_to_end(&mut input)
                .await;
            if read.is_ok() && input.len() as u64 == len {
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    compression::encode(encoding, &input)
                })
                .await;
                if let Ok(Ok(data)) = result {
                    if data.len() <= MAX_COMPRESS_BYTES as usize + 1024
                        && (data.len() < len as usize || !prefs.identity_allowed())
                    {
                        compressed = Some(Bytes::from(data));
                    }
                }
            }
        }
        if compressed.is_none() {
            if !prefs.identity_allowed() {
                // Compatible compression is temporarily unavailable; don't send
                // identity to a client which explicitly refused it.
                let mut response = text(StatusCode::SERVICE_UNAVAILABLE, "Compression unavailable");
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                return response;
            }
            encoding = Encoding::Identity;
            if validators.not_modified(headers, encoding) {
                return unchanged(&validators, encoding, content_type, sharing, vary);
            }
            if file.seek(SeekFrom::Start(0)).await.is_err() {
                return text(StatusCode::NOT_FOUND, "Not found");
            }
        }
    }

    let (status, length, body, content_range) = match range {
        ByteRange::Valid { start, end } => {
            let length = end - start + 1;
            if file.seek(SeekFrom::Start(start)).await.is_err() {
                return text(StatusCode::NOT_FOUND, "Not found");
            }
            (
                StatusCode::PARTIAL_CONTENT,
                length,
                ResBody::File(FileBody {
                    file,
                    remaining: length,
                }),
                Some(format!("bytes {start}-{end}/{len}")),
            )
        }
        ByteRange::None => {
            let (length, body) = if let Some(bytes) = compressed {
                let length = bytes.len() as u64;
                (
                    length,
                    if head {
                        ResBody::empty()
                    } else {
                        ResBody::full(bytes)
                    },
                )
            } else {
                (
                    len,
                    if head {
                        ResBody::empty()
                    } else {
                        ResBody::File(FileBody {
                            file,
                            remaining: len,
                        })
                    },
                )
            };
            (StatusCode::OK, length, body, None)
        }
        ByteRange::Unsatisfiable => unreachable!("handled above"),
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    representation_headers(headers, &validators, encoding, content_type, sharing, vary);
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    if let Some(range) = content_range {
        headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&range).expect("valid range header"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn range(value: &str, len: u64) -> ByteRange {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_str(value).unwrap());
        parse_range(&headers, len)
    }

    #[test]
    fn ranges_and_overflow() {
        assert_eq!(
            range("bytes=0-0", 20),
            ByteRange::Valid { start: 0, end: 0 }
        );
        assert_eq!(
            range("bytes=3-", 20),
            ByteRange::Valid { start: 3, end: 19 }
        );
        assert_eq!(
            range("bytes=-5", 20),
            ByteRange::Valid { start: 15, end: 19 }
        );
        assert_eq!(
            range("bytes=3-100", 20),
            ByteRange::Valid { start: 3, end: 19 }
        );
        assert_eq!(range("bytes=30-", 20), ByteRange::Unsatisfiable);
        assert_eq!(range("bytes=-0", 20), ByteRange::Unsatisfiable);
        assert_eq!(range("bytes=0-0", 0), ByteRange::Unsatisfiable);
        assert_eq!(
            range("bytes=18446744073709551616-", 20),
            ByteRange::Unsatisfiable
        );
        assert_eq!(range("bytes=0-5,8-9", 20), ByteRange::None);
        assert_eq!(range("custom=0-5", 20), ByteRange::None);
    }

    fn validators() -> Validators {
        let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        Validators {
            modified: Some(modified),
            last_modified: Some(HeaderValue::from_str(&http_date(modified).unwrap()).unwrap()),
            fingerprint: Some("sample".into()),
        }
    }

    #[test]
    fn conditional_precedence_and_304_headers() {
        let validators = validators();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"mismatch\""),
        );
        headers.insert(
            header::IF_MODIFIED_SINCE,
            validators.last_modified.clone().unwrap(),
        );
        assert!(!validators.not_modified(&headers, Encoding::Identity));
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"sample-identity\""),
        );
        assert!(validators.not_modified(&headers, Encoding::Identity));
        assert!(!validators.not_modified(&headers, Encoding::Gzip));
        headers.remove(header::IF_NONE_MATCH);
        assert!(validators.not_modified(&headers, Encoding::Gzip));
        let response = unchanged(
            &validators,
            Encoding::Gzip,
            "text/css",
            Sharing::Private,
            true,
        );
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[header::ETAG], "W/\"sample-gzip\"");
        assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-cache"
        );
        assert!(response.headers().contains_key(header::LAST_MODIFIED));
        assert!(!response.headers().contains_key(header::CONTENT_LENGTH));
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
    }

    #[test]
    fn private_policy_and_if_range() {
        let validators = validators();
        assert_eq!(
            cache_policy("application/pdf", Sharing::Private),
            "private, no-store"
        );
        assert_eq!(
            cache_policy("image/jpeg", Sharing::Private),
            "private, no-store"
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_RANGE,
            HeaderValue::from_static("W/\"sample-identity\""),
        );
        assert!(!validators.range_allowed(&headers));
        headers.insert(header::IF_RANGE, validators.last_modified.clone().unwrap());
        assert!(validators.range_allowed(&headers));
        assert!(tags_match(
            "W/\"other\", \"sample-identity\"",
            Some("W/\"sample-identity\"")
        ));
        assert!(!tags_match(
            "\"something,sample-identity\"",
            Some("W/\"sample-identity\"")
        ));
        let mut representation = HeaderMap::new();
        representation_headers(
            &mut representation,
            &validators,
            Encoding::Identity,
            "text/css",
            Sharing::Private,
            true,
        );
        assert!(!representation.contains_key(header::CONTENT_ENCODING));
        assert_eq!(representation[header::ACCEPT_RANGES], "bytes");
    }

    #[tokio::test]
    async fn static_file_http_semantics() {
        use http_body_util::BodyExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        struct TempFile(std::path::PathBuf);
        impl Drop for TempFile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let file = TempFile(std::env::temp_dir().join(format!(
            "aws-static-{}-{}.css",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )));
        let plain = b"body { color: blue; }\n".repeat(1000);
        std::fs::write(&file.0, &plain).unwrap();

        let request = Request::builder()
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(())
            .unwrap();
        let compressed = static_response(&request, &file.0, "text/css", Sharing::Private).await;
        assert_eq!(compressed.status(), StatusCode::OK);
        assert_eq!(compressed.headers()[header::CONTENT_ENCODING], "gzip");
        let etag = compressed.headers()[header::ETAG].clone();
        let compressed_body = compressed.into_body().collect().await.unwrap().to_bytes();
        assert!(compressed_body.len() < plain.len());

        let request = Request::builder()
            .header(header::ACCEPT_ENCODING, "gzip")
            .header(header::IF_NONE_MATCH, etag)
            .body(())
            .unwrap();
        let unchanged = static_response(&request, &file.0, "text/css", Sharing::Private).await;
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
        assert!(!unchanged.headers().contains_key(header::CONTENT_LENGTH));
        assert!(unchanged
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty());

        let request = Request::builder()
            .header(header::ACCEPT_ENCODING, "br, gzip")
            .header(header::RANGE, "bytes=5-9")
            .body(())
            .unwrap();
        let partial = static_response(&request, &file.0, "text/css", Sharing::Private).await;
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(partial.headers()[header::CONTENT_LENGTH], "5");
        assert_eq!(
            partial.headers()[header::CONTENT_RANGE],
            format!("bytes 5-9/{}", plain.len()).as_str()
        );
        assert!(!partial.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(
            partial
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            &plain[5..10]
        );

        let request = Request::builder()
            .method(Method::HEAD)
            .header(header::RANGE, "bytes=0-3")
            .body(())
            .unwrap();
        let head = static_response(&request, &file.0, "text/css", Sharing::Private).await;
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(
            head.headers()[header::CONTENT_LENGTH],
            plain.len().to_string().as_str()
        );
        assert!(head
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty());

        let request = Request::builder()
            .header(header::RANGE, "bytes=999999-")
            .body(())
            .unwrap();
        let invalid = static_response(&request, &file.0, "text/css", Sharing::Private).await;
        assert_eq!(invalid.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            invalid.headers()[header::CONTENT_RANGE],
            format!("bytes */{}", plain.len()).as_str()
        );
    }
}
