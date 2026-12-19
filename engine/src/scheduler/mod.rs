//! P7.1: zamanlama kuralları (saf mantık, saat dışarıdan verilir; test edilebilir).
//!
//! * Günlük, yerel saatle `HH:MM` slotu. Platform her çağrıda güncel UTC farkını (dakika) verir,
//!   böylece yaz/kış saati geçişi doğal olarak izlenir.
//! * Kaçırılan çalışma (telefon kapalıydı): kaç slot kaçmış olursa olsun BİR kez telafi edilir.
//! * Hata: 5 dk, 15 dk, 1 sa, sonra 6 sa aralıkla yeniden dener; başarıyla sıfırlanır.
//! * Açma anında `baseline` kaydedilir; açtığınız an geçmiş bir slot için hemen çalışmaz.
//! * Çift çalışmayı önleyen kilit `backup` modülündedir. Android'de tam saat veya uygulama
//!   kapatıldıktan sonra çalışma sözü verilmez: yalnızca uygulama açıkken tetiklenir.

pub const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// Yerel saatle günün dakikası (0..1440).
    pub minute_of_day: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobState {
    pub baseline_utc: i64,
    pub last_success_utc: Option<i64>,
    pub last_attempt_utc: Option<i64>,
    pub failures: u32,
}

/// `now`'dan önceki (dahil) en son slotun UTC zamanı.
pub fn last_slot_utc(now_utc: i64, offset_min: i32, minute_of_day: u16) -> i64 {
    let offset = i64::from(offset_min) * 60;
    let day = (now_utc + offset).div_euclid(DAY);
    let candidate = day * DAY + i64::from(minute_of_day) * 60 - offset;
    if candidate > now_utc {
        candidate - DAY
    } else {
        candidate
    }
}

pub fn backoff_secs(failures: u32) -> i64 {
    match failures {
        0 => 0,
        1 => 300,
        2 => 900,
        3 => 3_600,
        _ => 21_600,
    }
}

fn pending_slot(schedule: Schedule, state: &JobState, now: i64, offset_min: i32) -> bool {
    let slot = last_slot_utc(now, offset_min, schedule.minute_of_day);
    let reference = state.last_success_utc.unwrap_or(0).max(state.baseline_utc);
    slot > reference
}

pub fn is_due(schedule: Schedule, state: &JobState, now: i64, offset_min: i32) -> bool {
    if !pending_slot(schedule, state, now, offset_min) {
        return false;
    }
    match (state.failures, state.last_attempt_utc) {
        (0, _) | (_, None) => true,
        (failures, Some(attempt)) => now >= attempt + backoff_secs(failures),
    }
}

/// Bir sonraki çalışma zamanı (UTC). Zamanı gelmişse `now`.
pub fn next_run_utc(schedule: Schedule, state: &JobState, now: i64, offset_min: i32) -> i64 {
    if is_due(schedule, state, now, offset_min) {
        return now;
    }
    if pending_slot(schedule, state, now, offset_min) {
        if let Some(attempt) = state.last_attempt_utc {
            return attempt + backoff_secs(state.failures);
        }
    }
    last_slot_utc(now, offset_min, schedule.minute_of_day) + DAY
}

/// Unix saniyesi → (yıl, ay, gün, saat, dakika, saniye); verilen farkla yerel saat.
pub fn civil(unix: i64, offset_min: i32) -> (i64, u32, u32, u32, u32, u32) {
    let local = unix + i64::from(offset_min) * 60;
    let days = local.div_euclid(DAY);
    let secs = local.rem_euclid(DAY);
    // Howard Hinnant, civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        month,
        day,
        (secs / 3_600) as u32,
        (secs % 3_600 / 60) as u32,
        (secs % 60) as u32,
    )
}

pub fn parse_hhmm(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-19 00:00:00 UTC
    const D: i64 = 1_797_638_400;

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0, 0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(D + 3 * 3600 + 5 * 60 + 7, 0), (2026, 12, 19, 3, 5, 7));
        assert_eq!(civil(D + 23 * 3600, 180), (2026, 12, 20, 2, 0, 0));
        assert_eq!(civil(951_782_400, 0), (2000, 2, 29, 0, 0, 0)); // artık gün
        assert_eq!(civil(-1, 0), (1969, 12, 31, 23, 59, 59));
    }

    #[test]
    fn hhmm_parsing() {
        assert_eq!(parse_hhmm("03:00"), Some(180));
        assert_eq!(parse_hhmm("23:59"), Some(1439));
        for bad in ["3:00", "24:00", "03:60", "0300", "", "03:0x"] {
            assert_eq!(parse_hhmm(bad), None, "{bad}");
        }
    }

    #[test]
    fn slots_follow_local_time_and_offset() {
        let s = Schedule { minute_of_day: 180 }; // 03:00 yerel
                                                 // UTC+3: 03:00 yerel = 00:00 UTC.
        assert_eq!(last_slot_utc(D + 3600, 180, 180), D);
        assert_eq!(last_slot_utc(D - 3600, 180, 180), D - DAY);
        // Tam slot anı dahildir.
        assert_eq!(last_slot_utc(D, 180, 180), D);
        // Offset değişince (yaz/kış saati) slot kayar: UTC+2'de 03:00 = 01:00 UTC.
        assert_eq!(last_slot_utc(D + 2 * 3600, 120, 180), D + 3600);
        let _ = s;
    }

    #[test]
    fn due_only_once_per_slot_and_catches_up_once() {
        let s = Schedule { minute_of_day: 180 };
        let off = 180;
        let enabled_at = D - 10 * 3600;
        let mut st = JobState {
            baseline_utc: enabled_at,
            ..Default::default()
        };
        assert!(
            !is_due(s, &st, enabled_at, off),
            "açıldığı anda geçmiş slot için çalışmaz"
        );
        assert!(!is_due(s, &st, D - 1, off));
        assert!(is_due(s, &st, D, off));
        assert_eq!(next_run_utc(s, &st, D - 100, off), D);
        st.last_success_utc = Some(D + 60);
        assert!(!is_due(s, &st, D + 120, off));
        assert!(!is_due(s, &st, D + DAY - 1, off));
        assert!(is_due(s, &st, D + DAY, off));
        // 5 gün kapalı kaldı: tek telafi, sonra yine sakin.
        let now = D + 5 * DAY + 3600;
        assert!(is_due(s, &st, now, off));
        st.last_success_utc = Some(now);
        assert!(!is_due(s, &st, now + 60, off));
        assert_eq!(next_run_utc(s, &st, now + 60, off), D + 6 * DAY);
    }

    #[test]
    fn failures_back_off_and_reset() {
        let s = Schedule { minute_of_day: 180 };
        let mut st = JobState {
            baseline_utc: D - DAY,
            ..Default::default()
        };
        let t = D + 10;
        assert!(is_due(s, &st, t, 180));
        st.failures = 1;
        st.last_attempt_utc = Some(t);
        assert!(!is_due(s, &st, t + 299, 180));
        assert!(is_due(s, &st, t + 300, 180));
        assert_eq!(next_run_utc(s, &st, t + 10, 180), t + 300);
        st.failures = 2;
        assert!(!is_due(s, &st, t + 899, 180));
        assert!(is_due(s, &st, t + 900, 180));
        st.failures = 9;
        assert_eq!(backoff_secs(st.failures), 21_600);
        assert!(!is_due(s, &st, t + 21_599, 180));
        assert!(is_due(s, &st, t + 21_600, 180));
        // Başarıdan sonra beklemez, yeni slotu bekler.
        st = JobState {
            baseline_utc: D - DAY,
            last_success_utc: Some(t + 21_600),
            last_attempt_utc: None,
            failures: 0,
        };
        assert!(!is_due(s, &st, t + 21_700, 180));
    }
}
