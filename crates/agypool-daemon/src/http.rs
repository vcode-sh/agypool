use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tokio::net::TcpListener;
use tracing::info;

use crate::{DaemonError, DaemonState};

pub async fn serve_http_quota(state: Arc<DaemonState>) -> Result<(), DaemonError> {
    let bind_addr = state.config.http_quota.bind.clone();
    let quota_path = if state.config.http_quota.path.starts_with('/') {
        state.config.http_quota.path.clone()
    } else {
        format!("/{}", state.config.http_quota.path)
    };

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/status", get(status_handler))
        .route(&quota_path, get(t3_quota_handler))
        .with_state(state);

    let listener = TcpListener::bind(&bind_addr).await?;
    info!(bind = %bind_addr, path = %quota_path, "HTTP quota server listening");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health_handler() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn status_handler(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !authorized(&state.config.http_quota.bearer_token, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let status = state.handle_ipc(agypool_core::ipc::IpcRequest::Status);
    Json(status).into_response()
}

async fn t3_quota_handler(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !authorized(&state.config.http_quota.bearer_token, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(state.build_t3_http_quota()).into_response()
}

fn authorized(expected_token: &str, headers: &HeaderMap) -> bool {
    if expected_token.trim().is_empty() {
        return true;
    }
    let Some(raw) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.strip_prefix("Bearer ")
        .is_some_and(|provided| provided == expected_token)
}
