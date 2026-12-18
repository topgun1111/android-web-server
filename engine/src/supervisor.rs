//! P2.1 PHP işçi denetimi: ölen (veya yanıt vermeyen) işçiyi geri açar.
//!
//! - Sağlık: süreç canlı mı (her `poll_interval`), isteğe bağlı FastCGI bağlantı yoklaması
//!   (her `probe_interval`; art arda `probe_strikes` kez bağlanamazsa işçi ölü sayılır).
//! - Yeniden başlatma: üstel bekleme (0,5 sn → en çok 30 sn) + küçük rastgele ek (%0–10).
//! - Bütçe: `window` içinde en çok `max_restarts`; aşılırsa [`BudgetExhausted`] → çıkış kodu 3.
//! - Durum satırları: yeniden başlatırken DEGRADED "php restarting (n/5)", düzelince READY.
//!
//! Uç noktalar (soket yolu / port) çalıştırıcının [`WorkerSet`] uygulamasında korunur.
use crate::config::FastCgiEndpoint;
use crate::php::process::endpoint_accepts;
use crate::status::{self, exit, State};
use std::collections::VecDeque;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct RestartPolicy {
    /// İlk yeniden başlatmadan önceki bekleme; her denemede ikiye katlanır.
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    /// `window` içinde izin verilen en çok yeniden başlatma.
    pub max_restarts: usize,
    pub window: Duration,
    /// Süreç canlılık denetimi aralığı.
    pub poll_interval: Duration,
    /// FastCGI bağlantı yoklaması aralığı (None = kapalı).
    pub probe_interval: Option<Duration>,
    /// Art arda bu kadar başarısız yoklama = takılmış işçi.
    pub probe_strikes: u32,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_restarts: 5,
            window: Duration::from_secs(300),
            poll_interval: Duration::from_millis(500),
            probe_interval: Some(Duration::from_secs(5)),
            probe_strikes: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// `attempt`/`max_restarts` numaralı denemeyi `delay` sonra yap.
    Restart { attempt: usize, delay: Duration },
    /// Bütçe bitti: çalıştırıcı `exit::PHP_RESTART_BUDGET` ile çıkmalı.
    GiveUp,
}

/// Saf bütçe/bekleme hesabı (sahte saatle test edilir).
#[derive(Debug)]
pub struct RestartBudget {
    policy: RestartPolicy,
    history: VecDeque<Instant>,
}

impl RestartBudget {
    pub fn new(policy: RestartPolicy) -> Self {
        Self {
            policy,
            history: VecDeque::new(),
        }
    }

    /// Bir arıza bildirir; yeniden başlatma kararı ve beklemeyi döndürür.
    pub fn on_failure(&mut self, now: Instant) -> Decision {
        while self
            .history
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= self.policy.window)
        {
            self.history.pop_front();
        }
        if self.history.len() >= self.policy.max_restarts {
            return Decision::GiveUp;
        }
        self.history.push_back(now);
        let attempt = self.history.len();
        Decision::Restart {
            attempt,
            delay: jitter(self.base_delay(attempt), self.policy.max_backoff),
        }
    }

    /// Ek rastgelelik olmadan bekleme: initial * 2^(attempt-1), en çok max_backoff.
    pub fn base_delay(&self, attempt: usize) -> Duration {
        let shift = attempt.saturating_sub(1).min(20) as u32;
        self.policy
            .initial_backoff
            .saturating_mul(1 << shift)
            .min(self.policy.max_backoff)
    }

    pub fn policy(&self) -> &RestartPolicy {
        &self.policy
    }
}

/// %0–10 ek (rand crate olmadan), üst sınırı aşmaz.
fn jitter(base: Duration, max: Duration) -> Duration {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(Instant::now().elapsed().as_nanos());
    let extra = base.mul_f64((hasher.finish() % 1000) as f64 / 10_000.0);
    (base + extra).min(max.max(base))
}

/// Çalıştırıcının denetlenen işçileri. Windows: N tek süreçli php-cgi; Android: 1 FPM ana süreci.
pub trait WorkerSet {
    fn count(&self) -> usize;
    /// Süreç hâlâ çalışıyor mu.
    fn is_alive(&mut self, index: usize) -> bool;
    /// Yoklama için uç nokta (None = bu işçi şu an kapalı).
    fn endpoint(&self, index: usize) -> Option<FastCgiEndpoint>;
    /// İşçiyi öldür ve artıklarını temizle (tekrar çağrılabilir). Bekleme öncesi çağrılır.
    fn stop(&mut self, index: usize);
    /// İşçiyi aynı uç noktada yeniden aç (gerekirse yeni port) ve hazır olmasını bekle.
    fn start(&mut self, index: usize) -> impl Future<Output = io::Result<()>>;
    /// Her denetim turunda çağrılır (ör. FPM günlüğünü aktarmak).
    fn tick(&mut self) {}
}

/// Bütçe tükendi; çıkış kodu [`exit::PHP_RESTART_BUDGET`].
#[derive(Debug, PartialEq, Eq)]
pub struct BudgetExhausted;

impl BudgetExhausted {
    pub const EXIT_CODE: u8 = exit::PHP_RESTART_BUDGET;
}

/// İşçileri sonsuza dek denetler; yalnızca bütçe tükenince döner. Durdurmak için future'ı bırakın
/// (çalıştırıcı `select!` ile sinyal/stdin/HTTP görevine karşı yarıştırır).
pub async fn supervise<W: WorkerSet>(workers: &mut W, policy: RestartPolicy) -> BudgetExhausted {
    let max = policy.max_restarts;
    let mut budget = RestartBudget::new(policy.clone());
    let mut strikes = vec![0u32; workers.count()];
    let mut next_probe = policy.probe_interval.map(|i| Instant::now() + i);
    loop {
        workers.tick();
        let mut failed = (0..workers.count())
            .find(|&i| !workers.is_alive(i))
            .map(|i| (i, "exited"));
        if failed.is_none() && next_probe.is_some_and(|t| Instant::now() >= t) {
            next_probe = policy.probe_interval.map(|i| Instant::now() + i);
            for (i, strike) in strikes.iter_mut().enumerate() {
                let ok = match workers.endpoint(i) {
                    Some(endpoint) => endpoint_accepts(&endpoint).await,
                    None => true,
                };
                *strike = if ok { 0 } else { *strike + 1 };
                if *strike >= policy.probe_strikes.max(1) && failed.is_none() {
                    failed = Some((i, "not responding"));
                }
            }
        }

        if let Some((index, mut why)) = failed {
            strikes[index] = 0;
            loop {
                let (attempt, delay) = match budget.on_failure(Instant::now()) {
                    Decision::GiveUp => {
                        eprintln!("AWS-ENGINE PHP restart budget exhausted ({max} restarts)");
                        return BudgetExhausted;
                    }
                    Decision::Restart { attempt, delay } => (attempt, delay),
                };
                // Ayrıntı kayda; durum satırında kullanıcı verisi yok.
                eprintln!(
                    "AWS-ENGINE PHP worker {index} {why}; restart {attempt}/{max} in {} ms",
                    delay.as_millis()
                );
                status::emit(
                    State::Degraded,
                    &format!("php restarting ({attempt}/{max})"),
                );
                workers.stop(index);
                tokio::time::sleep(delay).await;
                match workers.start(index).await {
                    Ok(()) => break,
                    Err(error) => {
                        eprintln!("AWS-ENGINE PHP worker {index} restart failed: {error}");
                        why = "restart failed";
                    }
                }
            }
            if (0..workers.count()).all(|i| workers.is_alive(i)) {
                status::emit(State::Ready, "php restarted");
            }
            continue;
        }
        tokio::time::sleep(policy.poll_interval).await;
    }
}

/// Dinleyici bağlama hatasını çıkış koduna çevirir: dolu port → 4, diğerleri → 1.
pub fn bind_exit_code(error: &io::Error) -> u8 {
    match error.kind() {
        io::ErrorKind::AddrInUse => exit::PORT_IN_USE,
        // Windows: başka bir sürecin özel kullandığı / Hyper-V'nin ayırdığı port (WSAEACCES).
        #[cfg(windows)]
        io::ErrorKind::PermissionDenied => exit::PORT_IN_USE,
        _ => exit::STARTUP_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn policy(max_restarts: usize) -> RestartPolicy {
        RestartPolicy {
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_restarts,
            window: Duration::from_secs(300),
            poll_interval: Duration::from_millis(5),
            probe_interval: None,
            probe_strikes: 3,
        }
    }

    #[test]
    fn backoff_doubles_with_jitter_and_cap() {
        let mut b = RestartBudget::new(RestartPolicy {
            max_restarts: 10,
            ..policy(10)
        });
        let t0 = Instant::now();
        let mut expected = Duration::from_millis(500);
        for n in 1..=8 {
            let Decision::Restart { attempt, delay } = b.on_failure(t0) else {
                panic!("budget");
            };
            assert_eq!(attempt, n);
            let base = expected.min(Duration::from_secs(30));
            assert!(delay >= base && delay <= base.mul_f64(1.1).min(Duration::from_secs(30)));
            expected *= 2;
        }
        assert_eq!(b.base_delay(7), Duration::from_secs(30));
    }

    #[test]
    fn budget_exhausts_then_recovers_after_window() {
        let mut b = RestartBudget::new(policy(5));
        let t0 = Instant::now();
        for i in 0..5u64 {
            assert!(matches!(
                b.on_failure(t0 + Duration::from_secs(i * 10)),
                Decision::Restart { .. }
            ));
        }
        assert_eq!(b.on_failure(t0 + Duration::from_secs(60)), Decision::GiveUp);
        // İlk arıza 5 dakikalık pencereden çıkınca bir hak açılır (geçmiş 4 + yeni = 5).
        assert!(matches!(
            b.on_failure(t0 + Duration::from_secs(301)),
            Decision::Restart { attempt: 5, .. }
        ));
        assert_eq!(
            b.on_failure(t0 + Duration::from_secs(302)),
            Decision::GiveUp
        );
    }

    /// Sahte işçi kümesi: `alive` false olunca ölü; `start` sonucu `fail_starts`'a bağlı.
    struct Fake {
        alive: Vec<bool>,
        fail_starts: bool,
        starts: Arc<AtomicUsize>,
        stops: usize,
    }

    impl WorkerSet for Fake {
        fn count(&self) -> usize {
            self.alive.len()
        }
        fn is_alive(&mut self, i: usize) -> bool {
            self.alive[i]
        }
        fn endpoint(&self, _: usize) -> Option<FastCgiEndpoint> {
            None
        }
        fn stop(&mut self, i: usize) {
            self.alive[i] = false;
            self.stops += 1;
        }
        async fn start(&mut self, i: usize) -> io::Result<()> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if self.fail_starts {
                return Err(io::Error::other("nope"));
            }
            self.alive[i] = true;
            Ok(())
        }
    }

    fn fast(max: usize) -> RestartPolicy {
        RestartPolicy {
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(4),
            ..policy(max)
        }
    }

    #[tokio::test]
    async fn exhausted_budget_returns_exit_code_3() {
        let starts = Arc::new(AtomicUsize::new(0));
        let mut set = Fake {
            alive: vec![true, false],
            fail_starts: true,
            starts: starts.clone(),
            stops: 0,
        };
        let result = tokio::time::timeout(Duration::from_secs(5), supervise(&mut set, fast(5)))
            .await
            .expect("supervisor must give up");
        assert_eq!(result, BudgetExhausted);
        assert_eq!(BudgetExhausted::EXIT_CODE, 3);
        assert_eq!(starts.load(Ordering::SeqCst), 5);
        assert!(set.alive[0], "healthy worker untouched");
    }

    #[tokio::test]
    async fn dead_worker_is_restarted_and_supervisor_keeps_running() {
        let starts = Arc::new(AtomicUsize::new(0));
        let mut set = Fake {
            alive: vec![true, false, true],
            fail_starts: false,
            starts: starts.clone(),
            stops: 0,
        };
        let r =
            tokio::time::timeout(Duration::from_millis(200), supervise(&mut set, fast(5))).await;
        assert!(r.is_err(), "still supervising");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(set.alive, vec![true, true, true]);
        assert_eq!(set.stops, 1);
    }

    #[tokio::test]
    async fn hung_worker_detected_by_probe() {
        // Kimse dinlemiyor: bağlantı reddedilir → 2 yoklamada takılmış sayılır.
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        struct Hung(Fake, FastCgiEndpoint);
        impl WorkerSet for Hung {
            fn count(&self) -> usize {
                1
            }
            fn is_alive(&mut self, i: usize) -> bool {
                self.0.is_alive(i)
            }
            fn endpoint(&self, _: usize) -> Option<FastCgiEndpoint> {
                Some(self.1.clone())
            }
            fn stop(&mut self, i: usize) {
                self.0.stop(i)
            }
            async fn start(&mut self, i: usize) -> io::Result<()> {
                self.0.start(i).await
            }
        }
        let starts = Arc::new(AtomicUsize::new(0));
        let mut set = Hung(
            Fake {
                alive: vec![true],
                fail_starts: false,
                starts: starts.clone(),
                stops: 0,
            },
            FastCgiEndpoint::Tcp(addr),
        );
        let p = RestartPolicy {
            probe_interval: Some(Duration::from_millis(10)),
            probe_strikes: 2,
            ..fast(5)
        };
        // Windows reddedilen bağlantıyı ~2 sn yeniden dener; yoklamalar orada yavaş biter.
        let _ = tokio::time::timeout(Duration::from_secs(15), supervise(&mut set, p)).await;
        assert!(starts.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn bind_errors_map_to_exit_codes() {
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let err = std::net::TcpListener::bind(busy.local_addr().unwrap()).unwrap_err();
        assert_eq!(bind_exit_code(&err), exit::PORT_IN_USE);
        assert_eq!(
            bind_exit_code(&io::Error::from(io::ErrorKind::InvalidInput)),
            exit::STARTUP_ERROR
        );
    }
}
