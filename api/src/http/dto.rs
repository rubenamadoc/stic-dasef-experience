//! DTOs del contrato público de la API.
//!
//! Los nombres de campos y los valores de fases y tipos siguen los del frontal
//! (`camelCase`, `incoming`, `awaitGuard`, `diy`...) para que conectarlo sea
//! directo. Los instantes se exponen en RFC 3339 (UTC).

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::auth::Actor;
use crate::domain::alerts::{Alert, AlertKind, Severity};
use crate::domain::catalog::{self, DAYS, DURATIONS, worker_name};
use crate::domain::field::{self, can_claim};
use crate::domain::machine::{deadline, next_step, service_risk, suggested};
use crate::domain::model::{
    Case, HistoryEntry, Message, Millis, Notice, NoticeId, NoticeType, Phase, Photo, Point,
    ReportSummary, Sender, Skill, Slot, WorkReport, WorkerId, Workspace,
};
use crate::error::ApiError;

/// Respuesta de listado.
#[derive(Debug, Serialize)]
pub struct ListResponse<T> {
    /// Elementos.
    pub items: Vec<T>,
}

impl<T> ListResponse<T> {
    /// Envuelve los elementos.
    pub fn new(items: Vec<T>) -> Self {
        Self { items }
    }
}

/// Convierte milisegundos a fecha UTC.
pub fn timestamp(at: Millis) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(at).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

fn optional(at: Option<Millis>) -> Option<DateTime<Utc>> {
    at.map(timestamp)
}

/// Franja de agenda.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    /// Índice del día en la ventana de agenda.
    pub day: u8,
    /// Fecha ISO 8601 del día.
    pub date: &'static str,
    /// Etiqueta del día.
    pub day_label: &'static str,
    /// Minuto de inicio.
    pub start: i64,
    /// Hora de inicio `HH:MM`.
    pub start_time: String,
    /// Duración en minutos.
    pub duration: i64,
    /// Trabajador.
    pub worker: WorkerId,
    /// Nombre del trabajador.
    pub worker_name: String,
}

impl From<&Slot> for SlotView {
    fn from(slot: &Slot) -> Self {
        let day = DAYS.get(usize::from(slot.day));
        Self {
            day: slot.day,
            date: day.map_or("", |day| day.date),
            day_label: catalog::day_label(slot.day),
            start: slot.start,
            start_time: catalog::time_text(slot.start),
            duration: slot.duration,
            worker: slot.worker.clone(),
            worker_name: worker_name(&slot.worker),
        }
    }
}

/// Visita desplazada por un plan prioritario.
#[derive(Debug, Serialize)]
pub struct MoveView {
    /// Visita.
    pub id: String,
    /// Nueva franja.
    pub to: SlotView,
}

/// Plan prioritario.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    /// Franja de llegada.
    pub slot: SlotView,
    /// Minutos de desplazamiento.
    pub travel_minutes: f64,
    /// Cambio de agenda asociado.
    #[serde(rename = "move")]
    pub relocation: Option<MoveView>,
}

/// Siguiente paso del trabajador.
#[derive(Debug, Serialize)]
pub struct NextStepView {
    /// Fase a la que se avanza.
    pub phase: Phase,
    /// Texto de la acción.
    pub label: &'static str,
}

/// Aviso con su estado y datos derivados.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeView {
    /// Identificador.
    pub id: NoticeId,
    /// Tipo.
    pub notice_type: NoticeType,
    /// Nombre del tipo.
    pub type_label: &'static str,
    /// Origen.
    pub origin: String,
    /// Cliente.
    pub customer: String,
    /// Dirección.
    pub address: String,
    /// Zona.
    pub area: String,
    /// Teléfono.
    pub phone: String,
    /// Título.
    pub title: String,
    /// Descripción.
    pub description: String,
    /// Ubicación en el mapa de la demo.
    pub location: Point,
    /// Especialidad.
    pub skill: Skill,
    /// Nombre de la especialidad.
    pub skill_label: &'static str,
    /// Fase.
    pub phase: Phase,
    /// Etiqueta de la fase.
    pub phase_label: &'static str,
    /// Duración estimada.
    pub duration: i64,
    /// Preferencia de trabajador (`auto` o identificador).
    pub worker_preference: String,
    /// Franja propuesta.
    pub offer: Option<SlotView>,
    /// Cita confirmada.
    pub appointment: Option<SlotView>,
    /// Plan prioritario.
    pub plan: Option<PlanView>,
    /// Llamadas registradas.
    pub calls: u32,
    /// Recepción.
    pub received_at: DateTime<Utc>,
    /// Plazo (urgentes y guardias).
    pub deadline: Option<DateTime<Utc>>,
    /// Riesgo de incumplir el plazo.
    pub at_risk: bool,
    /// Trabajador de guardia solicitado.
    pub guard_worker: Option<WorkerId>,
    /// Límite de respuesta de la guardia.
    pub response_by: Option<DateTime<Utc>>,
    /// Trabajadores de guardia consultados.
    pub tried: Vec<WorkerId>,
    /// Reserva del trabajador.
    pub reserved_by: Option<WorkerId>,
    /// Aceptación.
    pub accepted_at: Option<DateTime<Utc>>,
    /// Asignación.
    pub assigned_at: Option<DateTime<Utc>>,
    /// Salida.
    pub departed_at: Option<DateTime<Utc>>,
    /// Llegada.
    pub arrived_at: Option<DateTime<Utc>>,
    /// Inicio del trabajo.
    pub work_started_at: Option<DateTime<Utc>>,
    /// Fin del trabajo.
    pub work_ended_at: Option<DateTime<Utc>>,
    /// Cierre.
    pub closed_at: Option<DateTime<Utc>>,
    /// Resumen del parte.
    pub report: Option<ReportSummary>,
    /// Resumen de guardia programado.
    pub summary_due_at: Option<DateTime<Utc>>,
    /// Resumen de guardia enviado.
    pub summary_sent_at: Option<DateTime<Utc>>,
    /// Siguiente paso del trabajador.
    pub next_step: Option<NextStepView>,
    /// Franja sugerida (solo oficina).
    pub suggested: Option<SlotView>,
    /// El trabajador que consulta puede cogerlo.
    pub claimable: bool,
}

impl NoticeView {
    /// Construye la vista para el actor.
    pub fn build(case: &Case, ws: &Workspace, now: Millis, actor: &Actor) -> Self {
        let (notice, state) = (&case.notice, &case.state);
        let office_suggestion = matches!(actor, Actor::Office)
            && matches!(
                state.phase,
                Phase::Incoming | Phase::Negotiating | Phase::Routing
            );
        Self {
            id: notice.id.clone(),
            notice_type: notice.notice_type,
            type_label: notice.notice_type.label(),
            origin: notice.origin.clone(),
            customer: notice.customer.clone(),
            address: notice.address.clone(),
            area: notice.area.clone(),
            phone: notice.phone.clone(),
            title: notice.title.clone(),
            description: notice.description.clone(),
            location: notice.location,
            skill: notice.skill,
            skill_label: notice.skill.label(),
            phase: state.phase,
            phase_label: state.phase.label(),
            duration: state.duration,
            worker_preference: state.worker.clone().into(),
            offer: state.offer.as_ref().map(SlotView::from),
            appointment: state.appointment.as_ref().map(SlotView::from),
            plan: state.plan.as_ref().map(|plan| PlanView {
                slot: SlotView::from(&plan.slot),
                travel_minutes: plan.travel,
                relocation: plan.relocation.as_ref().map(|relocation| MoveView {
                    id: relocation.id.clone(),
                    to: SlotView::from(&relocation.to),
                }),
            }),
            calls: state.calls,
            received_at: timestamp(state.received_at),
            deadline: optional(deadline(notice, state)),
            at_risk: service_risk(case, ws, now),
            guard_worker: state.guard_worker.clone(),
            response_by: optional(state.response_by),
            tried: state.tried.clone(),
            reserved_by: state.reserved_by.clone(),
            accepted_at: optional(state.accepted_at),
            assigned_at: optional(state.assigned_at),
            departed_at: optional(state.departed_at),
            arrived_at: optional(state.arrived_at),
            work_started_at: optional(state.work_started_at),
            work_ended_at: optional(state.work_ended_at),
            closed_at: optional(state.closed_at),
            report: state.report.clone(),
            summary_due_at: optional(state.summary_due_at),
            summary_sent_at: optional(state.summary_sent_at),
            next_step: next_step(state).map(|(phase, label)| NextStepView { phase, label }),
            suggested: office_suggestion
                .then(|| suggested(case, ws, now))
                .flatten()
                .as_ref()
                .map(SlotView::from),
            claimable: actor
                .worker()
                .is_some_and(|worker| can_claim(ws, state, notice, worker, now)),
        }
    }
}

/// Tarjeta de aproximación.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardView {
    /// Posición del trabajador.
    pub from: Point,
    /// Distancia en km.
    pub km: f64,
    /// Trayecto en minutos.
    pub eta_minutes: i64,
    /// Duración de la intervención.
    pub duration: i64,
    /// Instante.
    pub at: DateTime<Utc>,
}

/// Mensaje de la conversación.
#[derive(Debug, Serialize)]
pub struct MessageView {
    /// Instante.
    pub at: DateTime<Utc>,
    /// Emisor.
    pub from: Sender,
    /// Texto.
    pub text: String,
    /// Destinatario.
    pub to: Option<WorkerId>,
    /// Tarjeta adjunta.
    pub card: Option<CardView>,
}

impl From<&Message> for MessageView {
    fn from(message: &Message) -> Self {
        Self {
            at: timestamp(message.at),
            from: message.from,
            text: message.text.clone(),
            to: message.to.clone(),
            card: message.card.as_ref().map(|card| CardView {
                from: card.from,
                km: card.km,
                eta_minutes: card.eta,
                duration: card.duration,
                at: timestamp(card.at),
            }),
        }
    }
}

/// Entrada de historial.
#[derive(Debug, Serialize)]
pub struct HistoryView {
    /// Instante.
    pub at: DateTime<Utc>,
    /// Descripción.
    pub text: String,
}

impl From<&HistoryEntry> for HistoryView {
    fn from(entry: &HistoryEntry) -> Self {
        Self {
            at: timestamp(entry.at),
            text: entry.text.clone(),
        }
    }
}

/// Parte completo.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportView {
    /// Trabajador que lo cerró.
    pub closed_by: WorkerId,
    /// Contenido del parte.
    #[serde(flatten)]
    pub report: WorkReport,
}

/// Respuesta a un mensaje del cliente.
#[derive(Debug, Serialize)]
pub struct ConversationReply {
    /// Aviso actualizado.
    pub notice: NoticeView,
    /// Mensajes nuevos (el del cliente y la respuesta del asistente).
    pub messages: Vec<MessageView>,
}

/// Alerta.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertView {
    /// Tipo.
    pub kind: AlertKind,
    /// Gravedad.
    pub severity: Severity,
    /// Título.
    pub title: String,
    /// Aviso.
    pub notice_id: NoticeId,
    /// Tipo de aviso.
    pub notice_type: NoticeType,
    /// Título del aviso.
    pub notice_title: String,
    /// Fase del aviso.
    pub phase: Phase,
    /// Instante límite relacionado.
    pub due_at: Option<DateTime<Utc>>,
}

impl From<&Alert> for AlertView {
    fn from(alert: &Alert) -> Self {
        Self {
            kind: alert.kind,
            severity: alert.severity,
            title: alert.title.clone(),
            notice_id: alert.case.notice.id.clone(),
            notice_type: alert.case.notice.notice_type,
            notice_title: alert.case.notice.title.clone(),
            phase: alert.case.state.phase,
            due_at: optional(alert.due_at),
        }
    }
}

/// Trabajador con su estado.
#[derive(Debug, Serialize)]
pub struct WorkerView {
    /// Identificador.
    pub id: &'static str,
    /// Nombre.
    pub name: &'static str,
    /// Iniciales.
    pub initials: &'static str,
    /// Especialidad principal.
    pub role: Skill,
    /// Especialidades.
    pub skills: &'static [Skill],
    /// Tipos de aviso que puede coger.
    pub permissions: &'static [NoticeType],
    /// Estado: `available`, `busy` o la fase en curso.
    pub status: &'static str,
}

/// Día de la ventana de agenda.
#[derive(Debug, Serialize)]
pub struct DayView {
    /// Índice.
    pub index: u8,
    /// Fecha.
    pub date: &'static str,
    /// Etiqueta.
    pub label: &'static str,
    /// Etiqueta corta.
    pub short: &'static str,
}

/// Entrada de agenda.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgendaEntryView {
    /// Visita o aviso.
    pub id: String,
    /// Trabajador.
    pub worker: WorkerId,
    /// Día.
    pub day: u8,
    /// Minuto de inicio.
    pub start: f64,
    /// Duración.
    pub duration: f64,
    /// Zona.
    pub area: String,
    /// Se puede desplazar para una urgencia.
    pub movable: bool,
}

/// Agenda de la ventana de la demo.
#[derive(Debug, Serialize)]
pub struct AgendaView {
    /// Días.
    pub days: Vec<DayView>,
    /// Entradas.
    pub entries: Vec<AgendaEntryView>,
}

// ---------------------------------------------------------------------------
// Peticiones
// ---------------------------------------------------------------------------

/// Franja indicada por oficina.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotInput {
    /// Día de la ventana de agenda.
    pub day: u8,
    /// Minuto de inicio.
    pub start: i64,
    /// Duración.
    pub duration: i64,
    /// Trabajador.
    pub worker: String,
}

/// Fotografía del parte.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhotoInput {
    /// Nombre.
    pub name: String,
    /// `data:image/...;base64,...`.
    pub data: String,
}

/// Parte enviado por el trabajador.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportInput {
    /// Trabajo realizado.
    pub notes: String,
    /// Resultado.
    pub result: String,
    /// Material o «Sin material».
    pub materials: String,
    /// Observaciones.
    #[serde(default)]
    pub observations: String,
    /// Fotografías.
    pub photos: Vec<PhotoInput>,
    /// Firma.
    #[serde(default)]
    pub signature: Option<String>,
    /// Justificación si no hay firma.
    #[serde(default)]
    pub justification: Option<String>,
}

impl From<ReportInput> for WorkReport {
    fn from(input: ReportInput) -> Self {
        WorkReport {
            notes: input.notes,
            result: input.result,
            materials: input.materials,
            observations: input.observations,
            photos: input
                .photos
                .into_iter()
                .map(|photo| Photo {
                    name: photo.name,
                    data: photo.data,
                })
                .collect(),
            signature: input.signature.filter(|value| !value.is_empty()),
            justification: input.justification,
        }
    }
}

/// Acción sobre un aviso.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ActionRequest {
    /// Oficina acepta el aviso.
    Accept,
    /// Oficina rechaza el aviso.
    Reject,
    /// Oficina registra una llamada.
    Call,
    /// Oficina aprueba la propuesta.
    Approve,
    /// Oficina devuelve la propuesta.
    Return,
    /// Oficina reintenta la gestión prioritaria.
    Retry,
    /// Oficina reorganiza la agenda para una urgencia.
    Reorganize,
    /// Oficina simula la falta de respuesta de la guardia.
    SimulateTimeout,
    /// Oficina ajusta la duración (múltiplos de 15).
    Duration {
        /// Minutos.
        delta: i64,
    },
    /// Oficina fija el trabajador (`auto` o identificador).
    Worker {
        /// Preferencia.
        worker: String,
    },
    /// Oficina modifica la propuesta.
    Modify {
        /// Nueva franja.
        slot: SlotInput,
    },
    /// El trabajador avanza a la siguiente fase.
    Advance,
    /// El trabajador coge el aviso; oficina debe indicar el trabajador.
    Claim {
        /// Trabajador (solo oficina).
        #[serde(default)]
        worker: Option<String>,
    },
    /// El trabajador cierra el parte.
    Close {
        /// Parte.
        report: ReportInput,
    },
    /// El trabajador de guardia responde.
    GuardReply {
        /// Acepta o rechaza.
        accepted: bool,
    },
}

/// Mensaje del cliente recibido por el canal.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomerMessageRequest {
    /// Texto.
    pub text: String,
}

/// Hora del resumen de guardia.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryTimeRequest {
    /// Minuto del día.
    pub minute: i64,
}

/// Aviso nuevo.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateNoticeRequest {
    /// Identificador del expediente.
    pub id: String,
    /// Tipo.
    pub notice_type: NoticeType,
    /// Origen.
    pub origin: String,
    /// Cliente.
    pub customer: String,
    /// Dirección.
    pub address: String,
    /// Zona.
    pub area: String,
    /// Teléfono.
    pub phone: String,
    /// Título.
    pub title: String,
    /// Descripción.
    pub description: String,
    /// Ubicación en la cuadrícula de la demo (enteros de 0 a 10).
    pub location: Point,
    /// Especialidad.
    pub skill: Skill,
    /// Duración estimada.
    pub duration: i64,
}

static NOTICE_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{3}-[0-9]{4}-[0-9]{4}$").ok());
static PHONE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\+?[0-9 ]{6,20}$").ok());

fn required(field: &str, value: String, max: usize) -> Result<String, ApiError> {
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(ApiError::Validation(format!("{field} es obligatorio")));
    }
    if value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(ApiError::Validation(format!(
            "{field} admite como máximo {max} caracteres sin caracteres de control"
        )));
    }
    Ok(value)
}

/// Valida un identificador de trabajador.
pub fn known_worker(value: &str) -> Result<WorkerId, ApiError> {
    let id = WorkerId::new(value.trim());
    if field::is_known_worker(&id) {
        Ok(id)
    } else {
        Err(ApiError::Validation(format!(
            "trabajador desconocido: {}",
            value.trim()
        )))
    }
}

impl SlotInput {
    /// Valida la franja.
    pub fn validate(self) -> Result<Slot, ApiError> {
        let slot = Slot {
            day: self.day,
            start: self.start,
            duration: self.duration,
            worker: known_worker(&self.worker)?,
        };
        if !crate::domain::planning::valid_slot(&slot) {
            return Err(ApiError::Validation(
                "la franja debe estar en la agenda, empezar en un cuarto de hora y durar entre 15 y 120 minutos".to_owned(),
            ));
        }
        Ok(slot)
    }
}

impl CreateNoticeRequest {
    /// Valida y normaliza el aviso.
    pub fn validate(self) -> Result<Notice, ApiError> {
        let id = self.id.trim().to_owned();
        if !NOTICE_ID.as_ref().is_some_and(|regex| regex.is_match(&id)) {
            return Err(ApiError::Validation(
                "el identificador debe tener la forma AAA-2026-0001".to_owned(),
            ));
        }
        let phone = required("phone", self.phone, 20)?;
        if !PHONE.as_ref().is_some_and(|regex| regex.is_match(&phone)) {
            return Err(ApiError::Validation("teléfono no válido".to_owned()));
        }
        let grid = |value: f64| value.fract() == 0.0 && (0.0..=10.0).contains(&value);
        if !grid(self.location.x) || !grid(self.location.y) {
            return Err(ApiError::Validation(
                "la ubicación usa enteros de 0 a 10 en el mapa de la demo".to_owned(),
            ));
        }
        if !DURATIONS.contains(&self.duration) {
            return Err(ApiError::Validation(
                "la duración debe ser un múltiplo de 15 entre 15 y 120".to_owned(),
            ));
        }
        Ok(Notice {
            id: NoticeId(id),
            notice_type: self.notice_type,
            origin: required("origin", self.origin, 120)?,
            customer: required("customer", self.customer, 120)?,
            address: required("address", self.address, 200)?,
            area: required("area", self.area, 120)?,
            phone,
            title: required("title", self.title, 160)?,
            description: required("description", self.description, 2000)?,
            location: self.location,
            skill: self.skill,
            duration: self.duration,
        })
    }
}

/// Estado del trabajador como texto estable.
pub fn worker_status_text(status: crate::domain::field::WorkerStatus) -> &'static str {
    match status {
        crate::domain::field::WorkerStatus::OnSite(phase) => phase.as_str(),
        crate::domain::field::WorkerStatus::Busy => "busy",
        crate::domain::field::WorkerStatus::Available => "available",
    }
}
