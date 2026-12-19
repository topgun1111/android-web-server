//! Küçük, bağımlılıksız ZIP yazıcı/okuyucu (yalnızca bu uygulamanın yedekleri için).
//! Standart `.zip`tir: telefon/PC arşiv programlarıyla açılır. ZIP64 YOK: tek dosya ve toplam
//! 4 GiB altında, en çok 65535 girdi olmalı (aşılırsa açık hata verilir).
//! Okuyucu yol atlatmayı (`..`, mutlak yol, `\`, sürücü harfi) reddeder ve her girdinin CRC32 ve
//! boyutunu akış sırasında doğrular.
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub const MAX_ENTRIES: usize = 65_535;
const LIMIT: u64 = u32::MAX as u64;

fn bad(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

struct Counting<W: Write> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub crc: u32,
    pub csize: u64,
    pub size: u64,
    pub offset: u64,
}

fn stored_extension(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".zip", ".gz", ".7z", ".rar", ".jpg", ".jpeg", ".png", ".gif", ".webp", ".mp3", ".mp4",
        ".ogg", ".webm", ".woff", ".woff2", ".br", ".apk",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub struct ZipWriter<W: Write> {
    out: Counting<W>,
    entries: Vec<Entry>,
}

/// Geçerli arşiv yolu mu (yazarken de aynı kural).
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1_024
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains(':')
        && !name.chars().any(char::is_control)
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

impl<W: Write> ZipWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out: Counting {
                inner: out,
                written: 0,
            },
            entries: Vec::new(),
        }
    }

    /// Şu ana kadar yazılan bayt (kota denetimi için).
    pub fn written(&self) -> u64 {
        self.out.written
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn add(&mut self, name: &str, source: &mut impl Read) -> io::Result<Entry> {
        if !safe_name(name) {
            return Err(bad(format!("unsafe archive path: {name}")));
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(bad("too many files for one backup"));
        }
        let offset = self.out.written;
        if offset >= LIMIT {
            return Err(bad("backup would exceed 4 GiB"));
        }
        let method: u16 = if stored_extension(name) { 0 } else { 8 };
        // Yerel başlık: bit 3 (veri tanımlayıcı) + bit 11 (UTF-8), boyutlar sonra gelir.
        let mut header = Vec::with_capacity(30 + name.len());
        header.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        header.extend_from_slice(&20u16.to_le_bytes());
        header.extend_from_slice(&0x0808u16.to_le_bytes());
        header.extend_from_slice(&method.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // saat
        header.extend_from_slice(&0x0021u16.to_le_bytes()); // 1980-01-01
        header.extend_from_slice(&[0; 12]); // crc, csize, size
        header.extend_from_slice(&(name.len() as u16).to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes());
        header.extend_from_slice(name.as_bytes());
        self.out.write_all(&header)?;

        let data_start = self.out.written;
        let mut hasher = crc32fast::Hasher::new();
        let mut size: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        if method == 8 {
            let mut encoder = DeflateEncoder::new(&mut self.out, Compression::new(6));
            loop {
                let n = source.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                size += n as u64;
                if size >= LIMIT {
                    return Err(bad(format!("file too large for backup: {name}")));
                }
                encoder.write_all(&buf[..n])?;
            }
            encoder.finish()?;
        } else {
            loop {
                let n = source.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                size += n as u64;
                if size >= LIMIT {
                    return Err(bad(format!("file too large for backup: {name}")));
                }
                self.out.write_all(&buf[..n])?;
            }
        }
        let csize = self.out.written - data_start;
        let crc = hasher.finalize();
        let mut descriptor = Vec::with_capacity(16);
        descriptor.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
        descriptor.extend_from_slice(&crc.to_le_bytes());
        descriptor.extend_from_slice(&(csize as u32).to_le_bytes());
        descriptor.extend_from_slice(&(size as u32).to_le_bytes());
        self.out.write_all(&descriptor)?;
        let entry = Entry {
            name: name.to_owned(),
            method,
            crc,
            csize,
            size,
            offset,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Merkezi dizini yazar ve alttaki yazıcıyı döndürür.
    pub fn finish(mut self) -> io::Result<W> {
        let cd_start = self.out.written;
        if cd_start >= LIMIT {
            return Err(bad("backup would exceed 4 GiB"));
        }
        let mut cd = Vec::new();
        for e in &self.entries {
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // yapan
            cd.extend_from_slice(&20u16.to_le_bytes()); // gereken
            cd.extend_from_slice(&0x0808u16.to_le_bytes());
            cd.extend_from_slice(&e.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0x0021u16.to_le_bytes());
            cd.extend_from_slice(&e.crc.to_le_bytes());
            cd.extend_from_slice(&(e.csize as u32).to_le_bytes());
            cd.extend_from_slice(&(e.size as u32).to_le_bytes());
            cd.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0; 8]); // extra, yorum, disk, iç öznitelik
            cd.extend_from_slice(&0u32.to_le_bytes()); // dış öznitelik
            cd.extend_from_slice(&(e.offset as u32).to_le_bytes());
            cd.extend_from_slice(e.name.as_bytes());
        }
        self.out.write_all(&cd)?;
        let mut end = Vec::with_capacity(22);
        end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        end.extend_from_slice(&[0; 4]);
        end.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        end.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        end.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        end.extend_from_slice(&(cd_start as u32).to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.out.write_all(&end)?;
        self.out.flush()?;
        Ok(self.out.inner)
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Merkezi dizini okur.
pub fn read_entries(file: &mut File) -> io::Result<Vec<Entry>> {
    let len = file.metadata()?.len();
    if len < 22 {
        return Err(bad("not a backup archive (too small)"));
    }
    let tail = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail))?;
    let mut buf = vec![0u8; tail as usize];
    file.read_exact(&mut buf)?;
    let eocd = (0..=buf.len() - 22)
        .rev()
        .find(|&i| u32_at(&buf, i) == 0x0605_4b50)
        .ok_or_else(|| bad("archive end record not found"))?;
    let count = usize::from(u16_at(&buf, eocd + 10));
    let cd_len = u64::from(u32_at(&buf, eocd + 12));
    let cd_off = u64::from(u32_at(&buf, eocd + 16));
    if cd_off.checked_add(cd_len).is_none_or(|end| end > len) {
        return Err(bad("archive directory is outside the file"));
    }
    file.seek(SeekFrom::Start(cd_off))?;
    let mut cd = vec![0u8; cd_len as usize];
    file.read_exact(&mut cd)?;
    let mut entries = Vec::with_capacity(count);
    let mut at = 0usize;
    for _ in 0..count {
        if at + 46 > cd.len() || u32_at(&cd, at) != 0x0201_4b50 {
            return Err(bad("archive directory is damaged"));
        }
        let name_len = usize::from(u16_at(&cd, at + 28));
        let extra = usize::from(u16_at(&cd, at + 30)) + usize::from(u16_at(&cd, at + 32));
        let end = at + 46 + name_len;
        if end + extra > cd.len() {
            return Err(bad("archive directory is damaged"));
        }
        let name = std::str::from_utf8(&cd[at + 46..end])
            .map_err(|_| bad("archive path is not UTF-8"))?
            .to_owned();
        if !safe_name(&name) {
            return Err(bad(format!("unsafe archive path: {name}")));
        }
        let entry = Entry {
            name,
            method: u16_at(&cd, at + 10),
            crc: u32_at(&cd, at + 16),
            csize: u64::from(u32_at(&cd, at + 20)),
            size: u64::from(u32_at(&cd, at + 24)),
            offset: u64::from(u32_at(&cd, at + 42)),
        };
        if entry.method != 0 && entry.method != 8 {
            return Err(bad(format!("unsupported compression for {}", entry.name)));
        }
        if entry.offset + 30 > len || entry.offset + entry.csize > len {
            return Err(bad(format!("entry is outside the file: {}", entry.name)));
        }
        entries.push(entry);
        at = end + extra;
    }
    Ok(entries)
}

/// Bir girdiyi açar, CRC32 ve boyutu doğrular; `sink`'e yazar. Hata = bozuk arşiv.
pub fn extract(file: &mut File, entry: &Entry, sink: &mut impl Write) -> io::Result<()> {
    file.seek(SeekFrom::Start(entry.offset))?;
    let mut local = [0u8; 30];
    file.read_exact(&mut local)?;
    if u32_at(&local, 0) != 0x0403_4b50 {
        return Err(bad(format!("local header damaged: {}", entry.name)));
    }
    let skip = i64::from(u16_at(&local, 26)) + i64::from(u16_at(&local, 28));
    file.seek(SeekFrom::Current(skip))?;
    let limited = file.take(entry.csize);
    let mut hasher = crc32fast::Hasher::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    let mut reader: Box<dyn Read> = if entry.method == 8 {
        Box::new(DeflateDecoder::new(limited))
    } else {
        Box::new(limited)
    };
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| bad(format!("damaged data in {}: {e}", entry.name)))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > entry.size {
            return Err(bad(format!("size mismatch in {}", entry.name)));
        }
        hasher.update(&buf[..n]);
        sink.write_all(&buf[..n])?;
    }
    if total != entry.size || hasher.finalize() != entry.crc {
        return Err(bad(format!("checksum mismatch in {}", entry.name)));
    }
    Ok(())
}

/// Hedef klasör altında güvenli yol (zaten `safe_name` ile doğrulanmıştır).
pub fn target_path(root: &Path, name: &str) -> io::Result<PathBuf> {
    let path = root.join(name);
    if path
        .components()
        .skip(root.components().count())
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(bad(format!("unsafe archive path: {name}")));
    }
    Ok(path)
}
