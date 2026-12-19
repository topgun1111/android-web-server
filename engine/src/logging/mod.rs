//! P3.2: kalıcı, dönen ve kişisel veri taşımayan log dosyaları.
//!
//! Dosyalar (hepsi `LogConfig::dir` içinde, site klasörünün DIŞINDA):
//! - `access.log`  : istek başına bir satır, sekmeyle ayrılmış:
//!   `UTC-zaman \t istek-kimliği \t yöntem \t rota-türü \t durum \t gövde-baytı \t süre-ms \t ok|aborted`
//!   Yol, sorgu, çerez, IP, başlık ve gövde ASLA yazılmaz (alanlar yapısal olarak yok).
//! - `service.log` : durum geçişleri ve yeniden başlatma nedenleri: `UTC-zaman \t düzey \t mesaj`.
//!
//! Dönme: günlük (UTC gün değişince) ya da `max_file_bytes` dolunca; eski dosya `access.<sn>-<n>.log`
//! adını alır. Saklama: `retention` süresinden eski ve toplam `quota_bytes` aşan en eski dosyalar silinir.
//! Disk dolu/yazma hatası sunucuyu etkilemez: satır atılır, `write_errors` artar, `degraded` işaretlenir.
//! Kuyruk sınırlıdır: dolarsa satır atılır ve `dropped` artar (isteği asla bekletmez).
pub mod cli;

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const QUEUE_LEN: usize = 2048;
/// Arayüzün 'logları temizle' isteği için bıraktığı işaret dosyası (log klasöründe).
pub const CLEAR_REQUEST: &str = "clear.request";
const MAX_SERVICE_MESSAGE: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Access,
    Service,
}

impl Category {
    pub fn stem(self) -> &'static str {
        match self {
            Self::Access => "access",
            Self::Service => "service",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogConfig {
    pub dir: PathBuf,
    pub max_file_bytes: u64,
    pub retention: Duration,
    pub quota_bytes: u64,
}

impl LogConfig {
    /// Önerilen varsayılanlar (denetim belgesi): 7 gün / 50 MB; tek dosya 2 MB.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_file_bytes: 2 * 1024 * 1024,
            retention: Duration::from_secs(7 * 24 * 3600),
            quota_bytes: 50 * 1024 * 1024,
        }
    }
}

/// Bir isteğin log kaydı: yalnızca güvenli alanlar.
pub struct AccessRecord<'a> {
    pub id: &'a str,
    pub method: &'a str,
    pub kind: &'static str,
    pub status: u16,
    pub body_bytes: u64,
    pub ms: u64,
    pub complete: bool,
}

enum Msg {
    Line(Category, String),
    Flush(SyncSender<()>),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogStats {
    pub dropped: u64,
    pub write_errors: u64,
    pub degraded: bool,
}

pub struct LogSink {
    tx: SyncSender<Msg>,
    dropped: AtomicU64,
    write_errors: Arc<AtomicU64>,
    degraded: Arc<AtomicBool>,
    thread: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for LogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogSink").finish_non_exhaustive()
    }
}

impl LogSink {
    /// Klasörü oluşturur ve yazıcı iş parçacığını başlatır. `document_root` verilirse log klasörü
    /// onun içinde olamaz (site dosyası olarak sunulmasın).
    pub fn open(config: LogConfig, document_root: Option<&Path>) -> io::Result<Arc<Self>> {
        fs::create_dir_all(&config.dir)?;
        if let Some(root) = document_root {
            let dir = config.dir.canonicalize()?;
            if let Ok(root) = root.canonicalize() {
                if dir.starts_with(&root) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "log directory must be outside the site directory",
                    ));
                }
            }
        }
        let (tx, rx) = sync_channel(QUEUE_LEN);
        let write_errors = Arc::new(AtomicU64::new(0));
        let degraded = Arc::new(AtomicBool::new(false));
        let mut writer = Writer::new(config, write_errors.clone(), degraded.clone());
        writer.prune();
        let thread = std::thread::Builder::new()
            .name("aws-log-writer".into())
            .spawn(move || writer.run(rx))?;
        Ok(Arc::new(Self {
            tx,
            dropped: AtomicU64::new(0),
            write_errors,
            degraded,
            thread: std::sync::Mutex::new(Some(thread)),
        }))
    }

    fn send(&self, category: Category, line: String) {
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
            self.tx.try_send(Msg::Line(category, line))
        {
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn access(&self, record: &AccessRecord<'_>) {
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            iso_utc(now_secs()),
            clean_token(record.id),
            clean_token(record.method),
            record.kind,
            record.status,
            record.body_bytes,
            record.ms,
            if record.complete { "ok" } else { "aborted" }
        );
        self.send(Category::Access, line);
    }

    /// Servis olayı (durum geçişi, yeniden başlatma nedeni). Metin temizlenir ve gizli değerler maskelenir.
    pub fn service(&self, level: &str, message: &str) {
        let message = redact(&single_line(message, MAX_SERVICE_MESSAGE));
        let line = format!(
            "{}\t{}\t{}\n",
            iso_utc(now_secs()),
            clean_token(level),
            message
        );
        self.send(Category::Service, line);
    }

    pub fn stats(&self) -> LogStats {
        LogStats {
            dropped: self.dropped.load(Relaxed),
            write_errors: self.write_errors.load(Relaxed),
            degraded: self.degraded.load(Relaxed),
        }
    }

    /// Kuyruktaki satırlar diske yazılana kadar bekler (testler ve kapanış için).
    pub fn flush(&self) {
        let (ack_tx, ack_rx) = sync_channel(1);
        if self.tx.send(Msg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(5));
        }
    }
}

impl Drop for LogSink {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Ok(mut guard) = self.thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

struct OpenFile {
    out: BufWriter<File>,
    size: u64,
    day: u64,
}

struct Writer {
    config: LogConfig,
    files: [Option<OpenFile>; 2],
    rotation_counter: u64,
    write_errors: Arc<AtomicU64>,
    degraded: Arc<AtomicBool>,
}

fn slot(category: Category) -> usize {
    match category {
        Category::Access => 0,
        Category::Service => 1,
    }
}

impl Writer {
    fn new(config: LogConfig, write_errors: Arc<AtomicU64>, degraded: Arc<AtomicBool>) -> Self {
        Self {
            config,
            files: [None, None],
            rotation_counter: 0,
            write_errors,
            degraded,
        }
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        loop {
            let first = match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut stop = false;
            let mut pending = first;
            // Kuyruğu boşalt, sonra tek seferde flush et.
            while let Some(msg) = pending.take() {
                match msg {
                    Msg::Line(category, line) => self.write(category, &line),
                    Msg::Flush(ack) => {
                        self.flush_all();
                        self.check_clear_request();
                        let _ = ack.send(());
                    }
                    Msg::Stop => stop = true,
                }
                pending = rx.try_recv().ok();
            }
            self.flush_all();
            self.check_clear_request();
            if stop {
                break;
            }
        }
        self.flush_all();
    }

    /// Arayüz ayrı bir süreçtir; açık dosyayı silemez (Windows) ya da silinmiş dosyaya yazılmasına
    /// yol açar (Linux). Bu yüzden `clear.request` işaret dosyası bırakır, yazıcı kendi dosyalarını
    /// kapatıp siler.
    fn check_clear_request(&mut self) {
        let marker = self.config.dir.join(CLEAR_REQUEST);
        if !marker.exists() {
            return;
        }
        self.files = [None, None];
        let _ = clear(&self.config.dir);
        let _ = fs::remove_file(marker);
    }

    fn path(&self, category: Category) -> PathBuf {
        self.config.dir.join(format!("{}.log", category.stem()))
    }

    fn write(&mut self, category: Category, line: &str) {
        let day = now_secs() / 86_400;
        let index = slot(category);
        let needs_rotation = self.files[index].as_ref().is_some_and(|f| {
            f.day != day || f.size + line.len() as u64 > self.config.max_file_bytes
        });
        if needs_rotation {
            self.rotate(category);
        }
        if self.files[index].is_none() {
            let path = self.path(category);
            let opened = OpenOptions::new().create(true).append(true).open(&path);
            match opened {
                Ok(file) => {
                    let size = file.metadata().map_or(0, |m| m.len());
                    // Önceki günden kalan dosya (yeniden başlatma): yeni güne geçerken döndür.
                    let file_day = file
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(day, |d| d.as_secs() / 86_400);
                    self.files[index] = Some(OpenFile {
                        out: BufWriter::new(file),
                        size,
                        day: file_day,
                    });
                    if file_day != day && size > 0 {
                        self.rotate(category);
                        return self.write(category, line);
                    }
                }
                Err(_) => return self.fail(),
            }
        }
        let file = self.files[index].as_mut().expect("opened above");
        match file.out.write_all(line.as_bytes()) {
            Ok(()) => {
                file.size += line.len() as u64;
                self.degraded.store(false, Relaxed);
            }
            Err(_) => {
                self.files[index] = None;
                self.fail();
                // Disk doluysa yer açmayı dene (eski dosyalar silinir).
                self.prune();
            }
        }
    }

    fn fail(&self) {
        self.write_errors.fetch_add(1, Relaxed);
        self.degraded.store(true, Relaxed);
    }

    fn flush_all(&mut self) {
        for index in 0..self.files.len() {
            let failed = self.files[index]
                .as_mut()
                .is_some_and(|f| f.out.flush().is_err());
            if failed {
                self.files[index] = None;
                self.fail();
            }
        }
    }

    fn rotate(&mut self, category: Category) {
        let index = slot(category);
        if let Some(mut file) = self.files[index].take() {
            let _ = file.out.flush();
        }
        self.rotation_counter += 1;
        let rotated = self.config.dir.join(format!(
            "{}.{}-{}.log",
            category.stem(),
            now_secs(),
            self.rotation_counter
        ));
        if fs::rename(self.path(category), rotated).is_err() {
            self.fail();
        }
        self.prune();
    }

    /// Saklama süresi ve toplam kota: en eski dönmüş dosyalar önce silinir.
    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.config.dir) else {
            return;
        };
        let now = SystemTime::now();
        let mut rotated: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
        let mut total = 0u64;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(meta) = entry.metadata().ok().filter(|m| m.is_file()) else {
                continue;
            };
            if !is_log_name(&name) {
                continue;
            }
            total += meta.len();
            if is_rotated_name(&name) {
                rotated.push((
                    meta.modified().unwrap_or(UNIX_EPOCH),
                    entry.path(),
                    meta.len(),
                ));
            }
        }
        rotated.sort_by_key(|(modified, _, _)| *modified);
        for (modified, path, len) in rotated {
            let too_old = now
                .duration_since(modified)
                .is_ok_and(|age| age > self.config.retention);
            if (too_old || total > self.config.quota_bytes) && fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

fn is_log_name(name: &str) -> bool {
    ["access", "service"]
        .iter()
        .any(|stem| name == format!("{stem}.log") || is_rotated_of(name, stem))
}

fn is_rotated_name(name: &str) -> bool {
    ["access", "service"].iter().any(|s| is_rotated_of(name, s))
}

fn is_rotated_of(name: &str, stem: &str) -> bool {
    name.strip_prefix(stem)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(".log"))
        .is_some_and(|mid| !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit() || c == '-'))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `2026-12-19T10:43:07Z` (UTC). Tarih algoritması: Howard Hinnant, `civil_from_days`.
pub fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Kimlik/yöntem gibi alanlar: yalnızca güvenli karakterler (sekme/satır sonu enjekte edilemez).
fn clean_token(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "-".to_owned()
    } else {
        cleaned
    }
}

fn single_line(value: &str, max: usize) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

const SECRET_KEYS: [&str; 12] = [
    "password",
    "passwd",
    "pwd",
    "token",
    "secret",
    "api_key",
    "apikey",
    "session",
    "phpsessid",
    "authorization",
    "cookie",
    "key",
];
/// Bu anahtarlarda değer satır sonuna kadar uzar ("Bearer abc" gibi iki sözcüklü değerler).
const WHOLE_LINE_KEYS: [&str; 3] = ["authorization", "cookie", "set-cookie"];

/// Dışa aktarma ve servis metni için maskeleme: sorgu dizileri ve gizli anahtarların değerleri.
/// Muhafazakârdır; şüpheli yerde fazla maskelemek tercih edilir.
pub fn redact(input: &str) -> String {
    let mut text = mask_queries(input);
    for _ in 0..64 {
        match mask_one_secret(&text) {
            Some(next) => text = next,
            None => break,
        }
    }
    text
}

fn mask_queries(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_query = false;
    for c in input.chars() {
        if in_query {
            if c.is_whitespace() || c == '"' || c == '\'' {
                in_query = false;
                out.push(c);
            }
        } else if c == '?' {
            out.push_str("?[redacted]");
            in_query = true;
        } else {
            out.push(c);
        }
    }
    out
}

/// İlk maskelenmemiş gizli `anahtar=değer`/`anahtar: değer` çiftini maskeler.
fn mask_one_secret(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let all_keys = SECRET_KEYS.iter().chain(["set-cookie"].iter());
    let mut best: Option<(usize, usize, bool)> = None; // (değer başı, anahtar sonu, tüm satır)
    for key in all_keys {
        let mut from = 0;
        while let Some(found) = lower[from..].find(key) {
            let start = from + found;
            let end = start + key.len();
            from = end;
            let boundary_before = start == 0
                || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
            if !boundary_before {
                continue;
            }
            let mut i = end;
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if i >= bytes.len() || !(bytes[i] == b'=' || bytes[i] == b':') {
                continue;
            }
            i += 1;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if text[i..].starts_with("[redacted]") {
                continue;
            }
            let whole = WHOLE_LINE_KEYS.contains(key);
            if best.is_none_or(|(b, _, _)| i < b) {
                best = Some((i, end, whole));
            }
            break;
        }
    }
    let (value_start, _, whole) = best?;
    let rest = &text[value_start..];
    let value_len = if whole {
        rest.trim_end_matches(['\r', '\n']).len()
    } else if let Some(quoted) = rest.strip_prefix('"') {
        1 + quoted.find('"').map_or(quoted.len(), |p| p + 1)
    } else {
        rest.find(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | ',' | '"'))
            .unwrap_or(rest.len())
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..value_start]);
    out.push_str("[redacted]");
    out.push_str(&text[value_start + value_len..]);
    Some(out)
}

// ---- Sorgu / dışa aktarma / silme (arayüzler ve testler için) ----

/// Rotasyon sırasına göre (eski → yeni) bu kategorinin dosyaları.
fn files_of(dir: &Path, category: Category) -> io::Result<Vec<PathBuf>> {
    let stem = category.stem();
    let mut rotated: Vec<(u64, u64, PathBuf)> = Vec::new();
    let mut current = None;
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == format!("{stem}.log") {
            current = Some(entry.path());
        } else if is_rotated_of(&name, stem) {
            let mid = &name[stem.len() + 1..name.len() - 4];
            let (secs, n) = mid.split_once('-').unwrap_or((mid, "0"));
            rotated.push((
                secs.parse().unwrap_or(0),
                n.parse().unwrap_or(0),
                entry.path(),
            ));
        }
    }
    rotated.sort();
    let mut files: Vec<PathBuf> = rotated.into_iter().map(|(_, _, p)| p).collect();
    files.extend(current);
    Ok(files)
}

#[derive(Default, Clone, Debug)]
pub struct Filter {
    /// Yalnızca bu durum kodu ve üstü (access.log 5. sütun). 0 = hepsi.
    pub min_status: u16,
    /// Rota türü (static/php/portal/other) tam eşleşmesi.
    pub kind: Option<String>,
    /// Satırda geçen metin (büyük/küçük harf duyarsız).
    pub contains: Option<String>,
}

impl Filter {
    fn matches(&self, category: Category, line: &str) -> bool {
        if let Some(needle) = &self.contains {
            if !line.to_lowercase().contains(&needle.to_lowercase()) {
                return false;
            }
        }
        if category == Category::Access {
            let cols: Vec<&str> = line.split('\t').collect();
            if self.min_status > 0 {
                let status = cols.get(4).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
                if status < self.min_status {
                    return false;
                }
            }
            if let Some(kind) = &self.kind {
                if cols.get(3) != Some(&kind.as_str()) {
                    return false;
                }
            }
        }
        true
    }
}

/// En yeni `limit` eşleşen satır (sayfalama için `skip` en yeni satırları atlar); sonuç eski → yeni.
pub fn tail(
    dir: &Path,
    category: Category,
    skip: usize,
    limit: usize,
    filter: &Filter,
) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut seen = 0usize;
    'outer: for path in files_of(dir, category)?.into_iter().rev() {
        let mut lines: Vec<String> = BufReader::new(File::open(path)?)
            .lines()
            .map_while(Result::ok)
            .collect();
        lines.reverse();
        for line in lines {
            if !filter.matches(category, &line) {
                continue;
            }
            seen += 1;
            if seen > skip {
                found.push(line);
                if found.len() >= limit {
                    break 'outer;
                }
            }
        }
    }
    found.reverse();
    Ok(found)
}

/// Maskelenmiş dışa aktarma; dosya dosya akıtır (bellek sınırlı). Yazılan satır sayısını döndürür.
pub fn export_redacted(dir: &Path, category: Category, out: &mut impl Write) -> io::Result<usize> {
    let mut count = 0;
    for path in files_of(dir, category)? {
        for line in BufReader::new(File::open(path)?)
            .lines()
            .map_while(Result::ok)
        {
            writeln!(out, "{}", redact(&line))?;
            count += 1;
        }
    }
    Ok(count)
}

/// Çalışan sunucuya 'logları sil' isteği bırakır (yazıcı birkaç saniye içinde uygular).
pub fn request_clear(dir: &Path) -> io::Result<()> {
    fs::write(dir.join(CLEAR_REQUEST), b"")
}

/// Tüm log dosyalarını siler (arayüz onay sorduktan sonra çağırır). Silinen dosya sayısını döndürür.
/// Sunucu çalışırken `request_clear` kullanın.
pub fn clear(dir: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for category in [Category::Access, Category::Service] {
        for path in files_of(dir, category)? {
            if fs::remove_file(path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
