use super::*;
use std::process::Command;

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rws-db-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Başlığı geçerli, sayaçlı sahte SQLite dosyası (100 bayt başlık + gövde).
fn fake_db(path: &Path, counter: u32, body: &[u8]) {
    let mut bytes = vec![0u8; 100];
    bytes[..16].copy_from_slice(MAGIC);
    bytes[24..28].copy_from_slice(&counter.to_be_bytes());
    bytes.extend_from_slice(body);
    fs::write(path, bytes).unwrap();
}

#[test]
fn names_are_validated() {
    assert!(valid_name("okul.sqlite"));
    assert!(valid_name("a-b_c.db"));
    for bad in [
        "",
        ".hidden.db",
        "a/b.db",
        "a\\b.db",
        "x.php",
        "x",
        "a b.db",
        "ş.db",
        "../x.db",
    ] {
        assert!(!valid_name(bad), "{bad}");
    }
    assert!(!valid_name(&format!("{}.db", "a".repeat(70))));
}

#[test]
fn prepare_rejects_folder_inside_or_around_site() {
    let t = Temp::new("prep");
    let site = t.join("site");
    fs::create_dir_all(site.join("data")).unwrap();
    assert!(prepare(&site.join("data"), &site).is_err());
    assert!(prepare(&site, &site).is_err());
    assert!(prepare(&t.0, &site).is_err(), "klasör siteyi içeriyor");
    let ok = prepare(&t.join("databases"), &site).unwrap();
    assert!(ok.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&ok).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[cfg(unix)]
#[test]
fn prepare_rejects_symlink_into_site() {
    let t = Temp::new("link");
    let site = t.join("site");
    fs::create_dir_all(&site).unwrap();
    std::os::unix::fs::symlink(&site, t.join("db")).unwrap();
    assert!(prepare(&t.join("db"), &site).is_err());
}

#[test]
fn inventory_folds_sidecars_and_flags_invalid() {
    let t = Temp::new("inv");
    fake_db(&t.join("a.sqlite"), 1, b"aaaa");
    fs::write(t.join("a.sqlite-wal"), vec![0u8; 50]).unwrap();
    fs::write(t.join("a.sqlite-shm"), b"s").unwrap();
    fs::write(
        t.join("broken.db"),
        b"not sqlite at all, long enough".repeat(10),
    )
    .unwrap();
    fs::write(t.join("empty.db"), b"").unwrap();
    fs::write(t.join("notes.txt"), b"x").unwrap();
    let list = inventory(&t.0).unwrap();
    let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a.sqlite", "broken.db", "empty.db"]);
    assert_eq!(list[0].wal_bytes, 50);
    assert!(list[0].valid && !list[1].valid && list[2].valid);
    let h = health(&t.0).unwrap();
    assert_eq!((h.databases, h.invalid), (3, 1));
}

#[test]
fn backup_and_restore_roundtrip() {
    let t = Temp::new("rt");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    fake_db(&dir.join("a.sqlite"), 7, b"hello");
    let dest = t.join("out/backup1");
    let saved = backup(&dir, &dest).unwrap();
    assert_eq!(saved.len(), 1);
    assert!(dest.join(MANIFEST).is_file());
    assert!(backup(&dir, &dest).is_err(), "var olan hedef ezilmez");
    fake_db(&dir.join("a.sqlite"), 9, b"changed!!");
    let names = restore(&dir, &dest, false).unwrap();
    assert_eq!(names, ["a.sqlite"]);
    assert_eq!(fs::read(dir.join("a.sqlite")).unwrap().len(), 105);
    assert_eq!(
        fs::read(dir.join("a.sqlite.before-restore")).unwrap().len(),
        109
    );
    // Yarım yedek klasörü kalmamalı.
    assert!(fs::read_dir(t.join("out")).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains("part-")));
}

#[test]
fn backup_refuses_hot_journal_and_inside_target() {
    let t = Temp::new("hot");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    fake_db(&dir.join("a.sqlite"), 1, b"x");
    fs::write(dir.join("a.sqlite-journal"), b"pending").unwrap();
    let err = backup(&dir, &t.join("b1")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert!(
        !t.join("b1").exists()
            && !fs::read_dir(&t.0).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("part-"))
    );
    fs::remove_file(dir.join("a.sqlite-journal")).unwrap();
    assert!(
        backup(&dir, &dir.join("inner")).is_err(),
        "yedek veritabanı klasörünün içine yazılamaz"
    );
}

#[test]
fn restore_rejects_damaged_unsafe_and_busy() {
    let t = Temp::new("bad");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    fake_db(&dir.join("a.sqlite"), 1, b"x");
    let b = t.join("b");
    backup(&dir, &b).unwrap();
    // Aktif WAL: sunucu çalışıyor olabilir → force olmadan reddet.
    fs::write(dir.join("a.sqlite-wal"), b"w").unwrap();
    assert_eq!(
        restore(&dir, &b, false).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(restore(&dir, &b, true).is_ok());
    // Bozulmuş yedek.
    fs::write(b.join("a.sqlite"), b"short").unwrap();
    assert!(restore(&dir, &b, true).is_err());
    // Güvensiz ad.
    fs::write(b.join(MANIFEST), "../evil.db\t5\t0\n").unwrap();
    assert!(restore(&dir, &b, true).is_err());
    assert!(restore(&dir, &t.join("nobackup"), true).is_err());
}

#[test]
fn cli_commands_work() {
    let t = Temp::new("cli");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    fake_db(&dir.join("a.sqlite"), 1, b"x");
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut out = Vec::new();
        cli::run(&args, &mut out).map(|_| String::from_utf8(out).unwrap())
    };
    let d = dir.to_str().unwrap();
    assert_eq!(run(&[d, "list"]).unwrap(), "a.sqlite\t101\t0\tok\n");
    assert_eq!(run(&[d, "check"]).unwrap(), "1\t101\t0\n");
    let b = t.join("bk");
    assert_eq!(run(&[d, "backup", b.to_str().unwrap()]).unwrap(), "1\n");
    assert_eq!(run(&[d, "restore", b.to_str().unwrap()]).unwrap(), "1\n");
    assert!(run(&[d, "bogus"]).is_err());
    assert!(run(&[]).is_err());
}

// ---- Gerçek PHP + PDO SQLite ile (php yoksa veya sürücü yoksa atlanır) ----

fn php_has_sqlite() -> bool {
    Command::new("php")
        .args(["-r", "exit(extension_loaded('pdo_sqlite') ? 0 : 1);"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn php(code: &str) -> std::process::Output {
    Command::new("php").args(["-r", code]).output().unwrap()
}

#[test]
fn real_sqlite_crud_backup_restore() {
    if !php_has_sqlite() {
        eprintln!("skip: php pdo_sqlite yok");
        return;
    }
    let t = Temp::new("real");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("okul.sqlite");
    let p = path.to_str().unwrap();
    let out = php(&format!(
        "$d=new PDO('sqlite:{p}');$d->exec('PRAGMA journal_mode=WAL');\
         $d->exec('CREATE TABLE s(id INTEGER PRIMARY KEY, ad TEXT)');\
         $d->exec(\"INSERT INTO s(ad) VALUES('ali'),('veli')\");\
         $d->exec(\"UPDATE s SET ad='ayse' WHERE id=2\");\
         echo $d->query('SELECT group_concat(ad) FROM s')->fetchColumn();"
    ));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ali,ayse");
    assert!(inventory(&dir).unwrap()[0].valid);
    // Yedek (bağlantı kapandı: WAL işlenmiş olabilir ya da -wal yanında kalır).
    let bk = t.join("bk");
    backup(&dir, &bk).unwrap();
    // Veriyi bozup geri yükle.
    let out = php(&format!(
        "$d=new PDO('sqlite:{p}');$d->exec('DELETE FROM s');echo $d->query('SELECT count(*) FROM s')->fetchColumn();"
    ));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0");
    restore(&dir, &bk, true).unwrap();
    let out = php(&format!(
        "$d=new PDO('sqlite:{p}');echo $d->query('SELECT group_concat(ad) FROM s')->fetchColumn(), '|', $d->query('PRAGMA integrity_check')->fetchColumn();"
    ));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ali,ayse|ok");
}

#[test]
fn real_sqlite_concurrent_writers_with_busy_timeout() {
    if !php_has_sqlite() {
        eprintln!("skip: php pdo_sqlite yok");
        return;
    }
    let t = Temp::new("conc");
    let dir = t.join("db");
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join("c.sqlite");
    let p = p.to_str().unwrap().to_string();
    assert!(php(&format!(
        "$d=new PDO('sqlite:{p}');$d->exec('PRAGMA journal_mode=WAL');$d->exec('CREATE TABLE n(w INT, i INT)');"
    ))
    .status
    .success());
    let writer = |w: u32| {
        let p = p.clone();
        std::thread::spawn(move || {
            php(&format!(
                "$d=new PDO('sqlite:{p}');$d->setAttribute(PDO::ATTR_ERRMODE,PDO::ERRMODE_EXCEPTION);\
                 $d->exec('PRAGMA busy_timeout=5000');\
                 for($i=0;$i<100;$i++){{$d->exec(\"INSERT INTO n VALUES({w},$i)\");}}"
            ))
        })
    };
    let handles: Vec<_> = (0..4).map(writer).collect();
    for h in handles {
        let out = h.join().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = php(&format!(
        "$d=new PDO('sqlite:{p}');echo $d->query('SELECT count(*) FROM n')->fetchColumn(),'|',$d->query('PRAGMA integrity_check')->fetchColumn();"
    ));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "400|ok");
}
