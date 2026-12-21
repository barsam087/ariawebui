use crate::aria2::rpc::RpcError;
use crate::db;
use crate::errors::lock_db;
use crate::models::{Kind, Status};
use crate::services::jobs::{job_to_aria2_options, now_epoch, read_upload_base64};
use crate::state::AppState;
use std::sync::Arc;

pub async fn run_dispatcher(state: Arc<AppState>) {
    loop {
        tokio::select! {
            _ = state.dispatch_notify.notified() => {
                dispatch_loop(&state).await;
            }
            _ = state.shutdown.cancelled() => break,
        }
    }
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
        let (queue_paused, max_concurrent, active, next) = {
            let Ok(db) = lock_db(&state.db) else {
                break;
            };
            let settings = match db::get_settings(&db) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("dispatcher settings read failed: {e}");
                    break;
                }
            };
            let active = db::active_count(&db).unwrap_or(0);
            let next = match db::next_queued(&db) {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!("dispatcher queue read failed: {e}");
                    break;
                }
            };
            (settings.queue_paused, settings.max_concurrent, active, next)
        };
        if queue_paused || active >= max_concurrent {
            break;
        }
        let Some(job) = next else {
            break;
        };
        let now = now_epoch();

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
    if j.status != Status::Queued && j.status != Status::Paused {
        return None;
    }
    if let Some(g) = clear_gid
        && j.aria2_gid.as_deref() == Some(g)
    {
        j.aria2_gid = None;
    }
    j.status = Status::Failed;
    j.aria2_status = None;
    j.error_code = code;
    j.error_message = Some(message);
    j.finished_at = Some(now);
    j.updated_at = now;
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
