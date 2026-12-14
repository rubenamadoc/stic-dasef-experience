//! Almacén PostgreSQL.
//!
//! Las escrituras se serializan con un bloqueo consultivo de transacción
//! (`pg_advisory_xact_lock`), equivalente a los Web Locks del frontal. Es
//! suficiente para el volumen de la demo; con más carga habría que bloquear
//! por trabajador o por día de agenda.

use chrono::{DateTime, Utc};
use sqlx::postgres::{PgConnection, PgPool, PgPoolOptions};
use sqlx::types::Json;

use super::{Changeset, StoreError, StoredReport};
use crate::domain::machine::CaseChange;
use crate::domain::model::{
    Card, CaseState, GuardSettings, HistoryEntry, Message, Millis, Notice, NoticeId, Sender,
    SimClock, WorkReport, WorkerId, Workspace,
};

/// Clave del bloqueo consultivo que serializa las escrituras («DASE»).
const WORKSPACE_LOCK: i64 = 0x4441_5345;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

fn timestamp(at: Millis) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(at).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

fn sender(value: &str) -> Result<Sender, StoreError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned())).map_err(StoreError::from)
}

/// Almacén PostgreSQL.
#[derive(Clone, Debug)]
pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    /// Conecta con la base de datos.
    pub async fn connect(url: &str, max_connections: u32) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(std::time::Duration::from_secs(5))
            .connect(url)
            .await?;
        Ok(Self { pool })
    }

    /// Usa un pool ya creado.
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Aplica las migraciones pendientes.
    pub async fn migrate(&self) -> Result<(), StoreError> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    pub(super) async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    pub(super) async fn initialize(&self, initial: Changeset) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(WORKSPACE_LOCK)
            .execute(&mut *tx)
            .await?;
        if load_workspace(&mut tx).await?.is_some() {
            tx.commit().await?;
            return Ok(false);
        }
        persist(&mut tx, &initial).await?;
        tx.commit().await?;
        Ok(true)
    }

    pub(super) async fn load(&self) -> Result<Workspace, StoreError> {
        let mut conn = self.pool.acquire().await?;
        load_workspace(&mut conn)
            .await?
            .ok_or(StoreError::NotInitialized)
    }

    pub(super) async fn update<T, E, F>(&self, f: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Workspace) -> (Changeset, Result<T, E>) + Send,
    {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(WORKSPACE_LOCK)
            .execute(&mut *tx)
            .await?;
        let workspace = load_workspace(&mut tx)
            .await?
            .ok_or(StoreError::NotInitialized)?;
        let (changes, result) = f(&workspace);
        if !changes.is_empty() {
            persist(&mut tx, &changes).await?;
        }
        tx.commit().await?;
        Ok(result)
    }

    pub(super) async fn history(&self, id: &NoticeId) -> Result<Vec<HistoryEntry>, StoreError> {
        let rows: Vec<(DateTime<Utc>, String)> =
            sqlx::query_as("SELECT at, text FROM notice_events WHERE notice_id = $1 ORDER BY id")
                .bind(id.as_str())
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .into_iter()
            .map(|(at, text)| HistoryEntry {
                at: at.timestamp_millis(),
                text,
            })
            .collect())
    }

    pub(super) async fn messages(&self, id: &NoticeId) -> Result<Vec<Message>, StoreError> {
        type Row = (
            DateTime<Utc>,
            String,
            Option<String>,
            String,
            Option<Json<Card>>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT at, sender, recipient, text, card FROM notice_messages WHERE notice_id = $1 ORDER BY id",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(at, from, to, text, card)| {
                Ok(Message {
                    at: at.timestamp_millis(),
                    from: sender(&from)?,
                    text,
                    to: to.map(WorkerId),
                    card: card.map(|Json(card)| card),
                })
            })
            .collect()
    }

    pub(super) async fn report(&self, id: &NoticeId) -> Result<Option<StoredReport>, StoreError> {
        let row: Option<(String, Json<WorkReport>)> =
            sqlx::query_as("SELECT closed_by, report FROM work_reports WHERE notice_id = $1")
                .bind(id.as_str())
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(worker, Json(report))| (WorkerId(worker), report)))
    }
}

async fn load_workspace(conn: &mut PgConnection) -> Result<Option<Workspace>, StoreError> {
    let settings: Option<(Json<GuardSettings>, i64, i64)> = sqlx::query_as(
        "SELECT guard, clock_origin_at, clock_origin_minute FROM workspace_settings WHERE id = 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some((Json(guard), origin_at, origin_minute)) = settings else {
        return Ok(None);
    };
    let rows: Vec<(Json<Notice>, Json<CaseState>)> =
        sqlx::query_as("SELECT notice, state FROM notices ORDER BY seq")
            .fetch_all(&mut *conn)
            .await?;
    Ok(Some(Workspace {
        guard,
        clock: SimClock {
            origin_at,
            origin_minute,
        },
        cases: rows
            .into_iter()
            .map(|(Json(notice), Json(state))| crate::domain::model::Case { notice, state })
            .collect(),
    }))
}

async fn persist(conn: &mut PgConnection, changes: &Changeset) -> Result<(), StoreError> {
    if changes.reset {
        sqlx::query("DELETE FROM notices")
            .execute(&mut *conn)
            .await?;
    }
    if let Some((guard, clock)) = &changes.settings {
        sqlx::query(
            "INSERT INTO workspace_settings (id, guard, clock_origin_at, clock_origin_minute, updated_at)
             VALUES (1, $1, $2, $3, now())
             ON CONFLICT (id) DO UPDATE SET guard = EXCLUDED.guard,
                 clock_origin_at = EXCLUDED.clock_origin_at,
                 clock_origin_minute = EXCLUDED.clock_origin_minute,
                 updated_at = now()",
        )
        .bind(Json(guard))
        .bind(clock.origin_at)
        .bind(clock.origin_minute)
        .execute(&mut *conn)
        .await?;
    }
    for change in &changes.inserted {
        let case = &change.case;
        sqlx::query(
            "INSERT INTO notices (id, notice_type, phase, notice, state, received_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(case.notice.id.as_str())
        .bind(case.notice.notice_type.as_str())
        .bind(case.state.phase.as_str())
        .bind(Json(&case.notice))
        .bind(Json(&case.state))
        .bind(timestamp(case.state.received_at))
        .execute(&mut *conn)
        .await?;
        record(conn, change).await?;
    }
    for change in &changes.updated {
        let case = &change.case;
        sqlx::query(
            "UPDATE notices SET phase = $2, state = $3, received_at = $4, updated_at = now() WHERE id = $1",
        )
        .bind(case.notice.id.as_str())
        .bind(case.state.phase.as_str())
        .bind(Json(&case.state))
        .bind(timestamp(case.state.received_at))
        .execute(&mut *conn)
        .await?;
        record(conn, change).await?;
    }
    Ok(())
}

async fn record(conn: &mut PgConnection, change: &CaseChange) -> Result<(), StoreError> {
    let id = change.case.notice.id.as_str();
    for entry in &change.history {
        sqlx::query("INSERT INTO notice_events (notice_id, at, text) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(timestamp(entry.at))
            .bind(&entry.text)
            .execute(&mut *conn)
            .await?;
    }
    for message in &change.messages {
        sqlx::query(
            "INSERT INTO notice_messages (notice_id, at, sender, recipient, text, card)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(timestamp(message.at))
        .bind(message.from.as_str())
        .bind(message.to.as_ref().map(WorkerId::as_str))
        .bind(&message.text)
        .bind(message.card.as_ref().map(Json))
        .execute(&mut *conn)
        .await?;
    }
    if let Some((worker, report)) = &change.report {
        sqlx::query(
            "INSERT INTO work_reports (notice_id, closed_by, report) VALUES ($1, $2, $3)
             ON CONFLICT (notice_id) DO UPDATE SET closed_by = EXCLUDED.closed_by, report = EXCLUDED.report",
        )
        .bind(id)
        .bind(worker.as_str())
        .bind(Json(report))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
