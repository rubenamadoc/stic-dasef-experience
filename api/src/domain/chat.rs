//! Chatbot de coordinación de citas.
//!
//! El trait [`ChatEngine`] separa la comprensión del mensaje del cliente
//! (qué días y horas propone, si acepta o rechaza) de las reglas de negocio,
//! que siguen en la máquina de estados. [`RuleBasedChat`] es la versión en Rust
//! del agente de WhatsApp de `src/demo.ts`: reglas fijas, sin servicios de pago.
//! Un motor basado en LLM podría implementar el mismo trait más adelante.

use async_trait::async_trait;
use regex::{Captures, Regex};
use unicode_normalization::UnicodeNormalization;

use super::catalog::{APPOINTMENT_DAYS, SHIFT_FROM, SHIFT_UNTIL};
use super::planning::{Availability, js_max, js_min};

/// Interpretación del mensaje del cliente.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interpretation {
    /// Disponibilidad indicada, si la hay.
    pub availability: Option<Availability>,
    /// El cliente rechaza o pone condiciones.
    pub refuses: bool,
    /// El cliente propone días fuera de la ventana de agenda.
    pub unavailable: bool,
    /// El cliente da su conformidad.
    pub agrees: bool,
    /// El cliente niega disponibilidad («no puedo», «el lunes no»).
    pub negated: bool,
}

/// Error de un motor de chat.
#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    /// El motor no pudo interpretar el mensaje.
    #[error("el motor de chat no está disponible")]
    Unavailable,
}

/// Motor que interpreta los mensajes del cliente.
#[async_trait]
pub trait ChatEngine: Send + Sync {
    /// Nombre del motor, para trazas.
    fn name(&self) -> &'static str;

    /// Interpreta un mensaje del cliente.
    async fn interpret(&self, message: &str) -> Result<Interpretation, ChatError>;
}

impl std::fmt::Debug for dyn ChatEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Expresiones regulares del agente. Se compilan una vez al arrancar.
#[derive(Debug)]
struct Patterns {
    monday: Regex,
    tuesday: Regex,
    tomorrow: Regex,
    tomorrow_part: Regex,
    afternoon: Regex,
    morning: Regex,
    range: Regex,
    lower: Regex,
    exact: Regex,
    upper: Regex,
    any_hour: Regex,
    refuses: Regex,
    unavailable: Regex,
    in_window: Regex,
    agrees: Regex,
    negated: Regex,
}

// El frontal usa la anticipación negativa `(?!\d|[:.]\d)` tras la hora. El
// crate `regex` no la admite; como la hora va siempre al final del patrón, se
// sustituye por un grupo que consume el carácter siguiente y es equivalente.
const CLOCK: &str = r"([0-9]{1,2})(?:[:.]([0-9]{2}))?";
const CLOCK_END: &str = r"([0-9]{1,2})(?:[:.]([0-9]{2}))?(?:[^0-9:.]|[:.][^0-9]|[:.]$|$)";

impl Patterns {
    fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            monday: Regex::new(r"\b(lunes|hoy|(?:el|dia) 14)\b")?,
            tuesday: Regex::new(r"\b(martes|(?:el|dia) 15)\b")?,
            tomorrow: Regex::new(r"^(?:(?:puedo|podria|me va bien)\s+)?manana\b")?,
            tomorrow_part: Regex::new(r"\bmanana por la (tarde|manana)\b")?,
            afternoon: Regex::new(r"\btarde\b")?,
            morning: Regex::new(r"\bpor la manana\b|\bantes del mediodia\b")?,
            range: Regex::new(&format!(
                r"\b(?:de|entre)\s+(?:las?\s+)?{CLOCK}\s*(?:h)?\s*(?:a|y|hasta|–|-)\s*(?:las?\s+)?{CLOCK_END}"
            ))?,
            lower: Regex::new(&format!(
                r"\b(?:despues de|a partir de|desde)\s+(?:las?\s+)?{CLOCK_END}"
            ))?,
            exact: Regex::new(&format!(r"\ba las?\s+{CLOCK_END}"))?,
            upper: Regex::new(&format!(r"\b(?:antes de|hasta)\s+(?:las?\s+)?{CLOCK_END}"))?,
            any_hour: Regex::new(r"\bcualquier hora\b")?,
            refuses: Regex::new(
                r"\b(no|imposible|otro|otra|cambiar|excepto|salvo|pero|siempre que|solo si)\b",
            )?,
            unavailable: Regex::new(
                r"\b(miercoles|jueves|viernes|sabado|domingo|pasado manana|semana que viene|el dia [0-9]+)\b",
            )?,
            in_window: Regex::new(r"\bel dia (14|15)\b")?,
            agrees: Regex::new(
                r"^(si\b|vale\b|de acuerdo\b|perfecto\b|confirmo\b|me viene bien\b|me va bien\b|me encaja\b)",
            )?,
            negated: Regex::new(
                r"\b(no puedo|no estoy|excepto|salvo)\b|\b(lunes|martes|hoy|manana) no\b",
            )?,
        })
    }
}

/// Normaliza el texto como el frontal: minúsculas, sin tildes y sin `¿¡` iniciales.
pub fn normalize(text: &str) -> String {
    let lowered = text.trim().to_lowercase();
    let stripped: String = lowered
        .nfd()
        .filter(|ch| !('\u{0300}'..='\u{036f}').contains(ch))
        .collect();
    stripped.trim_start_matches(['¿', '¡']).to_owned()
}

/// Motor de reglas propio, sin dependencias externas.
#[derive(Debug)]
pub struct RuleBasedChat {
    patterns: Patterns,
}

impl RuleBasedChat {
    /// Compila las reglas. Falla solo si una expresión regular es inválida.
    pub fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            patterns: Patterns::new()?,
        })
    }

    /// Interpreta un mensaje de forma síncrona.
    pub fn interpret_text(&self, text: &str) -> Interpretation {
        let p = &self.patterns;
        let message = normalize(text);
        let unavailable = p.unavailable.is_match(&message) && !p.in_window.is_match(&message);
        Interpretation {
            availability: self.parse_availability(&message),
            refuses: p.refuses.is_match(&message),
            unavailable,
            agrees: p.agrees.is_match(&message),
            negated: p.negated.is_match(&message),
        }
    }

    /// Extrae días y horas de un mensaje ya normalizado.
    fn parse_availability(&self, text: &str) -> Option<Availability> {
        let p = &self.patterns;
        let mut days = Vec::new();
        if p.monday.is_match(text) {
            days.push(APPOINTMENT_DAYS[0]);
        }
        if p.tuesday.is_match(text) || p.tomorrow.is_match(text) || p.tomorrow_part.is_match(text) {
            days.push(APPOINTMENT_DAYS[1]);
        }
        let afternoon = p.afternoon.is_match(text);
        let morning = p.morning.is_match(text);
        let range = p.range.captures(text);
        let lower = p.lower.captures(text);
        let exact = p.exact.captures(text);
        let upper = p.upper.captures(text);
        if days.is_empty()
            && !afternoon
            && !morning
            && range.is_none()
            && lower.is_none()
            && upper.is_none()
            && exact.is_none()
            && !p.any_hour.is_match(text)
        {
            return None;
        }
        let to_minutes = |captures: &Captures<'_>, hour: usize, minute: usize| -> f64 {
            let h: f64 = captures
                .get(hour)
                .and_then(|value| value.as_str().parse().ok())
                .unwrap_or(f64::NAN);
            let m: f64 = captures
                .get(minute)
                .map_or(Some(0.0), |value| value.as_str().parse().ok())
                .unwrap_or(f64::NAN);
            if h > 23.0 || m > 59.0 {
                return f64::NAN;
            }
            (if afternoon && h < 12.0 { h + 12.0 } else { h }) * 60.0 + m
        };
        let from = match (&range, &lower) {
            (Some(range), _) => to_minutes(range, 1, 2),
            (None, Some(lower)) => to_minutes(lower, 1, 2),
            (None, None) if afternoon => 900.0,
            (None, None) => SHIFT_FROM as f64,
        };
        let until = match (&range, &upper) {
            (Some(range), _) => to_minutes(range, 3, 4),
            (None, Some(upper)) => to_minutes(upper, 1, 2),
            (None, None) if morning => 780.0,
            (None, None) => SHIFT_UNTIL as f64,
        };
        Some(Availability {
            days: if days.is_empty() {
                APPOINTMENT_DAYS.to_vec()
            } else {
                days
            },
            exact: match (&exact, &range) {
                (Some(exact), None) => Some(to_minutes(exact, 1, 2)),
                _ => None,
            },
            from: js_max(SHIFT_FROM as f64, from),
            until: js_min(SHIFT_UNTIL as f64, until),
        })
    }
}

#[async_trait]
impl ChatEngine for RuleBasedChat {
    fn name(&self) -> &'static str {
        "reglas"
    }

    async fn interpret(&self, message: &str) -> Result<Interpretation, ChatError> {
        Ok(self.interpret_text(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> RuleBasedChat {
        RuleBasedChat::new().expect("las expresiones regulares del agente son válidas")
    }

    fn availability(text: &str) -> Availability {
        engine()
            .interpret_text(text)
            .availability
            .unwrap_or_else(|| panic!("«{text}» debería indicar disponibilidad"))
    }

    #[test]
    fn normalizes_accents_and_opening_marks() {
        assert_eq!(normalize("  ¿Mañana POR LA TARDE?"), "manana por la tarde?");
    }

    #[test]
    fn monday_afternoon() {
        let parsed = availability("El lunes por la tarde");
        assert_eq!(parsed.days, vec![0]);
        assert_eq!(parsed.from, 900.0);
        assert_eq!(parsed.until, 1080.0);
        assert_eq!(parsed.exact, None);
    }

    #[test]
    fn tuesday_range() {
        let parsed = availability("el martes de 10 a 12");
        assert_eq!(parsed.days, vec![1]);
        assert_eq!(parsed.from, 600.0);
        assert_eq!(parsed.until, 720.0);
    }

    #[test]
    fn range_with_minutes_and_dash() {
        let parsed = availability("martes de 10:30-12");
        assert_eq!(parsed.from, 630.0);
        assert_eq!(parsed.until, 720.0);
    }

    #[test]
    fn exact_hour_in_the_afternoon() {
        let parsed = availability("Mañana a las 4 de la tarde");
        assert_eq!(parsed.days, vec![1]);
        assert_eq!(parsed.exact, Some(960.0));
    }

    #[test]
    fn after_and_before() {
        assert_eq!(availability("después de las 16:30").from, 990.0);
        assert_eq!(availability("hasta las 11").until, 660.0);
        assert_eq!(availability("mañana por la mañana").until, 780.0);
    }

    #[test]
    fn impossible_hour_yields_nan_window() {
        assert!(availability("a partir de las 25").from.is_nan());
    }

    #[test]
    fn exact_hour_followed_by_digits_is_ignored() {
        // «a las 123» no es una hora válida: la anticipación negativa lo descarta.
        assert!(engine().interpret_text("a las 123").availability.is_none());
        assert!(engine().interpret_text("a las 10.5").availability.is_none());
    }

    #[test]
    fn agreement_refusal_and_out_of_window_days() {
        let chat = engine();
        let yes = chat.interpret_text("Sí, perfecto");
        assert!(yes.agrees && !yes.refuses && yes.availability.is_none());
        let no = chat.interpret_text("No me viene bien");
        assert!(no.refuses && !no.agrees);
        assert!(chat.interpret_text("el miércoles").unavailable);
        assert!(!chat.interpret_text("el dia 14").unavailable);
        assert!(chat.interpret_text("el lunes no").negated);
        assert!(chat.interpret_text("cualquier hora").availability.is_some());
        assert!(chat.interpret_text("hola").availability.is_none());
    }
}
