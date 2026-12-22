use crate::errors::AppError;
use chrono::{DateTime, Datelike, Duration, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

/// Resolve a local wall-clock minute-of-day on `date` in `tz` to a UTC epoch.
/// Spring-forward gaps shift forward to the first valid instant; fall-back
/// ambiguity picks the earlier instant (same rule as the scheduler).
pub fn resolve_local(tz: Tz, date: chrono::NaiveDate, minute_of_day: u32) -> i64 {
    let base = NaiveDateTime::new(date, NaiveTime::MIN);
    let mut naive = base + Duration::minutes(minute_of_day as i64);
    for _ in 0..(24 * 60 + 5) {
        match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => return dt.timestamp(),
            chrono::LocalResult::Ambiguous(a, b) => return a.min(b).timestamp(),
            chrono::LocalResult::None => naive += Duration::minutes(1),
        }
    }
    // Extremely defensive fallback: treat the shifted-naive as UTC.
    naive.and_utc().timestamp()
}

pub fn weekday_sun0(date: chrono::NaiveDate) -> u8 {
    date.weekday().num_days_from_sunday() as u8
}

pub fn days_match(days: &[u8], weekday: u8) -> bool {
    days.is_empty() || days.contains(&weekday)
}

fn boundaries_for_day(start: u32, end: u32, tz: Tz, date: chrono::NaiveDate) -> (i64, i64) {
    let start_ts = resolve_local(tz, date, start);
    let end_date = if start < end {
        date
    } else {
        date + Duration::days(1)
    };
    let end_ts = resolve_local(tz, end_date, end);
    (start_ts, end_ts)
}

/// Whether `now` falls inside the recurring local-time window. Wrapped windows
/// refer the day mask to the start day.
pub fn in_window(start: u32, end: u32, days: &[u8], tz: Tz, now: i64) -> bool {
    if start == end {
        return false;
    }
    let Some(now_dt) = DateTime::<Utc>::from_timestamp(now, 0) else {
        return false;
    };
    let local_date = now_dt.with_timezone(&tz).date_naive();
    for offset in [-1i64, 0, 1] {
        let d = local_date + Duration::days(offset);
        if !days_match(days, weekday_sun0(d)) {
            continue;
        }
        let (start_ts, end_ts) = boundaries_for_day(start, end, tz, d);
        if start_ts <= now && now < end_ts {
            return true;
        }
    }
    false
}

/// Next instant strictly after `now` at which the window opens or closes.
pub fn next_boundary(start: u32, end: u32, days: &[u8], tz: Tz, now: i64) -> Option<i64> {
    if start == end {
        return None;
    }
    let now_dt = DateTime::<Utc>::from_timestamp(now, 0)?;
    let local_date = now_dt.with_timezone(&tz).date_naive();
    let mut best: Option<i64> = None;
    for offset in -1i64..=8 {
        let d = local_date + Duration::days(offset);
        if !days_match(days, weekday_sun0(d)) {
            continue;
        }
        let (start_ts, end_ts) = boundaries_for_day(start, end, tz, d);
        for ts in [start_ts, end_ts] {
            if ts > now {
                best = Some(best.map_or(ts, |b| b.min(ts)));
            }
        }
    }
    best
}

/// Parses an IANA timezone or returns a 400 AppError.
pub fn parse_valid_tz(timezone: &str) -> Result<Tz, AppError> {
    timezone
        .parse::<Tz>()
        .map_err(|_| AppError::BadRequest(format!("invalid timezone '{timezone}'")))
}

/// Validates minute/day window input and returns normalized `(start, end, days)`.
pub fn validate_window(
    start_minute: i64,
    end_minute: i64,
    days: &[i64],
    timezone: &str,
) -> Result<(u32, u32, Vec<u8>), AppError> {
    if !(0..=1440).contains(&start_minute) {
        return Err(AppError::BadRequest(
            "startMinute must be between 0 and 1440".into(),
        ));
    }
    if !(0..=1440).contains(&end_minute) {
        return Err(AppError::BadRequest(
            "endMinute must be between 0 and 1440".into(),
        ));
    }
    if start_minute == end_minute {
        return Err(AppError::BadRequest(
            "startMinute and endMinute must differ".into(),
        ));
    }
    if days.is_empty() {
        return Err(AppError::BadRequest(
            "days must be a non-empty subset of 0..6".into(),
        ));
    }
    let mut out = Vec::with_capacity(days.len());
    for d in days {
        if !(0..=6).contains(d) {
            return Err(AppError::BadRequest(
                "days must be a non-empty subset of 0..6".into(),
            ));
        }
        if out.contains(&(*d as u8)) {
            return Err(AppError::BadRequest(
                "days must not contain duplicates".into(),
            ));
        }
        out.push(*d as u8);
    }
    out.sort_unstable();
    parse_valid_tz(timezone)?;
    Ok((start_minute as u32, end_minute as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Berlin;

    fn ts(tz: Tz, y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        tz.with_ymd_and_hms(y, m, d, h, min, 0).unwrap().timestamp()
    }

    #[test]
    fn simple_weekday_window() {
        // Monday 2026-12-21 09:00-17:00 UTC.
        let start = ts(chrono_tz::UTC, 2026, 12, 21, 9, 0);
        assert!(in_window(540, 1020, &[1], chrono_tz::UTC, start));
        assert!(!in_window(540, 1020, &[1], chrono_tz::UTC, start - 1));
        assert!(!in_window(
            540,
            1020,
            &[1],
            chrono_tz::UTC,
            ts(chrono_tz::UTC, 2026, 12, 21, 17, 0)
        ));
        assert_eq!(
            next_boundary(540, 1020, &[1], chrono_tz::UTC, start),
            Some(ts(chrono_tz::UTC, 2026, 12, 21, 17, 0))
        );
    }

    #[test]
    fn wrapped_window_uses_start_day_mask() {
        // Monday 22:00 -> Tuesday 02:00 UTC; day mask [1] Monday only.
        let mon_2300 = ts(chrono_tz::UTC, 2026, 12, 21, 23, 0);
        let tue_0100 = ts(chrono_tz::UTC, 2026, 12, 22, 1, 0);
        let tue_0300 = ts(chrono_tz::UTC, 2026, 12, 22, 3, 0);
        assert!(in_window(1320, 120, &[1], chrono_tz::UTC, mon_2300));
        assert!(in_window(1320, 120, &[1], chrono_tz::UTC, tue_0100));
        assert!(!in_window(1320, 120, &[1], chrono_tz::UTC, tue_0300));
        // Tuesday 23:00 is not inside because Tuesday is not in the mask.
        assert!(!in_window(
            1320,
            120,
            &[1],
            chrono_tz::UTC,
            ts(chrono_tz::UTC, 2026, 12, 22, 23, 0)
        ));
        assert_eq!(
            next_boundary(1320, 120, &[1], chrono_tz::UTC, mon_2300),
            Some(ts(chrono_tz::UTC, 2026, 12, 22, 2, 0))
        );
    }

    #[test]
    fn dst_gap_shifts_boundary_forward_and_fall_back_earlier() {
        // Berlin 2026-03-29 02:00 -> 03:00. Window starting 02:30 resolves to 03:00.
        let start = resolve_local(
            Berlin,
            chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap(),
            150,
        );
        let local = DateTime::<Utc>::from_timestamp(start, 0)
            .unwrap()
            .with_timezone(&Berlin);
        assert_eq!(local.time().format("%H:%M").to_string(), "03:00");

        // Fall back 2026-10-25 02:30 happens twice; earlier instant is chosen.
        let start = resolve_local(
            Berlin,
            chrono::NaiveDate::from_ymd_opt(2026, 10, 25).unwrap(),
            150,
        );
        let expected = Berlin
            .with_ymd_and_hms(2026, 10, 25, 2, 30, 0)
            .earliest()
            .unwrap()
            .timestamp();
        assert_eq!(start, expected);
    }

    #[test]
    fn validation_rejects_bad_windows() {
        assert!(validate_window(0, 0, &[1], "UTC").is_err());
        assert!(validate_window(-1, 10, &[1], "UTC").is_err());
        assert!(validate_window(0, 1441, &[1], "UTC").is_err());
        assert!(validate_window(0, 10, &[], "UTC").is_err());
        assert!(validate_window(0, 10, &[7], "UTC").is_err());
        assert!(validate_window(0, 10, &[1, 1], "UTC").is_err());
        assert!(validate_window(0, 10, &[1], "Not/AZone").is_err());
        assert_eq!(
            validate_window(600, 120, &[5, 1], "Europe/Berlin").unwrap(),
            (600, 120, vec![1, 5])
        );
    }
}
