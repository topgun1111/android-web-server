//! P3.1/P3.3: telemetri anlık görüntüsünü yerel bir dosyaya yayımlar (ağ uç noktası YOK).
//!
//! Neden dosya? Ana dinleyici Cloudflare tüneliyle internete açık ve tünel trafiği loopback'ten
//! gelir; oraya bir "durum" rotası koymak herkese açık olurdu. Uygulama-özel (site klasörü dışındaki)
//! bir dosya hem Java hem C# tarafından bağımlılıksız okunur ve sunucuyu yavaşlatmaz.
//!
//! Dosya: `<state-dir>/telemetry.json`, her yazımda atomik değiştirilir (önce `.tmp`, sonra rename).
//! Arayüz `written_unix` değeri eskiyse (>15 sn) "sunucu çalışmıyor / veri yok" göstermelidir.
use super::Telemetry;
use crate::logging::LogSink;
use crate::status;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FILE_NAME: &str = "telemetry.json";
/// Dosya şeması; anlık görüntü şemasından (`stats.schema`) bağımsızdır.
pub const FILE_SCHEMA: u32 = 1;
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Dosya içeriği. `running=false` son yazımda (kapanış) kullanılır.
pub fn render(
    telemetry: &Telemetry,
    generation: u64,
    running: bool,
    logs: Option<&LogSink>,
) -> String {
    let (state, reason) = status::current()
        .map_or(("UNKNOWN".to_owned(), String::new()), |(s, r)| {
            (s.to_string(), r)
        });
    let logs_json = logs.map_or_else(
        || "null".to_owned(),
        |sink| {
            let stats = sink.stats();
            format!(
                "{{\"dropped\":{},\"write_errors\":{},\"degraded\":{}}}",
                stats.dropped, stats.write_errors, stats.degraded
            )
        },
    );
    let mut out = String::with_capacity(768);
    let _ = write!(
        out,
        "{{\"file_schema\":{FILE_SCHEMA},\"written_unix\":{},\"generation\":{generation},\
\"running\":{running},\"state\":\"{}\",\"state_reason\":\"{}\",\"logs\":{logs_json},\"stats\":{}}}",
        now_unix(),
        json_escape(&state),
        json_escape(&reason),
        telemetry.snapshot().to_json()
    );
    out
}

fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)
}

pub struct Publisher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Publisher {
    /// `dir/telemetry.json` dosyasını `interval` aralıkla yazar. Yazma hatası sunucuyu etkilemez.
    /// `generation`: sunucu başlangıcını ayırt eden değer (yeniden başlatmada değişir).
    pub fn spawn(
        telemetry: Arc<Telemetry>,
        dir: impl Into<PathBuf>,
        generation: u64,
        logs: Option<Arc<LogSink>>,
        interval: Duration,
    ) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let path = dir.join(FILE_NAME);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("aws-telemetry".into())
            .spawn(move || {
                while !flag.load(Relaxed) {
                    let _ = write_atomic(
                        &path,
                        &render(&telemetry, generation, true, logs.as_deref()),
                    );
                    // Kısa uykularla böl: durdurma isteği hemen fark edilsin.
                    let mut waited = Duration::ZERO;
                    while waited < interval && !flag.load(Relaxed) {
                        let step = Duration::from_millis(200).min(interval - waited);
                        std::thread::sleep(step);
                        waited += step;
                    }
                }
                let _ = write_atomic(
                    &path,
                    &render(&telemetry, generation, false, logs.as_deref()),
                );
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
