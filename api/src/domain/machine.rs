//! Máquina de estados de los avisos.
//!
//! Versión en Rust de `reduceCase`, `tick` y `reduceDemo` de `src/demo.ts`.
//! A diferencia del frontal, una acción no permitida no se ignora: devuelve un
//! [`Rejection`] para que la API responda con el código adecuado. Los cambios se
//! acumulan en un [`Draft`] con las entradas de historial y los mensajes nuevos,
//! que la persistencia añade sin reescribir lo anterior.

use chrono::{DateTime, Days, NaiveDateTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

use super::catalog::{
    self, DAY_MINUTES, MINUTE_MS, guard_receipt, guard_roster, slot_text, time_text, worker_name,
};
use super::chat::Interpretation;
use super::field::{self, approach, can_claim, valid_report, worker_position};
use super::model::{
    Card, Case, CaseState, GuardSettings, HistoryEntry, Message, Millis, Notice, NoticeId,
    NoticeType, Phase, Preference, Sender, SimClock, Slot, WorkReport, WorkerId, Workspace,
};
use super::planning::{self, find_plan, find_slots, is_free, plan_valid, sim_time};

/// Motivo por el que no se aplica una acción.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    /// La acción no corresponde a la fase actual del aviso.
    #[error("{0}")]
    InvalidTransition(&'static str),
    /// El trabajador no es el asignado al aviso.
    #[error("el aviso está asignado a otro trabajador")]
    NotAssigned,
    /// El trabajador no puede coger el aviso.
    #[error("el aviso no está disponible para este trabajador")]
    NotAvailable,
    /// No hay un plan viable dentro del plazo.
    #[error("no hay una intervención viable dentro del plazo")]
    NoViablePlan,
    /// La franja no está libre.
    #[error("la franja no está libre en la agenda")]
    SlotUnavailable,
    /// El parte no cumple los requisitos.
    #[error(
        "el parte necesita informe, resultado, material, entre una y tres fotos y firma o justificación"
    )]
    InvalidReport,
    /// El mensaje está vacío.
    #[error("el mensaje está vacío")]
    EmptyMessage,
    /// La configuración de guardia no es válida.
    #[error("{0}")]
    InvalidSettings(&'static str),
}

/// Acción sobre un aviso. El actor de las acciones de trabajador lo fija la
/// capa HTTP a partir de la autenticación, nunca del cuerpo de la petición.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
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
    /// Oficina vuelve a buscar plan o cobertura.
    Retry,
    /// Oficina busca un plan moviendo visitas desplazables.
    Reorganize,
    /// Oficina simula la falta de respuesta de la guardia.
    SimulateTimeout,
    /// Oficina ajusta la duración estimada.
    Duration {
        /// Minutos que se suman o restan.
        delta: i64,
    },
    /// Oficina fija la preferencia de trabajador.
    Worker {
        /// Preferencia.
        worker: Preference,
    },
    /// Mensaje del cliente ya interpretado por el chatbot.
    Reply {
        /// Texto (máximo 240 caracteres).
        text: String,
        /// Interpretación del motor de chat.
        interpretation: Interpretation,
    },
    /// Oficina modifica la propuesta.
    Modify {
        /// Nueva franja.
        slot: Slot,
    },
    /// El trabajador avanza a la siguiente fase.
    Advance {
        /// Trabajador asignado.
        actor: WorkerId,
    },
    /// Un trabajador coge el aviso (u oficina lo asigna en su nombre).
    Claim {
        /// Trabajador.
        actor: WorkerId,
    },
    /// El trabajador cierra el parte.
    Close {
        /// Trabajador asignado.
        actor: WorkerId,
        /// Parte.
        report: WorkReport,
    },
    /// El trabajador de guardia responde.
    GuardReply {
        /// Trabajador de guardia.
        actor: WorkerId,
        /// Acepta o rechaza.
        accepted: bool,
    },
}

/// Cambios en curso sobre un aviso.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    /// Estado resultante.
    pub state: CaseState,
    /// Entradas de historial nuevas.
    pub history: Vec<HistoryEntry>,
    /// Mensajes nuevos.
    pub messages: Vec<Message>,
    /// Parte completo, si la acción cierra el aviso.
    pub report: Option<WorkReport>,
}

impl Draft {
    /// Empieza un borrador sin cambios.
    pub fn new(state: CaseState) -> Self {
        Self {
            state,
            history: Vec::new(),
            messages: Vec::new(),
            report: None,
        }
    }

    fn log(&mut self, at: Millis, text: impl Into<String>) {
        self.history.push(HistoryEntry {
            at,
            text: text.into(),
        });
    }

    fn message(&mut self, at: Millis, from: Sender, text: impl Into<String>, to: Option<WorkerId>) {
        self.messages.push(Message {
            at,
            from,
            text: text.into(),
            to,
            card: None,
        });
    }

    /// Indica si hay algún cambio respecto al estado original.
    pub fn changed(&self, original: &CaseState) -> bool {
        &self.state != original
            || !self.history.is_empty()
            || !self.messages.is_empty()
            || self.report.is_some()
    }
}

/// Cambio resultante sobre un aviso, listo para persistir.
#[derive(Clone, Debug, PartialEq)]
pub struct CaseChange {
    /// Aviso con su nuevo estado.
    pub case: Case,
    /// Entradas de historial nuevas.
    pub history: Vec<HistoryEntry>,
    /// Mensajes nuevos.
    pub messages: Vec<Message>,
    /// Parte completo y trabajador que lo cierra.
    pub report: Option<(WorkerId, WorkReport)>,
}

impl CaseChange {
    fn from_draft(notice: &Notice, draft: Draft, closed_by: Option<&WorkerId>) -> Self {
        let report = match (draft.report, closed_by) {
            (Some(report), Some(worker)) => Some((worker.clone(), report)),
            _ => None,
        };
        Self {
            case: Case {
                notice: notice.clone(),
                state: draft.state,
            },
            history: draft.history,
            messages: draft.messages,
            report,
        }
    }
}

/// Plazo del aviso (solo urgentes y guardias).
pub fn deadline(notice: &Notice, state: &CaseState) -> Option<Millis> {
    notice
        .notice_type
        .priority_minutes()
        .map(|minutes| state.received_at + minutes * MINUTE_MS)
}

/// Tiempo restante en formato `HH:MM:SS`.
pub fn remaining_text(ms: Millis) -> String {
    let seconds = (ms.max(0) + 999) / 1000;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

/// Siguiente paso del trabajador y su etiqueta.
pub fn next_step(state: &CaseState) -> Option<(Phase, &'static str)> {
    match state.phase {
        Phase::Confirmed => Some((Phase::Travelling, "Marcar en camino")),
        Phase::Travelling => Some((Phase::Arrived, "Confirmar llegada")),
        Phase::Arrived => Some((Phase::Working, "Iniciar intervención")),
        Phase::Working => Some((Phase::PendingClose, "Finalizar trabajo")),
        _ => None,
    }
}

/// Franja sugerida a oficina para el aviso.
pub fn suggested(case: &Case, ws: &Workspace, now: Millis) -> Option<Slot> {
    if case.notice.notice_type.is_priority() {
        find_plan(&case.state, &case.notice, ws, now, false).map(|plan| plan.slot)
    } else {
        find_slots(
            &planning::Availability::whole_shift(),
            &case.state,
            &case.notice,
            ws,
        )
        .optimized
    }
}

/// Indica si el aviso prioritario corre riesgo de incumplir su plazo.
pub fn service_risk(case: &Case, ws: &Workspace, now: Millis) -> bool {
    let (notice, state) = (&case.notice, &case.state);
    let Some(by) = deadline(notice, state) else {
        return false;
    };
    if state.arrived_at.is_some() || state.closed_at.is_some() || now >= by {
        return false;
    }
    if notice.notice_type == NoticeType::Guard {
        return state.phase == Phase::Routing || guard_at_risk(notice, state, ws, now);
    }
    if state.phase == Phase::Routing
        || (state.phase == Phase::Review && !plan_valid(state, notice, ws, now))
    {
        return true;
    }
    let current = sim_time(state, now);
    let travel = state.plan.as_ref().map_or(0.0, |plan| plan.travel);
    if state.phase == Phase::Confirmed
        && state
            .appointment
            .as_ref()
            .is_some_and(|slot| current + travel > planning::start_of(slot))
    {
        return true;
    }
    by - now <= 45 * MINUTE_MS
}

fn guard_at_risk(notice: &Notice, state: &CaseState, ws: &Workspace, now: Millis) -> bool {
    let Some(by) = deadline(notice, state) else {
        return false;
    };
    let remaining = by - now;
    if state.arrived_at.is_some() || state.closed_at.is_some() {
        return false;
    }
    let risk = ws.guard.risk_minutes * MINUTE_MS;
    match state.phase {
        Phase::AwaitGuard => remaining <= risk,
        Phase::Confirmed | Phase::Travelling => {
            let travel =
                (state.plan.as_ref().map_or(0.0, |plan| plan.travel) * MINUTE_MS as f64) as Millis;
            let elapsed = state.departed_at.map_or(0, |departed| now - departed);
            let pending = (travel - elapsed).max(0);
            remaining <= risk.max(pending)
        }
        _ => false,
    }
}

/// Indica si la configuración de guardia se puede cambiar con este aviso.
pub fn can_configure_guard(state: &CaseState) -> bool {
    state.phase == Phase::Finished || (state.phase == Phase::AwaitGuard && state.tried.len() == 1)
}

/// Indica si el minuto del día cae dentro del turno de guardia.
pub fn during_guard(minute: i64, settings: &GuardSettings) -> bool {
    if settings.start > settings.end {
        minute >= settings.start || minute < settings.end
    } else {
        minute >= settings.start && minute < settings.end
    }
}

fn local(now: Millis, tz: Tz) -> DateTime<Tz> {
    let utc = DateTime::<Utc>::from_timestamp_millis(now).unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
    utc.with_timezone(&tz)
}

fn resolve(naive: NaiveDateTime, tz: Tz) -> Option<Millis> {
    tz.from_local_datetime(&naive)
        .earliest()
        // Si la hora no existe por el cambio de hora, se usa la hora siguiente.
        .or_else(|| {
            tz.from_local_datetime(&(naive + chrono::Duration::hours(1)))
                .earliest()
        })
        .map(|date| date.timestamp_millis())
}

/// Próximo instante (en la zona horaria indicada) con la hora `minute`.
pub fn summary_due(now: Millis, minute: i64, tz: Tz) -> Millis {
    let today = local(now, tz).date_naive();
    let (hour, min) = (minute.div_euclid(60), minute.rem_euclid(60));
    let at = |date: chrono::NaiveDate| {
        u32::try_from(hour)
            .ok()
            .zip(u32::try_from(min).ok())
            .and_then(|(h, m)| date.and_hms_opt(h, m, 0))
            .and_then(|naive| resolve(naive, tz))
    };
    match at(today) {
        Some(due) if due >= now => due,
        _ => today
            .checked_add_days(Days::new(1))
            .and_then(at)
            .unwrap_or(now + DAY_MINUTES * MINUTE_MS),
    }
}

fn local_text(at: Millis, tz: Tz) -> String {
    local(at, tz).format("%-d/%-m/%Y, %-H:%M:%S").to_string()
}

fn summary_text(notice: &Notice, state: &CaseState, tz: Tz) -> String {
    let worker = state.appointment.as_ref().map_or_else(
        || "Trabajador sin asignar".to_owned(),
        |slot| worker_name(&slot.worker),
    );
    let arrival = match (state.arrived_at, deadline(notice, state)) {
        (None, _) => "Llegada sin registrar",
        (Some(arrived), Some(by)) if arrived <= by => "Plazo cumplido",
        (Some(_), _) => "Fuera de plazo",
    };
    let departed = state.departed_at.unwrap_or(0);
    let travel = state.arrived_at.or(state.departed_at).unwrap_or(0) - departed;
    let work = state.work_ended_at.unwrap_or(0) - state.work_started_at.unwrap_or(0);
    let optional = |at: Option<Millis>| at.map_or_else(|| "—".to_owned(), |at| local_text(at, tz));
    let (notes, result, materials, photos, signature) = match &state.report {
        Some(report) => (
            report.notes.as_str(),
            report.result.as_str(),
            report.materials.as_str(),
            report.photo_count,
            if report.signed {
                "Firma del cliente adjunta".to_owned()
            } else {
                format!(
                    "Sin firma: {}",
                    report.justification.as_deref().unwrap_or_default()
                )
            },
        ),
        None => ("", "", "", 0, String::new()),
    };
    format!(
        "Resumen de guardia · {id} · {customer} · {worker} · {arrival} · Desplazamiento {travel} · Trabajo real {work} · {notes} · Resultado: {result} · Material: {materials} · Recepción: {received} · Llegada: {arrived} · Inicio: {started} · Fin: {ended} · Cierre: {closed} · {photos} fotografías · {signature}. Parte completo disponible en la app.",
        id = notice.id,
        customer = notice.customer,
        travel = remaining_text(travel),
        work = remaining_text(work),
        received = local_text(state.received_at, tz),
        arrived = optional(state.arrived_at),
        started = optional(state.work_started_at),
        ended = optional(state.work_ended_at),
        closed = optional(state.closed_at),
    )
}

/// Estado inicial de un aviso recién recibido.
pub fn received(notice: &Notice, now: Millis, receipt_minute: i64) -> Draft {
    let mut draft = Draft::new(CaseState {
        phase: Phase::Incoming,
        duration: notice.duration,
        worker: Preference::Auto,
        offer: None,
        conventional: None,
        appointment: None,
        calls: 0,
        received_at: now,
        receipt_minute,
        arrived_at: None,
        closed_at: None,
        deadline_logged: false,
        plan: None,
        guard_worker: None,
        response_by: None,
        tried: Vec::new(),
        guard_risk_alerted: false,
        guard_work_started_at: None,
        departed_at: None,
        departure_point: None,
        reserved_by: None,
        report: None,
        summary_due_at: None,
        summary_sent_at: None,
        accepted_at: None,
        assigned_at: None,
        work_started_at: None,
        work_ended_at: None,
    });
    draft.log(now, format!("Aviso recibido de {}", notice.origin));
    draft
}

fn manager(draft: &mut Draft, now: Millis, text: String) {
    draft.log(now, text.clone());
    draft.message(now, Sender::Manager, text, None);
}

fn request_guard(draft: &mut Draft, notice: &Notice, ws: &Workspace, now: Millis) {
    let roster = guard_roster(&ws.guard);
    let person = roster
        .into_iter()
        .find(|id| !draft.state.tried.contains(id));
    let by = deadline(notice, &draft.state).unwrap_or(now);
    let Some(person) = person.filter(|_| now < by) else {
        draft.state.phase = Phase::Routing;
        draft.state.guard_worker = None;
        draft.state.response_by = None;
        manager(
            draft,
            now,
            format!(
                "Escalado excepcional · {}: se requiere cobertura de guardia.",
                notice.id
            ),
        );
        return;
    };
    let first = draft.state.tried.is_empty();
    draft.state.phase = Phase::AwaitGuard;
    draft.state.guard_worker = Some(person.clone());
    draft.state.tried.push(person.clone());
    draft.state.response_by = Some((now + ws.guard.response_minutes * MINUTE_MS).min(by));
    draft.log(
        now,
        format!(
            "Aviso enviado exclusivamente a {}{}.",
            worker_name(&person),
            if first {
                ", titular del turno"
            } else {
                " como relevo autorizado"
            }
        ),
    );
    draft.message(
        now,
        Sender::Worker,
        format!(
            "Guardia DASEF · {} · {} · {}. Acepta directamente desde la app.",
            notice.id, notice.title, notice.address
        ),
        Some(person),
    );
}

fn miss_guard(draft: &mut Draft, notice: &Notice, ws: &Workspace, now: Millis, reason: &str) {
    let name = draft
        .state
        .guard_worker
        .as_ref()
        .map_or_else(|| "Trabajador de guardia".to_owned(), worker_name);
    draft.log(now, format!("{name} · {reason}"));
    request_guard(draft, notice, ws, now);
}

fn priority_plan(
    draft: &mut Draft,
    notice: &Notice,
    ws: &Workspace,
    now: Millis,
    reorganize: bool,
) {
    let plan = find_plan(&draft.state, notice, ws, now, reorganize);
    draft.state.offer = plan.as_ref().map(|plan| plan.slot.clone());
    draft.state.phase = if plan.is_some() {
        Phase::Review
    } else {
        Phase::Routing
    };
    match &plan {
        Some(plan) => draft.log(
            now,
            format!(
                "Propuesta prioritaria para {}: llegada prevista a las {}{}.",
                worker_name(&plan.slot.worker),
                time_text(plan.slot.start),
                if plan.relocation.is_some() {
                    " con cambio en agenda"
                } else {
                    ""
                }
            ),
        ),
        None => draft.log(
            now,
            "Alerta a oficina: sin una intervención viable dentro del plazo.",
        ),
    }
    if reorganize && plan.as_ref().is_some_and(|plan| plan.relocation.is_none()) {
        draft.log(now, "La mejor opción disponible mantiene la agenda actual.");
    }
    draft.state.plan = plan;
}

fn confirm(draft: &mut Draft, notice: &Notice, slot: Slot, now: Millis) {
    let priority = notice.notice_type.is_priority();
    let name = worker_name(&slot.worker);
    let author = if notice.notice_type == NoticeType::Urgent && draft.state.reserved_by.is_some() {
        format!("{name} aceptó")
    } else {
        "Oficina aprobó".to_owned()
    };
    draft.state.phase = Phase::Confirmed;
    draft.state.appointment = Some(slot.clone());
    draft.state.assigned_at = Some(now);
    draft.state.reserved_by = None;
    draft.log(
        now,
        format!(
            "{author} {} para {name}.",
            if priority {
                "la asignación prioritaria"
            } else {
                "la cita"
            }
        ),
    );
    let text = slot_text(&slot);
    let client = if priority {
        format!(
            "DASEF ha asignado su aviso a {name}. Llegada estimada: {} a las {}. Le avisaremos cuando inicie el desplazamiento.",
            catalog::day_label(slot.day).to_lowercase(),
            time_text(slot.start)
        )
    } else {
        format!(
            "Cita confirmada para el {}. Le atenderá {name}.",
            text.to_lowercase()
        )
    };
    draft.message(now, Sender::Agent, client, None);
    draft.message(
        now,
        Sender::Worker,
        format!(
            "{name}, tienes {} el {} en {}. Aviso {}.",
            if priority {
                "una intervención prioritaria"
            } else {
                "una intervención confirmada"
            },
            text.to_lowercase(),
            notice.address,
            notice.id
        ),
        Some(slot.worker.clone()),
    );
    if let Some(relocation) = draft
        .state
        .plan
        .as_ref()
        .and_then(|plan| plan.relocation.clone())
    {
        let text = format!(
            "Agenda reorganizada: {} pasa a las {}.",
            relocation.id,
            time_text(relocation.to.start)
        );
        draft.log(now, text.clone());
        draft.message(now, Sender::Worker, text, Some(relocation.to.worker));
    }
}

fn reply(
    draft: &mut Draft,
    notice: &Notice,
    text: &str,
    interpretation: &Interpretation,
    ws: &Workspace,
    now: Millis,
) {
    draft.message(now, Sender::Client, text.trim(), None);
    let Interpretation {
        availability,
        refuses,
        unavailable,
        agrees,
        negated,
    } = interpretation;
    if draft.state.offer.is_some() && availability.is_none() && *agrees && !refuses {
        draft.state.phase = Phase::Review;
        draft.log(
            now,
            "El cliente dio conformidad. Propuesta remitida a oficina.",
        );
        draft.message(
            now,
            Sender::Agent,
            "Gracias. Traslado su conformidad a oficina. Le enviaré la confirmación cuando el responsable apruebe la cita.",
            None,
        );
        return;
    }
    if let Some(availability) = availability.as_ref().filter(|_| !unavailable && !negated) {
        let search = find_slots(availability, &draft.state, notice, ws);
        draft.state.offer = search.optimized.clone();
        draft.state.conventional = search.conventional;
        let answer = match &search.optimized {
            Some(offer) => {
                draft.log(now, "Agenda consultada. Franja propuesta por WhatsApp.");
                format!(
                    "He consultado la agenda. Podemos acudir el {}. ¿Le viene bien?",
                    slot_text(offer).to_lowercase()
                )
            }
            None => "No encuentro un hueco suficiente en esa franja. ¿Podría indicarme otro día u horario?".to_owned(),
        };
        draft.message(now, Sender::Agent, answer, None);
        return;
    }
    if *unavailable {
        draft.state.offer = None;
        draft.state.conventional = None;
        draft.message(
            now,
            Sender::Agent,
            "Para este expediente tengo agendas del lunes 14 y martes 15. ¿Qué franja le viene bien en esos días?",
            None,
        );
        return;
    }
    let keeps_offer = draft.state.offer.is_some() && !refuses;
    if *refuses {
        draft.state.offer = None;
        draft.state.conventional = None;
    }
    draft.message(
        now,
        Sender::Agent,
        if keeps_offer {
            "¿Le viene bien la franja propuesta? También puede indicarme otro horario."
        } else {
            "¿Qué día y franja le vienen bien? Por ejemplo, el lunes por la tarde o el martes de 10 a 12."
        },
        None,
    );
}

fn require_phase(
    state: &CaseState,
    phases: &[Phase],
    reason: &'static str,
) -> Result<(), Rejection> {
    if phases.contains(&state.phase) {
        Ok(())
    } else {
        Err(Rejection::InvalidTransition(reason))
    }
}

/// Aplica una acción a un aviso.
pub fn reduce_case(
    mut draft: Draft,
    notice: &Notice,
    action: &Action,
    ws: &Workspace,
    now: Millis,
    tz: Tz,
) -> Result<Draft, Rejection> {
    let priority = notice.notice_type.is_priority();
    match action {
        Action::Claim { actor } => {
            if !can_claim(ws, &draft.state, notice, actor, now) {
                return Err(Rejection::NotAvailable);
            }
            draft.state.worker = Preference::Worker(actor.clone());
            draft.state.reserved_by = Some(actor.clone());
            draft.state.accepted_at = Some(now);
            draft.state.assigned_at = Some(now);
            draft.log(now, format!("{} reservó el aviso.", worker_name(actor)));
            if notice.notice_type == NoticeType::Urgent {
                let plan = find_plan(&draft.state, notice, ws, now, false)
                    .ok_or(Rejection::NoViablePlan)?;
                draft.state.offer = Some(plan.slot.clone());
                let slot = plan.slot.clone();
                draft.state.plan = Some(plan);
                confirm(&mut draft, notice, slot, now);
                return Ok(draft);
            }
            draft.state.phase = Phase::Negotiating;
            draft.message(
                now,
                Sender::Agent,
                format!(
                    "Hola, {}. DASEF está preparando su visita por «{}». ¿Qué día y franja le vienen bien?",
                    notice.customer, notice.title
                ),
                None,
            );
            draft.message(
                now,
                Sender::Worker,
                format!(
                    "Has reservado {}. La cita se concertará por WhatsApp y oficina aprobará la propuesta.",
                    notice.id
                ),
                Some(actor.clone()),
            );
        }
        Action::Close { actor, report } => {
            require_phase(
                &draft.state,
                &[Phase::PendingClose],
                "el parte solo se cierra al terminar el trabajo",
            )?;
            if draft.state.appointment.as_ref().map(|slot| &slot.worker) != Some(actor) {
                return Err(Rejection::NotAssigned);
            }
            if !valid_report(report) {
                return Err(Rejection::InvalidReport);
            }
            draft.state.phase = Phase::Finished;
            draft.state.closed_at = Some(now);
            draft.state.report = Some(report.summary());
            draft.report = Some(report.clone());
            draft.log(
                now,
                format!("Parte completado y cerrado por {}", worker_name(actor)),
            );
            if notice.notice_type == NoticeType::Guard {
                draft.state.summary_due_at = Some(summary_due(now, ws.guard.summary_at, tz));
            }
        }
        Action::Duration { delta } => {
            require_phase(
                &draft.state,
                &[Phase::Incoming],
                "la duración solo se ajusta antes de aceptar el aviso",
            )?;
            draft.state.duration = (draft.state.duration + delta).clamp(15, 120);
            draft.log(now, "Duración estimada ajustada en oficina.");
        }
        Action::Worker { worker } => {
            let allowed = matches!(draft.state.phase, Phase::Incoming | Phase::Routing)
                || (draft.state.phase == Phase::Review && notice.notice_type == NoticeType::Urgent);
            if !allowed {
                return Err(Rejection::InvalidTransition(
                    "la preferencia de trabajador ya no se puede cambiar",
                ));
            }
            draft.state.worker = worker.clone();
            draft.log(
                now,
                match worker {
                    Preference::Auto => "Propuesta automática activada.".to_owned(),
                    Preference::Worker(id) => {
                        format!("Preferencia de oficina: {}", worker_name(id))
                    }
                },
            );
            if notice.notice_type == NoticeType::Urgent && draft.state.phase != Phase::Incoming {
                priority_plan(&mut draft, notice, ws, now, false);
            }
        }
        Action::Call => {
            require_phase(
                &draft.state,
                &[Phase::Incoming],
                "la llamada solo se registra con el aviso pendiente de revisión",
            )?;
            draft.state.calls += 1;
            draft.log(now, format!("Llamada simulada a {}", notice.phone));
        }
        Action::Reject => {
            require_phase(
                &draft.state,
                &[Phase::Incoming],
                "solo se rechaza un aviso pendiente de revisión",
            )?;
            draft.state.phase = Phase::Rejected;
            draft.state.closed_at = Some(now);
            draft.log(now, "Oficina rechazó el aviso.");
        }
        Action::Accept => {
            if notice.notice_type == NoticeType::Guard {
                return Err(Rejection::InvalidTransition(
                    "la guardia la acepta el trabajador del turno",
                ));
            }
            require_phase(
                &draft.state,
                &[Phase::Incoming],
                "solo se acepta un aviso pendiente de revisión",
            )?;
            draft.state.accepted_at = Some(now);
            draft.log(now, "Oficina aceptó el aviso.");
            if priority {
                draft.message(
                    now,
                    Sender::Agent,
                    format!(
                        "Hola, {}. DASEF está gestionando su aviso urgente. Le informaremos cuando oficina asigne al trabajador y cuando éste inicie el desplazamiento.",
                        notice.customer
                    ),
                    None,
                );
                priority_plan(&mut draft, notice, ws, now, false);
            } else {
                draft.state.phase = Phase::Negotiating;
                draft.message(
                    now,
                    Sender::Agent,
                    format!(
                        "Hola, {}. Soy el asistente de DASEF. Tenemos su aviso por «{}». ¿Qué día y franja le vienen bien para la visita?",
                        notice.customer, notice.title
                    ),
                    None,
                );
            }
        }
        Action::Reply {
            text,
            interpretation,
        } => {
            require_phase(
                &draft.state,
                &[Phase::Negotiating],
                "la conversación con el cliente no está abierta",
            )?;
            if text.trim().is_empty() {
                return Err(Rejection::EmptyMessage);
            }
            let text: String = text.chars().take(240).collect();
            reply(&mut draft, notice, &text, interpretation, ws, now);
        }
        Action::Return => {
            require_phase(
                &draft.state,
                &[Phase::Review],
                "no hay una propuesta pendiente de aprobación",
            )?;
            if notice.notice_type == NoticeType::Guard {
                return Err(Rejection::InvalidTransition(
                    "la propuesta de guardia no se devuelve",
                ));
            }
            draft.state.offer = None;
            draft.state.conventional = None;
            draft.state.plan = None;
            draft.log(now, "Oficina devolvió la propuesta.");
            if notice.notice_type == NoticeType::Urgent {
                draft.state.phase = Phase::Routing;
            } else {
                draft.state.phase = Phase::Negotiating;
                draft.message(
                    now,
                    Sender::Agent,
                    "Oficina me pide revisar la propuesta. ¿Podría indicarme otra franja que le venga bien?",
                    None,
                );
            }
        }
        Action::Modify { slot } => {
            if draft.state.phase != Phase::Review || priority {
                return Err(Rejection::InvalidTransition(
                    "solo se modifica una propuesta ordinaria pendiente de aprobación",
                ));
            }
            let Some(previous) = draft.state.offer.clone() else {
                return Err(Rejection::InvalidTransition(
                    "no hay una propuesta que modificar",
                ));
            };
            if !is_free(slot, ws, notice) {
                return Err(Rejection::SlotUnavailable);
            }
            draft.state.offer = Some(slot.clone());
            draft.state.duration = slot.duration;
            draft.state.worker = Preference::Worker(slot.worker.clone());
            draft.log(now, "Oficina modificó la propuesta.");
            let same_time = slot.day == previous.day
                && slot.start == previous.start
                && slot.duration == previous.duration;
            if !same_time {
                draft.state.phase = Phase::Negotiating;
                draft.message(
                    now,
                    Sender::Agent,
                    format!(
                        "Necesitamos ajustar la visita al {}. ¿Le viene bien este nuevo horario?",
                        slot_text(slot).to_lowercase()
                    ),
                    None,
                );
            }
        }
        Action::Approve => {
            if notice.notice_type == NoticeType::Guard {
                return Err(Rejection::InvalidTransition(
                    "la guardia la acepta el trabajador del turno",
                ));
            }
            require_phase(
                &draft.state,
                &[Phase::Review],
                "no hay una propuesta pendiente de aprobación",
            )?;
            let Some(offer) = draft.state.offer.clone() else {
                return Err(Rejection::InvalidTransition(
                    "no hay una propuesta que aprobar",
                ));
            };
            if priority {
                if !plan_valid(&draft.state, notice, ws, now) {
                    return Err(Rejection::NoViablePlan);
                }
            } else if !is_free(&offer, ws, notice) {
                return Err(Rejection::SlotUnavailable);
            }
            confirm(&mut draft, notice, offer, now);
        }
        Action::Retry => {
            require_phase(
                &draft.state,
                &[Phase::Routing, Phase::Review],
                "no hay una gestión prioritaria pendiente",
            )?;
            match notice.notice_type {
                NoticeType::Urgent => priority_plan(&mut draft, notice, ws, now, false),
                NoticeType::Guard
                    if draft.state.phase == Phase::Routing
                        && deadline(notice, &draft.state).is_some_and(|by| now < by) =>
                {
                    draft.state.tried.clear();
                    draft.state.guard_risk_alerted = false;
                    request_guard(&mut draft, notice, ws, now);
                }
                _ => {
                    return Err(Rejection::InvalidTransition(
                        "no se puede reintentar la gestión de este aviso",
                    ));
                }
            }
        }
        Action::Reorganize => {
            if notice.notice_type != NoticeType::Urgent {
                return Err(Rejection::InvalidTransition(
                    "solo se reorganiza la agenda para urgencias",
                ));
            }
            require_phase(
                &draft.state,
                &[Phase::Review, Phase::Routing],
                "no hay una gestión prioritaria pendiente",
            )?;
            priority_plan(&mut draft, notice, ws, now, true);
        }
        Action::SimulateTimeout => {
            require_phase(
                &draft.state,
                &[Phase::AwaitGuard],
                "no hay una guardia esperando respuesta",
            )?;
            miss_guard(
                &mut draft,
                notice,
                ws,
                now,
                "Sin respuesta (simulación de oficina).",
            );
        }
        Action::GuardReply { actor, accepted } => {
            require_phase(
                &draft.state,
                &[Phase::AwaitGuard],
                "no hay una guardia esperando respuesta",
            )?;
            if draft.state.guard_worker.as_ref() != Some(actor) {
                return Err(Rejection::NotAssigned);
            }
            if !accepted {
                miss_guard(
                    &mut draft,
                    notice,
                    ws,
                    now,
                    "Rechazó la solicitud de guardia.",
                );
                return Ok(draft);
            }
            let Some(plan) = find_plan(&draft.state, notice, ws, now, false) else {
                miss_guard(
                    &mut draft,
                    notice,
                    ws,
                    now,
                    "No puede llegar dentro del plazo con la agenda actual.",
                );
                return Ok(draft);
            };
            let start = plan.slot.start;
            draft.state.phase = Phase::Confirmed;
            draft.state.accepted_at = Some(now);
            draft.state.assigned_at = Some(now);
            draft.state.response_by = None;
            draft.state.appointment = Some(plan.slot.clone());
            draft.state.plan = Some(plan);
            draft.state.guard_risk_alerted = false;
            let name = worker_name(actor);
            draft.log(
                now,
                format!("{name} aceptó la guardia con autorización de su turno."),
            );
            draft.message(
                now,
                Sender::Agent,
                format!(
                    "DASEF ha asignado su aviso de guardia a {name}. Llegada estimada a las {}. Le avisaremos al iniciar el desplazamiento.",
                    time_text(start)
                ),
                None,
            );
        }
        Action::Advance { actor } => {
            let Some((next, _)) = next_step(&draft.state) else {
                return Err(Rejection::InvalidTransition(
                    "el aviso no tiene un siguiente paso para el trabajador",
                ));
            };
            if draft.state.appointment.as_ref().map(|slot| &slot.worker) != Some(actor) {
                return Err(Rejection::NotAssigned);
            }
            let name = worker_name(actor);
            draft.state.phase = next;
            draft.log(now, format!("{name} · {}.", next.label()));
            match next {
                Phase::Travelling => {
                    draft.state.departed_at = Some(now);
                    draft.state.departure_point = Some(worker_position(ws, actor, now));
                    draft.message(
                        now,
                        Sender::Agent,
                        format!("{name} ya está en camino hacia {}.", notice.address),
                        None,
                    );
                }
                Phase::Arrived => {
                    let met = deadline(notice, &draft.state).is_none_or(|by| now <= by);
                    draft.state.arrived_at = Some(now);
                    draft.log(
                        now,
                        if met {
                            "Llegada dentro del plazo."
                        } else {
                            "Llegada fuera de plazo."
                        },
                    );
                    draft.message(
                        now,
                        Sender::Agent,
                        format!("{name} ha registrado su llegada."),
                        None,
                    );
                }
                Phase::Working => {
                    draft.state.guard_work_started_at =
                        (notice.notice_type == NoticeType::Guard).then_some(now);
                    draft.state.work_started_at = Some(now);
                }
                Phase::PendingClose => draft.state.work_ended_at = Some(now),
                _ => {}
            }
        }
    }
    Ok(draft)
}

/// Aplica el paso del tiempo: plazos vencidos, guardias sin respuesta,
/// escalados por riesgo y envío del resumen de guardia.
pub fn tick(mut draft: Draft, notice: &Notice, ws: &Workspace, now: Millis, tz: Tz) -> Draft {
    let is_guard = notice.notice_type == NoticeType::Guard;
    if is_guard
        && draft.state.report.is_some()
        && draft.state.summary_sent_at.is_none()
        && draft.state.summary_due_at.is_some_and(|due| now >= due)
    {
        let clock = local(now, tz);
        let minute = i64::from(clock.hour()) * 60 + i64::from(clock.minute());
        if during_guard(minute, &ws.guard) {
            draft.state.summary_due_at = Some(summary_due(now, ws.guard.summary_at, tz));
            return draft;
        }
        draft.state.summary_sent_at = Some(now);
        let text = summary_text(notice, &draft.state, tz);
        manager(&mut draft, now, text);
        return draft;
    }
    let Some(by) = deadline(notice, &draft.state) else {
        return draft;
    };
    if draft.state.arrived_at.is_some() || draft.state.closed_at.is_some() {
        return draft;
    }
    if now > by && !draft.state.deadline_logged {
        draft.state.deadline_logged = true;
        draft.log(
            now,
            if is_guard {
                "Plazo vencido sin llegada registrada."
            } else {
                "Alerta a oficina: plazo vencido sin llegada registrada."
            },
        );
    }
    if !is_guard {
        return draft;
    }
    if draft.state.phase == Phase::AwaitGuard && draft.state.response_by.is_some_and(|by| now >= by)
    {
        miss_guard(
            &mut draft,
            notice,
            ws,
            now,
            "Sin respuesta dentro del tiempo configurado.",
        );
        return draft;
    }
    if draft.state.guard_risk_alerted || !guard_at_risk(notice, &draft.state, ws, now) {
        return draft;
    }
    draft.state.guard_risk_alerted = true;
    if draft.state.phase == Phase::AwaitGuard {
        miss_guard(
            &mut draft,
            notice,
            ws,
            now,
            "Riesgo de incumplir el plazo de llegada.",
        );
        return draft;
    }
    let name = draft
        .state
        .guard_worker
        .as_ref()
        .map_or_else(|| "trabajador de guardia".to_owned(), worker_name);
    manager(
        &mut draft,
        now,
        format!(
            "Escalado excepcional · {}: riesgo de incumplir el plazo de llegada de {name}.",
            notice.id
        ),
    );
    draft
}

/// Adjunta la tarjeta de aproximación al último aviso al trabajador.
fn notify_worker(draft: &mut Draft, notice: &Notice, ws: &Workspace, now: Millis) {
    let duration = draft.state.duration;
    let Some(last) = draft.messages.last_mut() else {
        return;
    };
    let (Sender::Worker, None, Some(to)) = (last.from, &last.card, last.to.clone()) else {
        return;
    };
    let metrics = approach(ws, notice, &to, now);
    last.card = Some(Card {
        from: metrics.from,
        km: metrics.km,
        eta: metrics.eta,
        duration,
        at: now,
    });
}

/// Resultado de aplicar una acción: cambios del paso del tiempo (aunque la
/// acción se rechace) y cambios de la acción.
#[derive(Debug)]
pub struct Applied {
    /// Cambio a persistir (paso del tiempo y, si procede, la acción).
    pub change: Option<CaseChange>,
    /// Resultado de la acción.
    pub result: Result<(), Rejection>,
}

/// Aplica una acción a un aviso del espacio de trabajo.
pub fn apply_action(
    ws: &Workspace,
    id: &NoticeId,
    action: &Action,
    now: Millis,
    tz: Tz,
) -> Option<Applied> {
    let case = ws.case(id)?;
    let ticked = tick(Draft::new(case.state.clone()), &case.notice, ws, now, tz);
    // El resto de reglas ven el aviso ya actualizado por el paso del tiempo.
    let view = Workspace {
        cases: ws
            .cases
            .iter()
            .map(|item| {
                if &item.notice.id == id {
                    Case {
                        notice: item.notice.clone(),
                        state: ticked.state.clone(),
                    }
                } else {
                    item.clone()
                }
            })
            .collect(),
        ..ws.clone()
    };
    let closed_by = match action {
        Action::Close { actor, .. } => Some(actor),
        _ => None,
    };
    match reduce_case(ticked.clone(), &case.notice, action, &view, now, tz) {
        Ok(mut draft) => {
            notify_worker(&mut draft, &case.notice, &view, now);
            Some(Applied {
                change: Some(CaseChange::from_draft(&case.notice, draft, closed_by)),
                result: Ok(()),
            })
        }
        Err(rejection) => Some(Applied {
            change: ticked
                .changed(&case.state)
                .then(|| CaseChange::from_draft(&case.notice, ticked, None)),
            result: Err(rejection),
        }),
    }
}

/// Aplica el paso del tiempo a todos los avisos.
pub fn tick_all(ws: &Workspace, now: Millis, tz: Tz) -> Vec<CaseChange> {
    ws.cases
        .iter()
        .filter_map(|case| {
            let draft = tick(Draft::new(case.state.clone()), &case.notice, ws, now, tz);
            draft
                .changed(&case.state)
                .then(|| CaseChange::from_draft(&case.notice, draft, None))
        })
        .collect()
}

/// Recibe un aviso nuevo en el espacio de trabajo.
///
/// Las guardias se reciben en el minuto de guardia configurado y se envían al
/// titular del turno; el resto, en el minuto actual de la agenda simulada.
pub fn receive_notice(ws: &Workspace, notice: Notice, now: Millis) -> CaseChange {
    let receipt = if notice.notice_type == NoticeType::Guard {
        guard_receipt(&ws.guard)
    } else {
        ws.clock.minute_at(now).floor() as i64
    };
    let mut draft = received(&notice, now, receipt);
    if notice.notice_type == NoticeType::Guard {
        request_guard(&mut draft, &notice, ws, now);
        notify_worker(&mut draft, &notice, ws, now);
    }
    CaseChange::from_draft(&notice, draft, None)
}

/// Espacio de trabajo inicial de la demo con sus efectos.
#[derive(Debug)]
pub struct Seed {
    /// Espacio de trabajo.
    pub workspace: Workspace,
    /// Avisos creados con su historial y mensajes iniciales.
    pub changes: Vec<CaseChange>,
}

/// Crea el espacio de trabajo inicial con los cinco avisos de la demo.
pub fn initial_workspace(now: Millis, guard: GuardSettings) -> Seed {
    let mut workspace = Workspace {
        guard,
        clock: SimClock {
            origin_at: now,
            origin_minute: catalog::URGENT_RECEIPT,
        },
        cases: Vec::new(),
    };
    let mut changes = Vec::new();
    for notice in catalog::demo_notices() {
        let change = receive_notice(&workspace, notice, now);
        workspace.cases.push(change.case.clone());
        changes.push(change);
    }
    Seed { workspace, changes }
}

/// Valida y aplica una nueva configuración de guardia.
///
/// Solo se permite cuando ninguna guardia está en curso. Las guardias que aún
/// esperan la primera respuesta se reinician con la nueva configuración; las
/// cerradas se conservan (el frontal las reiniciaba porque es una demo local).
pub fn configure_guard(
    ws: &Workspace,
    settings: GuardSettings,
    now: Millis,
) -> Result<(GuardSettings, Vec<CaseChange>), Rejection> {
    let guards: Vec<&Case> = ws
        .cases
        .iter()
        .filter(|case| case.notice.notice_type == NoticeType::Guard)
        .collect();
    if !guards
        .iter()
        .all(|case| can_configure_guard(&case.state) || case.state.phase == Phase::Rejected)
    {
        return Err(Rejection::InvalidTransition(
            "hay una guardia en curso; espera a que termine para cambiar la configuración",
        ));
    }
    let in_day = |minute: i64| (0..DAY_MINUTES).contains(&minute);
    if !in_day(settings.start) || !in_day(settings.end) || settings.start == settings.end {
        return Err(Rejection::InvalidSettings(
            "el turno debe empezar y terminar en horas distintas del día",
        ));
    }
    if !(1..=60).contains(&settings.response_minutes) {
        return Err(Rejection::InvalidSettings(
            "la espera de respuesta debe estar entre 1 y 60 minutos",
        ));
    }
    if !(5..=120).contains(&settings.risk_minutes) {
        return Err(Rejection::InvalidSettings(
            "el margen de riesgo debe estar entre 5 y 120 minutos",
        ));
    }
    if !catalog::APPOINTMENT_DAYS.contains(&settings.receipt_day) {
        return Err(Rejection::InvalidSettings(
            "el día de recepción debe ser lunes (0) o martes (1)",
        ));
    }
    if !field::is_known_worker(&settings.primary) || !field::is_known_worker(&settings.next_primary)
    {
        return Err(Rejection::InvalidSettings(
            "los titulares deben ser trabajadores existentes",
        ));
    }
    if !in_day(settings.summary_at) {
        return Err(Rejection::InvalidSettings(
            "la hora del resumen debe estar dentro del día",
        ));
    }
    let summary_at = if during_guard(settings.summary_at, &settings) {
        settings.end
    } else {
        settings.summary_at
    };
    let guard = GuardSettings {
        summary_at,
        ..settings
    };
    let configured = Workspace {
        guard: guard.clone(),
        ..ws.clone()
    };
    let changes = guards
        .into_iter()
        .filter(|case| case.state.phase == Phase::AwaitGuard)
        .map(|case| {
            let mut change = receive_notice(&configured, case.notice.clone(), now);
            change.history.insert(
                0,
                HistoryEntry {
                    at: now,
                    text: "Configuración de guardia actualizada: aviso reiniciado.".to_owned(),
                },
            );
            change
        })
        .collect();
    Ok((guard, changes))
}

/// Cambia la hora del resumen de guardia y reprograma los pendientes.
pub fn set_summary_time(
    ws: &Workspace,
    minute: i64,
    now: Millis,
    tz: Tz,
) -> Result<(GuardSettings, Vec<CaseChange>), Rejection> {
    if !(0..DAY_MINUTES).contains(&minute) {
        return Err(Rejection::InvalidSettings(
            "la hora del resumen debe estar dentro del día",
        ));
    }
    if during_guard(minute, &ws.guard) {
        return Err(Rejection::InvalidSettings(
            "el resumen se envía fuera del turno de guardia",
        ));
    }
    let guard = GuardSettings {
        summary_at: minute,
        ..ws.guard.clone()
    };
    let changes = ws
        .cases
        .iter()
        .filter(|case| {
            case.notice.notice_type == NoticeType::Guard
                && case.state.report.is_some()
                && case.state.summary_sent_at.is_none()
        })
        .map(|case| {
            let mut state = case.state.clone();
            state.summary_due_at = Some(summary_due(now, minute, tz));
            CaseChange {
                case: Case {
                    notice: case.notice.clone(),
                    state,
                },
                history: Vec::new(),
                messages: Vec::new(),
                report: None,
            }
        })
        .collect();
    Ok((guard, changes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::chat::RuleBasedChat;
    use crate::domain::model::Photo;

    const NOW: Millis = 1_800_000_000_000;
    const TZ: Tz = chrono_tz::Europe::Madrid;

    struct Demo {
        ws: Workspace,
        now: Millis,
        chat: RuleBasedChat,
    }

    impl Demo {
        fn new() -> Self {
            Self {
                ws: initial_workspace(NOW, catalog::default_guard()).workspace,
                now: NOW,
                chat: RuleBasedChat::new().expect("reglas válidas"),
            }
        }

        fn id(&self, notice_type: NoticeType) -> NoticeId {
            self.ws
                .cases
                .iter()
                .find(|case| case.notice.notice_type == notice_type)
                .map(|case| case.notice.id.clone())
                .expect("aviso de cada tipo")
        }

        fn state(&self, notice_type: NoticeType) -> &CaseState {
            let id = self.id(notice_type);
            &self.ws.case(&id).expect("aviso existente").state
        }

        fn act(
            &mut self,
            notice_type: NoticeType,
            action: Action,
        ) -> Result<CaseChange, Rejection> {
            let id = self.id(notice_type);
            let applied =
                apply_action(&self.ws, &id, &action, self.now, TZ).expect("aviso existente");
            if let Some(change) = &applied.change {
                let index = self
                    .ws
                    .cases
                    .iter()
                    .position(|case| case.notice.id == id)
                    .expect("aviso existente");
                self.ws.cases[index] = change.case.clone();
            }
            applied
                .result
                .map(|()| applied.change.expect("una acción aceptada produce cambios"))
        }

        fn reply(&mut self, notice_type: NoticeType, text: &str) -> Result<CaseChange, Rejection> {
            let interpretation = self.chat.interpret_text(text);
            self.act(
                notice_type,
                Action::Reply {
                    text: text.to_owned(),
                    interpretation,
                },
            )
        }

        fn advance(&mut self, minutes: i64) {
            self.now += minutes * MINUTE_MS;
        }
    }

    fn report() -> WorkReport {
        WorkReport {
            notes: "Localizada y reparada la fuga".into(),
            result: "Resuelto".into(),
            materials: "Junta de 1/2\"".into(),
            observations: String::new(),
            photos: vec![Photo {
                name: "fuga.jpg".into(),
                data: "data:image/jpeg;base64,AAAA".into(),
            }],
            signature: Some("data:image/png;base64,BBBB".into()),
            justification: None,
        }
    }

    fn marcos() -> WorkerId {
        WorkerId::new("marcos")
    }

    #[test]
    fn initial_workspace_sends_guard_to_primary() {
        let demo = Demo::new();
        let guard = demo.state(NoticeType::Guard);
        assert_eq!(guard.phase, Phase::AwaitGuard);
        assert_eq!(guard.guard_worker, Some(marcos()));
        assert_eq!(guard.receipt_minute, 22 * 60 + 20);
        for notice_type in [NoticeType::Normal, NoticeType::Urgent, NoticeType::Diy] {
            assert_eq!(demo.state(notice_type).phase, Phase::Incoming);
        }
    }

    #[test]
    fn normal_notice_full_circuit() {
        let mut demo = Demo::new();
        let accepted = demo
            .act(NoticeType::Normal, Action::Accept)
            .expect("aceptar");
        assert_eq!(accepted.case.state.phase, Phase::Negotiating);
        assert_eq!(accepted.messages[0].from, Sender::Agent);

        let offer = demo
            .reply(NoticeType::Normal, "El lunes por la tarde")
            .expect("disponibilidad");
        let slot = offer.case.state.offer.clone().expect("franja propuesta");
        assert_eq!((slot.day, slot.start), (0, 900));
        assert!(
            offer.messages[1]
                .text
                .contains("lunes 14 de diciembre, 15:00–15:45")
        );

        let agreed = demo
            .reply(NoticeType::Normal, "Sí, perfecto")
            .expect("conformidad");
        assert_eq!(agreed.case.state.phase, Phase::Review);

        let confirmed = demo
            .act(NoticeType::Normal, Action::Approve)
            .expect("aprobar");
        assert_eq!(confirmed.case.state.phase, Phase::Confirmed);
        let worker_message = confirmed.messages.last().expect("aviso al trabajador");
        assert_eq!(worker_message.to, Some(marcos()));
        assert!(
            worker_message.card.is_some(),
            "el aviso al trabajador lleva tarjeta"
        );

        assert_eq!(
            demo.act(
                NoticeType::Normal,
                Action::Advance {
                    actor: WorkerId::new("elena")
                }
            ),
            Err(Rejection::NotAssigned)
        );
        for expected in [
            Phase::Travelling,
            Phase::Arrived,
            Phase::Working,
            Phase::PendingClose,
        ] {
            demo.advance(5);
            let change = demo
                .act(NoticeType::Normal, Action::Advance { actor: marcos() })
                .expect("avanzar");
            assert_eq!(change.case.state.phase, expected);
        }
        let invalid = WorkReport {
            photos: vec![],
            ..report()
        };
        assert_eq!(
            demo.act(
                NoticeType::Normal,
                Action::Close {
                    actor: marcos(),
                    report: invalid
                }
            ),
            Err(Rejection::InvalidReport)
        );
        let closed = demo
            .act(
                NoticeType::Normal,
                Action::Close {
                    actor: marcos(),
                    report: report(),
                },
            )
            .expect("cerrar parte");
        assert_eq!(closed.case.state.phase, Phase::Finished);
        assert_eq!(closed.report.map(|(worker, _)| worker), Some(marcos()));
        let state = &closed.case.state;
        assert!(
            state.departed_at < state.arrived_at && state.work_started_at < state.work_ended_at
        );
    }

    #[test]
    fn actions_out_of_phase_are_rejected() {
        let mut demo = Demo::new();
        assert!(matches!(
            demo.act(NoticeType::Normal, Action::Approve),
            Err(Rejection::InvalidTransition(_))
        ));
        assert!(matches!(
            demo.act(NoticeType::Guard, Action::Accept),
            Err(Rejection::InvalidTransition(_))
        ));
        demo.act(NoticeType::Normal, Action::Reject)
            .expect("rechazar");
        assert!(matches!(
            demo.act(NoticeType::Normal, Action::Accept),
            Err(Rejection::InvalidTransition(_))
        ));
    }

    #[test]
    fn change_of_time_requires_client_validation() {
        let mut demo = Demo::new();
        demo.act(NoticeType::Direct, Action::Accept)
            .expect("aceptar");
        demo.reply(NoticeType::Direct, "el martes de 12 a 14")
            .expect("disponibilidad");
        demo.reply(NoticeType::Direct, "vale").expect("conformidad");
        let offer = demo
            .state(NoticeType::Direct)
            .offer
            .clone()
            .expect("franja");
        let moved = Slot {
            start: offer.start + 60,
            ..offer.clone()
        };
        let change = demo
            .act(NoticeType::Direct, Action::Modify { slot: moved })
            .expect("modificar");
        assert_eq!(change.case.state.phase, Phase::Negotiating);
        assert!(
            change.messages[0]
                .text
                .contains("¿Le viene bien este nuevo horario?")
        );
    }

    #[test]
    fn urgent_notice_is_planned_and_claimable() {
        let mut demo = Demo::new();
        let change = demo
            .act(NoticeType::Urgent, Action::Claim { actor: marcos() })
            .expect("coger urgente");
        assert_eq!(change.case.state.phase, Phase::Confirmed);
        assert!(
            change
                .history
                .iter()
                .any(|entry| entry.text.contains("Marcos Vidal aceptó"))
        );
        assert_eq!(
            demo.act(
                NoticeType::Urgent,
                Action::Claim {
                    actor: WorkerId::new("elena")
                }
            ),
            Err(Rejection::NotAvailable)
        );
    }

    #[test]
    fn urgent_accept_proposes_plan_for_office() {
        let mut demo = Demo::new();
        let change = demo
            .act(NoticeType::Urgent, Action::Accept)
            .expect("aceptar");
        assert_eq!(change.case.state.phase, Phase::Review);
        let confirmed = demo
            .act(NoticeType::Urgent, Action::Approve)
            .expect("aprobar");
        assert_eq!(confirmed.case.state.phase, Phase::Confirmed);
    }

    #[test]
    fn guard_escalates_through_backup_to_office() {
        let mut demo = Demo::new();
        assert_eq!(
            demo.act(
                NoticeType::Guard,
                Action::GuardReply {
                    actor: WorkerId::new("elena"),
                    accepted: true
                }
            ),
            Err(Rejection::NotAssigned)
        );
        let backup = demo
            .act(
                NoticeType::Guard,
                Action::GuardReply {
                    actor: marcos(),
                    accepted: false,
                },
            )
            .expect("rechazar guardia");
        assert_eq!(backup.case.state.guard_worker, Some(WorkerId::new("elena")));
        assert!(
            backup
                .history
                .iter()
                .any(|entry| entry.text.contains("relevo autorizado"))
        );

        demo.advance(11);
        let id = demo.id(NoticeType::Guard);
        let changes = tick_all(&demo.ws, demo.now, TZ);
        let escalated = changes
            .iter()
            .find(|change| change.case.notice.id == id)
            .expect("la falta de respuesta escala");
        assert_eq!(escalated.case.state.phase, Phase::Routing);
        assert!(
            escalated
                .messages
                .iter()
                .any(|message| message.from == Sender::Manager)
        );
    }

    #[test]
    fn guard_accept_confirms_and_summary_is_sent_outside_guard_hours() {
        let mut demo = Demo::new();
        let accepted = demo
            .act(
                NoticeType::Guard,
                Action::GuardReply {
                    actor: marcos(),
                    accepted: true,
                },
            )
            .expect("aceptar guardia");
        assert_eq!(accepted.case.state.phase, Phase::Confirmed);
        for _ in 0..4 {
            demo.advance(5);
            demo.act(NoticeType::Guard, Action::Advance { actor: marcos() })
                .expect("avanzar");
        }
        let closed = demo
            .act(
                NoticeType::Guard,
                Action::Close {
                    actor: marcos(),
                    report: report(),
                },
            )
            .expect("cerrar");
        let due = closed
            .case
            .state
            .summary_due_at
            .expect("resumen programado");
        assert!(due > demo.now);
        let due_local = local(due, TZ);
        assert_eq!((due_local.hour(), due_local.minute()), (8, 0));

        demo.now = due;
        let changes = tick_all(&demo.ws, demo.now, TZ);
        let summary = changes
            .iter()
            .flat_map(|change| change.messages.iter())
            .find(|message| message.from == Sender::Manager)
            .expect("resumen enviado");
        assert!(
            summary
                .text
                .starts_with("Resumen de guardia · SIN-2026-0484")
        );
        assert!(summary.text.contains("Firma del cliente adjunta"));
    }

    #[test]
    fn deadline_is_logged_once() {
        let mut demo = Demo::new();
        demo.advance(241);
        let changes = tick_all(&demo.ws, demo.now, TZ);
        let urgent = demo.id(NoticeType::Urgent);
        let change = changes
            .iter()
            .find(|change| change.case.notice.id == urgent)
            .expect("vence el urgente");
        assert!(change.case.state.deadline_logged);
        demo.ws.cases = demo
            .ws
            .cases
            .iter()
            .map(|case| {
                changes
                    .iter()
                    .find(|change| change.case.notice.id == case.notice.id)
                    .map_or_else(|| case.clone(), |change| change.case.clone())
            })
            .collect();
        assert!(
            tick_all(&demo.ws, demo.now, TZ)
                .iter()
                .all(|change| change.case.notice.id != urgent)
        );
    }

    #[test]
    fn guard_settings_are_validated() {
        let demo = Demo::new();
        let invalid = GuardSettings {
            response_minutes: 0,
            ..demo.ws.guard.clone()
        };
        assert!(matches!(
            configure_guard(&demo.ws, invalid, demo.now),
            Err(Rejection::InvalidSettings(_))
        ));
        let (guard, changes) = configure_guard(
            &demo.ws,
            GuardSettings {
                response_minutes: 15,
                summary_at: 23 * 60,
                ..demo.ws.guard.clone()
            },
            demo.now,
        )
        .expect("configuración válida");
        assert_eq!(
            guard.summary_at, guard.end,
            "el resumen se mueve fuera del turno"
        );
        assert_eq!(changes.len(), 1, "se reinicia la guardia en espera");
        assert!(matches!(
            set_summary_time(&demo.ws, 23 * 60, demo.now, TZ),
            Err(Rejection::InvalidSettings(_))
        ));
    }

    #[test]
    fn summary_due_rolls_over_to_next_day() {
        let due = summary_due(NOW, 0, TZ);
        assert!(due >= NOW && due - NOW <= DAY_MINUTES * MINUTE_MS);
        assert_eq!(remaining_text(3_661_000), "01:01:01");
        assert_eq!(remaining_text(-5), "00:00:00");
    }
}
