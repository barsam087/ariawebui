use crate::errors::AppError;
use crate::models::Queue;
use crate::services::queues::{self, NewQueue, QueuePatch, QueueScheduleInput};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleBody {
    #[serde(default)]
    start_minute: Option<i64>,
    #[serde(default)]
    end_minute: Option<i64>,
    #[serde(default)]
    days: Option<Vec<i64>>,
    #[serde(default)]
    timezone: Option<String>,
}

fn schedule_input(body: ScheduleBody) -> Result<QueueScheduleInput, AppError> {
    let start_minute = body
        .start_minute
        .ok_or_else(|| AppError::BadRequest("schedule.startMinute is required".into()))?;
    let end_minute = body
        .end_minute
        .ok_or_else(|| AppError::BadRequest("schedule.endMinute is required".into()))?;
    let days = body
        .days
        .ok_or_else(|| AppError::BadRequest("schedule.days is required".into()))?;
    Ok(QueueScheduleInput {
        start_minute,
        end_minute,
        days,
        timezone: body.timezone,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateQueueBody {
    name: String,
    #[serde(default)]
    max_concurrent: Option<i64>,
    #[serde(default)]
    schedule: Option<ScheduleBody>,
}

pub async fn list(State(state): State<Arc<AppState>>) -> Result<Json<Vec<Queue>>, AppError> {
    Ok(Json(queues::list_queues(&state)?))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateQueueBody>,
) -> Result<Response, AppError> {
    let schedule = match body.schedule {
        Some(s) => Some(schedule_input(s)?),
        None => None,
    };
    let q = queues::create_queue(
        &state,
        NewQueue {
            name: body.name,
            max_concurrent: body.max_concurrent,
            schedule,
        },
    )?;
    Ok((StatusCode::CREATED, Json(q)).into_response())
}

fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PatchQueueBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    max_concurrent: Option<Option<i64>>,
    #[serde(default, deserialize_with = "double_option")]
    schedule: Option<Option<ScheduleBody>>,
}

pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchQueueBody>,
) -> Result<Json<Queue>, AppError> {
    let schedule = match body.schedule {
        None => None,
        Some(None) => Some(None),
        Some(Some(s)) => Some(Some(schedule_input(s)?)),
    };
    let q = queues::update_queue(
        &state,
        &id,
        QueuePatch {
            name: body.name,
            max_concurrent: body.max_concurrent,
            schedule,
        },
    )?;
    Ok(Json(q))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeleteQueueQuery {
    #[serde(default)]
    move_to: Option<String>,
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeleteQueueQuery>,
) -> Result<Json<Value>, AppError> {
    queues::delete_queue(&state, &id, q.move_to.as_deref())?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn pause(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Queue>, AppError> {
    Ok(Json(queues::set_queue_paused(&state, &id, true)?))
}

pub async fn resume(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Queue>, AppError> {
    Ok(Json(queues::set_queue_paused(&state, &id, false)?))
}

pub async fn stop_all(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let (_queue, stopped) = queues::stop_all_queue(&state, &id).await?;
    Ok(Json(json!({ "ok": true, "stopped": stopped })))
}

#[derive(Deserialize)]
pub struct OrderBody {
    pub ids: Vec<String>,
}

pub async fn order(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OrderBody>,
) -> Result<Json<Value>, AppError> {
    queues::reorder_queues(&state, &body.ids)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn order_jobs(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<OrderBody>,
) -> Result<Json<Value>, AppError> {
    queues::reorder_queue_jobs(&state, &id, &body.ids)?;
    Ok(Json(json!({ "ok": true })))
}
