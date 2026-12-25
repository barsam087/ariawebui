//! Real `aria2c` integration tests (service level, no HTTP app binary).
//! Each test skips cleanly when `aria2c` is not on PATH (install it or run in CI).

mod common;

use ariawebui::aria2::gateway::{Aria2Api, RealAria2};
use ariawebui::aria2::process::wait_ready;
use ariawebui::config::Config;
use ariawebui::db;
use ariawebui::errors::lock_db;
use ariawebui::models::{Job, Kind, Status};
use ariawebui::services::jobs::{NewJob, SettingsPatch};
use ariawebui::services::{dispatcher, jobs as job_service, poller};
use ariawebui::state::AppState;
use common::{FAST_SIZE, FileServer, SlowSpec, aria2c_available, expected_byte, free_port};
use rusqlite::Connection;
use serde_json::json;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Fixture {
    state: Arc<AppState>,
    _tmp: TempDir,
    child: Child,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn start_fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let download_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(config_dir.join("uploads")).expect("uploads dir");
    std::fs::create_dir_all(&download_dir).expect("downloads dir");
    let rpc_port = free_port();
    let secret = "aria2-it-secret";
    let args: Vec<String> = vec![
        "--enable-rpc=true".into(),
        "--rpc-listen-all=false".into(),
        format!("--rpc-listen-port={rpc_port}"),
        format!("--rpc-secret={secret}"),
        format!("--dir={}", download_dir.display()),
        "--continue=true".into(),
        "--disk-cache=4M".into(),
        "--max-concurrent-downloads=64".into(),
        "--max-download-result=200".into(),
        "--file-allocation=none".into(),
        "--auto-file-renaming=true".into(),
        "--allow-overwrite=false".into(),
        "--bt-save-metadata=true".into(),
        "--summary-interval=0".into(),
        "--console-log-level=warn".into(),
        "--log-level=warn".into(),
        format!("--log={}", config_dir.join("aria2.log").display()),
        "--daemon=false".into(),
    ];
    let child = Command::new("aria2c")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aria2c");
    let gateway: Arc<dyn Aria2Api> =
        Arc::new(RealAria2::new(rpc_port, secret.into()).expect("rpc client"));
    let version = wait_ready(gateway.as_ref(), Duration::from_secs(15))
        .await
        .expect("aria2c did not become ready");
    assert!(
        version.starts_with("1."),
        "unexpected aria2 version {version}"
    );

    let conn = Connection::open(config_dir.join("app.db")).expect("open db");
    db::migrate(&conn).expect("migrate");
    db::seed_settings(&conn, 3).expect("seed settings");
    // Queues start stopped by default; these service-level tests exercise
    // automatic dispatch, so resume the default queue explicitly.
    conn.execute("UPDATE queues SET paused = 0 WHERE id = 'default'", [])
        .expect("resume default queue");
    let mut config = Config::for_test(config_dir, download_dir, rpc_port);
    config.rpc_secret = Some(secret.into());
    config.poll_interval_ms = 25;
    let state = AppState::new(conn, gateway, config);
    state.set_aria2_connected(true);
    Fixture {
        state,
        _tmp: tmp,
        child,
    }
}

fn create_uri(state: &AppState, url: &str, dir: &str) -> Job {
    job_service::create_job(
        state,
        NewJob {
            kind: Kind::Uri,
            uris: Some(vec![url.to_string()]),
            dir: dir.to_string(),
            queue_id: None,
            options: Default::default(),
            scheduled_at: None,
            repeat: None,
            timezone: None,
            upload: None,
        },
    )
    .expect("create uri job")
}

fn db_job(state: &AppState, id: &str) -> Job {
    let db = lock_db(&state.db).expect("lock db");
    db::get_job(&db, id).expect("query job").expect("job row")
}

async fn poll_until<F>(
    state: &Arc<AppState>,
    id: &str,
    what: &str,
    timeout: Duration,
    mut pred: F,
) -> Job
where
    F: FnMut(&Job) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        poller::poll_once(state).await;
        let job = db_job(state, id);
        if pred(&job) {
            return job;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {what}: status={:?} completed={} total={} error_code={:?} error_message={:?}",
                job.status,
                job.completed_length,
                job.total_length,
                job.error_code,
                job.error_message
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_aria2_add_complete_file_and_record_404() {
    if !aria2c_available() {
        eprintln!("skipping real_aria2_add_complete_file_and_record_404: aria2c not on PATH");
        return;
    }
    let server = FileServer::start(SlowSpec {
        chunks: 4,
        delay_ms: 5,
    })
    .await;
    let fx = start_fixture().await;
    // This scenario verifies permanent failure recording, so disable auto-retry.
    job_service::update_settings(
        &fx.state,
        SettingsPatch {
            max_retries: Some(0),
            ..Default::default()
        },
    )
    .await
    .expect("disable auto retries");

    // 1) Plain URI download lands in /downloads/<dir>/<name> with the exact bytes.
    let ok = create_uri(&fx.state, &server.url("/file-ok.bin"), "movies");
    assert_eq!(ok.status, Status::Queued);
    assert_eq!(ok.position, 1);
    dispatcher::dispatch_loop(&fx.state).await;
    let dispatched = db_job(&fx.state, &ok.id);
    assert_eq!(dispatched.status, Status::Downloading);
    assert!(
        dispatched.aria2_gid.is_some(),
        "dispatch must record the aria2 gid"
    );

    let done = poll_until(
        &fx.state,
        &ok.id,
        "completion of file-ok.bin",
        Duration::from_secs(20),
        |j| j.status == Status::Completed,
    )
    .await;
    assert_eq!(done.name.as_deref(), Some("file-ok.bin"));
    assert_eq!(done.total_length, FAST_SIZE as u64);
    assert_eq!(done.completed_length, FAST_SIZE as u64);
    assert_eq!(done.error_code, None);
    assert!(done.started_at.is_some());
    assert!(done.finished_at.is_some());
    assert!(
        done.aria2_gid.is_none(),
        "terminal poll transitions clear aria2_gid"
    );
    let file = fx
        .state
        .config
        .download_dir
        .join("movies")
        .join("file-ok.bin");
    let bytes = std::fs::read(&file).expect("downloaded file exists on disk");
    assert_eq!(bytes.len(), FAST_SIZE);
    let expected: Vec<u8> = (0..FAST_SIZE).map(expected_byte).collect();
    assert_eq!(
        bytes, expected,
        "downloaded bytes must match the served payload"
    );

    // 2) A 404 is recorded as failed with aria2 error code 3 and the message.
    let bad = create_uri(&fx.state, &server.url("/missing-404.bin"), "");
    dispatcher::dispatch_loop(&fx.state).await;
    let failed = poll_until(
        &fx.state,
        &bad.id,
        "failure of missing-404.bin",
        Duration::from_secs(20),
        |j| j.status == Status::Failed,
    )
    .await;
    assert_eq!(
        failed.error_code,
        Some(3),
        "aria2 maps HTTP 404 to errorCode 3; message: {:?}",
        failed.error_message
    );
    let msg = failed.error_message.clone().unwrap_or_default();
    assert!(!msg.is_empty(), "failed job must carry an error message");
    assert!(failed.finished_at.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_aria2_existing_complete_and_partial_files_do_not_duplicate() {
    if !aria2c_available() {
        eprintln!(
            "skipping real_aria2_existing_complete_and_partial_files_do_not_duplicate: aria2c not on PATH"
        );
        return;
    }
    let server = FileServer::start(SlowSpec {
        chunks: 4,
        delay_ms: 5,
    })
    .await;
    let fx = start_fixture().await;
    let expected: Vec<u8> = (0..FAST_SIZE).map(expected_byte).collect();

    // Pre-existing complete file.
    let complete_path = fx.state.config.download_dir.join("dup-complete.bin");
    std::fs::write(&complete_path, &expected).unwrap();
    let complete = create_uri(&fx.state, &server.url("/dup-complete.bin"), "");
    dispatcher::dispatch_loop(&fx.state).await;
    let done = poll_until(
        &fx.state,
        &complete.id,
        "completion of existing complete dup-complete.bin",
        Duration::from_secs(20),
        |j| j.status == Status::Completed,
    )
    .await;
    assert_eq!(done.completed_length, FAST_SIZE as u64);
    assert_eq!(std::fs::read(&complete_path).unwrap(), expected);
    assert!(
        !fx.state
            .config
            .download_dir
            .join("dup-complete.1.bin")
            .exists(),
        "must not create a renamed duplicate"
    );

    // Pre-existing partial file: resumes in place, no `.1` duplicate.
    let partial_path = fx.state.config.download_dir.join("dup-partial.bin");
    std::fs::write(&partial_path, &expected[..50_000]).unwrap();
    let partial = create_uri(&fx.state, &server.url("/dup-partial.bin"), "");
    dispatcher::dispatch_loop(&fx.state).await;
    let done = poll_until(
        &fx.state,
        &partial.id,
        "completion of existing partial dup-partial.bin",
        Duration::from_secs(20),
        |j| j.status == Status::Completed,
    )
    .await;
    assert_eq!(done.completed_length, FAST_SIZE as u64);
    assert_eq!(std::fs::read(&partial_path).unwrap(), expected);
    assert!(
        !fx.state
            .config
            .download_dir
            .join("dup-partial.1.bin")
            .exists(),
        "must not create a renamed duplicate"
    );
    assert!(
        server
            .ranges
            .lock()
            .unwrap()
            .iter()
            .any(|(p, start)| p == "/dup-partial.bin" && *start > 0),
        "partial existing file must resume with a Range request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_aria2_pause_resume_stops_progress_and_cancel_cleans_gid() {
    if !aria2c_available() {
        eprintln!(
            "skipping real_aria2_pause_resume_stops_progress_and_cancel_cleans_gid: aria2c not on PATH"
        );
        return;
    }
    // 160 * 16 KiB = 2.5 MiB with 45 ms per chunk => ~7 s when streaming flat out.
    let slow = SlowSpec {
        chunks: 160,
        delay_ms: 45,
    };
    let server = FileServer::start(slow).await;
    let fx = start_fixture().await;

    let job = create_uri(&fx.state, &server.url("/slow-one.bin"), "");
    dispatcher::dispatch_loop(&fx.state).await;
    let gid = db_job(&fx.state, &job.id)
        .aria2_gid
        .clone()
        .expect("gid after dispatch");

    // Wait until aria2 has made measurable progress.
    let progressed = poll_until(
        &fx.state,
        &job.id,
        "initial progress on slow-one.bin",
        Duration::from_secs(15),
        |j| j.status == Status::Downloading && j.completed_length > 0,
    )
    .await;
    assert!(progressed.completed_length <= slow.size() as u64);

    // Pause: DB says paused, gid kept, aria2 reports paused.
    let paused = job_service::pause_job(&fx.state, &job.id)
        .await
        .expect("pause");
    assert_eq!(paused.status, Status::Paused);
    let row = db_job(&fx.state, &job.id);
    assert_eq!(row.aria2_gid.as_deref(), Some(gid.as_str()));
    let st = fx
        .state
        .aria2
        .tell_status(&gid, &["gid", "status", "completedLength"])
        .await
        .expect("tellStatus paused");
    assert_eq!(st.status.as_deref(), Some("paused"));
    let frozen_completed = st
        .completed_length
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let st_later = fx
        .state
        .aria2
        .tell_status(&gid, &["gid", "status", "completedLength"])
        .await
        .expect("tellStatus paused later");
    assert_eq!(st_later.status.as_deref(), Some("paused"));
    assert_eq!(
        st_later.completed_length.as_deref(),
        st.completed_length.as_deref(),
        "a paused download must not make progress"
    );

    // Resume with a free slot: unpaused in aria2 and downloading again.
    let resumed = job_service::resume_job(&fx.state, &job.id)
        .await
        .expect("resume");
    assert_eq!(resumed.status, Status::Downloading);
    let regrew = poll_until(
        &fx.state,
        &job.id,
        "progress after resume",
        Duration::from_secs(15),
        |j| {
            j.status == Status::Completed
                || (j.status == Status::Downloading && j.completed_length > frozen_completed)
        },
    )
    .await;
    assert!(
        regrew.completed_length > frozen_completed || regrew.status == Status::Completed,
        "download should continue past the paused byte offset"
    );

    // Cancel: history row with gid cleared, forceRemove + removeDownloadResult in aria2.
    let canceled = job_service::cancel_job(&fx.state, &job.id)
        .await
        .expect("cancel");
    assert_eq!(canceled.status, Status::Canceled);
    assert!(canceled.aria2_gid.is_none());
    assert!(canceled.finished_at.is_some());
    let after = fx.state.aria2.tell_status(&gid, &["gid"]).await;
    assert!(
        after.as_ref().err().is_some_and(|e| e.is_gid_not_found()),
        "gid must be gone from aria2 after cancel, got {after:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_aria2_metalink_add_returns_array_and_completes() {
    if !aria2c_available() {
        eprintln!(
            "skipping real_aria2_metalink_add_returns_array_and_completes: aria2c not on PATH"
        );
        return;
    }
    let server = FileServer::start(SlowSpec {
        chunks: 4,
        delay_ms: 5,
    })
    .await;
    let fx = start_fixture().await;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<metalink xmlns="urn:ietf:params:xml:ns:metalink">
  <file name="meta-file.bin">
    <size>{FAST_SIZE}</size>
    <url>{}</url>
  </file>
</metalink>"#,
        server.url("/m-target.bin")
    );
    let job = job_service::create_job(
        &fx.state,
        NewJob {
            kind: Kind::Metalink,
            uris: None,
            dir: "meta".into(),
            queue_id: None,
            options: Default::default(),
            scheduled_at: None,
            repeat: None,
            timezone: None,
            upload: Some(job_service::Upload {
                filename: "m.metalink".into(),
                bytes: xml.into_bytes(),
            }),
        },
    )
    .expect("create metalink job");
    assert_eq!(job.status, Status::Queued);
    // aria2.addMetalink answers with an array of GIDs; dispatch must still work.
    dispatcher::dispatch_loop(&fx.state).await;
    let dispatched = db_job(&fx.state, &job.id);
    assert_eq!(dispatched.status, Status::Downloading);
    assert!(
        dispatched.aria2_gid.is_some(),
        "metalink dispatch must record a GID"
    );
    let done = poll_until(
        &fx.state,
        &job.id,
        "metalink download completion",
        Duration::from_secs(20),
        |j| j.status == Status::Completed,
    )
    .await;
    assert_eq!(done.completed_length, FAST_SIZE as u64);
    assert_eq!(done.name.as_deref(), Some("meta-file.bin"));
    let file = fx
        .state
        .config
        .download_dir
        .join("meta")
        .join("meta-file.bin");
    let bytes = std::fs::read(&file).expect("metalink file downloaded to disk");
    let expected: Vec<u8> = (0..FAST_SIZE).map(expected_byte).collect();
    assert_eq!(bytes, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_aria2_global_settings_are_applied() {
    if !aria2c_available() {
        eprintln!("skipping real_aria2_global_settings_are_applied: aria2c not on PATH");
        return;
    }
    let fx = start_fixture().await;
    let updated = job_service::update_settings(
        &fx.state,
        SettingsPatch {
            max_concurrent: Some(2),
            max_overall_download_limit: Some(123_456),
            max_overall_upload_limit: Some(654_321),
            seed_time: Some(7),
            queue_paused: Some(false),
            split: Some(8),
            max_connection_per_server: Some(8),
            max_retries: None,
        },
    )
    .await
    .expect("update settings");
    assert_eq!(updated.max_overall_download_limit, 123_456);

    let opts = fx
        .state
        .aria2
        .get_global_option()
        .await
        .expect("getGlobalOption");
    assert_eq!(
        opts.get("max-overall-download-limit"),
        Some(&json!("123456"))
    );
    assert_eq!(opts.get("max-overall-upload-limit"), Some(&json!("654321")));
    assert_eq!(opts.get("seed-time"), Some(&json!("7")));
    // The app owns concurrency; aria2's own concurrency stays at 64.
    assert_eq!(opts.get("max-concurrent-downloads"), Some(&json!("64")));
    // Multi-connection settings are applied to aria2.
    assert_eq!(opts.get("split"), Some(&json!("8")));
    assert_eq!(opts.get("max-connection-per-server"), Some(&json!("8")));
}
