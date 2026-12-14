//! Aseguradora simulada en memoria, para la demo y los tests.

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::integrations::error::IntegrationError;
use crate::integrations::provider::{
    CallContext, ClaimPriority, ClaimReference, ExternalClaim, ExternalProvider, InsurerClaims,
    ProviderId,
};

/// Proveedor simulado con dos siniestros ficticios.
#[derive(Debug)]
pub struct MockInsurer {
    id: ProviderId,
    claims: Vec<ExternalClaim>,
}

impl MockInsurer {
    /// Crea el proveedor con sus siniestros de ejemplo.
    pub fn new(id: ProviderId) -> Self {
        let reported = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|date| date.with_timezone(&Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        };
        let claim = |reference: &str,
                     customer: &str,
                     address: &str,
                     area: &str,
                     title: &str,
                     description: &str,
                     priority: ClaimPriority,
                     at: &str| ExternalClaim {
            provider: id.clone(),
            reference: reference.to_owned(),
            insurer: "Aseguradora de demostración".to_owned(),
            customer: customer.to_owned(),
            phone: "600 000 000".to_owned(),
            address: address.to_owned(),
            area: area.to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            priority,
            reported_at: reported(at),
        };
        let claims = vec![
            claim(
                "DEMO-2026-1001",
                "Cliente de ejemplo",
                "C/ de Ejemplo, 1",
                "Benimaclet · Valencia",
                "Humedad en techo de baño",
                "Datos ficticios: mancha de humedad bajo el baño del vecino superior.",
                ClaimPriority::Normal,
                "2026-12-14T08:30:00Z",
            ),
            claim(
                "DEMO-2026-1002",
                "Cliente de ejemplo",
                "C/ de Ejemplo, 2",
                "Algirós · Valencia",
                "Fuga en calentador",
                "Datos ficticios: fuga activa en el calentador de la cocina.",
                ClaimPriority::Urgent,
                "2026-12-14T09:10:00Z",
            ),
        ];
        Self { id, claims }
    }
}

#[async_trait]
impl ExternalProvider for MockInsurer {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        "mock"
    }

    async fn health_check(&self, _ctx: &CallContext) -> Result<(), IntegrationError> {
        Ok(())
    }

    fn insurer(&self) -> Option<&dyn InsurerClaims> {
        Some(self)
    }
}

#[async_trait]
impl InsurerClaims for MockInsurer {
    async fn claim(
        &self,
        _ctx: &CallContext,
        reference: &ClaimReference,
    ) -> Result<ExternalClaim, IntegrationError> {
        self.claims
            .iter()
            .find(|claim| claim.reference == reference.as_str())
            .cloned()
            .ok_or(IntegrationError::NotFound)
    }
}
