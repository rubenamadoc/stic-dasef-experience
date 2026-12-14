//! Exposición de los servicios externos a través de nuestra API.
//!
//! Solo hay endpoints tipados que devuelven DTOs propios; no existe un proxy
//! genérico hacia los proveedores.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use serde::Serialize;
use tower_http::request_id::RequestId;
use tower_http::timeout::TimeoutLayer;

use super::error::IntegrationError;
use super::layers::{ActorRateLimiter, rate_limit};
use super::provider::{CallContext, ClaimReference, ExternalClaim};
use crate::auth::Actor;
use crate::error::ApiError;
use crate::http::dto::ListResponse;
use crate::state::AppState;

/// Proveedor registrado.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    /// Identificador.
    pub id: String,
    /// Tipo.
    pub kind: &'static str,
    /// Capacidades.
    pub capabilities: Vec<&'static str>,
}

/// Resultado de la comprobación de salud.
#[derive(Serialize)]
pub struct ProviderHealth {
    /// Identificador.
    pub id: String,
    /// `ok` si responde.
    pub status: &'static str,
}

fn context(request_id: Option<axum::Extension<RequestId>>) -> CallContext {
    CallContext {
        request_id: request_id
            .and_then(|axum::Extension(id)| id.header_value().to_str().ok().map(str::to_owned)),
    }
}

fn require_backoffice(actor: &Actor) -> Result<(), ApiError> {
    if actor.sees_everything() {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<ListResponse<ProviderView>>, ApiError> {
    require_backoffice(&actor)?;
    Ok(Json(ListResponse::new(
        state
            .providers()
            .all()
            .map(|provider| ProviderView {
                id: provider.id().to_string(),
                kind: provider.kind(),
                capabilities: provider.capabilities(),
            })
            .collect(),
    )))
}

async fn health(
    State(state): State<AppState>,
    actor: Actor,
    Path(provider): Path<String>,
    request_id: Option<axum::Extension<RequestId>>,
) -> Result<Json<ProviderHealth>, ApiError> {
    require_backoffice(&actor)?;
    let provider = state
        .providers()
        .get(&provider)
        .ok_or(IntegrationError::UnknownProvider)?;
    provider.health_check(&context(request_id)).await?;
    Ok(Json(ProviderHealth {
        id: provider.id().to_string(),
        status: "ok",
    }))
}

async fn claim(
    State(state): State<AppState>,
    actor: Actor,
    Path((provider, reference)): Path<(String, String)>,
    request_id: Option<axum::Extension<RequestId>>,
) -> Result<Json<ExternalClaim>, ApiError> {
    require_backoffice(&actor)?;
    let reference = ClaimReference::parse(&reference)
        .ok_or_else(|| ApiError::Validation("referencia de siniestro no válida".to_owned()))?;
    let provider = state
        .providers()
        .get(&provider)
        .ok_or(IntegrationError::UnknownProvider)?;
    let insurer = provider.insurer().ok_or(IntegrationError::Unsupported)?;
    let ctx = context(request_id);
    tracing::info!(provider = %provider.id(), "consulta de siniestro externo");
    Ok(Json(insurer.claim(&ctx, &reference).await?))
}

/// Rutas de integración con su límite por actor y su timeout global.
pub fn router(limiter: Arc<ActorRateLimiter>, timeout: Duration) -> Router<AppState> {
    Router::new()
        .route("/integraciones", get(list))
        .route("/integraciones/{provider}/salud", get(health))
        .route(
            "/aseguradoras/{provider}/siniestros/{reference}",
            get(claim),
        )
        .layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            timeout,
        ))
        .layer(from_fn_with_state(limiter, rate_limit))
}
