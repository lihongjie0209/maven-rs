use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde::Serialize;

use crate::state::AppState;

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    repos:  Vec<String>,
}

pub async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let inner = state.load();
    let repos = inner.repos.iter().map(|(k, _)| k.clone()).collect();
    (
        StatusCode::OK,
        Json(HealthResponse { status: "ok", repos }),
    )
}
