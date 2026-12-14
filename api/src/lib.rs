//! API de DASEF Experience.
//!
//! Backend de la demo: gestiona avisos de asistencia con su máquina de
//! estados, el chatbot de negociación con el cliente, las alertas de plazos y
//! guardias, y una capa de integración con APIs externas (aseguradoras).
//!
//! Capas, de fuera hacia dentro: [`http`] (router, DTOs, validación) →
//! [`service`] (casos de uso, visibilidad) → [`domain`] (reglas puras) →
//! [`store`] (PostgreSQL o memoria). [`integrations`] es independiente del
//! dominio y se expone por sus propias rutas.
#![forbid(unsafe_code)]

pub mod auth;
pub mod clock;
pub mod config;
pub mod domain;
pub mod error;
pub mod http;
pub mod integrations;
pub mod scheduler;
pub mod service;
pub mod state;
pub mod store;
pub mod telemetry;
