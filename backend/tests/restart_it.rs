//! End-to-end restart test: boots the real `ariawebui` binary (which spawns
//! real `aria2c`), creates completed / downloading / queued / scheduled jobs,
//! kills the process tree, restarts it on the same config + download dirs, and
//! checks that reconciliation resumes work without losing or duplicating jobs.
//!
//! Skips cleanly when `aria2c` is not on PATH.

mod common;

use common::{FAST_SIZE, FileServer, SlowSpec, aria2c_available, free_port};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use tokio::net::TcpListener;

const SLOW_CHUNKS: usize = 150; // 150 * 16 KiB = 2.4 MiB
const SLOW_DELAY_MS: u64 = 20; // ~3 s per slow download

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

struct AppProc {
    child: Child,
    port: u16,
    client: reqwest::Client,
    _log: std::fs::File,
    reaped: bool,
}

impl Drop for AppProc {
    fn drop(&mut self) {
        if !self.reaped {
            self.kill_tree();
        }
    }
}

impl AppProc {
    fn spawn(
        bin: &str,
        port: u16,
        rpc_port: u16,
        config_dir: &Path,
        download_dir: &Path,
        static_dir: &Path,
        log_path: &Path,
    ) -> Self {
        let log = std::fs::File::create(log_path).expect("create app log");
        let out_log = log.try_clone().expect("clone log handle");
        let err_log = log.try_clone().expect("clone log handle");
        let child = Command::new(bin)
            .arg("serve")
            .env("APP_PORT", port.to_string())
            .env("ARIA2_RPC_PORT", rpc_port.to_string())
            .env("CONFIG_DIR", config_dir)
            .env("DOWNLOAD_DIR", download_dir)
            .env("STATIC_DIR", static_dir)
            .env("MAX_CONCURRENT_DOWNLOADS", "1")
            .env("RUST_LOG", "info")
            .env_remove("APP_PASSWORD")
            .env_remove("APP_COOKIE_SECURE")
            .env_remove("ARIA2_RPC_SECRET")
            .stdin(Stdio::null())
            .stdout(Stdio::from(out_log))
            .stderr(Stdio::from(err_log))
            .spawn()
            .expect("spawn ariawebui binary");
        Self {
            child,
            port,
            client: reqwest::Client::new(),
            _log: log,
            reaped: false,
        }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    async fn health(&self) -> bool {
        self.client
            .get(format!("{}/api/health", self.base()))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    async fn wait_healthy(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.health().await {
                return;
            }
            if let Ok(Some(st)) = self.child.try_wait() {
                panic!("app exited before becoming healthy: {st}");
            }
            if Instant::now() >= deadline {
                panic!("app did not become healthy within {timeout:?}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn jobs(&self) -> Vec<Value> {
        let resp = self
            .client
            .get(format!("{}/api/jobs", self.base()))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("GET /api/jobs");
        assert!(
            resp.status().is_success(),
            "GET /api/jobs: {}",
            resp.status()
        );
        resp.json().await.expect("jobs json")
    }

    async fn add(&self, url: &str, dir: &str, scheduled_at: Option<i64>) -> String {
        let mut body = json!({ "kind": "uri", "uris": [url], "dir": dir });
        if let Some(ts) = scheduled_at {
            body["scheduledAt"] = json!(ts);
        }
        let resp = self
            .client
            .post(format!("{}/api/jobs", self.base()))
            .header("content-type", "application/json")
            .json(&body)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("POST /api/jobs");
        assert!(
            resp.status().is_success(),
            "POST /api/jobs: {} {}",
            resp.status(),
            resp.text().await.unwrap_or_default()
        );
        let v: Value = resp.json().await.expect("created job json");
        v["id"].as_str().expect("job id").to_string()
    }

    /// Kill the whole process tree (app + supervised aria2c), simulating SIGKILL.
    fn kill_tree(&mut self) {
        #[cfg(windows)]
        {
            // Kill the whole tree while the app is still alive so aria2c dies too.
            let pid = self.child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/PID", &pid, "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }
}

fn jobs_by_id(jobs: &[Value]) -> std::collections::HashMap<String, Value> {
    jobs.iter()
        .filter_map(|j| j["id"].as_str().map(|id| (id.to_string(), j.clone())))
        .collect()
}

fn status_of<'a>(map: &'a std::collections::HashMap<String, Value>, id: &str) -> &'a str {
    map.get(id)
        .and_then(|j| j["status"].as_str())
        .unwrap_or("<missing>")
}

fn completed_of(map: &std::collections::HashMap<String, Value>, id: &str) -> u64 {
    map.get(id)
        .and_then(|j| j["completedLength"].as_u64())
        .unwrap_or(0)
}

/// Wait until the aria2 RPC port can be bound again (old aria2c fully gone).
async fn wait_rpc_port_free(rpc_port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpListener::bind(("127.0.0.1", rpc_port)).await {
            Ok(listener) => {
                drop(listener);
                return;
            }
            Err(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("RPC port {rpc_port} still busy after {timeout:?}: {e}"),
        }
    }
}

async fn wait_for<F>(
    app: &AppProc,
    what: &str,
    timeout: Duration,
    mut pred: F,
) -> std::collections::HashMap<String, Value>
where
    F: FnMut(&std::collections::HashMap<String, Value>) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let map = jobs_by_id(&app.jobs().await);
        if pred(&map) {
            return map;
        }
        if Instant::now() >= deadline {
            let mut summary: Vec<String> = map
                .values()
                .map(|j| {
                    format!(
                        "{}={} ({}/{})",
                        j["name"].as_str().unwrap_or("?"),
                        j["status"].as_str().unwrap_or("?"),
                        j["completedLength"].as_u64().unwrap_or(0),
                        j["totalLength"].as_u64().unwrap_or(0)
                    )
                })
                .collect();
            summary.sort();
            panic!("timed out waiting for {what}; jobs: {summary:?}");
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

async fn assert_settings_applied(config_dir: &Path, rpc_port: u16) {
    use ariawebui::aria2::gateway::{Aria2Api, RealAria2};
    let secret = std::fs::read_to_string(config_dir.join(".rpc-secret"))
        .expect("generated rpc secret")
        .trim()
        .to_string();
    let gateway = RealAria2::new(rpc_port, secret).expect("rpc client");
    let opts = gateway
        .get_global_option()
        .await
        .expect("getGlobalOption from real aria2c");
    assert_eq!(
        opts.get("max-overall-download-limit")
            .and_then(|v| v.as_str()),
        Some("52428800"),
        "download limit must be applied to aria2 (options: {opts:?})"
    );
    assert_eq!(
        opts.get("seed-time").and_then(|v| v.as_str()),
        Some("5"),
        "seed time must be applied to aria2 (options: {opts:?})"
    );
}

fn ranges_for(server: &FileServer, path: &str) -> Vec<usize> {
    server
        .ranges
        .lock()
        .map(|g| {
            g.iter()
                .filter(|(p, _)| p == path)
                .map(|(_, start)| *start)
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_reconciles_queued_scheduled_paused_and_partial_jobs() {
    if !aria2c_available() {
        eprintln!(
            "skipping restart_reconciles_queued_scheduled_paused_and_partial_jobs: aria2c not on PATH"
        );
        return;
    }
    let bin = env!("CARGO_BIN_EXE_ariawebui");
    let tmp = TempDir::new().expect("tempdir");
    let config_dir: PathBuf = tmp.path().join("config");
    let download_dir: PathBuf = tmp.path().join("downloads");
    let static_dir: PathBuf = tmp.path().join("static");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    std::fs::create_dir_all(&download_dir).expect("download dir");

    let server = FileServer::start(SlowSpec {
        chunks: SLOW_CHUNKS,
        delay_ms: SLOW_DELAY_MS,
    })
    .await;

    let app_port = free_port();
    let rpc_port = free_port();

    // ---------- First boot ----------
    let mut app = AppProc::spawn(
        bin,
        app_port,
        rpc_port,
        &config_dir,
        &download_dir,
        &static_dir,
        &tmp.path().join("app1.log"),
    );
    app.wait_healthy(Duration::from_secs(20)).await;
    // Queues start stopped by default; this scenario tests automatic queue
    // dispatch across a restart, so resume the default queue explicitly.
    let resp = app
        .client
        .post(format!("{}/api/queues/default/resume", app.base()))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("resume default queue");
    assert!(resp.status().is_success(), "resume: {}", resp.status());

    // Completed job before the restart must stay completed afterwards.
    let done = app.add(&server.url("/done.bin"), "done", None).await;
    wait_for(
        &app,
        "done.bin to complete before restart",
        Duration::from_secs(15),
        |m| status_of(m, &done) == "completed",
    )
    .await;

    // Start slow-p, let it make progress, then pause it mid-download.
    let slow_p = app.add(&server.url("/slow-p.bin"), "resume", None).await;
    wait_for(
        &app,
        "slow-p.bin progress before pause",
        Duration::from_secs(15),
        |m| status_of(m, &slow_p) == "downloading" && completed_of(m, &slow_p) > 0,
    )
    .await;
    let resp = app
        .client
        .post(format!("{}/api/jobs/{slow_p}/pause", app.base()))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("pause slow-p");
    assert!(resp.status().is_success(), "pause: {}", resp.status());
    let paused_map = wait_for(&app, "slow-p.bin to pause", Duration::from_secs(10), |m| {
        status_of(m, &slow_p) == "paused"
    })
    .await;
    let paused_at = completed_of(&paused_map, &slow_p);
    assert!(paused_at > 0, "paused job should have partial progress");
    assert!(
        paused_at < (SLOW_CHUNKS * 16 * 1024) as u64,
        "paused job should not be complete yet"
    );

    // slow-a takes the freed slot and is actively downloading at kill time.
    let slow_a = app.add(&server.url("/slow-a.bin"), "resume", None).await;
    wait_for(
        &app,
        "slow-a.bin to start downloading",
        Duration::from_secs(15),
        |m| status_of(m, &slow_a) == "downloading",
    )
    .await;
    // slow-a started roughly now; remember when so we can let aria2 auto-save once.
    let a_stage_started = Instant::now();
    // Three more queued jobs behind it (maxConcurrent=1).
    let slow_b = app.add(&server.url("/slow-b.bin"), "queue", None).await;
    let slow_c = app.add(&server.url("/slow-c.bin"), "queue", None).await;
    let slow_d = app.add(&server.url("/slow-d.bin"), "queue", None).await;
    let before_sched = app.jobs().await;
    let queued_now = before_sched
        .iter()
        .filter(|j| j["status"] == "queued")
        .count();
    assert_eq!(
        queued_now, 3,
        "expected exactly three queued jobs before scheduling"
    );

    // Update a couple of global settings; they must survive the restart and be
    // re-applied to the freshly spawned aria2c.
    let resp = app
        .client
        .put(format!("{}/api/settings", app.base()))
        .header("content-type", "application/json")
        .json(&json!({ "maxOverallDownloadLimit": 52428800, "seedTime": 5 }))
        .send()
        .await
        .expect("PUT /api/settings");
    assert!(
        resp.status().is_success(),
        "PUT /api/settings: {}",
        resp.status()
    );
    assert_settings_applied(&config_dir, rpc_port).await;

    // Scheduled job due a few seconds out; it must still fire after the restart.
    let sched_target = now_secs() + 6;
    let sched = app
        .add(&server.url("/sched.bin"), "sched", Some(sched_target))
        .await;

    // Wait until slow-a has made real progress AND at least one auto-save-interval
    // has elapsed so aria2 has flushed its *.aria2 control file for resume.
    let kill_progress = wait_for(
        &app,
        "slow-a.bin progress before kill",
        Duration::from_secs(15),
        |m| {
            status_of(m, &slow_a) == "downloading"
                && completed_of(m, &slow_a) > 0
                && a_stage_started.elapsed() >= Duration::from_millis(1800)
        },
    )
    .await;
    assert!(
        completed_of(&kill_progress, &slow_a) < (SLOW_CHUNKS * 16 * 1024) as u64,
        "slow-a should still be in progress when killed"
    );
    let all_ids: Vec<String> = vec![
        done.clone(),
        slow_p.clone(),
        slow_a.clone(),
        slow_b.clone(),
        slow_c.clone(),
        slow_d.clone(),
        sched.clone(),
    ];
    app.kill_tree();
    wait_rpc_port_free(rpc_port, Duration::from_secs(8)).await;

    // ---------- Second boot ----------
    let mut app = AppProc::spawn(
        bin,
        app_port,
        rpc_port,
        &config_dir,
        &download_dir,
        &static_dir,
        &tmp.path().join("app2.log"),
    );
    app.wait_healthy(Duration::from_secs(20)).await;
    // Settings came back from SQLite and were pushed into the new aria2c process.
    assert_settings_applied(&config_dir, rpc_port).await;

    let boot_map = jobs_by_id(&app.jobs().await);
    assert_eq!(
        boot_map.len(),
        all_ids.len(),
        "restart must not duplicate or lose jobs: {:?}",
        boot_map.keys().collect::<Vec<_>>()
    );
    for id in &all_ids {
        assert!(boot_map.contains_key(id), "job {id} missing after restart");
    }
    assert_eq!(
        status_of(&boot_map, &done),
        "completed",
        "completed job must stay completed"
    );
    assert_eq!(
        status_of(&boot_map, &sched),
        "scheduled",
        "scheduled job should still be scheduled right after boot"
    );

    // Track completions and the concurrency ceiling until everything is done.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut max_downloading = 0usize;
    let mut completion_order: Vec<String> = Vec::new();
    let mut sched_fired_at: Option<i64> = None;
    let final_map;
    loop {
        let map = jobs_by_id(&app.jobs().await);
        // The scheduled job may fire while we poll.
        let st = status_of(&map, &sched);
        if st != "scheduled" && sched_fired_at.is_none() {
            sched_fired_at = Some(now_secs());
        }
        let downloading: Vec<&String> = all_ids
            .iter()
            .filter(|id| status_of(&map, id) == "downloading")
            .collect();
        max_downloading = max_downloading.max(downloading.len());
        assert!(
            downloading.len() <= 1,
            "maxConcurrent=1 violated after restart: downloading={downloading:?}"
        );
        for id in &all_ids {
            if status_of(&map, id) == "completed" && !completion_order.contains(id) {
                completion_order.push(id.clone());
            }
        }
        if all_ids.iter().all(|id| status_of(&map, id) == "completed") {
            final_map = map;
            break;
        }
        if Instant::now() >= deadline {
            let mut summary: Vec<String> = map
                .values()
                .map(|j| {
                    format!(
                        "{}={} ({}/{})",
                        j["name"].as_str().unwrap_or("?"),
                        j["status"].as_str().unwrap_or("?"),
                        j["completedLength"].as_u64().unwrap_or(0),
                        j["totalLength"].as_u64().unwrap_or(0)
                    )
                })
                .collect();
            summary.sort();
            panic!(
                "timed out waiting for all jobs to complete after restart; jobs: {summary:?}; order: {completion_order:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The scheduled job fired around its target time (not skipped, not early).
    let fired_at = sched_fired_at.expect("scheduled job never left scheduled state");
    assert!(
        fired_at >= sched_target - 1,
        "scheduled job fired early: fired_at={fired_at} target={sched_target}"
    );
    assert!(
        fired_at <= sched_target + 4,
        "scheduled job fired too late: fired_at={fired_at} target={sched_target}"
    );

    // Queue order survived the restart: paused job first, then slow-a, b, c, d.
    let expected_order = [&slow_p, &slow_a, &slow_b, &slow_c, &slow_d];
    let positions: Vec<usize> = expected_order
        .iter()
        .map(|id| {
            completion_order
                .iter()
                .position(|x| x == *id)
                .unwrap_or_else(|| panic!("{id} not in completion order {completion_order:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "queue order not preserved across restart: completion_order={completion_order:?}"
    );
    assert_eq!(
        final_map.len(),
        all_ids.len(),
        "no extra jobs may appear after restart"
    );
    assert_eq!(
        completion_order.last().map(String::as_str),
        Some(sched.as_str()),
        "one-off scheduled job should run after the queued backlog: {completion_order:?}"
    );

    // Downloaded files exist with the right sizes.
    for (dir, file, size) in [
        ("done", "done.bin", FAST_SIZE),
        ("sched", "sched.bin", FAST_SIZE),
        ("resume", "slow-p.bin", SLOW_CHUNKS * 16 * 1024),
        ("resume", "slow-a.bin", SLOW_CHUNKS * 16 * 1024),
        ("queue", "slow-b.bin", SLOW_CHUNKS * 16 * 1024),
        ("queue", "slow-c.bin", SLOW_CHUNKS * 16 * 1024),
        ("queue", "slow-d.bin", SLOW_CHUNKS * 16 * 1024),
    ] {
        let p = download_dir.join(dir).join(file);
        let len = std::fs::metadata(&p)
            .unwrap_or_else(|e| panic!("missing download {}: {e}", p.display()))
            .len();
        assert_eq!(len, size as u64, "unexpected size for {}", p.display());
    }

    // Partial downloads resumed from their on-disk offset (Range start > 0):
    // slow-p was paused before the kill and slow-a was downloading.
    let slow_p_ranges = ranges_for(&server, "/slow-p.bin");
    assert!(
        slow_p_ranges.iter().any(|&s| s > 0),
        "slow-p should resume from a non-zero offset after restart; ranges={slow_p_ranges:?}"
    );
    let slow_a_ranges = ranges_for(&server, "/slow-a.bin");
    assert!(
        slow_a_ranges.iter().any(|&s| s > 0),
        "slow-a should resume from a non-zero offset after restart; ranges={slow_a_ranges:?}"
    );

    app.kill_tree();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_restart_endpoint_respawns_aria2_and_reapplies_settings() {
    if !aria2c_available() {
        eprintln!(
            "skipping manual_restart_endpoint_respawns_aria2_and_reapplies_settings: aria2c not on PATH"
        );
        return;
    }
    let bin = env!("CARGO_BIN_EXE_ariawebui");
    let tmp = TempDir::new().expect("tempdir");
    let config_dir: PathBuf = tmp.path().join("config");
    let download_dir: PathBuf = tmp.path().join("downloads");
    let static_dir: PathBuf = tmp.path().join("static");
    let log_path = tmp.path().join("app.log");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    std::fs::create_dir_all(&download_dir).expect("download dir");

    let server = FileServer::start(SlowSpec {
        chunks: SLOW_CHUNKS,
        delay_ms: SLOW_DELAY_MS,
    })
    .await;
    let app_port = free_port();
    let rpc_port = free_port();
    let mut app = AppProc::spawn(
        bin,
        app_port,
        rpc_port,
        &config_dir,
        &download_dir,
        &static_dir,
        &log_path,
    );
    app.wait_healthy(Duration::from_secs(20)).await;

    let resp = app
        .client
        .post(format!("{}/api/queues/default/resume", app.base()))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("resume default queue");
    assert!(resp.status().is_success(), "resume: {}", resp.status());

    let resp = app
        .client
        .put(format!("{}/api/settings", app.base()))
        .header("content-type", "application/json")
        .json(&json!({ "maxOverallDownloadLimit": 52428800, "seedTime": 5 }))
        .send()
        .await
        .expect("PUT /api/settings");
    assert!(
        resp.status().is_success(),
        "PUT settings: {}",
        resp.status()
    );
    assert_settings_applied(&config_dir, rpc_port).await;

    let job = app.add(&server.url("/slow.bin"), "restart", None).await;
    wait_for(
        &app,
        "slow.bin to be downloading before manual restart",
        Duration::from_secs(15),
        |m| status_of(m, &job) == "downloading" && completed_of(m, &job) > 0,
    )
    .await;

    let resp = app
        .client
        .post(format!("{}/api/aria2/restart", app.base()))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("POST /api/aria2/restart");
    assert!(
        resp.status().is_success(),
        "POST /api/aria2/restart: {}",
        resp.status()
    );

    // The app log proves the supervisor performed a manual graceful restart.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("aria2c restart requested") && log.contains("aria2c restarted (version") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for aria2 manual restart in log: {log}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    app.wait_healthy(Duration::from_secs(20)).await;
    // Settings are pushed into the fresh aria2c after reconcile.
    assert_settings_applied(&config_dir, rpc_port).await;

    let map = wait_for(
        &app,
        "slow.bin to finish after manual restart",
        Duration::from_secs(30),
        |m| {
            m.len() == 1
                && status_of(m, &job) == "completed"
                && completed_of(m, &job) == (SLOW_CHUNKS * 16 * 1024) as u64
        },
    )
    .await;
    assert_eq!(map.len(), 1, "manual restart must not duplicate jobs");

    app.kill_tree();
}
