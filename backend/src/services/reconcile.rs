use crate::aria2::gateway::{DlStatus, STATUS_KEYS};
use crate::db;
use crate::errors::lock_db;
use crate::models::{Job, Settings, Status};
use crate::services::jobs::{
    FailureTransition, TargetFileState, apply_dl_progress, apply_settings_to_aria2,
    existing_target_state, fail_with_retry, mark_completed, requeue_existing_file,
};
use crate::state::AppState;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Reconciles DB-tracked jobs against an aria2 snapshot. Pure so the matrix can be
/// unit-tested without aria2. Returns changed job rows to persist.
pub fn plan_reconcile(
    jobs: &[Job],
    active: &[DlStatus],
    waiting: &[DlStatus],
    stopped: &[DlStatus],
    settings: &Settings,
    now: i64,
) -> Vec<Job> {
    plan_reconcile_in(jobs, active, waiting, stopped, settings, now, None)
}

/// Like `plan_reconcile`, but also lets duplicate-file (`errorCode` 13) stopped
/// downloads inspect the filesystem under `download_dir` to mark already-complete
/// files Completed or requeue partial ones for an overwrite/resume.
pub fn plan_reconcile_in(
    jobs: &[Job],
    active: &[DlStatus],
    waiting: &[DlStatus],
    stopped: &[DlStatus],
    settings: &Settings,
    now: i64,
    download_dir: Option<&Path>,
) -> Vec<Job> {
    let mut active_map: HashMap<&str, &DlStatus> = HashMap::new();
    for d in active.iter().chain(waiting.iter()).chain(stopped.iter()) {
        if let Some(g) = d.gid() {
            active_map.insert(g, d);
        }
    }
    let stopped_map: HashMap<&str, &DlStatus> = stopped
        .iter()
        .filter_map(|d| d.gid().map(|g| (g, d)))
        .collect();
    let live_map: HashMap<&str, &DlStatus> = active
        .iter()
        .chain(waiting.iter())
        .filter_map(|d| d.gid().map(|g| (g, d)))
        .collect();

    let mut updates = Vec::new();
    for orig in jobs {
        let eligible = matches!(orig.status, Status::Downloading | Status::Paused)
            || (orig.status == Status::Queued && orig.aria2_gid.is_some());
        if !eligible {
            continue;
        }
        let Some(start_gid) = orig.aria2_gid.as_deref() else {
            continue;
        };
        // Resolve followedBy chains (metadata -> real torrent), at most 2 hops.
        let mut gid = start_gid.to_string();
        if !active_map.contains_key(gid.as_str())
            && let Some((child_gid, _)) = active_map.iter().find(|(_, d)| {
                d.following_gid() == Some(start_gid) || d.belongs_to.as_deref() == Some(start_gid)
            })
        {
            gid = child_gid.to_string();
        }
        let mut unresolved_follow = false;
        for _ in 0..=2 {
            let Some(d) = active_map.get(gid.as_str()) else {
                break;
            };
            match d.followed_by_gid() {
                Some(fb) if fb != gid => {
                    if active_map.contains_key(fb) {
                        gid = fb.to_string();
                    } else {
                        // The metadata entry points at a followed download that
                        // is not visible yet. Keep the tracked metadata GID and
                        // do not finalize/requeue from the metadata entry alone.
                        unresolved_follow = true;
                        break;
                    }
                }
                _ => break,
            }
        }
        if unresolved_follow {
            continue;
        }
        let mut j = orig.clone();
        let mut changed = false;

        if let Some(d) = live_map.get(gid.as_str()) {
            if j.aria2_gid.as_deref() != Some(gid.as_str()) {
                j.aria2_gid = Some(gid.clone());
                changed = true;
            }
            if apply_dl_progress(&mut j, d, now) {
                changed = true;
            }
            let next_status = if orig.status == Status::Queued {
                // A queued job holding a paused GID waits for the dispatcher; never
                // promote or unpause it from reconcile.
                if d.status_str() == "active" {
                    Status::Downloading
                } else {
                    Status::Queued
                }
            } else if d.status_str() == "paused"
                || j.status == Status::Paused
                    && d.status_str() != "active"
                    && d.status_str() != "waiting"
            {
                Status::Paused
            } else {
                Status::Downloading
            };
            if j.status != next_status {
                j.status = next_status;
                changed = true;
            }
            if j.aria2_status.as_deref() != Some(d.status_str()) && !d.status_str().is_empty() {
                j.aria2_status = Some(d.status_str().to_string());
                changed = true;
            }
            if changed {
                j.updated_at = now;
            }
        } else if let Some(d) = stopped_map.get(gid.as_str()) {
            let st = d.status_str();
            apply_dl_progress(&mut j, d, now);
            j.aria2_gid = None;
            j.manual_start = false;
            j.paused_by_rule = false;
            match st {
                "complete" => {
                    j.status = Status::Completed;
                    j.aria2_status = Some(st.to_string());
                    let total = d.total_length();
                    if total > 0 {
                        j.total_length = total;
                        j.completed_length = total;
                    } else {
                        j.completed_length = j.total_length.max(j.completed_length);
                    }
                    j.error_code = None;
                    j.error_message = None;
                    j.finished_at = Some(j.finished_at.unwrap_or(now));
                }
                "removed" => {
                    j.status = Status::Canceled;
                    j.aria2_status = Some(st.to_string());
                    j.finished_at = Some(j.finished_at.unwrap_or(now));
                }
                _ => {
                    // aria2 reports an error (or an unexpected terminal state):
                    // route through Failed and apply the automatic retry policy.
                    let code = d.error_code_i64();
                    let message = d
                        .error_message
                        .clone()
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| "download failed".into());
                    let existing = if code == Some(13) {
                        download_dir.map(|dir| existing_target_state(dir, &j, Some(d)))
                    } else {
                        None
                    };
                    match existing {
                        Some(TargetFileState::Complete(total)) => {
                            let total = total.max(d.total_length()).max(j.total_length);
                            mark_completed(&mut j, total, Some("complete"), now);
                        }
                        Some(TargetFileState::Partial) => {
                            match requeue_existing_file(&mut j, settings, now) {
                                Ok(true) => {}
                                _ => match fail_with_retry(
                                    &mut j,
                                    code,
                                    Some(message),
                                    Some(st),
                                    settings,
                                    now,
                                ) {
                                    Ok(FailureTransition::Retried)
                                    | Ok(FailureTransition::Failed) => {}
                                    Err(_) => continue,
                                },
                            }
                        }
                        _ => match fail_with_retry(
                            &mut j,
                            code,
                            Some(message),
                            Some(st),
                            settings,
                            now,
                        ) {
                            Ok(FailureTransition::Retried) | Ok(FailureTransition::Failed) => {}
                            Err(_) => continue,
                        },
                    }
                }
            }
            j.updated_at = now;
            changed = true;
        } else {
            // Not present anywhere in aria2: re-queue; the dispatcher resubmits
            // (aria2 --continue=true resumes partial files).
            j.status = Status::Queued;
            j.aria2_gid = None;
            j.aria2_status = None;
            j.paused_by_rule = false;
            j.error_code = None;
            j.error_message = None;
            j.updated_at = now;
            changed = true;
        }

        if changed && !jobs_equal(orig, &j) {
            updates.push(j);
        }
    }
    updates
}

fn jobs_equal(a: &Job, b: &Job) -> bool {
    a.status == b.status
        && a.aria2_gid == b.aria2_gid
        && a.aria2_status == b.aria2_status
        && a.total_length == b.total_length
        && a.completed_length == b.completed_length
        && a.name == b.name
        && a.seeder == b.seeder
        && a.paused_by_rule == b.paused_by_rule
        && a.retry_count == b.retry_count
        && a.error_code == b.error_code
        && a.error_message == b.error_message
        && a.finished_at == b.finished_at
}

pub async fn reconcile_on_boot(state: &Arc<AppState>) {
    let active = match state.aria2.tell_active(STATUS_KEYS).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("reconcile: tellActive failed: {e}");
            return;
        }
    };
    let mut waiting = Vec::new();
    loop {
        match state
            .aria2
            .tell_waiting(waiting.len() as u32, 1000, STATUS_KEYS)
            .await
        {
            Ok(page) => {
                let full = page.len() >= 1000;
                waiting.extend(page);
                if !full || waiting.len() >= 10_000 {
                    break;
                }
            }
            Err(e) => {
                tracing::warn!("reconcile: tellWaiting failed: {e}");
                break;
            }
        }
    }
    let stopped = match state.aria2.tell_stopped(0, 200, STATUS_KEYS).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("reconcile: tellStopped failed: {e}");
            Vec::new()
        }
    };
    let now = crate::services::jobs::now_epoch();
    let updates = {
        let Ok(db) = lock_db(&state.db) else {
            return;
        };
        let jobs = db::list_jobs(&db, None).unwrap_or_default();
        let settings = db::get_settings(&db).unwrap_or_default();
        let mut updates = plan_reconcile_in(
            &jobs,
            &active,
            &waiting,
            &stopped,
            &settings,
            now,
            Some(&state.config.download_dir),
        );
        for j in &mut updates {
            let auto_retried = jobs
                .iter()
                .find(|o| o.id == j.id)
                .is_some_and(|o| o.retry_count != j.retry_count);
            if auto_retried
                && j.status == Status::Queued
                && let Ok(pos) = db::next_position_append(&db, &j.queue_id)
            {
                j.position = pos;
            }
            if let Err(e) = db::update_job(&db, j) {
                tracing::warn!("reconcile update failed for {}: {e}", j.id);
            }
        }
        updates
    };
    if !updates.is_empty() {
        tracing::info!("reconcile applied {} job update(s)", updates.len());
        state.emit_jobs(&updates);
    }
    {
        let settings = lock_db(&state.db)
            .ok()
            .and_then(|db| db::get_settings(&db).ok());
        if let Some(s) = settings {
            apply_settings_to_aria2(state, &s).await;
        }
    }
    state.emit_overview();
    state.notify_dispatch();
    state.notify_poll();
    state.notify_schedule();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Kind;
    use serde_json::json;

    fn dl(v: serde_json::Value) -> DlStatus {
        serde_json::from_value(v).unwrap()
    }

    fn base_job(status: Status, gid: Option<&str>) -> Job {
        let mut j = Job::new_defaults("j1".into(), Kind::Torrent, 1);
        j.status = status;
        j.aria2_gid = gid.map(|s| s.to_string());
        j
    }

    #[test]
    fn active_job_syncs_progress() {
        let job = base_job(Status::Downloading, Some("g1"));
        let active = vec![dl(json!({
            "gid":"g1","status":"active","totalLength":"100","completedLength":"40",
            "downloadSpeed":"10","files":[{"path":"/downloads/a.bin"}]
        }))];
        let out = plan_reconcile(&[job], &active, &[], &[], &Settings::default(), 50);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Downloading);
        assert_eq!(out[0].completed_length, 40);
        assert_eq!(out[0].name.as_deref(), Some("a.bin"));
    }

    #[test]
    fn paused_waiting_and_active_are_recognized() {
        let paused = base_job(Status::Downloading, Some("g1"));
        let waiting = base_job(Status::Paused, Some("g2"));
        let a = vec![dl(json!({"gid":"g1","status":"paused"}))];
        let w = vec![dl(json!({"gid":"g2","status":"waiting"}))];
        let out = plan_reconcile(&[paused, waiting], &a, &w, &[], &Settings::default(), 50);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].status, Status::Paused);
        assert_eq!(out[1].status, Status::Downloading);
    }

    #[test]
    fn stopped_complete_and_error_finalize() {
        let done = base_job(Status::Downloading, Some("g1"));
        let err = base_job(Status::Downloading, Some("g2"));
        let stopped = vec![
            dl(json!({"gid":"g1","status":"complete","totalLength":"100","completedLength":"100"})),
            dl(json!({"gid":"g2","status":"error","errorCode":"3","errorMessage":"not found"})),
        ];
        let out = plan_reconcile(&[done, err], &[], &[], &stopped, &Settings::default(), 99);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].status, Status::Completed);
        assert_eq!(out[0].completed_length, 100);
        assert_eq!(out[0].aria2_gid, None);
        assert_eq!(out[0].finished_at, Some(99));
        assert_eq!(out[1].status, Status::Failed);
        assert_eq!(out[1].error_code, Some(3));
        assert_eq!(out[1].error_message.as_deref(), Some("not found"));
    }

    #[test]
    fn missing_gid_requeues_including_stale_queued_gid() {
        let dl_job = base_job(Status::Downloading, Some("gone"));
        let mut q = base_job(Status::Queued, Some("gone2"));
        q.status = Status::Queued;
        let out = plan_reconcile(&[dl_job, q], &[], &[], &[], &Settings::default(), 10);
        assert_eq!(out.len(), 2);
        for j in &out {
            assert_eq!(j.status, Status::Queued);
            assert_eq!(j.aria2_gid, None);
        }
    }

    #[test]
    fn followed_by_pending_keeps_metadata_gid_and_does_not_requeue() {
        let job = base_job(Status::Downloading, Some("meta"));
        let active = vec![dl(
            json!({"gid":"meta","status":"active","followedBy":["not-visible-yet"],"files":[{"path":"/downloads/[METADATA]x"}]}),
        )];
        let out = plan_reconcile(&[job], &active, &[], &[], &Settings::default(), 5);
        assert!(
            out.is_empty(),
            "pending followedBy must not touch the job: {out:?}"
        );
    }

    #[test]
    fn stopped_metadata_followed_by_resolves_to_target() {
        let job = base_job(Status::Downloading, Some("meta"));
        let stopped = vec![
            dl(json!({"gid":"meta","status":"complete","followedBy":["real"]})),
            dl(
                json!({"gid":"real","status":"complete","totalLength":"500","completedLength":"500","bittorrent":{"info":{"name":"My Torrent"}}}),
            ),
        ];
        let out = plan_reconcile(&[job], &[], &[], &stopped, &Settings::default(), 5);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Completed);
        assert_eq!(out[0].name.as_deref(), Some("My Torrent"));
        assert_eq!(out[0].aria2_gid, None);
    }

    #[test]
    fn followed_by_chain_resolves_to_torrent() {
        let job = base_job(Status::Downloading, Some("meta"));
        let active = vec![
            dl(
                json!({"gid":"meta","status":"active","followedBy":["real"],"files":[{"path":"/downloads/[METADATA]x"}]}),
            ),
            dl(
                json!({"gid":"real","status":"active","totalLength":"500","completedLength":"10","bittorrent":{"info":{"name":"My Torrent"}}}),
            ),
        ];
        let out = plan_reconcile(&[job], &active, &[], &[], &Settings::default(), 5);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].aria2_gid.as_deref(), Some("real"));
        assert_eq!(out[0].name.as_deref(), Some("My Torrent"));
    }

    #[test]
    fn stopped_error_auto_retries_when_budget_allows() {
        let job = base_job(Status::Downloading, Some("g1"));
        let stopped = vec![dl(
            json!({"gid":"g1","status":"error","errorCode":"3","errorMessage":"not found"}),
        )];
        let settings = Settings {
            max_retries: 2,
            ..Default::default()
        };
        let out = plan_reconcile(&[job], &[], &[], &stopped, &settings, 99);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Queued);
        assert_eq!(out[0].retry_count, 1);
        assert_eq!(out[0].aria2_gid, None);
        assert_eq!(out[0].aria2_status, None);
        assert_eq!(out[0].error_code, None);
        assert_eq!(out[0].error_message, None);
        assert_eq!(out[0].finished_at, None);
    }

    #[test]
    fn stopped_error_existing_complete_file_marks_completed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        std::fs::write(&path, vec![7u8; 100]).unwrap();
        let mut job = base_job(Status::Downloading, Some("g1"));
        job.options.insert("out".into(), json!("a.bin"));
        job.total_length = 100;
        let stopped = vec![dl(json!({
            "gid":"g1","status":"error","errorCode":"13",
            "errorMessage":"File exists, but a control file does not exist",
            "totalLength":"100",
            "files":[{"path": path.to_string_lossy(), "length":"100"}]
        }))];
        let settings = Settings {
            max_retries: 0,
            ..Default::default()
        };
        let out = plan_reconcile_in(&[job], &[], &[], &stopped, &settings, 99, Some(tmp.path()));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Completed);
        assert_eq!(out[0].aria2_gid, None);
        assert_eq!(out[0].total_length, 100);
        assert_eq!(out[0].completed_length, 100);
        assert_eq!(out[0].error_code, None);
        assert_eq!(out[0].finished_at, Some(99));
    }

    #[test]
    fn stopped_error_existing_partial_file_requeues_without_failing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        std::fs::write(&path, vec![7u8; 40]).unwrap();
        let mut job = base_job(Status::Downloading, Some("g1"));
        job.options.insert("out".into(), json!("a.bin"));
        job.total_length = 100;
        let stopped = vec![dl(json!({
            "gid":"g1","status":"error","errorCode":"13",
            "errorMessage":"File exists, but a control file does not exist",
            "totalLength":"100",
            "files":[{"path": path.to_string_lossy(), "length":"100"}]
        }))];
        let settings = Settings {
            max_retries: 0,
            ..Default::default()
        };
        let out = plan_reconcile_in(&[job], &[], &[], &stopped, &settings, 99, Some(tmp.path()));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Queued);
        assert_eq!(out[0].aria2_gid, None);
        assert_eq!(out[0].retry_count, 1);
        assert_eq!(out[0].error_code, None);
        assert_eq!(out[0].finished_at, None);
    }

    #[test]
    fn non_active_jobs_are_untouched() {
        let c = base_job(Status::Completed, Some("x"));
        let s = base_job(Status::Scheduled, None);
        let out = plan_reconcile(&[c, s], &[], &[], &[], &Settings::default(), 1);
        assert!(out.is_empty());
    }
}
