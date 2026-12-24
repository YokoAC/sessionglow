//! Claude Code's usage figures (SPEC section 5b). Our mod for
//! Claude Code (`claude-mod.js`, installed by `agents::set_usage`) posts them.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The body of `POST /usage`. Anything else in it is dropped by serde.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub session_id: String,
    #[serde(default)]
    pub context_window: Option<Context>,
    /// Absent without a Claude subscription and before the first answer.
    #[serde(default)]
    pub rate_limits: Option<Limits>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Context {
    #[serde(default)]
    pub used_percentage: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    #[serde(default)]
    pub five_hour: Option<Window>,
    #[serde(default)]
    pub seven_day: Option<Window>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub used_percentage: f64,
    /// Unix time in seconds.
    pub resets_at: u64,
}

impl Report {
    pub fn context(&self) -> Option<u8> {
        self.context_window?.used_percentage.map(percent)
    }
}

/// The account's limits as last reported by any session, and when (Unix time
/// in seconds, so that they can outlive a restart).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub limits: Limits,
    pub at: u64,
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A limit as `/status` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Gauge {
    pub percent: u8,
    pub resets_at: u64,
}

/// A window whose reset time has passed says nothing any more.
pub fn gauge(window: Option<Window>, unix_now: u64) -> Option<Gauge> {
    window.filter(|w| w.resets_at > unix_now).map(|w| Gauge {
        percent: percent(w.used_percentage),
        resets_at: w.resets_at,
    })
}

fn percent(value: f64) -> u8 {
    value.clamp(0.0, 100.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(text: &str) -> Report {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn only_the_percentages_pass() {
        let full = report(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/usage.json"
        )));
        assert_eq!(full.context(), Some(8));
        let sent = serde_json::to_string(&full).unwrap();
        assert!(!sent.contains("model"), "{sent}");
        assert_eq!(report(&sent), full);
    }

    #[test]
    fn missing_and_null_fields_are_left_out() {
        let early =
            report(r#"{ "session_id": "a", "context_window": { "used_percentage": null } }"#);
        assert_eq!(early.context(), None);
    }

    #[test]
    fn a_window_that_has_reset_is_not_shown() {
        let window = Some(Window {
            used_percentage: 99.6,
            resets_at: 100,
        });
        assert_eq!(gauge(window, 99).unwrap().percent, 100);
        assert_eq!(gauge(window, 100), None);
    }
}
