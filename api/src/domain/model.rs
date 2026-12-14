//! Tipos del dominio de avisos.
//!
//! Reproducen los tipos de `src/demo.ts` y `src/scenarios.ts` del frontal. Los
//! instantes se guardan como milisegundos desde la época Unix (`i64`) para que
//! la aritmética de plazos sea idéntica a la del frontal; la capa HTTP los
//! convierte a RFC 3339.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Milisegundos desde la época Unix.
pub type Millis = i64;

/// Identificador de un aviso (por ejemplo, `SIN-2026-0482`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NoticeId(pub String);

impl NoticeId {
    /// Devuelve el identificador como texto.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NoticeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Identificador de un trabajador del catálogo (por ejemplo, `marcos`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkerId(pub String);

impl WorkerId {
    /// Crea un identificador a partir de un texto.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Devuelve el identificador como texto.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Los cinco tipos de aviso que define `AGENTS.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeType {
    /// Siniestro normal: se programa sin cuenta atrás.
    Normal,
    /// Siniestro urgente: 4 h de atención desde la recepción.
    Urgent,
    /// Siniestro de guardia: 3 h para llegar.
    Guard,
    /// Bricolaje: prioriza la proximidad.
    Diy,
    /// Cliente propio de DASEF.
    Direct,
}

impl NoticeType {
    /// Todos los tipos, en el orden del frontal.
    pub const ALL: [NoticeType; 5] = [
        NoticeType::Normal,
        NoticeType::Urgent,
        NoticeType::Guard,
        NoticeType::Diy,
        NoticeType::Direct,
    ];

    /// Nombre visible en español.
    pub fn label(self) -> &'static str {
        match self {
            NoticeType::Normal => "Siniestro normal",
            NoticeType::Urgent => "Siniestro urgente",
            NoticeType::Guard => "Siniestro de guardia",
            NoticeType::Diy => "Bricolaje",
            NoticeType::Direct => "Cliente propio DASEF",
        }
    }

    /// Identificador estable usado en JSON y en la base de datos.
    pub fn as_str(self) -> &'static str {
        match self {
            NoticeType::Normal => "normal",
            NoticeType::Urgent => "urgent",
            NoticeType::Guard => "guard",
            NoticeType::Diy => "diy",
            NoticeType::Direct => "direct",
        }
    }

    /// Plazo en minutos desde la recepción, solo para avisos prioritarios.
    pub fn priority_minutes(self) -> Option<i64> {
        match self {
            NoticeType::Urgent => Some(240),
            NoticeType::Guard => Some(180),
            _ => None,
        }
    }

    /// Indica si el aviso tiene plazo (urgente o guardia).
    pub fn is_priority(self) -> bool {
        self.priority_minutes().is_some()
    }
}

/// Especialidad requerida por un aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Skill {
    /// Fontanería.
    Fontaneria,
    /// Mantenimiento.
    Mantenimiento,
}

impl Skill {
    /// Nombre visible en español.
    pub fn label(self) -> &'static str {
        match self {
            Skill::Fontaneria => "Fontanería",
            Skill::Mantenimiento => "Mantenimiento",
        }
    }
}

/// Punto en la cuadrícula ficticia del mapa de la demostración.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Coordenada horizontal.
    pub x: f64,
    /// Coordenada vertical.
    pub y: f64,
}

impl Point {
    /// Crea un punto.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Datos del aviso tal como llegan del origen (aseguradora o cliente directo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// Identificador del expediente.
    pub id: NoticeId,
    /// Tipo de aviso.
    pub notice_type: NoticeType,
    /// Origen del aviso (aseguradora, central nocturna, solicitud directa).
    pub origin: String,
    /// Nombre del cliente.
    pub customer: String,
    /// Dirección de la intervención.
    pub address: String,
    /// Zona o barrio.
    pub area: String,
    /// Teléfono de contacto.
    pub phone: String,
    /// Título breve.
    pub title: String,
    /// Descripción del problema.
    pub description: String,
    /// Ubicación en la cuadrícula de la demo.
    pub location: Point,
    /// Especialidad requerida.
    pub skill: Skill,
    /// Duración estimada inicial, en minutos.
    pub duration: i64,
}

/// Fase de la máquina de estados de un aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Disponible, pendiente de revisión por oficina.
    Incoming,
    /// Coordinando la cita por WhatsApp.
    Negotiating,
    /// Requiere gestión prioritaria de oficina.
    Routing,
    /// En espera del trabajador de guardia.
    AwaitGuard,
    /// Propuesta pendiente de aprobación.
    Review,
    /// Cita confirmada.
    Confirmed,
    /// Trabajador en camino.
    Travelling,
    /// Llegada registrada.
    Arrived,
    /// En intervención.
    Working,
    /// Trabajo terminado, parte pendiente.
    PendingClose,
    /// Parte cerrado.
    Finished,
    /// Aviso rechazado por oficina.
    Rejected,
}

impl Phase {
    /// Etiqueta en español, igual que en el frontal.
    pub fn label(self) -> &'static str {
        match self {
            Phase::Incoming => "Disponible",
            Phase::Negotiating => "Coordinando por WhatsApp",
            Phase::Routing => "Requiere gestión prioritaria",
            Phase::AwaitGuard => "En espera del trabajador de guardia",
            Phase::Review => "Pendiente de aprobación",
            Phase::Confirmed => "Cita confirmada",
            Phase::Travelling => "En camino",
            Phase::Arrived => "Llegada registrada",
            Phase::Working => "En intervención",
            Phase::PendingClose => "Pendiente de cierre",
            Phase::Finished => "Cerrado",
            Phase::Rejected => "Rechazado",
        }
    }

    /// Identificador estable usado en JSON y en la base de datos.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Incoming => "incoming",
            Phase::Negotiating => "negotiating",
            Phase::Routing => "routing",
            Phase::AwaitGuard => "awaitGuard",
            Phase::Review => "review",
            Phase::Confirmed => "confirmed",
            Phase::Travelling => "travelling",
            Phase::Arrived => "arrived",
            Phase::Working => "working",
            Phase::PendingClose => "pendingClose",
            Phase::Finished => "finished",
            Phase::Rejected => "rejected",
        }
    }

    /// Fases en las que el aviso ya no requiere atención.
    pub fn is_terminal(self) -> bool {
        matches!(self, Phase::Finished | Phase::Rejected)
    }

    /// Fases en las que el trabajador está ocupado en la intervención.
    pub fn is_on_site(self) -> bool {
        matches!(self, Phase::Travelling | Phase::Arrived | Phase::Working)
    }
}

/// Franja de agenda: día de la ventana de agenda, minuto de inicio y duración.
///
/// `day` es un índice de la ventana de agenda de la demo (0 = lunes 14,
/// 1 = martes 15, 2 = miércoles 16), igual que en el frontal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    /// Índice del día dentro de la ventana de agenda.
    pub day: u8,
    /// Minuto del día en que empieza la visita.
    pub start: i64,
    /// Duración en minutos.
    pub duration: i64,
    /// Trabajador asignado.
    pub worker: WorkerId,
}

/// Cambio de una visita existente para hacer hueco a una urgencia.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Move {
    /// Identificador de la visita desplazada.
    pub id: String,
    /// Nueva franja de la visita desplazada.
    pub to: Slot,
}

/// Plan para un aviso prioritario: franja, desplazamiento y posible reorganización.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// Franja de llegada propuesta.
    pub slot: Slot,
    /// Minutos de desplazamiento previstos.
    pub travel: f64,
    /// Visita que se desplaza, si la hay.
    #[serde(rename = "move", default, skip_serializing_if = "Option::is_none")]
    pub relocation: Option<Move>,
}

/// Preferencia de oficina sobre el trabajador: automática o uno concreto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Preference {
    /// La propuesta elige el trabajador.
    Auto,
    /// Trabajador elegido por oficina.
    Worker(WorkerId),
}

impl Preference {
    /// Indica si el trabajador encaja con la preferencia.
    pub fn allows(&self, worker: &WorkerId) -> bool {
        match self {
            Preference::Auto => true,
            Preference::Worker(id) => id == worker,
        }
    }
}

impl From<String> for Preference {
    fn from(value: String) -> Self {
        if value == "auto" {
            Preference::Auto
        } else {
            Preference::Worker(WorkerId(value))
        }
    }
}

impl From<Preference> for String {
    fn from(value: Preference) -> Self {
        match value {
            Preference::Auto => "auto".to_owned(),
            Preference::Worker(id) => id.0,
        }
    }
}

/// Resumen del parte que la máquina de estados necesita (sin fotos ni firma).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    /// Trabajo realizado.
    pub notes: String,
    /// Resultado de la intervención.
    pub result: String,
    /// Material utilizado o «Sin material».
    pub materials: String,
    /// Número de fotografías adjuntas.
    pub photo_count: usize,
    /// Indica si el cliente firmó.
    pub signed: bool,
    /// Justificación cuando no hay firma.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// Estado mutable de un aviso dentro de la máquina de estados.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaseState {
    /// Fase actual.
    pub phase: Phase,
    /// Duración estimada en minutos.
    pub duration: i64,
    /// Preferencia de trabajador.
    pub worker: Preference,
    /// Franja propuesta.
    #[serde(default)]
    pub offer: Option<Slot>,
    /// Primera franja válida (sin optimizar recorrido).
    #[serde(default)]
    pub conventional: Option<Slot>,
    /// Cita confirmada.
    #[serde(default)]
    pub appointment: Option<Slot>,
    /// Llamadas registradas por oficina.
    #[serde(default)]
    pub calls: u32,
    /// Instante real de recepción.
    pub received_at: Millis,
    /// Minuto de la agenda simulada en que se recibió.
    pub receipt_minute: i64,
    /// Instante de llegada.
    #[serde(default)]
    pub arrived_at: Option<Millis>,
    /// Instante de cierre o rechazo.
    #[serde(default)]
    pub closed_at: Option<Millis>,
    /// Indica si ya se registró el vencimiento del plazo.
    #[serde(default)]
    pub deadline_logged: bool,
    /// Plan prioritario vigente.
    #[serde(default)]
    pub plan: Option<Plan>,
    /// Trabajador de guardia solicitado.
    #[serde(default)]
    pub guard_worker: Option<WorkerId>,
    /// Límite de respuesta del trabajador de guardia.
    #[serde(default)]
    pub response_by: Option<Millis>,
    /// Trabajadores de guardia ya consultados.
    #[serde(default)]
    pub tried: Vec<WorkerId>,
    /// Indica si ya se escaló por riesgo de plazo.
    #[serde(default)]
    pub guard_risk_alerted: bool,
    /// Inicio del trabajo en guardia.
    #[serde(default)]
    pub guard_work_started_at: Option<Millis>,
    /// Inicio del desplazamiento.
    #[serde(default)]
    pub departed_at: Option<Millis>,
    /// Punto de salida del desplazamiento.
    #[serde(default)]
    pub departure_point: Option<Point>,
    /// Trabajador que reservó el aviso.
    #[serde(default)]
    pub reserved_by: Option<WorkerId>,
    /// Resumen del parte de cierre.
    #[serde(default)]
    pub report: Option<ReportSummary>,
    /// Momento programado para el resumen de guardia.
    #[serde(default)]
    pub summary_due_at: Option<Millis>,
    /// Momento en que se envió el resumen de guardia.
    #[serde(default)]
    pub summary_sent_at: Option<Millis>,
    /// Aceptación del aviso.
    #[serde(default)]
    pub accepted_at: Option<Millis>,
    /// Asignación del trabajador.
    #[serde(default)]
    pub assigned_at: Option<Millis>,
    /// Inicio del trabajo.
    #[serde(default)]
    pub work_started_at: Option<Millis>,
    /// Fin del trabajo.
    #[serde(default)]
    pub work_ended_at: Option<Millis>,
}

/// Aviso con su estado.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Case {
    /// Datos del aviso.
    pub notice: Notice,
    /// Estado de la máquina de estados.
    pub state: CaseState,
}

/// Origen del reloj simulado de la agenda.
///
/// La demo vincula un instante real con un minuto de la agenda (lunes 14 a las
/// 12:05) para poder presentarla cualquier día.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimClock {
    /// Instante real de referencia.
    pub origin_at: Millis,
    /// Minuto de agenda que corresponde a `origin_at`.
    pub origin_minute: i64,
}

impl SimClock {
    /// Minuto de agenda (fraccionario) que corresponde a `now`.
    pub fn minute_at(&self, now: Millis) -> f64 {
        self.origin_minute as f64 + (now - self.origin_at).max(0) as f64 / 60_000.0
    }
}

/// Configuración de guardias, editable por oficina.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardSettings {
    /// Minuto de inicio del turno nocturno.
    pub start: i64,
    /// Minuto de fin del turno nocturno.
    pub end: i64,
    /// Minutos de espera de respuesta.
    pub response_minutes: i64,
    /// Titular del primer día.
    pub primary: WorkerId,
    /// Titular del segundo día.
    pub next_primary: WorkerId,
    /// Día de recepción del aviso de guardia.
    pub receipt_day: u8,
    /// Indica si hay relevo.
    pub backup: bool,
    /// Margen de riesgo en minutos.
    pub risk_minutes: i64,
    /// Minuto del día para enviar el resumen.
    pub summary_at: i64,
}

/// Estado completo de la operativa: configuración, reloj y avisos.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// Configuración de guardias.
    pub guard: GuardSettings,
    /// Reloj simulado de la agenda.
    pub clock: SimClock,
    /// Avisos.
    pub cases: Vec<Case>,
}

impl Workspace {
    /// Busca un aviso por identificador.
    pub fn case(&self, id: &NoticeId) -> Option<&Case> {
        self.cases.iter().find(|case| &case.notice.id == id)
    }
}

/// Emisor de un mensaje de la conversación.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sender {
    /// Asistente de DASEF.
    Agent,
    /// Cliente.
    Client,
    /// Aviso al trabajador.
    Worker,
    /// Aviso al responsable.
    Manager,
}

impl Sender {
    /// Identificador estable usado en la base de datos.
    pub fn as_str(self) -> &'static str {
        match self {
            Sender::Agent => "agent",
            Sender::Client => "client",
            Sender::Worker => "worker",
            Sender::Manager => "manager",
        }
    }
}

/// Tarjeta con mapa y plazos adjunta a un aviso al trabajador.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// Posición del trabajador al recibir el aviso.
    pub from: Point,
    /// Distancia estimada en km.
    pub km: f64,
    /// Trayecto estimado en minutos.
    pub eta: i64,
    /// Duración estimada de la intervención.
    pub duration: i64,
    /// Instante de la tarjeta.
    pub at: Millis,
}

/// Mensaje de la conversación de WhatsApp de un aviso.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Instante del mensaje.
    pub at: Millis,
    /// Emisor.
    pub from: Sender,
    /// Texto.
    pub text: String,
    /// Destinatario cuando es un aviso a un trabajador.
    #[serde(default)]
    pub to: Option<WorkerId>,
    /// Tarjeta adjunta.
    #[serde(default)]
    pub card: Option<Card>,
}

/// Entrada del historial de un aviso.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Instante.
    pub at: Millis,
    /// Descripción.
    pub text: String,
}

/// Fotografía del parte, como `data:` URL.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Photo {
    /// Nombre del fichero.
    pub name: String,
    /// Imagen codificada en base64 (`data:image/...`).
    pub data: String,
}

/// Parte de trabajo completo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkReport {
    /// Trabajo realizado.
    pub notes: String,
    /// Resultado.
    pub result: String,
    /// Material utilizado o «Sin material».
    pub materials: String,
    /// Observaciones opcionales.
    pub observations: String,
    /// Fotografías (de una a tres).
    pub photos: Vec<Photo>,
    /// Firma del cliente.
    #[serde(default)]
    pub signature: Option<String>,
    /// Justificación si no hay firma.
    #[serde(default)]
    pub justification: Option<String>,
}

impl WorkReport {
    /// Resumen sin imágenes para la máquina de estados.
    pub fn summary(&self) -> ReportSummary {
        ReportSummary {
            notes: self.notes.clone(),
            result: self.result.clone(),
            materials: self.materials.clone(),
            photo_count: self.photos.len(),
            signed: self.signature.is_some(),
            justification: self.justification.clone(),
        }
    }
}
