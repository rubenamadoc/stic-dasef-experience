//! Implementaciones de proveedores externos.

mod mock;
mod rest;

pub use mock::MockInsurer;
pub use rest::RestInsurer;
