//! Comprobaciones de salud, sin autenticación.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;

use crate::state::AppState;

/// Estado del servicio.
#[derive(Serialize)]
pub struct Health {
    /// `ok` o `unavailable`.
    pub status: &'static str,
}

/// `GET /health`: el proceso responde.
pub async fn live() -> Json<Health> {
    Json(Health { status: "ok" })
}

/// `GET /health/ready`: la base de datos responde.
pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<Health>) {
    match state.service().store().ping().await {
        Ok(()) => (StatusCode::OK, Json(Health { status: "ok" })),
        Err(error) => {
            tracing::warn!(%error, "la base de datos no responde");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "unavailable",
                }),
            )
        }
    }
}
