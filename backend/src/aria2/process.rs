use crate::aria2::gateway::Aria2Api;
use crate::aria2::rpc::RpcError;
use crate::config::Config;
use crate::services::reconcile::reconcile_on_boot;
use crate::state::AppState;
use rand::RngCore;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn generate_secret() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

/// `ARIA2_RPC_SECRET` env -> `/config/.rpc-secret` -> generate and persist (0600).
pub fn bootstrap_secret(config: &Config) -> std::io::Result<String> {
    if let Some(s) = config.rpc_secret.as_ref().filter(|s| !s.is_empty()) {
        return Ok(s.clone());
    }
    std::fs::create_dir_all(&config.config_dir)?;
    let path = config.config_dir.join(".rpc-secret");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let secret = generate_secret();
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)?;
        f.write_all(secret.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, secret.as_bytes())?;
    }
    Ok(secret)
}

/// CLI arguments for aria2c. App-controlled flags live on the CLI so an optional
/// user `aria2.conf` cannot override RPC binding, port, secret, dir, or supervision.
pub fn build_args(config: &Config, secret: &str, app_pid: u32, conf_exists: bool) -> Vec<String> {
    let mut args = Vec::new();
    if conf_exists {
        args.push(format!(
            "--conf-path={}",
            config.config_dir.join("aria2.conf").to_string_lossy()
        ));
    }
    let flags = [
        "--enable-rpc=true".to_string(),
        "--rpc-listen-all=false".to_string(),
        format!("--rpc-listen-port={}", config.rpc_port),
        format!("--rpc-secret={secret}"),
        format!("--dir={}", config.download_dir.to_string_lossy()),
        "--continue=true".to_string(),
        // Persist *.aria2 control files every second so a hard kill loses at most
        // ~1 s of progress and aria2 resumes with an HTTP Range request.
        "--auto-save-interval=1".to_string(),
        "--disk-cache=4M".to_string(),
        "--max-concurrent-downloads=64".to_string(),
        "--split=5".to_string(),
        "--max-connection-per-server=5".to_string(),
        "--max-download-result=200".to_string(),
        "--file-allocation=none".to_string(),
        "--auto-file-renaming=true".to_string(),
        "--allow-overwrite=false".to_string(),
        "--bt-save-metadata=true".to_string(),
        "--summary-interval=0".to_string(),
        "--console-log-level=warn".to_string(),
        "--log-level=warn".to_string(),
        format!(
            "--log={}",
            config.config_dir.join("aria2.log").to_string_lossy()
        ),
        format!("--stop-with-process={app_pid}"),
        "--daemon=false".to_string(),
    ];
    args.extend(flags);
    args
}

pub fn spawn_aria2(config: &Config, secret: &str) -> std::io::Result<Child> {
    let _ = std::fs::create_dir_all(&config.download_dir);
    let _ = std::fs::create_dir_all(config.uploads_dir());
    let conf_exists = config.config_dir.join("aria2.conf").is_file();
    let args = build_args(config, secret, std::process::id(), conf_exists);
    Command::new("aria2c")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

/// Polls `aria2.getVersion` with backoff until aria2 answers or `timeout` elapses.
pub async fn wait_ready(aria2: &dyn Aria2Api, timeout: Duration) -> Result<String, RpcError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut backoff = Duration::from_millis(100);
    loop {
        match aria2.version().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(e);
                }
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(RpcError::Transport("aria2 not ready".into()));
        }
        tokio::time::sleep(backoff.min(remaining)).await;
        backoff = (backoff * 2).min(Duration::from_millis(500));
    }
}

async fn graceful_stop(state: &Arc<AppState>, child: &mut Child) {
    let _ = state.aria2.shutdown().await;
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            tracing::warn!("aria2c did not exit within 5s; killing");
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
    state.set_aria2_connected(false);
}

fn log_tail(config: &Config) -> String {
    let path = config.config_dir.join("aria2.log");
    std::fs::read_to_string(Path::new(&path))
        .map(|s| {
            let lines: Vec<&str> = s.lines().rev().take(8).collect();
            lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
        })
        .unwrap_or_default()
}

/// Supervises the aria2c child, restarting it with exponential backoff (1s..30s)
/// and reconciling the DB after every successful restart. A manual restart
/// request stops the current child gracefully and respawns it immediately.
pub async fn supervise(state: Arc<AppState>, initial_child: Child) {
    let mut backoff = Duration::from_secs(1);
    let mut child: Option<Child> = Some(initial_child);
    loop {
        let mut manual_restart = false;
        if let Some(mut c) = child.take() {
            let status = tokio::select! {
                _ = state.shutdown.cancelled() => {
                    graceful_stop(&state, &mut c).await;
                    break;
                }
                _ = state.aria2_restart.notified() => {
                    tracing::info!("aria2c restart requested; stopping current process");
                    graceful_stop(&state, &mut c).await;
                    manual_restart = true;
                    None
                }
                res = c.wait() => Some(res),
            };
            if manual_restart {
                backoff = Duration::from_secs(1);
            } else if let Some(status) = status {
                if state
                    .shutting_down
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    break;
                }
                match status {
                    Ok(st) => tracing::warn!("aria2c exited unexpectedly: {st}"),
                    Err(e) => tracing::warn!("aria2c wait failed: {e}"),
                }
                state.set_aria2_connected(false);
            } else {
                break;
            }
        }

        if !manual_restart {
            let retry_now = tokio::select! {
                _ = tokio::time::sleep(backoff) => false,
                _ = state.shutdown.cancelled() => break,
                _ = state.aria2_restart.notified() => true,
            };
            if retry_now {
                tracing::info!("aria2c restart requested; retrying now");
                backoff = Duration::from_secs(1);
            } else {
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }

        let secret = match bootstrap_secret(&state.config) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("cannot load aria2 secret for restart: {e}");
                continue;
            }
        };
        match spawn_aria2(&state.config, &secret) {
            Ok(mut c) => match wait_ready(state.aria2.as_ref(), Duration::from_secs(15)).await {
                Ok(version) => {
                    tracing::info!("aria2c restarted (version {version})");
                    backoff = Duration::from_secs(1);
                    state.set_aria2_connected(true);
                    reconcile_on_boot(&state).await;
                    state.notify_dispatch();
                    state.notify_poll();
                    state.notify_schedule();
                    child = Some(c);
                }
                Err(e) => {
                    tracing::warn!("aria2c restart not ready: {e}");
                    let _ = c.kill().await;
                    let _ = c.wait().await;
                }
            },
            Err(e) => {
                tracing::error!(
                    "failed to respawn aria2c: {e}; tail: {}",
                    log_tail(&state.config)
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cfg() -> Config {
        Config::for_test(PathBuf::from("/config"), PathBuf::from("/downloads"), 6800)
    }

    #[test]
    fn args_include_all_required_flags() {
        let args = build_args(&cfg(), "abc123", 4242, false);
        let norm: Vec<String> = args.iter().map(|a| a.replace('\\', "/")).collect();
        let expect = [
            "--enable-rpc=true",
            "--rpc-listen-all=false",
            "--rpc-listen-port=6800",
            "--rpc-secret=abc123",
            "--dir=/downloads",
            "--continue=true",
            "--auto-save-interval=1",
            "--disk-cache=4M",
            "--max-concurrent-downloads=64",
            "--split=5",
            "--max-connection-per-server=5",
            "--max-download-result=200",
            "--file-allocation=none",
            "--auto-file-renaming=true",
            "--allow-overwrite=false",
            "--bt-save-metadata=true",
            "--summary-interval=0",
            "--console-log-level=warn",
            "--log-level=warn",
            "--log=/config/aria2.log",
            "--stop-with-process=4242",
            "--daemon=false",
        ];
        for e in expect {
            assert!(norm.contains(&e.to_string()), "missing {e} in {norm:?}");
        }
        assert!(!norm.iter().any(|a| a.starts_with("--conf-path")));
    }

    #[test]
    fn conf_path_included_when_conf_exists() {
        let args = build_args(&cfg(), "s", 1, true);
        assert_eq!(args[0].replace('\\', "/"), "--conf-path=/config/aria2.conf");
    }

    #[test]
    fn generated_secret_is_32_hex_chars() {
        let s = generate_secret();
        assert_eq!(s.len(), 32);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn secret_bootstrap_persists_and_reuses() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.config_dir = dir.path().to_path_buf();
        c.rpc_secret = None;
        let s1 = bootstrap_secret(&c).unwrap();
        let s2 = bootstrap_secret(&c).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(s1.len(), 32);
        let file = std::fs::read_to_string(dir.path().join(".rpc-secret")).unwrap();
        assert_eq!(file, s1);
        c.rpc_secret = Some("from-env".into());
        assert_eq!(bootstrap_secret(&c).unwrap(), "from-env");
    }
}
