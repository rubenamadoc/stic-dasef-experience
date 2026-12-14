//! Router HTTP y capas transversales.
//!
//! Orden de las capas (de fuera hacia dentro): ID de correlación, trazas,
//! propagación del ID en la respuesta, CORS, timeout global y límite de
//! cuerpo. Las rutas de `/api/v1` exigen token; las de integración añaden su
//! propio límite por actor y un timeout más corto.

pub mod dto;
mod extract;
mod health;
mod notices;
mod operations;

use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post, put};
use tower::ServiceBuilder;
use tower_http::LatencyUnit;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};

use crate::auth::require_actor;
use crate::error::ApiError;
use crate::integrations;
use crate::state::AppState;

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Opciones transversales del router.
#[derive(Clone, Debug)]
pub struct HttpOptions {
    /// Timeout global de las peticiones.
    pub request_timeout: Duration,
    /// Orígenes permitidos por CORS.
    pub cors_origins: Vec<HeaderValue>,
    /// Tamaño máximo del cuerpo.
    pub body_limit_bytes: usize,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(15),
            cors_origins: Vec::new(),
            body_limit_bytes: 1024 * 1024,
        }
    }
}

async fn not_found() -> ApiError {
    ApiError::NotFound
}

/// Construye el router completo de la API.
pub fn router(state: AppState, options: HttpOptions) -> Router {
    let api = Router::new()
        .route("/avisos", get(notices::list).post(notices::create))
        .route("/avisos/{id}", get(notices::detail))
        .route("/avisos/{id}/acciones", post(notices::act))
        .route("/avisos/{id}/historial", get(notices::history))
        .route(
            "/avisos/{id}/conversacion",
            get(notices::conversation).post(notices::customer_message),
        )
        .route("/avisos/{id}/parte", get(notices::report))
        .route("/alertas", get(operations::alerts))
        .route("/trabajadores", get(operations::workers))
        .route("/agenda", get(operations::agenda))
        .route(
            "/guardias/configuracion",
            get(operations::guard_settings).put(operations::configure_guard),
        )
        .route("/guardias/resumen", put(operations::summary_time))
        .route("/demo/reinicio", post(operations::reset_demo))
        .merge(integrations::routes::router(
            state.integrations_limiter(),
            state.integrations_timeout(),
        ))
        .layer(from_fn_with_state(state.clone(), require_actor));

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(options.cors_origins))
        .allow_methods([Method::GET, Method::POST, Method::PUT])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, REQUEST_ID])
        .expose_headers([REQUEST_ID]);

    let trace = TraceLayer::new_for_http()
        .on_response(
            DefaultOnResponse::new()
                .level(tracing::Level::INFO)
                .latency_unit(LatencyUnit::Millis),
        )
        .make_span_with(|request: &Request<_>| {
            let request_id = request
                .headers()
                .get(&REQUEST_ID)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            // Solo el método y la ruta: la query y las cabeceras pueden llevar datos sensibles.
            tracing::info_span!(
                "http",
                method = %request.method(),
                path = %request.uri().path(),
                request_id = %request_id,
                actor = tracing::field::Empty,
            )
        });

    Router::new()
        .route("/health", get(health::live))
        .route("/health/ready", get(health::ready))
        .nest("/api/v1", api)
        .fallback(not_found)
        .layer(
            ServiceBuilder::new()
                .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
                .layer(trace)
                .layer(PropagateRequestIdLayer::new(REQUEST_ID))
                .layer(cors)
                .layer(TimeoutLayer::with_status_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    options.request_timeout,
                ))
                .layer(DefaultBodyLimit::max(options.body_limit_bytes)),
        )
        .with_state(state)
}
