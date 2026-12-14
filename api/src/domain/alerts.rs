//! Alertas operativas de los avisos.
//!
//! Se calculan en cada consulta a partir del estado y del reloj, con las mismas
//! reglas que usa el frontal para priorizar la bandeja: plazos vencidos,
//! riesgo de incumplimiento, escalados de guardia y decisiones pendientes.

use serde::Serialize;

use super::catalog::worker_name;
use super::machine::{deadline, service_risk};
use super::model::{Case, Millis, NoticeType, Phase, Workspace};

/// Tipo de alerta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertKind {
    /// Plazo vencido sin llegada registrada.
    DeadlineExceeded,
    /// Guardia sin cobertura: requiere gestión de oficina.
    GuardEscalation,
    /// Urgencia sin intervención viable dentro del plazo.
    NoViablePlan,
    /// Riesgo de incumplir el plazo.
    DeadlineRisk,
    /// Esperando la respuesta del trabajador de guardia.
    AwaitingGuardResponse,
    /// Propuesta pendiente de aprobación de oficina.
    PendingApproval,
}

/// Gravedad de la alerta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Requiere actuar ya.
    Critical,
    /// Requiere vigilancia.
    Warning,
    /// Informativa.
    Info,
}

/// Alerta sobre un aviso.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    /// Tipo.
    pub kind: AlertKind,
    /// Gravedad.
    pub severity: Severity,
    /// Aviso afectado.
    pub case: Case,
    /// Título breve en español.
    pub title: String,
    /// Instante límite relacionado (plazo o fin de la espera).
    pub due_at: Option<Millis>,
}

/// Alerta más relevante de un aviso, si la hay.
pub fn case_alert(case: &Case, ws: &Workspace, now: Millis) -> Option<Alert> {
    let state = &case.state;
    if state.phase.is_terminal() {
        return None;
    }
    let by = deadline(&case.notice, state);
    let alert = |kind, severity, title: String, due_at| {
        Some(Alert {
            kind,
            severity,
            case: case.clone(),
            title,
            due_at,
        })
    };
    if let Some(by) = by
        && state.arrived_at.is_none()
        && state.closed_at.is_none()
        && now > by
    {
        return alert(
            AlertKind::DeadlineExceeded,
            Severity::Critical,
            "Plazo vencido sin llegada registrada".to_owned(),
            Some(by),
        );
    }
    if state.phase == Phase::Routing {
        return match case.notice.notice_type {
            NoticeType::Guard => alert(
                AlertKind::GuardEscalation,
                Severity::Critical,
                "Escalado de guardia: se requiere cobertura".to_owned(),
                by,
            ),
            _ => alert(
                AlertKind::NoViablePlan,
                Severity::Critical,
                "Sin intervención viable dentro del plazo".to_owned(),
                by,
            ),
        };
    }
    if service_risk(case, ws, now) {
        return alert(
            AlertKind::DeadlineRisk,
            Severity::Warning,
            "Riesgo de incumplir el plazo".to_owned(),
            by,
        );
    }
    if state.phase == Phase::AwaitGuard {
        let who = state
            .guard_worker
            .as_ref()
            .map_or_else(|| "la guardia".to_owned(), worker_name);
        return alert(
            AlertKind::AwaitingGuardResponse,
            Severity::Info,
            format!("Esperando respuesta de {who}"),
            state.response_by,
        );
    }
    if state.phase == Phase::Review {
        return alert(
            AlertKind::PendingApproval,
            Severity::Info,
            "Propuesta pendiente de aprobación".to_owned(),
            None,
        );
    }
    None
}

/// Alertas de los avisos indicados, ordenadas por gravedad y plazo.
pub fn alerts<'a>(
    cases: impl IntoIterator<Item = &'a Case>,
    ws: &Workspace,
    now: Millis,
) -> Vec<Alert> {
    let mut alerts: Vec<Alert> = cases
        .into_iter()
        .filter_map(|case| case_alert(case, ws, now))
        .collect();
    alerts.sort_by(|a, b| {
        a.severity.cmp(&b.severity).then(
            a.due_at
                .unwrap_or(Millis::MAX)
                .cmp(&b.due_at.unwrap_or(Millis::MAX)),
        )
    });
    alerts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::catalog::{MINUTE_MS, default_guard};
    use crate::domain::machine::{initial_workspace, tick_all};

    const NOW: Millis = 1_800_000_000_000;

    #[test]
    fn initial_demo_only_waits_for_guard() {
        let ws = initial_workspace(NOW, default_guard()).workspace;
        let alerts = alerts(&ws.cases, &ws, NOW);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].kind, AlertKind::AwaitingGuardResponse);
        assert_eq!(alerts[0].title, "Esperando respuesta de Marcos Vidal");
    }

    #[test]
    fn expired_deadlines_are_critical_and_first() {
        let mut ws = initial_workspace(NOW, default_guard()).workspace;
        let later = NOW + 241 * MINUTE_MS;
        for change in tick_all(&ws, later, chrono_tz::Europe::Madrid) {
            if let Some(case) = ws
                .cases
                .iter_mut()
                .find(|case| case.notice.id == change.case.notice.id)
            {
                *case = change.case;
            }
        }
        let alerts = alerts(&ws.cases, &ws, later);
        assert!(
            alerts
                .iter()
                .all(|alert| alert.severity == Severity::Critical)
        );
        assert!(
            alerts
                .iter()
                .any(|alert| alert.kind == AlertKind::DeadlineExceeded
                    && alert.case.notice.notice_type == NoticeType::Urgent)
        );
    }
}
