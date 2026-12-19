use super::*;
use std::path::Path;

const D: i64 = 1_797_638_400; // 2026-12-19 00:00 UTC

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rws-backup-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn args(cfg: &Path, rest: &[&str]) -> Vec<String> {
    let mut v = vec![cfg.to_string_lossy().into_owned()];
    v.extend(rest.iter().map(|s| s.to_string()));
    v
}

fn cli(cfg: &Path, now: i64, rest: &[&str]) -> io::Result<String> {
    let mut out = Vec::new();
    cli::run_at(&args(cfg, rest), &mut out, now)?;
    Ok(String::from_utf8(out).unwrap())
}

struct Fixture {
    base: PathBuf,
    cfg: PathBuf,
    sites: PathBuf,
    dest: PathBuf,
    main_root: PathBuf,
    main_db: PathBuf,
    data: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let base = temp(name);
    let main_root = base.join("www");
    let main_db = base.join("databases");
    let data = base.join("data");
    let sites = base.join("sites-config");
    let cfg = base.join("backup-config");
    let dest = base.join("backups");
    fs::create_dir_all(main_root.join("img")).unwrap();
    fs::create_dir_all(main_root.join("sessions")).unwrap();
    fs::create_dir_all(main_root.join("logs")).unwrap();
    fs::create_dir_all(&main_db).unwrap();
    fs::write(main_root.join("index.php"), "<?php echo 'merhaba';").unwrap();
    fs::write(main_root.join("img/a.png"), vec![7u8; 5000]).unwrap();
    fs::write(main_root.join("notlar.json"), "{\"ğüşiöç\":1}").unwrap();
    fs::write(main_root.join("sessions/sess_x"), "gizli").unwrap();
    fs::write(main_root.join("logs/app.txt"), "log").unwrap();
    fs::write(main_root.join("debug.log"), "log").unwrap();
    // Küçük, geçerli bir SQLite başlığı olan veritabanı dosyası.
    let mut db = vec![0u8; 4096];
    db[..16].copy_from_slice(b"SQLite format 3\0");
    db[16] = 0x10;
    db[17] = 0x00;
    db[18] = 1;
    db[19] = 1;
    db[28..32].copy_from_slice(&1u32.to_be_bytes());
    fs::write(main_db.join("okul.sqlite"), db).unwrap();
    let mut out = Vec::new();
    crate::sites::cli::run(
        &[
            sites.to_string_lossy().into_owned(),
            "init".into(),
            main_root.to_string_lossy().into_owned(),
            "8080".into(),
        ],
        &mut out,
    )
    .unwrap();
    Fixture {
        base,
        cfg,
        sites,
        dest,
        main_root,
        main_db,
        data,
    }
}

fn set(f: &Fixture, now: i64, enabled: &str, keep: &str) -> io::Result<String> {
    cli(
        &f.cfg,
        now,
        &[
            "set",
            enabled,
            "03:00",
            keep,
            &f.dest.to_string_lossy(),
            &f.sites.to_string_lossy(),
            &f.data.to_string_lossy(),
            &f.main_db.to_string_lossy(),
        ],
    )
}

#[test]
fn zip_roundtrip_detects_damage_and_unsafe_paths() {
    let dir = temp("zip");
    let path = dir.join("t.zip");
    let mut zip = zipfile::ZipWriter::new(File::create(&path).unwrap());
    zip.add("a/metin.txt", &mut "merhaba dünya ".repeat(1000).as_bytes())
        .unwrap();
    zip.add("b/resim.png", &mut &vec![9u8; 3000][..]).unwrap();
    zip.add("bos.txt", &mut &b""[..]).unwrap();
    assert!(zip.add("../kacis", &mut &b"x"[..]).is_err());
    assert!(zip.add("/mutlak", &mut &b"x"[..]).is_err());
    assert!(zip.add("c:\\x", &mut &b"x"[..]).is_err());
    zip.finish().unwrap().sync_all().unwrap();
    let mut file = File::open(&path).unwrap();
    let entries = zipfile::read_entries(&mut file).unwrap();
    assert_eq!(entries.len(), 3);
    let mut text = Vec::new();
    zipfile::extract(&mut file, &entries[0], &mut text).unwrap();
    assert_eq!(text, "merhaba dünya ".repeat(1000).as_bytes());
    assert!(entries[0].csize < entries[0].size / 5, "metin sıkışır");
    assert_eq!(entries[1].method, 0, "png sıkıştırılmaz");
    // Bir bayt bozulursa yakalanır.
    let mut bytes = fs::read(&path).unwrap();
    let at = entries[1].offset as usize + 40 + 100;
    bytes[at] ^= 0xff;
    fs::write(&path, &bytes).unwrap();
    let mut file = File::open(&path).unwrap();
    let entries = zipfile::read_entries(&mut file).unwrap();
    assert!(zipfile::extract(&mut file, &entries[1], &mut io::sink()).is_err());
    // Kesik arşiv reddedilir.
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    assert!(zipfile::read_entries(&mut File::open(&path).unwrap()).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn backup_run_verify_and_restore_reproduce_the_fixture() {
    let f = fixture("run");
    set(&f, D, "1", "3").unwrap();
    let last = cli(&f.cfg, D + 60, &["run", "180"]).unwrap();
    assert!(last.starts_with("last\tok\t"), "{last}");
    let list = cli(&f.cfg, D, &["list"]).unwrap();
    let name = list
        .lines()
        .next()
        .unwrap()
        .split('\t')
        .nth(1)
        .unwrap()
        .to_owned();
    assert!(owned_name(&name), "{name}");
    assert!(name.contains("20261219-030100"), "yerel saat adı: {name}");
    assert_eq!(cli(&f.cfg, D, &["verify", &name]).unwrap(), "ok\n");
    // Deneme geri yükleme: içerik bire bir, geçici/oturum/günlük yok.
    let target = f.base.join("deneme");
    let done = cli(&f.cfg, D, &["restore-to", &name, &target.to_string_lossy()]).unwrap();
    assert!(done.starts_with("ok "), "{done}");
    let files = target.join("sites/main/files");
    assert_eq!(
        fs::read(files.join("index.php")).unwrap(),
        fs::read(f.main_root.join("index.php")).unwrap()
    );
    assert_eq!(fs::read(files.join("img/a.png")).unwrap(), vec![7u8; 5000]);
    assert_eq!(
        fs::read_to_string(files.join("notlar.json")).unwrap(),
        "{\"ğüşiöç\":1}"
    );
    assert!(
        !files.join("sessions").exists()
            && !files.join("logs").exists()
            && !files.join("debug.log").exists()
    );
    assert_eq!(
        fs::read(target.join("sites/main/databases/okul.sqlite")).unwrap(),
        fs::read(f.main_db.join("okul.sqlite")).unwrap()
    );
    assert!(target.join("config/sites.tsv").is_file() && target.join(MANIFEST).is_file());
    // Canlı site değişmedi.
    assert!(f.main_root.join("sessions/sess_x").is_file());
    // Dolu klasöre ya da yedek klasörüne açılmaz.
    assert!(cli(&f.cfg, D, &["restore-to", &name, &target.to_string_lossy()]).is_err());
    assert!(cli(
        &f.cfg,
        D,
        &["restore-to", &name, &f.dest.join("x").to_string_lossy()]
    )
    .is_err());
    assert!(cli(
        &f.cfg,
        D,
        &[
            "restore-to",
            "../../etc/passwd",
            &f.base.join("y").to_string_lossy()
        ]
    )
    .is_err());
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn damaged_backup_is_reported_and_never_replaces_good_ones() {
    let f = fixture("damage");
    set(&f, D, "1", "2").unwrap();
    cli(&f.cfg, D + 10, &["run", "0"]).unwrap();
    let name = cli(&f.cfg, D, &["list"])
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split('\t')
        .nth(1)
        .unwrap()
        .to_owned();
    let path = f.dest.join(&name);
    let mut bytes = fs::read(&path).unwrap();
    let mid = bytes.len() / 3;
    bytes[mid] ^= 0x55;
    fs::write(&path, bytes).unwrap();
    assert!(cli(&f.cfg, D, &["verify", &name]).is_err());
    assert!(cli(
        &f.cfg,
        D,
        &["restore-to", &name, &f.base.join("z").to_string_lossy()]
    )
    .is_err());
    assert!(!f.base.join("z").exists() || fs::read_dir(f.base.join("z")).unwrap().next().is_none());
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn retention_deletes_only_owned_backups_beyond_keep() {
    let f = fixture("keep");
    set(&f, D, "1", "2").unwrap();
    fs::write(f.dest.join("benim-belgem.zip"), "dokunma").unwrap();
    fs::write(f.dest.join("rws-backup-eski.zip"), "dokunma").unwrap();
    fs::write(f.dest.join("rws-backup-20200101-000000.zip.bak"), "dokunma").unwrap();
    for i in 0..4 {
        cli(&f.cfg, D + i * 100, &["run", "0"]).unwrap();
    }
    let owned = list_names(&f.dest);
    assert_eq!(owned.len(), 2, "{owned:?}");
    let mut sorted = owned.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            "rws-backup-20261219-000320.zip",
            "rws-backup-20261219-000500.zip"
        ],
        "en yeni ikisi kalır"
    );
    for keep in [
        "benim-belgem.zip",
        "rws-backup-eski.zip",
        "rws-backup-20200101-000000.zip.bak",
    ] {
        assert!(f.dest.join(keep).is_file(), "{keep} silinmemeli");
    }
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn schedule_through_cli_uses_baseline_catchup_lock_and_backoff() {
    let f = fixture("tick");
    // Kurulmamış: tick sessizce idle.
    assert_eq!(cli(&f.cfg, D, &["tick", "180"]).unwrap(), "idle\n");
    // Saat 10:00 yerel (UTC+3 → 07:00 UTC); açıyoruz; 03:00 slotu geçmişte → hemen çalışmaz.
    let t0 = D + 7 * 3600;
    set(&f, t0, "1", "3").unwrap();
    assert_eq!(cli(&f.cfg, t0 + 60, &["tick", "180"]).unwrap(), "idle\n");
    let show = cli(&f.cfg, t0 + 60, &["show", "180"]).unwrap();
    let next: i64 = show.lines().find(|l| l.starts_with("next\t")).unwrap()[5..]
        .parse()
        .unwrap();
    assert_eq!(next, D + 86_400, "ertesi gün 03:00 yerel = 00:00 UTC");
    // Slot gelince çalışır, ikinci tick aynı slotta çalışmaz.
    let first = cli(&f.cfg, next + 5, &["tick", "180"]).unwrap();
    assert!(first.starts_with("last\tok\t"), "{first}");
    assert_eq!(cli(&f.cfg, next + 600, &["tick", "180"]).unwrap(), "idle\n");
    assert_eq!(list_names(&f.dest).len(), 1);
    // 3 gün kapalı kaldı: tek telafi yedeği.
    let later = next + 3 * 86_400 + 4 * 3600;
    assert!(cli(&f.cfg, later, &["tick", "180"])
        .unwrap()
        .starts_with("last\tok\t"));
    assert_eq!(cli(&f.cfg, later + 60, &["tick", "180"]).unwrap(), "idle\n");
    assert_eq!(list_names(&f.dest).len(), 2);
    // Kilit varken ikinci yedek başlamaz (tick idle, run hata).
    let _held = Lock::acquire(&f.cfg, later + 100).unwrap().unwrap();
    assert!(cli(&f.cfg, later + 100, &["run", "180"]).is_err());
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn failure_backs_off_then_recovers_and_stale_lock_is_cleared() {
    let f = fixture("fail");
    let t0 = D + 7 * 3600;
    set(&f, t0, "1", "3").unwrap();
    let slot = D + 86_400;
    // Site klasörü kayboldu → hata kaydedilir, geri çekilme başlar.
    let moved = f.base.join("www-tasindi");
    fs::rename(&f.main_root, &moved).unwrap();
    let bad = cli(&f.cfg, slot + 1, &["tick", "180"]).unwrap();
    assert!(bad.starts_with("last\terror\t"), "{bad}");
    assert!(list_names(&f.dest).is_empty(), "yarım yedek kalmadı");
    assert!(fs::read_dir(&f.dest).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".partial")));
    assert_eq!(
        cli(&f.cfg, slot + 100, &["tick", "180"]).unwrap(),
        "idle\n",
        "5 dk dolmadı"
    );
    fs::rename(&moved, &f.main_root).unwrap();
    let ok = cli(&f.cfg, slot + 301, &["tick", "180"]).unwrap();
    assert!(ok.starts_with("last\tok\t"), "{ok}");
    let history = cli(&f.cfg, slot, &["history"]).unwrap();
    assert!(
        history.lines().next().unwrap().contains("\tok\t") && history.contains("\terror\t"),
        "{history}"
    );
    // 6 saatten eski kilit çökmüş sayılır.
    fs::write(f.cfg.join(LOCK_FILE), format!("{}\t1\n", slot - 7 * 3600)).unwrap();
    assert!(Lock::acquire(&f.cfg, slot).unwrap().is_some());
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn destination_inside_a_site_and_bad_settings_are_refused() {
    let f = fixture("dest");
    let inside = f.main_root.join("yedekler");
    let r = cli(
        &f.cfg,
        D,
        &[
            "set",
            "1",
            "03:00",
            "3",
            &inside.to_string_lossy(),
            &f.sites.to_string_lossy(),
            &f.data.to_string_lossy(),
            &f.main_db.to_string_lossy(),
        ],
    );
    assert!(r.is_err(), "site içine yedek olmaz");
    for (time, keep) in [
        ("25:00", "3"),
        ("03:00", "0"),
        ("03:00", "61"),
        ("03:00", "x"),
    ] {
        let r = cli(
            &f.cfg,
            D,
            &[
                "set",
                "1",
                time,
                keep,
                &f.dest.to_string_lossy(),
                &f.sites.to_string_lossy(),
                &f.data.to_string_lossy(),
                &f.main_db.to_string_lossy(),
            ],
        );
        assert!(r.is_err(), "{time} {keep}");
    }
    assert!(cli(
        &f.cfg,
        D,
        &[
            "set",
            "2",
            "03:00",
            "3",
            &f.dest.to_string_lossy(),
            &f.sites.to_string_lossy(),
            &f.data.to_string_lossy(),
            &f.main_db.to_string_lossy()
        ]
    )
    .is_err());
    assert!(cli(&f.cfg, D, &["tick", "9999"]).is_err());
    let _ = fs::remove_dir_all(&f.base);
}

#[test]
fn size_limit_aborts_cleanly_and_second_site_is_included() {
    let f = fixture("limit");
    // İkinci site + veritabanı.
    let second = f.base.join("ikinci");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("index.html"), "ikinci").unwrap();
    let mut out = Vec::new();
    crate::sites::cli::run(
        &[
            f.sites.to_string_lossy().into_owned(),
            "add".into(),
            "okul2".into(),
            "İkinci".into(),
            second.to_string_lossy().into_owned(),
            "-".into(),
            "8081".into(),
            f.data.to_string_lossy().into_owned(),
        ],
        &mut out,
    )
    .unwrap();
    let db2 = plan::site_paths(&f.data, "okul2").unwrap().db;
    fs::copy(f.main_db.join("okul.sqlite"), db2.join("ikinci.sqlite")).unwrap();
    set(&f, D, "1", "3").unwrap();
    cli(&f.cfg, D + 5, &["run", "0"]).unwrap();
    let name = list_names(&f.dest).remove(0);
    let target = f.base.join("t2");
    cli(&f.cfg, D, &["restore-to", &name, &target.to_string_lossy()]).unwrap();
    assert_eq!(
        fs::read_to_string(target.join("sites/okul2/files/index.html")).unwrap(),
        "ikinci"
    );
    assert!(target.join("sites/okul2/databases/ikinci.sqlite").is_file());
    assert!(target.join("sites/main/files/index.php").is_file());
    // Çok küçük kota: açık hata, kalıntı yok. (alt sınır 16 MiB; 20 MiB rastgele-benzeri veri)
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let big: Vec<u8> = (0..20_000_000u32)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect();
    fs::write(f.main_root.join("buyuk.bin"), big).unwrap();
    cli(
        &f.cfg,
        D,
        &[
            "set",
            "1",
            "03:00",
            "3",
            &f.dest.to_string_lossy(),
            &f.sites.to_string_lossy(),
            &f.data.to_string_lossy(),
            &f.main_db.to_string_lossy(),
            "16",
        ],
    )
    .unwrap();
    let before = list_names(&f.dest).len();
    let err = cli(&f.cfg, D + 500, &["run", "0"]).unwrap_err().to_string();
    assert!(err.contains("size limit"), "{err}");
    assert_eq!(list_names(&f.dest).len(), before);
    assert!(fs::read_dir(&f.dest).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains("partial")));
    let _ = fs::remove_dir_all(&f.base);
}
