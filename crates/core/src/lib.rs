//! sessionglow core: hook intake, session state machine, aggregation and sinks.
//! No Tauri dependency; the app and the CLI both build on this crate.

pub mod agents;
pub mod aggregate;
pub mod client;
pub mod config;
pub mod daemon;
pub mod dirigera;
pub mod govee;
pub mod homeassistant;
pub mod hooks;
pub mod hue;
pub mod intake;
pub mod lifx;
pub mod nanoleaf;
pub mod presence;
pub mod session;
pub mod sink;
pub mod sound;
pub mod update;
pub mod usage;
pub mod wled;

pub use agents::Agent;
pub use config::Config;
pub use daemon::{Daemon, Output};
pub use session::{HookEvent, Registry, SessionConfig, State};
pub use sink::{ConsoleSink, Sink};

/// Default loopback port for the hook endpoint (SPEC section 10).
pub const DEFAULT_PORT: u16 = 17360;
