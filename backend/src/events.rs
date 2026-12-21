use crate::models::{Job, Overview};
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
            Event::Resync => ("resync", "{}".to_string()),
        }
    }
}

pub fn snapshot_data(jobs: &[Job], overview: &Overview) -> Value {
    json!({ "jobs": jobs, "overview": overview })
}

#[cfg(test)]
mod tests {
    use super::*;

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
            overview: Overview {
                download_speed: 10,
                upload_speed: 2,
                active: 1,
                waiting: 2,
                stopped: 3,
                queue_paused: false,
                aria2_connected: true,
            },
        }
        .to_sse();
        assert_eq!(name, "stats");
        let v: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(v["overview"]["downloadSpeed"], 10);
        assert_eq!(v["overview"]["aria2Connected"], true);

        let (name, data) = Event::Resync.to_sse();
        assert_eq!(name, "resync");
        assert_eq!(data, "{}");
    }
}
