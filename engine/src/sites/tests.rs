use super::*;

fn site(id: &str, host: Option<&str>, port: u16) -> Site {
    Site {
        id: id.into(),
        name: format!("Site {id}"),
        root: PathBuf::from(format!("/sites/{id}")),
        host: host.map(Into::into),
        port,
        enabled: true,
    }
}

fn config(sites: Vec<Site>, default: Option<&str>) -> SiteConfig {
    SiteConfig {
        sites,
        default: default.map(Into::into),
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rws-sites-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn id_and_host_rules() {
    assert!(valid_id("main") && valid_id("okul-2") && valid_id("a"));
    for bad in ["", "-a", "a-", "A", "a_b", "a b", &"x".repeat(33)] {
        assert!(!valid_id(bad), "{bad}");
    }
    assert!(valid_host("ufukvatan.com.tr") && valid_host("localhost"));
    for bad in [
        "", "a..b", "-a.com", "a.com-", "A.com", "*.com", "a.com:80", "a b",
    ] {
        assert!(!valid_host(bad), "{bad}");
    }
}

#[test]
fn host_header_is_normalized() {
    assert_eq!(
        normalize_host_header("UfukVatan.com.tr:8080").as_deref(),
        Some("ufukvatan.com.tr")
    );
    assert_eq!(
        normalize_host_header("example.com.").as_deref(),
        Some("example.com")
    );
    assert_eq!(normalize_host_header("[::1]:8080"), None);
    assert_eq!(normalize_host_header("a.com:x"), None);
    assert_eq!(normalize_host_header(""), None);
}

#[test]
fn migration_keeps_one_site_as_default() {
    let c = SiteConfig::migrate_single(PathBuf::from("/site"), 8080).unwrap();
    assert_eq!(c.sites.len(), 1);
    assert_eq!(c.sites[0].id, MAIN_ID);
    assert_eq!(c.default.as_deref(), Some(MAIN_ID));
}

#[test]
fn validation_rejects_conflicts() {
    let dup_id = config(vec![site("a", None, 1), site("a", None, 2)], None);
    assert!(dup_id.validate().is_err());
    // Port başına bir site: aynı port farklı Host adıyla bile iki siteye verilemez.
    let dup_port = config(
        vec![site("a", Some("x.com"), 80), site("b", Some("y.com"), 80)],
        None,
    );
    assert!(dup_port.validate().is_err());
    let two_hostless = config(vec![site("a", None, 80), site("b", None, 80)], None);
    assert!(two_hostless.validate().is_err());
    let zero_port = config(vec![site("a", None, 0)], None);
    assert!(zero_port.validate().is_err());
    let mut same_root = config(vec![site("a", None, 1), site("b", None, 2)], None);
    same_root.sites[1].root = same_root.sites[0].root.clone();
    assert!(same_root.validate().is_err());
    let bad_default = config(vec![site("a", None, 1)], Some("zz"));
    assert!(bad_default.validate().is_err());
    let mut bad_name = config(vec![site("a", None, 1)], None);
    bad_name.sites[0].name = "a\tb".into();
    assert!(bad_name.validate().is_err());
    let many: Vec<Site> = (0..=MAX_SITES)
        .map(|i| site(&format!("s{i}"), None, 1000 + i as u16))
        .collect();
    assert!(config(many, None).validate().is_err());
    // Aynı host farklı portta serbest.
    let ok = config(
        vec![site("a", Some("x.com"), 80), site("b", Some("x.com"), 81)],
        None,
    );
    ok.validate().unwrap();
}

#[test]
fn text_roundtrip_and_strict_parse() {
    let mut c = config(
        vec![site("a", Some("a.example"), 8080), site("b", None, 9000)],
        Some("b"),
    );
    c.sites[1].enabled = false;
    c.sites[0].root = PathBuf::from("/sites/Ünlü site");
    let parsed = SiteConfig::parse(&c.to_text()).unwrap();
    assert_eq!(parsed, c);
    assert!(SiteConfig::parse("").is_err());
    assert!(SiteConfig::parse("other\t1\n").is_err());
    assert!(SiteConfig::parse("rws-sites\t2\n").is_err());
    assert!(SiteConfig::parse("rws-sites\t1\nsite\ta\n").is_err());
    assert!(SiteConfig::parse("rws-sites\t1\nsite\ta\tA\t/r\t\t80\t2\n").is_err());
    assert!(SiteConfig::parse("rws-sites\t1\ndefault\tx\n").is_err());
}

#[test]
fn save_is_atomic_keeps_backup_and_recovers_from_corruption() {
    let dir = temp_dir("save");
    assert!(SiteConfig::load(&dir).unwrap().is_none());
    let v1 = config(vec![site("a", None, 8080)], Some("a"));
    v1.save(&dir).unwrap();
    assert_eq!(SiteConfig::load(&dir).unwrap().unwrap(), v1);
    let v2 = config(
        vec![site("a", None, 8080), site("b", Some("b.example"), 9000)],
        Some("a"),
    );
    v2.save(&dir).unwrap();
    assert_eq!(SiteConfig::load(&dir).unwrap().unwrap(), v2);
    assert!(!dir.join(format!("{FILE_NAME}.tmp")).exists());
    // Ana dosya bozulursa bir önceki sürüm (.bak) okunur.
    fs::write(dir.join(FILE_NAME), "bozuk\n").unwrap();
    assert_eq!(SiteConfig::load(&dir).unwrap().unwrap(), v1);
    // Geçersiz yapılandırma diske hiç yazılmaz.
    let bad = config(vec![site("a", None, 0)], None);
    assert!(bad.save(&dir).is_err());
    // İkisi de bozuksa hata görünür (sessizce boş yapılandırma verilmez).
    fs::write(dir.join(format!("{FILE_NAME}.bak")), "bozuk\n").unwrap();
    assert!(SiteConfig::load(&dir).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn host_allowed_rules() {
    assert!(host_allowed("a.example", Some("a.example")));
    assert!(host_allowed("a.example", Some("A.EXAMPLE:8080")));
    assert!(host_allowed("a.example", Some("a.example.")));
    assert!(host_allowed("a.example", Some("192.168.1.5:8080")));
    assert!(host_allowed("a.example", Some("localhost")));
    assert!(host_allowed("a.example", Some("[::1]:8080")));
    assert!(!host_allowed("a.example", None));
    assert!(!host_allowed("a.example", Some("")));
    assert!(!host_allowed("a.example", Some("b.example")));
    assert!(!host_allowed("a.example", Some("a.example.evil.com")));
    assert!(!host_allowed("a.example", Some("[bad")));
}

fn cli(dir: &Path, args: &[&str]) -> io::Result<String> {
    let mut all = vec![dir.to_string_lossy().into_owned()];
    all.extend(args.iter().map(|a| a.to_string()));
    let mut out = Vec::new();
    cli::run(&all, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn cli_full_lifecycle_keeps_main_and_isolates_new_site() {
    let base = temp_dir("cli");
    let cfg = base.join("cfg");
    let data = base.join("data");
    let main_root = base.join("main-site");
    let second_root = base.join("second-site");
    fs::create_dir_all(&main_root).unwrap();
    fs::create_dir_all(&second_root).unwrap();
    let (main_s, second_s, data_s) = (
        main_root.to_string_lossy().into_owned(),
        second_root.to_string_lossy().into_owned(),
        data.to_string_lossy().into_owned(),
    );
    // init eski tek siteyi main yapar ve ikinci çağrıda aynen döner (idempotent).
    let first = cli(&cfg, &["init", &main_s, "8080"]).unwrap();
    assert_eq!(first, format!("site\tmain\tSite\t{main_s}\t\t8080\t1\t1\n"));
    assert_eq!(cli(&cfg, &["init", "/baska", "9999"]).unwrap(), first);
    // ikinci site
    let added = cli(
        &cfg,
        &[
            "add",
            "okul2",
            "İkinci",
            &second_s,
            "okul2.example",
            "8081",
            &data_s,
        ],
    )
    .unwrap();
    assert!(added.contains("site\tokul2\tİkinci\t"));
    // çakışmalar reddedilir ve dosya değişmez
    assert!(cli(
        &cfg,
        &["add", "okul2", "x", &second_s, "-", "8082", &data_s]
    )
    .is_err());
    assert!(
        cli(&cfg, &["add", "z", "x", &second_s, "-", "8081", &data_s]).is_err(),
        "port"
    );
    assert!(
        cli(&cfg, &["add", "z", "x", &main_s, "-", "8082", &data_s]).is_err(),
        "folder"
    );
    assert!(cli(
        &cfg,
        &["add", "z", "x", "/yok/klasor", "-", "8082", &data_s]
    )
    .is_err());
    assert!(cli(
        &cfg,
        &["add", "z", "x", &second_s, "BAD.host", "8082", &data_s]
    )
    .is_err());
    assert!(cli(&cfg, &["add", "main", "x", &second_s, "-", "8082", &data_s]).is_err());
    assert_eq!(cli(&cfg, &["list"]).unwrap(), added);
    // site verisi veri klasöründe, site klasörünün dışında
    let paths = cli(&cfg, &["paths", &data_s, "okul2"]).unwrap();
    assert_eq!(paths.lines().count(), 3);
    for line in paths.lines() {
        let path = PathBuf::from(line.split('\t').nth(1).unwrap());
        assert!(path.is_dir() && path.starts_with(&data));
        assert!(!path.starts_with(&second_root) && !path.starts_with(&main_root));
    }
    assert!(cli(&cfg, &["paths", &data_s, "main"]).is_err());
    // enable/disable/edit
    let off = cli(&cfg, &["disable", "okul2"]).unwrap();
    assert!(off.contains("\t8081\t0\t0"));
    assert!(cli(&cfg, &["enable", "okul2"])
        .unwrap()
        .contains("\t8081\t1\t0"));
    assert!(
        cli(&cfg, &["edit", "okul2", "Yeni", &second_s, "-", "8080"]).is_err(),
        "port"
    );
    assert!(
        cli(&cfg, &["edit", "okul2", "Yeni", &second_s, "-", "8082"])
            .unwrap()
            .contains("site\tokul2\tYeni\t")
    );
    // main silinemez; okul2 silinince verisi gider, site klasörü ve main kalır
    assert!(cli(&cfg, &["remove", "main", &data_s]).is_err());
    fs::write(second_root.join("index.php"), "x").unwrap();
    let left = cli(&cfg, &["remove", "okul2", &data_s]).unwrap();
    assert_eq!(left, first);
    assert!(!data.join("sites/okul2").exists());
    assert!(
        second_root.join("index.php").exists(),
        "site folder untouched"
    );
    // port denetimi
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = held.local_addr().unwrap().port().to_string();
    assert_eq!(cli(&cfg, &["port", &busy_port]).unwrap(), "busy\n");
    drop(held);
    assert_eq!(cli(&cfg, &["port", &busy_port]).unwrap(), "free\n");
    assert!(cli(&cfg, &["port", "0"]).is_err());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn migration_keeps_existing_site_data_byte_for_byte() {
    // main'in klasörü ve içeriği hiçbir komutla değişmez (veri taşınmaz).
    let base = temp_dir("migrate");
    let root = base.join("www");
    fs::create_dir_all(root.join("data")).unwrap();
    fs::write(root.join("data/notlar.json"), "{\"sentetik\":true}").unwrap();
    let before = fs::read(root.join("data/notlar.json")).unwrap();
    let cfg = base.join("cfg");
    let root_s = root.to_string_lossy().into_owned();
    cli(&cfg, &["init", &root_s, "8080"]).unwrap();
    cli(&cfg, &["disable", "main"]).unwrap();
    cli(&cfg, &["enable", "main"]).unwrap();
    assert_eq!(fs::read(root.join("data/notlar.json")).unwrap(), before);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    let _ = fs::remove_dir_all(&base);
}
