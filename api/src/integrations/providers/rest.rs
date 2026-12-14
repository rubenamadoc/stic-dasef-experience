//! Adaptador REST de ejemplo para el portal de siniestros de una aseguradora.
//!
//! Contrato esperado del proveedor (es un ejemplo: cada aseguradora real
//! tendrá su propio adaptador con su contrato):
//!
//! - `GET {base_url}health` → 2xx si está operativo.
//! - `GET {base_url}claims/{referencia}` → JSON:
//!
//! ```json
//! {
//!   "reference": "HZ-2026-1001",
//!   "insurer": "Seguros Horizonte",
//!   "policyholder": { "name": "Laura Martín", "phone": "600 000 482" },
//!   "address": "C/ Río Júcar, 24",
//!   "area": "Valencia",
//!   "title": "Filtración de agua",
//!   "description": "Humedad bajo el fregadero",
//!   "priority": "normal",
//!   "reportedAt": "2026-12-14T08:30:00Z"
//! }
//! ```
//!
//! La respuesta se trata como dato no confiable: se deserializa a un tipo
//! estricto, se validan longitudes y formatos y se copia a [`ExternalClaim`].

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use regex::Regex;
use reqwest::Method;
use reqwest::header::{ACCEPT, HeaderValue};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use tokio::sync::Mutex;
use url::Url;

use crate::integrations::client::HttpClient;
use crate::integrations::config::AuthConfig;
use crate::integrations::error::IntegrationError;
use crate::integrations::provider::{
    CallContext, ClaimPriority, ClaimReference, ExternalClaim, ExternalProvider, InsurerClaims,
    ProviderId,
};

/// Tamaño máximo aceptado para una respuesta del proveedor.
const MAX_BODY_BYTES: usize = 64 * 1024;
/// Margen para renovar el token OAuth2 antes de que caduque.
const TOKEN_MARGIN: Duration = Duration::from_secs(30);

static PHONE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\+?[0-9 ]{6,20}$").ok());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpstreamHolder {
    name: String,
    phone: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpstreamClaim {
    reference: String,
    insurer: String,
    policyholder: UpstreamHolder,
    address: String,
    area: String,
    title: String,
    description: String,
    priority: ClaimPriority,
    reported_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    token_type: Option<String>,
}

#[derive(Debug)]
struct CachedToken {
    value: SecretString,
    expires_at: Instant,
}

fn text(field: &str, value: String, max: usize) -> Result<String, IntegrationError> {
    let value = value.trim().to_owned();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(IntegrationError::InvalidResponse(format!(
            "campo {field} vacío, demasiado largo o con caracteres de control"
        )));
    }
    Ok(value)
}

/// Portal REST de aseguradora.
#[derive(Debug)]
pub struct RestInsurer {
    id: ProviderId,
    base_url: Url,
    auth: AuthConfig,
    http: HttpClient,
    token: Mutex<Option<CachedToken>>,
}

impl RestInsurer {
    /// Crea el adaptador.
    pub fn new(id: ProviderId, base_url: Url, auth: AuthConfig, http: HttpClient) -> Self {
        Self {
            id,
            base_url,
            auth,
            http,
            token: Mutex::new(None),
        }
    }

    fn url(&self, path: &str) -> Result<Url, IntegrationError> {
        self.base_url
            .join(path)
            .map_err(|_| IntegrationError::Configuration("ruta del proveedor inválida".to_owned()))
    }

    async fn oauth_token(
        &self,
        ctx: &CallContext,
        token_url: &Url,
        client_id: &str,
        client_secret: &SecretString,
        scope: Option<&str>,
    ) -> Result<SecretString, IntegrationError> {
        let mut cached = self.token.lock().await;
        if let Some(token) = cached
            .as_ref()
            .filter(|token| token.expires_at > Instant::now() + TOKEN_MARGIN)
        {
            return Ok(token.value.clone());
        }
        let mut form = vec![
            ("grant_type", "client_credentials"),
            ("client_id", client_id),
            ("client_secret", client_secret.expose_secret()),
        ];
        if let Some(scope) = scope {
            form.push(("scope", scope));
        }
        let mut builder = self
            .http
            .request(Method::POST, token_url.clone())
            .header(ACCEPT, "application/json")
            .form(&form);
        if let Some(request_id) = &ctx.request_id {
            builder = builder.header("x-request-id", request_id);
        }
        let request = builder.build().map_err(|error| {
            IntegrationError::Configuration(format!("petición de token: {error}"))
        })?;
        let response = self.http.send(request).await?;
        let response = HttpClient::check_status(response).map_err(|error| match error {
            IntegrationError::NotFound | IntegrationError::InvalidResponse(_) => {
                IntegrationError::Authentication
            }
            other => other,
        })?;
        let token: TokenResponse = HttpClient::read_json(response, MAX_BODY_BYTES).await?;
        if token.access_token.trim().is_empty()
            || token
                .token_type
                .as_deref()
                .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
        {
            return Err(IntegrationError::InvalidResponse(
                "token OAuth2 no válido".to_owned(),
            ));
        }
        let lifetime = Duration::from_secs(token.expires_in.unwrap_or(300).clamp(1, 86_400));
        let value = SecretString::from(token.access_token);
        *cached = Some(CachedToken {
            value: value.clone(),
            expires_at: Instant::now() + lifetime,
        });
        Ok(value)
    }

    async fn get(
        &self,
        ctx: &CallContext,
        url: Url,
    ) -> Result<reqwest::Response, IntegrationError> {
        let mut builder = self
            .http
            .request(Method::GET, url)
            .header(ACCEPT, "application/json");
        if let Some(request_id) = &ctx.request_id {
            builder = builder.header("x-request-id", request_id);
        }
        builder = match &self.auth {
            AuthConfig::None => builder,
            AuthConfig::ApiKey { header, key } => {
                let mut value = HeaderValue::from_str(key.expose_secret()).map_err(|_| {
                    IntegrationError::Configuration("clave de API no válida".to_owned())
                })?;
                value.set_sensitive(true);
                builder.header(header.clone(), value)
            }
            AuthConfig::Bearer { token } => builder.bearer_auth(token.expose_secret()),
            AuthConfig::OAuth2 {
                token_url,
                client_id,
                client_secret,
                scope,
            } => {
                let token = self
                    .oauth_token(ctx, token_url, client_id, client_secret, scope.as_deref())
                    .await?;
                builder.bearer_auth(token.expose_secret())
            }
        };
        let request = builder
            .build()
            .map_err(|error| IntegrationError::Configuration(format!("petición: {error}")))?;
        let response = self.http.send(request).await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            // El token puede haber caducado antes de lo anunciado: se descarta.
            *self.token.lock().await = None;
        }
        HttpClient::check_status(response)
    }
}

#[async_trait]
impl ExternalProvider for RestInsurer {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        "rest"
    }

    async fn health_check(&self, ctx: &CallContext) -> Result<(), IntegrationError> {
        self.get(ctx, self.url("health")?).await.map(|_| ())
    }

    fn insurer(&self) -> Option<&dyn InsurerClaims> {
        Some(self)
    }
}

#[async_trait]
impl InsurerClaims for RestInsurer {
    async fn claim(
        &self,
        ctx: &CallContext,
        reference: &ClaimReference,
    ) -> Result<ExternalClaim, IntegrationError> {
        let url = self.url(&format!("claims/{}", reference.as_str()))?;
        let response = self.get(ctx, url).await?;
        let upstream: UpstreamClaim = HttpClient::read_json(response, MAX_BODY_BYTES).await?;
        if upstream.reference != reference.as_str() {
            return Err(IntegrationError::InvalidResponse(
                "la referencia devuelta no coincide con la solicitada".to_owned(),
            ));
        }
        let phone = text("policyholder.phone", upstream.policyholder.phone, 20)?;
        if !PHONE.as_ref().is_some_and(|regex| regex.is_match(&phone)) {
            return Err(IntegrationError::InvalidResponse(
                "teléfono con formato no válido".to_owned(),
            ));
        }
        Ok(ExternalClaim {
            provider: self.id.clone(),
            reference: upstream.reference,
            insurer: text("insurer", upstream.insurer, 120)?,
            customer: text("policyholder.name", upstream.policyholder.name, 120)?,
            phone,
            address: text("address", upstream.address, 200)?,
            area: text("area", upstream.area, 120)?,
            title: text("title", upstream.title, 160)?,
            description: text("description", upstream.description, 2000)?,
            priority: upstream.priority,
            reported_at: upstream.reported_at,
        })
    }
}
