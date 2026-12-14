//! Planificación de agenda: huecos libres, recorrido de bricolaje y planes
//! prioritarios.
//!
//! Versión en Rust de `src/planning.ts`. Los tiempos internos se calculan en
//! minutos absolutos de la ventana de agenda (`día * 1440 + minuto`) con `f64`
//! porque el reloj simulado avanza de forma continua.

use std::collections::HashMap;

use super::catalog::{
    self, DAY_MINUTES, DAYS, DURATIONS, SHIFT_FROM, SHIFT_UNTIL, can_work, find_worker,
};
use super::model::{
    CaseState, Millis, Move, Notice, NoticeId, NoticeType, Plan, Point, Slot, WorkerId, Workspace,
};

/// Disponibilidad indicada por el cliente.
///
/// `from`, `until` y `exact` son minutos del día. Pueden ser `NaN` cuando el
/// cliente indica una hora imposible (por ejemplo, «a las 25»): en ese caso no
/// se encuentra ningún hueco, igual que en el frontal.
#[derive(Clone, Debug, PartialEq)]
pub struct Availability {
    /// Días de la ventana de agenda.
    pub days: Vec<u8>,
    /// Minuto más temprano.
    pub from: f64,
    /// Minuto más tardío para terminar.
    pub until: f64,
    /// Hora exacta solicitada.
    pub exact: Option<f64>,
}

impl Availability {
    /// Cualquier hora de la jornada de los días con agenda.
    pub fn whole_shift() -> Self {
        Self {
            days: catalog::APPOINTMENT_DAYS.to_vec(),
            from: SHIFT_FROM as f64,
            until: SHIFT_UNTIL as f64,
            exact: None,
        }
    }
}

/// Entrada de la agenda: visita fija o cita de un aviso.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Identificador de la visita o del aviso.
    pub id: String,
    /// Trabajador.
    pub worker: WorkerId,
    /// Día de la ventana de agenda.
    pub day: u8,
    /// Minuto de inicio (puede incluir el desplazamiento reservado).
    pub start: f64,
    /// Duración en minutos.
    pub duration: f64,
    /// Zona.
    pub area: String,
    /// Ubicación.
    pub location: Point,
    /// Indica si se puede desplazar para una urgencia.
    pub movable: bool,
}

impl Entry {
    fn span(&self) -> Span<'_> {
        let start = f64::from(self.day) * DAY_MINUTES as f64 + self.start;
        Span {
            worker: &self.worker,
            start,
            end: start + self.duration,
        }
    }
}

/// Intervalo absoluto de un trabajador.
#[derive(Clone, Copy, Debug)]
struct Span<'a> {
    worker: &'a WorkerId,
    start: f64,
    end: f64,
}

impl Span<'_> {
    fn overlaps(&self, other: &Span<'_>) -> bool {
        self.worker == other.worker && self.start < other.end && self.end > other.start
    }
}

fn slot_span(slot: &Slot) -> Span<'_> {
    let start = start_of(slot);
    Span {
        worker: &slot.worker,
        start,
        end: start + slot.duration as f64,
    }
}

/// Minuto absoluto de inicio de una franja.
pub fn start_of(slot: &Slot) -> f64 {
    f64::from(slot.day) * DAY_MINUTES as f64 + slot.start as f64
}

fn end_of(slot: &Slot) -> f64 {
    start_of(slot) + slot.duration as f64
}

fn grid_distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).abs() + (a.y - b.y).abs()
}

fn ceil_quarter(value: f64) -> f64 {
    (value / 15.0).ceil() * 15.0
}

/// `Math.max` de JavaScript: propaga `NaN`.
pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `Math.min` de JavaScript: propaga `NaN`.
pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// Minuto de agenda simulado para un aviso en el instante `now`.
pub fn sim_time(state: &CaseState, now: Millis) -> f64 {
    state.receipt_minute as f64 + (now - state.received_at).max(0) as f64 / 60_000.0
}

fn planned_visit(slot: &Slot, travel: f64) -> Span<'_> {
    let span = slot_span(slot);
    Span {
        start: span.start - travel,
        ..span
    }
}

/// Agenda completa: visitas fijas (con sus posibles cambios) y citas de avisos.
///
/// `excluding` omite el aviso indicado; `reserve_travel` amplía cada cita con
/// el desplazamiento previsto de su plan.
pub fn calendar(ws: &Workspace, excluding: Option<&NoticeId>, reserve_travel: bool) -> Vec<Entry> {
    let moved: HashMap<&str, &Slot> = ws
        .cases
        .iter()
        .filter(|case| case.state.appointment.is_some())
        .filter_map(|case| case.state.plan.as_ref()?.relocation.as_ref())
        .map(|relocation| (relocation.id.as_str(), &relocation.to))
        .collect();
    let fixed = catalog::stops().iter().map(|stop| {
        let slot = moved
            .get(stop.id)
            .map_or_else(|| catalog::stop_slot(stop), |to| (*to).clone());
        Entry {
            id: stop.id.to_owned(),
            worker: slot.worker,
            day: slot.day,
            start: slot.start as f64,
            duration: slot.duration as f64,
            area: stop.area.to_owned(),
            location: stop.location,
            movable: stop.movable,
        }
    });
    let appointments = ws
        .cases
        .iter()
        .filter(|case| Some(&case.notice.id) != excluding)
        .filter_map(|case| {
            let slot = case.state.appointment.as_ref()?;
            let travel = match (&case.state.plan, reserve_travel) {
                (Some(plan), true) => plan.travel,
                _ => 0.0,
            };
            Some(Entry {
                id: case.notice.id.to_string(),
                worker: slot.worker.clone(),
                day: slot.day,
                start: slot.start as f64 - travel,
                duration: slot.duration as f64 + travel,
                area: case.notice.area.clone(),
                location: case.notice.location,
                movable: false,
            })
        });
    fixed.chain(appointments).collect()
}

/// Comprueba que la franja pertenece a la ventana de agenda y usa una duración admitida.
pub fn valid_slot(slot: &Slot) -> bool {
    usize::from(slot.day) < DAYS.len()
        && DURATIONS.contains(&slot.duration)
        && slot.start % 15 == 0
        && slot.start >= 0
        && slot.start < DAY_MINUTES
}

/// Crea una franja desde minutos fraccionarios; `None` si no son enteros.
fn slot_at(day: u8, start: f64, duration: i64, worker: &WorkerId) -> Option<Slot> {
    if start.fract() != 0.0 || !start.is_finite() {
        return None;
    }
    Some(Slot {
        day,
        start: start as i64,
        duration,
        worker: worker.clone(),
    })
}

/// Indica si la franja está libre para el aviso (agenda, especialidad, jornada y recorrido).
pub fn is_free(slot: &Slot, ws: &Workspace, notice: &Notice) -> bool {
    valid_slot(slot)
        && can_work(&slot.worker, notice.skill)
        && slot.start >= SHIFT_FROM
        && slot.start + slot.duration <= SHIFT_UNTIL
        && !calendar(ws, Some(&notice.id), true)
            .iter()
            .any(|entry| entry.span().overlaps(&slot_span(slot)))
        && (notice.notice_type != NoticeType::Diy || route_leg(slot, ws, notice).available)
}

/// Tramo de recorrido que añade una visita de bricolaje.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteLeg {
    /// Zona de procedencia.
    pub from: String,
    /// Zona de destino posterior.
    pub to: String,
    /// Distancia desde la procedencia.
    pub from_km: f64,
    /// Distancia hasta el destino posterior.
    pub to_km: f64,
    /// Distancia extra respecto al recorrido sin la visita.
    pub extra: f64,
    /// Indica si da tiempo a llegar y a seguir con la agenda.
    pub available: bool,
}

/// Calcula el tramo de recorrido de una visita entre las citas del día.
pub fn route_leg(slot: &Slot, ws: &Workspace, notice: &Notice) -> RouteLeg {
    let base = find_worker(&slot.worker).map_or(notice.location, |worker| worker.base);
    let mut visits: Vec<Entry> = calendar(ws, Some(&notice.id), false)
        .into_iter()
        .filter(|entry| entry.worker == slot.worker && entry.day == slot.day)
        .collect();
    visits.sort_by(|a, b| a.start.total_cmp(&b.start));
    let begin = start_of(slot);
    let finish = end_of(slot);
    let before = visits.iter().rev().find(|entry| entry.span().end <= begin);
    let after = visits.iter().find(|entry| entry.span().start >= finish);
    let from = before.map_or(base, |entry| entry.location);
    let to = after.map_or(base, |entry| entry.location);
    let from_km = grid_distance(from, notice.location);
    let to_km = grid_distance(notice.location, to);
    RouteLeg {
        from: before.map_or_else(|| "Base".to_owned(), |entry| entry.area.clone()),
        to: after.map_or_else(|| "Base".to_owned(), |entry| entry.area.clone()),
        from_km,
        to_km,
        extra: from_km + to_km - grid_distance(from, to),
        available: before.is_none_or(|entry| begin - entry.span().end >= from_km * 3.0)
            && after.is_none_or(|entry| entry.span().start - finish >= to_km * 3.0),
    }
}

/// Resultado de la búsqueda de huecos: primera franja válida y franja optimizada.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotSearch {
    /// Primera franja válida.
    pub conventional: Option<Slot>,
    /// Franja con menor recorrido extra (bricolaje) o la primera (resto).
    pub optimized: Option<Slot>,
}

/// Busca huecos compatibles con la disponibilidad del cliente.
pub fn find_slots(
    availability: &Availability,
    state: &CaseState,
    notice: &Notice,
    ws: &Workspace,
) -> SlotSearch {
    let candidates: Vec<WorkerId> = catalog::workers()
        .iter()
        .map(|worker| WorkerId::new(worker.id))
        .filter(|id| state.worker.allows(id))
        .collect();
    let occupied = calendar(ws, Some(&notice.id), true);
    let mut search = SlotSearch::default();
    let mut min_extra = f64::INFINITY;
    let duration = state.duration as f64;
    for &day in &availability.days {
        let first = availability
            .exact
            .unwrap_or_else(|| ceil_quarter(availability.from));
        let until = match availability.exact {
            None => availability.until,
            Some(_) => js_min(availability.until, first + duration),
        };
        let mut start = first;
        while start >= availability.from && start + duration <= until {
            for worker in &candidates {
                let Some(slot) = slot_at(day, start, state.duration, worker) else {
                    continue;
                };
                if !valid_slot(&slot)
                    || !can_work(worker, notice.skill)
                    || occupied
                        .iter()
                        .any(|entry| entry.span().overlaps(&slot_span(&slot)))
                {
                    continue;
                }
                if notice.notice_type != NoticeType::Diy {
                    return SlotSearch {
                        conventional: Some(slot.clone()),
                        optimized: Some(slot),
                    };
                }
                let leg = route_leg(&slot, ws, notice);
                if !leg.available {
                    continue;
                }
                if search.conventional.is_none() {
                    search.conventional = Some(slot.clone());
                }
                if leg.extra < min_extra {
                    min_extra = leg.extra;
                    search.optimized = Some(slot);
                }
            }
            start += 15.0;
        }
    }
    search
}

fn travel_to(slot: &Slot, notice: &Notice, agenda: &[Entry]) -> f64 {
    let base = find_worker(&slot.worker).map_or(notice.location, |worker| worker.base);
    let begin = start_of(slot);
    // Visita previa que termina más tarde; ante empate, la primera de la agenda.
    let prior = agenda
        .iter()
        .filter(|entry| {
            entry.worker == slot.worker && entry.day == slot.day && entry.span().end <= begin
        })
        .fold(None::<&Entry>, |best, entry| match best {
            Some(current) if current.span().end >= entry.span().end => Some(current),
            _ => Some(entry),
        });
    5.0 + grid_distance(prior.map_or(base, |entry| entry.location), notice.location) * 3.0
}

/// Busca el mejor plan para un aviso prioritario dentro de su plazo.
///
/// Con `reorganize` se consideran las visitas desplazables del trabajador.
pub fn find_plan(
    state: &CaseState,
    notice: &Notice,
    ws: &Workspace,
    now: Millis,
    reorganize: bool,
) -> Option<Plan> {
    let priority = notice.notice_type.priority_minutes()?;
    let is_guard = notice.notice_type == NoticeType::Guard;
    let candidates: Vec<&catalog::Worker> = catalog::workers()
        .iter()
        .filter(|worker| {
            let id = WorkerId::new(worker.id);
            can_work(&id, notice.skill)
                && if is_guard {
                    state.guard_worker.as_ref() == Some(&id)
                } else {
                    state.worker.allows(&id)
                }
        })
        .collect();
    let occupied = calendar(ws, Some(&notice.id), true);
    let current = sim_time(state, now);
    let limit = (state.receipt_minute + priority) as f64;
    let mut arrival = ceil_quarter(current + 10.0);
    while arrival <= limit {
        let mut plans: Vec<Plan> = Vec::new();
        let day_index = (arrival / DAY_MINUTES as f64).floor();
        let start = arrival.rem_euclid(DAY_MINUTES as f64);
        if (0.0..f64::from(u8::MAX)).contains(&day_index) {
            let day = day_index as u8;
            for worker in &candidates {
                let id = WorkerId::new(worker.id);
                let Some(slot) = slot_at(day, start, state.duration, &id) else {
                    continue;
                };
                if !valid_slot(&slot)
                    || (!is_guard
                        && (slot.start < SHIFT_FROM || slot.start + slot.duration > SHIFT_UNTIL))
                {
                    continue;
                }
                let options: Vec<&Entry> = if reorganize {
                    occupied
                        .iter()
                        .filter(|entry| {
                            entry.movable
                                && entry.worker == id
                                && entry.day == day
                                && entry.span().start > current
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                for moved in std::iter::once(None).chain(options.into_iter().map(Some)) {
                    let agenda: Vec<Entry> = match moved {
                        Some(entry) => occupied
                            .iter()
                            .filter(|other| other.id != entry.id)
                            .cloned()
                            .collect(),
                        None => occupied.clone(),
                    };
                    let travel = travel_to(&slot, notice, &agenda);
                    let visit = planned_visit(&slot, travel);
                    if arrival - travel < current + 5.0
                        || agenda.iter().any(|entry| entry.span().overlaps(&visit))
                    {
                        continue;
                    }
                    let Some(moved) = moved else {
                        plans.push(Plan {
                            slot: slot.clone(),
                            travel,
                            relocation: None,
                        });
                        break;
                    };
                    if !moved.span().overlaps(&visit) {
                        continue;
                    }
                    let mut next = ceil_quarter((slot.start + slot.duration + 15) as f64);
                    while next + moved.duration <= SHIFT_UNTIL as f64 {
                        let to = Slot {
                            day: moved.day,
                            start: next as i64,
                            duration: moved.duration as i64,
                            worker: moved.worker.clone(),
                        };
                        if !agenda
                            .iter()
                            .any(|entry| entry.span().overlaps(&slot_span(&to)))
                        {
                            plans.push(Plan {
                                slot: slot.clone(),
                                travel,
                                relocation: Some(Move {
                                    id: moved.id.clone(),
                                    to,
                                }),
                            });
                            break;
                        }
                        next += 15.0;
                    }
                }
            }
        }
        if !plans.is_empty() {
            let specialization = |plan: &Plan| {
                u8::from(
                    find_worker(&plan.slot.worker).is_none_or(|worker| worker.role != notice.skill),
                )
            };
            plans.sort_by(|a, b| {
                u8::from(a.relocation.is_some())
                    .cmp(&u8::from(b.relocation.is_some()))
                    .then(a.travel.total_cmp(&b.travel))
                    .then(specialization(a).cmp(&specialization(b)))
            });
            return plans.into_iter().next();
        }
        arrival += 15.0;
    }
    None
}

/// Comprueba que el plan prioritario sigue siendo viable en el instante `now`.
pub fn plan_valid(state: &CaseState, notice: &Notice, ws: &Workspace, now: Millis) -> bool {
    let (Some(plan), Some(priority)) = (&state.plan, notice.notice_type.priority_minutes()) else {
        return false;
    };
    let current = sim_time(state, now);
    let begin = start_of(&plan.slot);
    if begin - plan.travel < current || begin > (state.receipt_minute + priority) as f64 {
        return false;
    }
    let occupied = calendar(ws, Some(&notice.id), true);
    if let Some(relocation) = &plan.relocation {
        let original = occupied.iter().find(|entry| entry.id == relocation.id);
        if original.is_none_or(|entry| !entry.movable || entry.span().start <= current) {
            return false;
        }
    }
    let visit = planned_visit(&plan.slot, plan.travel);
    !occupied
        .iter()
        .filter(|entry| {
            plan.relocation
                .as_ref()
                .is_none_or(|relocation| entry.id != relocation.id)
        })
        .any(|entry| {
            entry.span().overlaps(&visit)
                || plan
                    .relocation
                    .as_ref()
                    .is_some_and(|relocation| entry.span().overlaps(&slot_span(&relocation.to)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::machine::initial_workspace;
    use crate::domain::model::{Phase, Preference};

    const NOW: Millis = 1_800_000_000_000;

    fn workspace() -> Workspace {
        initial_workspace(NOW, catalog::default_guard()).workspace
    }

    fn case(ws: &Workspace, notice_type: NoticeType) -> (CaseState, Notice) {
        let case = ws
            .cases
            .iter()
            .find(|case| case.notice.notice_type == notice_type)
            .cloned()
            .expect("el catálogo incluye un aviso de cada tipo");
        (case.state, case.notice)
    }

    #[test]
    fn find_slots_returns_first_free_slot_for_normal_notice() {
        let ws = workspace();
        let (state, notice) = case(&ws, NoticeType::Normal);
        let availability = Availability {
            days: vec![0],
            from: 900.0,
            until: 1080.0,
            exact: None,
        };
        let search = find_slots(&availability, &state, &notice, &ws);
        // Marcos está libre a las 15:00 del lunes; Elena tiene VIS-203.
        assert_eq!(
            search.optimized,
            Some(Slot {
                day: 0,
                start: 900,
                duration: 45,
                worker: WorkerId::new("marcos")
            })
        );
    }

    #[test]
    fn find_slots_with_impossible_hour_finds_nothing() {
        let ws = workspace();
        let (state, notice) = case(&ws, NoticeType::Normal);
        let availability = Availability {
            days: vec![0],
            from: f64::NAN,
            until: 1080.0,
            exact: None,
        };
        assert_eq!(
            find_slots(&availability, &state, &notice, &ws),
            SlotSearch::default()
        );
    }

    #[test]
    fn diy_prefers_slot_with_less_extra_route() {
        let ws = workspace();
        let (state, notice) = case(&ws, NoticeType::Diy);
        let search = find_slots(&Availability::whole_shift(), &state, &notice, &ws);
        let optimized = search.optimized.expect("hay hueco para el bricolaje");
        let conventional = search.conventional.expect("hay hueco convencional");
        assert!(
            route_leg(&optimized, &ws, &notice).extra
                <= route_leg(&conventional, &ws, &notice).extra
        );
    }

    #[test]
    fn urgent_plan_arrives_within_deadline() {
        let ws = workspace();
        let (state, notice) = case(&ws, NoticeType::Urgent);
        let plan = find_plan(&state, &notice, &ws, NOW, false).expect("hay plan urgente");
        assert!(start_of(&plan.slot) <= (state.receipt_minute + 240) as f64);
        assert!(start_of(&plan.slot) - plan.travel >= sim_time(&state, NOW) + 5.0);
        let mut planned = state.clone();
        planned.plan = Some(plan);
        planned.phase = Phase::Review;
        assert!(plan_valid(&planned, &notice, &ws, NOW));
    }

    #[test]
    fn reorganize_can_move_a_movable_visit_for_a_specific_worker() {
        let ws = workspace();
        let (mut state, notice) = case(&ws, NoticeType::Urgent);
        state.worker = Preference::Worker(WorkerId::new("elena"));
        let plan = find_plan(&state, &notice, &ws, NOW, true).expect("hay plan con Elena");
        assert_eq!(plan.slot.worker, WorkerId::new("elena"));
        if let Some(relocation) = plan.relocation {
            assert_eq!(relocation.id, "VIS-202");
            assert!(relocation.to.start >= plan.slot.start + plan.slot.duration);
        }
    }

    #[test]
    fn js_helpers_propagate_nan() {
        assert!(js_max(540.0, f64::NAN).is_nan());
        assert!(js_min(f64::NAN, 1080.0).is_nan());
        assert_eq!(js_max(540.0, 600.0), 600.0);
    }
}
