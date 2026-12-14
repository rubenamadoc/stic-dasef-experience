//! Tests de la capa de integración contra un proveedor simulado con wiremock.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use dasef_api::auth::{Actor, Authenticator};
use dasef_api::clock::ManualClock;
use dasef_api::domain::chat::RuleBasedChat;
use dasef_api::http::{self, HttpOptions};
use dasef_api::integrations::client::{BreakerSettings, HttpClient, HttpSettings};
use dasef_api::integrations::config::{AuthConfig, IntegrationsConfig};
use dasef_api::integrations::providers::RestInsurer;
use dasef_api::integrations::{
    CallContext, ClaimReference, ExternalProvider, IntegrationError, ProviderId, ProviderRegistry,
};
use dasef_api::service::NoticeService;
use dasef_api::state::{AppState, StateParts};
use dasef_api::store::{MemoryStore, Store};
use http_body_util::BodyExt;
use reqwest::Method;
use secrecy::SecretString;
use serde_json::{Value, json};
use tower::ServiceExt;
use url::Url;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const OFFICE: &str = "test-oficina-000000000000000001";
const MARCOS: &str = "test-marcos-0000000000000000001";
const REFERENCE: &str = "HZ-2026-1001";

fn settings() -> HttpSettings {
    HttpSettings {
        connect_timeout: Duration::from_millis(500),
        request_timeout: Duration::from_millis(500),
        max_retries: 2,
        retry_base_delay: Duration::from_millis(5),
        retry_max_delay: Duration::from_millis(20),
        rate_limit_per_second: None,
        breaker: None,
    }
}

fn base_url(server: &MockServer) -> Url {
    Url::parse(&format!("{}/", server.uri())).expect("URL del simulador")
}

fn insurer(server: &MockServer, auth: AuthConfig, settings: HttpSettings) -> RestInsurer {
    RestInsurer::new(
        ProviderId::parse("horizonte").expect("id válido"),
        base_url(server),
        auth,
        HttpClient::new(settings).expect("cliente HTTP"),
    )
}

fn upstream_claim() -> Value {
    json!({
        "reference": REFERENCE,
        "insurer": "Aseguradora de pruebas",
        "policyholder": { "name": "Cliente de ejemplo", "phone": "600 000 482" },
        "address": "C/ de Ejemplo, 24",
        "area": "Valencia",
        "title": "Filtración de agua",
        "description": "Datos ficticios: humedad bajo el fregadero.",
        "priority": "normal",
        "reportedAt": "2026-12-14T08:30:00Z"
    })
}

fn claim_path() -> String {
    format!("/claims/{REFERENCE}")
}

async fn fetch(
    provider: &RestInsurer,
) -> Result<dasef_api::integrations::ExternalClaim, IntegrationError> {
    let reference = ClaimReference::parse(REFERENCE).expect("referencia válida");
    provider
        .insurer()
        .expect("capacidad de aseguradora")
        .claim(&CallContext::default(), &reference)
        .await
}

#[tokio::test]
async fn claim_is_mapped_to_our_dto() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(upstream_claim()))
        .expect(1)
        .mount(&server)
        .await;
    let claim = fetch(&insurer(&server, AuthConfig::None, settings()))
        .await
        .expect("siniestro");
    assert_eq!(claim.reference, REFERENCE);
    assert_eq!(claim.customer, "Cliente de ejemplo");
    assert_eq!(claim.provider.as_str(), "horizonte");
}

#[tokio::test]
async fn slow_provider_times_out() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(upstream_claim())
                .set_delay(Duration::from_secs(2)),
        )
        .mount(&server)
        .await;
    let provider = insurer(
        &server,
        AuthConfig::None,
        HttpSettings {
            request_timeout: Duration::from_millis(100),
            max_retries: 0,
            ..settings()
        },
    );
    let error = fetch(&provider).await.expect_err("timeout");
    assert!(matches!(error, IntegrationError::Timeout), "{error:?}");
    assert_eq!(error.status(), StatusCode::GATEWAY_TIMEOUT);
}

#[tokio::test]
async fn server_errors_are_retried_then_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(500).set_body_string("stack trace interno"))
        // Un intento más los dos reintentos configurados.
        .expect(3)
        .mount(&server)
        .await;
    let error = fetch(&insurer(&server, AuthConfig::None, settings()))
        .await
        .expect_err("error del proveedor");
    assert!(
        matches!(error, IntegrationError::UpstreamStatus(500)),
        "{error:?}"
    );
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn transient_failure_recovers_on_retry() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(upstream_claim()))
        .expect(1)
        .mount(&server)
        .await;
    let claim = fetch(&insurer(&server, AuthConfig::None, settings()))
        .await
        .expect("recupera tras reintentar");
    assert_eq!(claim.reference, REFERENCE);
}

#[tokio::test]
async fn malformed_or_inconsistent_responses_are_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/claims/HZ-2026-0001"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"reference\":"))
        .mount(&server)
        .await;
    let mut wrong_reference = upstream_claim();
    wrong_reference["reference"] = json!("OTRO-2026-0001");
    Mock::given(method("GET"))
        .and(path("/claims/HZ-2026-0002"))
        .respond_with(ResponseTemplate::new(200).set_body_json(wrong_reference))
        .mount(&server)
        .await;
    let mut bad_phone = upstream_claim();
    bad_phone["reference"] = json!("HZ-2026-0003");
    bad_phone["policyholder"]["phone"] = json!("<script>");
    Mock::given(method("GET"))
        .and(path("/claims/HZ-2026-0003"))
        .respond_with(ResponseTemplate::new(200).set_body_json(bad_phone))
        .mount(&server)
        .await;

    let provider = insurer(&server, AuthConfig::None, settings());
    let claims = provider.insurer().expect("capacidad de aseguradora");
    for reference in ["HZ-2026-0001", "HZ-2026-0002", "HZ-2026-0003"] {
        let reference = ClaimReference::parse(reference).expect("referencia válida");
        let error = claims
            .claim(&CallContext::default(), &reference)
            .await
            .expect_err("respuesta rechazada");
        assert!(
            matches!(error, IntegrationError::InvalidResponse(_)),
            "{error:?}"
        );
        assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
    }
}

#[tokio::test]
async fn rate_limited_by_provider() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .expect(1)
        .mount(&server)
        .await;
    let provider = insurer(
        &server,
        AuthConfig::None,
        HttpSettings {
            max_retries: 0,
            ..settings()
        },
    );
    let error = fetch(&provider).await.expect_err("límite del proveedor");
    assert!(
        matches!(error, IntegrationError::RateLimited { retry_after: Some(delay) } if delay == Duration::from_secs(7)),
        "{error:?}"
    );
}

#[tokio::test]
async fn api_key_is_sent_in_the_configured_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .and(header("x-api-key", "clave-de-prueba"))
        .respond_with(ResponseTemplate::new(200).set_body_json(upstream_claim()))
        .expect(1)
        .mount(&server)
        .await;
    let auth = AuthConfig::ApiKey {
        header: "x-api-key".parse().expect("cabecera"),
        key: SecretString::from("clave-de-prueba".to_owned()),
    };
    fetch(&insurer(&server, auth, settings()))
        .await
        .expect("autenticado con clave");
}

#[tokio::test]
async fn oauth2_token_is_requested_once_and_cached() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=client_credentials"))
        .and(body_string_contains("client_id=dasef-demo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "token-de-prueba",
            "token_type": "Bearer",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .and(header("authorization", "Bearer token-de-prueba"))
        .respond_with(ResponseTemplate::new(200).set_body_json(upstream_claim()))
        .expect(2)
        .mount(&server)
        .await;
    let auth = AuthConfig::OAuth2 {
        token_url: Url::parse(&format!("{}/oauth/token", server.uri())).expect("URL"),
        client_id: "dasef-demo".to_owned(),
        client_secret: SecretString::from("secreto-de-prueba".to_owned()),
        scope: None,
    };
    let provider = insurer(&server, auth, settings());
    fetch(&provider).await.expect("primera llamada");
    fetch(&provider)
        .await
        .expect("segunda llamada con token en caché");
}

#[tokio::test]
async fn rejected_credentials_are_an_authentication_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let error = fetch(&insurer(&server, AuthConfig::None, settings()))
        .await
        .expect_err("credenciales rechazadas");
    assert!(
        matches!(error, IntegrationError::Authentication),
        "{error:?}"
    );
}

#[tokio::test]
async fn non_idempotent_requests_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/claims"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let client = HttpClient::new(settings()).expect("cliente HTTP");
    let url = base_url(&server).join("claims").expect("URL");
    let request = client
        .request(Method::POST, url)
        .body("{}")
        .build()
        .expect("petición");
    let response = client.send(request).await.expect("respuesta");
    assert_eq!(
        response.status(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn circuit_breaker_stops_calling_a_failing_provider() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(ResponseTemplate::new(502))
        .expect(2)
        .mount(&server)
        .await;
    let provider = insurer(
        &server,
        AuthConfig::None,
        HttpSettings {
            max_retries: 0,
            breaker: Some(BreakerSettings {
                failure_threshold: 2,
                open_for: Duration::from_secs(60),
            }),
            ..settings()
        },
    );
    for _ in 0..2 {
        let error = fetch(&provider).await.expect_err("fallo del proveedor");
        assert!(
            matches!(error, IntegrationError::UpstreamStatus(502)),
            "{error:?}"
        );
    }
    let error = fetch(&provider).await.expect_err("circuito abierto");
    assert!(matches!(error, IntegrationError::CircuitOpen), "{error:?}");
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn health_check_calls_the_health_endpoint() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    insurer(&server, AuthConfig::None, settings())
        .health_check(&CallContext::default())
        .await
        .expect("proveedor operativo");
}

// ---------------------------------------------------------------------------
// Extremo a extremo: configuración por entorno → registro → rutas de la API
// ---------------------------------------------------------------------------

async fn app(server: &MockServer, rate_per_minute: u32) -> axum::Router {
    let uri = server.uri();
    let lookup = move |key: &str| -> Option<String> {
        match key {
            "INTEGRATIONS" => Some("demo,horizonte".to_owned()),
            "INTEGRATION_DEMO_KIND" => Some("mock".to_owned()),
            "INTEGRATION_HORIZONTE_KIND" => Some("rest".to_owned()),
            "INTEGRATION_HORIZONTE_BASE_URL" => Some(uri.clone()),
            "INTEGRATION_HORIZONTE_MAX_RETRIES" => Some("0".to_owned()),
            "INTEGRATION_HORIZONTE_REQUEST_TIMEOUT_MS" => Some("200".to_owned()),
            _ => None,
        }
    };
    let config = IntegrationsConfig::from_lookup(&lookup).expect("configuración válida");
    let providers = ProviderRegistry::from_config(&config).expect("registro");

    let service = NoticeService::new(
        Store::Memory(MemoryStore::new()),
        Arc::new(ManualClock::new(1_800_000_000_000)),
        chrono_tz::Europe::Madrid,
        Arc::new(RuleBasedChat::new().expect("reglas válidas")),
    );
    service.initialize(true).await.expect("inicializar");
    let token = |actor: &str, token: &str| {
        (
            Actor::parse(actor).expect("actor"),
            SecretString::from(token.to_owned()),
        )
    };
    let state = AppState::new(StateParts {
        service,
        auth: Authenticator::new(vec![token("oficina", OFFICE), token("marcos", MARCOS)]),
        providers,
        demo_mode: true,
        integrations_rate_per_minute: rate_per_minute,
        integrations_timeout: config.route_timeout,
    });
    http::router(state, HttpOptions::default())
}

async fn get(
    app: &axum::Router,
    uri: &str,
    token: &str,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let request = Request::builder()
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .expect("petición");
    let response = app.clone().oneshot(request).await.expect("respuesta");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("cuerpo")
        .to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, body)
}

#[tokio::test]
async fn routes_expose_typed_claims() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .and(header("accept", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(upstream_claim()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/claims/HZ-2026-0500"))
        .respond_with(ResponseTemplate::new(500).set_body_string("ORA-00942: detalle interno"))
        .mount(&server)
        .await;
    let app = app(&server, 60).await;

    let (status, _, body) = get(&app, "/api/v1/integraciones", OFFICE).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["id"], "demo");
    assert_eq!(body["items"][1]["kind"], "rest");

    let (status, _, body) = get(
        &app,
        "/api/v1/aseguradoras/demo/siniestros/DEMO-2026-1001",
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["provider"], "demo");

    let (status, _, body) = get(
        &app,
        &format!("/api/v1/aseguradoras/horizonte/siniestros/{REFERENCE}"),
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["customer"], "Cliente de ejemplo");
    assert_eq!(body["reportedAt"], "2026-12-14T08:30:00Z");

    let (status, _, body) = get(
        &app,
        "/api/v1/aseguradoras/horizonte/siniestros/HZ-2026-0500",
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"]["code"], "upstream_error");
    assert!(
        !body.to_string().contains("ORA-00942"),
        "no se filtra el detalle del proveedor"
    );

    let (status, _, body) = get(
        &app,
        "/api/v1/aseguradoras/nadie/siniestros/DEMO-2026-1001",
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "unknown_provider");

    let (status, _, _) = get(
        &app,
        "/api/v1/aseguradoras/demo/siniestros/mal_formada",
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _, _) = get(
        &app,
        "/api/v1/aseguradoras/demo/siniestros/DEMO-2026-1001",
        MARCOS,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn routes_translate_provider_timeouts() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(claim_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(upstream_claim())
                .set_delay(Duration::from_secs(2)),
        )
        .mount(&server)
        .await;
    let app = app(&server, 60).await;
    let (status, _, body) = get(
        &app,
        &format!("/api/v1/aseguradoras/horizonte/siniestros/{REFERENCE}"),
        OFFICE,
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(body["error"]["code"], "upstream_timeout");
}

#[tokio::test]
async fn routes_are_rate_limited_per_actor() {
    let server = MockServer::start().await;
    let app = app(&server, 2).await;
    for _ in 0..2 {
        let (status, _, _) = get(&app, "/api/v1/integraciones", OFFICE).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, body) = get(&app, "/api/v1/integraciones", OFFICE).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(headers.contains_key("retry-after"));

    // El límite es por actor: otro actor no se ve afectado.
    let (status, _, _) = get(&app, "/api/v1/integraciones", MARCOS).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
