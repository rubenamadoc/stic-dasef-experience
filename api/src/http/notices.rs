//! Endpoints de avisos: consulta, alta, acciones, historial, conversación y parte.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::dto::{
    ActionRequest, ConversationReply, CreateNoticeRequest, CustomerMessageRequest, HistoryView,
    ListResponse, MessageView, NoticeView, ReportView, known_worker,
};
use super::extract::ApiJson;
use crate::auth::Actor;
use crate::domain::machine::Action;
use crate::domain::model::{NoticeId, Preference};
use crate::error::ApiError;
use crate::service::{Snapshot, Visibility, visibility, visible_messages};
use crate::state::AppState;

fn require_office(actor: &Actor) -> Result<(), ApiError> {
    if *actor == Actor::Office {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

/// Comprueba que el actor puede ver el aviso; si no, responde 404 para no revelar que existe.
fn visible(
    snapshot: &Snapshot,
    id: &NoticeId,
    actor: &Actor,
    full: bool,
) -> Result<Visibility, ApiError> {
    let case = snapshot.workspace.case(id).ok_or(ApiError::NotFound)?;
    match visibility(actor, case, &snapshot.workspace, snapshot.now) {
        Visibility::Hidden => Err(ApiError::NotFound),
        Visibility::Claimable if full => Err(ApiError::NotFound),
        other => Ok(other),
    }
}

/// Traduce la petición a una acción del dominio, comprobando el rol.
///
/// El actor de las acciones de trabajador sale siempre del token.
fn authorize(actor: &Actor, request: ActionRequest) -> Result<Action, ApiError> {
    let office = |action: Action| require_office(actor).map(|()| action);
    let worker = || actor.worker().cloned().ok_or(ApiError::Forbidden);
    match request {
        ActionRequest::Accept => office(Action::Accept),
        ActionRequest::Reject => office(Action::Reject),
        ActionRequest::Call => office(Action::Call),
        ActionRequest::Approve => office(Action::Approve),
        ActionRequest::Return => office(Action::Return),
        ActionRequest::Retry => office(Action::Retry),
        ActionRequest::Reorganize => office(Action::Reorganize),
        ActionRequest::SimulateTimeout => office(Action::SimulateTimeout),
        ActionRequest::Duration { delta } => {
            require_office(actor)?;
            if delta % 15 != 0 || !(-105..=105).contains(&delta) || delta == 0 {
                return Err(ApiError::Validation(
                    "delta debe ser un múltiplo de 15 distinto de cero entre -105 y 105".to_owned(),
                ));
            }
            Ok(Action::Duration { delta })
        }
        ActionRequest::Worker { worker } => {
            require_office(actor)?;
            let preference = if worker.trim() == "auto" {
                Preference::Auto
            } else {
                Preference::Worker(known_worker(&worker)?)
            };
            Ok(Action::Worker { worker: preference })
        }
        ActionRequest::Modify { slot } => {
            require_office(actor)?;
            Ok(Action::Modify {
                slot: slot.validate()?,
            })
        }
        ActionRequest::Advance => Ok(Action::Advance { actor: worker()? }),
        ActionRequest::Close { report } => Ok(Action::Close {
            actor: worker()?,
            report: report.into(),
        }),
        ActionRequest::GuardReply { accepted } => Ok(Action::GuardReply {
            actor: worker()?,
            accepted,
        }),
        ActionRequest::Claim { worker: requested } => match actor {
            Actor::Worker(id) => match requested {
                Some(other) if other.trim() != id.as_str() => Err(ApiError::Forbidden),
                _ => Ok(Action::Claim { actor: id.clone() }),
            },
            Actor::Office => {
                let requested = requested.ok_or_else(|| {
                    ApiError::Validation(
                        "indica el trabajador al que se asigna el aviso".to_owned(),
                    )
                })?;
                Ok(Action::Claim {
                    actor: known_worker(&requested)?,
                })
            }
            _ => Err(ApiError::Forbidden),
        },
    }
}

/// `GET /api/v1/avisos`: avisos visibles para el actor.
pub async fn list(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<ListResponse<NoticeView>>, ApiError> {
    let snapshot = state.service().snapshot().await?;
    let ws = &snapshot.workspace;
    let items = ws
        .cases
        .iter()
        .filter(|case| visibility(&actor, case, ws, snapshot.now) != Visibility::Hidden)
        .map(|case| NoticeView::build(case, ws, snapshot.now, &actor))
        .collect();
    Ok(Json(ListResponse::new(items)))
}

/// `POST /api/v1/avisos`: registra un aviso (oficina).
pub async fn create(
    State(state): State<AppState>,
    actor: Actor,
    ApiJson(request): ApiJson<CreateNoticeRequest>,
) -> Result<(StatusCode, Json<NoticeView>), ApiError> {
    require_office(&actor)?;
    let notice = request.validate()?;
    let outcome = state.service().create(notice).await?;
    let ws = &outcome.snapshot.workspace;
    tracing::info!(notice = %outcome.change.case.notice.id, "aviso registrado");
    Ok((
        StatusCode::CREATED,
        Json(NoticeView::build(
            &outcome.change.case,
            ws,
            outcome.snapshot.now,
            &actor,
        )),
    ))
}

/// `GET /api/v1/avisos/{id}`: detalle de un aviso.
pub async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<NoticeView>, ApiError> {
    let id = NoticeId(id);
    let snapshot = state.service().snapshot().await?;
    visible(&snapshot, &id, &actor, false)?;
    let case = snapshot.workspace.case(&id).ok_or(ApiError::NotFound)?;
    Ok(Json(NoticeView::build(
        case,
        &snapshot.workspace,
        snapshot.now,
        &actor,
    )))
}

/// `POST /api/v1/avisos/{id}/acciones`: aplica una acción de la máquina de estados.
pub async fn act(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<ActionRequest>,
) -> Result<Json<NoticeView>, ApiError> {
    let id = NoticeId(id);
    let action = authorize(&actor, request)?;
    if actor.worker().is_some() {
        let snapshot = state.service().snapshot().await?;
        visible(&snapshot, &id, &actor, false)?;
    }
    let outcome = state.service().act(&id, action).await?;
    tracing::info!(notice = %id, phase = outcome.change.case.state.phase.as_str(), "acción aplicada");
    Ok(Json(NoticeView::build(
        &outcome.change.case,
        &outcome.snapshot.workspace,
        outcome.snapshot.now,
        &actor,
    )))
}

/// `GET /api/v1/avisos/{id}/historial`.
pub async fn history(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<ListResponse<HistoryView>>, ApiError> {
    let id = NoticeId(id);
    let snapshot = state.service().snapshot().await?;
    visible(&snapshot, &id, &actor, true)?;
    let entries = state.service().history(&id).await?;
    Ok(Json(ListResponse::new(
        entries.iter().map(HistoryView::from).collect(),
    )))
}

/// `GET /api/v1/avisos/{id}/conversacion`.
pub async fn conversation(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<ListResponse<MessageView>>, ApiError> {
    let id = NoticeId(id);
    let snapshot = state.service().snapshot().await?;
    visible(&snapshot, &id, &actor, true)?;
    let messages = visible_messages(&actor, state.service().messages(&id).await?);
    Ok(Json(ListResponse::new(
        messages.iter().map(MessageView::from).collect(),
    )))
}

/// `POST /api/v1/avisos/{id}/conversacion`: mensaje del cliente para el chatbot.
///
/// Lo envía el canal de mensajería (o oficina, desde el simulador de la demo).
pub async fn customer_message(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<CustomerMessageRequest>,
) -> Result<Json<ConversationReply>, ApiError> {
    if !matches!(actor, Actor::Channel | Actor::Office) {
        return Err(ApiError::Forbidden);
    }
    if request.text.chars().count() > 1000 {
        return Err(ApiError::Validation(
            "el mensaje admite como máximo 1000 caracteres".to_owned(),
        ));
    }
    let id = NoticeId(id);
    let outcome = state.service().customer_message(&id, &request.text).await?;
    Ok(Json(ConversationReply {
        notice: NoticeView::build(
            &outcome.change.case,
            &outcome.snapshot.workspace,
            outcome.snapshot.now,
            &actor,
        ),
        messages: outcome
            .change
            .messages
            .iter()
            .map(MessageView::from)
            .collect(),
    }))
}

/// `GET /api/v1/avisos/{id}/parte`: parte completo con fotos y firma.
pub async fn report(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<String>,
) -> Result<Json<ReportView>, ApiError> {
    let id = NoticeId(id);
    if actor == Actor::Channel {
        return Err(ApiError::Forbidden);
    }
    let snapshot = state.service().snapshot().await?;
    visible(&snapshot, &id, &actor, true)?;
    let (closed_by, report) = state
        .service()
        .report(&id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(ReportView { closed_by, report }))
}
