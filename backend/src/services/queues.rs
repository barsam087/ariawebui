use crate::db;
use crate::errors::{AppError, lock_db};
use crate::models::{Job, Queue, QueueSchedule, QueueStats};
use crate::services::jobs::{now_epoch, pause_job};
use crate::services::windows::{in_window, next_boundary, parse_valid_tz, validate_window};
use crate::state::AppState;
use chrono_tz::Tz;
use futures_util::future::join_all;
use std::collections::HashSet;

pub struct QueueScheduleInput {
    pub start_minute: i64,
    pub end_minute: i64,
    pub days: Vec<i64>,
    pub timezone: Option<String>,
}

pub struct NewQueue {
    pub name: String,
    pub max_concurrent: Option<i64>,
    pub schedule: Option<QueueScheduleInput>,
}

#[derive(Default)]
pub struct QueuePatch {
    pub name: Option<String>,
    /// `Some(None)` resets to inherit the global cap.
    pub max_concurrent: Option<Option<i64>>,
    /// `Some(None)` clears the schedule window.
    pub schedule: Option<Option<QueueScheduleInput>>,
}

pub fn validate_queue_name(name: &str) -> Result<String, AppError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.contains('\0') {
        return Err(AppError::BadRequest(
            "queue name must be 1..64 characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_optional_cap(cap: Option<i64>) -> Result<Option<u32>, AppError> {
    match cap {
        None => Ok(None),
        Some(v) if (1..=64).contains(&v) => Ok(Some(v as u32)),
        Some(_) => Err(AppError::BadRequest(
            "maxConcurrent must be between 1 and 64".into(),
        )),
    }
}

pub fn build_schedule(input: QueueScheduleInput) -> Result<QueueSchedule, AppError> {
    let timezone = input
        .timezone
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "UTC".to_string());
    let (start_minute, end_minute, days) =
        validate_window(input.start_minute, input.end_minute, &input.days, &timezone)?;
    parse_valid_tz(&timezone).map_err(|_| AppError::BadRequest("invalid timezone".into()))?;
    Ok(QueueSchedule {
        start_minute,
        end_minute,
        days,
        timezone,
    })
}

fn tz_of(schedule: &QueueSchedule) -> Tz {
    schedule.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC)
}

/// A queue is open when it is not paused and the current instant is inside its
/// recurring window (or it has no window).
pub fn queue_open(queue: &Queue, now: i64) -> bool {
    if queue.paused {
        return false;
    }
    match &queue.schedule {
        None => true,
        Some(s) => in_window(s.start_minute, s.end_minute, &s.days, tz_of(s), now),
    }
}

pub fn queue_next_change_at(queue: &Queue, now: i64) -> Option<i64> {
    queue
        .schedule
        .as_ref()
        .and_then(|s| next_boundary(s.start_minute, s.end_minute, &s.days, tz_of(s), now))
}

pub fn next_any_boundary(queues: &[Queue], now: i64) -> Option<i64> {
    queues
        .iter()
        .filter_map(|q| queue_next_change_at(q, now))
        .min()
}

pub fn decorate_queue(mut q: Queue, stats: QueueStats, now: i64) -> Queue {
    q.stats = stats;
    q.open_now = queue_open(&q, now);
    q.next_change_at = queue_next_change_at(&q, now);
    q
}

pub fn list_with_stats_from_db(
    conn: &rusqlite::Connection,
    now: i64,
) -> rusqlite::Result<Vec<Queue>> {
    let queues = db::list_queues(conn)?;
    let stats = db::all_queue_stats(conn)?;
    Ok(queues
        .into_iter()
        .map(|q| {
            let st = stats.get(&q.id).cloned().unwrap_or_default();
            decorate_queue(q, st, now)
        })
        .collect())
}

pub fn list_queues(state: &AppState) -> Result<Vec<Queue>, AppError> {
    let now = now_epoch();
    let db = lock_db(&state.db)?;
    Ok(list_with_stats_from_db(&db, now)?)
}

pub fn get_queue_with_stats(state: &AppState, id: &str) -> Result<Queue, AppError> {
    let now = now_epoch();
    let db = lock_db(&state.db)?;
    let q = db::get_queue(&db, id)?.ok_or(AppError::NotFound)?;
    let stats = db::queue_stats_for(&db, id)?;
    Ok(decorate_queue(q, stats, now))
}

pub fn create_queue(state: &AppState, input: NewQueue) -> Result<Queue, AppError> {
    let name = validate_queue_name(&input.name)?;
    let max_concurrent = validate_optional_cap(input.max_concurrent)?;
    let schedule = match input.schedule {
        Some(s) => Some(build_schedule(s)?),
        None => None,
    };
    let now = now_epoch();
    let created = {
        let db = lock_db(&state.db)?;
        if db::queue_name_exists(&db, &name, None)? {
            return Err(AppError::InvalidState(format!(
                "a queue named '{name}' already exists"
            )));
        }
        let q = Queue {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            position: db::next_queue_position(&db)?,
            paused: true,
            max_concurrent,
            schedule,
            stats: QueueStats::default(),
            open_now: false,
            next_change_at: None,
            created_at: now,
            updated_at: now,
        };
        db::insert_queue(&db, &q)?;
        decorate_queue(q, QueueStats::default(), now)
    };
    state.emit_queues();
    state.notify_dispatch();
    Ok(created)
}

pub fn update_queue(state: &AppState, id: &str, patch: QueuePatch) -> Result<Queue, AppError> {
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut q = db::get_queue(&db, id)?.ok_or(AppError::NotFound)?;
        if let Some(name) = patch.name {
            let name = validate_queue_name(&name)?;
            if db::queue_name_exists(&db, &name, Some(id))? {
                return Err(AppError::InvalidState(format!(
                    "a queue named '{name}' already exists"
                )));
            }
            q.name = name;
        }
        if let Some(mc) = patch.max_concurrent {
            q.max_concurrent = validate_optional_cap(mc)?;
        }
        if let Some(sched) = patch.schedule {
            q.schedule = match sched {
                Some(s) => Some(build_schedule(s)?),
                None => None,
            };
        }
        q.updated_at = now;
        db::update_queue(&db, &q)?;
        let stats = db::queue_stats_for(&db, id)?;
        decorate_queue(q, stats, now)
    };
    state.emit_queues();
    state.notify_dispatch();
    Ok(updated)
}

pub fn set_queue_paused(state: &AppState, id: &str, paused: bool) -> Result<Queue, AppError> {
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut q = db::get_queue(&db, id)?.ok_or(AppError::NotFound)?;
        q.paused = paused;
        q.updated_at = now;
        db::update_queue(&db, &q)?;
        let stats = db::queue_stats_for(&db, id)?;
        decorate_queue(q, stats, now)
    };
    state.emit_queues();
    state.notify_dispatch();
    Ok(updated)
}

/// Stop a queue and pause every actively downloading job in it right away.
/// Manual-start overrides in the queue are cleared so nothing restarts until
/// the user explicitly resumes. Returns the queue and how many downloads paused.
pub async fn stop_all_queue(
    state: &std::sync::Arc<AppState>,
    id: &str,
) -> Result<(Queue, usize), AppError> {
    let now = now_epoch();
    // Serialize with the dispatcher so no queued job starts mid-stop.
    let dispatch_guard = state.dispatch_lock.lock().await;
    let downloading: Vec<String>;
    {
        let db = lock_db(&state.db)?;
        let mut q = db::get_queue(&db, id)?.ok_or(AppError::NotFound)?;
        q.paused = true;
        q.updated_at = now;
        db::update_queue(&db, &q)?;
        db::clear_manual_start_in_queue(&db, id, now)?;
        downloading = db::list_jobs_filtered(&db, Some("downloading"), Some(id))?
            .into_iter()
            .filter(|j| j.aria2_gid.is_some())
            .map(|j| j.id)
            .collect();
    }
    state.emit_queues();

    let results = join_all(downloading.iter().map(|job_id| pause_job(state, job_id))).await;
    let stopped = results
        .into_iter()
        .filter_map(|r| match r {
            Ok(_) => Some(()),
            Err(e) => {
                tracing::warn!("stop-all failed to pause a job: {e}");
                None
            }
        })
        .count();

    drop(dispatch_guard);
    let refreshed = {
        let db = lock_db(&state.db)?;
        let q = db::get_queue(&db, id)?.ok_or(AppError::NotFound)?;
        let stats = db::queue_stats_for(&db, id)?;
        decorate_queue(q, stats, now)
    };
    state.emit_queues();
    state.notify_dispatch();
    Ok((refreshed, stopped))
}

pub fn reorder_queues(state: &AppState, ids: &[String]) -> Result<(), AppError> {
    let now = now_epoch();
    {
        let db = lock_db(&state.db)?;
        let queues = db::list_queues(&db)?;
        let existing: HashSet<String> = queues.iter().map(|q| q.id.clone()).collect();
        let given: HashSet<String> = ids.iter().cloned().collect();
        if ids.len() != queues.len() || given.len() != ids.len() || existing != given {
            return Err(AppError::BadRequest(
                "ids must be a permutation of all queue ids".into(),
            ));
        }
        let tx = db.unchecked_transaction()?;
        db::reorder_queues(&tx, ids, now)?;
        tx.commit()?;
    }
    state.emit_queues();
    state.notify_dispatch();
    Ok(())
}

pub fn reorder_queue_jobs(
    state: &AppState,
    queue_id: &str,
    ids: &[String],
) -> Result<(), AppError> {
    let now = now_epoch();
    let changed = {
        let db = lock_db(&state.db)?;
        if db::get_queue(&db, queue_id)?.is_none() {
            return Err(AppError::NotFound);
        }
        let queued = db::list_jobs_filtered(&db, Some("queued"), Some(queue_id))?;
        let existing: HashSet<String> = queued.iter().map(|j| j.id.clone()).collect();
        let given: HashSet<String> = ids.iter().cloned().collect();
        if ids.len() != queued.len() || given.len() != ids.len() || existing != given {
            return Err(AppError::BadRequest(
                "ids must be a permutation of all queued jobs in this queue".into(),
            ));
        }
        let tx = db.unchecked_transaction()?;
        let changed = db::reorder_queue_jobs(&tx, queue_id, ids, now)?;
        tx.commit()?;
        changed
    };
    state.emit_jobs(&changed);
    state.notify_dispatch();
    Ok(())
}

pub fn delete_queue(state: &AppState, id: &str, move_to: Option<&str>) -> Result<(), AppError> {
    if id == "default" {
        return Err(AppError::InvalidState(
            "the default queue cannot be deleted".into(),
        ));
    }
    let now = now_epoch();
    let moved: Vec<Job> = {
        let db = lock_db(&state.db)?;
        if db::get_queue(&db, id)?.is_none() {
            return Err(AppError::NotFound);
        }
        let count = db::count_jobs_in_queue(&db, id)?;
        let tx = db.unchecked_transaction()?;
        let mut moved = Vec::new();
        if count > 0 {
            let target = move_to
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::InvalidState(
                        "queue still has jobs; provide moveTo to move them".into(),
                    )
                })?;
            if target == id {
                return Err(AppError::InvalidState(
                    "moveTo must reference a different queue".into(),
                ));
            }
            if db::get_queue(&tx, target)?.is_none() {
                return Err(AppError::InvalidState(
                    "moveTo target queue does not exist".into(),
                ));
            }
            moved = db::move_jobs(&tx, id, target, now)?;
        }
        db::delete_queue(&tx, id)?;
        tx.commit()?;
        moved
    };
    if !moved.is_empty() {
        state.emit_jobs(&moved);
    }
    state.emit_queues();
    state.notify_dispatch();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::QueueStats;

    fn q(schedule: Option<QueueSchedule>, paused: bool) -> Queue {
        Queue {
            id: "q".into(),
            name: "Q".into(),
            position: 0,
            paused,
            max_concurrent: None,
            schedule,
            stats: QueueStats::default(),
            open_now: false,
            next_change_at: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn queue_open_respects_pause_and_window() {
        let now = chrono::TimeZone::timestamp_opt(&chrono::Utc, 1_766_300_000, 0)
            .unwrap()
            .timestamp();
        let always = q(None, false);
        assert!(queue_open(&always, now));
        assert!(!queue_open(&q(None, true), now));
        let sched = QueueSchedule {
            start_minute: 0,
            end_minute: 1440,
            days: vec![0, 1, 2, 3, 4, 5, 6],
            timezone: "UTC".into(),
        };
        assert!(queue_open(&q(Some(sched.clone()), false), now));
        assert!(!queue_open(&q(Some(sched), true), now));
    }

    #[test]
    fn next_boundary_ignores_scheduleless_queues() {
        let now = 1_766_300_000;
        assert_eq!(next_any_boundary(&[q(None, false)], now), None);
        let sched = QueueSchedule {
            start_minute: 120,
            end_minute: 360,
            days: vec![0, 1, 2, 3, 4, 5, 6],
            timezone: "UTC".into(),
        };
        let b = next_any_boundary(&[q(Some(sched), false)], now);
        assert!(b.is_some());
        assert!(b.unwrap() > now);
    }
}
