//! Configuración de las integraciones, leída de variables de entorno.
//!
//! ```text
//! INTEGRATIONS=demo,horizonte
//! INTEGRATION_DEMO_KIND=mock
//! INTEGRATION_HORIZONTE_KIND=rest
//! INTEGRATION_HORIZONTE_BASE_URL=https://api.aseguradora.example/v1/
//! INTEGRATION_HORIZONTE_AUTH=api_key          # none | api_key | bearer | oauth2
//! INTEGRATION_HORIZONTE_API_KEY=...           # secreto
//! ```
//!
//! Los secretos se guardan en [`SecretString`], que no los muestra en `Debug`.

use std::time::Duration;

use reqwest::header::HeaderName;
use secrecy::SecretString;
use url::Url;

use super::client::{BreakerSettings, HttpSettings};
use super::error::IntegrationError;
use super::provider::ProviderId;

/// Tipo de proveedor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    /// Proveedor simulado en memoria.
    Mock,
    /// Portal REST de aseguradora (adaptador de ejemplo).
    Rest,
}

/// Método de autenticación con el proveedor.
#[derive(Clone, Debug)]
pub enum AuthConfig {
    /// Sin autenticación.
    None,
    /// Clave de API en una cabecera.
    ApiKey {
        /// Cabecera.
        header: HeaderName,
        /// Clave.
        key: SecretString,
    },
    /// Token bearer fijo.
    Bearer {
        /// Token.
        token: SecretString,
    },
    /// OAuth2 client credentials.
    OAuth2 {
        /// URL del endpoint de tokens.
        token_url: Url,
        /// Identificador de cliente.
        client_id: String,
        /// Secreto de cliente.
        client_secret: SecretString,
        /// Ámbito opcional.
        scope: Option<String>,
    },
}

/// Configuración de un proveedor.
#[derive(Clone, Debug)]
pub struct ProviderConfig {
    /// Identificador.
    pub id: ProviderId,
    /// Tipo.
    pub kind: ProviderKind,
    /// URL base (obligatoria para `rest`), siempre terminada en `/`.
    pub base_url: Option<Url>,
    /// Autenticación.
    pub auth: AuthConfig,
    /// Ajustes del cliente HTTP.
    pub http: HttpSettings,
}

/// Configuración del conjunto de integraciones.
#[derive(Clone, Debug)]
pub struct IntegrationsConfig {
    /// Proveedores habilitados.
    pub providers: Vec<ProviderConfig>,
    /// Tiempo máximo de una petición a las rutas de integración.
    pub route_timeout: Duration,
    /// Peticiones por minuto y actor a las rutas de integración.
    pub rate_limit_per_minute: u32,
}

impl Default for IntegrationsConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            route_timeout: Duration::from_secs(10),
            rate_limit_per_minute: 60,
        }
    }
}

fn invalid(key: &str, reason: &str) -> IntegrationError {
    IntegrationError::Configuration(format!("{key}: {reason}"))
}

fn number<T: std::str::FromStr>(
    lookup: &dyn Fn(&str) -> Option<String>,
    key: &str,
    default: T,
) -> Result<T, IntegrationError> {
    match lookup(key) {
        None => Ok(default),
        Some(value) => value
            .trim()
            .parse()
            .map_err(|_| invalid(key, "debe ser un número entero no negativo")),
    }
}

fn secret(
    lookup: &dyn Fn(&str) -> Option<String>,
    key: &str,
) -> Result<SecretString, IntegrationError> {
    match lookup(key).filter(|value| !value.trim().is_empty()) {
        Some(value) => Ok(SecretString::from(value.trim().to_owned())),
        None => Err(invalid(key, "es obligatorio")),
    }
}

fn url(value: &str, key: &str) -> Result<Url, IntegrationError> {
    let mut url = Url::parse(value.trim()).map_err(|_| invalid(key, "no es una URL válida"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(key, "debe usar http o https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(key, "no debe incluir credenciales"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(key, "no debe incluir parámetros ni fragmento"));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

impl IntegrationsConfig {
    /// Lee la configuración con una función de búsqueda de variables.
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Result<Self, IntegrationError> {
        let defaults = Self::default();
        let route_timeout = Duration::from_secs(number(
            lookup,
            "INTEGRATIONS_TIMEOUT_SECS",
            defaults.route_timeout.as_secs(),
        )?);
        let rate_limit_per_minute = number(
            lookup,
            "INTEGRATIONS_RATE_LIMIT_PER_MINUTE",
            defaults.rate_limit_per_minute,
        )?;
        if route_timeout.is_zero() || rate_limit_per_minute == 0 {
            return Err(invalid(
                "INTEGRATIONS_TIMEOUT_SECS / INTEGRATIONS_RATE_LIMIT_PER_MINUTE",
                "deben ser mayores que cero",
            ));
        }
        let mut providers = Vec::new();
        let list = lookup("INTEGRATIONS").unwrap_or_default();
        for name in list
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let id = ProviderId::parse(name)?;
            if providers
                .iter()
                .any(|provider: &ProviderConfig| provider.id == id)
            {
                return Err(invalid("INTEGRATIONS", "hay proveedores repetidos"));
            }
            providers.push(provider(lookup, id)?);
        }
        Ok(Self {
            providers,
            route_timeout,
            rate_limit_per_minute,
        })
    }
}

fn provider(
    lookup: &dyn Fn(&str) -> Option<String>,
    id: ProviderId,
) -> Result<ProviderConfig, IntegrationError> {
    let prefix = format!(
        "INTEGRATION_{}_",
        id.as_str().to_uppercase().replace('-', "_")
    );
    let key = |name: &str| format!("{prefix}{name}");
    let kind = match lookup(&key("KIND")).as_deref().map(str::trim) {
        Some("mock") => ProviderKind::Mock,
        Some("rest") => ProviderKind::Rest,
        _ => return Err(invalid(&key("KIND"), "debe ser mock o rest")),
    };
    let base_url = match lookup(&key("BASE_URL")) {
        Some(value) => Some(url(&value, &key("BASE_URL"))?),
        None if kind == ProviderKind::Rest => {
            return Err(invalid(&key("BASE_URL"), "es obligatorio para rest"));
        }
        None => None,
    };
    let auth = match lookup(&key("AUTH"))
        .as_deref()
        .map(str::trim)
        .unwrap_or("none")
    {
        "none" => AuthConfig::None,
        "api_key" => {
            let header_name =
                lookup(&key("API_KEY_HEADER")).unwrap_or_else(|| "x-api-key".to_owned());
            AuthConfig::ApiKey {
                header: HeaderName::from_bytes(header_name.trim().as_bytes()).map_err(|_| {
                    invalid(&key("API_KEY_HEADER"), "no es un nombre de cabecera válido")
                })?,
                key: secret(lookup, &key("API_KEY"))?,
            }
        }
        "bearer" => AuthConfig::Bearer {
            token: secret(lookup, &key("BEARER_TOKEN"))?,
        },
        "oauth2" => AuthConfig::OAuth2 {
            token_url: url(
                &lookup(&key("OAUTH_TOKEN_URL"))
                    .ok_or_else(|| invalid(&key("OAUTH_TOKEN_URL"), "es obligatorio"))?,
                &key("OAUTH_TOKEN_URL"),
            )
            .map(|mut url| {
                // La URL de tokens es un endpoint concreto, no una base.
                let path = url.path().trim_end_matches('/').to_owned();
                url.set_path(&path);
                url
            })?,
            client_id: lookup(&key("OAUTH_CLIENT_ID"))
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| invalid(&key("OAUTH_CLIENT_ID"), "es obligatorio"))?,
            client_secret: secret(lookup, &key("OAUTH_CLIENT_SECRET"))?,
            scope: lookup(&key("OAUTH_SCOPE")).filter(|value| !value.trim().is_empty()),
        },
        _ => {
            return Err(invalid(
                &key("AUTH"),
                "debe ser none, api_key, bearer u oauth2",
            ));
        }
    };
    let defaults = HttpSettings::default();
    let millis = |name: &str, default: Duration| -> Result<Duration, IntegrationError> {
        let value: u64 = number(
            lookup,
            &key(name),
            u64::try_from(default.as_millis()).unwrap_or(u64::MAX),
        )?;
        Ok(Duration::from_millis(value))
    };
    let failures: u32 = number(lookup, &key("CIRCUIT_FAILURES"), 5)?;
    let http = HttpSettings {
        connect_timeout: millis("CONNECT_TIMEOUT_MS", defaults.connect_timeout)?,
        request_timeout: millis("REQUEST_TIMEOUT_MS", defaults.request_timeout)?,
        max_retries: number(lookup, &key("MAX_RETRIES"), defaults.max_retries)?,
        retry_base_delay: millis("RETRY_BASE_MS", defaults.retry_base_delay)?,
        retry_max_delay: millis("RETRY_MAX_MS", defaults.retry_max_delay)?,
        rate_limit_per_second: match lookup(&key("RATE_LIMIT_PER_SEC")) {
            None => None,
            Some(_) => {
                Some(number(lookup, &key("RATE_LIMIT_PER_SEC"), 0u32)?).filter(|rate| *rate > 0)
            }
        },
        breaker: (failures > 0).then_some(BreakerSettings {
            failure_threshold: failures,
            open_for: Duration::from_secs(number(lookup, &key("CIRCUIT_OPEN_SECS"), 30)?),
        }),
    };
    if http.connect_timeout.is_zero() || http.request_timeout.is_zero() {
        return Err(invalid(&prefix, "los timeouts deben ser mayores que cero"));
    }
    if http.max_retries > 10 {
        return Err(invalid(&key("MAX_RETRIES"), "como máximo 10 reintentos"));
    }
    Ok(ProviderConfig {
        id,
        kind,
        base_url,
        auth,
        http,
    })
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

    #[test]
    fn reads_providers_with_auth_and_defaults() {
        let config = IntegrationsConfig::from_lookup(&lookup(&[
            ("INTEGRATIONS", "demo, horizonte"),
            ("INTEGRATION_DEMO_KIND", "mock"),
            ("INTEGRATION_HORIZONTE_KIND", "rest"),
            (
                "INTEGRATION_HORIZONTE_BASE_URL",
                "https://api.example.com/v1",
            ),
            ("INTEGRATION_HORIZONTE_AUTH", "api_key"),
            ("INTEGRATION_HORIZONTE_API_KEY", "clave-de-ejemplo"),
            ("INTEGRATION_HORIZONTE_MAX_RETRIES", "3"),
        ]))
        .expect("configuración válida");
        assert_eq!(config.providers.len(), 2);
        let rest = &config.providers[1];
        assert_eq!(
            rest.base_url.as_ref().map(Url::as_str),
            Some("https://api.example.com/v1/")
        );
        assert_eq!(rest.http.max_retries, 3);
        assert!(matches!(rest.auth, AuthConfig::ApiKey { .. }));
        assert!(
            !format!("{rest:?}").contains("clave-de-ejemplo"),
            "el secreto no aparece en Debug"
        );
    }

    #[test]
    fn rejects_incomplete_or_unsafe_configuration() {
        let missing_key = IntegrationsConfig::from_lookup(&lookup(&[
            ("INTEGRATIONS", "horizonte"),
            ("INTEGRATION_HORIZONTE_KIND", "rest"),
            ("INTEGRATION_HORIZONTE_BASE_URL", "https://api.example.com"),
            ("INTEGRATION_HORIZONTE_AUTH", "bearer"),
        ]));
        assert!(missing_key.is_err());
        let credentials_in_url = IntegrationsConfig::from_lookup(&lookup(&[
            ("INTEGRATIONS", "horizonte"),
            ("INTEGRATION_HORIZONTE_KIND", "rest"),
            (
                "INTEGRATION_HORIZONTE_BASE_URL",
                "https://user:pass@api.example.com",
            ),
        ]));
        assert!(credentials_in_url.is_err());
        let bad_id = IntegrationsConfig::from_lookup(&lookup(&[("INTEGRATIONS", "Horizonte")]));
        assert!(bad_id.is_err());
    }
}
