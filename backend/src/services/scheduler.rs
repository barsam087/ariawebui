use crate::db;
use crate::errors::lock_db;
use crate::models::{Job, Repeat, Status};
use crate::services::jobs::now_epoch;
use crate::state::AppState;
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use std::sync::Arc;
use std::time::Duration as StdDuration;

/// Next occurrence of a daily/weekly job at the same local wall-clock time in `tz`.
/// Spring-forward gaps shift forward to the first valid instant; fall-back ambiguity
/// picks the earlier instant.
pub fn next_occurrence(rule: Repeat, tz: Tz, scheduled_at: i64) -> i64 {
    let base_utc = DateTime::<Utc>::from_timestamp(scheduled_at, 0)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).expect("epoch is valid"));
    let local = base_utc.with_timezone(&tz);
    let days = match rule {
        Repeat::Daily => 1,
        Repeat::Weekly => 7,
    };
    let target_date = local.date_naive() + Duration::days(days);
    let target_time = local.time();
    let mut naive = NaiveDateTime::new(target_date, target_time);
    for _ in 0..(24 * 60 + 5) {
        match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => return dt.timestamp(),
            chrono::LocalResult::Ambiguous(a, b) => return a.min(b).timestamp(),
            chrono::LocalResult::None => {
                naive += Duration::minutes(1);
            }
        }
    }
    scheduled_at + days * 86_400
}

pub async fn run_scheduler(state: Arc<AppState>) {
    loop {
        let next = {
            match lock_db(&state.db) {
                Ok(db) => db::next_scheduled_at(&db).ok().flatten(),
                Err(_) => None,
            }
        };
        match next {
            Some(ts) => {
                let delay = (ts - now_epoch()).max(0) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(StdDuration::from_secs(delay)) => {
                        fire_due(&state, now_epoch()).await;
                    }
                    _ = state.schedule_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
            None => {
                tokio::select! {
                    _ = state.schedule_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
        }
    }
}

/// Promotes all due scheduled jobs. Handles one-offs, repeating templates (inserting
/// one queued child per template and advancing the template to the next future
/// occurrence) and missed-while-offline runs in one transaction.
pub async fn fire_due(state: &Arc<AppState>, now: i64) {
    let outcomes: Vec<(Job, Vec<String>)> = {
        let Ok(db) = lock_db(&state.db) else {
            return;
        };
        let Ok(tx) = db.unchecked_transaction() else {
            return;
        };
        let due = match db::due_scheduled(&tx, now) {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("scheduler query failed: {e}");
                return;
            }
        };
        let mut out = Vec::new();
        let mut queued_ids = Vec::new();
        for job in due {
            if let (Some(rule), Some(sa)) = (job.repeat, job.scheduled_at) {
                let tz: Tz = job.timezone.parse().unwrap_or(chrono_tz::UTC);
                let mut next = next_occurrence(rule, tz, sa);
                let mut guard = 0;
                while next <= now && guard < 100_000 {
                    next = next_occurrence(rule, tz, next);
                    guard += 1;
                }
                let mut child = job.clone();
                child.id = uuid::Uuid::new_v4().to_string();
                child.status = Status::Queued;
                child.scheduled_at = None;
                child.repeat = None;
                child.position = match db::next_position_append(&tx, &job.queue_id) {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::error!("scheduler position failed: {e}");
                        return;
                    }
                };
                child.aria2_gid = None;
                child.aria2_status = None;
                child.seeder = false;
                child.total_length = 0;
                child.completed_length = 0;
                child.error_code = None;
                child.error_message = None;
                child.created_at = now;
                child.started_at = None;
                child.finished_at = None;
                child.updated_at = now;
                child.download_speed = None;
                child.upload_speed = None;
                child.connections = None;
                child.seeder_live = None;
                if let Err(e) = db::insert_job(&tx, &child) {
                    tracing::error!("scheduler insert failed: {e}");
                    return;
                }
                let mut template = job.clone();
                template.scheduled_at = Some(next);
                template.updated_at = now;
                if let Err(e) = db::update_job(&tx, &template) {
                    tracing::error!("scheduler update failed: {e}");
                    return;
                }
                queued_ids.push(child.id.clone());
                out.push((child, vec![]));
                out.push((template, vec![]));
            } else {
                let mut j = job.clone();
                j.status = Status::Queued;
                j.scheduled_at = None;
                j.updated_at = now;
                if let Err(e) = db::update_job(&tx, &j) {
                    tracing::error!("scheduler update failed: {e}");
                    return;
                }
                queued_ids.push(j.id.clone());
                out.push((j, vec![]));
            }
        }
        if let Err(e) = tx.commit() {
            tracing::error!("scheduler commit failed: {e}");
            return;
        }
        out
    };

    if outcomes.is_empty() {
        return;
    }
    for (job, _) in &outcomes {
        state.emit_job(job);
    }
    if !outcomes.is_empty() {
        state.emit_overview();
        state.notify_dispatch();
        state.notify_poll();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use chrono_tz::Australia::Sydney;
    use chrono_tz::Europe::Berlin;

    #[test]
    fn daily_utc() {
        let tz = chrono_tz::UTC;
        let base = tz
            .with_ymd_and_hms(2026, 12, 21, 14, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(next_occurrence(Repeat::Daily, tz, base), base + 86_400);
        assert_eq!(next_occurrence(Repeat::Weekly, tz, base), base + 7 * 86_400);
    }

    #[test]
    fn spring_forward_gap_shifts_forward() {
        // Berlin 2026-03-29 02:00 -> 03:00.
        let base = Berlin
            .with_ymd_and_hms(2026, 3, 28, 2, 30, 0)
            .unwrap()
            .timestamp();
        let next = next_occurrence(Repeat::Daily, Berlin, base);
        let local = DateTime::<Utc>::from_timestamp(next, 0)
            .unwrap()
            .with_timezone(&Berlin);
        assert_eq!(local.date_naive().to_string(), "2026-03-29");
        assert_eq!(local.time().format("%H:%M").to_string(), "03:00");
    }

    #[test]
    fn fall_back_ambiguity_picks_earlier_instant() {
        // Berlin 2026-10-25 02:00 -> 03:00 (02:30 happens twice).
        let base = Berlin
            .with_ymd_and_hms(2026, 10, 24, 2, 30, 0)
            .unwrap()
            .timestamp();
        let next = next_occurrence(Repeat::Daily, Berlin, base);
        let expected = Berlin
            .with_ymd_and_hms(2026, 10, 25, 2, 30, 0)
            .earliest()
            .unwrap()
            .timestamp();
        assert_eq!(next, expected);
        let local = DateTime::<Utc>::from_timestamp(next, 0)
            .unwrap()
            .with_timezone(&Berlin);
        assert_eq!(local.time().format("%H:%M").to_string(), "02:30");
    }

    #[test]
    fn southern_hemisphere_spring_forward() {
        // Sydney 2026-10-04 02:00 -> 03:00.
        let base = Sydney
            .with_ymd_and_hms(2026, 10, 3, 2, 30, 0)
            .unwrap()
            .timestamp();
        let next = next_occurrence(Repeat::Daily, Sydney, base);
        let local = DateTime::<Utc>::from_timestamp(next, 0)
            .unwrap()
            .with_timezone(&Sydney);
        assert_eq!(local.date_naive().to_string(), "2026-10-04");
        assert_eq!(local.time().format("%H:%M").to_string(), "03:00");
    }

    #[test]
    fn weekly_keeps_local_wall_time_across_dst() {
        // Week before Berlin DST starts: 2026-03-22 02:30 CET -> 2026-03-29 02:30 gap -> 03:00.
        let base = Berlin
            .with_ymd_and_hms(2026, 3, 22, 2, 30, 0)
            .unwrap()
            .timestamp();
        let next = next_occurrence(Repeat::Weekly, Berlin, base);
        let local = DateTime::<Utc>::from_timestamp(next, 0)
            .unwrap()
            .with_timezone(&Berlin);
        assert_eq!(local.date_naive().to_string(), "2026-03-29");
        assert_eq!(local.time().format("%H:%M").to_string(), "03:00");
    }
}
