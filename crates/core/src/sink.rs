//! Output sinks (SPEC section 9).

use crate::session::State;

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
