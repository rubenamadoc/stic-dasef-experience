//! Catálogo de la demostración: trabajadores, agenda fija, guardias y avisos
//! ficticios.
//!
//! Es la versión en Rust de `src/scenarios.ts` y de `workerPermissions` en
//! `src/field.ts`. Los trabajadores y la agenda siguen siendo datos de
//! demostración; pasarlos a tablas es parte de un incremento posterior.

use super::model::{GuardSettings, Notice, NoticeId, NoticeType, Point, Skill, Slot, WorkerId};

/// Milisegundos de un minuto.
pub const MINUTE_MS: i64 = 60_000;
/// Minutos de un día.
pub const DAY_MINUTES: i64 = 1440;
/// Inicio de la jornada ordinaria (09:00).
pub const SHIFT_FROM: i64 = 540;
/// Fin de la jornada ordinaria (18:00).
pub const SHIFT_UNTIL: i64 = 1080;
/// Minuto de agenda en que se reciben los avisos ordinarios de la demo (lunes, 12:05).
pub const URGENT_RECEIPT: i64 = 12 * 60 + 5;
/// Duraciones admitidas para una visita, en minutos.
pub const DURATIONS: [i64; 8] = [15, 30, 45, 60, 75, 90, 105, 120];
/// Días con agenda para concertar citas (lunes y martes).
pub const APPOINTMENT_DAYS: [u8; 2] = [0, 1];
/// Resultados admitidos en el parte.
pub const RESULTS: [&str; 3] = ["Resuelto", "Resuelto parcialmente", "Requiere seguimiento"];

/// Día de la ventana de agenda.
#[derive(Debug)]
pub struct AgendaDay {
    /// Etiqueta larga.
    pub label: &'static str,
    /// Etiqueta corta.
    pub short: &'static str,
    /// Fecha ISO 8601.
    pub date: &'static str,
}

/// Ventana de agenda de la demo.
pub const DAYS: [AgendaDay; 3] = [
    AgendaDay {
        label: "Lunes 14 de diciembre",
        short: "Lun 14",
        date: "2026-12-14",
    },
    AgendaDay {
        label: "Martes 15 de diciembre",
        short: "Mar 15",
        date: "2026-12-15",
    },
    AgendaDay {
        label: "Miércoles 16 de diciembre",
        short: "Mié 16",
        date: "2026-12-16",
    },
];

/// Trabajador de campo.
#[derive(Debug)]
pub struct Worker {
    /// Identificador.
    pub id: &'static str,
    /// Nombre completo.
    pub name: &'static str,
    /// Iniciales.
    pub initials: &'static str,
    /// Especialidad principal.
    pub role: Skill,
    /// Especialidades que puede atender.
    pub skills: &'static [Skill],
    /// Base de salida.
    pub base: Point,
    /// Tipos de aviso que puede coger.
    pub permissions: &'static [NoticeType],
}

const WORKERS: [Worker; 2] = [
    Worker {
        id: "marcos",
        name: "Marcos Vidal",
        initials: "MV",
        role: Skill::Fontaneria,
        skills: &[Skill::Fontaneria, Skill::Mantenimiento],
        base: Point::new(3.0, 3.0),
        permissions: &[NoticeType::Normal, NoticeType::Urgent, NoticeType::Direct],
    },
    Worker {
        id: "elena",
        name: "Elena Ruiz",
        initials: "ER",
        role: Skill::Mantenimiento,
        skills: &[Skill::Mantenimiento, Skill::Fontaneria],
        base: Point::new(6.0, 4.0),
        permissions: &[
            NoticeType::Normal,
            NoticeType::Urgent,
            NoticeType::Diy,
            NoticeType::Direct,
        ],
    },
];

/// Trabajadores del catálogo.
pub fn workers() -> &'static [Worker] {
    &WORKERS
}

/// Busca un trabajador por identificador.
pub fn find_worker(id: &WorkerId) -> Option<&'static Worker> {
    WORKERS.iter().find(|worker| worker.id == id.as_str())
}

/// Nombre del trabajador, o su identificador si no está en el catálogo.
pub fn worker_name(id: &WorkerId) -> String {
    find_worker(id).map_or_else(|| id.to_string(), |worker| worker.name.to_owned())
}

/// Indica si el trabajador tiene la especialidad.
pub fn can_work(id: &WorkerId, skill: Skill) -> bool {
    find_worker(id).is_some_and(|worker| worker.skills.contains(&skill))
}

/// Visita fija de la agenda de la demo.
#[derive(Debug)]
pub struct Stop {
    /// Identificador.
    pub id: &'static str,
    /// Trabajador.
    pub worker: &'static str,
    /// Día de la ventana de agenda.
    pub day: u8,
    /// Minuto de inicio.
    pub start: i64,
    /// Duración en minutos.
    pub duration: i64,
    /// Zona.
    pub area: &'static str,
    /// Ubicación.
    pub location: Point,
    /// Indica si oficina puede desplazarla para atender una urgencia.
    pub movable: bool,
}

const STOPS: [Stop; 7] = [
    Stop {
        id: "VIS-101",
        worker: "marcos",
        day: 0,
        start: 540,
        duration: 90,
        area: "Patraix",
        location: Point::new(2.0, 2.0),
        movable: false,
    },
    Stop {
        id: "VIS-102",
        worker: "marcos",
        day: 0,
        start: 690,
        duration: 120,
        area: "Russafa",
        location: Point::new(3.0, 3.0),
        movable: true,
    },
    Stop {
        id: "VIS-103",
        worker: "marcos",
        day: 1,
        start: 540,
        duration: 60,
        area: "Benimaclet",
        location: Point::new(4.0, 6.0),
        movable: false,
    },
    Stop {
        id: "VIS-201",
        worker: "elena",
        day: 0,
        start: 540,
        duration: 120,
        area: "Camins al Grau",
        location: Point::new(5.0, 4.0),
        movable: false,
    },
    Stop {
        id: "VIS-202",
        worker: "elena",
        day: 0,
        start: 780,
        duration: 90,
        area: "Cabanyal",
        location: Point::new(7.0, 4.0),
        movable: true,
    },
    Stop {
        id: "VIS-203",
        worker: "elena",
        day: 0,
        start: 900,
        duration: 90,
        area: "Cabanyal",
        location: Point::new(7.0, 6.0),
        movable: false,
    },
    Stop {
        id: "VIS-204",
        worker: "elena",
        day: 1,
        start: 600,
        duration: 120,
        area: "Algirós",
        location: Point::new(5.0, 5.0),
        movable: false,
    },
];

/// Visitas fijas de la agenda.
pub fn stops() -> &'static [Stop] {
    &STOPS
}

/// Configuración de guardia por defecto (22:00–06:00, 10 min de respuesta).
pub fn default_guard() -> GuardSettings {
    GuardSettings {
        start: 22 * 60,
        end: 6 * 60,
        response_minutes: 10,
        primary: WorkerId::new("marcos"),
        next_primary: WorkerId::new("elena"),
        receipt_day: 0,
        backup: true,
        risk_minutes: 30,
        summary_at: 8 * 60,
    }
}

/// Turno de guardia de un día.
#[derive(Debug)]
pub struct GuardTurn {
    /// Día de la ventana de agenda.
    pub day: u8,
    /// Titular.
    pub primary: WorkerId,
    /// Relevo.
    pub backup: WorkerId,
}

/// Calendario de guardias de los días con agenda.
pub fn guard_calendar(settings: &GuardSettings) -> Vec<GuardTurn> {
    APPOINTMENT_DAYS
        .iter()
        .map(|&day| {
            let primary = if day == 0 {
                settings.primary.clone()
            } else {
                settings.next_primary.clone()
            };
            let backup = WORKERS
                .iter()
                .find(|worker| worker.id != primary.as_str())
                .map_or_else(|| primary.clone(), |worker| WorkerId::new(worker.id));
            GuardTurn {
                day,
                primary,
                backup,
            }
        })
        .collect()
}

/// Orden de consulta de la guardia: titular y, si procede, relevo.
pub fn guard_roster(settings: &GuardSettings) -> Vec<WorkerId> {
    let calendar = guard_calendar(settings);
    let Some(turn) = calendar
        .into_iter()
        .find(|turn| turn.day == settings.receipt_day)
    else {
        return Vec::new();
    };
    if settings.backup && turn.backup != turn.primary {
        vec![turn.primary, turn.backup]
    } else {
        vec![turn.primary]
    }
}

/// Minuto de agenda en que se recibe el aviso de guardia de la demo.
pub fn guard_receipt(settings: &GuardSettings) -> i64 {
    let span = (settings.end - settings.start + DAY_MINUTES).rem_euclid(DAY_MINUTES);
    i64::from(settings.receipt_day) * DAY_MINUTES + settings.start + (span / 2).min(20)
}

/// Visita de agenda en formato de franja.
pub fn stop_slot(stop: &Stop) -> Slot {
    Slot {
        day: stop.day,
        start: stop.start,
        duration: stop.duration,
        worker: WorkerId::new(stop.worker),
    }
}

/// Avisos ficticios de la demostración (uno por tipo).
pub fn demo_notices() -> Vec<Notice> {
    let notice = |id: &str,
                  notice_type: NoticeType,
                  origin: &str,
                  customer: &str,
                  address: &str,
                  area: &str,
                  phone: &str,
                  title: &str,
                  description: &str,
                  location: Point,
                  skill: Skill,
                  duration: i64| Notice {
        id: NoticeId(id.to_owned()),
        notice_type,
        origin: origin.to_owned(),
        customer: customer.to_owned(),
        address: address.to_owned(),
        area: area.to_owned(),
        phone: phone.to_owned(),
        title: title.to_owned(),
        description: description.to_owned(),
        location,
        skill,
        duration,
    };
    vec![
        notice(
            "SIN-2026-0482",
            NoticeType::Normal,
            "Seguros Horizonte",
            "Laura Martín",
            "C/ Río Júcar, 24 · 2.º B",
            "Valencia",
            "600 000 482",
            "Filtración de agua en cocina",
            "El cliente detecta humedad bajo el fregadero. La aseguradora solicita localizar el origen de la filtración y realizar una primera intervención.",
            Point::new(2.0, 4.0),
            Skill::Fontaneria,
            45,
        ),
        notice(
            "SIN-2026-0483",
            NoticeType::Urgent,
            "Mutua Levante",
            "Pablo Torres",
            "C/ del Doctor Lluch, 58",
            "Cabanyal · Valencia",
            "600 000 483",
            "Fuga activa en vivienda",
            "La aseguradora solicita atención urgente por una fuga activa en el cuarto de baño. El cliente está en la vivienda.",
            Point::new(7.0, 4.0),
            Skill::Fontaneria,
            60,
        ),
        notice(
            "SIN-2026-0484",
            NoticeType::Guard,
            "Seguros Horizonte · Central nocturna",
            "Nuria Vidal",
            "C/ de Jesús, 102",
            "Patraix · Valencia",
            "600 000 484",
            "Rotura de tubería durante la guardia",
            "La central nocturna ha recibido una alerta por una rotura con salida de agua en el pasillo de la vivienda.",
            Point::new(2.0, 2.0),
            Skill::Fontaneria,
            60,
        ),
        notice(
            "BRI-2026-0485",
            NoticeType::Diy,
            "Seguros Horizonte · Servicio de bricolaje",
            "Inés Gil",
            "C/ del Progrés, 39",
            "Cabanyal · Valencia",
            "600 000 485",
            "Montaje de estantería y soporte",
            "Montaje programado de una estantería y un soporte en el salón.",
            Point::new(7.0, 5.0),
            Skill::Mantenimiento,
            45,
        ),
        notice(
            "DAS-2026-0486",
            NoticeType::Direct,
            "Solicitud directa a DASEF",
            "Javier Beltrán",
            "C/ de Cádiz, 31",
            "Russafa · Valencia",
            "600 000 486",
            "Revisión de grifería",
            "Cliente directo que solicita una cita para revisar el grifo del baño y sustituir el aireador.",
            Point::new(3.0, 3.0),
            Skill::Fontaneria,
            30,
        ),
    ]
}

/// Hora `HH:MM` de un minuto del día.
pub fn time_text(minutes: i64) -> String {
    format!(
        "{:02}:{:02}",
        minutes.div_euclid(60),
        minutes.rem_euclid(60)
    )
}

/// Texto de una franja, por ejemplo «Lunes 14 de diciembre, 12:15–13:15».
pub fn slot_text(slot: &Slot) -> String {
    let label = DAYS
        .get(usize::from(slot.day))
        .map_or("Día fuera de agenda", |day| day.label);
    let end = slot.start + slot.duration;
    let end_text = if end >= DAY_MINUTES {
        format!("{} (+1 día)", time_text(end % DAY_MINUTES))
    } else {
        time_text(end)
    };
    format!("{label}, {}–{end_text}", time_text(slot.start))
}

/// Etiqueta del día de una franja.
pub fn day_label(day: u8) -> &'static str {
    DAYS.get(usize::from(day))
        .map_or("Día fuera de agenda", |day| day.label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_roster_uses_primary_and_backup_of_receipt_day() {
        let settings = default_guard();
        assert_eq!(
            guard_roster(&settings),
            vec![WorkerId::new("marcos"), WorkerId::new("elena")]
        );
        let next_day = GuardSettings {
            receipt_day: 1,
            backup: false,
            ..settings
        };
        assert_eq!(guard_roster(&next_day), vec![WorkerId::new("elena")]);
    }

    #[test]
    fn guard_receipt_is_twenty_minutes_after_start() {
        assert_eq!(guard_receipt(&default_guard()), 22 * 60 + 20);
    }

    #[test]
    fn slot_text_marks_next_day() {
        let slot = Slot {
            day: 0,
            start: 23 * 60 + 30,
            duration: 60,
            worker: WorkerId::new("marcos"),
        };
        assert_eq!(
            slot_text(&slot),
            "Lunes 14 de diciembre, 23:30–00:30 (+1 día)"
        );
    }
}
