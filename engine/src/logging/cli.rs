//! P3.2/P3.3/P3.4: arayüzlerin (Java/C#) log sorgusu için ortak komut satırı.
//!
//! Aynı, test edilmiş Rust kodu iki platformda da kullanılır; arayüzler yalnızca çıktıyı gösterir.
//!   --logs <state-dir> tail <access|service> [--skip N] [--limit N] [--min-status N] [--kind K] [--contains T]
//!   --logs <state-dir> export <access|service|both>     (maskelenmiş, stdout)
//!   --logs <state-dir> clear                              (sunucu çalışıyorsa yazıcıdan ister)
//! Çıkış kodu: 0 başarılı, 1 hata (ayrıntı stderr'de). Çıktı satırları her zaman maskelenir.
use super::{clear, export_redacted, redact, request_clear, tail, Category, Filter, CLEAR_REQUEST};
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

pub const MAX_LIMIT: usize = 500;

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: --logs <state-dir> tail|export|clear ...",
    )
}

fn category(name: &str) -> io::Result<Category> {
    match name {
        "access" => Ok(Category::Access),
        "service" => Ok(Category::Service),
        _ => Err(usage()),
    }
}

/// `args` = `--logs`'tan sonrakiler. Sonuç stdout'a (`out`) yazılır.
pub fn run(args: &[String], out: &mut impl Write) -> io::Result<()> {
    let [state_dir, command, rest @ ..] = args else {
        return Err(usage());
    };
    let dir = Path::new(state_dir).join("logs");
    match (command.as_str(), rest) {
        ("tail", [name, options @ ..]) => {
            let (mut skip, mut limit) = (0usize, 100usize);
            let mut filter = Filter::default();
            let mut iter = options.iter();
            while let Some(flag) = iter.next() {
                let value = iter.next().ok_or_else(usage)?;
                match flag.as_str() {
                    "--skip" => skip = value.parse().map_err(|_| usage())?,
                    "--limit" => limit = value.parse().map_err(|_| usage())?,
                    "--min-status" => filter.min_status = value.parse().map_err(|_| usage())?,
                    "--kind" => filter.kind = Some(value.clone()),
                    "--contains" => filter.contains = Some(value.clone()),
                    _ => return Err(usage()),
                }
            }
            let lines = match tail(&dir, category(name)?, skip, limit.min(MAX_LIMIT), &filter) {
                Ok(lines) => lines,
                // Henüz hiç log yok: boş çıktı (hata değil).
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(error),
            };
            for line in lines {
                writeln!(out, "{}", redact(&line))?;
            }
            Ok(())
        }
        ("export", [name]) => {
            let categories = match name.as_str() {
                "both" => vec![Category::Access, Category::Service],
                other => vec![category(other)?],
            };
            for category in categories {
                match export_redacted(&dir, category, out) {
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        }
        ("clear", []) => {
            if !dir.is_dir() {
                return Ok(());
            }
            request_clear(&dir)?;
            // Çalışan sunucunun yazıcısı işareti birkaç sn içinde tüketir.
            let deadline = Instant::now() + Duration::from_secs(8);
            while dir.join(CLEAR_REQUEST).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(200));
            }
            if dir.join(CLEAR_REQUEST).exists() {
                // Sunucu çalışmıyor: dosyalar kimse tarafından açık değil, doğrudan sil.
                clear(&dir)?;
                let _ = std::fs::remove_file(dir.join(CLEAR_REQUEST));
            }
            Ok(())
        }
        _ => Err(usage()),
    }
}
