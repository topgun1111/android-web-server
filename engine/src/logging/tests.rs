use super::*;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aws-log-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn record(id: &str, status: u16, ms: u64) -> AccessRecord<'_> {
    AccessRecord {
        id,
        method: "GET",
        kind: "php",
        status,
        body_bytes: 10,
        ms,
        complete: true,
    }
}

#[test]
fn iso_time_is_correct() {
    assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso_utc(1_782_000_000), "2026-06-21T00:00:00Z");
    assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
}

#[test]
fn access_lines_have_only_safe_fields() {
    let dir = temp("fields");
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    // Kimlik alanına sekme/satır sonu ve gizli görünen metin sokulmaya çalışılır.
    sink.access(&record("ab12\tpassword=hunter2\n", 200, 7));
    sink.access(&AccessRecord {
        complete: false,
        ..record("x", 502, 1500)
    });
    sink.flush();
    let lines = tail(&dir, Category::Access, 0, 10, &Filter::default()).unwrap();
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert_eq!(line.split('\t').count(), 8, "{line}");
    }
    assert!(lines[0].split('\t').nth(1).unwrap().len() <= 40);
    assert!(lines[1].ends_with("\taborted"));
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn log_dir_inside_docroot_is_refused() {
    let root = temp("docroot");
    fs::create_dir_all(&root).unwrap();
    let error =
        LogSink::open(LogConfig::new(root.join("logs")), Some(&root)).expect_err("must refuse");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    let outside = temp("docroot-outside");
    assert!(LogSink::open(LogConfig::new(&outside), Some(&root)).is_ok());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(outside);
}

#[test]
fn rotates_by_size_and_enforces_quota() {
    let dir = temp("rotate");
    let mut config = LogConfig::new(&dir);
    config.max_file_bytes = 400;
    config.quota_bytes = 1500;
    let sink = LogSink::open(config, None).unwrap();
    for i in 0..300 {
        sink.access(&record(&format!("r{i}"), 200, 1));
        if i % 20 == 0 {
            sink.flush(); // kuyruğun dolup satır atılmasını önle
        }
    }
    sink.flush();
    let total: u64 = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.metadata().unwrap().len())
        .sum();
    assert!(total <= 1500 + 400, "kota aşıldı: {total}");
    let names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().any(|n| n == "access.log"));
    assert!(names.iter().any(|n| is_rotated_name(n)), "{names:?}");
    // En yeni satır korunur, sıra eski → yeni.
    let lines = tail(&dir, Category::Access, 0, 5, &Filter::default()).unwrap();
    assert!(lines.last().unwrap().contains("\tr299\t"));
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn old_rotated_files_are_removed_by_retention() {
    let dir = temp("retention");
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join("access.1-1.log");
    fs::write(&old, "eski\n").unwrap();
    let file = File::options().write(true).open(&old).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(30 * 24 * 3600))
        .unwrap();
    drop(file);
    let mut config = LogConfig::new(&dir);
    config.retention = Duration::from_secs(7 * 24 * 3600);
    let sink = LogSink::open(config, None).unwrap(); // açılışta temizler
    assert!(!old.exists());
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn restart_keeps_logs_and_filters_work() {
    let dir = temp("restart");
    {
        let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
        sink.access(&record("a", 200, 1));
        sink.access(&record("b", 404, 2));
        sink.access(&record("c", 500, 3));
        sink.service("info", "STARTING");
    }
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    sink.access(&record("d", 503, 4));
    sink.flush();
    let all = tail(&dir, Category::Access, 0, 100, &Filter::default()).unwrap();
    assert_eq!(all.len(), 4, "yeniden başlatma logları korur");
    let errors = tail(
        &dir,
        Category::Access,
        0,
        100,
        &Filter {
            min_status: 500,
            ..Filter::default()
        },
    )
    .unwrap();
    assert_eq!(errors.len(), 2);
    let page = tail(&dir, Category::Access, 1, 2, &Filter::default()).unwrap();
    assert!(page[1].contains("\tc\t"), "sayfalama en yeniyi atlar");
    let service = tail(&dir, Category::Service, 0, 10, &Filter::default()).unwrap();
    assert!(service[0].ends_with("STARTING"));
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn redaction_masks_fake_secrets() {
    let cases = [
        ("GET /a/b?token=abc123&x=1 HTTP", "abc123"),
        ("password=hunter2 failed", "hunter2"),
        ("Authorization: Bearer eyJhbGciOi.signature", "eyJhbGciOi"),
        ("Cookie: PHPSESSID=deadbeef; theme=dark", "deadbeef"),
        ("Set-Cookie: sid=zzz999; Path=/", "zzz999"),
        ("{\"api_key\":\"sk-live-123\",\"ok\":1}", "sk-live-123"),
        ("PHPSESSID=abcdef0123", "abcdef0123"),
    ];
    for (input, secret) in cases {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
        assert!(out.contains("[redacted]"), "{input} -> {out}");
    }
    assert_eq!(
        redact("AWS_STATE=READY php restarted"),
        "AWS_STATE=READY php restarted"
    );
    assert_eq!(
        redact("monkey=banana"),
        "monkey=banana",
        "sözcük ortası eşleşmez"
    );
}

#[test]
fn export_is_redacted_even_if_file_has_secrets() {
    let dir = temp("export");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("service.log"),
        "2026-12-19T10:00:00Z\twarn\tretry /x?session=SECRET1 password=SECRET2\n",
    )
    .unwrap();
    let mut out = Vec::new();
    let n = export_redacted(&dir, Category::Service, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(n, 1);
    assert!(!text.contains("SECRET"), "{text}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn service_messages_are_cleaned_and_redacted() {
    let dir = temp("service");
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    sink.service("info", "line1\nline2 token=SECRETX\u{7}");
    sink.flush();
    let lines = tail(&dir, Category::Service, 0, 5, &Filter::default()).unwrap();
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].contains("SECRETX"));
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn clear_request_is_applied_by_the_writer() {
    let dir = temp("clear");
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    sink.access(&record("a", 200, 1));
    sink.flush();
    assert_eq!(
        tail(&dir, Category::Access, 0, 5, &Filter::default())
            .unwrap()
            .len(),
        1
    );
    request_clear(&dir).unwrap();
    sink.access(&record("b", 200, 1)); // yazıcıyı uyandırır
    sink.flush();
    assert!(!dir.join(CLEAR_REQUEST).exists());
    let left = tail(&dir, Category::Access, 0, 5, &Filter::default()).unwrap();
    assert!(left.is_empty(), "{left:?}");
    // Sonrasında yazmaya devam eder.
    sink.access(&record("c", 200, 1));
    sink.flush();
    assert_eq!(
        tail(&dir, Category::Access, 0, 5, &Filter::default())
            .unwrap()
            .len(),
        1
    );
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn write_failure_degrades_without_panicking() {
    let dir = temp("fail");
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    fs::remove_dir_all(&dir).unwrap(); // klasör kayboldu (disk/izin sorunu benzetimi)
    sink.access(&record("a", 200, 1));
    sink.flush();
    let stats = sink.stats();
    assert!(stats.degraded && stats.write_errors >= 1, "{stats:?}");
    fs::create_dir_all(&dir).unwrap();
    sink.access(&record("b", 200, 1));
    sink.flush();
    assert!(!sink.stats().degraded, "klasör dönünce kendini toparlar");
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn full_queue_drops_lines_instead_of_blocking() {
    let dir = temp("queue");
    let sink = LogSink::open(LogConfig::new(&dir), None).unwrap();
    let started = std::time::Instant::now();
    for i in 0..50_000 {
        sink.access(&record(&format!("{i}"), 200, 1));
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "istek yolu bloklanmamalı"
    );
    sink.flush();
    let written = tail(&dir, Category::Access, 0, usize::MAX, &Filter::default())
        .unwrap()
        .len() as u64;
    assert_eq!(written + sink.stats().dropped, 50_000);
    drop(sink);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cli_tail_export_and_clear_without_a_running_server() {
    use super::cli;
    let state = temp("cli");
    let logs = state.join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("access.log"),
        "t\ta\tGET\tphp\t200\t1\t1\tok\nt\tb\tGET\tphp\t500\t1\t1\tok\n",
    )
    .unwrap();
    fs::write(logs.join("service.log"), "t\twarn\tx password=SECRETZ\n").unwrap();
    let dir = state.to_string_lossy().into_owned();
    let run = |args: &[&str]| {
        let mut full = vec![dir.clone()];
        full.extend(args.iter().map(|s| (*s).to_owned()));
        let mut out = Vec::new();
        cli::run(&full, &mut out).map(|()| String::from_utf8(out).unwrap())
    };
    assert_eq!(
        run(&["tail", "access", "--min-status", "500"])
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        run(&["tail", "access", "--limit", "1"])
            .unwrap()
            .lines()
            .count(),
        1
    );
    let exported = run(&["export", "both"]).unwrap();
    assert!(
        !exported.contains("SECRETZ") && exported.lines().count() == 3,
        "{exported}"
    );
    assert!(run(&["tail", "nonsense"]).is_err());
    assert!(run(&["tail", "access", "--bad", "1"]).is_err());
    // Henüz log klasörü olmayan durum hata değil.
    let empty = state.join("none");
    let mut out = Vec::new();
    cli::run(
        &[
            empty.to_string_lossy().into_owned(),
            "tail".into(),
            "access".into(),
        ],
        &mut out,
    )
    .unwrap();
    assert!(out.is_empty());
    // Sunucu yokken clear doğrudan siler (işaret dosyası tüketilmez → 8 sn bekleme sonrası).
    let started = std::time::Instant::now();
    run(&["clear"]).unwrap();
    assert!(started.elapsed() < Duration::from_secs(12));
    assert!(run(&["tail", "access"]).unwrap().is_empty());
    assert!(!logs.join(CLEAR_REQUEST).exists());
    let _ = fs::remove_dir_all(state);
}
