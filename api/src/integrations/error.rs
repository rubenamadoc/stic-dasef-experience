//! Errores de las integraciones con APIs externas.

use std::time::Duration;

use axum::http::StatusCode;

/// Error de una integración externa.
///
/// El texto de `Display` puede incluir detalles para las trazas; al cliente
/// solo se le envía [`IntegrationError::public_message`].
#[derive(Debug, thiserror::Error)]
pub enum IntegrationError {
    /// El proveedor no respondió a tiempo.
    #[error("tiempo de espera agotado")]
    Timeout,
    /// No se pudo conectar con el proveedor.
    #[error("proveedor no disponible: {0}")]
    Unavailable(String),
    /// El circuit breaker está abierto tras fallos repetidos.
    #[error("circuito abierto por fallos repetidos")]
    CircuitOpen,
    /// El proveedor respondió con un error.
    #[error("el proveedor respondió con el estado {0}")]
    UpstreamStatus(u16),
    /// La respuesta no cumple el contrato esperado.
    #[error("respuesta inválida del proveedor: {0}")]
    InvalidResponse(String),
    /// El proveedor rechazó nuestras credenciales.
    #[error("el proveedor rechazó las credenciales")]
    Authentication,
    /// Límite de peticiones alcanzado (nuestro o del proveedor).
    #[error("límite de peticiones alcanzado")]
    RateLimited {
        /// Espera sugerida.
        retry_after: Option<Duration>,
    },
    /// El recurso no existe en el proveedor.
    #[error("recurso no encontrado en el proveedor")]
    NotFound,
    /// El proveedor no está registrado.
    #[error("proveedor desconocido")]
    UnknownProvider,
    /// El proveedor no ofrece la operación.
    #[error("el proveedor no ofrece esta operación")]
    Unsupported,
    /// Configuración inválida.
    #[error("configuración inválida: {0}")]
    Configuration(String),
}

impl IntegrationError {
    /// Código HTTP de nuestra API para este error.
    pub fn status(&self) -> StatusCode {
        match self {
            IntegrationError::Timeout => StatusCode::GATEWAY_TIMEOUT,
            IntegrationError::Unavailable(_) | IntegrationError::CircuitOpen => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            IntegrationError::UpstreamStatus(_)
            | IntegrationError::InvalidResponse(_)
            | IntegrationError::Authentication => StatusCode::BAD_GATEWAY,
            IntegrationError::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            IntegrationError::NotFound
            | IntegrationError::UnknownProvider
            | IntegrationError::Unsupported => StatusCode::NOT_FOUND,
            IntegrationError::Configuration(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Código estable para el cuerpo del error.
    pub fn code(&self) -> &'static str {
        match self {
            IntegrationError::Timeout => "upstream_timeout",
            IntegrationError::Unavailable(_) => "upstream_unavailable",
            IntegrationError::CircuitOpen => "upstream_circuit_open",
            IntegrationError::UpstreamStatus(_) => "upstream_error",
            IntegrationError::InvalidResponse(_) => "upstream_invalid_response",
            IntegrationError::Authentication => "upstream_authentication",
            IntegrationError::RateLimited { .. } => "rate_limited",
            IntegrationError::NotFound => "not_found",
            IntegrationError::UnknownProvider => "unknown_provider",
            IntegrationError::Unsupported => "unsupported_operation",
            IntegrationError::Configuration(_) => "integration_misconfigured",
        }
    }

    /// Mensaje para el cliente, sin detalles del proveedor.
    pub fn public_message(&self) -> &'static str {
        match self {
            IntegrationError::Timeout => "El servicio externo no ha respondido a tiempo.",
            IntegrationError::Unavailable(_) | IntegrationError::CircuitOpen => {
                "El servicio externo no está disponible. Inténtalo más tarde."
            }
            IntegrationError::UpstreamStatus(_)
            | IntegrationError::InvalidResponse(_)
            | IntegrationError::Authentication => {
                "El servicio externo ha devuelto una respuesta no válida."
            }
            IntegrationError::RateLimited { .. } => "Demasiadas peticiones. Espera un momento.",
            IntegrationError::NotFound => "No se ha encontrado el recurso en el servicio externo.",
            IntegrationError::UnknownProvider => "Proveedor no encontrado.",
            IntegrationError::Unsupported => "El proveedor no ofrece esta operación.",
            IntegrationError::Configuration(_) => {
                "La integración no está configurada correctamente."
            }
        }
    }

    /// Indica si conviene reintentar una operación idempotente.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            IntegrationError::Timeout
                | IntegrationError::Unavailable(_)
                | IntegrationError::UpstreamStatus(500..=599)
                | IntegrationError::RateLimited { .. }
        )
    }
}
