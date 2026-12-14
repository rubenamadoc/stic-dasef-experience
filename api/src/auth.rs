//! Autenticación por token bearer y roles.
//!
//! Cada persona o sistema tiene un token propio, configurado por entorno
//! (`API_TOKENS`). Es un paso intermedio entre los roles simulados del frontal
//! y un proveedor de identidad (OIDC), que podrá sustituir a [`Authenticator`]
//! sin tocar los handlers, porque estos solo ven un [`Actor`].

use std::fmt;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use secrecy::{ExposeSecret, SecretString};

use crate::domain::model::WorkerId;
use crate::error::ApiError;
use crate::state::AppState;

/// Quién hace la petición.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Actor {
    /// Oficina: gestiona avisos, citas y asignaciones.
    Office,
    /// Dirección: consulta toda la operativa.
    Direction,
    /// Canal de mensajería (WhatsApp): entrega los mensajes del cliente.
    Channel,
    /// Trabajador de campo.
    Worker(WorkerId),
}

impl Actor {
    /// Interpreta el nombre usado en la configuración.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "oficina" => Some(Actor::Office),
            "direccion" => Some(Actor::Direction),
            "canal" => Some(Actor::Channel),
            other => {
                let id = WorkerId::new(other);
                crate::domain::field::is_known_worker(&id).then_some(Actor::Worker(id))
            }
        }
    }

    /// Indica si puede consultar toda la operativa.
    pub fn sees_everything(&self) -> bool {
        matches!(self, Actor::Office | Actor::Direction)
    }

    /// Trabajador, si lo es.
    pub fn worker(&self) -> Option<&WorkerId> {
        match self {
            Actor::Worker(id) => Some(id),
            _ => None,
        }
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Actor::Office => f.write_str("oficina"),
            Actor::Direction => f.write_str("direccion"),
            Actor::Channel => f.write_str("canal"),
            Actor::Worker(id) => write!(f, "trabajador:{id}"),
        }
    }
}

/// Valida tokens bearer contra la lista configurada.
#[derive(Clone)]
pub struct Authenticator {
    tokens: Vec<(Actor, SecretString)>,
}

impl fmt::Debug for Authenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authenticator")
            .field(
                "actors",
                &self
                    .tokens
                    .iter()
                    .map(|(actor, _)| actor)
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

/// Comparación en tiempo constante respecto al contenido.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (index, byte) in a.iter().enumerate() {
        diff |= usize::from(byte ^ b.get(index).copied().unwrap_or(0));
    }
    diff == 0
}

impl Authenticator {
    /// Crea el validador con los tokens de cada actor.
    pub fn new(tokens: Vec<(Actor, SecretString)>) -> Self {
        Self { tokens }
    }

    /// Identifica al actor de la cabecera `Authorization: Bearer ...`.
    pub fn authenticate(&self, headers: &HeaderMap) -> Option<Actor> {
        let value = headers
            .get(axum::http::header::AUTHORIZATION)?
            .to_str()
            .ok()?;
        let (scheme, token) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let token = token.trim().as_bytes();
        // Se recorren todos los tokens para no revelar cuál coincide por el tiempo.
        self.tokens.iter().fold(None, |found, (actor, secret)| {
            let matches = constant_time_eq(secret.expose_secret().as_bytes(), token);
            found.or(matches.then(|| actor.clone()))
        })
    }
}

/// Middleware que exige un token válido y deja el [`Actor`] en la petición.
pub async fn require_actor(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    match state.auth().authenticate(request.headers()) {
        Some(actor) => {
            tracing::Span::current().record("actor", tracing::field::display(&actor));
            request.extensions_mut().insert(actor);
            next.run(request).await
        }
        None => ApiError::Unauthorized.into_response(),
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Actor>()
            .cloned()
            .ok_or(ApiError::Unauthorized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_str(value).expect("cabecera válida"),
        );
        headers
    }

    #[test]
    fn authenticates_known_tokens_only() {
        let auth = Authenticator::new(vec![
            (
                Actor::Office,
                SecretString::from("token-oficina-0123456789"),
            ),
            (
                Actor::Worker(WorkerId::new("marcos")),
                SecretString::from("token-marcos-0123456789"),
            ),
        ]);
        assert_eq!(
            auth.authenticate(&headers("Bearer token-oficina-0123456789")),
            Some(Actor::Office)
        );
        assert_eq!(
            auth.authenticate(&headers("bearer token-marcos-0123456789")),
            Some(Actor::Worker(WorkerId::new("marcos")))
        );
        assert_eq!(
            auth.authenticate(&headers("Bearer token-oficina-012345678")),
            None
        );
        assert_eq!(
            auth.authenticate(&headers("Basic token-oficina-0123456789")),
            None
        );
        assert_eq!(auth.authenticate(&HeaderMap::new()), None);
    }

    #[test]
    fn parses_actor_names() {
        assert_eq!(Actor::parse("direccion"), Some(Actor::Direction));
        assert_eq!(
            Actor::parse("elena"),
            Some(Actor::Worker(WorkerId::new("elena")))
        );
        assert_eq!(Actor::parse("desconocido"), None);
    }
}
