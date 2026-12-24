use crate::db;
use crate::errors::{AppError, lock_db};
use crate::models::{EffectiveLimits, SpeedRule};
use crate::services::bandwidth;
use crate::services::jobs::now_epoch;
use crate::services::windows::validate_window;
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

fn validate_rule_name(name: &str) -> Result<String, AppError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.contains('\0') {
        return Err(AppError::BadRequest(
            "rule name must be 1..64 characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_limit(v: i64, field: &str) -> Result<u64, AppError> {
    if v < 0 {
        return Err(AppError::BadRequest(format!("{field} must be >= 0")));
    }
    Ok(v as u64)
}

fn normalize_tz(timezone: Option<String>) -> String {
    timezone
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "UTC".to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRuleBody {
    name: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    start_minute: Option<i64>,
    #[serde(default)]
    end_minute: Option<i64>,
    #[serde(default)]
    days: Option<Vec<i64>>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    download_limit: Option<i64>,
    #[serde(default)]
    upload_limit: Option<i64>,
    #[serde(default)]
    stop_downloads: Option<bool>,
}

pub async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<SpeedRule>>, AppError> {
    let db = lock_db(&state.db)?;
    Ok(Json(db::list_speed_rules(&db)?))
}

pub async fn active(State(state): State<Arc<AppState>>) -> Result<Json<EffectiveLimits>, AppError> {
    Ok(Json(bandwidth::current_effective(&state)?))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateRuleBody>,
) -> Result<Response, AppError> {
    let name = validate_rule_name(&body.name)?;
    let start = body
        .start_minute
        .ok_or_else(|| AppError::BadRequest("startMinute is required".into()))?;
    let end = body
        .end_minute
        .ok_or_else(|| AppError::BadRequest("endMinute is required".into()))?;
    let days = body
        .days
        .ok_or_else(|| AppError::BadRequest("days is required".into()))?;
    let timezone = normalize_tz(body.timezone);
    let (start_minute, end_minute, days) = validate_window(start, end, &days, &timezone)?;
    let download_limit = validate_limit(body.download_limit.unwrap_or(0), "downloadLimit")?;
    let upload_limit = validate_limit(body.upload_limit.unwrap_or(0), "uploadLimit")?;
    let now = now_epoch();
    let created = {
        let db = lock_db(&state.db)?;
        if db::speed_rule_name_exists(&db, &name, None)? {
            return Err(AppError::InvalidState(format!(
                "a rule named '{name}' already exists"
            )));
        }
        let rule = SpeedRule {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            position: db::next_speed_rule_position(&db)?,
            enabled: body.enabled.unwrap_or(true),
            start_minute,
            end_minute,
            days,
            timezone,
            download_limit,
            upload_limit,
            stop_downloads: body.stop_downloads.unwrap_or(false),
            created_at: now,
            updated_at: now,
        };
        db::insert_speed_rule(&db, &rule)?;
        rule
    };
    bandwidth::apply_bandwidth_state(&state).await;
    state.notify_bandwidth();
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PatchRuleBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    start_minute: Option<i64>,
    #[serde(default)]
    end_minute: Option<i64>,
    #[serde(default)]
    days: Option<Vec<i64>>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    download_limit: Option<i64>,
    #[serde(default)]
    upload_limit: Option<i64>,
    #[serde(default)]
    stop_downloads: Option<bool>,
}

pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchRuleBody>,
) -> Result<Json<SpeedRule>, AppError> {
    let now = now_epoch();
    let updated = {
        let db = lock_db(&state.db)?;
        let mut rule = db::get_speed_rule(&db, &id)?.ok_or(AppError::NotFound)?;
        if let Some(name) = body.name {
            let name = validate_rule_name(&name)?;
            if db::speed_rule_name_exists(&db, &name, Some(&id))? {
                return Err(AppError::InvalidState(format!(
                    "a rule named '{name}' already exists"
                )));
            }
            rule.name = name;
        }
        if let Some(enabled) = body.enabled {
            rule.enabled = enabled;
        }
        let tz_given = body.timezone.is_some();
        let timezone = match body.timezone {
            Some(tz) => normalize_tz(Some(tz)),
            None => rule.timezone.clone(),
        };
        let start = body.start_minute.unwrap_or(rule.start_minute as i64);
        let end = body.end_minute.unwrap_or(rule.end_minute as i64);
        let days_given = body.days.is_some();
        let days: Vec<i64> = match body.days {
            Some(days) => days,
            None => rule.days.iter().map(|d| *d as i64).collect(),
        };
        if body.start_minute.is_some() || body.end_minute.is_some() || days_given || tz_given {
            let (s, e, d) = validate_window(start, end, &days, &timezone)?;
            rule.start_minute = s;
            rule.end_minute = e;
            rule.days = d;
            rule.timezone = timezone;
        }
        if let Some(v) = body.download_limit {
            rule.download_limit = validate_limit(v, "downloadLimit")?;
        }
        if let Some(v) = body.upload_limit {
            rule.upload_limit = validate_limit(v, "uploadLimit")?;
        }
        if let Some(v) = body.stop_downloads {
            rule.stop_downloads = v;
        }
        rule.updated_at = now;
        db::update_speed_rule(&db, &rule)?;
        rule
    };
    bandwidth::apply_bandwidth_state(&state).await;
    state.notify_bandwidth();
    Ok(Json(updated))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    {
        let db = lock_db(&state.db)?;
        if !db::delete_speed_rule(&db, &id)? {
            return Err(AppError::NotFound);
        }
    }
    bandwidth::apply_bandwidth_state(&state).await;
    state.notify_bandwidth();
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct OrderBody {
    pub ids: Vec<String>,
}

pub async fn order(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OrderBody>,
) -> Result<Json<Value>, AppError> {
    let now = now_epoch();
    {
        let db = lock_db(&state.db)?;
        let rules = db::list_speed_rules(&db)?;
        let existing: HashSet<String> = rules.iter().map(|r| r.id.clone()).collect();
        let given: HashSet<String> = body.ids.iter().cloned().collect();
        if body.ids.len() != rules.len() || given.len() != body.ids.len() || existing != given {
            return Err(AppError::BadRequest(
                "ids must be a permutation of all speed rule ids".into(),
            ));
        }
        let tx = db.unchecked_transaction()?;
        db::reorder_speed_rules(&tx, &body.ids, now)?;
        tx.commit()?;
    }
    bandwidth::apply_bandwidth_state(&state).await;
    state.notify_bandwidth();
    Ok(Json(json!({ "ok": true })))
}
