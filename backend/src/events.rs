use crate::models::{Job, Overview, Queue};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum Event {
    Jobs {
        jobs: Vec<Job>,
        removed: Vec<String>,
    },
    Stats {
        overview: Overview,
    },
    Queues {
        queues: Vec<Queue>,
    },
    Resync,
}

impl Event {
    /// Returns `(event name, JSON data)` for the SSE stream.
    pub fn to_sse(&self) -> (&'static str, String) {
        match self {
            Event::Jobs { jobs, removed } => (
                "jobs",
                json!({ "jobs": jobs, "removed": removed }).to_string(),
            ),
            Event::Stats { overview } => ("stats", json!({ "overview": overview }).to_string()),
            Event::Queues { queues } => ("queues", json!({ "queues": queues }).to_string()),
            Event::Resync => ("resync", "{}".to_string()),
        }
    }
}

pub fn snapshot_data(jobs: &[Job], overview: &Overview, queues: &[Queue]) -> Value {
    json!({ "jobs": jobs, "overview": overview, "queues": queues })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_overview() -> Overview {
        Overview {
            download_speed: 10,
            upload_speed: 2,
            active: 1,
            waiting: 2,
            stopped: 3,
            queue_paused: false,
            aria2_connected: true,
            effective_download_limit: 0,
            effective_upload_limit: 0,
            effective_stop_downloads: false,
        }
    }

    #[test]
    fn sse_event_names_and_shapes() {
        let (name, data) = Event::Jobs {
            jobs: vec![Job::new_defaults("a".into(), crate::models::Kind::Uri, 1)],
            removed: vec!["b".into()],
        }
        .to_sse();
        assert_eq!(name, "jobs");
        let v: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["removed"][0], "b");
        assert_eq!(v["jobs"][0]["id"], "a");

        let (name, data) = Event::Stats {
            overview: sample_overview(),
        }
        .to_sse();
        assert_eq!(name, "stats");
        let v: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["overview"]["downloadSpeed"], 10);
        assert_eq!(v["overview"]["aria2Connected"], true);
        assert_eq!(v["overview"]["effectiveDownloadLimit"], 0);

        let q = Queue {
            id: "default".into(),
            name: "Default".into(),
            position: 0,
            paused: false,
            max_concurrent: None,
            schedule: None,
            stats: Default::default(),
            open_now: true,
            next_change_at: None,
            created_at: 1,
            updated_at: 1,
        };
        let (name, data) = Event::Queues {
            queues: vec![q.clone()],
        }
        .to_sse();
        assert_eq!(name, "queues");
        let v: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["queues"][0]["id"], "default");
        assert_eq!(v["queues"][0]["openNow"], true);

        let snapshot = snapshot_data(&[], &sample_overview(), &[q]);
        assert!(snapshot.get("jobs").is_some());
        assert!(snapshot.get("overview").is_some());
        assert_eq!(snapshot["queues"][0]["id"], "default");

        let (name, data) = Event::Resync.to_sse();
        assert_eq!(name, "resync");
        assert_eq!(data, "{}");
    }
}
