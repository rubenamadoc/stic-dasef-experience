//! Contrato de los proveedores externos.
//!
//! Cada API externa es una implementación de [`ExternalProvider`]. Las
//! operaciones se agrupan por capacidad (por ahora, [`InsurerClaims`] para los
//! portales de siniestros de las aseguradoras): un proveedor declara las que
//! ofrece devolviendo `Some` en el método correspondiente.

use std::fmt;
use std::sync::LazyLock;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Serialize;

use super::error::IntegrationError;

static PROVIDER_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,31}$").ok());
static CLAIM_REFERENCE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$").ok());

fn matches(pattern: &LazyLock<Option<Regex>>, value: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(value))
}

/// Identificador de proveedor: minúsculas, dígitos y guiones (máx. 32).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ProviderId(String);

impl ProviderId {
    /// Valida el identificador.
    pub fn parse(value: &str) -> Result<Self, IntegrationError> {
        if matches(&PROVIDER_ID, value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(IntegrationError::Configuration(format!(
                "identificador de proveedor inválido: {value}"
            )))
        }
    }

    /// Texto del identificador.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Referencia de un siniestro en el portal de la aseguradora.
///
/// Se valida antes de usarla en una URL para evitar inyecciones de ruta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ClaimReference(String);

impl ClaimReference {
    /// Valida la referencia: letras, dígitos y guiones (máx. 64).
    pub fn parse(value: &str) -> Option<Self> {
        matches(&CLAIM_REFERENCE, value).then(|| Self(value.to_owned()))
    }

    /// Texto de la referencia.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Contexto de una llamada saliente.
#[derive(Clone, Debug, Default)]
pub struct CallContext {
    /// ID de correlación de la petición entrante, que se propaga al proveedor.
    pub request_id: Option<String>,
}

/// Prioridad de un siniestro externo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaimPriority {
    /// Ordinario.
    Normal,
    /// Urgente.
    Urgent,
}

/// Siniestro de una aseguradora, ya validado y en nuestro formato.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalClaim {
    /// Proveedor que lo ha devuelto.
    pub provider: ProviderId,
    /// Referencia en el portal.
    pub reference: String,
    /// Nombre de la aseguradora.
    pub insurer: String,
    /// Asegurado.
    pub customer: String,
    /// Teléfono del asegurado.
    pub phone: String,
    /// Dirección del riesgo.
    pub address: String,
    /// Localidad o zona.
    pub area: String,
    /// Título breve.
    pub title: String,
    /// Descripción.
    pub description: String,
    /// Prioridad.
    pub priority: ClaimPriority,
    /// Fecha de declaración.
    pub reported_at: DateTime<Utc>,
}

/// Proveedor externo registrado en la API.
#[async_trait]
pub trait ExternalProvider: Send + Sync {
    /// Identificador único.
    fn id(&self) -> &ProviderId;

    /// Tipo de proveedor (por ejemplo, `mock` o `rest`).
    fn kind(&self) -> &'static str;

    /// Comprueba que el proveedor responde.
    async fn health_check(&self, ctx: &CallContext) -> Result<(), IntegrationError>;

    /// Capacidad de consulta de siniestros, si la ofrece.
    fn insurer(&self) -> Option<&dyn InsurerClaims> {
        None
    }

    /// Capacidades que ofrece, para listarlas.
    fn capabilities(&self) -> Vec<&'static str> {
        let mut capabilities = Vec::new();
        if self.insurer().is_some() {
            capabilities.push("siniestros");
        }
        capabilities
    }
}

/// Consulta de siniestros en el portal de una aseguradora.
#[async_trait]
pub trait InsurerClaims: Send + Sync {
    /// Obtiene un siniestro por referencia.
    async fn claim(
        &self,
        ctx: &CallContext,
        reference: &ClaimReference,
    ) -> Result<ExternalClaim, IntegrationError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_identifiers_and_references() {
        assert!(ProviderId::parse("horizonte").is_ok());
        assert!(ProviderId::parse("Horizonte").is_err());
        assert!(ProviderId::parse("../etc").is_err());
        assert!(ClaimReference::parse("HZ-2026-1001").is_some());
        assert!(ClaimReference::parse("../../admin").is_none());
        assert!(ClaimReference::parse("a?b=c").is_none());
        assert!(ClaimReference::parse("").is_none());
    }
}
