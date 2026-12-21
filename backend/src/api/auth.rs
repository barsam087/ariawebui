use crate::errors::AppError;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use axum::http::header::{CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rand::RngCore;
use serde::Deserialize;
use std::sync::Arc;
use subtle::ConstantTimeEq;

pub const COOKIE_NAME: &str = "ariawebui_session";

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max = a.len().max(b.len());
    let mut len_diff = a.len() ^ b.len();
    let mut diff: u8 = (len_diff & 0xff) as u8;
    len_diff >>= 8;
    diff |= (len_diff & 0xff) as u8;
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff.ct_eq(&0u8).into()
}

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn cookie_token(headers: &HeaderMap) -> Option<[u8; 32]> {
    for value in headers.get_all(COOKIE).iter() {
        let Ok(s) = value.to_str() else {
            continue;
        };
        for part in s.split(';') {
            let part = part.trim();
            if let Some((name, val)) = part.split_once('=')
                && name.trim() == COOKIE_NAME
            {
                return decode_hex_32(val.trim());
            }
        }
    }
    None
}

pub fn is_authenticated(state: &AppState, headers: &HeaderMap) -> bool {
    if state.auth.password.is_none() {
        return true;
    }
    let Some(tok) = cookie_token(headers) else {
        return false;
    };
    state
        .auth
        .tokens
        .lock()
        .map(|t| t.contains(&tok))
        .unwrap_or(false)
}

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

pub async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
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
    let path = req.uri().path();
    if matches!(
        path,
        "/api/health" | "/health" | "/api/auth/login" | "/auth/login"
    ) {
        return next.run(req).await;
    }
    if !is_authenticated(&state, req.headers()) {
        return AppError::Unauthorized.into_response();
    }
    next.run(req).await
}

#[derive(Deserialize)]
pub struct LoginBody {
    pub password: String,
}

fn cookie_value(state: &AppState, value: &str, max_age: Option<&str>) -> String {
    let mut c = format!("{COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path=/");
    if let Some(age) = max_age {
        c.push_str("; Max-Age=");
        c.push_str(age);
    }
    if state.config.cookie_secure {
        c.push_str("; Secure");
    }
    c
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    Json(body): Json<LoginBody>,
) -> Result<Response, AppError> {
    let Some(expected) = state.auth.password.as_deref() else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    if !constant_time_eq(body.password.as_bytes(), expected.as_bytes()) {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        return Err(AppError::Unauthorized);
    }
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    if let Ok(mut tokens) = state.auth.tokens.lock() {
        tokens.insert(raw);
    }
    let hex = encode_hex(&raw);
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie_value(&state, &hex, None)) {
        resp.headers_mut().insert(SET_COOKIE, v);
    }
    Ok(resp)
}

pub async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(tok) = cookie_token(&headers)
        && let Ok(mut tokens) = state.auth.tokens.lock()
    {
        tokens.remove(&tok);
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie_value(&state, "", Some("0"))) {
        resp.headers_mut().insert(SET_COOKIE, v);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn hex_round_trip() {
        let raw = [0xabu8; 32];
        let hex = encode_hex(&raw);
        assert_eq!(decode_hex_32(&hex), Some(raw));
        assert_eq!(decode_hex_32("zz"), None);
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        let raw = [7u8; 32];
        let val = format!("other=1; {COOKIE_NAME}={}", encode_hex(&raw));
        h.insert(COOKIE, HeaderValue::from_str(&val).unwrap());
        assert_eq!(cookie_token(&h), Some(raw));
    }
}
