//! Capas propias del grupo de rutas de integración.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::client::TokenBucket;
use super::error::IntegrationError;
use crate::auth::Actor;
use crate::error::ApiError;

/// Límite de peticiones por actor para las rutas de integración.
///
/// Protege a los proveedores externos (y su cuota) de un cliente que haga
/// demasiadas consultas. El número de actores está acotado por los tokens
/// configurados, así que el mapa no crece sin límite.
#[derive(Debug)]
pub struct ActorRateLimiter {
    per_minute: u32,
    buckets: Mutex<HashMap<String, Arc<TokenBucket>>>,
}

impl ActorRateLimiter {
    /// Crea el limitador.
    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute: per_minute.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn bucket(&self, actor: &Actor) -> Arc<TokenBucket> {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets
            .entry(actor.to_string())
            .or_insert_with(|| {
                Arc::new(TokenBucket::new(
                    self.per_minute,
                    f64::from(self.per_minute) / 60.0,
                ))
            })
            .clone()
    }
}

/// Middleware: responde 429 cuando el actor supera su límite.
pub async fn rate_limit(
    State(limiter): State<Arc<ActorRateLimiter>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(actor) = request.extensions().get::<Actor>().cloned() else {
        return ApiError::Unauthorized.into_response();
    };
    match limiter.bucket(&actor).try_acquire() {
        Ok(()) => next.run(request).await,
        Err(wait) => ApiError::Integration(IntegrationError::RateLimited {
            retry_after: Some(wait),
        })
        .into_response(),
    }
}
