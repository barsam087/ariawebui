use crate::db;
use crate::errors::lock_db;
use crate::models::{EffectiveLimits, Settings, SpeedRule};
use crate::services::jobs::now_epoch;
use crate::services::windows::{in_window, next_boundary};
use crate::state::AppState;
use chrono_tz::Tz;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// First enabled rule (in `position` order) whose recurring window contains `now`
/// wins; otherwise the fallback settings apply.
pub fn effective_limits(now: i64, rules: &[SpeedRule], fallback: &Settings) -> EffectiveLimits {
    let mut ordered: Vec<&SpeedRule> = rules.iter().filter(|r| r.enabled).collect();
    ordered.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
    for rule in ordered {
        let tz: Tz = rule.timezone.parse().unwrap_or(chrono_tz::UTC);
        if in_window(rule.start_minute, rule.end_minute, &rule.days, tz, now) {
            return EffectiveLimits {
                download_limit: rule.download_limit,
                upload_limit: rule.upload_limit,
                rule_id: Some(rule.id.clone()),
            };
        }
    }
    EffectiveLimits {
        download_limit: fallback.max_overall_download_limit,
        upload_limit: fallback.max_overall_upload_limit,
        rule_id: None,
    }
}

/// Current effective limits based on the persisted rules and settings.
pub fn current_effective(state: &AppState) -> Result<EffectiveLimits, crate::errors::AppError> {
    let now = now_epoch();
    let db = lock_db(&state.db)?;
    let settings = db::get_settings(&db)?;
    let rules = db::list_speed_rules(&db)?;
    Ok(effective_limits(now, &rules, &settings))
}

/// Earliest next boundary across enabled rules, strictly after `now`.
pub fn next_rule_boundary(rules: &[SpeedRule], now: i64) -> Option<i64> {
    rules
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| {
            let tz: Tz = r.timezone.parse().unwrap_or(chrono_tz::UTC);
            next_boundary(r.start_minute, r.end_minute, &r.days, tz, now)
        })
        .min()
}

/// Apply the effective global bandwidth pair when it differs from the last applied pair.
/// Returns true when a `changeGlobalOption` call was made.
pub async fn apply_effective_limits(state: &Arc<AppState>) -> bool {
    let Ok(limits) = current_effective(state) else {
        return false;
    };
    let pair_changed = match state.last_limits.lock() {
        Ok(last) => match last.as_ref() {
            Some(prev) => {
                prev.download_limit != limits.download_limit
                    || prev.upload_limit != limits.upload_limit
            }
            None => true,
        },
        Err(_) => true,
    };
    if pair_changed {
        let mut opts = Map::new();
        opts.insert(
            "max-overall-download-limit".into(),
            Value::String(limits.download_limit.to_string()),
        );
        opts.insert(
            "max-overall-upload-limit".into(),
            Value::String(limits.upload_limit.to_string()),
        );
        if let Err(e) = state.aria2.change_global_option(&opts).await {
            tracing::warn!("failed to apply effective bandwidth limits to aria2: {e}");
            return false;
        }
    }
    if let Ok(mut last) = state.last_limits.lock() {
        let needs_store = last.as_ref().map(|prev| prev != &limits).unwrap_or(true);
        if needs_store {
            *last = Some(limits);
        }
    }
    state.emit_overview();
    pair_changed
}

pub async fn run_bandwidth(state: Arc<AppState>) {
    loop {
        apply_effective_limits(&state).await;
        let next = {
            match lock_db(&state.db) {
                Ok(db) => db::list_speed_rules(&db)
                    .ok()
                    .and_then(|rules| next_rule_boundary(&rules, now_epoch())),
                Err(_) => None,
            }
        };
        match next {
            Some(ts) => {
                let delay = (ts - now_epoch()).max(0) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    _ = state.bandwidth_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
            None => {
                tokio::select! {
                    _ = state.bandwidth_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn rule(
        id: &str,
        pos: i64,
        enabled: bool,
        start: u32,
        end: u32,
        days: Vec<u8>,
        tz: &str,
        down: u64,
        up: u64,
    ) -> SpeedRule {
        SpeedRule {
            id: id.into(),
            name: id.into(),
            position: pos,
            enabled,
            start_minute: start,
            end_minute: end,
            days,
            timezone: tz.into(),
            download_limit: down,
            upload_limit: up,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn fallback() -> Settings {
        Settings {
            max_concurrent: 3,
            max_overall_download_limit: 100,
            max_overall_upload_limit: 50,
            seed_time: 0,
            queue_paused: false,
            split: 5,
            max_connection_per_server: 5,
        }
    }

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, y, m, d, h, min, 0)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn no_match_uses_fallback() {
        let rules = vec![rule("work", 0, true, 540, 1020, vec![1], "UTC", 1000, 200)];
        // Tuesday 10:00 UTC is outside Monday-only rule.
        let now = utc(2026, 12, 22, 10, 0);
        let eff = effective_limits(now, &rules, &fallback());
        assert_eq!(eff.download_limit, 100);
        assert_eq!(eff.upload_limit, 50);
        assert_eq!(eff.rule_id, None);
    }

    #[test]
    fn inside_window_and_position_priority() {
        let rules = vec![
            rule(
                "second",
                5,
                true,
                0,
                1440,
                vec![0, 1, 2, 3, 4, 5, 6],
                "UTC",
                300,
                30,
            ),
            rule("first", 1, true, 540, 1020, vec![1], "UTC", 1000, 200),
        ];
        let now = utc(2026, 12, 21, 10, 0);
        let eff = effective_limits(now, &rules, &fallback());
        assert_eq!(eff.download_limit, 1000);
        assert_eq!(eff.upload_limit, 200);
        assert_eq!(eff.rule_id.as_deref(), Some("first"));
    }

    #[test]
    fn disabled_rule_is_skipped() {
        let rules = vec![
            rule("off", 0, false, 0, 1440, vec![1], "UTC", 1, 1),
            rule("on", 1, true, 0, 1440, vec![1], "UTC", 2, 2),
        ];
        let now = utc(2026, 12, 21, 10, 0);
        let eff = effective_limits(now, &rules, &fallback());
        assert_eq!(eff.download_limit, 2);
        assert_eq!(eff.rule_id.as_deref(), Some("on"));
    }

    #[test]
    fn cross_midnight_and_weekday_weekend() {
        // Monday 22:00 -> Tuesday 02:00; day mask Monday only.
        let rules = vec![rule("night", 0, true, 1320, 120, vec![1], "UTC", 777, 77)];
        assert_eq!(
            effective_limits(utc(2026, 12, 21, 23, 0), &rules, &fallback()).download_limit,
            777
        );
        assert_eq!(
            effective_limits(utc(2026, 12, 22, 1, 0), &rules, &fallback()).download_limit,
            777
        );
        assert_eq!(
            effective_limits(utc(2026, 12, 22, 3, 0), &rules, &fallback()).download_limit,
            100
        );
        // Tuesday night is outside the Monday-only mask.
        assert_eq!(
            effective_limits(utc(2026, 12, 22, 23, 0), &rules, &fallback()).download_limit,
            100
        );
    }

    #[test]
    fn dst_gap_shifts_window_boundary_forward() {
        // Berlin 2026-03-29 02:00 -> 03:00. Window starts 02:30 local => 03:00 UTC+2 = 01:00 UTC.
        let rules = vec![rule(
            "dst",
            0,
            true,
            150,
            240,
            vec![0],
            "Europe/Berlin",
            555,
            55,
        )];
        let before = utc(2026, 3, 29, 0, 59);
        let at_start = utc(2026, 3, 29, 1, 0);
        assert_eq!(
            effective_limits(before, &rules, &fallback()).download_limit,
            100
        );
        assert_eq!(
            effective_limits(at_start, &rules, &fallback()).download_limit,
            555
        );
        assert_eq!(
            next_rule_boundary(&rules, before),
            Some(utc(2026, 3, 29, 1, 0))
        );
    }

    #[test]
    fn empty_rules_use_fallback_pair() {
        let eff = effective_limits(utc(2026, 12, 21, 10, 0), &[], &fallback());
        assert_eq!(eff.download_limit, 100);
        assert_eq!(eff.upload_limit, 50);
        assert_eq!(eff.rule_id, None);
    }
}
