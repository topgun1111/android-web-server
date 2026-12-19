//! P4.3/P4.4: arayüzlerin (Java/C#) veritabanı komutu. Aynı Rust kodu iki platformda da çalışır.
//!   --db <db-dir> list                      (ad<TAB>bayt<TAB>wal_bayt<TAB>ok|bozuk)
//!   --db <db-dir> check                     (özet: sayı, toplam bayt, bozuk sayısı)
//!   --db <db-dir> backup <hedef-klasör>     (yeni klasör; mevcutsa hata)
//!   --db <db-dir> restore <yedek-klasörü> [--force]
//! Çıkış kodu: 0 başarılı, 1 hata (ayrıntı stderr'de). Ağ/port kullanılmaz.
use super::{backup, health, inventory, restore};
use std::io::{self, Write};
use std::path::Path;

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: --db <db-dir> list|check|backup <dest>|restore <backup> [--force]",
    )
}

/// `args` = `--db`'den sonrakiler.
pub fn run(args: &[String], out: &mut impl Write) -> io::Result<()> {
    let [dir, command, rest @ ..] = args else {
        return Err(usage());
    };
    let dir = Path::new(dir);
    match (command.as_str(), rest) {
        ("list", []) => {
            for e in inventory(dir)? {
                writeln!(
                    out,
                    "{}\t{}\t{}\t{}",
                    e.name,
                    e.bytes,
                    e.wal_bytes,
                    if e.valid { "ok" } else { "bozuk" }
                )?;
            }
            Ok(())
        }
        ("check", []) => {
            let h = health(dir)?;
            writeln!(out, "{}\t{}\t{}", h.databases, h.total_bytes, h.invalid)
        }
        ("backup", [dest]) => {
            let entries = backup(dir, Path::new(dest))?;
            writeln!(out, "{}", entries.len())
        }
        ("restore", [source]) => restore_cmd(dir, source, false, out),
        ("restore", [source, flag]) if flag == "--force" => restore_cmd(dir, source, true, out),
        _ => Err(usage()),
    }
}

fn restore_cmd(dir: &Path, source: &str, force: bool, out: &mut impl Write) -> io::Result<()> {
    let names = restore(dir, Path::new(source), force)?;
    writeln!(out, "{}", names.len())
}
