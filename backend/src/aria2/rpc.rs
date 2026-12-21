use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, thiserror::Error)]
pub enum RpcError {
    #[error("aria2 error {code}: {message}")]
    Aria2 { code: i64, message: String },
    #[error("aria2 transport error: {0}")]
    Transport(String),
    #[error("aria2 protocol error: {0}")]
    Protocol(String),
}

impl RpcError {
    pub fn is_gid_not_found(&self) -> bool {
        match self {
            RpcError::Aria2 { message, .. } => {
                message.to_ascii_lowercase().contains("is not found")
            }
            _ => false,
        }
    }
}

pub struct RpcClient {
    http: reqwest::Client,
    url: String,
    secret: String,
    next_id: AtomicU64,
}

impl RpcClient {
    pub fn new(port: u16, secret: String) -> Result<Self, RpcError> {
        let url = format!("http://127.0.0.1:{port}/jsonrpc");
        Self::from_url(url, secret)
    }

    pub fn from_url(url: String, secret: String) -> Result<Self, RpcError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            url,
            secret,
            next_id: AtomicU64::new(1),
        })
    }

    pub async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Vec<Value>,
    ) -> Result<T, RpcError> {
        let mut all_params = Vec::with_capacity(params.len() + 1);
        if !self.secret.is_empty() {
            all_params.push(Value::String(format!("token:{}", self.secret)));
        }
        all_params.extend(params);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": all_params,
        });
        let resp = self
            .http
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        // aria2 answers JSON-RPC errors (e.g. "GID ... is not found") with HTTP 400 and a
        // JSON-RPC error body, so parse the body before looking at the HTTP status.
        let text = resp
            .text()
            .await
            .map_err(|e| RpcError::Protocol(format!("cannot read response body: {e}")))?;
        let mut value: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                if !status.is_success() {
                    return Err(RpcError::Protocol(format!("HTTP status {status}")));
                }
                return Err(RpcError::Protocol(format!("invalid JSON response: {e}")));
            }
        };
        if let Some(err) = value.get("error").and_then(|e| e.as_object()) {
            let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
            let message = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown aria2 error")
                .to_string();
            return Err(RpcError::Aria2 { code, message });
        }
        if !status.is_success() {
            return Err(RpcError::Protocol(format!("HTTP status {status}")));
        }
        let result = value
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| RpcError::Protocol("missing result field".into()))?;
        serde_json::from_value(result)
            .map_err(|e| RpcError::Protocol(format!("unexpected result shape: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Mock {
        seen: Arc<Mutex<Vec<Value>>>,
        reply: Value,
        status: u16,
    }

    async fn handler(
        State(m): State<Mock>,
        Json(body): Json<Value>,
    ) -> (axum::http::StatusCode, Json<Value>) {
        m.seen.lock().unwrap().push(body);
        (
            axum::http::StatusCode::from_u16(m.status).unwrap(),
            Json(m.reply.clone()),
        )
    }

    async fn mock_client(reply: Value, status: u16) -> (RpcClient, Arc<Mutex<Vec<Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mock = Mock {
            seen: seen.clone(),
            reply,
            status,
        };
        let app = Router::new()
            .route("/jsonrpc", post(handler))
            .with_state(mock);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client =
            RpcClient::from_url(format!("http://{addr}/jsonrpc"), "s3cret".into()).unwrap();
        (client, seen)
    }

    #[tokio::test]
    async fn prepends_token_param() {
        let (client, seen) =
            mock_client(json!({"jsonrpc":"2.0","id":1,"result":"1.37.0"}), 200).await;
        let v: String = client.call("aria2.getVersion", vec![]).await.unwrap();
        assert_eq!(v, "1.37.0");
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["method"], "aria2.getVersion");
        assert_eq!(body["params"][0], "token:s3cret");
        assert_eq!(body["params"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn maps_rpc_error() {
        let (client, _) = mock_client(
            json!({"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"GID 123 is not found"}}),
            200,
        )
        .await;
        let err: RpcError = client
            .call::<Value>("aria2.tellStatus", vec![json!("123")])
            .await
            .unwrap_err();
        match &err {
            RpcError::Aria2 { code, message } => {
                assert_eq!(*code, 1);
                assert!(message.contains("is not found"));
            }
            _ => panic!("wrong error"),
        }
        assert!(err.is_gid_not_found());
    }

    #[tokio::test]
    async fn maps_rpc_error_sent_with_http_400() {
        // Real aria2 replies HTTP 400 for JSON-RPC errors such as unknown GIDs.
        let (client, _) = mock_client(
            json!({"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"GID#abc is not found"}}),
            400,
        )
        .await;
        let err = client
            .call::<Value>("aria2.tellStatus", vec![json!("abc")])
            .await
            .unwrap_err();
        assert!(
            matches!(err, RpcError::Aria2 { code: 1, .. }),
            "got {err:?}"
        );
        assert!(err.is_gid_not_found());
    }

    #[tokio::test]
    async fn non_json_error_body_is_protocol_error() {
        let (client, seen) = mock_client(json!("plain"), 502).await;
        let err = client
            .call::<Value>("aria2.getVersion", vec![])
            .await
            .unwrap_err();
        let _ = seen;
        assert!(matches!(err, RpcError::Protocol(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn maps_transport_error() {
        // Nothing listening on this port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let client = RpcClient::new(port, String::new()).unwrap();
        let err = client
            .call::<Value>("aria2.getVersion", vec![])
            .await
            .unwrap_err();
        assert!(matches!(err, RpcError::Transport(_)));
    }
}
