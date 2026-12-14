//! Reglas del trabajo de campo: posición, disponibilidad, reserva, visibilidad
//! y validación del parte.
//!
//! Versión en Rust de `src/field.ts`.

use std::sync::LazyLock;

use regex::Regex;

use super::catalog::{self, DAY_MINUTES, RESULTS, can_work, find_worker};
use super::model::{
    Case, CaseState, Millis, Notice, NoticeType, Phase, Point, Preference, WorkReport, WorkerId,
    Workspace,
};
use super::planning::{self, Availability};

/// Distancia de la cuadrícula redondeada a décimas (km ficticios).
pub fn distance(a: Point, b: Point) -> f64 {
    (((a.x - b.x).abs() + (a.y - b.y).abs()) * 10.0).round() / 10.0
}

/// Trayecto estimado en minutos para una distancia.
pub fn eta(km: f64) -> i64 {
    if km == 0.0 {
        0
    } else {
        (5.0 + km * 3.0).ceil() as i64
    }
}

/// `Math.sign` de JavaScript (0 para 0).
fn sign(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// Posición simulada del trabajador en el mapa.
pub fn worker_position(ws: &Workspace, worker: &WorkerId, now: Millis) -> Point {
    let base = find_worker(worker).map_or(Point::new(0.0, 0.0), |item| item.base);
    // Último desplazamiento; ante empate, el primero de la lista.
    let last = ws
        .cases
        .iter()
        .filter(|case| {
            case.state.appointment.as_ref().map(|slot| &slot.worker) == Some(worker)
                && case.state.departed_at.is_some()
        })
        .fold(None::<&Case>, |best, case| match best {
            Some(current) if current.state.departed_at >= case.state.departed_at => Some(current),
            _ => Some(case),
        });
    let Some(last) = last else {
        return base;
    };
    let goal = last.notice.location;
    if last.state.arrived_at.is_some() {
        return goal;
    }
    let from = last.state.departure_point.unwrap_or(base);
    let departed = last.state.departed_at.unwrap_or(now);
    let progress = ((now - departed).max(0) as f64 / 35_000.0).min(0.95);
    let horizontal = (goal.x - from.x).abs();
    let travelled = (horizontal + (goal.y - from.y).abs()) * progress;
    if travelled <= horizontal {
        Point::new(from.x + sign(goal.x - from.x) * travelled, from.y)
    } else {
        Point::new(
            goal.x,
            from.y + sign(goal.y - from.y) * (travelled - horizontal),
        )
    }
}

/// Aproximación del trabajador a un aviso: posición, km y trayecto.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Approach {
    /// Posición actual.
    pub from: Point,
    /// Distancia.
    pub km: f64,
    /// Trayecto en minutos.
    pub eta: i64,
}

/// Calcula la aproximación del trabajador al aviso.
pub fn approach(ws: &Workspace, notice: &Notice, worker: &WorkerId, now: Millis) -> Approach {
    let from = worker_position(ws, worker, now);
    let km = distance(from, notice.location);
    Approach {
        from,
        km,
        eta: eta(km),
    }
}

/// Indica si el trabajador puede atender el aviso con la agenda actual.
pub fn availability(
    ws: &Workspace,
    state: &CaseState,
    notice: &Notice,
    worker: &WorkerId,
    now: Millis,
) -> bool {
    if !can_work(worker, notice.skill) {
        return false;
    }
    let is_guard = notice.notice_type == NoticeType::Guard;
    let busy = ws.cases.iter().any(|case| {
        case.notice.id != notice.id
            && case.state.appointment.as_ref().map(|slot| &slot.worker) == Some(worker)
            && case.state.phase.is_on_site()
            && (case.notice.notice_type == NoticeType::Guard) == is_guard
    });
    if busy {
        return false;
    }
    if is_guard {
        return state.guard_worker.as_ref() == Some(worker)
            && planning::find_plan(state, notice, ws, now, false).is_some();
    }
    let permitted =
        find_worker(worker).is_some_and(|item| item.permissions.contains(&notice.notice_type));
    if !permitted
        || state.reserved_by.as_ref().is_some_and(|id| id != worker)
        || state
            .appointment
            .as_ref()
            .is_some_and(|slot| &slot.worker != worker)
    {
        return false;
    }
    let candidate = CaseState {
        worker: Preference::Worker(worker.clone()),
        ..state.clone()
    };
    if notice.notice_type == NoticeType::Urgent {
        return planning::find_plan(&candidate, notice, ws, now, false).is_some();
    }
    planning::find_slots(&Availability::whole_shift(), &candidate, notice, ws)
        .optimized
        .is_some()
}

/// Indica si el trabajador puede coger (reservar) el aviso.
pub fn can_claim(
    ws: &Workspace,
    state: &CaseState,
    notice: &Notice,
    worker: &WorkerId,
    now: Millis,
) -> bool {
    matches!(notice.notice_type, NoticeType::Normal | NoticeType::Urgent)
        && state.phase == Phase::Incoming
        && state.reserved_by.is_none()
        && state.appointment.is_none()
        && availability(ws, state, notice, worker, now)
}

/// Indica si el trabajador puede ver el aviso como trabajo propio.
pub fn can_see_job(state: &CaseState, notice: &Notice, worker: &WorkerId) -> bool {
    match &state.appointment {
        Some(slot) => &slot.worker == worker,
        None => {
            state.reserved_by.as_ref() == Some(worker)
                || (notice.notice_type == NoticeType::Guard
                    && state.phase == Phase::AwaitGuard
                    && state.guard_worker.as_ref() == Some(worker))
        }
    }
}

/// Estado operativo del trabajador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerStatus {
    /// En una intervención (camino, llegada o trabajo).
    OnSite(Phase),
    /// Con una visita en curso según la agenda simulada.
    Busy,
    /// Libre.
    Available,
}

/// Estado del trabajador en el instante `now`.
pub fn worker_status(ws: &Workspace, worker: &WorkerId, now: Millis) -> WorkerStatus {
    if let Some(active) = ws.cases.iter().find(|case| {
        case.state.appointment.as_ref().map(|slot| &slot.worker) == Some(worker)
            && case.state.phase.is_on_site()
    }) {
        return WorkerStatus::OnSite(active.state.phase);
    }
    let current = ws.clock.minute_at(now);
    let busy = planning::calendar(ws, None, false).iter().any(|entry| {
        let start = f64::from(entry.day) * DAY_MINUTES as f64 + entry.start;
        &entry.worker == worker && current >= start && current < start + entry.duration
    });
    if busy {
        WorkerStatus::Busy
    } else {
        WorkerStatus::Available
    }
}

static IMAGE_DATA: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^data:image/(?:jpeg|png|webp);base64,[A-Za-z0-9+/=]+$").ok());

fn is_image(data: &str) -> bool {
    IMAGE_DATA
        .as_ref()
        .is_some_and(|regex| regex.is_match(data))
}

/// Valida el parte: informe, resultado, material, fotos y firma o justificación.
///
/// Mismos límites que `validReport` en el frontal.
pub fn valid_report(report: &WorkReport) -> bool {
    let len = |text: &str| text.chars().count();
    let photos_ok = !report.photos.is_empty()
        && report.photos.len() <= 3
        && report.photos.iter().all(|photo| {
            !photo.name.is_empty()
                && len(&photo.name) <= 120
                && photo.data.len() <= 80_000
                && is_image(&photo.data)
        });
    let signature_ok = match &report.signature {
        Some(signature) => signature.len() <= 110_000 && is_image(signature),
        None => report
            .justification
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty() && len(text) <= 500),
    };
    !report.notes.trim().is_empty()
        && len(&report.notes) <= 1600
        && !report.materials.trim().is_empty()
        && len(&report.materials) <= 600
        && len(&report.observations) <= 800
        && RESULTS.contains(&report.result.as_str())
        && photos_ok
        && signature_ok
}

/// Indica si el trabajador existe en el catálogo.
pub fn is_known_worker(worker: &WorkerId) -> bool {
    catalog::find_worker(worker).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::model::Photo;

    fn report() -> WorkReport {
        WorkReport {
            notes: "Sustituida la junta".into(),
            result: "Resuelto".into(),
            materials: "Sin material".into(),
            observations: String::new(),
            photos: vec![Photo {
                name: "foto.jpg".into(),
                data: "data:image/jpeg;base64,AAAA".into(),
            }],
            signature: None,
            justification: Some("Cliente ausente".into()),
        }
    }

    #[test]
    fn valid_report_requires_photo_and_signature_or_justification() {
        assert!(valid_report(&report()));
        assert!(!valid_report(&WorkReport {
            photos: vec![],
            ..report()
        }));
        assert!(!valid_report(&WorkReport {
            justification: None,
            ..report()
        }));
        assert!(!valid_report(&WorkReport {
            result: "Hecho".into(),
            ..report()
        }));
        assert!(!valid_report(&WorkReport {
            photos: vec![Photo {
                name: "x.gif".into(),
                data: "data:image/gif;base64,AAAA".into()
            }],
            ..report()
        }));
    }

    #[test]
    fn distance_and_eta_match_frontend() {
        assert_eq!(distance(Point::new(3.0, 3.0), Point::new(7.0, 4.0)), 5.0);
        assert_eq!(eta(5.0), 20);
        assert_eq!(eta(0.0), 0);
    }
}
