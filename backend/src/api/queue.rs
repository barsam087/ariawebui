use crate::errors::AppError;
use crate::models::Settings;
use crate::services::jobs::{SettingsPatch, update_settings};
use crate::services::queues;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
pub struct OrderBody {
    pub ids: Vec<String>,
}

/// Kept as an alias for `PUT /api/queues/default/order`.
pub async fn order(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OrderBody>,
) -> Result<Json<Value>, AppError> {
    queues::reorder_queue_jobs(&state, "default", &body.ids)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn pause(State(state): State<Arc<AppState>>) -> Result<Json<Settings>, AppError> {
    let s = update_settings(
        &state,
        SettingsPatch {
            queue_paused: Some(true),
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(s))
}

pub async fn resume(State(state): State<Arc<AppState>>) -> Result<Json<Settings>, AppError> {
    let s = update_settings(
        &state,
        SettingsPatch {
            queue_paused: Some(false),
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(s))
}
