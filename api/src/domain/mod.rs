//! Dominio de avisos: catálogo, planificación, reglas de campo, chatbot,
//! máquina de estados y alertas.
//!
//! No depende de HTTP ni de la base de datos: todas las funciones son puras y
//! reciben el instante actual como parámetro para poder probarlas sin reloj.

pub mod alerts;
pub mod catalog;
pub mod chat;
pub mod field;
pub mod machine;
pub mod model;
pub mod planning;
