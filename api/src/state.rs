//! Estado compartido por los handlers.

use std::sync::Arc;
use std::time::Duration;

use crate::auth::Authenticator;
use crate::integrations::ProviderRegistry;
use crate::integrations::layers::ActorRateLimiter;
use crate::service::NoticeService;

/// Piezas con las que se construye el estado de la aplicación.
#[derive(Debug)]
pub struct StateParts {
    /// Casos de uso de los avisos.
    pub service: NoticeService,
    /// Validador de tokens.
    pub auth: Authenticator,
    /// Proveedores externos.
    pub providers: ProviderRegistry,
    /// Activa el reinicio de la demo.
    pub demo_mode: bool,
    /// Peticiones por minuto y actor a las rutas de integración.
    pub integrations_rate_per_minute: u32,
    /// Timeout de las rutas de integración.
    pub integrations_timeout: Duration,
}

#[derive(Debug)]
struct Inner {
    service: NoticeService,
    auth: Authenticator,
    providers: ProviderRegistry,
    demo_mode: bool,
    integrations_limiter: Arc<ActorRateLimiter>,
    integrations_timeout: Duration,
}

/// Estado de la aplicación, barato de clonar.
#[derive(Clone, Debug)]
pub struct AppState(Arc<Inner>);

impl AppState {
    /// Crea el estado.
    pub fn new(parts: StateParts) -> Self {
        Self(Arc::new(Inner {
            service: parts.service,
            auth: parts.auth,
            providers: parts.providers,
            demo_mode: parts.demo_mode,
            integrations_limiter: Arc::new(ActorRateLimiter::new(
                parts.integrations_rate_per_minute,
            )),
            integrations_timeout: parts.integrations_timeout,
        }))
    }

    /// Casos de uso de los avisos.
    pub fn service(&self) -> &NoticeService {
        &self.0.service
    }

    /// Validador de tokens.
    pub fn auth(&self) -> &Authenticator {
        &self.0.auth
    }

    /// Proveedores externos.
    pub fn providers(&self) -> &ProviderRegistry {
        &self.0.providers
    }

    /// Indica si está activo el modo demostración.
    pub fn demo_mode(&self) -> bool {
        self.0.demo_mode
    }

    /// Limitador de las rutas de integración.
    pub fn integrations_limiter(&self) -> Arc<ActorRateLimiter> {
        Arc::clone(&self.0.integrations_limiter)
    }

    /// Timeout de las rutas de integración.
    pub fn integrations_timeout(&self) -> Duration {
        self.0.integrations_timeout
    }
}
