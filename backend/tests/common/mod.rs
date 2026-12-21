//! Shared helpers for tests that exercise real `aria2c` and the app binary.
//! Every test using these helpers skips cleanly when `aria2c` is not on PATH.
#![allow(dead_code)]

use std::net::TcpListener as StdTcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const FAST_SIZE: usize = 256 * 1024;
pub const CHUNK_SIZE: usize = 16 * 1024;

/// True when a working `aria2c` binary is on PATH.
pub fn aria2c_available() -> bool {
    Command::new("aria2c")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Ask the OS for a free loopback TCP port.
pub fn free_port() -> u16 {
    let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

pub fn expected_byte(index: usize) -> u8 {
    (index % 251) as u8
}

#[derive(Clone, Copy)]
pub struct SlowSpec {
    /// Number of 16 KiB chunks streamed by `/slow-*.bin` (with `delay_ms` between chunks).
    pub chunks: usize,
    pub delay_ms: u64,
}

impl SlowSpec {
    pub fn size(&self) -> usize {
        self.chunks * CHUNK_SIZE
    }
    pub fn expected_bytes(&self) -> Vec<u8> {
        (0..self.size()).map(expected_byte).collect()
    }
    /// Approximate time aria2 needs to fetch one whole slow file.
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.chunks as u64 * self.delay_ms)
    }
}

/// Tiny loopback HTTP file server:
///
/// - path containing `missing` -> 404
/// - path containing `slow` and ending in `.bin` -> throttled stream of `slow.size()` bytes
/// - any other `*.bin` path -> 256 KiB served immediately
///
/// Supports `Range: bytes=N-` (206 + Content-Range) and records every range request.
pub struct FileServer {
    pub port: u16,
    pub slow: SlowSpec,
    pub ranges: Arc<Mutex<Vec<(String, usize)>>>,
    handle: Option<JoinHandle<()>>,
}

impl FileServer {
    pub async fn start(slow: SlowSpec) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind file server");
        let port = listener.local_addr().expect("local addr").port();
        let ranges: Arc<Mutex<Vec<(String, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let ranges_for_task = ranges.clone();
        let handle = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let ranges = ranges_for_task.clone();
                tokio::spawn(async move { handle_conn(sock, slow, ranges).await });
            }
        });
        Self {
            port,
            slow,
            ranges,
            handle: Some(handle),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }
}

impl Drop for FileServer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

async fn handle_conn(
    mut sock: TcpStream,
    slow: SlowSpec,
    ranges: Arc<Mutex<Vec<(String, usize)>>>,
) {
    let mut buf = vec![0u8; 8192];
    let mut req = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                req.extend_from_slice(&buf[..n]);
                if req.windows(4).any(|w| w == b"\r\n\r\n") || req.len() >= 8192 {
                    break;
                }
            }
            _ => return,
        }
    }
    let text = String::from_utf8_lossy(&req);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut range_start = 0usize;
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("range: bytes=")
            && let Some(start) = rest
                .split('-')
                .next()
                .and_then(|s| s.trim().parse::<usize>().ok())
        {
            range_start = start;
        }
    }

    let not_found = |path: &str| path.contains("missing") || !path.ends_with(".bin");
    if not_found(&path) {
        let body = b"not found\n";
        let head = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(body).await;
        let _ = sock.shutdown().await;
        return;
    }

    let is_slow = path.contains("slow");
    let size = if is_slow { slow.size() } else { FAST_SIZE };
    let start = range_start.min(size);
    let len = size - start;
    let partial = start > 0;
    if partial && let Ok(mut guard) = ranges.lock() {
        guard.push((path.clone(), start));
    }
    let status = if partial {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\n"
    );
    if partial {
        head.push_str(&format!(
            "Content-Range: bytes {}-{}/{}\r\n",
            start,
            size - 1,
            size
        ));
    }
    head.push_str("Connection: close\r\n\r\n");
    if sock.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let chunk = if is_slow { CHUNK_SIZE } else { 64 * 1024 };
    let mut pos = start;
    while pos < size {
        let end = (pos + chunk).min(size);
        let data: Vec<u8> = (pos..end).map(expected_byte).collect();
        if sock.write_all(&data).await.is_err() {
            return;
        }
        let _ = sock.flush().await;
        if is_slow {
            tokio::time::sleep(Duration::from_millis(slow.delay_ms)).await;
        }
        pos = end;
    }
    let _ = sock.shutdown().await;
}
