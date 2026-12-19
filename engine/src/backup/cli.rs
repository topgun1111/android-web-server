//! `runner --backup <ayar-klasörü> <komut> ...` (Android/Windows arayüzleri kullanır).
//! * `set <açık 0|1> <HH:MM> <tut N> <hedef> <siteler-ayar> <veri> <ana-db> [azami-MiB]`
//! * `show <utc-farkı-dk>`: `config\t..`, `next\t..`, `last\t..`
//! * `tick <utc-farkı-dk>`: zamanı geldiyse BİR yedek alır; `idle` ya da `last` satırı.
//! * `run <utc-farkı-dk>`: şimdi yedekle (elle). Hata → çıkış kodu ≠ 0 ve stderr mesajı.
//! * `list` / `verify <ad>` / `restore-to <ad> <boş-klasör>` / `history`
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_utc() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn offset(text: &str) -> io::Result<i32> {
    text.parse::<i32>()
        .ok()
        .filter(|v| (-14 * 60..=14 * 60).contains(v))
        .ok_or_else(|| invalid("bad UTC offset (minutes)"))
}

fn need(cfg: &Path) -> io::Result<Settings> {
    Settings::load(cfg)?.ok_or_else(|| invalid("backup is not set up yet"))
}

pub fn run(args: &[String], out: &mut impl Write) -> io::Result<()> {
    run_at(args, out, now_utc())
}

fn do_backup(
    settings: &Settings,
    cfg: &Path,
    state: &mut State,
    now: i64,
    off: i32,
) -> Result<LastResult, LastResult> {
    let result = run_backup(settings, cfg, now, off);
    state.job.last_attempt_utc = Some(now);
    let last = match result {
        Ok(o) => {
            state.job.last_success_utc = Some(now);
            state.job.failures = 0;
            let mut message = format!("{} files", o.files);
            if !o.notes.is_empty() {
                message.push_str(&format!(", {} notes", o.notes.len()));
            }
            LastResult {
                ok: true,
                utc: now,
                file: o.file,
                bytes: o.bytes,
                message,
            }
        }
        Err(e) => {
            state.job.failures = state.job.failures.saturating_add(1);
            LastResult {
                ok: false,
                utc: now,
                file: String::new(),
                bytes: 0,
                message: e.to_string(),
            }
        }
    };
    state.last = Some(last.clone());
    let _ = state.save(cfg);
    let _ = append_history(
        cfg,
        now,
        last.ok,
        &if last.ok {
            format!("{} ({} bytes)", last.file, last.bytes)
        } else {
            last.message.clone()
        },
    );
    if last.ok {
        Ok(last)
    } else {
        Err(last)
    }
}

pub fn run_at(args: &[String], out: &mut impl Write, now: i64) -> io::Result<()> {
    let [cfg, command, rest @ ..] = args else {
        return Err(invalid(
            "usage: --backup <dir> set|show|tick|run|list|verify|restore-to|history ...",
        ));
    };
    let cfg = PathBuf::from(cfg);
    match (command.as_str(), rest) {
        ("set", [enabled, time, keep, dest, sites_cfg, data, main_db, extra @ ..])
            if extra.len() <= 1 =>
        {
            let settings = Settings {
                enabled: match enabled.as_str() {
                    "1" => true,
                    "0" => false,
                    _ => return Err(invalid("enabled must be 0 or 1")),
                },
                minute_of_day: scheduler::parse_hhmm(time)
                    .ok_or_else(|| invalid("time must be HH:MM"))?,
                keep: keep.parse().map_err(|_| invalid("keep must be a number"))?,
                dest: PathBuf::from(dest),
                sites_cfg: PathBuf::from(sites_cfg),
                data_dir: PathBuf::from(data),
                main_db: PathBuf::from(main_db),
                max_mb: match extra.first() {
                    Some(v) => v
                        .parse()
                        .map_err(|_| invalid("max size must be a number"))?,
                    None => Settings::load(&cfg)
                        .ok()
                        .flatten()
                        .map_or(2_048, |s| s.max_mb),
                },
            };
            settings.validate_basic()?;
            if settings.enabled {
                let found = sources(&settings)?;
                check_destination(&settings.dest, &found)?;
            }
            let was_enabled = Settings::load(&cfg)
                .ok()
                .flatten()
                .is_some_and(|s| s.enabled);
            settings.save(&cfg)?;
            let mut state = State::load(&cfg);
            if settings.enabled && !was_enabled {
                // Açtığınız an geçmiş bir slot için hemen çalışmaz.
                state.job.baseline_utc = now;
                state.job.failures = 0;
                state.job.last_attempt_utc = None;
                state.save(&cfg)?;
            }
            writeln!(out, "ok")
        }
        ("show", [off]) => {
            let off = offset(off)?;
            let settings = need(&cfg)?;
            let state = State::load(&cfg);
            writeln!(out, "config\tenabled\t{}", u8::from(settings.enabled))?;
            writeln!(
                out,
                "config\ttime\t{:02}:{:02}",
                settings.minute_of_day / 60,
                settings.minute_of_day % 60
            )?;
            writeln!(out, "config\tkeep\t{}", settings.keep)?;
            writeln!(out, "config\tdest\t{}", settings.dest.to_string_lossy())?;
            writeln!(out, "config\tmax_mb\t{}", settings.max_mb)?;
            if settings.enabled {
                writeln!(
                    out,
                    "next\t{}",
                    scheduler::next_run_utc(settings.schedule(), &state.job, now, off)
                )?;
            } else {
                writeln!(out, "next\t-")?;
            }
            match &state.last {
                Some(last) => writeln!(out, "{}", last.line()),
                None => writeln!(out, "last\tnone\t0\t\t0\t"),
            }
        }
        ("tick", [off]) => {
            let off = offset(off)?;
            let Some(settings) = Settings::load(&cfg)?.filter(|s| s.enabled) else {
                return writeln!(out, "idle");
            };
            let mut state = State::load(&cfg);
            if !scheduler::is_due(settings.schedule(), &state.job, now, off) {
                return writeln!(out, "idle");
            }
            let Some(_lock) = Lock::acquire(&cfg, now)? else {
                return writeln!(out, "idle");
            };
            let last = match do_backup(&settings, &cfg, &mut state, now, off) {
                Ok(l) | Err(l) => l,
            };
            writeln!(out, "{}", last.line())
        }
        ("run", [off]) => {
            let off = offset(off)?;
            let settings = need(&cfg)?;
            let Some(_lock) = Lock::acquire(&cfg, now)? else {
                return Err(invalid("another backup is running"));
            };
            let mut state = State::load(&cfg);
            match do_backup(&settings, &cfg, &mut state, now, off) {
                Ok(last) => writeln!(out, "{}", last.line()),
                Err(last) => Err(io::Error::other(last.message)),
            }
        }
        ("list", []) => {
            let settings = need(&cfg)?;
            let mut names = list_names(&settings.dest);
            names.sort();
            names.reverse();
            for name in names {
                let meta = fs::metadata(settings.dest.join(&name))?;
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                writeln!(out, "backup\t{name}\t{}\t{mtime}", meta.len())?;
            }
            Ok(())
        }
        ("verify", [name]) => {
            let settings = need(&cfg)?;
            if !owned_name(name) {
                return Err(invalid("not a backup file name"));
            }
            verify_file(&settings.dest.join(name))?;
            writeln!(out, "ok")
        }
        ("restore-to", [name, target]) => {
            let settings = need(&cfg)?;
            let count = restore_to(&settings.dest, name, Path::new(target))?;
            writeln!(out, "ok {count}")
        }
        ("history", []) => {
            let text = fs::read_to_string(cfg.join(HISTORY_FILE)).unwrap_or_default();
            for line in text.lines().rev().take(20) {
                writeln!(out, "{line}")?;
            }
            Ok(())
        }
        _ => Err(invalid("unknown or incomplete --backup command")),
    }
}
