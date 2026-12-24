use crate::errors::AppError;
use crate::models::{Kind, Repeat};
use crate::services::jobs::{
    self, JobPatch, NewJob, Upload, clear_completed_jobs, create_job, delete_job, list_jobs,
    patch_job, pause_job, resume_job, retry_job, start_now as start_now_service,
};
use crate::state::AppState;
use axum::Json;
use axum::extract::{FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{StatusCode, header::CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    pub status: Option<String>,
    pub queue_id: Option<String>,
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<crate::models::Job>>, AppError> {
    let jobs = list_jobs(&state, q.status.as_deref(), q.queue_id.as_deref())?;
    Ok(Json(jobs))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    kind: String,
    #[serde(default)]
    uris: Option<Vec<String>>,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    queue_id: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
    #[serde(default)]
    scheduled_at: Option<i64>,
    #[serde(default)]
    repeat: Option<Repeat>,
    #[serde(default)]
    timezone: Option<String>,
}

fn parse_repeat_opt(s: Option<String>) -> Result<Option<Repeat>, AppError> {
    match s.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => Repeat::parse(v)
            .map(Some)
            .ok_or_else(|| AppError::BadRequest(format!("invalid repeat '{v}'"))),
    }
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    req: Request,
) -> Result<Response, AppError> {
    let ct = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let job = if ct.starts_with("application/json") {
        let body = axum::body::to_bytes(req.into_body(), crate::api::BODY_LIMIT)
            .await
            .map_err(|_| AppError::BadRequest("request body too large or unreadable".into()))?;
        let b: CreateBody = serde_json::from_slice(&body)
            .map_err(|e| AppError::BadRequest(format!("invalid JSON body: {e}")))?;
        let kind = Kind::parse(&b.kind)
            .ok_or_else(|| AppError::BadRequest(format!("invalid kind '{}'", b.kind)))?;
        if !matches!(kind, Kind::Uri | Kind::Magnet) {
            return Err(AppError::BadRequest(
                "torrent and metalink jobs must be created with multipart/form-data uploads".into(),
            ));
        }
        create_job(
            &state,
            NewJob {
                kind,
                uris: b.uris,
                dir: b.dir.unwrap_or_default(),
                queue_id: b.queue_id,
                options: b.options.unwrap_or_default(),
                scheduled_at: b.scheduled_at,
                repeat: b.repeat,
                timezone: b.timezone,
                upload: None,
            },
        )?
    } else if ct.starts_with("multipart/form-data") {
        let mut mp = Multipart::from_request(req, &state)
            .await
            .map_err(|e| AppError::BadRequest(format!("invalid multipart body: {e}")))?;
        let mut kind: Option<String> = None;
        let mut file: Option<(String, Vec<u8>)> = None;
        let mut dir = String::new();
        let mut queue_id: Option<String> = None;
        let mut options = Map::new();
        let mut scheduled_at: Option<i64> = None;
        let mut repeat: Option<String> = None;
        let mut timezone: Option<String> = None;
        while let Some(field) = mp
            .next_field()
            .await
            .map_err(|e| AppError::BadRequest(format!("invalid multipart field: {e}")))?
        {
            let name = field.name().unwrap_or("").to_string();
            match name.as_str() {
                "file" => {
                    let fname = field.file_name().unwrap_or("upload").to_string();
                    let data = field
                        .bytes()
                        .await
                        .map_err(|e| AppError::BadRequest(format!("invalid upload: {e}")))?;
                    if data.len() > 10 * 1024 * 1024 {
                        return Err(AppError::BadRequest("uploaded file exceeds 10 MB".into()));
                    }
                    file = Some((fname, data.to_vec()));
                }
                "kind" => kind = Some(text_field(field).await?),
                "dir" => dir = text_field(field).await?,
                "queueId" => queue_id = Some(text_field(field).await?),
                "options" => {
                    let s = text_field(field).await?;
                    if !s.trim().is_empty() {
                        options = serde_json::from_str(&s).map_err(|e| {
                            AppError::BadRequest(format!("invalid options JSON: {e}"))
                        })?;
                    }
                }
                "scheduledAt" => {
                    let s = text_field(field).await?;
                    if !s.trim().is_empty() {
                        scheduled_at = Some(s.trim().parse::<i64>().map_err(|_| {
                            AppError::BadRequest("scheduledAt must be an epoch timestamp".into())
                        })?);
                    }
                }
                "repeat" => repeat = Some(text_field(field).await?),
                "timezone" => timezone = Some(text_field(field).await?),
                _ => {
                    let _ = field.bytes().await;
                }
            }
        }
        let kind_s = kind.ok_or_else(|| AppError::BadRequest("missing kind field".into()))?;
        let kind = Kind::parse(&kind_s)
            .ok_or_else(|| AppError::BadRequest(format!("invalid kind '{kind_s}'")))?;
        if !matches!(kind, Kind::Torrent | Kind::Metalink) {
            return Err(AppError::BadRequest(
                "multipart uploads are only valid for torrent and metalink jobs".into(),
            ));
        }
        let (filename, bytes) =
            file.ok_or_else(|| AppError::BadRequest("missing file upload".into()))?;
        create_job(
            &state,
            NewJob {
                kind,
                uris: None,
                dir,
                queue_id,
                options,
                scheduled_at,
                repeat: parse_repeat_opt(repeat)?,
                timezone,
                upload: Some(Upload { filename, bytes }),
            },
        )?
    } else {
        return Err(AppError::BadRequest(
            "Content-Type must be application/json or multipart/form-data".into(),
        ));
    };
    Ok((StatusCode::CREATED, Json(job)).into_response())
}

async fn text_field(field: axum::extract::multipart::Field<'_>) -> Result<String, AppError> {
    field
        .text()
        .await
        .map_err(|e| AppError::BadRequest(format!("invalid multipart field: {e}")))
}

fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    // Missing fields use #[serde(default)] => None. A present field (including null)
    // reaches this function: null => Some(None), value => Some(Some(value)).
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PatchBody {
    #[serde(default, deserialize_with = "double_option")]
    scheduled_at: Option<Option<i64>>,
    #[serde(default, rename = "repeat", deserialize_with = "double_option")]
    repeat: Option<Option<Repeat>>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    options: Option<Map<String, Value>>,
    #[serde(default)]
    queue_id: Option<String>,
}

pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchBody>,
) -> Result<Json<crate::models::Job>, AppError> {
    let job = patch_job(
        &state,
        &id,
        JobPatch {
            scheduled_at: body.scheduled_at,
            repeat: body.repeat,
            timezone: body.timezone,
            dir: body.dir,
            options: body.options,
            queue_id: body.queue_id,
        },
    )?;
    Ok(Json(job))
}

pub async fn pause(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::Job>, AppError> {
    Ok(Json(pause_job(&state, &id).await?))
}

pub async fn resume(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::Job>, AppError> {
    Ok(Json(resume_job(&state, &id).await?))
}

pub async fn cancel(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::Job>, AppError> {
    Ok(Json(jobs::cancel_job(&state, &id).await?))
}

pub async fn retry(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::Job>, AppError> {
    Ok(Json(retry_job(&state, &id)?))
}

pub async fn start_now(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<crate::models::Job>, AppError> {
    Ok(Json(start_now_service(&state, &id)?))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClearCompletedBody {
    #[serde(default)]
    pub queue_id: Option<String>,
    #[serde(default)]
    pub delete_files: bool,
}

pub async fn clear_completed(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ClearCompletedBody>,
) -> Result<Json<Value>, AppError> {
    let (removed, files) =
        clear_completed_jobs(&state, body.queue_id.as_deref(), body.delete_files).await?;
    Ok(Json(
        serde_json::json!({ "ok": true, "removed": removed, "filesDeleted": files }),
    ))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeleteQuery {
    #[serde(default)]
    pub delete_files: Option<bool>,
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Value>, AppError> {
    let files = delete_job(&state, &id, q.delete_files.unwrap_or(false)).await?;
    Ok(Json(
        serde_json::json!({ "ok": true, "filesDeleted": files }),
    ))
}
