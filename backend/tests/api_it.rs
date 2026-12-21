use ariawebui::api;
use ariawebui::aria2::gateway::Aria2Api;
use ariawebui::aria2::rpc::RpcError;
use ariawebui::models::{Job, Settings, Status};
use ariawebui::services::{dispatcher, jobs as job_service, poller, scheduler};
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
    async fn new(password: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        let download_dir = tmp.path().join("downloads");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&download_dir).unwrap();
        let conn = Connection::open(config_dir.join("app.db")).unwrap();
        ariawebui::db::migrate(&conn).unwrap();
        ariawebui::db::seed_settings(&conn, 3).unwrap();
        let mut config = ariawebui::config::Config::for_test(config_dir, download_dir, 6800);
        config.app_password = password.map(|s| s.to_string());
        config.poll_interval_ms = 20;
        let fake = FakeAria2::new();
        let state = AppState::new(conn, Arc::new(fake.clone()) as Arc<dyn Aria2Api>, config);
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
async fn dispatch_add_failure_marks_failed() {
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
    let (st, v, _) = env.req(Method::GET, "/api/settings", None).await;
    assert_eq!(st, StatusCode::OK);
    let s: Settings = serde_json::from_value(v).unwrap();
    assert_eq!(s.max_concurrent, 3);
    assert_eq!(s.max_overall_download_limit, 0);
    assert_eq!(s.seed_time, 0);
    assert!(!s.queue_paused);

    let (st, v, _) = env
        .req(
            Method::PUT,
            "/api/settings",
            Some(json!({"maxConcurrent": 5, "maxOverallDownloadLimit": 1000000, "maxOverallUploadLimit": 500, "seedTime": 10})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s: Settings = serde_json::from_value(v).unwrap();
    assert_eq!(s.max_concurrent, 5);
    assert_eq!(s.max_overall_download_limit, 1000000);
    let opts = env.fake.last_global_options();
    assert_eq!(opts["max-overall-download-limit"], "1000000");
    assert_eq!(opts["max-overall-upload-limit"], "500");
    assert_eq!(opts["seed-time"], "10");
    assert_eq!(opts["max-concurrent-downloads"], "64");

    let (st, _, _) = env
        .req(
            Method::PUT,
            "/api/settings",
            Some(json!({"maxConcurrent": 0})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Persisted in SQLite.
    let persisted = {
        let db = ariawebui::errors::lock_db(&env.state.db).unwrap();
        ariawebui::db::get_settings(&db).unwrap()
    };
    assert_eq!(persisted.max_concurrent, 5);
    assert_eq!(persisted.seed_time, 10);
}

#[tokio::test]
async fn multipart_upload_torrent_and_metalink() {
    let env = TestEnv::new(None).await;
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
    let env = TestEnv::new(None).await;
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
async fn auth_flow_cookies_and_csrf() {
    let env = TestEnv::new(Some("s3cret")).await;
    // health is public
    let (st, v, _) = env.req(Method::GET, "/api/health", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["aria2"]["version"], "1.37.0");

    // protected endpoints require auth
    for (m, p) in [
        (Method::GET, "/api/jobs"),
        (Method::GET, "/api/overview"),
        (Method::GET, "/api/settings"),
        (Method::GET, "/api/events"),
        (Method::POST, "/api/queue/pause"),
    ] {
        let (st, v, _) = env.req(m, p, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{p} {v}");
        assert_eq!(v["error"]["code"], "unauthorized");
    }

    // CSRF content-type gate applies to login too.
    let (st, _, _) = env
        .req_headers(
            Method::POST,
            "/api/auth/login",
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // wrong password
    let (st, _, _) = env
        .req(
            Method::POST,
            "/api/auth/login",
            Some(json!({"password":"wrong"})),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // right password -> cookie
    let (st, _, headers) = env
        .req(
            Method::POST,
            "/api/auth/login",
            Some(json!({"password":"s3cret"})),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let set_cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("ariawebui_session="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();

    let (st, v, _) = env
        .req_headers(Method::GET, "/api/jobs", None, &[("cookie", &cookie)])
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // SSE with cookie returns 200 text/event-stream; without -> 401.
    let resp = env
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .header("cookie", &cookie)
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

    // create with cookie works; CSRF rejects form content type.
    let (st, _, _) = env
        .req_headers(
            Method::POST,
            "/api/jobs",
            Some(json!({"kind":"uri","uris":["http://example.com/x"]})),
            &[("cookie", &cookie)],
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _, _) = env
        .req_headers(
            Method::POST,
            "/api/queue/pause",
            None,
            &[("cookie", &cookie), ("content-type", "text/plain")],
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // logout invalidates the cookie
    let (st, _, _) = env
        .req_headers(
            Method::POST,
            "/api/auth/logout",
            None,
            &[("cookie", &cookie)],
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = env
        .req_headers(Method::GET, "/api/jobs", None, &[("cookie", &cookie)])
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn no_password_allows_everything() {
    let env = TestEnv::new(None).await;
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
