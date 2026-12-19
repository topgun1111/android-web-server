use super::*;

#[test]
fn counters_classes_and_percentiles() {
    let t = Telemetry::new();
    assert_eq!(
        t.snapshot().p95_ms,
        None,
        "boş pencere 'veri yok' olmalı, 0 değil"
    );
    for (kind, status, ms, complete) in [
        (Kind::Static, 200, 1, true),
        (Kind::Php, 200, 8, true),
        (Kind::Portal, 302, 3, true),
        (Kind::Other, 404, 1, true),
        (Kind::Php, 500, 1500, true),
        (Kind::Php, 200, 40, false),
    ] {
        let guard = t.begin();
        t.finish(kind, status, 100, ms, complete);
        drop(guard);
    }
    let s = t.snapshot();
    assert_eq!(
        (s.requests_started, s.requests_finished, s.active_requests),
        (6, 6, 0)
    );
    assert_eq!(
        (s.status_2xx, s.status_3xx, s.status_4xx, s.status_5xx),
        (3, 1, 1, 1)
    );
    assert_eq!(
        (s.kind_static, s.kind_php, s.kind_portal, s.kind_other),
        (1, 3, 1, 1)
    );
    assert_eq!((s.aborted, s.slow, s.body_bytes_handed), (1, 1, 600));
    assert_eq!(s.window_requests, 6);
    assert_eq!(s.p50_ms, Some(5));
    assert_eq!(s.p95_ms, Some(2000));
    assert!(s.to_json().starts_with("{\"schema\":1,"));
}

#[test]
fn active_never_underflows_even_when_requests_are_dropped_early() {
    let t = Telemetry::new();
    let guards: Vec<_> = (0..100).map(|_| t.begin()).collect();
    assert_eq!(t.snapshot().active_requests, 100);
    drop(guards);
    assert_eq!(t.snapshot().active_requests, 0);
}

#[test]
fn ten_thousand_synthetic_requests_stay_bounded() {
    let t = Telemetry::new();
    let threads: Vec<_> = (0..4)
        .map(|n| {
            let t = t.clone();
            std::thread::spawn(move || {
                for i in 0..2500u64 {
                    let guard = t.begin();
                    t.finish(
                        Kind::Php,
                        if i % 50 == 0 { 500 } else { 200 },
                        10,
                        (i + n) % 30,
                        true,
                    );
                    drop(guard);
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|h| h.join().unwrap());
    let s = t.snapshot();
    assert_eq!(s.requests_finished, 10_000);
    assert_eq!(s.active_requests, 0);
    assert_eq!(s.status_2xx + s.status_5xx, 10_000);
    assert_eq!(s.status_5xx, 200);
    assert_eq!(s.window_requests + s.dropped_samples, 10_000);
    assert_eq!(
        std::mem::size_of::<[Slice; SLICES]>(),
        SLICES * std::mem::size_of::<Slice>()
    );
}

#[test]
fn json_has_no_request_content_fields() {
    let json = Telemetry::new().snapshot().to_json();
    for forbidden in ["path", "query", "cookie", "ip", "agent", "referer", "name"] {
        assert!(!json.contains(&format!("\"{forbidden}")), "{forbidden}");
    }
    assert!(json.contains("\"p95_ms\":null"));
}

#[test]
fn publisher_writes_atomic_file_and_marks_stop() {
    let dir = std::env::temp_dir().join(format!("aws-pub-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = Telemetry::new();
    let guard = t.begin();
    t.finish(Kind::Php, 200, 5, 3, true);
    drop(guard);
    let publisher = publish::Publisher::spawn(
        t.clone(),
        &dir,
        1234,
        None,
        std::time::Duration::from_millis(200),
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let live = std::fs::read_to_string(dir.join(publish::FILE_NAME)).unwrap();
    assert!(live.contains("\"running\":true") && live.contains("\"generation\":1234"));
    assert!(live.contains("\"requests_finished\":1") && live.contains("\"logs\":null"));
    assert!(!dir.join("telemetry.json.tmp").exists());
    drop(publisher);
    let last = std::fs::read_to_string(dir.join(publish::FILE_NAME)).unwrap();
    assert!(last.contains("\"running\":false"), "{last}");
    for forbidden in ["\"path", "\"query", "\"cookie", "\"ip\""] {
        assert!(!last.contains(forbidden));
    }
    let _ = std::fs::remove_dir_all(dir);
}
