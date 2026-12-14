//! Planificador en segundo plano.
//!
//! El frontal aplicaba el paso del tiempo con un temporizador en cada pestaña
//! abierta. En la API lo hace esta tarea: registra plazos vencidos, pasa la
//! guardia al relevo cuando no hay respuesta, escala por riesgo y envía el
//! resumen de guardia aunque nadie tenga la aplicación abierta.

use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::service::NoticeService;

/// Arranca el planificador. Se detiene cuando `shutdown` cambia a `true`.
pub fn spawn(
    service: NoticeService,
    every: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(every);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => match service.tick().await {
                    Ok(0) => {}
                    Ok(changed) => tracing::info!(changed, "plazos y guardias actualizados"),
                    Err(error) => tracing::warn!(%error, "no se pudo aplicar el paso del tiempo"),
                },
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        tracing::info!("planificador detenido");
                        break;
                    }
                }
            }
        }
    })
}
