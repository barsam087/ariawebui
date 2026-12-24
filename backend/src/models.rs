use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Plain (untrimmed) queue schedule as stored in SQLite / exposed over JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSchedule {
    pub start_minute: u32,
    pub end_minute: u32,
    pub days: Vec<u8>,
    pub timezone: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStats {
    pub active: u32,
    pub waiting: u32,
    pub stopped: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    pub id: String,
    pub name: String,
    pub position: i64,
    pub paused: bool,
    pub max_concurrent: Option<u32>,
    pub schedule: Option<QueueSchedule>,
    pub stats: QueueStats,
    pub open_now: bool,
    pub next_change_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveLimits {
    pub download_limit: u64,
    pub upload_limit: u64,
    pub rule_id: Option<String>,
    pub stop_downloads: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedRule {
    pub id: String,
    pub name: String,
    pub position: i64,
    pub enabled: bool,
    pub start_minute: u32,
    pub end_minute: u32,
    pub days: Vec<u8>,
    pub timezone: String,
    pub download_limit: u64,
    pub upload_limit: u64,
    pub stop_downloads: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Uri,
    Magnet,
    Torrent,
    Metalink,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Uri => "uri",
            Kind::Magnet => "magnet",
            Kind::Torrent => "torrent",
            Kind::Metalink => "metalink",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "uri" => Some(Kind::Uri),
            "magnet" => Some(Kind::Magnet),
            "torrent" => Some(Kind::Torrent),
            "metalink" => Some(Kind::Metalink),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Scheduled,
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Canceled,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Scheduled => "scheduled",
            Status::Queued => "queued",
            Status::Downloading => "downloading",
            Status::Paused => "paused",
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Canceled => "canceled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "scheduled" => Some(Status::Scheduled),
            "queued" => Some(Status::Queued),
            "downloading" => Some(Status::Downloading),
            "paused" => Some(Status::Paused),
            "completed" => Some(Status::Completed),
            "failed" => Some(Status::Failed),
            "canceled" => Some(Status::Canceled),
            _ => None,
        }
    }

    pub fn is_active_ui(&self) -> bool {
        matches!(
            self,
            Status::Scheduled | Status::Queued | Status::Downloading | Status::Paused
        )
    }

    pub fn is_history(&self) -> bool {
        matches!(self, Status::Completed | Status::Failed | Status::Canceled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    Daily,
    Weekly,
}

impl Repeat {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "daily" => Some(Repeat::Daily),
            "weekly" => Some(Repeat::Weekly),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Repeat::Daily => "daily",
            Repeat::Weekly => "weekly",
        }
    }
}

/// A job as stored in SQLite and exposed over the API/SSE.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: Kind,
    pub uris: Option<Vec<String>>,
    pub name: Option<String>,
    pub dir: String,
    pub queue_id: String,
    pub options: Map<String, Value>,
    pub status: Status,
    pub position: i64,
    pub scheduled_at: Option<i64>,
    pub repeat: Option<Repeat>,
    pub timezone: String,
    pub total_length: u64,
    pub completed_length: u64,
    pub error_code: Option<i64>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    // Internal columns (not part of the public API JSON).
    #[serde(skip)]
    pub source_file: Option<String>,
    #[serde(skip)]
    pub aria2_gid: Option<String>,
    #[serde(skip)]
    pub aria2_status: Option<String>,
    #[serde(skip)]
    pub seeder: bool,
    /// Internal scheduling flag: user explicitly started this job, so it may run
    /// even while its queue is paused or outside its schedule window.
    #[serde(skip)]
    pub manual_start: bool,
    /// Internal flag: paused automatically by a bandwidth rule that stops
    /// downloads during its window; resumed when that window ends.
    #[serde(skip)]
    pub paused_by_rule: bool,
    /// Internal automatic-retry counter (incremented on every auto retry).
    #[serde(skip)]
    pub retry_count: u32,
    #[serde(skip)]
    pub updated_at: i64,
    // Live fields (non-null only while downloading).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_speed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_speed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<u32>,
    #[serde(rename = "seeder", skip_serializing_if = "Option::is_none")]
    pub seeder_live: Option<bool>,
}

impl Job {
    pub fn new_defaults(id: String, kind: Kind, now: i64) -> Self {
        Self {
            id,
            kind,
            uris: None,
            name: None,
            dir: String::new(),
            queue_id: "default".into(),
            options: Map::new(),
            status: Status::Queued,
            position: 0,
            scheduled_at: None,
            repeat: None,
            timezone: "UTC".into(),
            total_length: 0,
            completed_length: 0,
            error_code: None,
            error_message: None,
            created_at: now,
            started_at: None,
            finished_at: None,
            source_file: None,
            aria2_gid: None,
            aria2_status: None,
            seeder: false,
            manual_start: false,
            paused_by_rule: false,
            retry_count: 0,
            updated_at: now,
            download_speed: None,
            upload_speed: None,
            connections: None,
            seeder_live: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub max_concurrent: u32,
    pub max_overall_download_limit: u64,
    pub max_overall_upload_limit: u64,
    pub seed_time: u64,
    pub queue_paused: bool,
    /// Connections per download (aria2 `split`), 1..=16.
    pub split: u32,
    /// Connections per server per download (aria2 `max-connection-per-server`), 1..=16.
    pub max_connection_per_server: u32,
    /// Maximum automatic retries for failed or stalled downloads (0 = disabled).
    pub max_retries: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub download_speed: u64,
    pub upload_speed: u64,
    pub active: u32,
    pub waiting: u32,
    pub stopped: u32,
    pub queue_paused: bool,
    pub aria2_connected: bool,
    pub effective_download_limit: u64,
    pub effective_upload_limit: u64,
    pub effective_stop_downloads: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LiveProgress {
    pub download_speed: u64,
    pub upload_speed: u64,
    pub connections: u32,
    pub seeder: bool,
}

/// Maps the whitelisted camelCase per-job option keys to aria2 kebab-case keys.
pub fn option_to_aria2(key: &str) -> Option<&'static str> {
    match key {
        "out" => Some("out"),
        "maxDownloadLimit" => Some("max-download-limit"),
        "split" => Some("split"),
        "maxConnectionPerServer" => Some("max-connection-per-server"),
        "header" => Some("header"),
        "referer" => Some("referer"),
        "userAgent" => Some("user-agent"),
        "seedTime" => Some("seed-time"),
        "selectFile" => Some("select-file"),
        _ => None,
    }
}

pub const ALLOWED_OPTION_KEYS: &[&str] = &[
    "out",
    "maxDownloadLimit",
    "split",
    "maxConnectionPerServer",
    "header",
    "referer",
    "userAgent",
    "seedTime",
    "selectFile",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trip() {
        for s in [
            Status::Scheduled,
            Status::Queued,
            Status::Downloading,
            Status::Paused,
            Status::Completed,
            Status::Failed,
            Status::Canceled,
        ] {
            assert_eq!(Status::parse(s.as_str()), Some(s));
        }
    }

    #[test]
    fn job_json_is_camel_case_and_hides_internal_fields() {
        let mut j = Job::new_defaults("id1".into(), Kind::Uri, 100);
        j.uris = Some(vec!["http://x".into()]);
        let v = serde_json::to_value(&j).unwrap();
        assert_eq!(v["totalLength"], 0);
        assert_eq!(v["scheduledAt"], Value::Null);
        assert!(v.get("aria2_gid").is_none());
        assert!(v.get("aria2Gid").is_none());
        assert!(v.get("downloadSpeed").is_none());
        assert_eq!(v["kind"], "uri");
        assert_eq!(v["status"], "queued");
        assert_eq!(v["queueId"], "default");
    }

    #[test]
    fn whitelist_maps_all_keys() {
        for k in ALLOWED_OPTION_KEYS {
            assert!(option_to_aria2(k).is_some(), "missing mapping for {k}");
        }
        assert!(option_to_aria2("dir").is_none());
        assert!(option_to_aria2("out; rm").is_none());
    }
}
