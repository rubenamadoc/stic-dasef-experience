//! Almacén en memoria, para tests y para ejecutar la API sin base de datos.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Mutex;

use super::{Changeset, StoreError, StoredReport};
use crate::domain::machine::CaseChange;
use crate::domain::model::{HistoryEntry, Message, NoticeId, Workspace};

#[derive(Debug, Default)]
struct Data {
    workspace: Option<Workspace>,
    history: HashMap<NoticeId, Vec<HistoryEntry>>,
    messages: HashMap<NoticeId, Vec<Message>>,
    reports: HashMap<NoticeId, StoredReport>,
}

impl Data {
    fn record(&mut self, change: &CaseChange) {
        let id = change.case.notice.id.clone();
        self.history
            .entry(id.clone())
            .or_default()
            .extend(change.history.iter().cloned());
        self.messages
            .entry(id.clone())
            .or_default()
            .extend(change.messages.iter().cloned());
        if let Some(report) = &change.report {
            self.reports.insert(id, report.clone());
        }
    }

    fn apply(&mut self, base: &Workspace, changes: &Changeset) {
        if changes.reset {
            self.history.clear();
            self.messages.clear();
            self.reports.clear();
        }
        for change in changes.updated.iter().chain(&changes.inserted) {
            self.record(change);
        }
        self.workspace = Some(changes.apply_to(base));
    }
}

/// Almacén en memoria. Las escrituras se serializan con un mutex asíncrono.
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    data: Arc<Mutex<Data>>,
}

impl MemoryStore {
    /// Crea un almacén vacío.
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) async fn initialize(&self, initial: Changeset) -> bool {
        let mut data = self.data.lock().await;
        if data.workspace.is_some() {
            return false;
        }
        let Some((guard, clock)) = initial.settings.clone() else {
            return false;
        };
        let empty = Workspace {
            guard,
            clock,
            cases: Vec::new(),
        };
        data.apply(&empty, &initial);
        true
    }

    pub(super) async fn load(&self) -> Result<Workspace, StoreError> {
        self.data
            .lock()
            .await
            .workspace
            .clone()
            .ok_or(StoreError::NotInitialized)
    }

    pub(super) async fn update<T, E, F>(&self, f: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Workspace) -> (Changeset, Result<T, E>) + Send,
    {
        let mut data = self.data.lock().await;
        let workspace = data.workspace.clone().ok_or(StoreError::NotInitialized)?;
        let (changes, result) = f(&workspace);
        if !changes.is_empty() {
            data.apply(&workspace, &changes);
        }
        Ok(result)
    }

    pub(super) async fn history(&self, id: &NoticeId) -> Vec<HistoryEntry> {
        self.data
            .lock()
            .await
            .history
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) async fn messages(&self, id: &NoticeId) -> Vec<Message> {
        self.data
            .lock()
            .await
            .messages
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) async fn report(&self, id: &NoticeId) -> Option<StoredReport> {
        self.data.lock().await.reports.get(id).cloned()
    }
}
