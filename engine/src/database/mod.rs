//! P4.2: veritabanı klasörü yaşam döngüsü (SQLite dosyaları).
//!
//! SQLite için ayrı bir sunucu (daemon) yoktur: PHP, PDO ile dosyayı doğrudan açar. Bu modül
//! yalnızca dosyaların güvenli yerde durmasını, sağlığını ve yedek/geri yüklemesini sağlar.
//! * Klasör site klasörünün DIŞINDA olmalıdır (web'den indirilemesin).
//! * Unix'te 0700; yalnızca uygulama kullanıcısı erişir. Ağ portu açılmaz.
//! * Gölkent JSON/canlı veriler otomatik taşınmaz; bu modül hiçbir siteye dokunmaz.
//!
//! Tutarlı yedek: SQLite dosyası kopyalanırken başlıktaki "file change counter" (bayt 24..28)
//! ve -wal boyutu önce/sonra karşılaştırılır; değiştiyse kopya yeniden denenir. Yarım kalmış
//! bir `-journal` (yazma sürüyor) varsa yedek reddedilir. Bu en iyi çabadır: tamamen garantili
//! anlık görüntü için PHP tarafında `VACUUM INTO` kullanılabilir (bkz. docs).
pub mod cli;
#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// PHP'ye verilen ortam değişkeni: veritabanı klasörünün PHP'nin gördüğü yolu.
pub const ENV_DIR: &str = "RWS_DB_DIR";
/// Geçerli SQLite dosyalarının ilk 16 baytı.
pub const MAGIC: &[u8; 16] = b"SQLite format 3\0";
const EXTENSIONS: [&str; 3] = ["sqlite", "sqlite3", "db"];
const COPY_ATTEMPTS: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(100);
pub const MANIFEST: &str = "MANIFEST.tsv";

/// Bir veritabanı dosyası (yan dosyalarıyla).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub bytes: u64,
    pub wal_bytes: u64,
    /// İlk 16 bayt SQLite başlığı mı (boş dosya da geçerli sayılır: henüz yazılmamış).
    pub valid: bool,
}

/// Dosya adı kuralı: yalnızca güvenli karakterler, bilinen uzantı, nokta ile başlamaz.
pub fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.starts_with('.') {
        return false;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return false;
    }
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Klasörü hazırlar: yoksa oluşturur, site klasörüyle iç içe olmadığını doğrular, yazılabilirliği
/// dener. Dönen yol kanonik (symlink/junction çözülmüş) yoldur.
pub fn prepare(dir: &Path, document_root: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let dir = fs::canonicalize(dir)?;
    let root = fs::canonicalize(document_root)?;
    if dir.starts_with(&root) || root.starts_with(&dir) {
        return Err(invalid(
            "database folder must be outside the website folder",
        ));
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    File::create(&probe)?.write_all(b"x")?;
    fs::remove_file(&probe)?;
    Ok(dir)
}

fn is_sidecar(name: &str) -> bool {
    ["-wal", "-shm", "-journal"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn read_header(path: &Path) -> io::Result<Vec<u8>> {
    let mut header = vec![0u8; 100];
    let read = File::open(path)?.read(&mut header)?;
    header.truncate(read);
    Ok(header)
}

fn header_ok(header: &[u8]) -> bool {
    header.is_empty() || (header.len() >= 100 && header.starts_with(MAGIC))
}

/// Dosya değişiklik sayacı (bayt 24..28); başlık yoksa 0.
fn change_counter(header: &[u8]) -> u32 {
    header
        .get(24..28)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .unwrap_or(0)
}

fn size_of(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Klasördeki veritabanlarını listeler (alt klasörlere bakmaz; yan dosyalar katlanır).
pub fn inventory(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if is_sidecar(&name) || !valid_name(&name) || !item.file_type()?.is_file() {
            continue;
        }
        let path = item.path();
        entries.push(Entry {
            bytes: size_of(&path),
            wal_bytes: size_of(&dir.join(format!("{name}-wal"))),
            valid: header_ok(&read_header(&path)?),
            name,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Sağlık özeti: toplam boyut ve geçersiz (SQLite olmayan) dosya sayısı.
#[derive(Debug, PartialEq, Eq)]
pub struct Health {
    pub databases: usize,
    pub total_bytes: u64,
    pub invalid: usize,
}

pub fn health(dir: &Path) -> io::Result<Health> {
    let entries = inventory(dir)?;
    Ok(Health {
        databases: entries.len(),
        total_bytes: entries.iter().map(|e| e.bytes + e.wal_bytes).sum(),
        invalid: entries.iter().filter(|e| !e.valid).count(),
    })
}

fn busy(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!("{name}: database is being written; try again"),
    )
}

/// Tek veritabanını (varsa -wal ile) `to` klasörüne kopyalar. Kopya sırasında değişirse yeniden dener.
fn copy_consistent(dir: &Path, name: &str, to: &Path) -> io::Result<()> {
    let source = dir.join(name);
    let wal = dir.join(format!("{name}-wal"));
    let journal = dir.join(format!("{name}-journal"));
    for attempt in 0..COPY_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAY);
        }
        // Yarım kalmış rollback günlüğü: bir yazma sürüyor (ya da çökmüş); kopya tutarsız olabilir.
        if size_of(&journal) > 0 {
            continue;
        }
        let before = read_header(&source)?;
        if !header_ok(&before) {
            return Err(invalid(format!("{name}: not a SQLite database")));
        }
        let wal_before = size_of(&wal);
        fs::copy(&source, to.join(name))?;
        if wal_before > 0 {
            fs::copy(&wal, to.join(format!("{name}-wal")))?;
        }
        let after = read_header(&source)?;
        if change_counter(&before) == change_counter(&after)
            && wal_before == size_of(&wal)
            && size_of(&journal) == 0
        {
            return Ok(());
        }
    }
    Err(busy(name))
}

/// `dest` altında yeni bir yedek klasörü kurar (zaten varsa hata). Önce geçici klasöre yazar,
/// bittiğinde yeniden adlandırır; yarım yedek asla `dest` adıyla kalmaz.
pub fn backup(dir: &Path, dest: &Path) -> io::Result<Vec<Entry>> {
    if dest.exists() {
        return Err(invalid("backup destination already exists"));
    }
    let canonical_dir = fs::canonicalize(dir)?;
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
        if fs::canonicalize(parent)?.starts_with(&canonical_dir) {
            return Err(invalid("backup must be outside the database folder"));
        }
    }
    let staging = dest.with_extension(format!("part-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let result = (|| {
        let entries = inventory(dir)?;
        for entry in &entries {
            copy_consistent(dir, &entry.name, &staging)?;
        }
        let mut manifest = String::new();
        for entry in &entries {
            let copied = size_of(&staging.join(&entry.name));
            let counter = change_counter(&read_header(&staging.join(&entry.name))?);
            manifest.push_str(&format!("{}\t{}\t{}\n", entry.name, copied, counter));
        }
        fs::write(staging.join(MANIFEST), manifest)?;
        Ok(entries)
    })();
    match result {
        Ok(entries) => {
            fs::rename(&staging, dest)?;
            Ok(entries)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

/// Yedekten geri yükler. Hedefte açık yazma (`-journal`) veya WAL varsa `force` olmadan
/// reddeder (sunucu çalışıyor olabilir). Eski dosya `<ad>.before-restore` olarak saklanır.
pub fn restore(dir: &Path, backup_dir: &Path, force: bool) -> io::Result<Vec<String>> {
    let manifest = fs::read_to_string(backup_dir.join(MANIFEST))
        .map_err(|_| invalid("not a backup folder (MANIFEST.tsv missing)"))?;
    let mut names = Vec::new();
    for line in manifest.lines().filter(|l| !l.is_empty()) {
        let mut columns = line.split('\t');
        let name = columns.next().unwrap_or_default();
        let expected: u64 = columns
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| invalid("corrupt manifest"))?;
        if !valid_name(name) {
            return Err(invalid(format!("unsafe file name in manifest: {name}")));
        }
        let path = backup_dir.join(name);
        if size_of(&path) != expected || !header_ok(&read_header(&path)?) {
            return Err(invalid(format!("{name}: backup file is damaged")));
        }
        if !force
            && (size_of(&dir.join(format!("{name}-journal"))) > 0
                || size_of(&dir.join(format!("{name}-wal"))) > 0)
        {
            return Err(busy(name));
        }
        names.push(name.to_string());
    }
    for name in &names {
        let target = dir.join(name);
        let temp = dir.join(format!("{name}.restoring"));
        fs::copy(backup_dir.join(name), &temp)?;
        // WAL varsa yedekten gelen eşi de kopyalanır; yoksa eski -wal/-shm silinir (yeni dosyayla uyumsuz).
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(dir.join(format!("{name}{suffix}")));
        }
        if target.exists() {
            let before = dir.join(format!("{name}.before-restore"));
            // Windows'ta var olan dosyanın üstüne rename başarısız olur; önceki "önce" kopyası silinir.
            let _ = fs::remove_file(&before);
            fs::rename(&target, before)?;
        }
        fs::rename(&temp, &target)?;
        let wal = backup_dir.join(format!("{name}-wal"));
        if wal.is_file() {
            fs::copy(&wal, dir.join(format!("{name}-wal")))?;
        }
    }
    Ok(names)
}
