//! Output sinks (SPEC section 9).

use std::path::Path;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crate::config::{Effect, StateSettings, States};
use crate::session::State;

/// Older restore journal entries are not used: by then the user has set the
/// lamps by hand, and an old snapshot would only undo that.
const JOURNAL_MAX_AGE: Duration = Duration::from_secs(12 * 60 * 60);

/// What a restore journal file says about a lamp. There is one while we drive
/// the lamp, and after that only if the lamp could not be given back: then it
/// still shows a state, and this, not its present look, is the original.
pub(crate) fn journal_entry<T: DeserializeOwned>(file: &Path) -> Option<T> {
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    let bytes = std::fs::read(file).ok()?;
    let entry = serde_json::from_slice(&bytes).ok()?;
    (age < JOURNAL_MAX_AGE).then_some(entry)
}

/// An output that shows the aggregate state.
///
/// Calls are synchronous and must not block: a sink that talks to the network
/// (Hue) queues the target state and sends it from its own task.
pub trait Sink: Send {
    /// Show a non-idle state.
    fn apply(&mut self, state: State);
    /// Return to whatever was there before the first `apply`.
    fn restore(&mut self);
    /// A state that waits for the user is shown and has gone unanswered: step 1 or 2 of
    /// `config::Escalation`, or 0 when the wait starts over. Only called when
    /// the step changes; a new `apply` or `restore` ends it.
    fn escalate(&mut self, _level: u8) {}
    /// A session this output follows changed to `state`: glow up once in that
    /// state's look, then go on showing the current one.
    fn glow(&mut self, _state: State) {}
}

/// A running `Sink::glow`, for the lamp drivers: over whatever is shown, dim, swell
/// to the brightness limit, and settle again. It starts from dim so that it is seen
/// on a lamp that is already at the limit, too.
#[derive(Debug, Default)]
pub(crate) struct Glow(Option<(StateSettings, u8)>);

impl Glow {
    pub fn running(&self) -> bool {
        self.0.is_some()
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    /// False if there is nothing to start: a state that is switched off, or a tool
    /// call during a glow. Those come quickly and never cut one short, other news does.
    pub fn start(&mut self, states: &States, state: State) -> bool {
        let look = states.get(state).filter(|s| s.enabled);
        let start = look.is_some() && !(self.running() && state.is_busy());
        if start {
            self.0 = look.map(|look| (look.clone(), 0));
        }
        start
    }

    /// The next steady look, to be faded to in its `transition_ms`, which is also the
    /// time until the step after it. `None`: settled, a lasting effect may go on.
    pub fn step(&mut self, shown: &StateSettings, cap: u8) -> Option<StateSettings> {
        let (look, step) = self.0.take()?;
        let (from, brightness, transition_ms) = match step {
            0 => (&look, look.brightness.min(cap) / 4, 500),
            1 => (&look, cap, 1000),
            2 => (shown, shown.brightness.min(cap), 1800),
            _ => return None,
        };
        // A lamp that keeps its own colour would not find back to it: brightness only.
        let color = if shown.color == "keep" { shown } else { from };
        let next = StateSettings {
            color: color.color.clone(),
            brightness: brightness.max(1),
            effect: Effect::Steady,
            transition_ms,
            ..from.clone()
        };
        self.0 = Some((look, step + 1));
        Some(next)
    }
}

/// Prints state changes to stdout. For setup, demos and tests of the pipeline.
#[derive(Debug, Default)]
pub struct ConsoleSink;

impl Sink for ConsoleSink {
    fn apply(&mut self, state: State) {
        // State is never shown by colour alone: the name is always printed.
        let (colour, label) = match state {
            State::NeedsInput => ("\x1b[31m", "needs input"),
            State::PlanReady => ("\x1b[36m", "plan ready"),
            State::RateLimited => ("\x1b[33m", "rate limited"),
            State::Compacting => ("\x1b[35m", "compacting"),
            State::Error => ("\x1b[33m", "error"),
            State::Working => ("\x1b[34m", "working"),
            State::Thinking => ("\x1b[36m", "thinking"),
            State::Done => ("\x1b[32m", "finished"),
            State::Idle => ("", "idle"),
        };
        println!("{colour}\u{25cf}\x1b[0m {label}");
    }

    fn restore(&mut self) {
        println!("\u{25cb} idle (lamps restored)");
    }

    fn escalate(&mut self, level: u8) {
        match level {
            0 => println!("\x1b[31m\u{25cf}\x1b[0m needs input"),
            n => println!("\x1b[31m\u{25cf}\x1b[0m needs input, still waiting (step {n})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glow_dims_swells_and_settles_and_leaves_a_kept_colour_alone() {
        let states = States::default();
        let mut shown = states.working.clone();
        let mut glow = Glow::default();
        let run = |glow: &mut Glow, shown: &StateSettings| -> Vec<_> {
            std::iter::from_fn(|| glow.step(shown, 60))
                .map(|look| (look.color, look.brightness, look.transition_ms))
                .collect()
        };
        assert!(glow.start(&states, State::Done));
        assert!(!glow.start(&states, State::Working), "a tool call waits");
        assert!(glow.start(&states, State::Done), "other news does not");
        let (green, blue) = (states.done.color.clone(), shown.color.clone());
        assert_eq!(
            run(&mut glow, &shown),
            [
                (green.clone(), 15, 500),
                (green, 60, 1000),
                (blue, 60, 1800)
            ]
        );
        assert!(!glow.running());

        shown.color = "keep".into();
        glow.start(&states, State::Done);
        assert!(run(&mut glow, &shown).iter().all(|(c, ..)| c == "keep"));
    }
}
