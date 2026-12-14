//! Casos de uso: une el dominio, el almacén, el reloj y el chatbot.
//!
//! Los handlers HTTP y el planificador en segundo plano solo hablan con
//! [`NoticeService`]; así las reglas de visibilidad y el orden de las
//! operaciones (paso del tiempo antes de cada acción) están en un único sitio.

use std::sync::Arc;

use chrono_tz::Tz;

use crate::auth::Actor;
use crate::clock::Clock;
use crate::domain::catalog;
use crate::domain::chat::{ChatEngine, ChatError};
use crate::domain::field::{can_claim, can_see_job};
use crate::domain::machine::{self, Action, CaseChange, Rejection};
use crate::domain::model::{
    Case, GuardSettings, HistoryEntry, Message, Millis, Notice, NoticeId, Sender, Workspace,
};
use crate::store::{Changeset, Store, StoreError, StoredReport};

/// Error de un caso de uso.
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    /// El aviso no existe o el actor no puede verlo.
    #[error("aviso no encontrado")]
    NotFound,
    /// Ya existe un aviso con ese identificador.
    #[error("ya existe un aviso con ese identificador")]
    Duplicate,
    /// El dominio rechaza la operación.
    #[error(transparent)]
    Rejected(#[from] Rejection),
    /// Error de persistencia.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// El motor de chat falló.
    #[error(transparent)]
    Chat(#[from] ChatError),
}

/// Fotografía del espacio de trabajo en un instante.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Espacio de trabajo.
    pub workspace: Workspace,
    /// Instante de la lectura.
    pub now: Millis,
}

/// Resultado de una operación sobre un aviso.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// Espacio de trabajo tras la operación.
    pub snapshot: Snapshot,
    /// Cambio aplicado al aviso.
    pub change: CaseChange,
}

/// Qué parte de un aviso puede ver un actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Todo el aviso.
    Full,
    /// Disponible para que el trabajador lo coja.
    Claimable,
    /// Nada.
    Hidden,
}

/// Visibilidad de un aviso para un actor.
pub fn visibility(actor: &Actor, case: &Case, ws: &Workspace, now: Millis) -> Visibility {
    match actor {
        Actor::Office | Actor::Direction | Actor::Channel => Visibility::Full,
        Actor::Worker(id) => {
            if can_see_job(&case.state, &case.notice, id) {
                Visibility::Full
            } else if can_claim(ws, &case.state, &case.notice, id, now) {
                Visibility::Claimable
            } else {
                Visibility::Hidden
            }
        }
    }
}

/// Mensajes de la conversación que puede ver un actor.
pub fn visible_messages(actor: &Actor, messages: Vec<Message>) -> Vec<Message> {
    match actor.worker() {
        None => messages,
        Some(id) => messages
            .into_iter()
            .filter(|message| message.from == Sender::Worker && message.to.as_ref() == Some(id))
            .collect(),
    }
}

/// Casos de uso de los avisos.
#[derive(Clone, Debug)]
pub struct NoticeService {
    store: Store,
    clock: Arc<dyn Clock>,
    tz: Tz,
    chat: Arc<dyn ChatEngine>,
}

impl NoticeService {
    /// Crea el servicio.
    pub fn new(store: Store, clock: Arc<dyn Clock>, tz: Tz, chat: Arc<dyn ChatEngine>) -> Self {
        Self {
            store,
            clock,
            tz,
            chat,
        }
    }

    /// Almacén subyacente.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Instante actual según el reloj del servicio.
    pub fn now(&self) -> Millis {
        self.clock.now()
    }

    /// Crea el espacio de trabajo si no existe: con los avisos de la demo o vacío.
    pub async fn initialize(&self, demo: bool) -> Result<bool, ServiceError> {
        let now = self.now();
        let guard = catalog::default_guard();
        let changes = if demo {
            let seed = machine::initial_workspace(now, guard.clone());
            Changeset {
                settings: Some((guard, seed.workspace.clock)),
                inserted: seed.changes,
                ..Changeset::default()
            }
        } else {
            Changeset {
                settings: Some((
                    guard,
                    crate::domain::model::SimClock {
                        origin_at: now,
                        origin_minute: catalog::URGENT_RECEIPT,
                    },
                )),
                ..Changeset::default()
            }
        };
        Ok(self.store.initialize(changes).await?)
    }

    /// Lee el espacio de trabajo actual.
    pub async fn snapshot(&self) -> Result<Snapshot, ServiceError> {
        let workspace = self.store.load().await?;
        Ok(Snapshot {
            workspace,
            now: self.now(),
        })
    }

    /// Aplica una acción a un aviso, tras aplicar el paso del tiempo.
    pub async fn act(&self, id: &NoticeId, action: Action) -> Result<Outcome, ServiceError> {
        let now = self.now();
        let tz = self.tz;
        let id = id.clone();
        self.store
            .update(move |ws| {
                let Some(applied) = machine::apply_action(ws, &id, &action, now, tz) else {
                    return (Changeset::default(), Err(ServiceError::NotFound));
                };
                let changes = Changeset::updates(applied.change.clone().into_iter().collect());
                let after = changes.apply_to(ws);
                let result = match (applied.result, applied.change) {
                    (Ok(()), Some(change)) => Ok(Outcome {
                        snapshot: Snapshot {
                            workspace: after,
                            now,
                        },
                        change,
                    }),
                    (Ok(()), None) => Err(ServiceError::NotFound),
                    (Err(rejection), _) => Err(ServiceError::Rejected(rejection)),
                };
                (changes, result)
            })
            .await?
    }

    /// Recibe un mensaje del cliente, lo interpreta con el chatbot y aplica la respuesta.
    pub async fn customer_message(
        &self,
        id: &NoticeId,
        text: &str,
    ) -> Result<Outcome, ServiceError> {
        let text: String = text.trim().chars().take(240).collect();
        if text.is_empty() {
            return Err(Rejection::EmptyMessage.into());
        }
        let interpretation = self.chat.interpret(&text).await?;
        tracing::debug!(
            engine = self.chat.name(),
            "mensaje del cliente interpretado"
        );
        self.act(
            id,
            Action::Reply {
                text,
                interpretation,
            },
        )
        .await
    }

    /// Registra un aviso nuevo.
    pub async fn create(&self, notice: Notice) -> Result<Outcome, ServiceError> {
        let now = self.now();
        self.store
            .update(move |ws| {
                if ws.case(&notice.id).is_some() {
                    return (Changeset::default(), Err(ServiceError::Duplicate));
                }
                let change = machine::receive_notice(ws, notice, now);
                let changes = Changeset {
                    inserted: vec![change.clone()],
                    ..Changeset::default()
                };
                let after = changes.apply_to(ws);
                (
                    changes,
                    Ok(Outcome {
                        snapshot: Snapshot {
                            workspace: after,
                            now,
                        },
                        change,
                    }),
                )
            })
            .await?
    }

    /// Aplica el paso del tiempo a todos los avisos. Devuelve cuántos cambiaron.
    pub async fn tick(&self) -> Result<usize, ServiceError> {
        let now = self.now();
        let tz = self.tz;
        self.store
            .update(move |ws| {
                let changes = machine::tick_all(ws, now, tz);
                let count = changes.len();
                (Changeset::updates(changes), Ok::<_, ServiceError>(count))
            })
            .await?
    }

    /// Cambia la configuración de guardia.
    pub async fn configure_guard(&self, settings: GuardSettings) -> Result<Snapshot, ServiceError> {
        let now = self.now();
        self.store
            .update(
                move |ws| match machine::configure_guard(ws, settings, now) {
                    Ok((guard, changes)) => settings_changes(ws, guard, changes, now),
                    Err(rejection) => (Changeset::default(), Err(rejection.into())),
                },
            )
            .await?
    }

    /// Cambia la hora del resumen de guardia.
    pub async fn set_summary_time(&self, minute: i64) -> Result<Snapshot, ServiceError> {
        let now = self.now();
        let tz = self.tz;
        self.store
            .update(
                move |ws| match machine::set_summary_time(ws, minute, now, tz) {
                    Ok((guard, changes)) => settings_changes(ws, guard, changes, now),
                    Err(rejection) => (Changeset::default(), Err(rejection.into())),
                },
            )
            .await?
    }

    /// Reinicia la demo: vuelve a los cinco avisos iniciales y conserva la configuración.
    pub async fn reset_demo(&self) -> Result<Snapshot, ServiceError> {
        let now = self.now();
        self.store
            .update(move |ws| {
                let seed = machine::initial_workspace(now, ws.guard.clone());
                let changes = Changeset {
                    reset: true,
                    settings: Some((ws.guard.clone(), seed.workspace.clock)),
                    inserted: seed.changes,
                    updated: Vec::new(),
                };
                let after = changes.apply_to(ws);
                (
                    changes,
                    Ok(Snapshot {
                        workspace: after,
                        now,
                    }),
                )
            })
            .await?
    }

    /// Historial de un aviso.
    pub async fn history(&self, id: &NoticeId) -> Result<Vec<HistoryEntry>, ServiceError> {
        Ok(self.store.history(id).await?)
    }

    /// Conversación de un aviso.
    pub async fn messages(&self, id: &NoticeId) -> Result<Vec<Message>, ServiceError> {
        Ok(self.store.messages(id).await?)
    }

    /// Parte de un aviso.
    pub async fn report(&self, id: &NoticeId) -> Result<Option<StoredReport>, ServiceError> {
        Ok(self.store.report(id).await?)
    }
}

fn settings_changes(
    ws: &Workspace,
    guard: GuardSettings,
    updated: Vec<CaseChange>,
    now: Millis,
) -> (Changeset, Result<Snapshot, ServiceError>) {
    let changes = Changeset {
        settings: Some((guard, ws.clock)),
        updated,
        ..Changeset::default()
    };
    let after = changes.apply_to(ws);
    (
        changes,
        Ok(Snapshot {
            workspace: after,
            now,
        }),
    )
}
