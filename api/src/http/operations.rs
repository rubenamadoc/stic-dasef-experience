//! Endpoints de operativa: alertas, trabajadores, agenda, guardias y demo.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

use super::dto::{
    AgendaEntryView, AgendaView, AlertView, DayView, ListResponse, SummaryTimeRequest, WorkerView,
    worker_status_text,
};
use super::extract::ApiJson;
use crate::auth::Actor;
use crate::domain::alerts::alerts as compute_alerts;
use crate::domain::catalog::{self, DAYS};
use crate::domain::field::worker_status;
use crate::domain::model::{GuardSettings, WorkerId};
use crate::domain::planning::calendar;
use crate::error::ApiError;
use crate::service::{Visibility, visibility};
use crate::state::AppState;

/// `GET /api/v1/alertas`: alertas de los avisos visibles, por gravedad.
pub async fn alerts(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<ListResponse<AlertView>>, ApiError> {
    let snapshot = state.service().snapshot().await?;
    let ws = &snapshot.workspace;
    let visible = ws
        .cases
        .iter()
        .filter(|case| visibility(&actor, case, ws, snapshot.now) == Visibility::Full);
    let items = compute_alerts(visible, ws, snapshot.now)
        .iter()
        .map(AlertView::from)
        .collect();
    Ok(Json(ListResponse::new(items)))
}

/// `GET /api/v1/trabajadores`: trabajadores y su estado (cada trabajador solo se ve a sí mismo).
pub async fn workers(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<ListResponse<WorkerView>>, ApiError> {
    if actor == Actor::Channel {
        return Err(ApiError::Forbidden);
    }
    let snapshot = state.service().snapshot().await?;
    let items = catalog::workers()
        .iter()
        .filter(|worker| actor.worker().is_none_or(|id| id.as_str() == worker.id))
        .map(|worker| WorkerView {
            id: worker.id,
            name: worker.name,
            initials: worker.initials,
            role: worker.role,
            skills: worker.skills,
            permissions: worker.permissions,
            status: worker_status_text(worker_status(
                &snapshot.workspace,
                &WorkerId::new(worker.id),
                snapshot.now,
            )),
        })
        .collect();
    Ok(Json(ListResponse::new(items)))
}

/// `GET /api/v1/agenda`: visitas y citas de la ventana de agenda.
pub async fn agenda(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<AgendaView>, ApiError> {
    if actor == Actor::Channel {
        return Err(ApiError::Forbidden);
    }
    let snapshot = state.service().snapshot().await?;
    let entries = calendar(&snapshot.workspace, None, false)
        .into_iter()
        .filter(|entry| actor.worker().is_none_or(|id| *id == entry.worker))
        .map(|entry| AgendaEntryView {
            id: entry.id,
            worker: entry.worker,
            day: entry.day,
            start: entry.start,
            duration: entry.duration,
            area: entry.area,
            movable: entry.movable,
        })
        .collect();
    let days = DAYS
        .iter()
        .zip(0u8..)
        .map(|(day, index)| DayView {
            index,
            date: day.date,
            label: day.label,
            short: day.short,
        })
        .collect();
    Ok(Json(AgendaView { days, entries }))
}

/// `GET /api/v1/guardias/configuracion`.
pub async fn guard_settings(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<GuardSettings>, ApiError> {
    if !actor.sees_everything() {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(state.service().snapshot().await?.workspace.guard))
}

/// `PUT /api/v1/guardias/configuracion` (oficina).
pub async fn configure_guard(
    State(state): State<AppState>,
    actor: Actor,
    ApiJson(settings): ApiJson<GuardSettings>,
) -> Result<Json<GuardSettings>, ApiError> {
    if actor != Actor::Office {
        return Err(ApiError::Forbidden);
    }
    let snapshot = state.service().configure_guard(settings).await?;
    tracing::info!("configuración de guardia actualizada");
    Ok(Json(snapshot.workspace.guard))
}

/// `PUT /api/v1/guardias/resumen` (oficina o dirección).
pub async fn summary_time(
    State(state): State<AppState>,
    actor: Actor,
    ApiJson(request): ApiJson<SummaryTimeRequest>,
) -> Result<Json<GuardSettings>, ApiError> {
    if !actor.sees_everything() {
        return Err(ApiError::Forbidden);
    }
    let snapshot = state.service().set_summary_time(request.minute).await?;
    Ok(Json(snapshot.workspace.guard))
}

/// `POST /api/v1/demo/reinicio`: vuelve a los cinco avisos iniciales (solo con `DEMO_MODE`).
pub async fn reset_demo(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<StatusCode, ApiError> {
    if !state.demo_mode() {
        return Err(ApiError::Disabled(
            "el reinicio solo está disponible en modo demostración",
        ));
    }
    if actor != Actor::Office {
        return Err(ApiError::Forbidden);
    }
    state.service().reset_demo().await?;
    tracing::info!("demostración reiniciada");
    Ok(StatusCode::NO_CONTENT)
}
