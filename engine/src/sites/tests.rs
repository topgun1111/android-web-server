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
    assert_eq!(
        c.resolve(Some("anything.example"), 8080),
        Resolved::Site(&c.sites[0])
    );
}

#[test]
fn validation_rejects_conflicts() {
    let dup_id = config(vec![site("a", None, 1), site("a", None, 2)], None);
    assert!(dup_id.validate().is_err());
    let dup_host = config(
        vec![site("a", Some("x.com"), 80), site("b", Some("x.com"), 80)],
        None,
    );
    assert!(dup_host.validate().is_err());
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
fn resolve_isolates_sites_and_rejects_unknown_host() {
    let c = config(
        vec![
            site("a", Some("a.example"), 8080),
            site("b", Some("b.example"), 8080),
            site("c", None, 9000),
        ],
        None,
    );
    c.validate().unwrap();
    assert_eq!(
        c.resolve(Some("a.example"), 8080),
        Resolved::Site(&c.sites[0])
    );
    assert_eq!(
        c.resolve(Some("b.example"), 8080),
        Resolved::Site(&c.sites[1])
    );
    // Host/port uyuşmazlığı reddedilir; açık varsayılan yok.
    assert_eq!(c.resolve(Some("evil.example"), 8080), Resolved::Unknown);
    assert_eq!(c.resolve(None, 8080), Resolved::Unknown);
    assert_eq!(
        c.resolve(Some("a.example"), 9000),
        Resolved::Site(&c.sites[2])
    );
    assert_eq!(c.resolve(Some("a.example"), 7777), Resolved::Unknown);
}

#[test]
fn default_applies_only_on_its_own_port_and_disabled_is_reported() {
    let mut c = config(
        vec![
            site("a", Some("a.example"), 8080),
            site("b", Some("b.example"), 9000),
        ],
        Some("a"),
    );
    assert_eq!(
        c.resolve(Some("other.example"), 8080),
        Resolved::Site(&c.sites[0])
    );
    assert_eq!(c.resolve(Some("other.example"), 9000), Resolved::Unknown);
    c.sites[0].enabled = false;
    assert_eq!(
        c.resolve(Some("a.example"), 8080),
        Resolved::Disabled(&c.sites[0])
    );
    assert_eq!(c.listen_ports(), vec![9000]);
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
