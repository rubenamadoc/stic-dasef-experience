//! Cliente HTTP compartido por los proveedores.
//!
//! Aplica timeouts de conexión y de petición, reutiliza conexiones, reintenta
//! con backoff exponencial y jitter **solo** los métodos idempotentes, limita la
//! tasa de peticiones salientes y corta las llamadas con un circuit breaker tras
//! fallos repetidos. No sigue redirecciones, para que un proveedor no pueda
//! desviar las peticiones (ni sus credenciales) a otro host.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use reqwest::{Method, Request, Response, StatusCode, header};
use serde::de::DeserializeOwned;

use super::error::IntegrationError;

/// Ajustes del circuit breaker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreakerSettings {
    /// Fallos consecutivos que abren el circuito.
    pub failure_threshold: u32,
    /// Tiempo que permanece abierto antes de probar de nuevo.
    pub open_for: Duration,
}

/// Ajustes del cliente HTTP de un proveedor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpSettings {
    /// Timeout de conexión.
    pub connect_timeout: Duration,
    /// Timeout total de cada intento.
    pub request_timeout: Duration,
    /// Reintentos adicionales para métodos idempotentes.
    pub max_retries: u32,
    /// Espera base del backoff.
    pub retry_base_delay: Duration,
    /// Espera máxima del backoff.
    pub retry_max_delay: Duration,
    /// Peticiones por segundo permitidas hacia el proveedor.
    pub rate_limit_per_second: Option<u32>,
    /// Circuit breaker, si está habilitado.
    pub breaker: Option<BreakerSettings>,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(2),
            request_timeout: Duration::from_secs(5),
            max_retries: 2,
            retry_base_delay: Duration::from_millis(100),
            retry_max_delay: Duration::from_secs(2),
            rate_limit_per_second: None,
            breaker: Some(BreakerSettings {
                failure_threshold: 5,
                open_for: Duration::from_secs(30),
            }),
        }
    }
}

#[derive(Debug)]
enum BreakerState {
    Closed { failures: u32 },
    Open { until: Instant },
    HalfOpen,
}

/// Circuit breaker por proveedor.
#[derive(Debug)]
pub struct CircuitBreaker {
    settings: BreakerSettings,
    state: Mutex<BreakerState>,
}

impl CircuitBreaker {
    /// Crea un circuito cerrado.
    pub fn new(settings: BreakerSettings) -> Self {
        Self {
            settings,
            state: Mutex::new(BreakerState::Closed { failures: 0 }),
        }
    }

    /// Permite la llamada o la corta si el circuito está abierto.
    pub fn check(&self) -> Result<(), IntegrationError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match *state {
            BreakerState::Open { until } if Instant::now() < until => {
                Err(IntegrationError::CircuitOpen)
            }
            BreakerState::Open { .. } => {
                *state = BreakerState::HalfOpen;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Registra una llamada correcta.
    pub fn success(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) =
            BreakerState::Closed { failures: 0 };
    }

    /// Registra un fallo del proveedor.
    pub fn failure(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let failures = match *state {
            BreakerState::Closed { failures } => failures + 1,
            BreakerState::HalfOpen => self.settings.failure_threshold,
            BreakerState::Open { .. } => return,
        };
        *state = if failures >= self.settings.failure_threshold {
            tracing::warn!("circuito abierto tras {failures} fallos consecutivos");
            BreakerState::Open {
                until: Instant::now() + self.settings.open_for,
            }
        } else {
            BreakerState::Closed { failures }
        };
    }
}

/// Cubo de tokens para limitar la tasa de peticiones.
#[derive(Debug)]
pub struct TokenBucket {
    capacity: f64,
    refill_per_sec: f64,
    state: Mutex<(f64, Instant)>,
}

impl TokenBucket {
    /// Crea un cubo lleno con `capacity` tokens que se repone a `refill_per_sec`.
    pub fn new(capacity: u32, refill_per_sec: f64) -> Self {
        let capacity = f64::from(capacity.max(1));
        Self {
            capacity,
            refill_per_sec,
            state: Mutex::new((capacity, Instant::now())),
        }
    }

    /// Consume un token si hay disponible; si no, devuelve la espera estimada.
    pub fn try_acquire(&self) -> Result<(), Duration> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (tokens, last) = *state;
        let now = Instant::now();
        let refilled = (tokens + now.duration_since(last).as_secs_f64() * self.refill_per_sec)
            .min(self.capacity);
        if refilled >= 1.0 {
            *state = (refilled - 1.0, now);
            Ok(())
        } else {
            *state = (refilled, now);
            let missing = (1.0 - refilled) / self.refill_per_sec.max(f64::EPSILON);
            Err(Duration::from_secs_f64(missing.min(3600.0)))
        }
    }
}

/// Cliente HTTP con timeouts, reintentos, límite de tasa y circuit breaker.
#[derive(Clone, Debug)]
pub struct HttpClient {
    inner: reqwest::Client,
    settings: Arc<HttpSettings>,
    breaker: Option<Arc<CircuitBreaker>>,
    limiter: Option<Arc<TokenBucket>>,
}

fn is_idempotent(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::PUT | Method::DELETE | Method::TRACE
    )
}

fn classify(error: &reqwest::Error) -> IntegrationError {
    if error.is_timeout() {
        IntegrationError::Timeout
    } else if error.is_connect() {
        IntegrationError::Unavailable("no se pudo conectar".to_owned())
    } else {
        IntegrationError::Unavailable("error de transporte".to_owned())
    }
}

fn retry_after(response: &Response) -> Option<Duration> {
    response
        .headers()
        .get(header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

impl HttpClient {
    /// Crea el cliente con los ajustes del proveedor.
    pub fn new(settings: HttpSettings) -> Result<Self, IntegrationError> {
        let inner = reqwest::Client::builder()
            .connect_timeout(settings.connect_timeout)
            .timeout(settings.request_timeout)
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(16)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("dasef-api/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| IntegrationError::Configuration(format!("cliente HTTP: {error}")))?;
        Ok(Self {
            inner,
            breaker: settings
                .breaker
                .clone()
                .map(|breaker| Arc::new(CircuitBreaker::new(breaker))),
            limiter: settings
                .rate_limit_per_second
                .map(|rate| Arc::new(TokenBucket::new(rate, f64::from(rate)))),
            settings: Arc::new(settings),
        })
    }

    /// Prepara una petición.
    pub fn request(&self, method: Method, url: url::Url) -> reqwest::RequestBuilder {
        self.inner.request(method, url)
    }

    fn backoff(&self, attempt: u32, suggested: Option<Duration>) -> Duration {
        let max = self.settings.retry_max_delay;
        if let Some(suggested) = suggested.filter(|delay| *delay <= max) {
            return suggested;
        }
        let exponential = self
            .settings
            .retry_base_delay
            .saturating_mul(2u32.saturating_pow(attempt.saturating_sub(1)))
            .min(max);
        // Jitter "igual": la mitad fija y la otra mitad aleatoria.
        let half = exponential / 2;
        half + half.mul_f64(fastrand::f64())
    }

    /// Envía la petición con reintentos para métodos idempotentes.
    ///
    /// Devuelve la respuesta aunque su estado sea de error; usa
    /// [`HttpClient::check_status`] para traducirlo.
    pub async fn send(&self, request: Request) -> Result<Response, IntegrationError> {
        let attempts = if is_idempotent(request.method()) {
            self.settings.max_retries + 1
        } else {
            1
        };
        let mut pending = Some(request);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let Some(original) = pending.take() else {
                return Err(IntegrationError::Configuration(
                    "petición no reutilizable".to_owned(),
                ));
            };
            let current = if attempt < attempts {
                match original.try_clone() {
                    Some(copy) => {
                        pending = Some(original);
                        copy
                    }
                    None => original,
                }
            } else {
                original
            };
            if let Some(breaker) = &self.breaker {
                breaker.check()?;
            }
            if let Some(limiter) = &self.limiter {
                limiter
                    .try_acquire()
                    .map_err(|wait| IntegrationError::RateLimited {
                        retry_after: Some(wait),
                    })?;
            }
            let can_retry = attempt < attempts && pending.is_some();
            match self.inner.execute(current).await {
                Ok(response) => {
                    let status = response.status();
                    let failed = status.is_server_error();
                    if failed {
                        self.record(false);
                    } else if status != StatusCode::TOO_MANY_REQUESTS {
                        self.record(true);
                    }
                    if (failed || status == StatusCode::TOO_MANY_REQUESTS) && can_retry {
                        let delay = self.backoff(attempt, retry_after(&response));
                        tracing::debug!(%status, attempt, ?delay, "reintentando petición idempotente");
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Ok(response);
                }
                Err(error) => {
                    self.record(false);
                    let mapped = classify(&error);
                    if can_retry {
                        let delay = self.backoff(attempt, None);
                        tracing::debug!(error = %mapped, attempt, ?delay, "reintentando petición idempotente");
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(mapped);
                }
            }
        }
    }

    fn record(&self, success: bool) {
        if let Some(breaker) = &self.breaker {
            if success {
                breaker.success();
            } else {
                breaker.failure();
            }
        }
    }

    /// Traduce un estado HTTP de error del proveedor a [`IntegrationError`].
    pub fn check_status(response: Response) -> Result<Response, IntegrationError> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => IntegrationError::Authentication,
            StatusCode::NOT_FOUND => IntegrationError::NotFound,
            StatusCode::TOO_MANY_REQUESTS => IntegrationError::RateLimited {
                retry_after: retry_after(&response),
            },
            status if status.is_server_error() => IntegrationError::UpstreamStatus(status.as_u16()),
            status => IntegrationError::InvalidResponse(format!("estado inesperado {status}")),
        })
    }

    /// Lee y deserializa un cuerpo JSON con un tamaño máximo.
    pub async fn read_json<T: DeserializeOwned>(
        mut response: Response,
        max_bytes: usize,
    ) -> Result<T, IntegrationError> {
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(IntegrationError::InvalidResponse(
                "cuerpo demasiado grande".to_owned(),
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| classify(&error))? {
            if body.len() + chunk.len() > max_bytes {
                return Err(IntegrationError::InvalidResponse(
                    "cuerpo demasiado grande".to_owned(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body)
            .map_err(|error| IntegrationError::InvalidResponse(format!("JSON no válido: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_opens_after_threshold_and_recovers() {
        let breaker = CircuitBreaker::new(BreakerSettings {
            failure_threshold: 2,
            open_for: Duration::from_millis(0),
        });
        breaker.failure();
        assert!(breaker.check().is_ok());
        breaker.failure();
        // Con `open_for` cero pasa a semiabierto en la siguiente comprobación.
        assert!(breaker.check().is_ok());
        breaker.success();
        assert!(breaker.check().is_ok());

        let long = CircuitBreaker::new(BreakerSettings {
            failure_threshold: 1,
            open_for: Duration::from_secs(60),
        });
        long.failure();
        assert!(matches!(long.check(), Err(IntegrationError::CircuitOpen)));
    }

    #[test]
    fn token_bucket_limits_bursts() {
        let bucket = TokenBucket::new(2, 0.001);
        assert!(bucket.try_acquire().is_ok());
        assert!(bucket.try_acquire().is_ok());
        assert!(bucket.try_acquire().is_err());
    }

    #[test]
    fn backoff_grows_and_respects_maximum() {
        let client = HttpClient::new(HttpSettings {
            retry_base_delay: Duration::from_millis(100),
            retry_max_delay: Duration::from_millis(300),
            ..HttpSettings::default()
        })
        .expect("cliente");
        for attempt in 1..6 {
            let delay = client.backoff(attempt, None);
            assert!(delay <= Duration::from_millis(300));
        }
        assert!(client.backoff(1, None) >= Duration::from_millis(50));
        assert_eq!(
            client.backoff(1, Some(Duration::from_millis(200))),
            Duration::from_millis(200)
        );
    }
}
