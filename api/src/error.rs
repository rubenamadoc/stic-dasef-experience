//! Error único de la API y su traducción a respuestas HTTP.
//!
//! Todos los handlers devuelven [`ApiError`]. El cuerpo siempre tiene la forma
//! `{"error": {"code": "...", "message": "..."}}`. Los detalles internos
//! (SQL, proveedores externos) se registran en las trazas, nunca en la respuesta.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::domain::machine::Rejection;
use crate::integrations::IntegrationError;
use crate::service::ServiceError;

/// Error de la API.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Falta el token o no es válido.
    #[error("se requiere un token válido")]
    Unauthorized,
    /// El actor no tiene permiso.
    #[error("no tienes permiso para esta operación")]
    Forbidden,
    /// Recurso inexistente.
    #[error("recurso no encontrado")]
    NotFound,
    /// Entrada inválida.
    #[error("{0}")]
    Validation(String),
    /// Conflicto con el estado actual.
    #[error("{0}")]
    Conflict(String),
    /// Operación deshabilitada en esta instalación.
    #[error("{0}")]
    Disabled(&'static str),
    /// Cuerpo ilegible: JSON mal formado, tipo de contenido incorrecto o demasiado grande.
    #[error("{message}")]
    InvalidBody {
        /// Estado HTTP (400, 413, 415 o 422).
        status: StatusCode,
        /// Descripción para el cliente.
        message: String,
    },
    /// Error de una integración externa.
    #[error(transparent)]
    Integration(#[from] IntegrationError),
    /// Error interno.
    #[error("error interno")]
    Internal(String),
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: ErrorDetail<'a>,
}

#[derive(Serialize)]
struct ErrorDetail<'a> {
    code: &'a str,
    message: String,
}

impl ApiError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_error"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            ApiError::Disabled(_) => (StatusCode::NOT_FOUND, "disabled"),
            ApiError::InvalidBody { status, .. } => (*status, "invalid_body"),
            ApiError::Integration(error) => (error.status(), error.code()),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        }
    }

    fn public_message(&self) -> String {
        match self {
            ApiError::Integration(error) => error.public_message().to_owned(),
            ApiError::Internal(_) => "Se ha producido un error interno.".to_owned(),
            other => other.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        match &self {
            ApiError::Internal(detail) => tracing::error!(%detail, "error interno"),
            ApiError::Integration(error) => tracing::warn!(%error, "error de integración"),
            _ => {}
        }
        let body = ErrorBody {
            error: ErrorDetail {
                code,
                message: self.public_message(),
            },
        };
        let mut response = (status, Json(body)).into_response();
        if let ApiError::Integration(IntegrationError::RateLimited { retry_after }) = &self {
            let seconds = retry_after.map_or(1, |delay| delay.as_secs().max(1));
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        let message = match &rejection {
            // El detalle de serde describe la entrada del propio cliente: es útil y no filtra nada interno.
            JsonRejection::JsonDataError(error) => {
                format!("cuerpo JSON no válido: {}", error.body_text())
            }
            JsonRejection::JsonSyntaxError(_) => "el cuerpo no es un JSON válido".to_owned(),
            JsonRejection::MissingJsonContentType(_) => {
                "se esperaba Content-Type: application/json".to_owned()
            }
            _ if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                "el cuerpo es demasiado grande".to_owned()
            }
            _ => "no se pudo leer el cuerpo de la petición".to_owned(),
        };
        ApiError::InvalidBody {
            status: rejection.status(),
            message,
        }
    }
}

impl From<Rejection> for ApiError {
    fn from(rejection: Rejection) -> Self {
        match rejection {
            Rejection::NotAssigned => ApiError::Forbidden,
            Rejection::InvalidReport | Rejection::EmptyMessage | Rejection::InvalidSettings(_) => {
                ApiError::Validation(rejection.to_string())
            }
            Rejection::InvalidTransition(_)
            | Rejection::NotAvailable
            | Rejection::NoViablePlan
            | Rejection::SlotUnavailable => ApiError::Conflict(rejection.to_string()),
        }
    }
}

impl From<ServiceError> for ApiError {
    fn from(error: ServiceError) -> Self {
        match error {
            ServiceError::NotFound => ApiError::NotFound,
            ServiceError::Duplicate => ApiError::Conflict(error.to_string()),
            ServiceError::Rejected(rejection) => rejection.into(),
            ServiceError::Store(store) => ApiError::Internal(store.to_string()),
            ServiceError::Chat(chat) => ApiError::Internal(chat.to_string()),
        }
    }
}
