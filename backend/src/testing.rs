//! In-memory fake of the aria2 JSON-RPC surface used by unit/API tests.

use crate::aria2::gateway::{Aria2Api, DlStatus};
use crate::aria2::rpc::RpcError;
use async_trait::async_trait;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub enum FakeCall {
    AddUri {
        uris: Vec<String>,
        opts: Map<String, Value>,
    },
    AddTorrent {
        opts: Map<String, Value>,
    },
    AddMetalink {
        opts: Map<String, Value>,
    },
    Pause {
        gid: String,
        force: bool,
    },
    Unpause {
        gid: String,
    },
    Remove {
        gid: String,
        force: bool,
    },
    RemoveResult {
        gid: String,
    },
    ChangeGlobalOption(Map<String, Value>),
    Shutdown,
}

#[derive(Default)]
pub struct FakeState {
    pub next_gid: u64,
    pub active: HashMap<String, DlStatus>,
    pub waiting: Vec<DlStatus>,
    pub stopped: Vec<DlStatus>,
    pub calls: Vec<FakeCall>,
    pub fail_next_add: Option<RpcError>,
    pub last_global_options: Map<String, Value>,
    pub version: Option<String>,
    pub torrent_names: Vec<Option<String>>,
}

#[derive(Clone)]
pub struct FakeAria2 {
    pub inner: Arc<Mutex<FakeState>>,
}

impl Default for FakeAria2 {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeAria2 {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeState::default())),
        }
    }

    fn new_gid(st: &mut FakeState) -> String {
        st.next_gid += 1;
        format!("gid{}", st.next_gid)
    }

    fn make_dl(gid: &str, opts: &Map<String, Value>, uris: &[String]) -> DlStatus {
        let mut d = DlStatus {
            gid: Some(gid.to_string()),
            status: Some("active".into()),
            total_length: Some("0".into()),
            completed_length: Some("0".into()),
            download_speed: Some("0".into()),
            upload_speed: Some("0".into()),
            connections: Some("0".into()),
            seeder: Some("false".into()),
            ..Default::default()
        };
        let dir = opts
            .get("dir")
            .and_then(|v| v.as_str())
            .unwrap_or("/downloads");
        let name = opts
            .get("out")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                uris.last().and_then(|u| {
                    let clean = u.split('?').next().unwrap_or(u).trim_end_matches('/');
                    clean
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
            });
        if let Some(n) = name {
            d.files = vec![crate::aria2::gateway::FileStatus {
                path: Some(format!("{dir}/{n}")),
                ..Default::default()
            }];
        }
        d
    }

    /// Test hook: simulate aria2 finishing a download.
    pub fn complete(&self, gid: &str, total: u64) {
        let mut st = self.inner.lock().unwrap();
        let mut d = None;
        if let Some(x) = st.active.remove(gid) {
            d = Some(x);
        } else if let Some(pos) = st.waiting.iter().position(|x| x.gid() == Some(gid)) {
            d = Some(st.waiting.remove(pos));
        }
        if let Some(mut d) = d {
            d.status = Some("complete".into());
            d.total_length = Some(total.to_string());
            d.completed_length = Some(total.to_string());
            d.download_speed = Some("0".into());
            st.stopped.push(d);
        }
    }

    /// Test hook: simulate aria2 finishing with an error.
    pub fn fail(&self, gid: &str, code: i64, message: &str) {
        let mut st = self.inner.lock().unwrap();
        let mut d = None;
        if let Some(x) = st.active.remove(gid) {
            d = Some(x);
        } else if let Some(pos) = st.waiting.iter().position(|x| x.gid() == Some(gid)) {
            d = Some(st.waiting.remove(pos));
        }
        if let Some(mut d) = d {
            d.status = Some("error".into());
            d.error_code = Some(code.to_string());
            d.error_message = Some(message.into());
            d.download_speed = Some("0".into());
            st.stopped.push(d);
        }
    }

    /// Test hook: set progress/speeds for an active GID.
    pub fn set_progress(&self, gid: &str, total: u64, completed: u64, speed: u64, conns: u32) {
        let mut st = self.inner.lock().unwrap();
        for d in st.active.values_mut() {
            if d.gid() == Some(gid) {
                d.total_length = Some(total.to_string());
                d.completed_length = Some(completed.to_string());
                d.download_speed = Some(speed.to_string());
                d.connections = Some(conns.to_string());
            }
        }
        for d in st.waiting.iter_mut() {
            if d.gid() == Some(gid) {
                d.total_length = Some(total.to_string());
                d.completed_length = Some(completed.to_string());
                d.download_speed = Some(speed.to_string());
                d.connections = Some(conns.to_string());
            }
        }
    }

    pub fn active_gids(&self) -> Vec<String> {
        let st = self.inner.lock().unwrap();
        let mut v: Vec<String> = st.active.keys().cloned().collect();
        v.sort();
        v
    }

    pub fn waiting_gids(&self) -> Vec<String> {
        let st = self.inner.lock().unwrap();
        st.waiting
            .iter()
            .filter_map(|d| d.gid().map(|s| s.to_string()))
            .collect()
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.inner.lock().unwrap().calls.clone()
    }

    pub fn add_calls(&self) -> Vec<FakeCall> {
        self.calls()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    FakeCall::AddUri { .. }
                        | FakeCall::AddTorrent { .. }
                        | FakeCall::AddMetalink { .. }
                )
            })
            .collect()
    }

    pub fn clear_calls(&self) {
        self.inner.lock().unwrap().calls.clear();
    }

    pub fn fail_next_add(&self, err: RpcError) {
        self.inner.lock().unwrap().fail_next_add = Some(err);
    }

    pub fn last_global_options(&self) -> Map<String, Value> {
        self.inner.lock().unwrap().last_global_options.clone()
    }

    /// Test hook: insert a synthetic download (active by default).
    pub fn add_dl(&self, dl: DlStatus) {
        let mut st = self.inner.lock().unwrap();
        if let Some(gid) = dl.gid().map(str::to_string) {
            if dl.status_str() == "complete" || dl.status_str() == "error" {
                st.stopped.push(dl);
            } else {
                st.active.insert(gid, dl);
            }
        }
    }

    /// Test hook: set `followedBy` on an active or waiting download.
    pub fn set_followed_by(&self, gid: &str, followed_by: &str) {
        let mut st = self.inner.lock().unwrap();
        if let Some(d) = st.active.get_mut(gid) {
            d.followed_by = Some(followed_by.to_string());
        } else if let Some(d) = st.waiting.iter_mut().find(|d| d.gid() == Some(gid)) {
            d.followed_by = Some(followed_by.to_string());
        }
    }
}

fn not_found(gid: &str) -> RpcError {
    RpcError::Aria2 {
        code: 1,
        message: format!("GID {gid} is not found"),
    }
}

#[async_trait]
impl Aria2Api for FakeAria2 {
    async fn version(&self) -> Result<String, RpcError> {
        let st = self.inner.lock().unwrap();
        Ok(st.version.clone().unwrap_or_else(|| "1.37.0".into()))
    }

    async fn add_uri(
        &self,
        uris: &[String],
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        let mut st = self.inner.lock().unwrap();
        if let Some(e) = st.fail_next_add.take() {
            return Err(e);
        }
        let gid = Self::new_gid(&mut st);
        st.calls.push(FakeCall::AddUri {
            uris: uris.to_vec(),
            opts: opts.clone(),
        });
        let dl = Self::make_dl(&gid, opts, uris);
        st.active.insert(gid.clone(), dl);
        Ok(gid)
    }

    async fn add_torrent(
        &self,
        _torrent_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        let mut st = self.inner.lock().unwrap();
        if let Some(e) = st.fail_next_add.take() {
            return Err(e);
        }
        let gid = Self::new_gid(&mut st);
        st.calls.push(FakeCall::AddTorrent { opts: opts.clone() });
        let mut dl = Self::make_dl(&gid, opts, &[]);
        if let Some(name) = st.torrent_names.first().cloned().flatten() {
            dl.bittorrent = Some(crate::aria2::gateway::BitTorrentStatus {
                info: Some(crate::aria2::gateway::BitTorrentInfo { name: Some(name) }),
                ..Default::default()
            });
        }
        st.active.insert(gid.clone(), dl);
        Ok(gid)
    }

    async fn add_metalink(
        &self,
        _metalink_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        let mut st = self.inner.lock().unwrap();
        if let Some(e) = st.fail_next_add.take() {
            return Err(e);
        }
        let gid = Self::new_gid(&mut st);
        st.calls.push(FakeCall::AddMetalink { opts: opts.clone() });
        let dl = Self::make_dl(&gid, opts, &[]);
        st.active.insert(gid.clone(), dl);
        Ok(gid)
    }

    async fn tell_active(&self, _keys: &[&str]) -> Result<Vec<DlStatus>, RpcError> {
        let st = self.inner.lock().unwrap();
        let mut v: Vec<DlStatus> = st.active.values().cloned().collect();
        v.sort_by(|a, b| a.gid().cmp(&b.gid()));
        Ok(v)
    }

    async fn tell_waiting(
        &self,
        offset: u32,
        num: u32,
        _keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError> {
        let st = self.inner.lock().unwrap();
        Ok(st
            .waiting
            .iter()
            .skip(offset as usize)
            .take(num as usize)
            .cloned()
            .collect())
    }

    async fn tell_stopped(
        &self,
        offset: u32,
        num: u32,
        _keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError> {
        let st = self.inner.lock().unwrap();
        Ok(st
            .stopped
            .iter()
            .skip(offset as usize)
            .take(num as usize)
            .cloned()
            .collect())
    }

    async fn tell_status(&self, gid: &str, _keys: &[&str]) -> Result<DlStatus, RpcError> {
        let st = self.inner.lock().unwrap();
        if let Some(d) = st.active.get(gid) {
            return Ok(d.clone());
        }
        if let Some(d) = st.waiting.iter().find(|d| d.gid() == Some(gid)) {
            return Ok(d.clone());
        }
        if let Some(d) = st.stopped.iter().find(|d| d.gid() == Some(gid)) {
            return Ok(d.clone());
        }
        Err(not_found(gid))
    }

    async fn pause(&self, gid: &str, force: bool) -> Result<(), RpcError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(FakeCall::Pause {
            gid: gid.into(),
            force,
        });
        if let Some(pos) = st.waiting.iter().position(|d| d.gid() == Some(gid)) {
            let mut d = st.waiting.remove(pos);
            d.status = Some("paused".into());
            st.waiting.insert(0, d);
            return Ok(());
        }
        if let Some(mut d) = st.active.remove(gid) {
            d.status = Some("paused".into());
            d.download_speed = Some("0".into());
            st.waiting.insert(0, d);
            return Ok(());
        }
        Err(not_found(gid))
    }

    async fn unpause(&self, gid: &str) -> Result<(), RpcError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(FakeCall::Unpause { gid: gid.into() });
        if let Some(d) = st.active.get_mut(gid) {
            d.status = Some("active".into());
            return Ok(());
        }
        if let Some(pos) = st.waiting.iter().position(|d| d.gid() == Some(gid)) {
            let mut d = st.waiting.remove(pos);
            d.status = Some("active".into());
            st.active.insert(gid.to_string(), d);
            return Ok(());
        }
        Err(not_found(gid))
    }

    async fn remove(&self, gid: &str, force: bool) -> Result<(), RpcError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(FakeCall::Remove {
            gid: gid.into(),
            force,
        });
        let removed = if let Some(d) = st.active.remove(gid) {
            Some(d)
        } else if let Some(pos) = st.waiting.iter().position(|d| d.gid() == Some(gid)) {
            Some(st.waiting.remove(pos))
        } else {
            st.stopped
                .iter()
                .position(|d| d.gid() == Some(gid))
                .map(|pos| st.stopped.remove(pos))
        };
        match removed {
            Some(mut d) => {
                d.status = Some("removed".into());
                d.download_speed = Some("0".into());
                st.stopped.push(d);
                Ok(())
            }
            None => Err(not_found(gid)),
        }
    }

    async fn remove_result(&self, gid: &str) -> Result<(), RpcError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(FakeCall::RemoveResult { gid: gid.into() });
        if let Some(pos) = st.stopped.iter().position(|d| d.gid() == Some(gid)) {
            st.stopped.remove(pos);
            Ok(())
        } else {
            Err(not_found(gid))
        }
    }

    async fn get_global_option(&self) -> Result<Map<String, Value>, RpcError> {
        Ok(self.inner.lock().unwrap().last_global_options.clone())
    }

    async fn change_global_option(&self, opts: &Map<String, Value>) -> Result<(), RpcError> {
        let mut st = self.inner.lock().unwrap();
        st.last_global_options = opts.clone();
        st.calls.push(FakeCall::ChangeGlobalOption(opts.clone()));
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), RpcError> {
        self.inner.lock().unwrap().calls.push(FakeCall::Shutdown);
        Ok(())
    }
}
