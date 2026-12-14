//! Tests de los endpoints con el almacén en memoria y un reloj manual.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use dasef_api::auth::{Actor, Authenticator};
use dasef_api::clock::ManualClock;
use dasef_api::domain::chat::RuleBasedChat;
use dasef_api::http::{self, HttpOptions};
use dasef_api::integrations::ProviderRegistry;
use dasef_api::service::NoticeService;
use dasef_api::state::{AppState, StateParts};
use dasef_api::store::{MemoryStore, Store};
use http_body_util::BodyExt;
use secrecy::SecretString;
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;

const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

const OFFICE: &str = "test-oficina-000000000000000001";
const DIRECTION: &str = "test-direccion-0000000000000001";
const CHANNEL: &str = "test-canal-00000000000000000001";
const MARCOS: &str = "test-marcos-0000000000000000001";
const ELENA: &str = "test-elena-00000000000000000001";

const NORMAL: &str = "SIN-2026-0482";
const URGENT: &str = "SIN-2026-0483";
const GUARD: &str = "SIN-2026-0484";
const DIY: &str = "BRI-2026-0485";

struct TestApp {
    router: Router,
    clock: ManualClock,
    service: NoticeService,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl TestApp {
    async fn new() -> Self {
        Self::with(true, ProviderRegistry::builder().build()).await
    }

    async fn with(demo_mode: bool, providers: ProviderRegistry) -> Self {
        let clock = ManualClock::new(NOW);
        let chat = RuleBasedChat::new().expect("reglas válidas");
        let service = NoticeService::new(
            Store::Memory(MemoryStore::new()),
            Arc::new(clock.clone()),
            chrono_tz::Europe::Madrid,
            Arc::new(chat),
        );
        service.initialize(true).await.expect("inicializar");
        let token = |actor: &str, token: &str| {
            (
                Actor::parse(actor).expect("actor válido"),
                SecretString::from(token.to_owned()),
            )
        };
        let state = AppState::new(StateParts {
            service: service.clone(),
            auth: Authenticator::new(vec![
                token("oficina", OFFICE),
                token("direccion", DIRECTION),
                token("canal", CHANNEL),
                token("marcos", MARCOS),
                token("elena", ELENA),
            ]),
            providers,
            demo_mode,
            integrations_rate_per_minute: 3,
            integrations_timeout: Duration::from_secs(5),
        });
        let router = http::router(state, HttpOptions::default());
        Self {
            router,
            clock,
            service,
        }
    }

    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("respuesta");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("cuerpo")
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("respuesta JSON")
        };
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Reply {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
        }
        .expect("petición");
        self.send(request).await
    }

    async fn get(&self, path: &str, token: &str) -> Reply {
        self.call(Method::GET, path, Some(token), None).await
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> Reply {
        self.call(Method::POST, path, Some(token), Some(body)).await
    }

    async fn action(&self, id: &str, token: &str, body: Value) -> Reply {
        self.post(&format!("/api/v1/avisos/{id}/acciones"), token, body)
            .await
    }

    async fn customer(&self, id: &str, text: &str) -> Reply {
        self.post(
            &format!("/api/v1/avisos/{id}/conversacion"),
            CHANNEL,
            json!({ "text": text }),
        )
        .await
    }
}

fn ids(reply: &Reply) -> Vec<String> {
    reply.body["items"]
        .as_array()
        .expect("listado")
        .iter()
        .map(|item| item["id"].as_str().expect("id").to_owned())
        .collect()
}

fn report() -> Value {
    json!({
        "notes": "Sustituida la junta del sifón",
        "result": "Resuelto",
        "materials": "Junta de 40 mm",
        "photos": [{ "name": "antes.jpg", "data": "data:image/jpeg;base64,AAAA" }],
        "justification": "Cliente ausente en el cierre"
    })
}

#[tokio::test]
async fn health_endpoints_are_public() {
    let app = TestApp::new().await;
    let live = app.call(Method::GET, "/health", None, None).await;
    assert_eq!(live.status, StatusCode::OK);
    assert_eq!(live.body["status"], "ok");
    let ready = app.call(Method::GET, "/health/ready", None, None).await;
    assert_eq!(ready.status, StatusCode::OK);
}

#[tokio::test]
async fn api_requires_a_valid_token() {
    let app = TestApp::new().await;
    let missing = app.call(Method::GET, "/api/v1/avisos", None, None).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(missing.body["error"]["code"], "unauthorized");
    let wrong = app
        .call(
            Method::GET,
            "/api/v1/avisos",
            Some("token-que-no-existe-000000000"),
            None,
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn request_id_is_generated_or_propagated() {
    let app = TestApp::new().await;
    let generated = app.get("/api/v1/avisos", OFFICE).await;
    assert!(generated.headers.contains_key("x-request-id"));

    let request = Request::builder()
        .uri("/health")
        .header("x-request-id", "prueba-123")
        .body(Body::empty())
        .expect("petición");
    let propagated = app.send(request).await;
    assert_eq!(
        propagated
            .headers
            .get("x-request-id")
            .map(|value| value.as_bytes()),
        Some(&b"prueba-123"[..])
    );
}

#[tokio::test]
async fn unknown_routes_return_json_404() {
    let app = TestApp::new().await;
    let reply = app.get("/api/v1/no-existe", OFFICE).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(reply.body["error"]["code"], "not_found");
}

#[tokio::test]
async fn office_sees_every_demo_notice() {
    let app = TestApp::new().await;
    let reply = app.get("/api/v1/avisos", OFFICE).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(ids(&reply).len(), 5);
    let normal = &reply.body["items"][0];
    assert_eq!(normal["id"], NORMAL);
    assert_eq!(normal["phase"], "incoming");
    assert!(normal["receivedAt"].is_string());
    assert!(
        normal["suggested"].is_object(),
        "oficina ve la franja sugerida"
    );
}

#[tokio::test]
async fn workers_only_see_their_own_or_claimable_notices() {
    let app = TestApp::new().await;
    let marcos = ids(&app.get("/api/v1/avisos", MARCOS).await);
    assert!(
        marcos.contains(&GUARD.to_owned()),
        "la guardia se envía a Marcos"
    );
    assert!(!marcos.contains(&DIY.to_owned()));

    let elena = ids(&app.get("/api/v1/avisos", ELENA).await);
    assert!(!elena.contains(&GUARD.to_owned()));

    let hidden = app.get(&format!("/api/v1/avisos/{GUARD}"), ELENA).await;
    assert_eq!(
        hidden.status,
        StatusCode::NOT_FOUND,
        "no se revela que existe"
    );
}

#[tokio::test]
async fn normal_notice_full_circuit() {
    let app = TestApp::new().await;

    let accepted = app
        .action(NORMAL, OFFICE, json!({ "type": "accept" }))
        .await;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(accepted.body["phase"], "negotiating");

    let offer = app.customer(NORMAL, "El lunes por la tarde").await;
    assert_eq!(offer.status, StatusCode::OK);
    assert_eq!(offer.body["notice"]["offer"]["startTime"], "15:00");
    assert_eq!(offer.body["messages"][0]["from"], "client");
    assert_eq!(offer.body["messages"][1]["from"], "agent");

    let agreed = app.customer(NORMAL, "Sí, perfecto").await;
    assert_eq!(agreed.body["notice"]["phase"], "review");

    let approved = app
        .action(NORMAL, OFFICE, json!({ "type": "approve" }))
        .await;
    assert_eq!(approved.status, StatusCode::OK);
    assert_eq!(approved.body["phase"], "confirmed");
    assert_eq!(approved.body["appointment"]["worker"], "marcos");

    // Marcos solo ve el mensaje que va dirigido a él, con su tarjeta.
    let inbox = app
        .get(&format!("/api/v1/avisos/{NORMAL}/conversacion"), MARCOS)
        .await;
    let messages = inbox.body["items"].as_array().expect("mensajes");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["to"], "marcos");
    assert!(messages[0]["card"].is_object());

    for expected in ["travelling", "arrived", "working", "pendingClose"] {
        app.clock.advance(5 * MINUTE);
        let step = app
            .action(NORMAL, MARCOS, json!({ "type": "advance" }))
            .await;
        assert_eq!(step.status, StatusCode::OK, "{}", step.body);
        assert_eq!(step.body["phase"], expected);
    }

    let mut invalid = report();
    invalid["photos"] = json!([]);
    let rejected = app
        .action(
            NORMAL,
            MARCOS,
            json!({ "type": "close", "report": invalid }),
        )
        .await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(rejected.body["error"]["code"], "validation_error");

    let closed = app
        .action(
            NORMAL,
            MARCOS,
            json!({ "type": "close", "report": report() }),
        )
        .await;
    assert_eq!(closed.status, StatusCode::OK);
    assert_eq!(closed.body["phase"], "finished");
    assert_eq!(closed.body["report"]["result"], "Resuelto");

    let part = app
        .get(&format!("/api/v1/avisos/{NORMAL}/parte"), OFFICE)
        .await;
    assert_eq!(part.status, StatusCode::OK);
    assert_eq!(part.body["closedBy"], "marcos");
    assert_eq!(part.body["photos"][0]["name"], "antes.jpg");

    let history = app
        .get(&format!("/api/v1/avisos/{NORMAL}/historial"), DIRECTION)
        .await;
    assert!(history.body["items"].as_array().expect("historial").len() >= 6);
}

#[tokio::test]
async fn out_of_phase_actions_are_conflicts() {
    let app = TestApp::new().await;
    let reply = app
        .action(NORMAL, OFFICE, json!({ "type": "approve" }))
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.body["error"]["code"], "conflict");
}

#[tokio::test]
async fn roles_are_enforced_on_actions() {
    let app = TestApp::new().await;
    let worker = app
        .action(NORMAL, MARCOS, json!({ "type": "accept" }))
        .await;
    assert_eq!(worker.status, StatusCode::FORBIDDEN);

    let channel = app
        .action(NORMAL, CHANNEL, json!({ "type": "advance" }))
        .await;
    assert_eq!(channel.status, StatusCode::FORBIDDEN);

    let direction = app
        .action(NORMAL, DIRECTION, json!({ "type": "accept" }))
        .await;
    assert_eq!(direction.status, StatusCode::FORBIDDEN);

    let worker_message = app
        .post(
            &format!("/api/v1/avisos/{NORMAL}/conversacion"),
            MARCOS,
            json!({ "text": "hola" }),
        )
        .await;
    assert_eq!(worker_message.status, StatusCode::FORBIDDEN);

    // Un trabajador no puede coger avisos en nombre de otro.
    let impersonation = app
        .action(
            URGENT,
            MARCOS,
            json!({ "type": "claim", "worker": "elena" }),
        )
        .await;
    assert_eq!(impersonation.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn workers_claim_urgent_notices() {
    let app = TestApp::new().await;
    let listed = app.get("/api/v1/avisos", MARCOS).await;
    let urgent = listed.body["items"]
        .as_array()
        .expect("listado")
        .iter()
        .find(|item| item["id"] == URGENT)
        .expect("urgente visible para Marcos")
        .clone();
    assert_eq!(urgent["claimable"], true);

    let claimed = app.action(URGENT, MARCOS, json!({ "type": "claim" })).await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    assert_eq!(claimed.body["phase"], "confirmed");

    let again = app
        .action(
            URGENT,
            OFFICE,
            json!({ "type": "claim", "worker": "elena" }),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    let missing_worker = app.action(NORMAL, OFFICE, json!({ "type": "claim" })).await;
    assert_eq!(missing_worker.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn invalid_bodies_use_the_error_format() {
    let app = TestApp::new().await;
    let unknown = app
        .action(NORMAL, OFFICE, json!({ "type": "teleport" }))
        .await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(unknown.body["error"]["code"], "invalid_body");

    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/avisos/{NORMAL}/acciones"))
        .header("authorization", format!("Bearer {OFFICE}"))
        .header("content-type", "application/json")
        .body(Body::from("{no es json"))
        .expect("petición");
    let syntax = app.send(request).await;
    assert_eq!(syntax.status, StatusCode::BAD_REQUEST);
    assert_eq!(syntax.body["error"]["code"], "invalid_body");

    let delta = app
        .action(NORMAL, OFFICE, json!({ "type": "duration", "delta": 10 }))
        .await;
    assert_eq!(delta.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn customer_messages_are_validated() {
    let app = TestApp::new().await;
    app.action(NORMAL, OFFICE, json!({ "type": "accept" }))
        .await;
    let empty = app.customer(NORMAL, "   ").await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    let long = app.customer(NORMAL, &"a".repeat(1001)).await;
    assert_eq!(long.status, StatusCode::UNPROCESSABLE_ENTITY);
    let missing = app.customer("XXX-2026-0001", "hola").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn office_creates_notices() {
    let app = TestApp::new().await;
    let notice = json!({
        "id": "SIN-2026-0500",
        "noticeType": "normal",
        "origin": "Aseguradora de demostración",
        "customer": "Cliente de ejemplo",
        "address": "C/ de Ejemplo, 3",
        "area": "Ruzafa · Valencia",
        "phone": "600 000 500",
        "title": "Grifo que gotea",
        "description": "Datos ficticios: goteo constante en el grifo de la cocina.",
        "location": { "x": 4, "y": 5 },
        "skill": "fontaneria",
        "duration": 45
    });
    let created = app.post("/api/v1/avisos", OFFICE, notice.clone()).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["phase"], "incoming");

    let duplicate = app.post("/api/v1/avisos", OFFICE, notice.clone()).await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);

    let mut invalid = notice.clone();
    invalid["id"] = json!("mal");
    let rejected = app.post("/api/v1/avisos", OFFICE, invalid).await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);

    let forbidden = app.post("/api/v1/avisos", MARCOS, notice).await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn alerts_follow_visibility() {
    let app = TestApp::new().await;
    let office = app.get("/api/v1/alertas", OFFICE).await;
    assert_eq!(office.status, StatusCode::OK);
    let guard_alert = office.body["items"]
        .as_array()
        .expect("alertas")
        .iter()
        .find(|alert| alert["noticeId"] == GUARD)
        .expect("alerta de la guardia pendiente")
        .clone();
    assert_eq!(guard_alert["kind"], "awaitingGuardResponse");

    let elena = app.get("/api/v1/alertas", ELENA).await;
    assert!(
        elena.body["items"]
            .as_array()
            .expect("alertas")
            .iter()
            .all(|alert| alert["noticeId"] != GUARD)
    );
}

#[tokio::test]
async fn guard_timeout_moves_to_backup_after_tick() {
    let app = TestApp::new().await;
    // La espera de respuesta por defecto es de 10 minutos.
    app.clock.advance(11 * MINUTE);
    let changed = app.service.tick().await.expect("paso del tiempo");
    assert!(changed >= 1);
    let guard = app.get(&format!("/api/v1/avisos/{GUARD}"), OFFICE).await;
    assert_eq!(guard.body["guardWorker"], "elena");
    // `tried` incluye a la persona consultada ahora, como en el frontal.
    assert_eq!(guard.body["tried"], json!(["marcos", "elena"]));

    let elena = ids(&app.get("/api/v1/avisos", ELENA).await);
    assert!(elena.contains(&GUARD.to_owned()));
}

#[tokio::test]
async fn guard_settings_are_validated() {
    let app = TestApp::new().await;
    let current = app.get("/api/v1/guardias/configuracion", OFFICE).await;
    assert_eq!(current.status, StatusCode::OK);
    assert_eq!(current.body["responseMinutes"], 10);

    let mut invalid = current.body.clone();
    invalid["responseMinutes"] = json!(0);
    let rejected = app
        .call(
            Method::PUT,
            "/api/v1/guardias/configuracion",
            Some(OFFICE),
            Some(invalid),
        )
        .await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);

    let forbidden = app
        .call(
            Method::PUT,
            "/api/v1/guardias/configuracion",
            Some(MARCOS),
            Some(current.body.clone()),
        )
        .await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);

    let summary = app
        .call(
            Method::PUT,
            "/api/v1/guardias/resumen",
            Some(DIRECTION),
            Some(json!({ "minute": 9 * 60 })),
        )
        .await;
    assert_eq!(summary.status, StatusCode::OK);
    assert_eq!(summary.body["summaryAt"], 540);
}

#[tokio::test]
async fn workers_and_agenda_are_scoped() {
    let app = TestApp::new().await;
    let office = app.get("/api/v1/trabajadores", OFFICE).await;
    assert_eq!(ids(&office), ["marcos", "elena"]);
    let marcos = app.get("/api/v1/trabajadores", MARCOS).await;
    assert_eq!(ids(&marcos), ["marcos"]);
    let channel = app.get("/api/v1/trabajadores", CHANNEL).await;
    assert_eq!(channel.status, StatusCode::FORBIDDEN);

    let agenda = app.get("/api/v1/agenda", ELENA).await;
    assert_eq!(agenda.status, StatusCode::OK);
    assert_eq!(agenda.body["days"].as_array().expect("días").len(), 3);
    let entries = agenda.body["entries"].as_array().expect("entradas");
    assert!(!entries.is_empty());
    assert!(entries.iter().all(|entry| entry["worker"] == "elena"));
}

#[tokio::test]
async fn demo_reset_depends_on_demo_mode() {
    let app = TestApp::new().await;
    app.action(NORMAL, OFFICE, json!({ "type": "reject" }))
        .await;
    let reset = app.post("/api/v1/demo/reinicio", OFFICE, json!({})).await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT);
    let normal = app.get(&format!("/api/v1/avisos/{NORMAL}"), OFFICE).await;
    assert_eq!(normal.body["phase"], "incoming");

    let production = TestApp::with(false, ProviderRegistry::builder().build()).await;
    let disabled = production
        .post("/api/v1/demo/reinicio", OFFICE, json!({}))
        .await;
    assert_eq!(disabled.status, StatusCode::NOT_FOUND);
    assert_eq!(disabled.body["error"]["code"], "disabled");
}
