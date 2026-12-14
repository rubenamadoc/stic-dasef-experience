//! Registro de proveedores externos, construido al arrancar.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::client::HttpClient;
use super::config::{IntegrationsConfig, ProviderConfig, ProviderKind};
use super::error::IntegrationError;
use super::provider::ExternalProvider;
use super::providers::{MockInsurer, RestInsurer};

/// Proveedores registrados, indexados por identificador.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Arc<BTreeMap<String, Arc<dyn ExternalProvider>>>,
}

impl std::fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.providers.keys()).finish()
    }
}

/// Construye un registro añadiendo proveedores uno a uno.
#[derive(Default)]
pub struct RegistryBuilder {
    providers: BTreeMap<String, Arc<dyn ExternalProvider>>,
}

impl RegistryBuilder {
    /// Añade un proveedor. Falla si el identificador ya existe.
    pub fn register(
        mut self,
        provider: Arc<dyn ExternalProvider>,
    ) -> Result<Self, IntegrationError> {
        let id = provider.id().as_str().to_owned();
        if self.providers.contains_key(&id) {
            return Err(IntegrationError::Configuration(format!(
                "proveedor duplicado: {id}"
            )));
        }
        self.providers.insert(id, provider);
        Ok(self)
    }

    /// Termina el registro.
    pub fn build(self) -> ProviderRegistry {
        ProviderRegistry {
            providers: Arc::new(self.providers),
        }
    }
}

fn instantiate(config: &ProviderConfig) -> Result<Arc<dyn ExternalProvider>, IntegrationError> {
    match config.kind {
        ProviderKind::Mock => Ok(Arc::new(MockInsurer::new(config.id.clone()))),
        ProviderKind::Rest => {
            let base_url = config.base_url.clone().ok_or_else(|| {
                IntegrationError::Configuration(format!("{}: falta la URL base", config.id))
            })?;
            Ok(Arc::new(RestInsurer::new(
                config.id.clone(),
                base_url,
                config.auth.clone(),
                HttpClient::new(config.http.clone())?,
            )))
        }
    }
}

impl ProviderRegistry {
    /// Empieza un registro vacío.
    pub fn builder() -> RegistryBuilder {
        RegistryBuilder::default()
    }

    /// Crea los proveedores de la configuración.
    pub fn from_config(config: &IntegrationsConfig) -> Result<Self, IntegrationError> {
        config
            .providers
            .iter()
            .try_fold(Self::builder(), |builder, provider| {
                builder.register(instantiate(provider)?)
            })
            .map(RegistryBuilder::build)
    }

    /// Busca un proveedor.
    pub fn get(&self, id: &str) -> Option<Arc<dyn ExternalProvider>> {
        self.providers.get(id).cloned()
    }

    /// Proveedores registrados, ordenados por identificador.
    pub fn all(&self) -> impl Iterator<Item = &Arc<dyn ExternalProvider>> {
        self.providers.values()
    }
}
