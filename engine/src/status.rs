//! P2 çalıştırıcı → uygulama durum sözleşmesi (lead). Java (WebService) ve C# (Program.cs) bu satırları okur.
//!
//! Satırlar stderr'e tek tek yazılır:
//!   AWS_STATE=STARTING
//!   AWS_STATE=READY
//!   AWS_STATE=DEGRADED <kısa neden, kullanıcı verisi içermez>
//!   AWS_STATE=STOPPING
//!   AWS_STATE=STOPPED
//!   AWS_BOT=<ad> <ip> <site> <kod> <yol>   (Google botu iddiası; bkz. bots.rs, günlüklere yazılmaz)
//! Android uyumluluğu için READY ile birlikte `AWS_RUST_HTTP=ready` yazılmaya devam eder.
//!
//! Çıkış kodları (motor modu):
//!   0 = istekle durdu (Enter/stdin kapandı/SIGTERM)  → uygulama yeniden başlatmaz
//!   1 = başlatma hatası (yanlış ayar, eksik dosya)   → yeniden başlatmanın anlamı yok
//!   3 = PHP yeniden başlatma bütçesi tükendi           → uygulama bir kez bekleyip yeniden deneyebilir
//!   4 = bağlantı noktası dolu                          → kullanıcıya göster, yeniden başlatma
//!   5 = HTTP dinleyicisi beklenmedik şekilde durdu    → uygulama yeniden deneyebilir
use crate::logging::LogSink;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

static LAST: Mutex<Option<(State, String)>> = Mutex::new(None);
static SINK: OnceLock<Arc<LogSink>> = OnceLock::new();

/// P3.2: durum geçişleri (yeniden başlatma nedenleri dahil) `service.log`'a da yazılır.
pub fn set_log_sink(sink: Arc<LogSink>) {
    let _ = SINK.set(sink);
}

/// Son yayımlanan durum ve nedeni (telemetri dosyası için). Henüz yoksa `None`.
pub fn current() -> Option<(State, String)> {
    LAST.lock().ok().and_then(|last| last.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Ready,
    Degraded,
    Stopping,
    Stopped,
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Starting => "STARTING",
            Self::Ready => "READY",
            Self::Degraded => "DEGRADED",
            Self::Stopping => "STOPPING",
            Self::Stopped => "STOPPED",
        })
    }
}

/// Durum satırını yazar. `reason` tek satıra indirgenir ve kısaltılır.
pub fn emit(state: State, reason: &str) {
    let reason: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(160)
        .collect();
    let reason = reason.trim();
    if let Ok(mut last) = LAST.lock() {
        *last = Some((state, reason.to_owned()));
    }
    if let Some(sink) = SINK.get() {
        let level = if state == State::Degraded {
            "warn"
        } else {
            "info"
        };
        sink.service(level, &format!("{state} {reason}"));
    }
    if reason.is_empty() {
        eprintln!("AWS_STATE={state}");
    } else {
        eprintln!("AWS_STATE={state} {reason}");
    }
}

pub mod exit {
    pub const STOPPED: u8 = 0;
    pub const STARTUP_ERROR: u8 = 1;
    pub const PHP_RESTART_BUDGET: u8 = 3;
    pub const PORT_IN_USE: u8 = 4;
    pub const HTTP_FAILED: u8 = 5;
}
