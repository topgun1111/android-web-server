//! Google botu haberi: adında "Googlebot" (ya da Search Console denemesi) geçen her istekte uygulamaya
//! tek satır yazılır: `AWS_BOT=<ad> <ip> <site> <durum kodu> <yol>` (yol sorgusuzdur).
//!
//! Bu yalnız bir İDDİADIR; adı herkes taklit edebilir. Gerçek olup olmadığına uygulama karar verir:
//! IP'nin adı `*.googlebot.com` olmalı ve o ad aynı IP'ye çözülmeli (GoogleVisit.java, GoogleVisit.cs).
//! Satır günlük dosyalarına ve telemetriye yazılmaz.
use hyper::header::{self, HeaderMap};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_secs(60);
/// Bir IP için bir dakikada en çok satır.
const PER_IP: u32 = 30;
/// Bu kadar IP hatırlanır; dolunca süresi geçenler silinir, yer yoksa satır yazılmaz (sel koruması).
const MAX_IPS: usize = 64;
const MAX_PATH: usize = 200;

#[derive(Default)]
pub struct Bots {
    seen: Mutex<HashMap<IpAddr, (Instant, u32)>>,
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

/// Yol istekte kodlanmış gelir (boşluk ve denetim karakteri içermez); uzunu kısaltılır.
fn page(path: &str) -> String {
    path.chars()
        .filter(char::is_ascii_graphic)
        .take(MAX_PATH)
        .collect()
}

impl Bots {
    /// Bildirilecek satırın durum kodundan önceki ve sonraki yarısı; bot değilse ya da sınır dolduysa None.
    pub fn claim(
        &self,
        headers: &HeaderMap,
        path: &str,
        remote: SocketAddr,
        now: Instant,
    ) -> Option<(String, String)> {
        let agent = headers.get(header::USER_AGENT)?.to_str().ok()?;
        let name = claimed(&agent.to_ascii_lowercase())?;
        let ip = client(headers, remote)?;
        let mut seen = self.seen.lock().ok()?;
        let fresh = |at: Instant| now.saturating_duration_since(at) < PERIOD;
        if !seen.contains_key(&ip) && seen.len() >= MAX_IPS {
            seen.retain(|_, (at, _)| fresh(*at));
            if seen.len() >= MAX_IPS {
                return None;
            }
        }
        let entry = seen.entry(ip).or_insert((now, 0));
        if !fresh(entry.0) {
            *entry = (now, 0);
        }
        if entry.1 >= PER_IP {
            return None;
        }
        entry.1 += 1;
        Some((format!("AWS_BOT={name} {ip} {}", site(headers)), page(path)))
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
    fn a_visit_names_the_bot_the_site_and_the_page() {
        let bots = Bots::default();
        let now = Instant::now();
        let map = headers(REAL, "66.249.66.1", "example.com:443");
        let (head, path) = bots.claim(&map, "/games/taxi/", local(), now).unwrap();
        assert_eq!(head, "AWS_BOT=Googlebot 66.249.66.1 example.com");
        assert_eq!(path, "/games/taxi/");
        let tool = headers("x Google-InspectionTool/1.0;", "2001:4860:4801::1", "a b");
        let long = format!("/{}", "a".repeat(500));
        let (head, path) = bots.claim(&tool, &long, local(), now).unwrap();
        assert_eq!(head, "AWS_BOT=Google-InspectionTool 2001:4860:4801::1 -");
        assert_eq!(path.len(), MAX_PATH);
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
            assert_eq!(bots.claim(&map, "/", local(), now), None);
        }
        // Doğrudan bağlanan biri Cloudflare başlığını taklit edemez.
        let fake = headers(REAL, "66.249.66.1", "example.com");
        let lan = "192.168.1.9:4000".parse().unwrap();
        assert_eq!(
            bots.claim(&fake, "/", lan, now).unwrap().0,
            "AWS_BOT=Googlebot 192.168.1.9 example.com"
        );
    }

    #[test]
    fn a_flood_is_bounded() {
        let bots = Bots::default();
        let now = Instant::now();
        let ask = |ip: &str, at| {
            bots.claim(&headers(REAL, ip, "a"), "/", local(), at)
                .is_some()
        };
        assert_eq!((0..100).filter(|_| ask("10.0.0.0", now)).count(), 30);
        let ips = (1..=255u8).filter(|n| ask(&format!("10.0.0.{n}"), now));
        assert_eq!(ips.count(), MAX_IPS - 1);
        let later = now + PERIOD;
        assert!(ask("10.0.0.0", later) && ask("10.0.1.1", later));
    }
}
