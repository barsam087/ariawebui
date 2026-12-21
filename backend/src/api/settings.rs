use crate::db;
use crate::errors::{AppError, lock_db};
use crate::models::Settings;
use crate::services::jobs::{SettingsPatch, update_settings};
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use std::sync::Arc;

pub async fn get(State(state): State<Arc<AppState>>) -> Result<Json<Settings>, AppError> {
    let s = {
        let db = lock_db(&state.db)?;
        db::get_settings(&db)?
    };
    Ok(Json(s))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Settings>, AppError> {
    let s = update_settings(&state, patch).await?;
    Ok(Json(s))
}
