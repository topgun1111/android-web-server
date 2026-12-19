//! P3.1: sınırlı sayaçlar ve anlık görüntü (snapshot).
//!
//! Kurallar: sunucuyu asla yavaşlatmaz (kilitsiz atomikler; kayan pencere için `try_lock`,
//! alınamazsa örnek atılır ve `dropped_samples` artar), bellek sabittir (olay kuyruğu yok,
//! yalnızca sayaçlar ve sabit kovalı histogram) ve hiçbir istek içeriği tutmaz: yol, sorgu,
//! çerez, IP ya da gövde YOKTUR; yalnızca rota kategorisi, durum sınıfı, bayt ve süre.
//!
//! Bayt anlamı: `body_bytes_handed` hyper'a teslim edilen gövde baytlarıdır (sıkıştırma
//! sonrası, başlıklar hariç). TCP'de ziyaretçiye ulaştığını doğrulamaz.
pub mod publish;

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Şema sürümü; alan eklenirse artar, mevcut alanlar anlam değiştirmez.
pub const SCHEMA_VERSION: u32 = 1;
/// Bu süreyi aşan istekler "yavaş" sayılır.
pub const SLOW_MS: u64 = 1000;
/// Gecikme kovalarının üst sınırları (ms); sonuncusu +∞.
pub const BUCKETS_MS: [u64; 12] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000];
const NB: usize = BUCKETS_MS.len() + 1;
/// Kayan pencere: 6 dilim × 10 sn = 60 sn.
const SLICE_SECS: u64 = 10;
const SLICES: usize = 6;

/// Rota kategorisi (gerçek yol değil; özel veri sızdırmaz).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Static,
    Php,
    Portal,
    /// Bulunamadı, kontrol ucu, yöntem/hedef reddi gibi içerik sunmayan yanıtlar.
    Other,
}

#[derive(Debug, Default, Clone, Copy)]
struct Slice {
    epoch: u64,
    requests: u64,
    buckets: [u64; NB],
}

#[derive(Debug)]
pub struct Telemetry {
    started: Instant,
    active: AtomicU64,
    requests: AtomicU64,
    s2xx: AtomicU64,
    s3xx: AtomicU64,
    s4xx: AtomicU64,
    s5xx: AtomicU64,
    k_static: AtomicU64,
    k_php: AtomicU64,
    k_portal: AtomicU64,
    k_other: AtomicU64,
    aborted: AtomicU64,
    slow: AtomicU64,
    body_bytes: AtomicU64,
    dropped_samples: AtomicU64,
    buckets: [AtomicU64; NB],
    window: Mutex<[Slice; SLICES]>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            active: AtomicU64::new(0),
            requests: AtomicU64::new(0),
            s2xx: AtomicU64::new(0),
            s3xx: AtomicU64::new(0),
            s4xx: AtomicU64::new(0),
            s5xx: AtomicU64::new(0),
            k_static: AtomicU64::new(0),
            k_php: AtomicU64::new(0),
            k_portal: AtomicU64::new(0),
            k_other: AtomicU64::new(0),
            aborted: AtomicU64::new(0),
            slow: AtomicU64::new(0),
            body_bytes: AtomicU64::new(0),
            dropped_samples: AtomicU64::new(0),
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            window: Mutex::new([Slice::default(); SLICES]),
        }
    }
}

/// İstek süresince yaşar; düşünce `active` her koşulda geri iner (erken dönüş, iptal, panik).
/// Bu yüzden aktif istek sayısı negatif olamaz.
#[derive(Debug)]
pub struct ActiveGuard(Arc<Telemetry>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Relaxed);
    }
}

fn bucket_of(ms: u64) -> usize {
    BUCKETS_MS
        .iter()
        .position(|&limit| ms <= limit)
        .unwrap_or(NB - 1)
}

/// Histogramdan yüzdelik: kovanın üst sınırı (aşırı kova için son sınırın 2 katı), ms.
fn percentile(buckets: &[u64; NB], total: u64, p: u64) -> Option<u64> {
    if total == 0 {
        return None;
    }
    let target = (total * p).div_ceil(100).max(1);
    let mut seen = 0;
    for (i, count) in buckets.iter().enumerate() {
        seen += count;
        if seen >= target {
            return Some(*BUCKETS_MS.get(i).unwrap_or(&(BUCKETS_MS[NB - 2] * 2)));
        }
    }
    None
}

impl Telemetry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// İstek başında çağrılır; dönen koruyucu istek bitene (gövde dahil) kadar tutulur.
    pub fn begin(self: &Arc<Self>) -> ActiveGuard {
        self.active.fetch_add(1, Relaxed);
        self.requests.fetch_add(1, Relaxed);
        ActiveGuard(self.clone())
    }

    /// İstek bittiğinde bir kez çağrılır. `complete=false`: gövde bitmeden bırakıldı (iptal).
    pub fn finish(&self, kind: Kind, status: u16, body_bytes: u64, total_ms: u64, complete: bool) {
        let class = match status {
            200..=299 => &self.s2xx,
            300..=399 => &self.s3xx,
            400..=499 => &self.s4xx,
            _ => &self.s5xx,
        };
        class.fetch_add(1, Relaxed);
        let by_kind = match kind {
            Kind::Static => &self.k_static,
            Kind::Php => &self.k_php,
            Kind::Portal => &self.k_portal,
            Kind::Other => &self.k_other,
        };
        by_kind.fetch_add(1, Relaxed);
        if !complete {
            self.aborted.fetch_add(1, Relaxed);
        }
        if total_ms >= SLOW_MS {
            self.slow.fetch_add(1, Relaxed);
        }
        self.body_bytes.fetch_add(body_bytes, Relaxed);
        let bucket = bucket_of(total_ms);
        self.buckets[bucket].fetch_add(1, Relaxed);

        let epoch = self.started.elapsed().as_secs() / SLICE_SECS;
        match self.window.try_lock() {
            Ok(mut window) => {
                let slice = &mut window[(epoch as usize) % SLICES];
                if slice.epoch != epoch {
                    *slice = Slice {
                        epoch,
                        ..Slice::default()
                    };
                }
                slice.requests += 1;
                slice.buckets[bucket] += 1;
            }
            Err(_) => {
                self.dropped_samples.fetch_add(1, Relaxed);
            }
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let now = self.started.elapsed().as_secs() / SLICE_SECS;
        let mut merged = [0u64; NB];
        let mut window_requests = 0;
        if let Ok(window) = self.window.lock() {
            for slice in window
                .iter()
                .filter(|s| s.requests > 0 && now - s.epoch.min(now) < SLICES as u64)
            {
                window_requests += slice.requests;
                for (m, b) in merged.iter_mut().zip(slice.buckets) {
                    *m += b;
                }
            }
        }
        let mut all = [0u64; NB];
        for (a, b) in all.iter_mut().zip(&self.buckets) {
            *a = b.load(Relaxed);
        }
        let all_total: u64 = all.iter().sum();
        Snapshot {
            schema: SCHEMA_VERSION,
            uptime_secs: self.started.elapsed().as_secs(),
            active_requests: self.active.load(Relaxed),
            requests_started: self.requests.load(Relaxed),
            requests_finished: all_total,
            status_2xx: self.s2xx.load(Relaxed),
            status_3xx: self.s3xx.load(Relaxed),
            status_4xx: self.s4xx.load(Relaxed),
            status_5xx: self.s5xx.load(Relaxed),
            kind_static: self.k_static.load(Relaxed),
            kind_php: self.k_php.load(Relaxed),
            kind_portal: self.k_portal.load(Relaxed),
            kind_other: self.k_other.load(Relaxed),
            aborted: self.aborted.load(Relaxed),
            slow: self.slow.load(Relaxed),
            body_bytes_handed: self.body_bytes.load(Relaxed),
            dropped_samples: self.dropped_samples.load(Relaxed),
            window_secs: SLICE_SECS * SLICES as u64,
            window_requests,
            p50_ms: percentile(&merged, window_requests, 50),
            p95_ms: percentile(&merged, window_requests, 95),
            all_time_p95_ms: percentile(&all, all_total, 95),
        }
    }
}

/// Bir andaki değerler. `None` = "veri yok" (sıfır DEĞİL); arayüz ikisini ayırt etmelidir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub schema: u32,
    pub uptime_secs: u64,
    pub active_requests: u64,
    pub requests_started: u64,
    pub requests_finished: u64,
    pub status_2xx: u64,
    pub status_3xx: u64,
    pub status_4xx: u64,
    pub status_5xx: u64,
    pub kind_static: u64,
    pub kind_php: u64,
    pub kind_portal: u64,
    pub kind_other: u64,
    pub aborted: u64,
    pub slow: u64,
    pub body_bytes_handed: u64,
    pub dropped_samples: u64,
    pub window_secs: u64,
    pub window_requests: u64,
    /// Kayan pencere yüzdelikleri (kova üst sınırı, ms); pencerede istek yoksa `None`.
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub all_time_p95_ms: Option<u64>,
}

impl Snapshot {
    /// Bağımlılıksız, sıralı alanlı JSON (şema sürümü 1).
    pub fn to_json(&self) -> String {
        let opt = |v: Option<u64>| v.map_or_else(|| "null".to_owned(), |v| v.to_string());
        let mut out = String::with_capacity(512);
        let _ =
            write!(
            out,
            "{{\"schema\":{},\"uptime_secs\":{},\"active_requests\":{},\"requests_started\":{},\
\"requests_finished\":{},\"status\":{{\"2xx\":{},\"3xx\":{},\"4xx\":{},\"5xx\":{}}},\
\"kind\":{{\"static\":{},\"php\":{},\"portal\":{},\"other\":{}}},\"aborted\":{},\"slow\":{},\
\"body_bytes_handed\":{},\"dropped_samples\":{},\"window_secs\":{},\"window_requests\":{},\
\"p50_ms\":{},\"p95_ms\":{},\"all_time_p95_ms\":{}}}",
            self.schema, self.uptime_secs, self.active_requests, self.requests_started,
            self.requests_finished, self.status_2xx, self.status_3xx, self.status_4xx,
            self.status_5xx, self.kind_static, self.kind_php, self.kind_portal, self.kind_other,
            self.aborted, self.slow, self.body_bytes_handed, self.dropped_samples,
            self.window_secs, self.window_requests, opt(self.p50_ms), opt(self.p95_ms),
            opt(self.all_time_p95_ms)
        );
        out
    }
}

#[cfg(test)]
mod tests;
