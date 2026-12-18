//! Bounded static-text compression. Dynamic PHP responses are deliberately excluded:
//! compressing secret-bearing responses which reflect user input can expose secrets.
use bytes::Bytes;
use hyper::header::{self, HeaderMap};
use std::io::{self, Write};
use tokio::sync::Semaphore;

pub(super) const MAX_COMPRESS_BYTES: u64 = 128 * 1024;
const MIN_COMPRESS_BYTES: u64 = 512;
/// Do not consume every blocking/CPU worker on a phone, even under concurrent requests.
pub(super) static COMPRESSION_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Encoding {
    Identity,
    Gzip,
    Brotli,
}

impl Encoding {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::Brotli => "br",
        }
    }
}

pub(super) fn eligible(content_type: &str, length: u64) -> bool {
    (MIN_COMPRESS_BYTES..=MAX_COMPRESS_BYTES).contains(&length)
        && matches!(
            content_type,
            "text/css" | "text/javascript" | "image/svg+xml"
        )
}

/// Parse explicit q-values before wildcard defaults. Identity is acceptable by default,
/// unless it is excluded by its own q=0 or by *;q=0.
pub(super) fn preferences(headers: &HeaderMap) -> Preferences {
    let mut quality = [None; 4]; // gzip, br, identity, wildcard
    for value in headers.get_all(header::ACCEPT_ENCODING).iter() {
        let Ok(text) = value.to_str() else { continue };
        for item in text.split(',') {
            let mut pieces = item.split(';');
            let name = pieces.next().unwrap_or("").trim();
            let index = if name.eq_ignore_ascii_case("gzip") {
                0
            } else if name.eq_ignore_ascii_case("br") {
                1
            } else if name.eq_ignore_ascii_case("identity") {
                2
            } else if name == "*" {
                3
            } else {
                continue;
            };
            let mut q = 1.0_f32;
            for parameter in pieces {
                if let Some((key, value)) = parameter.trim().split_once('=') {
                    if key.trim().eq_ignore_ascii_case("q") {
                        q = value
                            .trim()
                            .parse::<f32>()
                            .ok()
                            .filter(|v| (0.0..=1.0).contains(v))
                            .unwrap_or(0.0);
                    }
                }
            }
            // Duplicate entries are unusual; retain the larger advertised quality.
            quality[index] = Some(quality[index].map_or(q, |old: f32| old.max(q)));
        }
    }
    let wildcard = quality[3];
    Preferences {
        gzip: quality[0].or(wildcard).unwrap_or(0.0),
        brotli: quality[1].or(wildcard).unwrap_or(0.0),
        identity: quality[2].unwrap_or(if wildcard == Some(0.0) { 0.0 } else { 1.0 }),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Preferences {
    gzip: f32,
    brotli: f32,
    identity: f32,
}
impl Preferences {
    pub(super) fn identity_allowed(self) -> bool {
        self.identity > 0.0
    }

    pub(super) fn select(self, can_compress: bool) -> Option<Encoding> {
        let mut chosen = self
            .identity_allowed()
            .then_some((Encoding::Identity, self.identity));
        if can_compress {
            // Prefer Brotli, then gzip, on equal quality values. Both use fast levels.
            for (encoding, q) in [(Encoding::Gzip, self.gzip), (Encoding::Brotli, self.brotli)] {
                if q > 0.0 && chosen.is_none_or(|(_, best)| q >= best) {
                    chosen = Some((encoding, q));
                }
            }
        }
        chosen.map(|(encoding, _)| encoding)
    }
}

pub(super) fn encode(encoding: Encoding, plain: &[u8]) -> io::Result<Vec<u8>> {
    match encoding {
        Encoding::Identity => Ok(plain.to_vec()),
        Encoding::Gzip => {
            let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            writer.write_all(plain)?;
            writer.finish()
        }
        Encoding::Brotli => {
            // Small window and quality 3: prioritize a lightweight phone/server CPU.
            let mut writer = brotli::CompressorWriter::new(Vec::new(), 4096, 3, 18);
            writer.write_all(plain)?;
            Ok(writer.into_inner())
        }
    }
}

/// Optional path for a caller which has already established an anonymous, explicitly
/// public, non-secret dynamic response (never call for authenticated pages).
/// The response is small and only compressed when doing so saves bandwidth.
pub(super) async fn compress_public_bytes(
    request_headers: &HeaderMap,
    plain: &Bytes,
    content_type: &str,
) -> Option<(Encoding, Bytes)> {
    let media_type = content_type.split(';').next()?.trim();
    if !(MIN_COMPRESS_BYTES..=MAX_COMPRESS_BYTES).contains(&(plain.len() as u64))
        || !matches!(
            media_type,
            "text/html"
                | "text/plain"
                | "text/css"
                | "text/javascript"
                | "application/json"
                | "image/svg+xml"
        )
    {
        return None;
    }
    let encoding = preferences(request_headers).select(true)?;
    if encoding == Encoding::Identity {
        return None;
    }
    let permit = COMPRESSION_SLOTS.try_acquire().ok()?;
    let input = plain.clone();
    let compressed = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        encode(encoding, &input)
    })
    .await
    .ok()?
    .ok()?;
    (compressed.len() < plain.len()).then(|| (encoding, Bytes::from(compressed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderValue;
    use std::io::Read;

    fn choose(value: &str, eligible: bool) -> Option<Encoding> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_str(value).unwrap(),
        );
        preferences(&headers).select(eligible)
    }

    #[test]
    fn negotiate_quality_and_identity() {
        assert_eq!(choose("gzip, br", true), Some(Encoding::Brotli));
        assert_eq!(choose("br;q=0, gzip", true), Some(Encoding::Gzip));
        assert_eq!(choose("gzip;q=0.5", true), Some(Encoding::Identity));
        assert_eq!(choose("*;q=0, gzip", true), Some(Encoding::Gzip));
        assert_eq!(choose("identity;q=0, gzip", false), None);
        assert_eq!(choose("*;q=0", true), None);
        assert_eq!(
            preferences(&HeaderMap::new()).select(true),
            Some(Encoding::Identity)
        );
        assert!(!eligible("text/html; charset=utf-8", 4096));
        assert!(!eligible("image/jpeg", 4096));
        assert!(!eligible("text/css", MAX_COMPRESS_BYTES + 1));
    }

    #[test]
    fn compressed_round_trip() {
        let source = b"body { color: blue; }\n".repeat(1000);
        for encoding in [Encoding::Gzip, Encoding::Brotli] {
            let data = encode(encoding, &source).unwrap();
            assert!(data.len() < source.len());
            let mut output = Vec::new();
            match encoding {
                Encoding::Gzip => {
                    flate2::read::GzDecoder::new(&data[..])
                        .read_to_end(&mut output)
                        .unwrap();
                }
                Encoding::Brotli => {
                    brotli::Decompressor::new(&data[..], 4096)
                        .read_to_end(&mut output)
                        .unwrap();
                }
                Encoding::Identity => unreachable!(),
            }
            assert_eq!(output, source);
        }
    }
}
