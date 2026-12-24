pub mod auth;
pub mod events;
pub mod jobs;
pub mod queue;
pub mod queues;
pub mod settings;
pub mod speed_rules;
pub mod system;

use crate::state::AppState;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use std::sync::Arc;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

pub const BODY_LIMIT: usize = 12 * 1024 * 1024;

pub fn build_router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(system::health))
        .route("/overview", get(system::overview))
        .route("/aria2/restart", post(system::restart_aria2))
        .route("/jobs", get(jobs::list).post(jobs::create))
        .route("/jobs/clear-completed", post(jobs::clear_completed))
        .route("/jobs/{id}", patch(jobs::patch).delete(jobs::delete))
        .route("/jobs/{id}/pause", post(jobs::pause))
        .route("/jobs/{id}/resume", post(jobs::resume))
        .route("/jobs/{id}/cancel", post(jobs::cancel))
        .route("/jobs/{id}/retry", post(jobs::retry))
        .route("/jobs/{id}/start-now", post(jobs::start_now))
        .route("/queue/order", put(queue::order))
        .route("/queue/pause", post(queue::pause))
        .route("/queue/resume", post(queue::resume))
        .route("/queues", get(queues::list).post(queues::create))
        .route("/queues/order", put(queues::order))
        .route("/queues/{id}", patch(queues::patch).delete(queues::delete))
        .route("/queues/{id}/pause", post(queues::pause))
        .route("/queues/{id}/resume", post(queues::resume))
        .route("/queues/{id}/stop-all", post(queues::stop_all))
        .route("/queues/{id}/order", put(queues::order_jobs))
        .route(
            "/speed-rules",
            get(speed_rules::list).post(speed_rules::create),
        )
        .route("/speed-rules/order", put(speed_rules::order))
        .route("/speed-rules/active", get(speed_rules::active))
        .route(
            "/speed-rules/{id}",
            patch(speed_rules::patch).delete(speed_rules::delete),
        )
        .route("/settings", get(settings::get).put(settings::update))
        .route("/events", get(events::events))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .layer(DefaultBodyLimit::max(BODY_LIMIT));

    let index = state.config.static_dir.join("index.html");
    let spa = ServeDir::new(&state.config.static_dir).fallback(ServeFile::new(index));

    Router::new()
        .nest("/api", api)
        .fallback_service(spa)
        .layer(middleware::from_fn_with_state(state.clone(), cache_headers))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn cache_headers(
    State(_state): State<Arc<AppState>>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    if path.starts_with("/assets/") {
        headers.insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if path == "/" || path.ends_with(".html") {
        headers.insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        );
    }
    resp
}
