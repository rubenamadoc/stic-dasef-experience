//! Configuración de la aplicación, leída y validada al arrancar.
//!
//! Todas las opciones vienen de variables de entorno (ver `.env.example`). Un
//! valor inválido impide arrancar con un mensaje que nombra la variable, sin
//! mostrar nunca su contenido si es un secreto.

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::HeaderValue;
use chrono_tz::Tz;
use secrecy::{ExposeSecret, SecretString};

use crate::auth::Actor;
use crate::integrations::config::IntegrationsConfig;

/// Formato de las trazas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFormat {
    /// Legible para desarrollo.
    Pretty,
    /// JSON para agregadores de logs.
    Json,
}

/// Error de configuración.
#[derive(Debug, thiserror::Error)]
#[error("configuración inválida en {key}: {reason}")]
pub struct ConfigError {
    key: String,
    reason: String,
}

impl ConfigError {
    fn new(key: &str, reason: impl Into<String>) -> Self {
        Self {
            key: key.to_owned(),
            reason: reason.into(),
        }
    }
}

/// Configuración de la API.
#[derive(Debug)]
pub struct Config {
    /// Dirección de escucha.
    pub bind: SocketAddr,
    /// URL de PostgreSQL (incluye credenciales).
    pub database_url: SecretString,
    /// Conexiones máximas del pool.
    pub database_max_connections: u32,
    /// Zona horaria de la operativa (resúmenes de guardia).
    pub timezone: Tz,
    /// Tokens por actor.
    pub tokens: Vec<(Actor, SecretString)>,
    /// Orígenes permitidos por CORS.
    pub cors_origins: Vec<HeaderValue>,
    /// Timeout global de las peticiones.
    pub request_timeout: Duration,
    /// Tamaño máximo del cuerpo de una petición.
    pub body_limit_bytes: usize,
    /// Intervalo del planificador de plazos y guardias.
    pub scheduler_interval: Duration,
    /// Activa los datos de demostración y su reinicio.
    pub demo_mode: bool,
    /// Formato de las trazas.
    pub log_format: LogFormat,
    /// Integraciones externas.
    pub integrations: IntegrationsConfig,
}

/// Longitud mínima de un token de API.
const MIN_TOKEN_LENGTH: usize = 24;

fn parse<T: std::str::FromStr>(
    lookup: &dyn Fn(&str) -> Option<String>,
    key: &str,
    default: T,
) -> Result<T, ConfigError> {
    match lookup(key) {
        None => Ok(default),
        Some(value) => value
            .trim()
            .parse()
            .map_err(|_| ConfigError::new(key, "valor con formato no válido")),
    }
}

fn tokens(raw: &str) -> Result<Vec<(Actor, SecretString)>, ConfigError> {
    const KEY: &str = "API_TOKENS";
    let mut tokens: Vec<(Actor, SecretString)> = Vec::new();
    for entry in raw
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let (name, token) = entry
            .split_once(':')
            .ok_or_else(|| ConfigError::new(KEY, "cada entrada debe tener la forma actor:token"))?;
        let actor = Actor::parse(name.trim()).ok_or_else(|| {
            ConfigError::new(
                KEY,
                format!(
                    "actor desconocido «{}» (oficina, direccion, canal o un trabajador)",
                    name.trim()
                ),
            )
        })?;
        let token = token.trim();
        if token.len() < MIN_TOKEN_LENGTH || !token.chars().all(|ch| ch.is_ascii_graphic()) {
            return Err(ConfigError::new(
                KEY,
                format!(
                    "el token de {actor} debe tener al menos {MIN_TOKEN_LENGTH} caracteres ASCII sin espacios"
                ),
            ));
        }
        if tokens
            .iter()
            .any(|(_, existing)| existing.expose_secret() == token)
        {
            return Err(ConfigError::new(KEY, "hay tokens repetidos"));
        }
        tokens.push((actor, SecretString::from(token.to_owned())));
    }
    if tokens.is_empty() {
        return Err(ConfigError::new(
            KEY,
            "es obligatorio configurar al menos un token",
        ));
    }
    Ok(tokens)
}

impl Config {
    /// Lee la configuración de las variables de entorno del proceso.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(&|key| std::env::var(key).ok())
    }

    /// Lee la configuración con una función de búsqueda (útil en tests).
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let host = lookup("APP_HOST").unwrap_or_else(|| "127.0.0.1".to_owned());
        let port: u16 = parse(lookup, "APP_PORT", 8080)?;
        let bind = format!("{}:{port}", host.trim())
            .parse()
            .map_err(|_| ConfigError::new("APP_HOST", "no es una dirección IP válida"))?;
        let database_url = lookup("DATABASE_URL")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ConfigError::new("DATABASE_URL", "es obligatorio"))?;
        if !database_url.starts_with("postgres://") && !database_url.starts_with("postgresql://") {
            return Err(ConfigError::new(
                "DATABASE_URL",
                "debe ser una URL postgres://",
            ));
        }
        let timezone = lookup("APP_TIMEZONE")
            .unwrap_or_else(|| "Europe/Madrid".to_owned())
            .trim()
            .parse::<Tz>()
            .map_err(|_| ConfigError::new("APP_TIMEZONE", "zona horaria IANA desconocida"))?;
        let cors_origins = lookup("CORS_ALLOWED_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|origin| !origin.is_empty())
            .map(|origin| {
                url::Url::parse(origin)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https") && url.path() == "/")
                    .and_then(|_| HeaderValue::from_str(origin.trim_end_matches('/')).ok())
                    .ok_or_else(|| {
                        ConfigError::new(
                            "CORS_ALLOWED_ORIGINS",
                            format!("origen no válido: {origin}"),
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let request_timeout = Duration::from_secs(parse(lookup, "REQUEST_TIMEOUT_SECS", 15)?);
        let scheduler_interval = Duration::from_secs(parse(lookup, "SCHEDULER_INTERVAL_SECS", 5)?);
        if request_timeout.is_zero() || scheduler_interval.is_zero() {
            return Err(ConfigError::new(
                "REQUEST_TIMEOUT_SECS / SCHEDULER_INTERVAL_SECS",
                "deben ser mayores que cero",
            ));
        }
        let log_format = match lookup("LOG_FORMAT").as_deref().map(str::trim) {
            None | Some("pretty") => LogFormat::Pretty,
            Some("json") => LogFormat::Json,
            Some(_) => return Err(ConfigError::new("LOG_FORMAT", "debe ser pretty o json")),
        };
        Ok(Self {
            bind,
            database_url: SecretString::from(database_url),
            database_max_connections: parse(lookup, "DATABASE_MAX_CONNECTIONS", 10)?,
            timezone,
            tokens: tokens(&lookup("API_TOKENS").unwrap_or_default())?,
            cors_origins,
            request_timeout,
            body_limit_bytes: parse(lookup, "BODY_LIMIT_BYTES", 1024 * 1024)?,
            scheduler_interval,
            demo_mode: parse(lookup, "DEMO_MODE", false)?,
            log_format,
            integrations: IntegrationsConfig::from_lookup(lookup)
                .map_err(|error| ConfigError::new("INTEGRATIONS", error.to_string()))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    const TOKENS: &str =
        "oficina:token-oficina-de-ejemplo-0001,marcos:token-marcos-de-ejemplo-00001";

    #[test]
    fn reads_defaults_and_tokens() {
        let config = Config::from_lookup(&lookup(&[
            ("DATABASE_URL", "postgres://dasef:secreto@localhost/dasef"),
            ("API_TOKENS", TOKENS),
        ]))
        .expect("configuración válida");
        assert_eq!(config.bind.port(), 8080);
        assert_eq!(config.timezone, chrono_tz::Europe::Madrid);
        assert_eq!(config.tokens.len(), 2);
        assert!(!config.demo_mode);
        let debug = format!("{config:?}");
        assert!(!debug.contains("secreto") && !debug.contains("token-oficina"));
    }

    #[test]
    fn rejects_weak_tokens_and_missing_database() {
        assert!(
            Config::from_lookup(&lookup(&[
                ("DATABASE_URL", "postgres://localhost/dasef"),
                ("API_TOKENS", "oficina:corto"),
            ]))
            .is_err()
        );
        assert!(Config::from_lookup(&lookup(&[("API_TOKENS", TOKENS)])).is_err());
        assert!(
            Config::from_lookup(&lookup(&[
                ("DATABASE_URL", "postgres://localhost/dasef"),
                ("API_TOKENS", "jefe:token-oficina-de-ejemplo-0001"),
            ]))
            .is_err()
        );
    }
}
