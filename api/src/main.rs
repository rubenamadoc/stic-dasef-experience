//! Binario de la API de DASEF Experience.
#![forbid(unsafe_code)]

use std::sync::Arc;

use anyhow::Context;
use dasef_api::auth::Authenticator;
use dasef_api::clock::SystemClock;
use dasef_api::config::Config;
use dasef_api::domain::chat::RuleBasedChat;
use dasef_api::http::{self, HttpOptions};
use dasef_api::integrations::ProviderRegistry;
use dasef_api::service::NoticeService;
use dasef_api::state::{AppState, StateParts};
use dasef_api::store::{PgStore, Store};
use dasef_api::{scheduler, telemetry};
use secrecy::ExposeSecret;
use tokio::net::TcpListener;
use tokio::sync::watch;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // El fichero `.env` es opcional: en despliegue la configuración llega por entorno.
    let _ = dotenvy::dotenv();
    let config = Config::from_env().context("configuración no válida")?;
    telemetry::init(config.log_format).context("no se pudieron iniciar las trazas")?;

    let pg = PgStore::connect(
        config.database_url.expose_secret(),
        config.database_max_connections,
    )
    .await
    .context("no se pudo conectar con PostgreSQL")?;
    pg.migrate()
        .await
        .context("no se pudieron aplicar las migraciones")?;

    let chat = RuleBasedChat::new().context("no se pudo preparar el chatbot")?;
    let service = NoticeService::new(
        Store::Postgres(pg),
        Arc::new(SystemClock),
        config.timezone,
        Arc::new(chat),
    );
    if service
        .initialize(config.demo_mode)
        .await
        .context("no se pudo inicializar el espacio de trabajo")?
    {
        tracing::info!(demo = config.demo_mode, "espacio de trabajo inicializado");
    }

    let providers = ProviderRegistry::from_config(&config.integrations)
        .context("configuración de integraciones no válida")?;
    tracing::info!(
        providers = providers.all().count(),
        "integraciones registradas"
    );

    let state = AppState::new(StateParts {
        service: service.clone(),
        auth: Authenticator::new(config.tokens),
        providers,
        demo_mode: config.demo_mode,
        integrations_rate_per_minute: config.integrations.rate_limit_per_minute,
        integrations_timeout: config.integrations.route_timeout,
    });
    let app = http::router(
        state,
        HttpOptions {
            request_timeout: config.request_timeout,
            cors_origins: config.cors_origins,
            body_limit_bytes: config.body_limit_bytes,
        },
    );

    let (stop, stopped) = watch::channel(false);
    let ticker = scheduler::spawn(service, config.scheduler_interval, stopped);

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("no se pudo escuchar en {}", config.bind))?;
    tracing::info!(address = %config.bind, "API escuchando");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("el servidor HTTP terminó con error")?;

    let _ = stop.send(true);
    ticker.await.context("el planificador terminó con error")?;
    tracing::info!("API detenida");
    Ok(())
}

/// Espera Ctrl+C o, en Unix, SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::warn!(%error, "no se pudo escuchar Ctrl+C");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::warn!(%error, "no se pudo escuchar SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("cerrando la API");
}
