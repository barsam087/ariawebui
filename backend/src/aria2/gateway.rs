use super::rpc::{RpcClient, RpcError};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStatus {
    #[serde(default)]
    pub index: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub length: Option<String>,
    #[serde(default)]
    pub completed_length: Option<String>,
    #[serde(default)]
    pub selected: Option<String>,
    #[serde(default)]
    pub uris: Option<Vec<Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitTorrentInfo {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitTorrentStatus {
    #[serde(default)]
    pub info: Option<BitTorrentInfo>,
    #[serde(default)]
    pub announce_list: Option<Vec<Vec<String>>>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub creation_date: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlStatus {
    #[serde(default)]
    pub gid: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub total_length: Option<String>,
    #[serde(default)]
    pub completed_length: Option<String>,
    #[serde(default)]
    pub download_speed: Option<String>,
    #[serde(default)]
    pub upload_speed: Option<String>,
    #[serde(default)]
    pub connections: Option<String>,
    #[serde(default)]
    pub num_seeders: Option<String>,
    #[serde(default)]
    pub seeder: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub files: Vec<FileStatus>,
    #[serde(default)]
    pub bittorrent: Option<BitTorrentStatus>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_string_or_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub followed_by: Vec<String>,
    #[serde(default)]
    pub following: Option<String>,
    #[serde(default)]
    pub belongs_to: Option<String>,
    #[serde(default)]
    pub verified_length: Option<String>,
}

/// aria2 reports `followedBy` as a list of GIDs. Accept a bare string too for
/// older responses and stored fixtures.
fn deserialize_string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    let value = Option::<OneOrMany>::deserialize(deserializer)?;
    Ok(match value {
        None => Vec::new(),
        Some(OneOrMany::One(s)) => {
            if s.is_empty() {
                Vec::new()
            } else {
                vec![s]
            }
        }
        Some(OneOrMany::Many(v)) => v
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<String>>(),
    })
}

impl DlStatus {
    pub fn gid(&self) -> Option<&str> {
        self.gid.as_deref().filter(|s| !s.is_empty())
    }

    pub fn status_str(&self) -> &str {
        self.status.as_deref().unwrap_or("")
    }

    pub fn total_length(&self) -> u64 {
        self.total_length
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn completed_length(&self) -> u64 {
        self.completed_length
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn download_speed(&self) -> u64 {
        self.download_speed
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn upload_speed(&self) -> u64 {
        self.upload_speed
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn connections(&self) -> u32 {
        self.connections
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn is_seeder(&self) -> bool {
        self.seeder.as_deref() == Some("true")
    }

    /// First non-empty GID this download generated (magnet metadata -> torrent).
    pub fn followed_by_gid(&self) -> Option<&str> {
        self.followed_by
            .iter()
            .map(String::as_str)
            .find(|s| !s.is_empty())
    }

    /// Reverse link: parent metadata download GID for a generated download.
    pub fn following_gid(&self) -> Option<&str> {
        self.following.as_deref().filter(|s| !s.is_empty())
    }

    pub fn error_code_i64(&self) -> Option<i64> {
        self.error_code.as_deref().and_then(|v| v.parse().ok())
    }

    /// Best display name: torrent name, else basename of the first file path.
    pub fn display_name(&self) -> Option<String> {
        if let Some(bt) = &self.bittorrent
            && let Some(info) = &bt.info
            && let Some(name) = &info.name
            && !name.is_empty()
        {
            return Some(name.clone());
        }
        for f in &self.files {
            if let Some(p) = f.path.as_deref().filter(|p| !p.is_empty()) {
                let trimmed = p.trim_end_matches(['/', '\\']);
                if let Some(base) = trimmed.rsplit(['/', '\\']).next()
                    && !base.is_empty()
                {
                    return Some(base.to_string());
                }
            }
        }
        None
    }
}

pub const STATUS_KEYS: &[&str] = &[
    "gid",
    "status",
    "totalLength",
    "completedLength",
    "downloadSpeed",
    "uploadSpeed",
    "connections",
    "numSeeders",
    "seeder",
    "dir",
    "files",
    "bittorrent",
    "errorCode",
    "errorMessage",
    "followedBy",
    "following",
    "belongsTo",
    "verifiedLength",
];

#[async_trait]
pub trait Aria2Api: Send + Sync {
    async fn version(&self) -> Result<String, RpcError>;
    async fn add_uri(&self, uris: &[String], opts: &Map<String, Value>)
    -> Result<String, RpcError>;
    async fn add_torrent(
        &self,
        torrent_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError>;
    async fn add_metalink(
        &self,
        metalink_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError>;
    async fn tell_active(&self, keys: &[&str]) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_waiting(
        &self,
        offset: u32,
        num: u32,
        keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_stopped(
        &self,
        offset: u32,
        num: u32,
        keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_status(&self, gid: &str, keys: &[&str]) -> Result<DlStatus, RpcError>;
    async fn pause(&self, gid: &str, force: bool) -> Result<(), RpcError>;
    async fn unpause(&self, gid: &str) -> Result<(), RpcError>;
    async fn remove(&self, gid: &str, force: bool) -> Result<(), RpcError>;
    async fn remove_result(&self, gid: &str) -> Result<(), RpcError>;
    async fn get_global_option(&self) -> Result<Map<String, Value>, RpcError>;
    async fn change_global_option(&self, opts: &Map<String, Value>) -> Result<(), RpcError>;
    async fn shutdown(&self) -> Result<(), RpcError>;
}

pub struct RealAria2 {
    rpc: RpcClient,
}

impl RealAria2 {
    pub fn new(port: u16, secret: String) -> Result<Self, RpcError> {
        Ok(Self {
            rpc: RpcClient::new(port, secret)?,
        })
    }
}

fn opts_value(opts: &Map<String, Value>) -> Value {
    Value::Object(opts.clone())
}

#[async_trait]
impl Aria2Api for RealAria2 {
    async fn version(&self) -> Result<String, RpcError> {
        let v: Value = self.rpc.call("aria2.getVersion", vec![]).await?;
        v.get("version")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| RpcError::Protocol("getVersion missing version".into()))
    }

    async fn add_uri(
        &self,
        uris: &[String],
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        self.rpc
            .call("aria2.addUri", vec![json!(uris), opts_value(opts)])
            .await
    }

    async fn add_torrent(
        &self,
        torrent_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        self.rpc
            .call(
                "aria2.addTorrent",
                vec![json!(torrent_b64), json!([]), opts_value(opts)],
            )
            .await
    }

    async fn add_metalink(
        &self,
        metalink_b64: &str,
        opts: &Map<String, Value>,
    ) -> Result<String, RpcError> {
        // aria2.addMetalink returns one GID per <file> in the metalink (a single
        // string for older builds). A job tracks exactly one aria2 download, so the
        // first GID becomes the job's GID; any additional GIDs are removed right
        // away so aria2 is never left running downloads the job table doesn't know.
        let gids: Vec<String> = self
            .rpc
            .call(
                "aria2.addMetalink",
                vec![json!(metalink_b64), opts_value(opts)],
            )
            .await?;
        let Some((first, rest)) = gids.split_first() else {
            return Err(RpcError::Protocol(
                "addMetalink returned no download GIDs".into(),
            ));
        };
        for gid in rest {
            tracing::warn!(
                "multi-file metalink: only the first file is tracked; removing extra aria2 download {gid}"
            );
            let _ = self.remove(gid, true).await;
            let _ = self.remove_result(gid).await;
        }
        Ok(first.clone())
    }

    async fn tell_active(&self, keys: &[&str]) -> Result<Vec<DlStatus>, RpcError> {
        self.rpc.call("aria2.tellActive", vec![json!(keys)]).await
    }

    async fn tell_waiting(
        &self,
        offset: u32,
        num: u32,
        keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError> {
        self.rpc
            .call(
                "aria2.tellWaiting",
                vec![json!(offset), json!(num), json!(keys)],
            )
            .await
    }

    async fn tell_stopped(
        &self,
        offset: u32,
        num: u32,
        keys: &[&str],
    ) -> Result<Vec<DlStatus>, RpcError> {
        self.rpc
            .call(
                "aria2.tellStopped",
                vec![json!(offset), json!(num), json!(keys)],
            )
            .await
    }

    async fn tell_status(&self, gid: &str, keys: &[&str]) -> Result<DlStatus, RpcError> {
        self.rpc
            .call("aria2.tellStatus", vec![json!(gid), json!(keys)])
            .await
    }

    async fn pause(&self, gid: &str, force: bool) -> Result<(), RpcError> {
        let method = if force {
            "aria2.forcePause"
        } else {
            "aria2.pause"
        };
        self.rpc
            .call::<Value>(method, vec![json!(gid)])
            .await
            .map(|_| ())
    }

    async fn unpause(&self, gid: &str) -> Result<(), RpcError> {
        self.rpc
            .call::<Value>("aria2.unpause", vec![json!(gid)])
            .await
            .map(|_| ())
    }

    async fn remove(&self, gid: &str, force: bool) -> Result<(), RpcError> {
        let method = if force {
            "aria2.forceRemove"
        } else {
            "aria2.remove"
        };
        self.rpc
            .call::<Value>(method, vec![json!(gid)])
            .await
            .map(|_| ())
    }

    async fn remove_result(&self, gid: &str) -> Result<(), RpcError> {
        self.rpc
            .call::<Value>("aria2.removeDownloadResult", vec![json!(gid)])
            .await
            .map(|_| ())
    }

    async fn get_global_option(&self) -> Result<Map<String, Value>, RpcError> {
        self.rpc.call("aria2.getGlobalOption", vec![]).await
    }

    async fn change_global_option(&self, opts: &Map<String, Value>) -> Result<(), RpcError> {
        self.rpc
            .call::<Value>("aria2.changeGlobalOption", vec![opts_value(opts)])
            .await
            .map(|_| ())
    }

    async fn shutdown(&self) -> Result<(), RpcError> {
        self.rpc
            .call::<Value>("aria2.shutdown", vec![])
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dl_status_parses_and_derives_name() {
        let v = json!({
            "gid": "abc", "status": "active", "totalLength": "100", "completedLength": "50",
            "downloadSpeed": "10", "uploadSpeed": "2", "connections": "4", "seeder": "false",
            "files": [{"index":"1","path":"/downloads/dir/ubuntu.iso","length":"100","completedLength":"50","selected":"true"}],
            "bittorrent": {"info": {"name": "Ubuntu 24.04"}},
            "followedBy": ["def", "ghi"],
            "following": "parent"
        });
        let d: DlStatus = serde_json::from_value(v).unwrap();
        assert_eq!(d.total_length(), 100);
        assert_eq!(d.completed_length(), 50);
        assert_eq!(d.download_speed(), 10);
        assert_eq!(d.connections(), 4);
        assert!(!d.is_seeder());
        assert_eq!(d.display_name().as_deref(), Some("Ubuntu 24.04"));
        assert_eq!(d.followed_by, ["def", "ghi"]);
        assert_eq!(d.followed_by_gid(), Some("def"));
        assert_eq!(d.following_gid(), Some("parent"));

        // Older/string-shaped followedBy is still accepted.
        let legacy: DlStatus = serde_json::from_value(json!({"followedBy": "def"})).unwrap();
        assert_eq!(legacy.followed_by_gid(), Some("def"));

        let only_file: DlStatus = serde_json::from_value(json!({
            "files": [{"path": "/downloads/foo.bin"}]
        }))
        .unwrap();
        assert_eq!(only_file.display_name().as_deref(), Some("foo.bin"));
    }
}
