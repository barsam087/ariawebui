use crate::errors::AppError;
use crate::models::Overview;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub async fn health(State(state): State<Arc<AppState>>) -> Response {
    match state.aria2.version().await {
        Ok(version) => {
            state.aria2_connected.store(true, Ordering::SeqCst);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "aria2": { "connected": true, "version": version }
                })),
            )
                .into_response()
        }
        Err(_) => {
            state.aria2_connected.store(false, Ordering::SeqCst);
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "ok": false,
                    "aria2": { "connected": false, "version": null }
                })),
            )
                .into_response()
        }
    }
}

pub async fn overview(State(state): State<Arc<AppState>>) -> Result<Json<Overview>, AppError> {
    Ok(Json(state.overview()?))
}

pub async fn restart_aria2(
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, AppError> {
    if state.shutting_down.load(Ordering::SeqCst) {
        return Err(AppError::InvalidState("server is shutting down".into()));
    }
    state.request_aria2_restart();
    Ok(Json(json!({ "ok": true })))
}
