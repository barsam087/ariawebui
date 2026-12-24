use crate::aria2::gateway::{DlStatus, STATUS_KEYS};
use crate::db;
use crate::errors::lock_db;
use crate::models::{Job, LiveProgress, Status};
use crate::services::jobs::{apply_dl_progress, live_from_dl, now_epoch};
use crate::state::AppState;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

enum Resolved {
    Dl(Box<DlStatus>),
    FollowedPending(String),
    Missing,
    Transient(String),
}

async fn resolve(state: &AppState, gid: &str, active: &HashMap<String, DlStatus>) -> Resolved {
    let follow = |from: &DlStatus| -> Option<String> { from.followed_by_gid().map(str::to_string) };
    if let Some(d) = active.get(gid) {
        if let Some(fb) = follow(d) {
            if let Some(d2) = active.get(&fb) {
                return Resolved::Dl(Box::new(d2.clone()));
            }
            return match state.aria2.tell_status(&fb, STATUS_KEYS).await {
                Ok(d2) => Resolved::Dl(Box::new(d2)),
                Err(e) if e.is_gid_not_found() => Resolved::FollowedPending(fb),
                Err(e) => Resolved::Transient(e.to_string()),
            };
        }
        return Resolved::Dl(Box::new(d.clone()));
    }
    // The metadata entry may already be gone from tellActive/tellStatus while
    // the generated torrent is active and points back via following/belongsTo.
    if let Some(d) = active
        .values()
        .find(|d| d.following_gid() == Some(gid) || d.belongs_to.as_deref() == Some(gid))
    {
        return Resolved::Dl(Box::new(d.clone()));
    }
    match state.aria2.tell_status(gid, STATUS_KEYS).await {
        Ok(d) => {
            if let Some(fb) = follow(&d) {
                match state.aria2.tell_status(&fb, STATUS_KEYS).await {
                    Ok(d2) => Resolved::Dl(Box::new(d2)),
                    Err(e) if e.is_gid_not_found() => Resolved::FollowedPending(fb),
                    Err(e) => Resolved::Transient(e.to_string()),
                }
            } else {
                Resolved::Dl(Box::new(d))
            }
        }
        Err(e) if e.is_gid_not_found() => Resolved::Missing,
        Err(e) => Resolved::Transient(e.to_string()),
    }
}

pub async fn poll_once(state: &Arc<AppState>) {
    let tracked: Vec<Job> = {
        let Ok(db) = lock_db(&state.db) else {
            return;
        };
        match db::list_jobs(&db, Some("downloading")) {
            Ok(jobs) => jobs,
            Err(e) => {
                tracing::warn!("poller db read failed: {e}");
                return;
            }
        }
    };
    if tracked.is_empty() {
        state.emit_overview();
        return;
    }
    let active_list = match state.aria2.tell_active(STATUS_KEYS).await {
        Ok(list) => list,
        Err(e) => {
            tracing::debug!("tellActive failed: {e}");
            return;
        }
    };
    let active: HashMap<String, DlStatus> = active_list
        .into_iter()
        .filter_map(|d| {
            let g = d.gid().map(str::to_string);
            g.map(|g| (g, d))
        })
        .collect();

    let now = now_epoch();
    let mut slot_freed = false;

    for job in tracked {
        let Some(gid) = job.aria2_gid.clone() else {
            continue;
        };
        let resolved = resolve(state, &gid, &active).await;
        let (dl, new_gid) = match resolved {
            Resolved::Dl(d) => {
                let ng = d.gid().map(|s| s.to_string()).filter(|g| g != &gid);
                (*d, ng)
            }
            Resolved::FollowedPending(_fb) => {
                // Metadata resolved to a followed GID that aria2 has not exposed yet.
                // Keep the metadata GID as the stable handle and retry next tick;
                // replacing it now would make the next poll treat the job as missing.
                continue;
            }
            Resolved::Missing => {
                if mark_missing(state, &job.id, &gid, now) {
                    slot_freed = true;
                }
                continue;
            }
            Resolved::Transient(msg) => {
                tracing::debug!("poll rpc transient error for {gid}: {msg}");
                continue;
            }
        };

        let raw = dl.status_str().to_string();
        match raw.as_str() {
            "active" | "waiting" => {
                let new_live = live_from_dl(&dl);
                let live_changed = {
                    let Ok(mut live) = state.live.lock() else {
                        continue;
                    };
                    let prev = live.get(&gid);
                    let changed = prev.map(|p| !live_eq(p, &new_live)).unwrap_or(true);
                    if new_gid.is_some() {
                        live.remove(&gid);
                    }
                    live.insert(new_gid.clone().unwrap_or_else(|| gid.clone()), new_live);
                    changed
                };
                let mut db_changed = false;
                let mut updated_job: Option<Job> = None;
                if let Ok(db) = lock_db(&state.db) {
                    match db::get_job(&db, &job.id) {
                        Ok(Some(mut j)) if j.status == Status::Downloading => {
                            if let Some(ng) = &new_gid
                                && j.aria2_gid.as_deref() != Some(ng.as_str())
                            {
                                j.aria2_gid = Some(ng.clone());
                                db_changed = true;
                            }
                            if apply_dl_progress(&mut j, &dl, now) {
                                db_changed = true;
                            }
                            if db_changed && db::update_job(&db, &j).is_ok() {
                                updated_job = Some(j);
                            }
                        }
                        _ => {}
                    }
                }
                if db_changed || live_changed {
                    if let Some(j) = updated_job {
                        state.emit_job(&j);
                    } else if let Ok(db) = lock_db(&state.db)
                        && let Ok(Some(j)) = db::get_job(&db, &job.id)
                    {
                        state.emit_job(&j);
                    }
                    state.emit_overview();
                }
            }
            "paused" => {
                if finalize(state, &job.id, &gid, new_gid.as_deref(), |j| {
                    apply_dl_progress(j, &dl, now);
                    j.status = Status::Paused;
                    j.aria2_status = Some("paused".into());
                    j.updated_at = now;
                }) {
                    slot_freed = true;
                }
            }
            "complete" => {
                let ok = finalize(state, &job.id, &gid, new_gid.as_deref(), |j| {
                    apply_dl_progress(j, &dl, now);
                    j.status = Status::Completed;
                    j.aria2_status = Some("complete".into());
                    j.aria2_gid = None;
                    j.manual_start = false;
                    j.paused_by_rule = false;
                    let total = dl.total_length();
                    if total > 0 {
                        j.total_length = total;
                        j.completed_length = total;
                    } else {
                        j.completed_length = j.total_length.max(j.completed_length);
                    }
                    j.error_code = None;
                    j.error_message = None;
                    j.finished_at = Some(now);
                    j.updated_at = now;
                });
                if ok {
                    slot_freed = true;
                }
            }
            "error" => {
                let ok = finalize(state, &job.id, &gid, new_gid.as_deref(), |j| {
                    apply_dl_progress(j, &dl, now);
                    j.status = Status::Failed;
                    j.aria2_status = Some("error".into());
                    j.aria2_gid = None;
                    j.manual_start = false;
                    j.paused_by_rule = false;
                    j.error_code = dl.error_code_i64();
                    j.error_message = Some(
                        dl.error_message
                            .clone()
                            .filter(|m| !m.is_empty())
                            .unwrap_or_else(|| "download failed".into()),
                    );
                    j.finished_at = Some(now);
                    j.updated_at = now;
                });
                if ok {
                    slot_freed = true;
                }
            }
            "removed" => {
                let ok = finalize(state, &job.id, &gid, new_gid.as_deref(), |j| {
                    apply_dl_progress(j, &dl, now);
                    j.status = Status::Canceled;
                    j.aria2_status = Some("removed".into());
                    j.aria2_gid = None;
                    j.manual_start = false;
                    j.paused_by_rule = false;
                    j.finished_at = Some(now);
                    j.updated_at = now;
                });
                if ok {
                    slot_freed = true;
                }
            }
            _ => {
                tracing::debug!("unknown aria2 status '{raw}' for gid {gid}");
            }
        }
    }

    // Drop live entries for jobs that are no longer downloading.
    let still_downloading: HashSet<String> = {
        lock_db(&state.db)
            .ok()
            .and_then(|db| db::list_jobs(&db, Some("downloading")).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|j| j.aria2_gid)
            .collect()
    };
    if let Ok(mut live) = state.live.lock() {
        live.retain(|gid, _| still_downloading.contains(gid));
    }
    state.emit_overview();
    if slot_freed {
        state.notify_dispatch();
    }
}

fn live_eq(a: &LiveProgress, b: &LiveProgress) -> bool {
    a.download_speed == b.download_speed
        && a.upload_speed == b.upload_speed
        && a.connections == b.connections
        && a.seeder == b.seeder
}

fn finalize(
    state: &Arc<AppState>,
    id: &str,
    old_gid: &str,
    new_gid: Option<&str>,
    mutate: impl FnOnce(&mut Job),
) -> bool {
    let now = now_epoch();
    let updated = {
        let Ok(db) = lock_db(&state.db) else {
            return false;
        };
        let Ok(Some(mut j)) = db::get_job(&db, id) else {
            return false;
        };
        if j.status != Status::Downloading {
            return false;
        }
        if let Some(ng) = new_gid {
            j.aria2_gid = Some(ng.to_string());
        }
        mutate(&mut j);
        if db::update_job(&db, &j).is_err() {
            return false;
        }
        j
    };
    if let Ok(mut live) = state.live.lock() {
        live.remove(old_gid);
        if let Some(ng) = new_gid {
            live.remove(ng);
        }
    }
    tracing::debug!(
        "job {id} finished poll transition -> {}",
        updated.status.as_str()
    );
    let _ = now;
    state.emit_job(&updated);
    true
}

fn mark_missing(state: &Arc<AppState>, id: &str, gid: &str, now: i64) -> bool {
    let updated = {
        let Ok(db) = lock_db(&state.db) else {
            return false;
        };
        let Ok(Some(mut j)) = db::get_job(&db, id) else {
            return false;
        };
        if j.status != Status::Downloading {
            return false;
        }
        j.status = Status::Failed;
        j.aria2_status = Some("missing".into());
        j.aria2_gid = None;
        j.manual_start = false;
        j.paused_by_rule = false;
        j.error_message = Some("download disappeared from aria2".into());
        j.finished_at = Some(now);
        j.updated_at = now;
        if db::update_job(&db, &j).is_err() {
            return false;
        }
        j
    };
    if let Ok(mut live) = state.live.lock() {
        live.remove(gid);
    }
    state.emit_job(&updated);
    true
}

pub async fn run_poller(state: Arc<AppState>) {
    let interval = Duration::from_millis(state.config.poll_interval_ms.max(10));
    loop {
        if state.shutdown.is_cancelled() {
            break;
        }
        let has_downloading = {
            match lock_db(&state.db) {
                Ok(db) => db::count_by_status(&db, Status::Downloading)
                    .map(|n| n > 0)
                    .unwrap_or(false),
                Err(_) => false,
            }
        };
        if has_downloading {
            tokio::select! {
                _ = tokio::time::sleep(interval) => { poll_once(&state).await; }
                _ = state.poll_notify.notified() => { poll_once(&state).await; }
                _ = state.shutdown.cancelled() => break,
            }
        } else {
            tokio::select! {
                _ = state.poll_notify.notified() => { poll_once(&state).await; }
                _ = state.shutdown.cancelled() => break,
            }
        }
    }
}
