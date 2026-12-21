use crate::db;
use crate::errors::{AppError, lock_db};
use crate::models::Settings;
use crate::services::jobs::{SettingsPatch, now_epoch, update_settings};
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct OrderBody {
    pub ids: Vec<String>,
}

pub async fn order(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OrderBody>,
) -> Result<Json<Value>, AppError> {
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let queued = db::list_jobs(&db, Some("queued"))?;
        let existing: HashSet<String> = queued.iter().map(|j| j.id.clone()).collect();
        let given: HashSet<String> = body.ids.iter().cloned().collect();
        if body.ids.len() != queued.len()
            || given.len() != body.ids.len()
            || existing != given
        {
            return Err(AppError::BadRequest(
                "ids must be a permutation of all currently queued job ids".into(),
            ));
        }
        let tx = db.unchecked_transaction()?;
        let mut changed = Vec::new();
        for (idx, id) in body.ids.iter().enumerate() {
            if let Some(mut j) = db::get_job(&tx, id)? {
                j.position = idx as i64;
                j.updated_at = now;
                db::update_job(&tx, &j)?;
                changed.push(j);
            }
        }
        tx.commit()?;
        changed
    };
    state.emit_jobs(&updated);
    state.notify_dispatch();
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
