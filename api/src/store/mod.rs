//! Persistencia del espacio de trabajo.
//!
//! Todas las escrituras pasan por [`Store::update`], que serializa los cambios
//! (igual que los Web Locks del frontal): carga el espacio de trabajo, deja que
//! el dominio calcule un [`Changeset`] y lo guarda de forma atómica. Hay dos
//! implementaciones: PostgreSQL para el servicio y memoria para los tests.

mod memory;
mod postgres;

pub use memory::MemoryStore;
pub use postgres::PgStore;

use crate::domain::machine::CaseChange;
use crate::domain::model::{
    GuardSettings, HistoryEntry, Message, NoticeId, SimClock, WorkReport, WorkerId, Workspace,
};

/// Error de persistencia. Nunca se muestra al cliente.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Error de la base de datos.
    #[error("error de base de datos: {0}")]
    Database(#[from] sqlx::Error),
    /// Error al aplicar las migraciones.
    #[error("error de migración: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    /// Estado guardado ilegible.
    #[error("estado guardado ilegible: {0}")]
    Serialization(#[from] serde_json::Error),
    /// El espacio de trabajo aún no se ha inicializado.
    #[error("el espacio de trabajo no está inicializado")]
    NotInitialized,
}

/// Cambios que el dominio pide guardar de forma atómica.
#[derive(Debug, Default)]
pub struct Changeset {
    /// Borra todos los avisos antes de aplicar el resto (reinicio de la demo).
    pub reset: bool,
    /// Nueva configuración de guardia y reloj.
    pub settings: Option<(GuardSettings, SimClock)>,
    /// Avisos nuevos.
    pub inserted: Vec<CaseChange>,
    /// Avisos modificados.
    pub updated: Vec<CaseChange>,
}

impl Changeset {
    /// Cambios que solo modifican avisos existentes.
    pub fn updates(updated: Vec<CaseChange>) -> Self {
        Self {
            updated,
            ..Self::default()
        }
    }

    /// Indica si no hay nada que guardar.
    pub fn is_empty(&self) -> bool {
        !self.reset
            && self.settings.is_none()
            && self.inserted.is_empty()
            && self.updated.is_empty()
    }

    /// Espacio de trabajo resultante de aplicar los cambios.
    pub fn apply_to(&self, ws: &Workspace) -> Workspace {
        let mut next = ws.clone();
        if self.reset {
            next.cases.clear();
        }
        if let Some((guard, clock)) = &self.settings {
            next.guard = guard.clone();
            next.clock = *clock;
        }
        for change in &self.updated {
            if let Some(case) = next
                .cases
                .iter_mut()
                .find(|case| case.notice.id == change.case.notice.id)
            {
                *case = change.case.clone();
            }
        }
        next.cases
            .extend(self.inserted.iter().map(|change| change.case.clone()));
        next
    }
}

/// Parte guardado con el trabajador que lo cerró.
pub type StoredReport = (WorkerId, WorkReport);

/// Almacén del espacio de trabajo.
#[derive(Clone, Debug)]
pub enum Store {
    /// PostgreSQL.
    Postgres(PgStore),
    /// Memoria del proceso (tests y desarrollo).
    Memory(MemoryStore),
}

impl Store {
    /// Comprueba que el almacén responde.
    pub async fn ping(&self) -> Result<(), StoreError> {
        match self {
            Store::Postgres(store) => store.ping().await,
            Store::Memory(_) => Ok(()),
        }
    }

    /// Inicializa el espacio de trabajo si aún no existe. Devuelve `true` si lo ha creado.
    pub async fn initialize(&self, initial: Changeset) -> Result<bool, StoreError> {
        match self {
            Store::Postgres(store) => store.initialize(initial).await,
            Store::Memory(store) => Ok(store.initialize(initial).await),
        }
    }

    /// Lee el espacio de trabajo actual.
    pub async fn load(&self) -> Result<Workspace, StoreError> {
        match self {
            Store::Postgres(store) => store.load().await,
            Store::Memory(store) => store.load().await,
        }
    }

    /// Aplica un cambio de forma serializada y atómica.
    ///
    /// La función recibe el espacio de trabajo actual y devuelve los cambios a
    /// guardar junto con el resultado de la operación. Los cambios se guardan
    /// aunque el resultado sea un error de dominio: así se conservan, por
    /// ejemplo, los efectos del paso del tiempo calculados antes de rechazar
    /// una acción.
    pub async fn update<T, E, F>(&self, f: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Workspace) -> (Changeset, Result<T, E>) + Send,
        T: Send,
        E: Send,
    {
        match self {
            Store::Postgres(store) => store.update(f).await,
            Store::Memory(store) => store.update(f).await,
        }
    }

    /// Historial de un aviso, en orden.
    pub async fn history(&self, id: &NoticeId) -> Result<Vec<HistoryEntry>, StoreError> {
        match self {
            Store::Postgres(store) => store.history(id).await,
            Store::Memory(store) => Ok(store.history(id).await),
        }
    }

    /// Conversación de un aviso, en orden.
    pub async fn messages(&self, id: &NoticeId) -> Result<Vec<Message>, StoreError> {
        match self {
            Store::Postgres(store) => store.messages(id).await,
            Store::Memory(store) => Ok(store.messages(id).await),
        }
    }

    /// Parte de un aviso cerrado.
    pub async fn report(&self, id: &NoticeId) -> Result<Option<StoredReport>, StoreError> {
        match self {
            Store::Postgres(store) => store.report(id).await,
            Store::Memory(store) => Ok(store.report(id).await),
        }
    }
}
