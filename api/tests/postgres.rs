//! Tests del almacén PostgreSQL.
//!
//! Solo se ejecutan si `TEST_DATABASE_URL` apunta a una base de datos de
//! pruebas; si no, se saltan. Cada test crea su propio esquema temporal
//! (`search_path`) y lo borra al terminar, así que no toca otros datos.

use std::str::FromStr;
use std::sync::Arc;

use dasef_api::clock::ManualClock;
use dasef_api::domain::chat::RuleBasedChat;
use dasef_api::domain::machine::Action;
use dasef_api::domain::model::{NoticeId, Phase, Photo, WorkReport, WorkerId};
use dasef_api::service::NoticeService;
use dasef_api::store::{PgStore, Store};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const NOW: i64 = 1_800_000_000_000;

struct TestDb {
    admin: PgPool,
    pool: PgPool,
    schema: String,
}

impl TestDb {
    async fn create() -> Option<Self> {
        let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
            eprintln!("TEST_DATABASE_URL no definida: se omite el test de PostgreSQL");
            return None;
        };
        let options = PgConnectOptions::from_str(&url).expect("TEST_DATABASE_URL válida");
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .expect("conexión de administración");
        let schema = format!("test_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .expect("crear esquema");
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options.options([("search_path", schema.as_str())]))
            .await
            .expect("conexión al esquema de pruebas");
        Some(Self {
            admin,
            pool,
            schema,
        })
    }

    async fn service(&self, clock: &ManualClock) -> NoticeService {
        let store = PgStore::from_pool(self.pool.clone());
        store.migrate().await.expect("migraciones");
        NoticeService::new(
            Store::Postgres(store),
            Arc::new(clock.clone()),
            chrono_tz::Europe::Madrid,
            Arc::new(RuleBasedChat::new().expect("reglas válidas")),
        )
    }

    async fn drop(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .expect("borrar esquema");
    }
}

fn id(value: &str) -> NoticeId {
    NoticeId(value.to_owned())
}

fn report() -> WorkReport {
    WorkReport {
        notes: "Sustituida la junta".to_owned(),
        result: "Resuelto".to_owned(),
        materials: "Sin material".to_owned(),
        observations: String::new(),
        photos: vec![Photo {
            name: "foto.jpg".to_owned(),
            data: "data:image/jpeg;base64,AAAA".to_owned(),
        }],
        signature: None,
        justification: Some("Cliente ausente".to_owned()),
    }
}

#[tokio::test]
async fn workspace_and_conversation_survive_a_restart() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let clock = ManualClock::new(NOW);
    let service = db.service(&clock).await;
    assert!(service.initialize(true).await.expect("inicializar"));
    assert!(
        !service
            .initialize(true)
            .await
            .expect("segunda inicialización"),
        "la inicialización es idempotente"
    );

    let normal = id("SIN-2026-0482");
    service.act(&normal, Action::Accept).await.expect("aceptar");
    let reply = service
        .customer_message(&normal, "El lunes por la tarde")
        .await
        .expect("disponibilidad");
    assert!(reply.change.case.state.offer.is_some());

    // Un servicio nuevo sobre la misma base de datos ve el mismo estado.
    let restarted = db.service(&clock).await;
    let snapshot = restarted.snapshot().await.expect("leer");
    assert_eq!(snapshot.workspace.cases.len(), 5);
    let case = snapshot.workspace.case(&normal).expect("aviso");
    assert_eq!(case.state.phase, Phase::Negotiating);
    assert_eq!(case.state.offer, reply.change.case.state.offer);

    let messages = restarted.messages(&normal).await.expect("mensajes");
    assert!(
        messages.len() >= 3,
        "saludo, mensaje del cliente y propuesta"
    );
    let history = restarted.history(&normal).await.expect("historial");
    assert!(!history.is_empty());

    restarted.reset_demo().await.expect("reiniciar");
    assert!(
        restarted
            .messages(&normal)
            .await
            .expect("mensajes")
            .is_empty()
    );
    db.drop().await;
}

#[tokio::test]
async fn concurrent_actions_are_serialized() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let clock = ManualClock::new(NOW);
    let service = db.service(&clock).await;
    service.initialize(true).await.expect("inicializar");

    let normal = id("SIN-2026-0482");
    let calls = (0..8).map(|_| {
        let service = service.clone();
        let normal = normal.clone();
        tokio::spawn(async move { service.act(&normal, Action::Call).await })
    });
    for call in futures_join(calls).await {
        call.expect("tarea").expect("llamada");
    }
    let snapshot = service.snapshot().await.expect("leer");
    assert_eq!(
        snapshot.workspace.case(&normal).expect("aviso").state.calls,
        8,
        "ninguna escritura se pierde"
    );
    db.drop().await;
}

#[tokio::test]
async fn closed_report_is_stored() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let clock = ManualClock::new(NOW);
    let service = db.service(&clock).await;
    service.initialize(true).await.expect("inicializar");

    let urgent = id("SIN-2026-0483");
    let marcos = WorkerId::new("marcos");
    service
        .act(
            &urgent,
            Action::Claim {
                actor: marcos.clone(),
            },
        )
        .await
        .expect("coger urgente");
    for _ in 0..4 {
        clock.advance(5 * 60_000);
        service
            .act(
                &urgent,
                Action::Advance {
                    actor: marcos.clone(),
                },
            )
            .await
            .expect("avanzar");
    }
    service
        .act(
            &urgent,
            Action::Close {
                actor: marcos.clone(),
                report: report(),
            },
        )
        .await
        .expect("cerrar");
    let (closed_by, stored) = service
        .report(&urgent)
        .await
        .expect("leer parte")
        .expect("parte guardado");
    assert_eq!(closed_by, marcos);
    assert_eq!(stored, report());
    db.drop().await;
}

async fn futures_join<T>(
    handles: impl Iterator<Item = tokio::task::JoinHandle<T>>,
) -> Vec<Result<T, tokio::task::JoinError>> {
    let mut results = Vec::new();
    for handle in handles.collect::<Vec<_>>() {
        results.push(handle.await);
    }
    results
}
