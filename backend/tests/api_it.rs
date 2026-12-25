use ariawebui::api;
use ariawebui::aria2::gateway::Aria2Api;
use ariawebui::aria2::rpc::RpcError;
use ariawebui::models::{EffectiveLimits, Job, Queue, Settings, SpeedRule, Status};
use ariawebui::services::{bandwidth, dispatcher, jobs as job_service, poller, scheduler};
use ariawebui::state::AppState;
use ariawebui::testing::{FakeAria2, FakeCall};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

struct TestEnv {
    state: Arc<AppState>,
    fake: FakeAria2,
    app: Router,
    _tmp: TempDir,
}

impl TestEnv {
    async fn new() -> Self {
        Self::new_inner(true).await
    }

    /// Fresh DB without resuming the default queue (queues are stopped by default).
    async fn new_paused_default() -> Self {
        Self::new_inner(false).await
    }

    async fn new_inner(resume_default: bool) -> Self {
        Self::new_inner_stall(resume_default, 60).await
    }

    async fn new_inner_stall(resume_default: bool, stall_timeout_secs: u64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        let download_dir = tmp.path().join("downloads");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&download_dir).unwrap();
        let conn = Connection::open(config_dir.join("app.db")).unwrap();
        ariawebui::db::migrate(&conn).unwrap();
        ariawebui::db::seed_settings(&conn, 3).unwrap();
        let mut config = ariawebui::config::Config::for_test(config_dir, download_dir, 6800);
        config.poll_interval_ms = 20;
        config.stall_timeout_secs = stall_timeout_secs;
        let fake = FakeAria2::new();
        let state = AppState::new(conn, Arc::new(fake.clone()) as Arc<dyn Aria2Api>, config);
        if resume_default {
            // Legacy tests assume the default queue dispatches automatically; the
            // dedicated stopped-by-default tests use `new_paused_default`.
            let db = ariawebui::errors::lock_db(&state.db).unwrap();
            let mut q = ariawebui::db::get_queue(&db, "default").unwrap().unwrap();
            q.paused = false;
            ariawebui::db::update_queue(&db, &q).unwrap();
        }
        let app = api::build_router(state.clone());
        Self {
            state,
            fake,
            app,
            _tmp: tmp,
        }
    }

    async fn req(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        self.req_headers(method, path, body, &[]).await
    }

    async fn req_headers(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        let mut b = Request::builder().method(method.clone()).uri(path);
        let mut has_ct = false;
        for (k, v) in extra {
            if k.eq_ignore_ascii_case("content-type") {
                has_ct = true;
            }
            b = b.header(*k, *v);
        }
        let body = match body {
            Some(v) => {
                if !has_ct {
                    b = b.header("content-type", "application/json");
                }
                Body::from(v.to_string())
            }
            None => {
                if matches!(
                    method,
                    Method::POST | Method::PUT | Method::PATCH | Method::DELETE
                ) && !has_ct
                {
                    b = b.header("content-type", "application/json");
                }
                Body::empty()
            }
        };
        let resp = self
            .app
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value, headers)
    }

    async fn create_uri(&self, uris: Vec<&str>) -> Job {
        let (st, v, _) = self
            .req(
                Method::POST,
                "/api/jobs",
                Some(json!({"kind":"uri","uris":uris})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        serde_json::from_value(v).unwrap()
    }

    async fn create_uri_full(&self, body: Value) -> (StatusCode, Value) {
        let (st, v, _) = self.req(Method::POST, "/api/jobs", Some(body)).await;
        (st, v)
    }

    async fn dispatch(&self) {
        dispatcher::dispatch_loop(&self.state).await;
    }

    async fn poll(&self) {
        poller::poll_once(&self.state).await;
    }

    async fn job(&self, id: &str) -> Job {
        let (st, v, _) = self.req(Method::GET, "/api/jobs", None).await;
        assert_eq!(st, StatusCode::OK);
        let arr: Vec<Job> = serde_json::from_value(v).unwrap();
        arr.into_iter().find(|j| j.id == id).expect("job in list")
    }

    async fn db_job(&self, id: &str) -> Job {
        let db = ariawebui::errors::lock_db(&self.state.db).unwrap();
        ariawebui::db::get_job(&db, id).unwrap().expect("job in db")
    }

    async fn set_setting(&self, body: Value) {
        let (st, v, _) = self.req(Method::PUT, "/api/settings", Some(body)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

fn norm_path(s: &str) -> String {
    s.replace('\\', "/").trim_end_matches('/').to_string()
}

fn fake_context(p: &Path) -> String {
    norm_path(&p.to_string_lossy())
}

#[tokio::test]
async fn live_progress_events_and_completion() {
    let env = TestEnv::new().await;
    let job = env.create_uri(vec!["http://example.com/file.bin"]).await;
    assert_eq!(job.status, Status::Queued);
    assert_eq!(job.position, 1);

    env.dispatch().await;
    let j = env.job(&job.id).await;
    assert_eq!(j.status, Status::Downloading);
    assert_eq!(env.fake.active_gids(), vec!["gid1"]);
    // add options include absolute dir under downloads
    match &env.fake.add_calls()[0] {
        FakeCall::AddUri { uris, opts } => {
            assert_eq!(uris, &vec!["http://example.com/file.bin".to_string()]);
            assert_eq!(
                norm_path(opts["dir"].as_str().unwrap()),
                fake_context(&env.state.config.download_dir)
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    // progress update via poller
    env.fake.set_progress("gid1", 1000, 250, 512, 4);
    env.poll().await;
    let (st, v, _) = env.req(Method::GET, "/api/jobs", None).await;
    assert_eq!(st, StatusCode::OK);
    let arr = v.as_array().unwrap();
    let j = arr.iter().find(|x| x["id"] == job.id.as_str()).unwrap();
    assert_eq!(j["totalLength"], 1000);
    assert_eq!(j["completedLength"], 250);
    assert_eq!(j["downloadSpeed"], 512);
    assert_eq!(j["connections"], 4);
    assert_eq!(j["seeder"], false);
    assert_eq!(j["name"], "file.bin");

    let ov = env.req(Method::GET, "/api/overview", None).await.1;
    assert_eq!(ov["downloadSpeed"], 512);
    assert_eq!(ov["active"], 1);

    env.fake.complete("gid1", 1000);
    env.poll().await;
    let j = env.job(&job.id).await;
    assert_eq!(j.status, Status::Completed);
    assert_eq!(j.completed_length, 1000);
    assert!(j.finished_at.is_some());
    // live fields are absent from JSON after completion
    let (_, v, _) = env.req(Method::GET, "/api/jobs", None).await;
    let raw = &v.as_array().unwrap()[0];
    assert!(raw.get("downloadSpeed").is_none());
    assert_eq!(raw["status"], "completed");
}

#[tokio::test]
async fn errors_are_recorded_and_retry_resubmits() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxRetries": 0})).await;
    let job = env.create_uri(vec!["http://example.com/missing.bin"]).await;
    env.dispatch().await;
    env.fake.fail("gid1", 3, "Resource not found");
    env.poll().await;
    let j = env.job(&job.id).await;
    assert_eq!(j.status, Status::Failed);
    assert_eq!(j.error_code, Some(3));
    assert_eq!(j.error_message.as_deref(), Some("Resource not found"));

    let history = env
        .req(Method::GET, "/api/jobs?status=history", None)
        .await
        .1;
    assert_eq!(history.as_array().unwrap().len(), 1);
    let active = env
        .req(Method::GET, "/api/jobs?status=active", None)
        .await
        .1;
    assert_eq!(active.as_array().unwrap().len(), 0);

    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/retry", job.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let retried: Job = serde_json::from_value(v).unwrap();
    assert_eq!(retried.status, Status::Queued);
    assert!(retried.error_message.is_none());
    assert_eq!(env.db_job(&job.id).await.aria2_gid, None);

    env.dispatch().await;
    let j = env.job(&job.id).await;
    assert_eq!(j.status, Status::Downloading);
    assert_eq!(env.fake.active_gids(), vec!["gid2"]);

    // cancel a download -> forceRemove + removeResult, gid cleared, history
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/cancel", job.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let canceled: Job = serde_json::from_value(v).unwrap();
    assert_eq!(canceled.status, Status::Canceled);
    assert_eq!(env.db_job(&job.id).await.aria2_gid, None);
    let calls = env.fake.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, FakeCall::Remove { gid, force: true } if gid == "gid2"))
    );
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, FakeCall::RemoveResult { gid } if gid == "gid2"))
    );
    assert!(env.fake.active_gids().is_empty());
}

#[tokio::test]
async fn duplicate_existing_file_completes_or_resumes_instead_of_failing() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxRetries": 0})).await;

    // A complete file on disk: aria2's duplicate-file error finishes the job.
    let complete_path = env.state.config.download_dir.join("existing-complete.bin");
    std::fs::write(&complete_path, vec![1u8; 100]).unwrap();
    let complete = env
        .create_uri(vec!["http://example.com/existing-complete.bin"])
        .await;
    env.dispatch().await;
    match &env.fake.add_calls()[0] {
        FakeCall::AddUri { opts, .. } => {
            assert_eq!(opts["allow-overwrite"], "true");
            assert_eq!(opts["auto-file-renaming"], "false");
            assert_eq!(opts["continue"], "true");
        }
        other => panic!("unexpected {other:?}"),
    }
    env.fake.set_progress("gid1", 100, 100, 0, 0);
    env.fake
        .fail("gid1", 13, "File exists, but a control file does not exist");
    env.poll().await;
    let done = env.job(&complete.id).await;
    assert_eq!(done.status, Status::Completed);
    assert_eq!(done.total_length, 100);
    assert_eq!(done.completed_length, 100);
    assert_eq!(done.error_code, None);
    assert_eq!(done.aria2_gid, None);

    // A partial file on disk: requeue (even with auto-retry disabled) and
    // resubmit with the in-place resume/overwrite options.
    let partial_path = env.state.config.download_dir.join("existing-partial.bin");
    std::fs::write(&partial_path, vec![2u8; 40]).unwrap();
    let partial = env
        .create_uri(vec!["http://example.com/existing-partial.bin"])
        .await;
    env.dispatch().await;
    let gid = env.db_job(&partial.id).await.aria2_gid.unwrap();
    env.fake.set_progress(&gid, 100, 40, 0, 0);
    env.fake
        .fail(&gid, 13, "File exists, but a control file does not exist");
    env.poll().await;
    let queued = env.db_job(&partial.id).await;
    assert_eq!(queued.status, Status::Queued);
    assert_eq!(queued.retry_count, 1);
    assert_eq!(queued.aria2_gid, None);
    assert_eq!(queued.error_code, None);
    assert_eq!(queued.error_message, None);

    env.dispatch().await;
    assert_eq!(env.job(&partial.id).await.status, Status::Downloading);
    match env.fake.add_calls().into_iter().last().unwrap() {
        FakeCall::AddUri { opts, .. } => {
            assert_eq!(opts["allow-overwrite"], "true");
            assert_eq!(opts["auto-file-renaming"], "false");
            assert_eq!(opts["continue"], "true");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn auto_retry_failed_download_up_to_max_retries() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxRetries": 2})).await;
    let job = env.create_uri(vec!["http://example.com/auto.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.fake.active_gids(), vec!["gid1"]);

    for (gid, expected_retry) in [("gid1", 1), ("gid2", 2)] {
        env.fake.fail(gid, 3, "temporary failure");
        env.poll().await;
        let row = env.db_job(&job.id).await;
        assert_eq!(row.status, Status::Queued);
        assert_eq!(row.retry_count, expected_retry);
        assert_eq!(row.aria2_gid, None);
        assert_eq!(row.error_code, None);
        assert_eq!(row.error_message, None);
        assert_eq!(row.finished_at, None);
        assert_eq!(row.completed_length, 0);
        env.dispatch().await;
        assert_eq!(env.job(&job.id).await.status, Status::Downloading);
    }

    // Retry budget exhausted: the third failure stays failed with its error.
    env.fake.fail("gid3", 3, "permanent failure");
    env.poll().await;
    let failed = env.job(&job.id).await;
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.error_code, Some(3));
    assert_eq!(failed.error_message.as_deref(), Some("permanent failure"));
    assert_eq!(env.db_job(&job.id).await.retry_count, 2);
    assert_eq!(env.fake.active_gids(), Vec::<String>::new());

    // Manual retry resets the automatic budget.
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/retry", job.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let retried: Job = serde_json::from_value(v).unwrap();
    assert_eq!(retried.status, Status::Queued);
    assert_eq!(env.db_job(&job.id).await.retry_count, 0);
}

#[tokio::test]
async fn stalled_download_is_removed_and_auto_retried() {
    let env = TestEnv::new_inner_stall(true, 0).await;
    env.set_setting(json!({"maxRetries": 1})).await;
    let job = env.create_uri(vec!["http://example.com/slow.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.fake.active_gids(), vec!["gid1"]);

    // First zero-speed poll: stall timeout elapsed -> force-remove + retry.
    env.poll().await;
    let row = env.db_job(&job.id).await;
    assert_eq!(row.status, Status::Queued);
    assert_eq!(row.retry_count, 1);
    assert_eq!(row.aria2_gid, None);
    assert!(env.fake.active_gids().is_empty());
    let calls = env.fake.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, FakeCall::Remove { gid, force: true } if gid == "gid1"))
    );
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, FakeCall::RemoveResult { gid } if gid == "gid1"))
    );

    env.dispatch().await;
    assert_eq!(env.fake.active_gids(), vec!["gid2"]);
    env.poll().await;
    let failed = env.job(&job.id).await;
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.error_message.as_deref(), Some("download stalled"));
    assert_eq!(env.db_job(&job.id).await.retry_count, 1);
    assert!(env.fake.active_gids().is_empty());
}

#[tokio::test]
async fn dispatch_add_failure_marks_failed() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxRetries": 0})).await;
    let job = env.create_uri(vec!["http://example.com/a.bin"]).await;
    env.fake.fail_next_add(RpcError::Aria2 {
        code: 1,
        message: "bad uri".into(),
    });
    env.dispatch().await;
    let j = env.job(&job.id).await;
    assert_eq!(j.status, Status::Failed);
    assert_eq!(j.error_code, Some(1));
    assert!(j.error_message.unwrap().contains("bad uri"));
}

#[tokio::test]
async fn pause_resume_with_slots_and_queued_with_gid_cancel() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 1})).await;

    let j1 = env.create_uri(vec!["http://example.com/1.bin"]).await;
    let j2 = env.create_uri(vec!["http://example.com/2.bin"]).await;
    let j3 = env.create_uri(vec!["http://example.com/3.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j2.id).await.status, Status::Queued);
    assert_eq!(env.fake.active_gids(), vec!["gid1"]);

    // Pause running job -> paused, frees the slot.
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/pause", j1.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let p: Job = serde_json::from_value(v).unwrap();
    assert_eq!(p.status, Status::Paused);
    assert_eq!(p.total_length, 0);
    let row = env.db_job(&j1.id).await;
    assert_eq!(row.aria2_gid.as_deref(), Some("gid1"));
    assert_eq!(row.status, Status::Paused);
    assert_eq!(env.fake.waiting_gids(), vec!["gid1"]);
    // forcePause was used
    assert!(
        env.fake
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::Pause { gid, force: true } if gid == "gid1"))
    );

    // Dispatcher starts next queued job in the freed slot.
    env.dispatch().await;
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j3.id).await.status, Status::Queued);
    assert_eq!(env.fake.active_gids(), vec!["gid2"]);

    // Resume j1 with no free slot -> queued, keeps paused GID.
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/resume", j1.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r: Job = serde_json::from_value(v).unwrap();
    assert_eq!(r.status, Status::Queued);
    let row = env.db_job(&j1.id).await;
    assert_eq!(row.aria2_gid.as_deref(), Some("gid1"));
    // Dispatching with no slot must not unpause it.
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    assert_eq!(env.fake.waiting_gids(), vec!["gid1"]);

    // Cancel queued-with-gid must forceRemove + removeResult that paused GID.
    env.fake.clear_calls();
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/cancel", j1.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let c: Job = serde_json::from_value(v).unwrap();
    assert_eq!(c.status, Status::Canceled);
    assert_eq!(env.db_job(&j1.id).await.aria2_gid, None);
    let calls = env.fake.calls();
    assert!(
        calls
            .iter()
            .any(|x| matches!(x, FakeCall::Remove { gid, force: true } if gid == "gid1"))
    );
    assert!(
        calls
            .iter()
            .any(|x| matches!(x, FakeCall::RemoveResult { gid } if gid == "gid1"))
    );
    assert!(env.fake.waiting_gids().is_empty());

    // Complete j2, dispatcher unpauses queued-with-gid j3? j3 has no gid yet; starts it.
    env.fake.complete("gid2", 100);
    env.poll().await;
    env.dispatch().await;
    assert_eq!(env.job(&j2.id).await.status, Status::Completed);
    assert_eq!(env.job(&j3.id).await.status, Status::Downloading);

    // Now pause j3, resume j2? j2 completed cannot.
    // Resume flow with free slot: complete j3 first, then create j4, pause it, resume.
    let j4 = env.create_uri(vec!["http://example.com/4.bin"]).await;
    env.fake.complete("gid3", 100);
    env.poll().await;
    env.dispatch().await;
    assert_eq!(env.job(&j4.id).await.status, Status::Downloading);
    let (st, _, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/pause", j4.id), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/resume", j4.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r: Job = serde_json::from_value(v).unwrap();
    assert_eq!(r.status, Status::Downloading);
    assert!(env.fake.active_gids().contains(&"gid4".to_string()));
    assert!(
        env.fake
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::Unpause { gid } if gid == "gid4"))
    );
}

#[tokio::test]
async fn queue_order_and_global_pause() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 1})).await;
    let a = env.create_uri(vec!["http://example.com/a.bin"]).await;
    let b = env.create_uri(vec!["http://example.com/b.bin"]).await;
    let c = env.create_uri(vec!["http://example.com/c.bin"]).await;
    env.dispatch().await;
    // Order endpoint must be a permutation of all queued ids {b, c}.
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queue/order",
            Some(json!({"ids":[c.id, b.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queue/order",
            Some(json!({"ids":[c.id, b.id, a.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST); // a is downloading, not queued
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queue/order",
            Some(json!({"ids":[b.id, c.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queue/order",
            Some(json!({"ids":[c.id, b.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Pause the queue globally: finishing the running job must not start another.
    let (st, v, _) = env.req(Method::POST, "/api/queue/pause", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s: Settings = serde_json::from_value(v).unwrap();
    assert!(s.queue_paused);
    env.fake.complete("gid1", 100);
    env.poll().await;
    env.dispatch().await;
    assert_eq!(env.job(&a.id).await.status, Status::Completed);
    assert_eq!(env.job(&c.id).await.status, Status::Queued);
    assert_eq!(env.job(&b.id).await.status, Status::Queued);
    assert!(env.fake.active_gids().is_empty());

    // Resume the queue: first by position is c (we reordered).
    let (st, _, _) = env.req(Method::POST, "/api/queue/resume", None).await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&c.id).await.status, Status::Downloading);
    assert_eq!(env.job(&b.id).await.status, Status::Queued);

    // Increasing maxConcurrent to 2 lets b start too.
    env.set_setting(json!({"maxConcurrent": 2})).await;
    env.dispatch().await;
    assert_eq!(env.job(&b.id).await.status, Status::Downloading);
    let c_dir_opts = env.fake.add_calls();
    assert_eq!(c_dir_opts.len(), 3);
}

#[tokio::test]
async fn start_now_prepends_and_scheduled_job_fires() {
    let env = TestEnv::new().await;
    let now = job_service::now_epoch();
    let q = env.create_uri(vec!["http://example.com/q.bin"]).await;
    let (st, v) = env
        .create_uri_full(json!({
            "kind":"uri","uris":["http://example.com/s.bin"],
            "scheduledAt": now + 100, "timezone":"Europe/Berlin"
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let s: Job = serde_json::from_value(v).unwrap();
    assert_eq!(s.status, Status::Scheduled);
    assert_eq!(s.scheduled_at, Some(now + 100));
    assert_eq!(s.timezone, "Europe/Berlin");

    // start-now on scheduled clears schedule, queues at front.
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/start-now", s.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let sn: Job = serde_json::from_value(v).unwrap();
    assert_eq!(sn.status, Status::Queued);
    assert!(sn.scheduled_at.is_none());
    assert!(sn.position < q.position);

    // New scheduled one-off: fire_due promotes it.
    let (_, v) = env
        .create_uri_full(json!({
            "kind":"uri","uris":["http://example.com/t.bin"],
            "options":{"out":"t.bin"},
            "scheduledAt": now + 50
        }))
        .await;
    let s2: Job = serde_json::from_value(v).unwrap();
    scheduler::fire_due(&env.state, now + 49).await;
    assert_eq!(env.job(&s2.id).await.status, Status::Scheduled);
    scheduler::fire_due(&env.state, now + 51).await;
    let after = env.job(&s2.id).await;
    assert_eq!(after.status, Status::Queued);
    assert_eq!(after.scheduled_at, None);
}

#[tokio::test]
async fn repeating_template_fires_once_and_advances() {
    let env = TestEnv::new().await;
    let now = job_service::now_epoch();
    let sa = now + 40;
    let (st, v) = env
        .create_uri_full(json!({
            "kind":"uri","uris":["http://example.com/r.bin"],
            "scheduledAt": sa, "repeat":"daily", "timezone":"Europe/Berlin"
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let t: Job = serde_json::from_value(v).unwrap();
    assert_eq!(t.repeat, Some(ariawebui::models::Repeat::Daily));

    // fire 3 days late: only one child, template advanced into the future.
    scheduler::fire_due(&env.state, sa + 3 * 86_400 + 10).await;
    let tpl = env.job(&t.id).await;
    assert_eq!(tpl.status, Status::Scheduled);
    assert!(tpl.scheduled_at.unwrap() > sa + 3 * 86_400 + 10);
    assert_eq!(
        tpl.scheduled_at.unwrap() - t.scheduled_at.unwrap(),
        4 * 86_400
    );

    let all = env
        .req(Method::GET, "/api/jobs?status=queued", None)
        .await
        .1;
    let arr = all.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["uris"][0], "http://example.com/r.bin");
    assert_eq!(arr[0]["repeat"], Value::Null);

    // Firing again at the same instant must not duplicate.
    scheduler::fire_due(&env.state, sa + 3 * 86_400 + 10).await;
    let all = env
        .req(Method::GET, "/api/jobs?status=queued", None)
        .await
        .1;
    assert_eq!(all.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn patch_validation_and_edits() {
    let env = TestEnv::new().await;
    let now = job_service::now_epoch();
    let (_, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/p.bin"],"scheduledAt": now + 100}),
        )
        .await;
    let j: Job = serde_json::from_value(v).unwrap();

    // Patch schedule to another future time.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", j.id),
            Some(json!({"scheduledAt": now + 300, "repeat":"weekly", "timezone":"UTC"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let p: Job = serde_json::from_value(v).unwrap();
    assert_eq!(p.scheduled_at, Some(now + 300));
    assert_eq!(p.repeat, Some(ariawebui::models::Repeat::Weekly));
    assert_eq!(p.status, Status::Scheduled);

    // Patch scheduledAt into the past -> queued immediately, repeat cleared required.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", j.id),
            Some(json!({"scheduledAt": now - 5, "repeat": null})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let p: Job = serde_json::from_value(v).unwrap();
    assert_eq!(p.status, Status::Queued);
    assert_eq!(p.scheduled_at, None);
    assert_eq!(p.repeat, None);

    // repeat without scheduledAt -> 400
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", j.id),
            Some(json!({"repeat":"daily"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // queued job can still be patched (dir/options); once downloading -> 409.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", j.id),
            Some(json!({"dir":"movies","options":{"out":"p.bin"}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let p: Job = serde_json::from_value(v).unwrap();
    assert_eq!(p.dir, "movies");
    assert_eq!(p.options["out"], "p.bin");
    env.dispatch().await;
    assert_eq!(env.job(&j.id).await.status, Status::Downloading);
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", j.id),
            Some(json!({"dir":"other"})),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["error"]["code"], "invalid_state");
    // Pausing uses dir movies in the add options.
    match &env.fake.add_calls()[0] {
        FakeCall::AddUri { opts, .. } => {
            assert_eq!(
                norm_path(opts["dir"].as_str().unwrap()),
                fake_context(&env.state.config.download_dir.join("movies"))
            );
            assert_eq!(opts["out"], "p.bin");
        }
        _ => panic!(),
    }
}

#[tokio::test]
async fn validation_errors_and_not_found() {
    let env = TestEnv::new().await;
    let cases = vec![
        json!({"kind":"uri","uris":[]}),
        json!({"kind":"uri","uris":["file:///etc/passwd"]}),
        json!({"kind":"magnet","uris":["http://example.com/x"]}),
        json!({"kind":"uri","uris":["http://example.com/x"],"dir":"../escape"}),
        json!({"kind":"uri","uris":["http://example.com/x"],"dir":"/abs"}),
        json!({"kind":"uri","uris":["http://example.com/x"],"options":{"dir":"/etc"}}),
        json!({"kind":"uri","uris":["http://example.com/x"],"options":{"out":"../x"}}),
        json!({"kind":"uri","uris":["http://example.com/x"],"scheduledAt": job_service::now_epoch() + 100, "repeat":"hourly"}),
        json!({"kind":"uri","uris":["http://example.com/x"],"repeat":"daily"}),
        json!({"kind":"uri","uris":["http://example.com/x"],"timezone":"Not/AZone"}),
        json!({"kind":"torrent","uris":[]}),
    ];
    for body in cases {
        let (st, v) = env.create_uri_full(body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "body {body} -> {v}");
        assert_eq!(v["error"]["code"], "bad_request", "body {body}");
    }
    let (st, v, _) = env.req(Method::POST, "/api/jobs/nope/pause", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["code"], "not_found");

    // invalid state transition: cancel a completed job -> 409
    let j = env.create_uri(vec!["http://example.com/x"]).await;
    env.dispatch().await;
    env.fake.complete("gid1", 5);
    env.poll().await;
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/cancel", j.id), None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["error"]["code"], "invalid_state");
    let (st, _, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/retry", j.id), None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Unknown option key
    let (st, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/x"],"options":{"allowOverwrite":true}}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("allowOverwrite")
    );
}

#[tokio::test]
async fn settings_apply_live_and_persist() {
    let env = TestEnv::new().await;
    let (st, v, _) = env.req(Method::GET, "/api/settings", None).await;
    assert_eq!(st, StatusCode::OK);
    let s: Settings = serde_json::from_value(v).unwrap();
    assert_eq!(s.max_concurrent, 3);
    assert_eq!(s.max_overall_download_limit, 0);
    assert_eq!(s.seed_time, 0);
    assert_eq!(s.split, 5);
    assert_eq!(s.max_connection_per_server, 5);
    assert_eq!(s.max_retries, 3);
    assert!(!s.queue_paused);

    let (st, v, _) = env
        .req(
            Method::PUT,
            "/api/settings",
            Some(json!({"maxConcurrent": 5, "maxOverallDownloadLimit": 1000000, "maxOverallUploadLimit": 500, "seedTime": 10, "split": 8, "maxConnectionPerServer": 12, "maxRetries": 7})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s: Settings = serde_json::from_value(v).unwrap();
    assert_eq!(s.max_concurrent, 5);
    assert_eq!(s.max_overall_download_limit, 1000000);
    assert_eq!(s.split, 8);
    assert_eq!(s.max_connection_per_server, 12);
    assert_eq!(s.max_retries, 7);
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "1000000");
    assert_eq!(opts["max-overall-upload-limit"], "500");
    assert_eq!(opts["seed-time"], "10");
    assert_eq!(opts["max-concurrent-downloads"], "64");
    assert_eq!(opts["split"], "8");
    assert_eq!(opts["max-connection-per-server"], "12");

    for bad in [
        json!({"maxConcurrent": 0}),
        json!({"split": 0}),
        json!({"split": 17}),
        json!({"maxConnectionPerServer": 0}),
        json!({"maxConnectionPerServer": 17}),
        json!({"maxRetries": 101}),
    ] {
        let (st, _, _) = env.req(Method::PUT, "/api/settings", Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Persisted in SQLite.
    let persisted = {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        ariawebui::db::get_settings(&db).unwrap()
    };
    assert_eq!(persisted.max_concurrent, 5);
    assert_eq!(persisted.seed_time, 10);
    assert_eq!(persisted.split, 8);
    assert_eq!(persisted.max_connection_per_server, 12);
    assert_eq!(persisted.max_retries, 7);
}

#[tokio::test]
async fn aria2_restart_request_notifies_supervisor() {
    let env = TestEnv::new().await;
    let (st, v, _) = env
        .req(Method::POST, "/api/aria2/restart", Some(json!({})))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    let notified = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        env.state.aria2_restart.notified(),
    )
    .await;
    assert!(notified.is_ok(), "restart should notify the supervisor");

    env.state
        .shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (st, v, _) = env
        .req(Method::POST, "/api/aria2/restart", Some(json!({})))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["code"], "invalid_state");
}

#[tokio::test]
async fn multipart_upload_torrent_and_metalink() {
    let env = TestEnv::new().await;
    let boundary = "----TestBoundary123";
    let torrent = b"d4:infod4:name4:testee";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\ntorrent\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"dir\"\r\n\r\ntv\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.torrent\"\r\nContent-Type: application/x-bittorrent\r\n\r\n").as_bytes());
    body.extend_from_slice(torrent);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/jobs")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let job: Job = serde_json::from_value(v).unwrap();
    assert_eq!(job.kind, ariawebui::models::Kind::Torrent);
    assert_eq!(job.dir, "tv");
    assert_eq!(job.name.as_deref(), Some("test.torrent"));
    let stored = env
        .state
        .config
        .uploads_dir()
        .join(format!("{}.torrent", job.id));
    assert_eq!(std::fs::read(&stored).unwrap(), torrent);
    env.dispatch().await;
    assert!(env.fake.add_calls().iter().any(|c| matches!(c, FakeCall::AddTorrent { opts } if opts["dir"].as_str().unwrap().ends_with("tv"))));
    assert_eq!(env.job(&job.id).await.status, Status::Downloading);

    // Invalid torrent bytes -> 400.
    let body2 = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\ntorrent\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"bad.torrent\"\r\n\r\nnotbencode\r\n--{boundary}--\r\n"
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/jobs")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body2))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Metalink upload works.
    let metalink = b"<?xml version=\"1.0\"?><metalink><files/></metalink>";
    let mut body3 = Vec::new();
    body3.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\nmetalink\r\n"
        )
        .as_bytes(),
    );
    body3.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.metalink\"\r\n\r\n").as_bytes());
    body3.extend_from_slice(metalink);
    body3.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/jobs")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body3))
        .unwrap();
    let resp = env.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let job: Job = serde_json::from_value(v).unwrap();
    assert_eq!(job.kind, ariawebui::models::Kind::Metalink);
    env.dispatch().await;
    assert!(
        env.fake
            .add_calls()
            .iter()
            .any(|c| matches!(c, FakeCall::AddMetalink { .. }))
    );
}

#[tokio::test]
async fn delete_job_and_optional_files() {
    let env = TestEnv::new().await;
    let j = env.create_uri(vec!["http://example.com/d.bin"]).await;
    env.dispatch().await;
    env.fake.complete("gid1", 10);
    env.poll().await;
    let j = env.job(&j.id).await;
    let file = env.state.config.download_dir.join("d.bin");
    std::fs::write(&file, b"data").unwrap();

    // Overlapping job with same name/dir prevents deletion.
    let mut dup = j.clone();
    dup.id = "dup".into();
    dup.status = Status::Queued;
    dup.aria2_gid = None;
    {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        ariawebui::db::insert_job(&db, &dup).unwrap();
    }
    let (st, v, _) = env
        .req(
            Method::DELETE,
            &format!("/api/jobs/{}?deleteFiles=true", j.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["filesDeleted"].as_array().unwrap().len(), 0);
    assert!(file.exists());
    // duplicate row affected only by using job1 row delete? job1 removed, dup remains.
    let (st, _, _) = env.req(Method::GET, "/api/jobs", None).await;
    assert_eq!(st, StatusCode::OK);

    // Delete dup? name same; file still exists but other jobs none => delete.
    let (st, v, _) = env
        .req(Method::DELETE, "/api/jobs/dup?deleteFiles=true", None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["filesDeleted"].as_array().unwrap().len(), 1);
    assert!(!file.exists());
}

#[tokio::test]
async fn clear_completed_jobs_scoped_to_queue_and_optional_files() {
    let env = TestEnv::new().await;

    // Completed job in the default queue.
    let done = env.create_uri(vec!["http://example.com/done.bin"]).await;
    env.dispatch().await;
    env.fake.complete("gid1", 10);
    env.poll().await;
    let done = env.job(&done.id).await;
    assert_eq!(done.status, Status::Completed);
    let done_file = env.state.config.download_dir.join("done.bin");
    std::fs::write(&done_file, b"done").unwrap();

    // Completed job in another queue.
    let night = create_queue(&env, json!({"name": "Night"})).await;
    let (st, v) = env
        .create_uri_full(json!({
            "kind": "uri",
            "uris": ["http://example.com/other.bin"],
            "queueId": night.id,
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let other: Job = serde_json::from_value(v).unwrap();
    env.dispatch().await;
    let other = env.job(&other.id).await;
    assert_eq!(other.status, Status::Downloading);
    let gid = env.db_job(&other.id).await.aria2_gid.expect("other gid");
    env.fake.complete(&gid, 10);
    env.poll().await;
    let other = env.job(&other.id).await;
    assert_eq!(other.status, Status::Completed);
    let other_file = env.state.config.download_dir.join("other.bin");
    std::fs::write(&other_file, b"other").unwrap();

    // Queued job in the default queue must not be touched.
    let queued = env.create_uri(vec!["http://example.com/queued.bin"]).await;
    assert_eq!(queued.status, Status::Queued);

    // Clear completed in the default queue, deleting files.
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/jobs/clear-completed",
            Some(json!({"queueId": "default", "deleteFiles": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["removed"], 1);
    assert_eq!(v["filesDeleted"].as_array().unwrap().len(), 1);
    assert!(!done_file.exists());
    assert!(other_file.exists());
    let (_, v, _) = env.req(Method::GET, "/api/jobs", None).await;
    let arr: Vec<Job> = serde_json::from_value(v).unwrap();
    assert!(!arr.iter().any(|j| j.id == done.id));
    assert!(arr.iter().any(|j| j.id == queued.id));
    assert!(arr.iter().any(|j| j.id == other.id));

    // Clear the other queue while keeping files.
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/jobs/clear-completed",
            Some(json!({"queueId": night.id, "deleteFiles": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["removed"], 1);
    assert!(v["filesDeleted"].as_array().unwrap().is_empty());
    assert!(other_file.exists());
    let arr: Vec<Job> = {
        let (_, v, _) = env.req(Method::GET, "/api/jobs", None).await;
        serde_json::from_value(v).unwrap()
    };
    assert!(!arr.iter().any(|j| j.id == other.id));

    // Unknown queue is 404.
    let (st, _, _) = env
        .req(
            Method::POST,
            "/api/jobs/clear-completed",
            Some(json!({"queueId": "nope"})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn csrf_guard_requires_json_or_multipart() {
    let env = TestEnv::new().await;

    // health is open
    let (st, v, _) = env.req(Method::GET, "/api/health", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["aria2"]["version"], "1.37.0");

    // State-changing requests without a JSON/multipart content type are rejected.
    for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
        let (st, v, _) = env
            .req_headers(
                method.clone(),
                "/api/queue/pause",
                None,
                &[("content-type", "text/plain")],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{method} {v}");
        assert_eq!(v["error"]["code"], "bad_request");
    }

    // A JSON content type passes the guard and reaches the handler.
    let (st, _, _) = env
        .req(Method::POST, "/api/queue/pause", Some(json!({})))
        .await;
    assert_eq!(st, StatusCode::OK);

    // SSE is open and emits the initial snapshot.
    let resp = env
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
}

#[tokio::test]
async fn api_and_sse_are_open_without_auth() {
    let env = TestEnv::new().await;
    let (st, _, _) = env.req(Method::GET, "/api/jobs", None).await;
    assert_eq!(st, StatusCode::OK);
    let resp = env
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
}

fn utc_now_minute() -> (i64, u8) {
    use chrono::{Datelike, Timelike};
    let now = chrono::Utc::now();
    (
        (now.hour() * 60 + now.minute()) as i64,
        now.weekday().num_days_from_sunday() as u8,
    )
}

fn closed_window_schedule() -> Value {
    let (minute, _) = utc_now_minute();
    let start = (minute + 120) % 1440;
    let end = (minute + 180) % 1440;
    json!({"startMinute": start, "endMinute": end, "days": [0, 1, 2, 3, 4, 5, 6], "timezone": "UTC"})
}

fn always_open_schedule() -> Value {
    json!({"startMinute": 0, "endMinute": 1440, "days": [0, 1, 2, 3, 4, 5, 6], "timezone": "UTC"})
}

/// Create a queue and resume it, for tests focused on dispatch/scheduling.
/// (The API itself creates queues stopped; dedicated tests assert that.)
async fn create_queue(env: &TestEnv, body: Value) -> Queue {
    let (st, v, _) = env.req(Method::POST, "/api/queues", Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let mut q: Queue = serde_json::from_value(v).unwrap();
    if q.paused {
        let (st, v, _) = env
            .req(Method::POST, &format!("/api/queues/{}/resume", q.id), None)
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        q = serde_json::from_value(v).unwrap();
    }
    q
}

#[tokio::test]
async fn queues_crud_validation_and_order() {
    let env = TestEnv::new().await;
    let (st, v, _) = env.req(Method::GET, "/api/queues", None).await;
    assert_eq!(st, StatusCode::OK);
    let list: Vec<Queue> = serde_json::from_value(v).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "default");
    assert_eq!(list[0].name, "Default");
    assert_eq!(list[0].position, 0);
    assert!(list[0].open_now);
    assert!(list[0].schedule.is_none());
    assert_eq!(list[0].stats.active, 0);
    assert_eq!(list[0].stats.waiting, 0);
    assert_eq!(list[0].stats.stopped, 0);

    let sched = always_open_schedule();
    let night = create_queue(
        &env,
        json!({"name": "  Night  ", "maxConcurrent": 2, "schedule": sched}),
    )
    .await;
    assert_eq!(night.name, "Night");
    assert_eq!(night.max_concurrent, Some(2));
    assert_eq!(night.position, 1);
    assert!(night.open_now);
    assert!(night.next_change_at.is_some());
    let ns = night.schedule.as_ref().unwrap();
    assert_eq!(ns.start_minute, 0);
    assert_eq!(ns.end_minute, 1440);
    assert_eq!(ns.days, vec![0, 1, 2, 3, 4, 5, 6]);

    // Duplicate names are case-insensitive -> 409.
    let (st, _, _) = env
        .req(Method::POST, "/api/queues", Some(json!({"name": "night"})))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Validation errors -> 400.
    for bad in [
        json!({"name": ""}),
        json!({"name": "x".repeat(65)}),
        json!({"name": "cap0", "maxConcurrent": 0}),
        json!({"name": "cap65", "maxConcurrent": 65}),
        json!({"name": "badwin", "schedule": {"startMinute": 10, "endMinute": 10, "days": [1], "timezone": "UTC"}}),
        json!({"name": "badday", "schedule": {"startMinute": 0, "endMinute": 10, "days": [], "timezone": "UTC"}}),
        json!({"name": "badday2", "schedule": {"startMinute": 0, "endMinute": 10, "days": [7], "timezone": "UTC"}}),
        json!({"name": "badtz", "schedule": {"startMinute": 0, "endMinute": 10, "days": [1], "timezone": "Not/AZone"}}),
        json!({"name": "badmin", "schedule": {"startMinute": -1, "endMinute": 10, "days": [1], "timezone": "UTC"}}),
    ] {
        let (st, v, _) = env
            .req(Method::POST, "/api/queues", Some(bad.clone()))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} -> {v}");
    }

    // PATCH rename, reset cap to inherit, clear schedule; duplicate rename 409.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/queues/{}", night.id),
            Some(json!({"name": "Late", "maxConcurrent": null, "schedule": null})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let patched: Queue = serde_json::from_value(v).unwrap();
    assert_eq!(patched.name, "Late");
    assert_eq!(patched.max_concurrent, None);
    assert!(patched.schedule.is_none());
    assert!(patched.next_change_at.is_none());
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/queues/{}", night.id),
            Some(json!({"name": "default"})),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/queues/{}", night.id),
            Some(json!({"maxConcurrent": 0})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = env
        .req(
            Method::PATCH,
            "/api/queues/default",
            Some(json!({"name": "Main"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, v, _) = env.req(Method::GET, "/api/queues", None).await;
    let list: Vec<Queue> = serde_json::from_value(v).unwrap();
    assert_eq!(list[0].id, "default");
    assert_eq!(list[0].name, "Main");

    // Pause / resume.
    let (st, v, _) = env
        .req(
            Method::POST,
            &format!("/api/queues/{}/pause", night.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let q: Queue = serde_json::from_value(v).unwrap();
    assert!(q.paused);
    assert!(!q.open_now);
    let (st, v, _) = env
        .req(
            Method::POST,
            &format!("/api/queues/{}/resume", night.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let q: Queue = serde_json::from_value(v).unwrap();
    assert!(!q.paused);
    assert!(q.open_now);

    // Reorder: permutation of all queue ids only.
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queues/order",
            Some(json!({"ids": [night.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queues/order",
            Some(json!({"ids": [night.id, night.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queues/order",
            Some(json!({"ids": [night.id.clone(), "default".to_string()]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, v, _) = env.req(Method::GET, "/api/queues", None).await;
    let list: Vec<Queue> = serde_json::from_value(v).unwrap();
    assert_eq!(list[0].id, night.id);
    assert_eq!(list[0].position, 0);
    assert_eq!(list[1].id, "default");
    assert_eq!(list[1].position, 1);

    assert_eq!(StatusCode::NOT_FOUND, {
        let (st, _, _) = env
            .req(
                Method::PATCH,
                "/api/queues/does-not-exist",
                Some(json!({"name": "x"})),
            )
            .await;
        st
    });
}

#[tokio::test]
async fn jobs_in_queues_and_delete_with_move() {
    let env = TestEnv::new().await;
    let night = create_queue(&env, json!({"name": "Night"})).await;
    let day = create_queue(&env, json!({"name": "Day"})).await;

    let (st, v) = env
        .create_uri_full(json!({
            "kind": "uri",
            "uris": ["http://example.com/n1.bin"],
            "queueId": night.id
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let n1: Job = serde_json::from_value(v).unwrap();
    assert_eq!(n1.queue_id, night.id);
    assert_eq!(n1.position, 1);

    // Unknown queueId -> 400.
    let (st, _) = env
        .create_uri_full(json!({
            "kind": "uri",
            "uris": ["http://example.com/x.bin"],
            "queueId": "nope"
        }))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let n2 = env.create_uri(vec!["http://example.com/n2.bin"]).await;
    assert_eq!(n2.queue_id, "default");
    // Move a queued job into night: appends per-queue position.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", n2.id),
            Some(json!({"queueId": night.id})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let moved: Job = serde_json::from_value(v).unwrap();
    assert_eq!(moved.queue_id, night.id);
    assert_eq!(moved.position, 2);

    // Unknown queueId on patch -> 400.
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", n2.id),
            Some(json!({"queueId": "nope"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Scheduled job can move too; its schedule is preserved.
    let now = job_service::now_epoch();
    let (_, v) = env
        .create_uri_full(json!({
            "kind": "uri",
            "uris": ["http://example.com/s.bin"],
            "scheduledAt": now + 200
        }))
        .await;
    let sch: Job = serde_json::from_value(v).unwrap();
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/jobs/{}", sch.id),
            Some(json!({"queueId": night.id})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let sch2: Job = serde_json::from_value(v).unwrap();
    assert_eq!(sch2.status, Status::Scheduled);
    assert_eq!(sch2.queue_id, night.id);

    // GET /api/jobs?queueId= filters.
    let (st, v, _) = env
        .req(
            Method::GET,
            &format!("/api/jobs?queueId={}", night.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let filtered: Vec<Job> = serde_json::from_value(v).unwrap();
    assert_eq!(filtered.len(), 3);
    assert!(filtered.iter().all(|j| j.queue_id == night.id));

    // Per-queue order: permutation of that queue's queued ids only.
    let queued_ids: Vec<String> = filtered
        .iter()
        .filter(|j| j.status == Status::Queued)
        .map(|j| j.id.clone())
        .collect();
    assert_eq!(queued_ids.len(), 2);
    let reversed: Vec<String> = queued_ids.iter().rev().cloned().collect();
    let (st, _, _) = env
        .req(
            Method::PUT,
            &format!("/api/queues/{}/order", night.id),
            Some(json!({"ids": reversed})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // Wrong ids (includes scheduled job) -> 400.
    let (st, _, _) = env
        .req(
            Method::PUT,
            &format!("/api/queues/{}/order", night.id),
            Some(json!({"ids": [sch2.id.clone(), queued_ids[0].clone()]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Default alias only accepts default queue queued jobs.
    let day_job = env.create_uri(vec!["http://example.com/d.bin"]).await;
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queue/order",
            Some(json!({"ids": [queued_ids[0].clone(), day_job.id]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Deleting a non-empty queue requires a valid, different moveTo.
    let (st, _, _) = env
        .req(Method::DELETE, &format!("/api/queues/{}", night.id), None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _, _) = env
        .req(
            Method::DELETE,
            &format!("/api/queues/{}?moveTo=nope", night.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _, _) = env
        .req(
            Method::DELETE,
            &format!("/api/queues/{}?moveTo={}", night.id, night.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Default queue can never be deleted.
    let (st, _, _) = env.req(Method::DELETE, "/api/queues/default", None).await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, v, _) = env
        .req(
            Method::DELETE,
            &format!("/api/queues/{}?moveTo={}", night.id, day.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v, _) = env
        .req(Method::GET, &format!("/api/jobs?queueId={}", day.id), None)
        .await;
    let moved_jobs: Vec<Job> = serde_json::from_value(v).unwrap();
    assert_eq!(moved_jobs.len(), 3);
    let mut positions: Vec<i64> = moved_jobs.iter().map(|j| j.position).collect();
    positions.sort_unstable();
    assert_eq!(positions, vec![1, 2, 3]);
    assert!(moved_jobs.iter().all(|j| j.queue_id == day.id));
    let (_, v, _) = env.req(Method::GET, "/api/queues", None).await;
    let queues: Vec<Queue> = serde_json::from_value(v).unwrap();
    assert!(!queues.iter().any(|q| q.id == night.id));

    // Empty queue can be deleted without moveTo.
    let empty = create_queue(&env, json!({"name": "Empty"})).await;
    let (st, _, _) = env
        .req(Method::DELETE, &format!("/api/queues/{}", empty.id), None)
        .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn queues_sse_events_emit_on_change_only() {
    let env = TestEnv::new().await;
    let mut rx = env.state.events.subscribe();
    let q = create_queue(&env, json!({"name": "Night"})).await;
    // Drain until we see the queues frame for creation.
    let mut saw = false;
    while let Ok(ev) = rx.try_recv() {
        if let ariawebui::events::Event::Queues { queues } = ev {
            assert!(queues.iter().any(|x| x.id == q.id));
            saw = true;
        }
    }
    assert!(saw, "queue creation must emit a queues frame");

    // Idle emit_overview/emit_queues with no changes stays silent.
    env.state.emit_overview();
    while rx.try_recv().is_ok() {}
    env.state.emit_overview();
    env.state.emit_queues();
    assert!(rx.try_recv().is_err(), "idle queue state must not emit");
}

#[tokio::test]
async fn dispatcher_multi_queue_caps_order_and_pause() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 2})).await;
    let q1 = create_queue(&env, json!({"name": "Q1", "maxConcurrent": 1})).await;
    let q2 = create_queue(&env, json!({"name": "Q2", "maxConcurrent": 1})).await;

    let a1 = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/a1.bin"],"queueId": q1.id}),
        )
        .await
        .1;
    let a1: Job = serde_json::from_value(a1).unwrap();
    let a2 = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/a2.bin"],"queueId": q1.id}),
        )
        .await
        .1;
    let a2: Job = serde_json::from_value(a2).unwrap();
    let b1 = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/b1.bin"],"queueId": q2.id}),
        )
        .await
        .1;
    let b1: Job = serde_json::from_value(b1).unwrap();

    // Earlier queue has priority but each queue's cap of 1 is respected.
    env.dispatch().await;
    assert_eq!(env.job(&a1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&a2.id).await.status, Status::Queued);
    assert_eq!(env.job(&b1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&a1.id).await.queue_id, q1.id);
    assert_eq!(env.fake.active_gids().len(), 2);

    // Completing a1 frees q1's slot and starts a2, not another queue.
    env.fake.complete("gid1", 100);
    env.poll().await;
    env.dispatch().await;
    assert_eq!(env.job(&a1.id).await.status, Status::Completed);
    assert_eq!(env.job(&a2.id).await.status, Status::Downloading);

    // Pause q1: running a2 keeps going, but no new starts in q1.
    let (st, _, _) = env
        .req(Method::POST, &format!("/api/queues/{}/pause", q1.id), None)
        .await;
    assert_eq!(st, StatusCode::OK);

    // Global cap wins over per-queue caps.
    env.set_setting(json!({"maxConcurrent": 1})).await;
    // q2 currently downloading b1 via gid3; a2 is downloading too now, so a new
    // dispatch with maxConcurrent=1 should not start anything else.
    let more = env
        .create_uri_full(json!({"kind":"uri","uris":["http://example.com/c.bin"],"queueId": q2.id}))
        .await
        .1;
    let more: Job = serde_json::from_value(more).unwrap();
    env.dispatch().await;
    assert_eq!(env.job(&more.id).await.status, Status::Queued);
}

#[tokio::test]
async fn dispatcher_queue_order_and_closed_window() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 1})).await;
    let first = create_queue(&env, json!({"name": "First"})).await;
    let second = create_queue(&env, json!({"name": "Second"})).await;
    let jf = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/f.bin"],"queueId": first.id}),
        )
        .await
        .1;
    let jf: Job = serde_json::from_value(jf).unwrap();
    let js = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/s.bin"],"queueId": second.id}),
        )
        .await
        .1;
    let js: Job = serde_json::from_value(js).unwrap();
    // Reverse queue order: second now wins the single global slot.
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queues/order",
            Some(json!({"ids": [second.id.clone(), first.id.clone(), "default".to_string()]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&js.id).await.status, Status::Downloading);
    assert_eq!(env.job(&jf.id).await.status, Status::Queued);

    // Closed window queue blocks starts.
    let closed = create_queue(
        &env,
        json!({"name": "Closed", "maxConcurrent": 1, "schedule": closed_window_schedule()}),
    )
    .await;
    assert!(!closed.open_now);
    let jc = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/c.bin"],"queueId": closed.id}),
        )
        .await
        .1;
    let jc: Job = serde_json::from_value(jc).unwrap();
    env.fake.complete("gid1", 10);
    env.poll().await;
    // maxConcurrent=1; next queue by order is second (no more work), first has jf
    // and closed has jc. Put closed before first to prove it is skipped.
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/queues/order",
            Some(json!({"ids": [closed.id.clone(), second.id.clone(), first.id.clone(), "default".to_string()]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&jc.id).await.status, Status::Queued);
    assert_eq!(env.job(&jf.id).await.status, Status::Downloading);
    assert_eq!(env.fake.active_gids(), vec!["gid2"]);

    // Clearing the window via PATCH lets queued work start after notify.
    // (Use a fresh closed queue with no running work in this assertion's scope.)
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/queues/{}", closed.id),
            Some(json!({"schedule": null})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn speed_rules_apply_effective_and_survive_settings_and_respawn() {
    let env = TestEnv::new().await;
    // Fallback settings.
    env.set_setting(json!({
        "maxOverallDownloadLimit": 12345,
        "maxOverallUploadLimit": 678
    }))
    .await;
    assert_eq!(
        env.fake.last_global_options()["max-overall-download-limit"],
        "12345"
    );

    // Always-matching rule.
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "Always",
                "startMinute": 0,
                "endMinute": 1440,
                "days": [0, 1, 2, 3, 4, 5, 6],
                "timezone": "UTC",
                "downloadLimit": 1000000,
                "uploadLimit": 50000
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rule: SpeedRule = serde_json::from_value(v).unwrap();
    assert!(rule.enabled);
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "1000000");
    assert_eq!(opts["max-overall-upload-limit"], "50000");
    let ov = env.req(Method::GET, "/api/overview", None).await.1;
    assert_eq!(ov["effectiveDownloadLimit"], 1000000);
    assert_eq!(ov["effectiveUploadLimit"], 50000);
    let active: EffectiveLimits = serde_json::from_value(
        env.req(Method::GET, "/api/speed-rules/active", None)
            .await
            .1,
    )
    .unwrap();
    assert_eq!(active.download_limit, 1000000);
    assert_eq!(active.upload_limit, 50000);
    assert_eq!(active.rule_id.as_deref(), Some(rule.id.as_str()));

    // Editing fallback settings must not overwrite the matched rule's limits.
    env.set_setting(json!({"maxOverallDownloadLimit": 999}))
        .await;
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "1000000");
    assert_eq!(opts["max-overall-upload-limit"], "50000");
    let ov = env.req(Method::GET, "/api/overview", None).await.1;
    assert_eq!(ov["effectiveDownloadLimit"], 1000000);

    // Simulated respawn reconcile path: apply_settings_to_aria2 keeps rule limits.
    let settings = {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        ariawebui::db::get_settings(&db).unwrap()
    };
    job_service::apply_settings_to_aria2(&env.state, &settings).await;
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "1000000");
    assert_eq!(opts["max-overall-upload-limit"], "50000");

    // Downloads carry per-job maxDownloadLimit unaffected by the global rule.
    let (_, v) = env
        .create_uri_full(json!({
            "kind": "uri",
            "uris": ["http://example.com/limited.bin"],
            "options": {"maxDownloadLimit": "2048"}
        }))
        .await;
    let _j: Job = serde_json::from_value(v).unwrap();
    env.dispatch().await;
    match &env.fake.add_calls()[0] {
        FakeCall::AddUri { opts, .. } => {
            assert_eq!(opts["max-download-limit"], "2048");
        }
        other => panic!("unexpected {other:?}"),
    }

    // Disabling the rule immediately restores the fallback (999).
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/speed-rules/{}", rule.id),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "999");
    assert_eq!(opts["max-overall-upload-limit"], "678");
    let ov = env.req(Method::GET, "/api/overview", None).await.1;
    assert_eq!(ov["effectiveDownloadLimit"], 999);
    let active: EffectiveLimits = serde_json::from_value(
        env.req(Method::GET, "/api/speed-rules/active", None)
            .await
            .1,
    )
    .unwrap();
    assert_eq!(active.rule_id, None);

    // PATCH fallback setting while no rule matches applies immediately.
    env.set_setting(json!({"maxOverallDownloadLimit": 4321}))
        .await;
    assert_eq!(
        env.fake.last_global_options()["max-overall-download-limit"],
        "4321"
    );

    // Rule order: first enabled matching rule wins.
    let (_, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/speed-rules/{}", rule.id),
            Some(json!({"enabled": true, "downloadLimit": 1000, "uploadLimit": 10})),
        )
        .await;
    let _rule_a: SpeedRule = serde_json::from_value(v).unwrap();
    let (_, v, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "Second",
                "startMinute": 0,
                "endMinute": 1440,
                "days": [0, 1, 2, 3, 4, 5, 6],
                "timezone": "UTC",
                "downloadLimit": 2000,
                "uploadLimit": 20
            })),
        )
        .await;
    let rule_b: SpeedRule = serde_json::from_value(v).unwrap();
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/speed-rules/order",
            Some(json!({"ids": [rule_b.id.clone(), rule.id.clone()]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        env.fake.last_global_options()["max-overall-download-limit"],
        "2000"
    );
    let active: EffectiveLimits = serde_json::from_value(
        env.req(Method::GET, "/api/speed-rules/active", None)
            .await
            .1,
    )
    .unwrap();
    assert_eq!(active.rule_id.as_deref(), Some(rule_b.id.as_str()));

    // Delete restores fallback.
    let (st, _, _) = env
        .req(
            Method::DELETE,
            &format!("/api/speed-rules/{}", rule_b.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        env.fake.last_global_options()["max-overall-download-limit"],
        "1000"
    );
}

#[tokio::test]
async fn stop_downloads_rule_pauses_blocks_and_resumes() {
    let env = TestEnv::new().await;
    let j1 = env.create_uri(vec!["http://example.com/one.bin"]).await;
    let j2 = env.create_uri(vec!["http://example.com/two.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.fake.active_gids().len(), 2);

    // Creating an always-matching stop rule immediately pauses running downloads.
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "Quiet hours",
                "startMinute": 0,
                "endMinute": 1440,
                "days": [0, 1, 2, 3, 4, 5, 6],
                "timezone": "UTC",
                "downloadLimit": 0,
                "uploadLimit": 0,
                "stopDownloads": true
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rule: SpeedRule = serde_json::from_value(v).unwrap();
    assert!(rule.stop_downloads);
    assert_eq!(env.job(&j1.id).await.status, Status::Paused);
    assert_eq!(env.job(&j2.id).await.status, Status::Paused);
    assert!(env.fake.active_gids().is_empty());
    let ov = env.req(Method::GET, "/api/overview", None).await.1;
    assert_eq!(ov["effectiveStopDownloads"], true);
    let active: EffectiveLimits = serde_json::from_value(
        env.req(Method::GET, "/api/speed-rules/active", None)
            .await
            .1,
    )
    .unwrap();
    assert!(active.stop_downloads);
    assert_eq!(active.rule_id.as_deref(), Some(rule.id.as_str()));

    // Queued work is held, and an explicit resume cannot start while stopped.
    let j3 = env.create_uri(vec!["http://example.com/three.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.job(&j3.id).await.status, Status::Queued);
    assert!(env.fake.active_gids().is_empty());
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/resume", j1.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    env.dispatch().await;
    assert!(env.fake.active_gids().is_empty());

    // Ending the window re-queues rule-paused jobs; dispatch resumes them.
    let (st, v, _) = env
        .req(
            Method::PATCH,
            &format!("/api/speed-rules/{}", rule.id),
            Some(json!({"stopDownloads": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let rule: SpeedRule = serde_json::from_value(v).unwrap();
    assert!(!rule.stop_downloads);
    assert_eq!(env.job(&j2.id).await.status, Status::Queued);
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j3.id).await.status, Status::Downloading);
    assert_eq!(env.fake.active_gids().len(), 3);
}

#[tokio::test]
async fn speed_rule_validation_and_non_matching_rule() {
    let env = TestEnv::new().await;
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "Bad",
                "startMinute": 10,
                "endMinute": 10,
                "days": [1],
                "timezone": "UTC"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    for bad in [
        json!({"name": "x", "startMinute": -1, "endMinute": 10, "days": [1], "timezone": "UTC"}),
        json!({"name": "x", "startMinute": 0, "endMinute": 1441, "days": [1], "timezone": "UTC"}),
        json!({"name": "x", "startMinute": 0, "endMinute": 10, "days": [], "timezone": "UTC"}),
        json!({"name": "x", "startMinute": 0, "endMinute": 10, "days": [1, 7], "timezone": "UTC"}),
        json!({"name": "x", "startMinute": 0, "endMinute": 10, "days": [1], "timezone": "Bad/Zone"}),
        json!({"name": "x", "startMinute": 0, "endMinute": 10, "days": [1], "timezone": "UTC", "downloadLimit": -5}),
        json!({"name": "", "startMinute": 0, "endMinute": 10, "days": [1], "timezone": "UTC"}),
    ] {
        let (st, v, _) = env
            .req(Method::POST, "/api/speed-rules", Some(bad.clone()))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad} -> {v}");
    }

    // A rule that never matches (today excluded) leaves fallback in place.
    let (_, today) = utc_now_minute();
    let other_days: Vec<u8> = (0..7u8).filter(|d| *d != today).collect();
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "OtherDays",
                "startMinute": 0,
                "endMinute": 1440,
                "days": other_days,
                "timezone": "UTC",
                "downloadLimit": 777,
                "uploadLimit": 77
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rule: SpeedRule = serde_json::from_value(v).unwrap();
    assert_eq!(
        env.req(Method::GET, "/api/overview", None).await.1["effectiveDownloadLimit"],
        0
    );
    // Duplicate name -> 409.
    let (st, _, _) = env
        .req(
            Method::POST,
            "/api/speed-rules",
            Some(json!({
                "name": "otherdays",
                "startMinute": 0,
                "endMinute": 1440,
                "days": [0,1,2,3,4,5,6],
                "timezone": "UTC"
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Invalid reorder -> 400.
    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/speed-rules/order",
            Some(json!({"ids": []})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // PATCH validation + unknown id.
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/speed-rules/{}", rule.id),
            Some(json!({"startMinute": 0, "endMinute": 0})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = env
        .req(
            Method::PATCH,
            "/api/speed-rules/nope",
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = env.req(Method::DELETE, "/api/speed-rules/nope", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn closed_queue_job_with_gid_is_not_unpaused_by_reconcile() {
    let env = TestEnv::new().await;
    let closed = create_queue(
        &env,
        json!({"name": "ClosedGid", "schedule": closed_window_schedule()}),
    )
    .await;
    let (_, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/g.bin"],"queueId": closed.id}),
        )
        .await;
    let job: Job = serde_json::from_value(v).unwrap();
    // Simulate a queued job that holds a paused GID in aria2.
    {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        let mut j = ariawebui::db::get_job(&db, &job.id).unwrap().unwrap();
        j.status = Status::Queued;
        j.aria2_gid = Some("paused-gid".into());
        ariawebui::db::update_job(&db, &j).unwrap();
    }
    let now = job_service::now_epoch();
    let dl: ariawebui::aria2::gateway::DlStatus = serde_json::from_value(json!({
        "gid": "paused-gid", "status": "paused"
    }))
    .unwrap();
    let out = ariawebui::services::reconcile::plan_reconcile(
        &[
            ariawebui::db::get_job(&ariawebui::errors::lock_db(&env.state.db).unwrap(), &job.id)
                .unwrap()
                .unwrap(),
        ],
        &[],
        &[dl],
        &[],
        &Settings::default(),
        now,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].status, Status::Queued);
    assert_eq!(out[0].aria2_gid.as_deref(), Some("paused-gid"));
    env.dispatch().await;
    assert_eq!(env.job(&job.id).await.status, Status::Queued);
    assert!(env.fake.waiting_gids().is_empty());
}

#[tokio::test]
async fn run_dispatcher_wakes_on_notify_and_starts_work() {
    use std::time::Duration;
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 1})).await;
    let closed = create_queue(
        &env,
        json!({"name": "WaitClosed", "schedule": closed_window_schedule()}),
    )
    .await;
    let (_, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/w.bin"],"queueId": closed.id}),
        )
        .await;
    let job: Job = serde_json::from_value(v).unwrap();

    let handle = tokio::spawn(dispatcher::run_dispatcher(env.state.clone()));
    // Let it settle into the notify wait with the queue closed.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(env.job(&job.id).await.status, Status::Queued);

    // Opening the window mutates the queue and notifies the dispatcher.
    let (st, _, _) = env
        .req(
            Method::PATCH,
            &format!("/api/queues/{}", closed.id),
            Some(json!({"schedule": null})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.state.notify_dispatch();
    let mut started = false;
    for _ in 0..100 {
        if env.job(&job.id).await.status == Status::Downloading {
            started = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    handle.abort();
    assert!(started, "dispatcher must start queued work after notify");
}

#[tokio::test]
async fn bandwidth_applier_only_calls_aria2_when_pair_changes() {
    let env = TestEnv::new().await;
    // First application sets last_limits.
    bandwidth::apply_effective_limits(&env.state).await;
    let before = env
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, FakeCall::ChangeGlobalOption(_)))
        .count();
    let changed = bandwidth::apply_effective_limits(&env.state).await;
    assert!(!changed);
    let after = env
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, FakeCall::ChangeGlobalOption(_)))
        .count();
    assert_eq!(before, after);

    // Changing the fallback settings in the DB changes the effective pair on next apply.
    {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        let mut s = ariawebui::db::get_settings(&db).unwrap();
        s.max_overall_download_limit = 4242;
        ariawebui::db::put_settings(&db, &s).unwrap();
    }
    let before = env
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, FakeCall::ChangeGlobalOption(_)))
        .count();
    let changed = bandwidth::apply_effective_limits(&env.state).await;
    assert!(changed);
    let after = env
        .fake
        .calls()
        .iter()
        .filter(|c| matches!(c, FakeCall::ChangeGlobalOption(_)))
        .count();
    assert_eq!(before + 1, after);
    let last = env.fake.last_global_options();
    assert_eq!(last["max-overall-download-limit"], "4242");
    // The bandwidth watcher only touches the two overall-limit keys.
    assert!(last.get("seed-time").is_none());
    assert!(last.get("max-concurrent-downloads").is_none());
    // Applying again with the same pair is a no-op.
    assert!(!bandwidth::apply_effective_limits(&env.state).await);
}

#[tokio::test]
async fn queues_stopped_by_default_and_manual_job_start_override() {
    let env = TestEnv::new_paused_default().await;
    let (st, v, _) = env.req(Method::GET, "/api/queues", None).await;
    assert_eq!(st, StatusCode::OK);
    let list: Vec<Queue> = serde_json::from_value(v).unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].paused, "fresh default queue must be stopped");
    assert!(!list[0].open_now);

    // New queues are created stopped too.
    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/queues",
            Some(json!({"name": "Created"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let created: Queue = serde_json::from_value(v).unwrap();
    assert!(created.paused, "new queues must start stopped");
    assert!(!created.open_now);

    let j1 = env.create_uri(vec!["http://example.com/manual1.bin"]).await;
    let j2 = env.create_uri(vec!["http://example.com/manual2.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    assert_eq!(env.job(&j2.id).await.status, Status::Queued);
    assert!(env.fake.active_gids().is_empty());

    // Explicitly starting one job runs only that job while the queue stays stopped.
    let (st, v, _) = env
        .req(
            Method::POST,
            &format!("/api/jobs/{}/start-now", j2.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    env.dispatch().await;
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    assert_eq!(env.fake.active_gids().len(), 1);
    assert!(
        !env.db_job(&j2.id).await.manual_start,
        "flag consumed on dispatch"
    );
    let q = {
        let (_, v, _) = env.req(Method::GET, "/api/queues", None).await;
        let list: Vec<Queue> = serde_json::from_value(v).unwrap();
        list.into_iter().find(|q| q.id == "default").unwrap()
    };
    assert!(q.paused, "starting one job must not resume the queue");

    // Stopping one job never touches the queue.
    let (st, _, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/pause", j2.id), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(env.job(&j2.id).await.status, Status::Paused);

    // Resume of a single paused job works while its queue is stopped.
    let (st, v, _) = env
        .req(Method::POST, &format!("/api/jobs/{}/resume", j2.id), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let resumed: Job = serde_json::from_value(v).unwrap();
    assert_eq!(resumed.status, Status::Downloading);
    assert!(env.fake.active_gids().contains(&"gid1".to_string()));

    // Global queue pause still wins over a manual start.
    env.set_setting(json!({"maxConcurrent": 3})).await;
    let (st, _, _) = env.req(Method::POST, "/api/queue/pause", None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = env
        .req(
            Method::POST,
            &format!("/api/jobs/{}/start-now", j1.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(
        env.job(&j1.id).await.status,
        Status::Queued,
        "global pause blocks manual starts"
    );
    let (st, _, _) = env.req(Method::POST, "/api/queue/resume", None).await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Downloading);
}

#[tokio::test]
async fn stop_all_pauses_active_downloads_and_clears_manual_starts() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 2})).await;
    let j1 = env.create_uri(vec!["http://example.com/s1.bin"]).await;
    let j2 = env.create_uri(vec!["http://example.com/s2.bin"]).await;
    let j3 = env.create_uri(vec!["http://example.com/s3.bin"]).await;
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j3.id).await.status, Status::Queued);

    // Mark the waiting job as an explicit manual start before stopping all.
    let (st, v, _) = env
        .req(
            Method::POST,
            &format!("/api/jobs/{}/start-now", j3.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(env.db_job(&j3.id).await.manual_start);

    let (st, v, _) = env
        .req(
            Method::POST,
            "/api/queues/default/stop-all",
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["stopped"], 2);

    assert_eq!(env.job(&j1.id).await.status, Status::Paused);
    assert_eq!(env.job(&j2.id).await.status, Status::Paused);
    assert_eq!(env.job(&j3.id).await.status, Status::Queued);
    assert!(!env.db_job(&j3.id).await.manual_start);
    assert!(env.fake.active_gids().is_empty());

    let (_, v, _) = env.req(Method::GET, "/api/queues", None).await;
    let list: Vec<Queue> = serde_json::from_value(v).unwrap();
    let q = list.iter().find(|q| q.id == "default").unwrap();
    assert!(q.paused);
    assert_eq!(q.stats.active, 0);

    // Nothing restarts automatically after stop-all.
    env.dispatch().await;
    assert_eq!(env.job(&j3.id).await.status, Status::Queued);
    assert_eq!(env.job(&j1.id).await.status, Status::Paused);
    assert!(env.fake.active_gids().is_empty());

    // Unknown queue is a 404.
    let (st, _, _) = env
        .req(Method::POST, "/api/queues/nope/stop-all", Some(json!({})))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn manual_job_start_works_for_closed_window_queue_and_respects_caps() {
    let env = TestEnv::new().await;
    env.set_setting(json!({"maxConcurrent": 1})).await;
    let closed = create_queue(
        &env,
        json!({"name": "ClosedManual", "schedule": closed_window_schedule()}),
    )
    .await;
    let (st, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/cm1.bin"],"queueId": closed.id}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let j1: Job = serde_json::from_value(v).unwrap();
    let (_, v) = env
        .create_uri_full(
            json!({"kind":"uri","uris":["http://example.com/cm2.bin"],"queueId": closed.id}),
        )
        .await;
    let j2: Job = serde_json::from_value(v).unwrap();

    // Normal dispatch leaves closed-window work queued.
    env.dispatch().await;
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    assert!(env.fake.active_gids().is_empty());

    // Manual start runs the requested job despite the closed window, but the
    // global cap (1) still prevents a second manual job from starting.
    let (st, _, _) = env
        .req(
            Method::POST,
            &format!("/api/jobs/{}/start-now", j2.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    let (st, _, _) = env
        .req(
            Method::POST,
            &format!("/api/jobs/{}/start-now", j1.id),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    env.dispatch().await;
    assert_eq!(env.job(&j2.id).await.status, Status::Downloading);
    assert_eq!(env.job(&j1.id).await.status, Status::Queued);
    assert_eq!(env.fake.active_gids().len(), 1);
    assert!(!closed.open_now);
}

#[tokio::test]
async fn magnet_accepts_uppercase_and_survives_followed_by_handoff() {
    use ariawebui::aria2::gateway::DlStatus;
    let env = TestEnv::new().await;
    let (st, v) = env
        .create_uri_full(json!({
            "kind": "magnet",
            "uris": ["MAGNET:?xt=urn:btih:abcdef0123456789"]
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let job: Job = serde_json::from_value(v).unwrap();

    env.dispatch().await;
    let meta_gid = env.db_job(&job.id).await.aria2_gid.expect("metadata gid");
    env.fake.set_followed_by(&meta_gid, "followed-torrent");

    // Target is not visible yet: keep the metadata GID and do not fail/requeue.
    env.poll().await;
    let pending = env.job(&job.id).await;
    assert_eq!(pending.status, Status::Downloading);
    assert_eq!(
        env.db_job(&job.id).await.aria2_gid.as_deref(),
        Some(meta_gid.as_str())
    );

    // Once aria2 exposes the followed download, the job adopts its GID/progress.
    let target: DlStatus = serde_json::from_value(json!({
        "gid": "followed-torrent",
        "status": "active",
        "totalLength": "1000",
        "completedLength": "250",
        "downloadSpeed": "50",
        "connections": "2",
        "files": [{"path": "/downloads/movie.mkv"}]
    }))
    .unwrap();
    env.fake.add_dl(target);
    env.poll().await;
    let moved = env.job(&job.id).await;
    assert_eq!(moved.status, Status::Downloading);
    assert_eq!(moved.total_length, 1000);
    assert_eq!(moved.completed_length, 250);
    assert_eq!(moved.download_speed, Some(50));
    assert_eq!(moved.connections, Some(2));
    assert_eq!(
        env.db_job(&job.id).await.aria2_gid.as_deref(),
        Some("followed-torrent")
    );

    // Completion clears the tracked GID.
    env.fake.complete("followed-torrent", 1000);
    env.poll().await;
    let done = env.job(&job.id).await;
    assert_eq!(done.status, Status::Completed);
    assert_eq!(done.completed_length, 1000);
    assert_eq!(env.db_job(&job.id).await.aria2_gid, None);

    // A stopped metadata entry with followedBy also resolves to its active target.
    let (st, v) = env
        .create_uri_full(json!({
            "kind": "magnet",
            "uris": ["magnet:?xt=urn:btih:fedcba9876543210"]
        }))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let job2: Job = serde_json::from_value(v).unwrap();
    env.dispatch().await;
    let meta_gid2 = env
        .db_job(&job2.id)
        .await
        .aria2_gid
        .expect("second metadata gid");
    {
        let mut st = env.fake.inner.lock().unwrap();
        let mut meta = st.active.remove(&meta_gid2).expect("metadata active");
        meta.status = Some("complete".into());
        meta.followed_by = vec!["torrent-two".into()];
        st.stopped.push(meta);
        st.active.insert(
            "torrent-two".into(),
            serde_json::from_value(json!({
                "gid": "torrent-two",
                "status": "active",
                "totalLength": "500",
                "completedLength": "10",
                "downloadSpeed": "10",
                "files": [{"path": "/downloads/two.bin"}]
            }))
            .unwrap(),
        );
    }
    env.poll().await;
    let second = env.job(&job2.id).await;
    assert_eq!(second.status, Status::Downloading);
    assert_eq!(second.total_length, 500);
    assert_eq!(
        env.db_job(&job2.id).await.aria2_gid.as_deref(),
        Some("torrent-two")
    );
}
