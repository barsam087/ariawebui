use crate::aria2::gateway::DlStatus;
use crate::db;
use crate::errors::{AppError, lock_db};
use crate::models::{
    ALLOWED_OPTION_KEYS, Job, Kind, LiveProgress, Repeat, Settings, Status, option_to_aria2,
};
use crate::state::AppState;
use base64::Engine;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Schedule,
    Due,
    Dispatch,
    Pause,
    Resume,
    SlotFree,
    Complete,
    Fail,
    Cancel,
    Retry,
    StartNow,
}

/// Pure state-transition table. `Resume` from `paused` lands in `queued`; the caller
/// may immediately apply `Dispatch` when a concurrency slot is free.
pub fn next_status(from: Status, action: Action) -> Result<Status, AppError> {
    let illegal = || {
        AppError::InvalidState(format!(
            "cannot {} a job that is {}",
            action_name(action),
            from.as_str()
        ))
    };
    match (from, action) {
        (Status::Queued, Action::Schedule) => Ok(Status::Scheduled),
        (Status::Scheduled, Action::Schedule) => Ok(Status::Scheduled),
        (Status::Scheduled, Action::Due) => Ok(Status::Queued),
        (Status::Queued, Action::Dispatch) => Ok(Status::Downloading),
        (Status::Downloading, Action::Pause) => Ok(Status::Paused),
        (Status::Queued, Action::Pause) => Ok(Status::Paused),
        (Status::Downloading, Action::SlotFree) => Ok(Status::Paused),
        (Status::Paused, Action::Resume) => Ok(Status::Queued),
        (Status::Downloading, Action::Complete) => Ok(Status::Completed),
        (Status::Downloading, Action::Fail) => Ok(Status::Failed),
        (Status::Queued, Action::Fail) => Ok(Status::Failed),
        (Status::Paused, Action::Fail) => Ok(Status::Failed),
        (Status::Scheduled, Action::Cancel)
        | (Status::Queued, Action::Cancel)
        | (Status::Downloading, Action::Cancel)
        | (Status::Paused, Action::Cancel) => Ok(Status::Canceled),
        (Status::Failed, Action::Retry) | (Status::Canceled, Action::Retry) => Ok(Status::Queued),
        (Status::Scheduled, Action::StartNow) | (Status::Queued, Action::StartNow) => {
            Ok(Status::Queued)
        }
        _ => Err(illegal()),
    }
}

/// Outcome of routing a job through `Status::Failed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureTransition {
    /// Retry budget exhausted (or automatic retry disabled): stays failed.
    Failed,
    /// Automatically re-queued; `retry_count` was incremented and the caller
    /// must assign a fresh queue position before persisting.
    Retried,
}

/// Classification of a job's intended target file(s) on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetFileState {
    Missing,
    /// Some bytes are present but the file is not known to be complete.
    Partial,
    /// Every target file exists with the expected final size (total bytes, or
    /// the on-disk total when aria2 did not report per-file lengths).
    Complete(u64),
}

/// Resolve the single-file target path for a job when it can be inferred
/// before aria2 reports its file list (explicit `out`, resolved `name`, or the
/// URI basename). Multi-file torrent/metalink jobs rely on aria2's `files`.
pub fn job_target_path(download_dir: &Path, job: &Job) -> Option<PathBuf> {
    let name = job
        .options
        .get("out")
        .and_then(|v| v.as_str())
        .filter(|s| validate_basename(s))
        .map(str::to_string)
        .or_else(|| {
            if matches!(job.kind, Kind::Torrent | Kind::Metalink) {
                return None;
            }
            job.name
                .as_deref()
                .filter(|s| validate_basename(s))
                .map(str::to_string)
        })
        .or_else(|| {
            if !matches!(job.kind, Kind::Uri | Kind::Magnet) {
                return None;
            }
            job.uris.as_ref()?.first().and_then(|u| uri_basename(u))
        })?;
    let path = download_dir.join(&job.dir).join(name);
    path.starts_with(download_dir).then_some(path)
}

fn uri_basename(uri: &str) -> Option<String> {
    let lower = uri.to_ascii_lowercase();
    if !["http://", "https://", "ftp://", "sftp://"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return None;
    }
    let clean = uri
        .split(['?', '#'])
        .next()
        .unwrap_or(uri)
        .trim_end_matches('/');
    let base = clean.rsplit('/').next()?;
    validate_basename(base).then(|| base.to_string())
}

/// Inspect the filesystem for a job's target file(s). If aria2 reported its
/// file list, use those paths/lengths (filtering unselected torrent files);
/// otherwise fall back to the intended path from job options/name/URI and the
/// expected total length from aria2 or the DB.
pub fn existing_target_state(
    download_dir: &Path,
    job: &Job,
    dl: Option<&DlStatus>,
) -> TargetFileState {
    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();
    if let Some(d) = dl {
        let selected: Vec<&crate::aria2::gateway::FileStatus> = d
            .files
            .iter()
            .filter(|f| f.selected.as_deref() != Some("false"))
            .filter(|f| f.path.as_deref().is_some_and(|p| !p.is_empty()))
            .collect();
        let all_have_lengths = !selected.is_empty()
            && selected.iter().all(|f| {
                f.length
                    .as_deref()
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some()
            });
        if all_have_lengths {
            for f in &selected {
                let Some(path) = f.path.as_deref() else {
                    continue;
                };
                let Some(len) = f.length.as_deref().and_then(|s| s.parse::<u64>().ok()) else {
                    continue;
                };
                let pb = PathBuf::from(path);
                if pb.starts_with(download_dir) {
                    candidates.push((pb, len));
                }
            }
        } else if selected.len() == 1
            && d.total_length() > 0
            && let Some(path) = selected[0].path.as_deref()
        {
            let pb = PathBuf::from(path);
            if pb.starts_with(download_dir) {
                candidates.push((pb, d.total_length()));
            }
        }
    }
    if candidates.is_empty() {
        let expected = dl
            .map(|d| d.total_length())
            .unwrap_or(0)
            .max(job.total_length);
        if let Some(path) = job_target_path(download_dir, job) {
            candidates.push((path, expected));
        }
    }
    if candidates.is_empty() {
        return TargetFileState::Missing;
    }
    let mut any_exists = false;
    let mut all_complete = true;
    let mut total = 0u64;
    for (path, expected) in candidates {
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                any_exists = true;
                let len = meta.len();
                total = total.saturating_add(len);
                if expected == 0 || len != expected {
                    all_complete = false;
                }
            }
            _ => all_complete = false,
        }
    }
    if !any_exists {
        TargetFileState::Missing
    } else if all_complete {
        TargetFileState::Complete(total)
    } else {
        TargetFileState::Partial
    }
}

/// Mark a job completed (clearing live/error state and recording final sizes).
pub fn mark_completed(job: &mut Job, total: u64, aria2_status: Option<&str>, now: i64) {
    job.status = Status::Completed;
    job.aria2_gid = None;
    job.aria2_status = aria2_status.map(str::to_string);
    job.manual_start = false;
    job.paused_by_rule = false;
    if total > 0 {
        job.total_length = total;
        job.completed_length = total;
    } else {
        job.completed_length = job.total_length.max(job.completed_length);
    }
    job.error_code = None;
    job.error_message = None;
    job.finished_at = Some(now);
    job.updated_at = now;
}

/// Re-queue a job whose aria2 error was "file already exists" but whose target
/// file is only partial, so the dispatcher resumes/overwrites it through the
/// internal allow-overwrite/auto-file-renaming=false options. This consumes one
/// slot of the retry budget (at least one attempt is allowed even when
/// automatic retries are disabled) to avoid looping forever. Returns `false`
/// when the budget is exhausted so the caller can fall back to `fail_with_retry`.
pub fn requeue_existing_file(
    job: &mut Job,
    settings: &Settings,
    now: i64,
) -> Result<bool, AppError> {
    if job.retry_count >= settings.max_retries.max(1) {
        return Ok(false);
    }
    let failed = next_status(job.status, Action::Fail)?;
    job.status = failed;
    job.aria2_gid = None;
    job.aria2_status = Some("error".into());
    job.manual_start = false;
    job.paused_by_rule = false;
    job.finished_at = Some(now);
    let queued = next_status(Status::Failed, Action::Retry)?;
    job.status = queued;
    job.retry_count = job.retry_count.saturating_add(1);
    job.aria2_gid = None;
    job.aria2_status = None;
    job.error_code = None;
    job.error_message = None;
    job.started_at = None;
    job.finished_at = None;
    job.total_length = 0;
    job.completed_length = 0;
    job.seeder = false;
    job.updated_at = now;
    Ok(true)
}

/// Move a job to `Failed` via `next_status` and, when the configured automatic
/// retry budget allows, immediately transition it back to `Queued`. Clears the
/// failed aria2 GID/error state and resets progress so it is resubmitted from
/// its persisted source. Callers emit events and notify the dispatcher.
pub fn fail_with_retry(
    job: &mut Job,
    code: Option<i64>,
    message: Option<String>,
    aria2_status: Option<&str>,
    settings: &Settings,
    now: i64,
) -> Result<FailureTransition, AppError> {
    let failed = next_status(job.status, Action::Fail)?;
    job.status = failed;
    job.aria2_gid = None;
    job.aria2_status = aria2_status.map(str::to_string);
    job.manual_start = false;
    job.paused_by_rule = false;
    job.error_code = code;
    job.error_message = message;
    job.finished_at = Some(now);
    job.updated_at = now;
    if job.retry_count < settings.max_retries {
        let queued = next_status(Status::Failed, Action::Retry)?;
        job.retry_count = job.retry_count.saturating_add(1);
        job.status = queued;
        job.aria2_gid = None;
        job.aria2_status = None;
        job.error_code = None;
        job.error_message = None;
        job.started_at = None;
        job.finished_at = None;
        job.total_length = 0;
        job.completed_length = 0;
        job.seeder = false;
        Ok(FailureTransition::Retried)
    } else {
        Ok(FailureTransition::Failed)
    }
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Schedule => "schedule",
        Action::Due => "start",
        Action::Dispatch => "dispatch",
        Action::Pause => "pause",
        Action::Resume => "resume",
        Action::SlotFree => "pause",
        Action::Complete => "complete",
        Action::Fail => "fail",
        Action::Cancel => "cancel",
        Action::Retry => "retry",
        Action::StartNow => "start-now",
    }
}

pub fn validate_dir(dir: &str) -> Result<(), AppError> {
    if dir.is_empty() {
        return Ok(());
    }
    if dir.len() > 255 {
        return Err(AppError::BadRequest("dir is too long".into()));
    }
    if dir.starts_with('/') || dir.contains('\\') || dir.contains('\0') || dir.contains(':') {
        return Err(AppError::BadRequest(
            "dir must be a relative POSIX path".into(),
        ));
    }
    for seg in dir.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(AppError::BadRequest(
                "dir must not contain empty, '.' or '..' segments".into(),
            ));
        }
    }
    Ok(())
}

pub fn validate_options(opts: &Map<String, Value>) -> Result<(), AppError> {
    for (k, v) in opts {
        if !ALLOWED_OPTION_KEYS.contains(&k.as_str()) || option_to_aria2(k).is_none() {
            return Err(AppError::BadRequest(format!("unknown option '{k}'")));
        }
        match k.as_str() {
            "out" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| AppError::BadRequest("options.out must be a string".into()))?;
                if !validate_basename(s) {
                    return Err(AppError::BadRequest(
                        "options.out must be a plain file name".into(),
                    ));
                }
            }
            "split" | "maxConnectionPerServer" | "seedTime" | "maxDownloadLimit" => {
                let n = match v {
                    Value::Number(n) => n.as_u64(),
                    Value::String(s) => s.parse::<u64>().ok(),
                    _ => None,
                };
                if n.is_none() {
                    return Err(AppError::BadRequest(format!(
                        "options.{k} must be a non-negative integer"
                    )));
                }
                if matches!(k.as_str(), "split" | "maxConnectionPerServer")
                    && !(1..=16).contains(&n.unwrap_or(0))
                {
                    return Err(AppError::BadRequest(format!(
                        "options.{k} must be between 1 and 16"
                    )));
                }
            }
            "selectFile" => {
                let s = v.as_str().ok_or_else(|| {
                    AppError::BadRequest("options.selectFile must be a string".into())
                })?;
                if s.is_empty()
                    || !s
                        .chars()
                        .all(|c| c.is_ascii_digit() || c == ',' || c == '-')
                {
                    return Err(AppError::BadRequest(
                        "options.selectFile must look like '1,3-5'".into(),
                    ));
                }
            }
            "header" => match v {
                Value::String(_) => {}
                Value::Array(a) if a.iter().all(|x| x.is_string()) => {}
                _ => {
                    return Err(AppError::BadRequest(
                        "options.header must be a string or array of strings".into(),
                    ));
                }
            },
            "referer" | "userAgent" => {
                if !v.is_string() {
                    return Err(AppError::BadRequest(format!(
                        "options.{k} must be a string"
                    )));
                }
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

pub fn validate_basename(name: &str) -> bool {
    !(name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.len() > 255)
}

pub fn validate_timezone(tz: &str) -> Result<(), AppError> {
    tz.parse::<chrono_tz::Tz>()
        .map(|_| ())
        .map_err(|_| AppError::BadRequest(format!("invalid timezone '{tz}'")))
}

pub fn validate_uris(kind: Kind, uris: &[String]) -> Result<(), AppError> {
    match kind {
        Kind::Uri => {
            if uris.is_empty() {
                return Err(AppError::BadRequest("at least one URI is required".into()));
            }
            for u in uris {
                let lower = u.to_ascii_lowercase();
                let ok = ["http://", "https://", "ftp://", "sftp://"]
                    .iter()
                    .any(|p| lower.starts_with(p));
                if !ok || u.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err(AppError::BadRequest(format!(
                        "invalid URI '{u}': expected http/https/ftp/sftp"
                    )));
                }
            }
            Ok(())
        }
        Kind::Magnet => {
            let ok = uris.len() == 1
                && uris[0].len() > "magnet:?".len()
                && uris[0].to_ascii_lowercase().starts_with("magnet:?")
                && !uris[0].chars().any(|c| c.is_control());
            if !ok {
                return Err(AppError::BadRequest(
                    "magnet jobs require exactly one 'magnet:?...' URI".into(),
                ));
            }
            Ok(())
        }
        Kind::Torrent | Kind::Metalink => Ok(()),
    }
}

pub struct Upload {
    pub filename: String,
    pub bytes: Vec<u8>,
}

pub struct NewJob {
    pub kind: Kind,
    pub uris: Option<Vec<String>>,
    pub dir: String,
    pub queue_id: Option<String>,
    pub options: Map<String, Value>,
    pub scheduled_at: Option<i64>,
    pub repeat: Option<Repeat>,
    pub timezone: Option<String>,
    pub upload: Option<Upload>,
}

pub fn create_job(state: &AppState, input: NewJob) -> Result<Job, AppError> {
    validate_dir(&input.dir)?;
    validate_options(&input.options)?;
    let timezone = match input.timezone {
        Some(tz) if !tz.is_empty() => {
            validate_timezone(&tz)?;
            tz
        }
        _ => "UTC".to_string(),
    };
    let queue_id = input
        .queue_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string();
    {
        let db = lock_db(&state.db)?;
        if db::get_queue(&db, &queue_id)?.is_none() {
            return Err(AppError::BadRequest(format!(
                "unknown queueId '{queue_id}'"
            )));
        }
    }
    let now = now_epoch();
    let kind = input.kind;

    let mut job = Job::new_defaults(uuid::Uuid::new_v4().to_string(), kind, now);
    job.dir = input.dir;
    job.queue_id = queue_id;
    job.options = input.options;
    job.timezone = timezone;
    job.updated_at = now;

    match kind {
        Kind::Uri | Kind::Magnet => {
            let uris = input.uris.unwrap_or_default();
            validate_uris(kind, &uris)?;
            job.uris = Some(uris);
        }
        Kind::Torrent | Kind::Metalink => {
            let upload = input
                .upload
                .ok_or_else(|| AppError::BadRequest("a file upload is required".into()))?;
            if upload.bytes.is_empty() {
                return Err(AppError::BadRequest("uploaded file is empty".into()));
            }
            if upload.bytes.len() > 10 * 1024 * 1024 {
                return Err(AppError::BadRequest("uploaded file exceeds 10 MB".into()));
            }
            match kind {
                Kind::Torrent => {
                    if upload.bytes.first() != Some(&b'd') {
                        return Err(AppError::BadRequest(
                            "torrent file must be bencoded (starts with 'd')".into(),
                        ));
                    }
                }
                Kind::Metalink => {
                    let head =
                        String::from_utf8_lossy(&upload.bytes[..upload.bytes.len().min(2048)])
                            .to_ascii_lowercase();
                    if !head.contains("<metalink") {
                        return Err(AppError::BadRequest(
                            "metalink file must be XML containing <metalink".into(),
                        ));
                    }
                }
                _ => {}
            }
            let ext = if kind == Kind::Torrent {
                "torrent"
            } else {
                "metalink"
            };
            let uploads = state.config.uploads_dir();
            std::fs::create_dir_all(&uploads)
                .map_err(|e| AppError::Internal(format!("cannot create uploads dir: {e}")))?;
            let path = uploads.join(format!("{}.{ext}", job.id));
            std::fs::write(&path, &upload.bytes)
                .map_err(|e| AppError::Internal(format!("cannot store upload: {e}")))?;
            job.source_file = Some(path.to_string_lossy().into_owned());
            job.uris = Some(Vec::new());
            if job.name.is_none() {
                // The original filename is only a display hint until aria2 resolves the torrent name.
                let hint = upload.filename.trim();
                if !hint.is_empty() && hint.len() <= 200 {
                    job.name = Some(hint.to_string());
                }
            }
        }
    }

    let scheduled_future = matches!(input.scheduled_at, Some(ts) if ts > now);
    if input.repeat.is_some() && !scheduled_future {
        return Err(AppError::BadRequest(
            "repeat requires a scheduledAt in the future".into(),
        ));
    }
    if scheduled_future {
        job.status = Status::Scheduled;
        job.scheduled_at = input.scheduled_at;
        job.repeat = input.repeat;
    } else {
        job.status = Status::Queued;
        job.scheduled_at = None;
        job.repeat = None;
        if let Some(ts) = input.scheduled_at
            && ts <= now
            && input.repeat.is_some()
        {
            return Err(AppError::BadRequest(
                "repeat requires a scheduledAt in the future".into(),
            ));
        }
    }

    {
        let db = lock_db(&state.db)?;
        if db::get_queue(&db, &job.queue_id)?.is_none() {
            return Err(AppError::BadRequest(format!(
                "unknown queueId '{}'",
                job.queue_id
            )));
        }
        job.position = db::next_position_append(&db, &job.queue_id)?;
        db::insert_job(&db, &job)?;
    }

    state.emit_job(&job);
    state.emit_overview();
    state.notify_schedule();
    state.notify_dispatch();
    state.notify_poll();
    Ok(state.with_live(job))
}

pub fn list_jobs(
    state: &AppState,
    status: Option<&str>,
    queue_id: Option<&str>,
) -> Result<Vec<Job>, AppError> {
    let db = lock_db(&state.db)?;
    let jobs = db::list_jobs_filtered(&db, status, queue_id)?;
    drop(db);
    Ok(jobs.into_iter().map(|j| state.with_live(j)).collect())
}

pub fn get_job(state: &AppState, id: &str) -> Result<Job, AppError> {
    let db = lock_db(&state.db)?;
    db::get_job(&db, id)?.ok_or(AppError::NotFound)
}

pub async fn pause_job(state: &AppState, id: &str) -> Result<Job, AppError> {
    let job = get_job(state, id)?;
    next_status(job.status, Action::Pause)?;
    let gid = job
        .aria2_gid
        .clone()
        .ok_or_else(|| AppError::InvalidState("job has no active aria2 GID to pause".into()))?;
    state
        .aria2
        .pause(&gid, true)
        .await
        .map_err(|e| AppError::Internal(format!("aria2 pause failed: {e}")))?;
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        j.status = Status::Paused;
        j.aria2_status = Some("paused".into());
        j.manual_start = false;
        j.paused_by_rule = false;
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    if let Ok(mut live) = state.live.lock() {
        live.remove(&gid);
    }
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_dispatch();
    state.notify_poll();
    Ok(state.with_live(updated))
}

pub async fn resume_job(state: &Arc<AppState>, id: &str) -> Result<Job, AppError> {
    let job = get_job(state, id)?;
    next_status(job.status, Action::Resume)?;
    let gid = job.aria2_gid.clone();
    let now = now_epoch();
    // Serialize slot decisions with the dispatcher.
    let dispatch_guard = state.dispatch_lock.lock().await;
    let can_start = {
        let db = lock_db(&state.db)?;
        let s = db::get_settings(&db)?;
        let rules = db::list_speed_rules(&db)?;
        let stop_active =
            crate::services::bandwidth::effective_limits(now, &rules, &s).stop_downloads;
        let global_active = db::active_count(&db)?;
        let q = db::get_queue(&db, &job.queue_id)?;
        match q {
            Some(q) => {
                let queue_cap = q.max_concurrent.unwrap_or(s.max_concurrent);
                let queue_active = db::active_in_queue(&db, &q.id)?;
                // Resuming a single job is an explicit manual start: it may run
                // even while the queue itself is paused or outside its window.
                !s.queue_paused
                    && !stop_active
                    && global_active < s.max_concurrent
                    && queue_active < queue_cap
            }
            None => false,
        }
    };
    if can_start && let Some(g) = gid.as_deref() {
        match state.aria2.unpause(g).await {
            Ok(()) => {
                let updated = {
                    let db = lock_db(&state.db)?;
                    let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
                    j.status = Status::Downloading;
                    j.aria2_status = Some("active".into());
                    j.manual_start = false;
                    j.paused_by_rule = false;
                    if j.started_at.is_none() {
                        j.started_at = Some(now);
                    }
                    j.updated_at = now;
                    db::update_job(&db, &j)?;
                    j
                };
                drop(dispatch_guard);
                state.emit_job(&updated);
                state.emit_overview();
                state.notify_poll();
                state.notify_dispatch();
                return Ok(state.with_live(updated));
            }
            Err(e) => {
                // GID vanished: clear it and re-queue so the dispatcher re-submits
                // from the persisted source.
                tracing::warn!("unpause failed for job {id}: {e}; re-queueing");
                let updated = {
                    let db = lock_db(&state.db)?;
                    let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
                    j.status = Status::Queued;
                    j.aria2_gid = None;
                    j.aria2_status = None;
                    j.paused_by_rule = false;
                    j.updated_at = now;
                    db::update_job(&db, &j)?;
                    j
                };
                drop(dispatch_guard);
                state.emit_job(&updated);
                state.emit_overview();
                state.notify_dispatch();
                state.notify_poll();
                return Ok(state.with_live(updated));
            }
        }
    }
    drop(dispatch_guard);
    queue_paused_gid(state, id, gid, now)
}

fn queue_paused_gid(
    state: &Arc<AppState>,
    id: &str,
    gid: Option<String>,
    now: i64,
) -> Result<Job, AppError> {
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        next_status(j.status, Action::Resume)?;
        j.status = Status::Queued;
        j.aria2_gid = gid;
        j.manual_start = true;
        j.paused_by_rule = false;
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_dispatch();
    Ok(state.with_live(updated))
}

pub async fn cancel_job(state: &AppState, id: &str) -> Result<Job, AppError> {
    let job = get_job(state, id)?;
    next_status(job.status, Action::Cancel)?;
    if let Some(gid) = job.aria2_gid.clone() {
        let _ = state.aria2.remove(&gid, true).await;
        let _ = state.aria2.remove_result(&gid).await;
        if let Ok(mut live) = state.live.lock() {
            live.remove(&gid);
        }
    }
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        j.status = Status::Canceled;
        j.aria2_gid = None;
        j.aria2_status = None;
        j.manual_start = false;
        j.paused_by_rule = false;
        j.finished_at = Some(now);
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_dispatch();
    state.notify_poll();
    Ok(state.with_live(updated))
}

pub fn retry_job(state: &AppState, id: &str) -> Result<Job, AppError> {
    let job = get_job(state, id)?;
    next_status(job.status, Action::Retry)?;
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        j.status = Status::Queued;
        j.aria2_gid = None;
        j.aria2_status = None;
        j.error_code = None;
        j.error_message = None;
        j.started_at = None;
        j.finished_at = None;
        j.total_length = 0;
        j.completed_length = 0;
        j.seeder = false;
        j.manual_start = false;
        j.paused_by_rule = false;
        j.scheduled_at = None;
        j.repeat = None;
        j.retry_count = 0;
        let pos = db::next_position_append(&db, &j.queue_id)?;
        j.position = pos;
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_dispatch();
    state.notify_poll();
    Ok(state.with_live(updated))
}

pub fn start_now(state: &AppState, id: &str) -> Result<Job, AppError> {
    let job = get_job(state, id)?;
    next_status(job.status, Action::StartNow)?;
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        j.status = Status::Queued;
        j.scheduled_at = None;
        j.repeat = None;
        j.manual_start = true;
        j.paused_by_rule = false;
        let pos = db::next_position_prepend(&db, &j.queue_id)?;
        j.position = pos;
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_schedule();
    state.notify_dispatch();
    Ok(state.with_live(updated))
}

#[derive(Default)]
pub struct JobPatch {
    pub scheduled_at: Option<Option<i64>>,
    pub repeat: Option<Option<Repeat>>,
    pub timezone: Option<String>,
    pub dir: Option<String>,
    pub options: Option<Map<String, Value>>,
    pub queue_id: Option<String>,
}

pub fn patch_job(state: &AppState, id: &str, patch: JobPatch) -> Result<Job, AppError> {
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut j = db::get_job(&db, id)?.ok_or(AppError::NotFound)?;
        if !matches!(j.status, Status::Scheduled | Status::Queued) {
            return Err(AppError::InvalidState(format!(
                "cannot edit a job that is {}",
                j.status.as_str()
            )));
        }
        if let Some(dir) = &patch.dir {
            validate_dir(dir)?;
            j.dir = dir.clone();
        }
        if let Some(opts) = &patch.options {
            validate_options(opts)?;
            j.options = opts.clone();
        }
        if let Some(tz) = &patch.timezone {
            validate_timezone(tz)?;
            j.timezone = tz.clone();
        }
        if let Some(qid) = &patch.queue_id {
            let qid = qid.trim();
            if qid.is_empty() {
                return Err(AppError::BadRequest("queueId must not be empty".into()));
            }
            if db::get_queue(&db, qid)?.is_none() {
                return Err(AppError::BadRequest(format!("unknown queueId '{qid}'")));
            }
            if j.queue_id != qid {
                let pos = db::next_position_append(&db, qid)?;
                j.queue_id = qid.to_string();
                j.position = pos;
                j.manual_start = false;
            }
        }
        let mut scheduled = j.scheduled_at;
        let mut repeat = j.repeat;
        if let Some(sa) = patch.scheduled_at {
            match sa {
                Some(ts) if ts > now => {
                    if j.status == Status::Queued && j.aria2_gid.is_some() {
                        return Err(AppError::InvalidState(
                            "cannot schedule a queued job that already has a paused download"
                                .into(),
                        ));
                    }
                    scheduled = Some(ts);
                    j.status = Status::Scheduled;
                    j.manual_start = false;
                }
                _ => {
                    scheduled = None;
                    if j.status == Status::Scheduled {
                        j.status = Status::Queued;
                    }
                }
            }
        }
        if let Some(r) = patch.repeat {
            repeat = r;
        }
        if repeat.is_some() && scheduled.is_none() {
            return Err(AppError::BadRequest(
                "repeat requires scheduledAt to be set".into(),
            ));
        }
        if j.status == Status::Scheduled && scheduled.is_none() {
            j.status = Status::Queued;
        }
        j.scheduled_at = scheduled;
        j.repeat = repeat;
        j.updated_at = now;
        db::update_job(&db, &j)?;
        j
    };
    state.emit_job(&updated);
    state.emit_overview();
    state.notify_schedule();
    state.notify_dispatch();
    Ok(state.with_live(updated))
}

pub async fn delete_job(
    state: &AppState,
    id: &str,
    delete_files: bool,
) -> Result<Vec<String>, AppError> {
    let job = get_job(state, id)?;
    if let Some(gid) = job.aria2_gid.clone() {
        let _ = state.aria2.remove(&gid, true).await;
        let _ = state.aria2.remove_result(&gid).await;
        if let Ok(mut live) = state.live.lock() {
            live.remove(&gid);
        }
    }
    let mut deleted = Vec::new();
    if delete_files
        && let Some(name) = job.name.as_deref()
        && validate_basename(name)
    {
        let overlap = {
            let db = lock_db(&state.db)?;
            let others = db::list_jobs(&db, None)?;
            others
                .iter()
                .any(|o| o.id != job.id && o.dir == job.dir && o.name.as_deref() == Some(name))
        };
        if !overlap {
            let base = state.config.download_dir.clone();
            let path = base.join(&job.dir).join(name);
            if path.starts_with(&base) {
                for candidate in [
                    path.clone(),
                    PathBuf::from(format!("{}.aria2", path.display())),
                ] {
                    if candidate.starts_with(&base)
                        && candidate.is_file()
                        && std::fs::remove_file(&candidate).is_ok()
                    {
                        deleted.push(candidate.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    {
        let db = lock_db(&state.db)?;
        db::delete_job(&db, id)?;
    }
    state.emit_removed(id);
    state.emit_overview();
    state.notify_dispatch();
    state.notify_schedule();
    state.notify_poll();
    Ok(deleted)
}

/// Remove every completed job (optionally scoped to one queue), returning the
/// number removed and any files deleted from disk.
pub async fn clear_completed_jobs(
    state: &AppState,
    queue_id: Option<&str>,
    delete_files: bool,
) -> Result<(usize, Vec<String>), AppError> {
    let completed = {
        let db = lock_db(&state.db)?;
        if let Some(qid) = queue_id
            && db::get_queue(&db, qid)?.is_none()
        {
            return Err(AppError::NotFound);
        }
        db::list_jobs_filtered(&db, Some("completed"), queue_id)?
    };
    let mut removed = 0usize;
    let mut files_deleted = Vec::new();
    for job in completed {
        let deleted = delete_job(state, &job.id, delete_files).await?;
        removed += 1;
        files_deleted.extend(deleted);
    }
    Ok((removed, files_deleted))
}

pub async fn update_settings(
    state: &AppState,
    partial: SettingsPatch,
) -> Result<Settings, AppError> {
    let mut settings = {
        let db = lock_db(&state.db)?;
        db::get_settings(&db)?
    };
    if let Some(v) = partial.max_concurrent {
        if !(1..=64).contains(&v) {
            return Err(AppError::BadRequest(
                "maxConcurrent must be between 1 and 64".into(),
            ));
        }
        settings.max_concurrent = v;
    }
    if let Some(v) = partial.max_overall_download_limit {
        settings.max_overall_download_limit = v;
    }
    if let Some(v) = partial.max_overall_upload_limit {
        settings.max_overall_upload_limit = v;
    }
    if let Some(v) = partial.seed_time {
        settings.seed_time = v;
    }
    if let Some(v) = partial.queue_paused {
        settings.queue_paused = v;
    }
    if let Some(v) = partial.split {
        if !(1..=16).contains(&v) {
            return Err(AppError::BadRequest(
                "split must be between 1 and 16".into(),
            ));
        }
        settings.split = v;
    }
    if let Some(v) = partial.max_connection_per_server {
        if !(1..=16).contains(&v) {
            return Err(AppError::BadRequest(
                "maxConnectionPerServer must be between 1 and 16".into(),
            ));
        }
        settings.max_connection_per_server = v;
    }
    if let Some(v) = partial.max_retries {
        if v > 100 {
            return Err(AppError::BadRequest(
                "maxRetries must be between 0 and 100".into(),
            ));
        }
        settings.max_retries = v;
    }
    {
        let db = lock_db(&state.db)?;
        db::put_settings(&db, &settings)?;
    }
    apply_settings_to_aria2(state, &settings).await;
    state.notify_bandwidth();
    state.emit_overview();
    state.notify_dispatch();
    Ok(settings)
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub max_concurrent: Option<u32>,
    pub max_overall_download_limit: Option<u64>,
    pub max_overall_upload_limit: Option<u64>,
    pub seed_time: Option<u64>,
    pub queue_paused: Option<bool>,
    pub split: Option<u32>,
    pub max_connection_per_server: Option<u32>,
    /// 0 disables automatic retries; capped at 100.
    pub max_retries: Option<u32>,
}

pub async fn apply_settings_to_aria2(state: &AppState, settings: &Settings) {
    // Overall limits come from the active time-of-day rule (falling back to settings),
    // so a respawn or a settings edit never restores a limit the current window forbids.
    let effective = match lock_db(&state.db) {
        Ok(db) => match db::list_speed_rules(&db) {
            Ok(rules) => {
                crate::services::bandwidth::effective_limits(now_epoch(), &rules, settings)
            }
            Err(_) => crate::services::bandwidth::effective_limits(now_epoch(), &[], settings),
        },
        Err(_) => crate::services::bandwidth::effective_limits(now_epoch(), &[], settings),
    };
    let mut opts = Map::new();
    opts.insert(
        "max-overall-download-limit".into(),
        Value::String(effective.download_limit.to_string()),
    );
    opts.insert(
        "max-overall-upload-limit".into(),
        Value::String(effective.upload_limit.to_string()),
    );
    opts.insert(
        "seed-time".into(),
        Value::String(settings.seed_time.to_string()),
    );
    opts.insert(
        "max-concurrent-downloads".into(),
        Value::String("64".into()),
    );
    // Multi-connection downloads: aria2 defaults to one connection per server,
    // so apply both the per-download split and per-server cap globally.
    opts.insert("split".into(), Value::String(settings.split.to_string()));
    opts.insert(
        "max-connection-per-server".into(),
        Value::String(settings.max_connection_per_server.to_string()),
    );
    match state.aria2.change_global_option(&opts).await {
        Ok(()) => {
            if let Ok(mut last) = state.last_limits.lock() {
                *last = Some(effective);
            }
        }
        Err(e) => tracing::warn!("failed to apply settings to aria2: {e}"),
    }
}

/// Build the aria2 options map (kebab-case keys) for a job, including the absolute dir.
pub fn job_to_aria2_options(state: &AppState, job: &Job) -> Map<String, Value> {
    let mut opts = Map::new();
    let dir = state.config.download_dir.join(&job.dir);
    opts.insert(
        "dir".into(),
        Value::String(dir.to_string_lossy().into_owned()),
    );
    for (k, v) in &job.options {
        if let Some(aria_key) = option_to_aria2(k) {
            opts.insert(aria_key.to_string(), v.clone());
        }
    }
    // Internal per-download safety options (not client-configurable): resume
    // partial files in place and overwrite mismatched files instead of failing
    // with a duplicate-file error or creating `.1` renamed copies.
    opts.insert("continue".into(), Value::String("true".into()));
    opts.insert("allow-overwrite".into(), Value::String("true".into()));
    opts.insert("auto-file-renaming".into(), Value::String("false".into()));
    opts
}

/// Extract the persisted name from a DlStatus for DB writes.
pub fn apply_dl_progress(job: &mut Job, dl: &DlStatus, now: i64) -> bool {
    let mut changed = false;
    let total = dl.total_length();
    let completed = dl.completed_length();
    if total > 0 && job.total_length != total {
        job.total_length = total;
        changed = true;
    }
    if job.completed_length != completed {
        job.completed_length = completed;
        changed = true;
    }
    if let Some(name) = dl.display_name()
        && job.name.as_deref() != Some(name.as_str())
    {
        job.name = Some(name);
        changed = true;
    }
    let seeder = dl.is_seeder();
    if job.seeder != seeder {
        job.seeder = seeder;
        changed = true;
    }
    let st = dl.status_str();
    let ariast = if st.is_empty() {
        None
    } else {
        Some(st.to_string())
    };
    if job.aria2_status != ariast {
        job.aria2_status = ariast;
        changed = true;
    }
    if changed {
        job.updated_at = now;
    }
    changed
}

pub fn live_from_dl(dl: &DlStatus) -> LiveProgress {
    LiveProgress {
        download_speed: dl.download_speed(),
        upload_speed: dl.upload_speed(),
        connections: dl.connections(),
        seeder: dl.is_seeder(),
    }
}

pub fn read_upload_base64(path: &str) -> Result<String, AppError> {
    let bytes = std::fs::read(Path::new(path))
        .map_err(|e| AppError::Internal(format!("cannot read stored upload: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transition_table_legal_and_illegal() {
        let legal = [
            (Status::Queued, Action::Schedule, Status::Scheduled),
            (Status::Scheduled, Action::Due, Status::Queued),
            (Status::Queued, Action::Dispatch, Status::Downloading),
            (Status::Downloading, Action::Pause, Status::Paused),
            (Status::Queued, Action::Pause, Status::Paused),
            (Status::Paused, Action::Resume, Status::Queued),
            (Status::Downloading, Action::Complete, Status::Completed),
            (Status::Downloading, Action::Fail, Status::Failed),
            (Status::Scheduled, Action::StartNow, Status::Queued),
            (Status::Queued, Action::StartNow, Status::Queued),
            (Status::Failed, Action::Retry, Status::Queued),
            (Status::Canceled, Action::Retry, Status::Queued),
            (Status::Downloading, Action::Cancel, Status::Canceled),
            (Status::Paused, Action::Cancel, Status::Canceled),
        ];
        for (from, action, to) in legal {
            assert_eq!(
                next_status(from, action).unwrap(),
                to,
                "{from:?} {action:?}"
            );
        }
        let illegal = [
            (Status::Completed, Action::Cancel),
            (Status::Failed, Action::Cancel),
            (Status::Completed, Action::Retry),
            (Status::Downloading, Action::Retry),
            (Status::Paused, Action::Pause),
            (Status::Scheduled, Action::Dispatch),
            (Status::Downloading, Action::StartNow),
            (Status::Completed, Action::StartNow),
            (Status::Paused, Action::Complete),
            (Status::Queued, Action::Complete),
        ];
        for (from, action) in illegal {
            let err = next_status(from, action).unwrap_err();
            assert!(
                matches!(err, AppError::InvalidState(_)),
                "{from:?} {action:?}"
            );
        }
    }

    #[test]
    fn existing_target_state_classifies_complete_partial_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut job = Job::new_defaults("j1".into(), Kind::Uri, 1);
        job.options.insert("out".into(), json!("movie.bin"));
        job.total_length = 100;
        let path = dir.join("movie.bin");
        assert_eq!(
            existing_target_state(dir, &job, None),
            TargetFileState::Missing
        );
        std::fs::write(&path, vec![0u8; 40]).unwrap();
        assert_eq!(
            existing_target_state(dir, &job, None),
            TargetFileState::Partial
        );
        let dl: DlStatus = serde_json::from_value(json!({
            "totalLength": "100",
            "files": [{"path": path.to_string_lossy(), "length": "100"}]
        }))
        .unwrap();
        assert_eq!(
            existing_target_state(dir, &job, Some(&dl)),
            TargetFileState::Partial
        );
        std::fs::write(&path, vec![0u8; 100]).unwrap();
        assert_eq!(
            existing_target_state(dir, &job, None),
            TargetFileState::Complete(100)
        );
        assert_eq!(
            existing_target_state(dir, &job, Some(&dl)),
            TargetFileState::Complete(100)
        );
        // A file larger than the expected size is not complete; aria2 will overwrite it.
        std::fs::write(&path, vec![0u8; 150]).unwrap();
        assert_eq!(
            existing_target_state(dir, &job, None),
            TargetFileState::Partial
        );
    }

    #[test]
    fn existing_partial_requeue_needs_no_retry_budget_once() {
        let mut job = Job::new_defaults("j1".into(), Kind::Uri, 1);
        job.status = Status::Downloading;
        job.aria2_gid = Some("g1".into());
        job.total_length = 100;
        job.completed_length = 40;
        let settings = Settings::default(); // max_retries = 0
        assert!(requeue_existing_file(&mut job, &settings, 9).unwrap());
        assert_eq!(job.status, Status::Queued);
        assert_eq!(job.retry_count, 1);
        assert_eq!(job.aria2_gid, None);
        assert_eq!(job.total_length, 0);
        assert_eq!(job.completed_length, 0);
        assert_eq!(job.error_code, None);
        assert!(
            !requeue_existing_file(&mut job, &settings, 10).unwrap(),
            "the special requeue is bounded even with automatic retries disabled"
        );
    }

    #[test]
    fn dir_validation() {
        assert!(validate_dir("").is_ok());
        assert!(validate_dir("movies/action").is_ok());
        for bad in [
            "/abs", "../up", "a/../b", "a//b", "a\\b", "./a", "a/.", "c:foo",
        ] {
            assert!(validate_dir(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn options_validation() {
        let ok: Map<String, Value> =
            serde_json::from_value(json!({"out":"a.bin","maxDownloadLimit":"1000","split":4,"header":["X-A: 1"],"referer":"http://x","userAgent":"ua","seedTime":0,"selectFile":"1,3-5"})).unwrap();
        assert!(validate_options(&ok).is_ok());
        let bad: Map<String, Value> = serde_json::from_value(json!({"dir":"/etc"})).unwrap();
        assert!(validate_options(&bad).is_err());
        let bad_out: Map<String, Value> =
            serde_json::from_value(json!({"out":"../escape"})).unwrap();
        assert!(validate_options(&bad_out).is_err());
        let bad_split: Map<String, Value> =
            serde_json::from_value(json!({"split":"five"})).unwrap();
        assert!(validate_options(&bad_split).is_err());
        for bad in [
            json!({"split": 0}),
            json!({"split": 17}),
            json!({"maxConnectionPerServer": 0}),
            json!({"maxConnectionPerServer": 17}),
        ] {
            let o: Map<String, Value> = serde_json::from_value(bad).unwrap();
            assert!(validate_options(&o).is_err());
        }
        let max_conn: Map<String, Value> =
            serde_json::from_value(json!({"split": 16, "maxConnectionPerServer": "16"})).unwrap();
        assert!(validate_options(&max_conn).is_ok());
    }

    #[test]
    fn uri_validation() {
        let ok = vec![
            "https://example.com/a".to_string(),
            "http://mirror/b".to_string(),
        ];
        assert!(validate_uris(Kind::Uri, &ok).is_ok());
        assert!(validate_uris(Kind::Uri, &[]).is_err());
        assert!(validate_uris(Kind::Uri, &["file:///etc/passwd".into()]).is_err());
        assert!(validate_uris(Kind::Uri, &["ftp://host/file".into()]).is_ok());
        assert!(validate_uris(Kind::Magnet, &["magnet:?xt=urn:btih:abcdef".into()]).is_ok());
        assert!(validate_uris(Kind::Magnet, &["MAGNET:?xt=urn:btih:abcdef".into()]).is_ok());
        assert!(validate_uris(Kind::Magnet, &["magnet:?".into()]).is_err());
        assert!(validate_uris(Kind::Magnet, &["http://x".into()]).is_err());
        assert!(validate_uris(Kind::Magnet, &["magnet:?a".into(), "magnet:?b".into()]).is_err());
    }

    #[test]
    fn timezone_validation() {
        assert!(validate_timezone("Europe/Berlin").is_ok());
        assert!(validate_timezone("UTC").is_ok());
        assert!(validate_timezone("Mars/Olympus").is_err());
    }

    #[test]
    fn fail_with_retry_requeues_until_budget_exhausted() {
        let settings = Settings {
            max_retries: 1,
            ..Default::default()
        };
        let mut job = Job::new_defaults("j1".into(), Kind::Uri, 1);
        job.status = Status::Downloading;
        job.aria2_gid = Some("g1".into());
        job.started_at = Some(2);
        job.completed_length = 50;
        let out = fail_with_retry(
            &mut job,
            Some(3),
            Some("boom".into()),
            Some("error"),
            &settings,
            10,
        )
        .unwrap();
        assert_eq!(out, FailureTransition::Retried);
        assert_eq!(job.status, Status::Queued);
        assert_eq!(job.retry_count, 1);
        assert_eq!(job.aria2_gid, None);
        assert_eq!(job.aria2_status, None);
        assert_eq!(job.error_code, None);
        assert_eq!(job.error_message, None);
        assert_eq!(job.started_at, None);
        assert_eq!(job.finished_at, None);
        assert_eq!(job.completed_length, 0);

        job.status = Status::Downloading;
        job.aria2_gid = Some("g2".into());
        let out = fail_with_retry(
            &mut job,
            Some(3),
            Some("boom".into()),
            Some("error"),
            &settings,
            20,
        )
        .unwrap();
        assert_eq!(out, FailureTransition::Failed);
        assert_eq!(job.status, Status::Failed);
        assert_eq!(job.retry_count, 1);
        assert_eq!(job.error_code, Some(3));
        assert_eq!(job.error_message.as_deref(), Some("boom"));
        assert_eq!(job.finished_at, Some(20));
    }

    #[test]
    fn progress_application_detects_changes() {
        let mut job = Job::new_defaults("x".into(), Kind::Uri, 1);
        let dl: DlStatus = serde_json::from_value(json!({
            "gid":"g","status":"active","totalLength":"1000","completedLength":"500",
            "downloadSpeed":"42","connections":"3","files":[{"path":"/downloads/a.bin"}]
        }))
        .unwrap();
        assert!(apply_dl_progress(&mut job, &dl, 2));
        assert_eq!(job.total_length, 1000);
        assert_eq!(job.completed_length, 500);
        assert_eq!(job.name.as_deref(), Some("a.bin"));
        assert!(!apply_dl_progress(&mut job, &dl, 3));
        let live = live_from_dl(&dl);
        assert_eq!(live.download_speed, 42);
        assert_eq!(live.connections, 3);
    }
}
