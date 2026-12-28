//! Google botu haberi: adında "Googlebot" (ya da Search Console denemesi) geçen istekte uygulamaya
//! tek satır yazılır: `AWS_BOT=<ad> <ip> <site>`.
//!
//! Bu yalnız bir İDDİADIR; adı herkes taklit edebilir. Gerçek olup olmadığına uygulama karar verir:
//! IP'nin adı `*.googlebot.com` olmalı ve o ad aynı IP'ye çözülmeli (GoogleVisit.java, GoogleVisit.cs).
//! Satır günlük dosyalarına ve telemetriye yazılmaz.
use hyper::header::{self, HeaderMap};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Aynı IP için iki satır arasındaki en kısa süre.
const PER_IP: Duration = Duration::from_secs(600);
/// Bu kadar IP hatırlanır; dolunca süresi geçenler silinir, yer yoksa satır yazılmaz (sel koruması).
const MAX_IPS: usize = 64;

#[derive(Default)]
pub struct Bots {
    seen: Mutex<HashMap<IpAddr, Instant>>,
}

fn claimed(agent: &str) -> Option<&'static str> {
    [
        ("google-inspectiontool", "Google-InspectionTool"),
        ("googlebot", "Googlebot"),
    ]
    .into_iter()
    .find_map(|(token, name)| agent.contains(token).then_some(name))
}

/// Tünel ziyaretçileri loopback'ten gelir; gerçek adres Cloudflare başlığındadır.
fn client(headers: &HeaderMap, remote: SocketAddr) -> Option<IpAddr> {
    if !remote.ip().is_loopback() {
        return Some(remote.ip());
    }
    headers
        .get("cf-connecting-ip")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Host başlığı yalnız harf, rakam, nokta ve tire içeriyorsa kullanılır.
fn site(headers: &HeaderMap) -> &str {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(|host| host.split(':').next().unwrap_or(""))
        .filter(|host| {
            (1..=253).contains(&host.len())
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
        .unwrap_or("-")
}

impl Bots {
    /// Bildirilecek satır; bot değilse ya da yakın zamanda bildirildiyse None.
    pub fn line(&self, headers: &HeaderMap, remote: SocketAddr, now: Instant) -> Option<String> {
        let agent = headers.get(header::USER_AGENT)?.to_str().ok()?;
        let name = claimed(&agent.to_ascii_lowercase())?;
        let ip = client(headers, remote)?;
        let mut seen = self.seen.lock().ok()?;
        let fresh = |at: &Instant| now.saturating_duration_since(*at) < PER_IP;
        if seen.get(&ip).is_some_and(fresh) {
            return None;
        }
        if seen.len() >= MAX_IPS {
            seen.retain(|_, at| fresh(at));
            if seen.len() >= MAX_IPS {
                return None;
            }
        }
        seen.insert(ip, now);
        Some(format!("AWS_BOT={name} {ip} {}", site(headers)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderValue;

    const REAL: &str = "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";

    fn headers(agent: &str, ip: &str, host: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(header::USER_AGENT, HeaderValue::from_str(agent).unwrap());
        map.insert("cf-connecting-ip", HeaderValue::from_str(ip).unwrap());
        map.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        map
    }
    fn local() -> SocketAddr {
        "127.0.0.1:5000".parse().unwrap()
    }

    #[test]
    fn a_visit_is_reported_once_per_period() {
        let bots = Bots::default();
        let now = Instant::now();
        let map = headers(REAL, "66.249.66.1", "example.com:443");
        assert_eq!(
            bots.line(&map, local(), now).as_deref(),
            Some("AWS_BOT=Googlebot 66.249.66.1 example.com")
        );
        assert_eq!(bots.line(&map, local(), now + PER_IP / 2), None);
        assert!(bots.line(&map, local(), now + PER_IP).is_some());
        let tool = headers("x Google-InspectionTool/1.0;", "2001:4860:4801::1", "a b");
        assert_eq!(
            bots.line(&tool, local(), now).as_deref(),
            Some("AWS_BOT=Google-InspectionTool 2001:4860:4801::1 -")
        );
    }

    #[test]
    fn people_and_broken_requests_are_ignored() {
        let bots = Bots::default();
        let now = Instant::now();
        for map in [
            headers("Mozilla/5.0 Chrome/140", "66.249.66.1", "example.com"),
            headers(REAL, "not-an-ip", "example.com"),
            HeaderMap::new(),
        ] {
            assert_eq!(bots.line(&map, local(), now), None);
        }
        // Doğrudan bağlanan biri Cloudflare başlığını taklit edemez.
        let fake = headers(REAL, "66.249.66.1", "example.com");
        assert_eq!(
            bots.line(&fake, "192.168.1.9:4000".parse().unwrap(), now)
                .as_deref(),
            Some("AWS_BOT=Googlebot 192.168.1.9 example.com")
        );
    }

    #[test]
    fn a_flood_of_addresses_is_bounded() {
        let bots = Bots::default();
        let now = Instant::now();
        let lines = (0..=255u8)
            .filter(|n| {
                bots.line(&headers(REAL, &format!("10.0.0.{n}"), "a"), local(), now)
                    .is_some()
            })
            .count();
        assert_eq!(lines, MAX_IPS);
        let later = now + PER_IP;
        assert!(bots
            .line(&headers(REAL, "10.0.1.1", "a"), local(), later)
            .is_some());
    }
}
