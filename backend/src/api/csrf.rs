use crate::errors::AppError;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, Method, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

fn is_json_or_multipart(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            let v = v.trim_start().to_ascii_lowercase();
            v.starts_with("application/json") || v.starts_with("multipart/form-data")
        })
        .unwrap_or(false)
}

/// Reject state-changing requests that do not declare a JSON or multipart body.
pub async fn csrf_middleware(req: Request<axum::body::Body>, next: Next) -> Response {
    let method = req.method().clone();
    if matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && !is_json_or_multipart(req.headers())
    {
        return AppError::BadRequest(
            "state-changing requests require Content-Type application/json or multipart/form-data"
                .into(),
        )
        .into_response();
    }
    next.run(req).await
}
