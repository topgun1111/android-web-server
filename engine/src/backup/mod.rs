//! P7.2: zamanlanmış yedekleme. Tek ZIP: her sitenin dosyaları + veritabanı anlık görüntüsü +
//! site listesi + `MANIFEST.tsv` (her dosya için boyut ve CRC32).
//!
//! Güvenlik ilkeleri:
//! * Yarım yedek asla geçerli ad almaz: `.partial` olarak yazılır, yeniden okunup doğrulanır,
//!   sonra yeniden adlandırılır.
//! * Saklama (retention) YALNIZCA bu modülün adlandırma desenine uyan dosyaları siler ve ancak
//!   yeni yedek doğrulandıktan sonra.
//! * Hedef klasör hiçbir site klasörünün içinde olamaz; geçici/oturum/günlük verisi atlanır.
//! * Geri yükleme otomatik DEĞİLDİR: `restore_to` yalnızca yeni/boş bir klasöre açar.
//! * CRC32 bozulmayı yakalar, kurcalamayı değil (şifreleme/imza bu sürümde yok).
pub mod cli;
#[cfg(test)]
mod tests;
pub mod zipfile;

use crate::database;
use crate::scheduler::{self, JobState, Schedule};
use crate::sites::{plan, SiteConfig, MAIN_ID};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use zipfile::{Entry, ZipWriter};

pub const CONFIG_FILE: &str = "backup.tsv";
pub const STATE_FILE: &str = "backup-state.tsv";
pub const HISTORY_FILE: &str = "backup-history.tsv";
pub const LOCK_FILE: &str = "backup.lock";
pub const MANIFEST: &str = "MANIFEST.tsv";
const PREFIX: &str = "rws-backup-";
const STALE_LOCK_SECS: i64 = 6 * 3_600;
const STALE_PARTIAL_SECS: i64 = 3_600;
const HISTORY_LINES: usize = 200;

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub minute_of_day: u16,
    pub keep: usize,
    pub dest: PathBuf,
    pub sites_cfg: PathBuf,
    pub data_dir: PathBuf,
    pub main_db: PathBuf,
    /// Yedeğin en çok yazılacak sıkıştırılmış boyutu (MiB).
    pub max_mb: u64,
}

impl Settings {
    pub fn schedule(&self) -> Schedule {
        Schedule {
            minute_of_day: self.minute_of_day,
        }
    }

    pub fn to_text(&self) -> String {
        format!(
            "rws-backup-config\t1\nenabled\t{}\ntime\t{:02}:{:02}\nkeep\t{}\ndest\t{}\nsites_cfg\t{}\ndata_dir\t{}\nmain_db\t{}\nmax_mb\t{}\n",
            u8::from(self.enabled),
            self.minute_of_day / 60,
            self.minute_of_day % 60,
            self.keep,
            self.dest.to_string_lossy(),
            self.sites_cfg.to_string_lossy(),
            self.data_dir.to_string_lossy(),
            self.main_db.to_string_lossy(),
            self.max_mb
        )
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        let mut lines = text.lines();
        if lines.next() != Some("rws-backup-config\t1") {
            return Err(invalid("not a backup settings file"));
        }
        let mut map = std::collections::HashMap::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let (key, value) = line
                .split_once('\t')
                .ok_or_else(|| invalid("bad settings line"))?;
            map.insert(key.to_owned(), value.to_owned());
        }
        let get = |key: &str| {
            map.get(key)
                .cloned()
                .ok_or_else(|| invalid(format!("missing setting: {key}")))
        };
        let settings = Self {
            enabled: get("enabled")? == "1",
            minute_of_day: scheduler::parse_hhmm(&get("time")?)
                .ok_or_else(|| invalid("bad time"))?,
            keep: get("keep")?.parse().map_err(|_| invalid("bad keep"))?,
            dest: PathBuf::from(get("dest")?),
            sites_cfg: PathBuf::from(get("sites_cfg")?),
            data_dir: PathBuf::from(get("data_dir")?),
            main_db: PathBuf::from(get("main_db")?),
            max_mb: get("max_mb")?.parse().map_err(|_| invalid("bad max_mb"))?,
        };
        settings.validate_basic()?;
        Ok(settings)
    }

    pub fn validate_basic(&self) -> io::Result<()> {
        if !(1..=60).contains(&self.keep) {
            return Err(invalid("keep must be 1..60"));
        }
        if !(16..=65_536).contains(&self.max_mb) || self.max_mb >= 4_096 {
            return Err(invalid("max size must be 16..4095 MB"));
        }
        if self.dest.as_os_str().is_empty() {
            return Err(invalid("destination folder is empty"));
        }
        Ok(())
    }

    pub fn load(cfg: &Path) -> io::Result<Option<Self>> {
        match fs::read_to_string(cfg.join(CONFIG_FILE)) {
            Ok(text) => Self::parse(&text).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, cfg: &Path) -> io::Result<()> {
        self.validate_basic()?;
        write_atomic(&cfg.join(CONFIG_FILE), self.to_text().as_bytes())
    }
}

/// Geçici dosya + fsync + (Windows'ta üstüne yazamadığı için) eskiyi `.bak`a taşıyıp yerine koy.
pub fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = target.with_extension("tmp");
    {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if target.exists() {
        let backup = target.with_extension("bak");
        let _ = fs::remove_file(&backup);
        fs::rename(target, &backup)?;
    }
    fs::rename(&temp, target)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastResult {
    pub ok: bool,
    pub utc: i64,
    pub file: String,
    pub bytes: u64,
    pub message: String,
}

impl LastResult {
    pub fn line(&self) -> String {
        format!(
            "last\t{}\t{}\t{}\t{}\t{}",
            if self.ok { "ok" } else { "error" },
            self.utc,
            self.file,
            self.bytes,
            self.message.replace(['\t', '\n', '\r'], " ")
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub job: JobState,
    pub last: Option<LastResult>,
}

impl State {
    pub fn load(cfg: &Path) -> Self {
        let mut state = State::default();
        let Ok(text) = fs::read_to_string(cfg.join(STATE_FILE)) else {
            return state;
        };
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["baseline", v] => state.job.baseline_utc = v.parse().unwrap_or(0),
                ["last_success", v] => state.job.last_success_utc = v.parse().ok(),
                ["last_attempt", v] => state.job.last_attempt_utc = v.parse().ok(),
                ["failures", v] => state.job.failures = v.parse().unwrap_or(0),
                ["last", status, utc, file, bytes, message] => {
                    state.last = Some(LastResult {
                        ok: *status == "ok",
                        utc: utc.parse().unwrap_or(0),
                        file: (*file).into(),
                        bytes: bytes.parse().unwrap_or(0),
                        message: (*message).into(),
                    });
                }
                _ => {}
            }
        }
        state
    }

    pub fn save(&self, cfg: &Path) -> io::Result<()> {
        let mut out = format!(
            "baseline\t{}\nfailures\t{}\n",
            self.job.baseline_utc, self.job.failures
        );
        if let Some(v) = self.job.last_success_utc {
            out.push_str(&format!("last_success\t{v}\n"));
        }
        if let Some(v) = self.job.last_attempt_utc {
            out.push_str(&format!("last_attempt\t{v}\n"));
        }
        if let Some(last) = &self.last {
            out.push_str(&last.line());
            out.push('\n');
        }
        write_atomic(&cfg.join(STATE_FILE), out.as_bytes())
    }
}

pub fn append_history(cfg: &Path, utc: i64, ok: bool, message: &str) -> io::Result<()> {
    let path = cfg.join(HISTORY_FILE);
    let mut lines: Vec<String> = fs::read_to_string(&path)
        .map(|t| t.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    lines.push(format!(
        "{utc}\t{}\t{}",
        if ok { "ok" } else { "error" },
        message.replace(['\t', '\n', '\r'], " ")
    ));
    let skip = lines.len().saturating_sub(HISTORY_LINES);
    let text: String = lines[skip..].iter().map(|l| format!("{l}\n")).collect();
    write_atomic(&path, text.as_bytes())
}

/// Çift çalışmayı önleyen kilit. Eski (6 saatten eski) kilit çökmüş sayılıp temizlenir.
pub struct Lock {
    path: PathBuf,
}

impl Lock {
    pub fn acquire(cfg: &Path, now: i64) -> io::Result<Option<Lock>> {
        fs::create_dir_all(cfg)?;
        let path = cfg.join(LOCK_FILE);
        for _ in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    writeln!(file, "{now}\t{}", std::process::id())?;
                    return Ok(Some(Lock { path }));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let started = fs::read_to_string(&path).ok().and_then(|t| {
                        t.split('\t')
                            .next()
                            .and_then(|v| v.trim().parse::<i64>().ok())
                    });
                    match started {
                        Some(t) if now - t < STALE_LOCK_SECS => return Ok(None),
                        _ => {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub struct Source {
    pub id: String,
    pub root: PathBuf,
    pub db: Option<PathBuf>,
}

pub fn sources(settings: &Settings) -> io::Result<Vec<Source>> {
    let config = SiteConfig::load(&settings.sites_cfg)?
        .ok_or_else(|| invalid("site list not found; open the Sites screen once first"))?;
    Ok(config
        .sites
        .iter()
        .map(|site| Source {
            id: site.id.clone(),
            root: site.root.clone(),
            db: if site.id == MAIN_ID {
                Some(settings.main_db.clone())
            } else {
                plan::site_paths(&settings.data_dir, &site.id)
                    .ok()
                    .map(|p| p.db)
            },
        })
        .collect())
}

/// Hedef klasör bir site klasörünün içinde olamaz (yedek kendi kendini yedeklemesin).
pub fn check_destination(dest: &Path, sources: &[Source]) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    let dest = fs::canonicalize(dest)?;
    for source in sources {
        if let Ok(root) = fs::canonicalize(&source.root) {
            if dest.starts_with(&root) {
                return Err(invalid(format!(
                    "backup folder is inside the website folder of site {}",
                    source.id
                )));
            }
        }
    }
    Ok(())
}

fn skip_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sessions" | "tmp" | "temp" | "logs" | "log" | ".git"
    )
}

fn skip_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".log", ".tmp", ".lock", ".partial", "-journal"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

struct Packer<'a> {
    zip: ZipWriter<BufWriter<File>>,
    manifest: Vec<(String, u64, u32)>,
    limit: u64,
    note: &'a mut Vec<String>,
}

impl Packer<'_> {
    fn add_file(&mut self, name: &str, path: &Path) -> io::Result<()> {
        let mut file = File::open(path)?;
        let entry = self.zip.add(name, &mut file)?;
        self.manifest.push((entry.name, entry.size, entry.crc));
        if self.zip.written() > self.limit {
            return Err(invalid(
                "backup is larger than the size limit; raise it or reduce the site",
            ));
        }
        Ok(())
    }

    fn add_tree(&mut self, prefix: &str, dir: &Path, depth: usize) -> io::Result<()> {
        if depth > 32 {
            return Err(invalid("folder nesting too deep"));
        }
        let mut items: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let name = item.file_name().to_string_lossy().into_owned();
            let kind = item.file_type()?;
            if kind.is_symlink() {
                self.note.push(format!("skipped link {prefix}/{name}"));
                continue;
            }
            let archive_name = format!("{prefix}/{name}");
            if kind.is_dir() {
                if !skip_dir(&name) {
                    self.add_tree(&archive_name, &item.path(), depth + 1)?;
                }
            } else if kind.is_file() && !skip_file(&name) {
                if !zipfile::safe_name(&archive_name) {
                    self.note
                        .push(format!("skipped unsupported name {archive_name}"));
                    continue;
                }
                self.add_file(&archive_name, &item.path())?;
            }
        }
        Ok(())
    }
}

pub fn archive_name(utc: i64, offset_min: i32) -> String {
    let (y, mo, d, h, mi, s) = scheduler::civil(utc, offset_min);
    format!("{PREFIX}{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.zip")
}

pub fn owned_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(".zip"))
        .is_some_and(|stamp| {
            let core = stamp.split('-').take(2).collect::<Vec<_>>();
            core.len() >= 2
                && core[0].len() == 8
                && core[1].len() == 6
                && core.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
                && stamp
                    .split('-')
                    .skip(2)
                    .all(|p| p.chars().all(|c| c.is_ascii_digit()))
                && stamp.split('-').count() <= 3
        })
}

pub struct Outcome {
    pub file: String,
    pub bytes: u64,
    pub files: usize,
    pub notes: Vec<String>,
}

/// Bir yedek alır: anlık görüntü → ZIP(.partial) → doğrula → adlandır → saklama.
pub fn run_backup(
    settings: &Settings,
    cfg: &Path,
    now: i64,
    offset_min: i32,
) -> io::Result<Outcome> {
    let sources = sources(settings)?;
    check_destination(&settings.dest, &sources)?;
    let dest = fs::canonicalize(&settings.dest)?;
    clean_stale_partials(&dest, now);
    let staging = cfg.join(format!("staging-{now}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let mut name = archive_name(now, offset_min);
    let mut n = 2;
    while dest.join(&name).exists() {
        name = format!("{}-{n}.zip", name.trim_end_matches(".zip"));
        n += 1;
    }
    let partial = dest.join(format!("{name}.partial"));
    let result = build_archive(settings, cfg, &sources, &staging, &partial, now);
    let _ = fs::remove_dir_all(&staging);
    let (files, notes) = match result {
        Ok(v) => v,
        Err(error) => {
            let _ = fs::remove_file(&partial);
            return Err(error);
        }
    };
    // Yeniden oku ve doğrula; ancak bundan sonra geçerli adı al.
    if let Err(error) = verify_file(&partial) {
        let _ = fs::remove_file(&partial);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("new backup failed verification: {error}"),
        ));
    }
    let final_path = dest.join(&name);
    fs::rename(&partial, &final_path)?;
    let bytes = fs::metadata(&final_path)?.len();
    retain(&dest, settings.keep);
    Ok(Outcome {
        file: name,
        bytes,
        files,
        notes,
    })
}

fn build_archive(
    settings: &Settings,
    _cfg: &Path,
    sources: &[Source],
    staging: &Path,
    partial: &Path,
    now: i64,
) -> io::Result<(usize, Vec<String>)> {
    let mut notes = Vec::new();
    let file = File::create(partial)?;
    let mut packer = Packer {
        zip: ZipWriter::new(BufWriter::new(file)),
        manifest: Vec::new(),
        limit: settings.max_mb * 1024 * 1024,
        note: &mut notes,
    };
    for source in sources {
        if !source.root.is_dir() {
            return Err(invalid(format!("site folder is missing: {}", source.id)));
        }
        packer.add_tree(&format!("sites/{}/files", source.id), &source.root, 0)?;
        if let Some(db) = source.db.as_ref().filter(|d| d.is_dir()) {
            let snapshot = staging.join(&source.id);
            database::backup(db, &snapshot)?;
            let mut items: Vec<_> = fs::read_dir(&snapshot)?.collect::<Result<_, _>>()?;
            items.sort_by_key(|e| e.file_name());
            for item in items {
                let name = item.file_name().to_string_lossy().into_owned();
                if item.file_type()?.is_file() {
                    packer.add_file(
                        &format!("sites/{}/databases/{name}", source.id),
                        &item.path(),
                    )?;
                }
            }
        }
    }
    let sites_tsv = settings.sites_cfg.join(crate::sites::FILE_NAME);
    if sites_tsv.is_file() {
        packer.add_file("config/sites.tsv", &sites_tsv)?;
    }
    // Manifest en sona.
    let mut text = format!("rws-backup\t1\t{now}\t{}\n", env!("CARGO_PKG_VERSION"));
    for source in sources {
        text.push_str(&format!("site\t{}\n", source.id));
    }
    for (name, size, crc) in &packer.manifest {
        text.push_str(&format!("file\t{name}\t{size}\t{crc:08x}\n"));
    }
    let count = packer.manifest.len();
    packer.zip.add(MANIFEST, &mut text.as_bytes())?;
    let mut writer = packer.zip.finish()?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok((count, notes))
}

fn clean_stale_partials(dest: &Path, now: i64) {
    let Ok(read) = fs::read_dir(dest) else { return };
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if let Some(base) = name.strip_suffix(".partial") {
            let old = item
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|d| now - d.as_secs() as i64 > STALE_PARTIAL_SECS);
            if owned_name(base) && old {
                let _ = fs::remove_file(item.path());
            }
        }
    }
}

/// Yalnızca desene uyan kendi yedeklerimizi tutar: en yeni `keep` kalır.
pub fn retain(dest: &Path, keep: usize) {
    let mut owned = list_names(dest);
    owned.sort();
    owned.reverse();
    for name in owned.into_iter().skip(keep) {
        let _ = fs::remove_file(dest.join(name));
    }
}

pub fn list_names(dest: &Path) -> Vec<String> {
    fs::read_dir(dest)
        .map(|read| {
            read.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| owned_name(n))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_manifest(text: &str) -> io::Result<Vec<(String, u64, u32)>> {
    let mut lines = text.lines();
    if !lines
        .next()
        .is_some_and(|l| l.starts_with("rws-backup\t1\t"))
    {
        return Err(invalid("manifest header is wrong"));
    }
    let mut files = Vec::new();
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        if let ["file", name, size, crc] = f.as_slice() {
            files.push((
                (*name).to_owned(),
                size.parse().map_err(|_| invalid("bad manifest size"))?,
                u32::from_str_radix(crc, 16).map_err(|_| invalid("bad manifest crc"))?,
            ));
        }
    }
    Ok(files)
}

/// Tüm girdilerin CRC32/boyutunu ve manifestle birebir uyumu doğrular. Dosya sayısını döndürür.
pub fn verify_file(path: &Path) -> io::Result<usize> {
    let mut file = File::open(path)?;
    let entries = zipfile::read_entries(&mut file)?;
    let mut manifest = None;
    let mut seen: Vec<(String, u64, u32)> = Vec::new();
    for entry in &entries {
        let mut sink = Vec::new();
        if entry.name == MANIFEST {
            zipfile::extract(&mut file, entry, &mut sink)?;
            manifest = Some(String::from_utf8(sink).map_err(|_| invalid("manifest is not UTF-8"))?);
        } else {
            zipfile::extract(&mut file, entry, &mut io::sink())?;
            seen.push((entry.name.clone(), entry.size, entry.crc));
        }
    }
    let mut listed = parse_manifest(&manifest.ok_or_else(|| invalid("manifest is missing"))?)?;
    listed.sort();
    seen.sort();
    if listed != seen {
        return Err(invalid("archive does not match its manifest"));
    }
    Ok(seen.len())
}

/// Yedeği YENİ ya da boş bir klasöre açar (canlı siteye dokunmaz). Önce doğrular.
pub fn restore_to(dest: &Path, name: &str, target: &Path) -> io::Result<usize> {
    if !owned_name(name) {
        return Err(invalid("not a backup file name"));
    }
    let path = dest.join(name);
    let count = verify_file(&path)?;
    if target.exists() {
        if !target.is_dir() || fs::read_dir(target)?.next().is_some() {
            return Err(invalid("restore folder must be new or empty"));
        }
    } else {
        fs::create_dir_all(target)?;
    }
    let canonical_dest = fs::canonicalize(dest)?;
    if fs::canonicalize(target)?.starts_with(&canonical_dest) {
        return Err(invalid("restore folder must be outside the backup folder"));
    }
    let mut file = File::open(&path)?;
    let entries: Vec<Entry> = zipfile::read_entries(&mut file)?;
    for entry in &entries {
        let out = zipfile::target_path(target, &entry.name)?;
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut sink = BufWriter::new(File::create(&out)?);
        zipfile::extract(&mut file, entry, &mut sink)?;
        sink.flush()?;
    }
    Ok(count)
}
