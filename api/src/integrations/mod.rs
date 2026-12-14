//! Capa de integración con APIs externas.
//!
//! Añadir un proveedor nuevo es implementar [`ExternalProvider`] (y la
//! capacidad que ofrezca, como [`InsurerClaims`]), instanciarlo en
//! [`registry`] según su `KIND` y configurarlo por entorno. El router y el
//! núcleo no cambian. Los pasos completos están en `docs/integrations.md`.

pub mod client;
pub mod config;
mod error;
pub mod layers;
pub mod provider;
pub mod providers;
pub mod registry;
pub mod routes;

pub use error::IntegrationError;
pub use provider::{
    CallContext, ClaimPriority, ClaimReference, ExternalClaim, ExternalProvider, InsurerClaims,
    ProviderId,
};
pub use registry::ProviderRegistry;
