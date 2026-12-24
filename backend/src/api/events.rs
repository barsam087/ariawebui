use crate::models::Overview;
use crate::services::jobs::list_jobs;
use crate::services::queues::list_queues;
use crate::state::AppState;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures_util::stream;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

pub async fn events(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    // Subscribe before taking the snapshot so no event between the two is lost.
    let rx = state.events.subscribe();
    let jobs = list_jobs(&state, None, None).unwrap_or_default();
    let overview = state.overview().unwrap_or(Overview {
        download_speed: 0,
        upload_speed: 0,
        active: 0,
        waiting: 0,
        stopped: 0,
        queue_paused: false,
        aria2_connected: false,
        effective_download_limit: 0,
        effective_upload_limit: 0,
        effective_stop_downloads: false,
    });
    let queues = list_queues(&state).unwrap_or_default();
    let snapshot = crate::events::snapshot_data(&jobs, &overview, &queues).to_string();
    let stream = stream::unfold((rx, Some(snapshot)), |(mut rx, first)| async move {
        if let Some(data) = first {
            let ev = SseEvent::default().event("snapshot").data(data);
            return Some((Ok::<_, Infallible>(ev), (rx, None)));
        }
        match rx.recv().await {
            Ok(ev) => {
                let (name, data) = ev.to_sse();
                let sse = SseEvent::default().event(name).data(data);
                Some((Ok(sse), (rx, None)))
            }
            Err(RecvError::Lagged(_)) => {
                let sse = SseEvent::default().event("resync").data("{}");
                Some((Ok(sse), (rx, None)))
            }
            Err(RecvError::Closed) => None,
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
