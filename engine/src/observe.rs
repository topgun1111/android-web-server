//! P3: günlük + telemetri dosyasını tek çağrıyla kuran ortak yardımcı (iki platformun çalıştırıcısı kullanır).
//!
//! `state_dir/logs/` altında `access.log`, `service.log`; `state_dir/telemetry.json` yayımlanır.
//! Başarısızlık (klasör yazılamıyor, site klasörünün içinde vb.) sunucuyu durdurmamalı:
//! çağıran `Err`'i uyarı olarak yazıp gözlemsiz devam eder.
use crate::http::Observability;
use crate::logging::{LogConfig, LogSink};
use crate::status;
use crate::telemetry::publish::{Publisher, DEFAULT_INTERVAL};
use crate::telemetry::Telemetry;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Observed {
    pub observability: Observability,
    pub sink: Arc<LogSink>,
    /// Düşünce son bir kez `running:false` yazar.
    _publisher: Publisher,
}

pub fn start(state_dir: &Path, site_root: &Path) -> io::Result<Observed> {
    let sink = LogSink::open(LogConfig::new(state_dir.join("logs")), Some(site_root))?;
    status::set_log_sink(sink.clone());
    let telemetry = Telemetry::new();
    let generation = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let publisher = Publisher::spawn(
        telemetry.clone(),
        state_dir,
        generation,
        Some(sink.clone()),
        DEFAULT_INTERVAL,
    )?;
    Ok(Observed {
        observability: Observability {
            telemetry,
            access_log: Some(sink.clone()),
        },
        sink,
        _publisher: publisher,
    })
}
