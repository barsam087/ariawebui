use crate::aria2::rpc::RpcError;
use crate::db;
use crate::errors::lock_db;
use crate::models::{Job, Kind, Status};
use crate::services::jobs::{
    FailureTransition, TargetFileState, existing_target_state, fail_with_retry,
    job_to_aria2_options, mark_completed, now_epoch, read_upload_base64,
};
use crate::services::queues::{queue_next_change_at, queue_open};
use crate::state::AppState;
use std::sync::Arc;
use std::time::Duration;

pub async fn run_dispatcher(state: Arc<AppState>) {
    loop {
        dispatch_loop(&state).await;
        // Refresh computed open/closed badges and nextChangeAt after fills/boundaries.
        state.emit_queues();
        let next = next_dispatch_wake(&state);
        match next {
            Some(ts) => {
                let delay = (ts - now_epoch()).max(0) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    _ = state.dispatch_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
            None => {
                tokio::select! {
                    _ = state.dispatch_notify.notified() => {}
                    _ = state.shutdown.cancelled() => break,
                }
            }
        }
    }
}

/// Earliest window boundary among queues that have queued work, so the
/// dispatcher wakes exactly when a closed queue opens or an open one closes.
fn next_dispatch_wake(state: &AppState) -> Option<i64> {
    let db = lock_db(&state.db).ok()?;
    let queues = db::list_queues(&db).ok()?;
    let now = now_epoch();
    let mut best: Option<i64> = None;
    for q in &queues {
        if q.schedule.is_none() {
            continue;
        }
        let has_work = db::count_queued_in_queue(&db, &q.id).unwrap_or(0) > 0;
        if !has_work {
            continue;
        }
        if let Some(ts) = queue_next_change_at(q, now) {
            best = Some(best.map_or(ts, |b: i64| b.min(ts)));
        }
    }
    best
}

/// Pick the next queued job allowed to start: queues in `position` order, only
/// open (not paused, inside schedule window), respecting both the per-queue cap
/// (`queue.maxConcurrent ?? settings.maxConcurrent`) and the global cap.
fn select_next_job(state: &AppState) -> Option<Job> {
    let db = lock_db(&state.db).ok()?;
    let settings = db::get_settings(&db).ok()?;
    if settings.queue_paused {
        return None;
    }
    let now = now_epoch();
    let rules = db::list_speed_rules(&db).ok()?;
    if crate::services::bandwidth::effective_limits(now, &rules, &settings).stop_downloads {
        return None;
    }
    let global_active = db::active_count(&db).ok()?;
    if global_active >= settings.max_concurrent {
        return None;
    }
    let queues = db::list_queues(&db).ok()?;
    for q in queues {
        let cap = q.max_concurrent.unwrap_or(settings.max_concurrent);
        let queue_active = db::active_in_queue(&db, &q.id).ok()?;
        if queue_active >= cap {
            continue;
        }
        // Open queues dispatch normally. A job the user explicitly started
        // (`manual_start`) may run even if its queue is paused or closed; it
        // still respects the global pause above and both concurrency caps.
        let next = if queue_open(&q, now) {
            db::next_queued_in_queue(&db, &q.id)
        } else {
            db::next_queued_manual_in_queue(&db, &q.id)
        };
        if let Ok(Some(job)) = next {
            return Some(job);
        }
    }
    None
}

pub async fn dispatch_loop(state: &Arc<AppState>) {
    let _guard = state.dispatch_lock.lock().await;
    loop {
        if state
            .shutting_down
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }
        let Some(job) = select_next_job(state) else {
            break;
        };
        let now = now_epoch();

        // A requeued job that remembers its total size can finish immediately
        // when the target file already exists on disk with the final length.
        if job.aria2_gid.is_none()
            && job.total_length > 0
            && let TargetFileState::Complete(total) =
                existing_target_state(&state.config.download_dir, &job, None)
        {
            let updated = {
                let Ok(db) = lock_db(&state.db) else {
                    break;
                };
                match db::get_job(&db, &job.id) {
                    Ok(Some(mut j)) if j.status == Status::Queued && j.aria2_gid.is_none() => {
                        mark_completed(&mut j, total, Some("complete"), now);
                        if db::update_job(&db, &j).is_ok() {
                            Some(j)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };
            if let Some(j) = updated {
                state.emit_job(&j);
                state.emit_overview();
                continue;
            }
        }

        if let Some(gid) = job.aria2_gid.clone() {
            // This job was paused inside aria2 while queued; it only needs unpausing.
            match state.aria2.unpause(&gid).await {
                Ok(()) => {
                    let still_queued = {
                        let Ok(db) = lock_db(&state.db) else {
                            break;
                        };
                        match db::get_job(&db, &job.id) {
                            Ok(Some(mut j))
                                if j.status == Status::Queued
                                    && j.aria2_gid.as_deref() == Some(gid.as_str()) =>
                            {
                                j.status = Status::Downloading;
                                j.aria2_status = Some("active".into());
                                j.manual_start = false;
                                j.paused_by_rule = false;
                                if j.started_at.is_none() {
                                    j.started_at = Some(now);
                                }
                                j.updated_at = now;
                                let _ = db::update_job(&db, &j);
                                Some(j)
                            }
                            _ => None,
                        }
                    };
                    if let Some(j) = still_queued {
                        state.emit_job(&j);
                        state.emit_overview();
                        state.notify_poll();
                        continue;
                    } else {
                        // Job was canceled/deleted while we were unpausing it.
                        let _ = state.aria2.remove(&gid, true).await;
                        let _ = state.aria2.remove_result(&gid).await;
                        continue;
                    }
                }
                Err(e) => {
                    tracing::warn!("unpause failed for job {}: {e}", job.id);
                    if let Some(j) = fail_job(
                        state,
                        &job.id,
                        Some(&gid),
                        None,
                        format!("aria2 unpause failed: {e}"),
                        now,
                    ) {
                        state.emit_job(&j);
                        state.emit_overview();
                        state.notify_poll();
                    }
                    continue;
                }
            }
        }

        match submit_job(state, &job).await {
            Ok(gid) => {
                let updated = {
                    let Ok(db) = lock_db(&state.db) else {
                        break;
                    };
                    match db::get_job(&db, &job.id) {
                        Ok(Some(mut j)) if j.status == Status::Queued && j.aria2_gid.is_none() => {
                            j.aria2_gid = Some(gid.clone());
                            j.status = Status::Downloading;
                            j.aria2_status = Some("active".into());
                            j.manual_start = false;
                            j.paused_by_rule = false;
                            j.started_at = Some(now);
                            j.finished_at = None;
                            j.error_code = None;
                            j.error_message = None;
                            j.updated_at = now;
                            let _ = db::update_job(&db, &j);
                            Some(j)
                        }
                        _ => None,
                    }
                };
                if let Some(j) = updated {
                    state.emit_job(&j);
                    state.emit_overview();
                    state.notify_poll();
                } else {
                    // Job changed state while add was in flight; don't leave an orphan in aria2.
                    let _ = state.aria2.remove(&gid, true).await;
                    let _ = state.aria2.remove_result(&gid).await;
                }
            }
            Err((code, message)) => {
                tracing::warn!("submitting job {} to aria2 failed: {message}", job.id);
                if let Some(j) = fail_job(state, &job.id, None, code, message, now) {
                    state.emit_job(&j);
                    state.emit_overview();
                    state.notify_poll();
                }
            }
        }
    }
}

async fn submit_job(
    state: &Arc<AppState>,
    job: &crate::models::Job,
) -> Result<String, (Option<i64>, String)> {
    let opts = job_to_aria2_options(state, job);
    let map_rpc = |e: RpcError| -> (Option<i64>, String) {
        match &e {
            RpcError::Aria2 { code, .. } => (Some(*code), e.to_string()),
            _ => (None, e.to_string()),
        }
    };
    match job.kind {
        Kind::Uri | Kind::Magnet => {
            let uris = job.uris.clone().unwrap_or_default();
            if uris.is_empty() {
                return Err((None, "job has no source URIs".into()));
            }
            state.aria2.add_uri(&uris, &opts).await.map_err(map_rpc)
        }
        Kind::Torrent => {
            let path = job
                .source_file
                .as_deref()
                .ok_or_else(|| (None, "torrent job is missing its stored upload".to_string()))?;
            let b64 = read_upload_base64(path).map_err(|e| (None, e.to_string()))?;
            state.aria2.add_torrent(&b64, &opts).await.map_err(map_rpc)
        }
        Kind::Metalink => {
            let path = job.source_file.as_deref().ok_or_else(|| {
                (
                    None,
                    "metalink job is missing its stored upload".to_string(),
                )
            })?;
            let b64 = read_upload_base64(path).map_err(|e| (None, e.to_string()))?;
            state.aria2.add_metalink(&b64, &opts).await.map_err(map_rpc)
        }
    }
}

fn fail_job(
    state: &Arc<AppState>,
    id: &str,
    clear_gid: Option<&str>,
    code: Option<i64>,
    message: String,
    now: i64,
) -> Option<crate::models::Job> {
    let Ok(db) = lock_db(&state.db) else {
        return None;
    };
    let Ok(Some(mut j)) = db::get_job(&db, id) else {
        return None;
    };
    let Ok(settings) = db::get_settings(&db) else {
        return None;
    };
    if let Some(g) = clear_gid
        && j.aria2_gid.as_deref() == Some(g)
    {
        j.aria2_gid = None;
    }
    match fail_with_retry(&mut j, code, Some(message), None, &settings, now) {
        Ok(FailureTransition::Retried) => {
            if let Ok(pos) = db::next_position_append(&db, &j.queue_id) {
                j.position = pos;
            }
        }
        Ok(FailureTransition::Failed) => {}
        Err(_) => return None,
    }
    if db::update_job(&db, &j).is_err() {
        return None;
    }
    if let Some(c) = clear_gid
        && let Ok(mut live) = state.live.lock()
    {
        live.remove(c);
    }
    Some(j)
}
