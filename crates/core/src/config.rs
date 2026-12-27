//! Configuration file and Hue credential storage (SPEC sections 6, 7 and 10).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::hue::color::hex_to_xy;
use crate::session::{SessionConfig, State};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub session: SessionSection,
    pub hue: HueConfig,
    pub dirigera: crate::dirigera::DirigeraConfig,
    pub govee: crate::govee::GoveeConfig,
    pub states: States,
    pub sinks: Sinks,
    pub screen: Screen,
    pub quiet_hours: QuietHours,
    pub aggregation: Aggregation,
    pub escalation: Escalation,
    pub homeassistant: crate::homeassistant::HaConfig,
    pub wled: crate::wled::WledConfig,
    pub lifx: crate::lifx::LifxConfig,
    pub nanoleaf: crate::nanoleaf::NanoleafConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSection {
    pub idle_prompt_needs_input: bool,
    pub stale_minutes: u64,
    /// Minimum time lamps stay on `thinking` or `working` before switching
    /// to the other. 0 switches at once.
    pub min_dwell_seconds: u64,
    /// `done` stays lit until the user has seen it, instead of fading after
    /// its hold time (SPEC section 6).
    pub done_until_seen: bool,
    /// With `done_until_seen`: give up after this long, seen or not.
    pub done_limit_minutes: u64,
}

/// `needs_input` gets stronger the longer it goes unanswered (SPEC section 6).
/// What each step changes is fixed: see `StateSettings::escalated`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Escalation {
    pub enabled: bool,
    /// Minutes of waiting until step 1.
    pub after_minutes: u64,
    /// Further minutes until step 2; 0 leaves it at step 1.
    pub then_after_minutes: u64,
    /// Play the state's sound again at each step.
    pub repeat_sound: bool,
}

impl Default for Escalation {
    fn default() -> Self {
        Self {
            enabled: false,
            after_minutes: 2,
            then_after_minutes: 10,
            repeat_sound: true,
        }
    }
}

impl Escalation {
    /// The step reached by a wait that began at `since`: 0 (none), 1 or 2.
    pub fn level(&self, since: Instant, now: Instant) -> u8 {
        let waited = now.saturating_duration_since(since).as_secs();
        let first = self.after_minutes * 60;
        let second = first + self.then_after_minutes * 60;
        match () {
            () if !self.enabled || waited < first => 0,
            () if self.then_after_minutes == 0 || waited < second => 1,
            () => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HueConfig {
    pub bridge_id: Option<String>,
    pub bridge_host: Option<String>,
    pub lights: Vec<String>,
    /// Global brightness cap in percent.
    pub max_brightness: u8,
    pub leave_off_lamps_off: bool,
    /// Glow up briefly when a session changes its state, as in the Room.
    pub glow_on_change: bool,
    /// Only written when the OS credential store is unavailable.
    pub app_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sinks {
    pub hue: bool,
    pub tray: bool,
    /// Desktop notification when the aggregate state starts to wait for the user.
    pub notify: bool,
}

/// The state on the PC's own screen (SPEC section 9).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub style: ScreenStyle,
    /// The system's name of the screen to use; empty or unplugged: the main one.
    pub monitor: String,
    /// Also show the busy states, not only those that end or stop a turn.
    pub while_working: bool,
    /// Flash the taskbar button while a session waits for the user.
    pub flash_taskbar: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenStyle {
    #[default]
    Off,
    /// All four edges glow.
    Edge,
    /// A thin bar along the top.
    Bar,
    /// A small lamp with the state's name in the corner.
    Lamp,
}

impl Screen {
    /// How the screen shows `state` at an escalation step; `None`: not at all.
    pub fn look(&self, states: &States, state: State, level: u8) -> Option<StateSettings> {
        let busy = matches!(state, State::Thinking | State::Working | State::Compacting);
        if self.style == ScreenStyle::Off || busy && !self.while_working {
            return None;
        }
        let look = states.get(state).filter(|s| s.enabled)?;
        Some(look.escalated(level))
    }
}

/// A daily window in which the outputs stay idle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuietHours {
    pub enabled: bool,
    /// Local time, `HH:MM`.
    pub start: String,
    pub end: String,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start: "22:00".into(),
            end: "07:00".into(),
        }
    }
}

impl QuietHours {
    /// Start and end as minutes of the day; `None` when switched off.
    pub fn window(&self) -> Option<(u32, u32)> {
        self.enabled
            .then(|| Some((minute(&self.start)?, minute(&self.end)?)))
            .flatten()
    }
}

fn minute(hhmm: &str) -> Option<u32> {
    let (h, m) = hhmm.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Local time of day in minutes since midnight.
pub fn local_minute() -> u32 {
    use chrono::Timelike;
    let now = chrono::Local::now();
    now.hour() * 60 + now.minute()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aggregation {
    pub mode: Mode,
    /// Used in `per-project` mode only.
    pub projects: Vec<Project>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Every lamp shows the most urgent state of all sessions.
    #[default]
    Priority,
    /// Lamps listed under a project follow only the sessions in its folder.
    PerProject,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// Project folder; sessions in it or below it count.
    pub path: String,
    pub lights: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct States {
    pub thinking: StateSettings,
    pub working: StateSettings,
    pub compacting: StateSettings,
    pub needs_input: StateSettings,
    pub plan_ready: StateSettings,
    pub done: StateSettings,
    pub error: StateSettings,
    pub rate_limited: StateSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateSettings {
    /// A disabled state is treated like idle: the lamps go back to normal.
    pub enabled: bool,
    /// `#rrggbb`, or `keep` to leave the lamp's colour alone.
    pub color: String,
    /// Percent; the global cap still applies.
    pub brightness: u8,
    pub effect: Effect,
    pub speed: Speed,
    pub transition_ms: u32,
    /// Only used for `done`: how long it stays before the lamps are restored.
    pub hold_seconds: u64,
    /// Played when the outputs switch to this state, also when the state is
    /// disabled for the lamps.
    pub sound: crate::sound::Sound,
    /// The name of the file behind `Sound::Own`; the file itself is a copy (`sound::adopt`).
    pub sound_file: Option<String>,
}

impl StateSettings {
    /// The look at an escalation step (`Escalation::level`). Step 1: one speed
    /// faster at full brightness, and a steady lamp starts to pulse. Step 2:
    /// fast blink. The brightness limit still applies when it is shown.
    pub fn escalated(&self, level: u8) -> Self {
        let (effect, speed) = match (level, self.effect, self.speed) {
            (0, ..) => return self.clone(),
            (1, Effect::Blink, Speed::Slow) => (Effect::Blink, Speed::Medium),
            (1, Effect::Blink, _) => (Effect::Blink, Speed::Fast),
            (1, Effect::Pulse, Speed::Slow) => (Effect::Pulse, Speed::Medium),
            (1, Effect::Pulse, _) => (Effect::Pulse, Speed::Fast),
            (1, Effect::Steady | Effect::FlashOnce, _) => (Effect::Pulse, Speed::Medium),
            _ => (Effect::Blink, Speed::Fast),
        };
        Self {
            brightness: 100,
            effect,
            speed,
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Steady,
    Pulse,
    Blink,
    FlashOnce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    Slow,
    Medium,
    Fast,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            port: crate::DEFAULT_PORT,
        }
    }
}

impl Default for SessionSection {
    fn default() -> Self {
        Self {
            idle_prompt_needs_input: false,
            stale_minutes: 30,
            min_dwell_seconds: 2,
            done_until_seen: false,
            done_limit_minutes: 60,
        }
    }
}

impl Default for HueConfig {
    fn default() -> Self {
        Self {
            bridge_id: None,
            bridge_host: None,
            lights: Vec::new(),
            max_brightness: 60,
            leave_off_lamps_off: true,
            glow_on_change: false,
            app_key: None,
        }
    }
}

impl Default for Sinks {
    fn default() -> Self {
        Self {
            hue: true,
            tray: true,
            notify: false,
        }
    }
}

impl Default for States {
    fn default() -> Self {
        let state = |color: &str, effect| StateSettings {
            enabled: true,
            color: color.into(),
            brightness: 100,
            effect,
            speed: Speed::Slow,
            transition_ms: 400,
            hold_seconds: 30,
            sound: crate::sound::Sound::None,
            sound_file: None,
        };
        Self {
            // Same blue as `working`, so the split is invisible until the user changes one.
            thinking: state("#2f7bff", Effect::Steady),
            working: state("#2f7bff", Effect::Steady),
            compacting: state("#a259ff", Effect::Pulse),
            needs_input: state("#ff3b30", Effect::Pulse),
            plan_ready: state("#40c8e0", Effect::Pulse),
            done: state("#30d158", Effect::Steady),
            error: state("#ff9500", Effect::Steady),
            rate_limited: state("#ffd60a", Effect::Steady),
        }
    }
}

impl States {
    /// Settings for a state; `None` for idle, which has no look of its own.
    pub fn get(&self, state: State) -> Option<&StateSettings> {
        match state {
            State::Idle => None,
            State::Thinking => Some(&self.thinking),
            State::Working => Some(&self.working),
            State::NeedsInput => Some(&self.needs_input),
            State::Done => Some(&self.done),
            State::Error => Some(&self.error),
            State::Compacting => Some(&self.compacting),
            State::RateLimited => Some(&self.rate_limited),
            State::PlanReady => Some(&self.plan_ready),
        }
    }

    pub fn get_mut(&mut self, state: State) -> Option<&mut StateSettings> {
        match state {
            State::Idle => None,
            State::Thinking => Some(&mut self.thinking),
            State::Working => Some(&mut self.working),
            State::NeedsInput => Some(&mut self.needs_input),
            State::Done => Some(&mut self.done),
            State::Error => Some(&mut self.error),
            State::Compacting => Some(&mut self.compacting),
            State::RateLimited => Some(&mut self.rate_limited),
            State::PlanReady => Some(&mut self.plan_ready),
        }
    }

    fn all(&self) -> [(&'static str, &StateSettings); 8] {
        [
            ("thinking", &self.thinking),
            ("working", &self.working),
            ("needs_input", &self.needs_input),
            ("done", &self.done),
            ("error", &self.error),
            ("compacting", &self.compacting),
            ("rate_limited", &self.rate_limited),
            ("plan_ready", &self.plan_ready),
        ]
    }
}

impl Config {
    /// Parse a config file. Keys that are left out keep their defaults.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let user: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut merged = toml::Table::try_from(Config::default()).map_err(|e| e.to_string())?;
        merge(&mut merged, user);
        let config: Config = merged.try_into().map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=100).contains(&self.hue.max_brightness) {
            return Err("hue.max_brightness must be 1 to 100".into());
        }
        for (name, s) in self.states.all() {
            if s.color != "keep" && hex_to_xy(&s.color).is_none() {
                return Err(format!(
                    "states.{name}.color must be #rrggbb or \"keep\", got {:?}",
                    s.color
                ));
            }
            if !(1..=100).contains(&s.brightness) {
                return Err(format!("states.{name}.brightness must be 1 to 100"));
            }
        }
        if self.escalation.after_minutes == 0 {
            return Err("escalation.after_minutes must be at least 1".into());
        }
        if self.session.done_limit_minutes == 0 {
            return Err("session.done_limit_minutes must be at least 1".into());
        }
        if minute(&self.quiet_hours.start).is_none() || minute(&self.quiet_hours.end).is_none() {
            return Err("quiet_hours.start and .end must be times like 22:00".into());
        }
        let mut mapped: Vec<&String> = Vec::new();
        for project in &self.aggregation.projects {
            if project.path.trim().is_empty() {
                return Err("every project needs a folder".into());
            }
            for light in &project.lights {
                if mapped.contains(&light) {
                    return Err("a lamp can follow only one project".into());
                }
                mapped.push(light);
            }
        }
        Ok(())
    }

    /// Load the config file; a missing file means defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// A lamp of any system is connected and follows the sessions.
    pub fn has_lamps(&self) -> bool {
        !self.hue.lights.is_empty()
            || !self.homeassistant.lights.is_empty()
            || !self.dirigera.lights.is_empty()
            || !self.wled.active().is_empty()
            || !self.lifx.selected().is_empty()
            || !self.govee.active().is_empty()
            || self.nanoleaf.devices.iter().any(|d| d.enabled)
    }

    /// Which lamps follow which sessions: (folder or `None` for all sessions,
    /// lamp ids). `selected` are the lamps of one system that follow the
    /// sessions; ids of other systems' lamps in a project are passed over. In
    /// `per-project` mode, selected lamps without a project keep following
    /// every session.
    pub fn lamp_groups(&self, selected: &[String]) -> Vec<(Option<String>, Vec<String>)> {
        let projects: &[Project] = match self.aggregation.mode {
            Mode::Priority => &[],
            Mode::PerProject => &self.aggregation.projects,
        };
        let mapped = |id: &String| projects.iter().any(|p| p.lights.contains(id));
        let rest = selected.iter().filter(|id| !mapped(id)).cloned();
        projects
            .iter()
            .map(|p| {
                let own = p.lights.iter().filter(|id| selected.contains(id));
                (Some(p.path.clone()), own.cloned().collect::<Vec<_>>())
            })
            .chain([(None, rest.collect())])
            .filter(|(_, lights)| !lights.is_empty())
            .collect()
    }

    pub fn session(&self) -> SessionConfig {
        SessionConfig {
            done_decay: Duration::from_secs(self.states.done.hold_seconds),
            stale_after: Duration::from_secs(self.session.stale_minutes * 60),
            idle_prompt_needs_input: self.session.idle_prompt_needs_input,
            min_dwell: Duration::from_secs(self.session.min_dwell_seconds),
            done_until_seen: self.session.done_until_seen,
            done_limit: Duration::from_secs(self.session.done_limit_minutes * 60),
        }
    }

    /// The Hue application key: OS credential store first, config file as fallback.
    pub fn hue_key(&self) -> Option<String> {
        self.hue
            .bridge_id
            .as_deref()
            .and_then(|id| keyring::Entry::new(KEYRING_SERVICE, id).ok())
            .and_then(|entry| entry.get_password().ok())
            .or_else(|| self.hue.app_key.clone())
    }

    /// A client for the paired bridge. Blocking: not for use on the tokio runtime.
    pub fn hue_client(&self) -> Result<crate::hue::HueClient, String> {
        let not_paired = "no Hue Bridge is connected yet";
        let host = self.hue.bridge_host.as_deref().ok_or(not_paired)?;
        let key = self.hue_key().ok_or(not_paired)?;
        let certificate = fs::read(bridge_cert_path()).map_err(|_| not_paired)?;
        crate::hue::HueClient::new(host, &key, certificate).map_err(|e| e.to_string())
    }

    /// Store the key in the OS credential store, or in the config if there is none.
    /// Returns true when the credential store took it.
    pub fn set_hue_key(&mut self, bridge_id: &str, key: &str) -> bool {
        let stored = keyring::Entry::new(KEYRING_SERVICE, bridge_id)
            .and_then(|entry| entry.set_password(key))
            .is_ok();
        self.hue.app_key = (!stored).then(|| key.to_owned());
        stored
    }

    /// Forget the bridge: its key, certificate and lamp selection. The
    /// brightness limit and the switched-off rule stay: all lamps use them.
    pub fn disconnect_hue(&mut self) {
        if let Some(id) = &self.hue.bridge_id
            && let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, id)
        {
            let _ = entry.delete_credential();
        }
        let _ = fs::remove_file(bridge_cert_path());
        self.hue = HueConfig {
            max_brightness: self.hue.max_brightness,
            leave_off_lamps_off: self.hue.leave_off_lamps_off,
            glow_on_change: self.hue.glow_on_change,
            ..HueConfig::default()
        };
    }
}

const KEYRING_SERVICE: &str = "sessionglow";

fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        if let toml::Value::Table(over) = value {
            if let Some(toml::Value::Table(base)) = base.get_mut(&key) {
                merge(base, over);
                continue;
            }
            base.insert(key, toml::Value::Table(over));
        } else {
            base.insert(key, value);
        }
    }
}

/// `%APPDATA%\sessionglow` on Windows, `$XDG_CONFIG_HOME/sessionglow` or
/// `~/.config/sessionglow` elsewhere.
// shortcut: macOS gets ~/.config, not ~/Library/Application Support; switch to the `dirs`
// crate when macOS becomes a release target.
pub fn config_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    base.unwrap_or_else(|| PathBuf::from("."))
        .join("sessionglow")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// The bridge certificate pinned at pairing (DER).
pub fn bridge_cert_path() -> PathBuf {
    config_dir().join("bridge.der")
}

/// Write a file only the user can read (the config may hold the fallback key).
/// Through a temporary file, so a crash leaves the old content or the new one.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    let mut file = fs::File::create(&temp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()?; // on the disk before it takes the old file's place
    drop(file);
    fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_keeps_per_state_defaults() {
        let cfg = Config::from_toml(
            r##"
            [hue]
            lights = ["a", "b"]

            [states.needs_input]
            effect = "blink"

            [states.done]
            color = "#00ff00"
            hold_seconds = 10
            "##,
        )
        .unwrap();
        assert_eq!(cfg.hue.lights, ["a", "b"]);
        assert_eq!(cfg.hue.max_brightness, 60);
        assert_eq!(cfg.states.needs_input.effect, Effect::Blink);
        assert_eq!(cfg.states.needs_input.color, "#ff3b30");
        assert_eq!(cfg.states.done.color, "#00ff00");
        assert_eq!(cfg.session().done_decay, Duration::from_secs(10));
        assert_eq!(cfg.server.port, 17360);
    }

    #[test]
    fn empty_file_is_the_default_and_default_round_trips() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert_eq!(Config::from_toml(&text).unwrap(), Config::default());
    }

    #[test]
    fn bad_values_and_typos_are_rejected() {
        for bad in [
            "[states.done]\ncolor = \"green\"",
            "[states.done]\nbrightness = 0",
            "[states.done]\ncolour = \"#00ff00\"",
            "[hue]\nmax_brightness = 101",
            "[states.done]\neffect = \"strobe\"",
            "[escalation]\nafter_minutes = 0",
            "[session]\ndone_limit_minutes = 0",
        ] {
            assert!(Config::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn escalation_is_off_by_default_and_steps_with_the_wait() {
        let t = Instant::now();
        let min = |m: u64| t + Duration::from_secs(m * 60);
        assert_eq!(Escalation::default().level(t, min(600)), 0);

        let on = Config::from_toml("[escalation]\nenabled = true")
            .unwrap()
            .escalation;
        let levels = [0, 1, 2, 11, 12, 600].map(|m| on.level(t, min(m)));
        assert_eq!(levels, [0, 0, 1, 1, 2, 2]);
        assert_eq!(
            on.level(min(5), t),
            0,
            "a clock that runs backwards is no wait"
        );

        let one_step = Escalation {
            then_after_minutes: 0,
            ..on
        };
        assert_eq!(one_step.level(t, min(600)), 1);
    }

    #[test]
    fn escalated_look_gets_faster_then_blinks() {
        let base = States::default().needs_input; // pulse, slow
        assert_eq!(base.escalated(0), base);
        let one = base.escalated(1);
        assert_eq!((one.effect, one.speed), (Effect::Pulse, Speed::Medium));
        let two = base.escalated(2);
        assert_eq!((two.effect, two.speed), (Effect::Blink, Speed::Fast));
        assert_eq!(two.color, base.color);

        let steady = StateSettings {
            effect: Effect::Steady,
            brightness: 40,
            ..base
        };
        let one = steady.escalated(1);
        assert_eq!((one.effect, one.brightness), (Effect::Pulse, 100));
    }

    #[test]
    fn quiet_hours_parse_and_validate() {
        let cfg = Config::from_toml("[quiet_hours]\nenabled = true\nstart = \"23:30\"").unwrap();
        assert_eq!(cfg.quiet_hours.window(), Some((23 * 60 + 30, 7 * 60)));
        assert_eq!(Config::default().quiet_hours.window(), None);
        assert!(Config::from_toml("[quiet_hours]\nstart = \"25:00\"").is_err());
    }

    #[test]
    fn lamp_groups_follow_the_aggregation_mode() {
        let text = r#"
            [hue]
            lights = ["a", "b", "c"]
            [aggregation]
            mode = "per-project"
            [[aggregation.projects]]
            path = "C:/dev/shop"
            lights = ["b", "x"]
        "#;
        let cfg = Config::from_toml(text).unwrap();
        assert_eq!(
            cfg.lamp_groups(&cfg.hue.lights),
            [
                (Some("C:/dev/shop".to_owned()), vec!["b".to_owned()]),
                (None, vec!["a".to_owned(), "c".to_owned()]),
            ]
        );
        let priority = Config::from_toml(&text.replace("per-project", "priority")).unwrap();
        let all = priority.lamp_groups(&priority.hue.lights);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1.len(), 3);

        // Another system's lamp in the same project; Hue's are passed over.
        let other = cfg.lamp_groups(&["x".to_owned()]);
        assert_eq!(
            other,
            [(Some("C:/dev/shop".to_owned()), vec!["x".to_owned()])]
        );

        let twice = format!("{text}\n[[aggregation.projects]]\npath = \"D:/x\"\nlights = [\"b\"]");
        assert!(Config::from_toml(&twice).is_err());
    }

    #[test]
    fn saving_never_touches_the_old_file_before_the_new_one_is_complete() {
        let dir = std::env::temp_dir().join(format!("sessionglow-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (path, old) = (dir.join("config.toml"), dir.join("old"));
        write_private(&path, b"old").unwrap();
        // A second name for the same file: writing in place would show here.
        fs::hard_link(&path, &old).unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read(&old).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "nothing left over");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lamps_of_every_system_count_when_they_follow() {
        let has = |text: &str| Config::from_toml(text).unwrap().has_lamps();
        assert!(!has(""));
        let bulb = "serial = \"d073d5000001\"\naddress = \"192.168.1.30:56700\"\nlabel = \"\"\ncolor = true";
        let govee = "[[govee.devices]]\nid = \"a\"\nip = \"192.168.1.23\"\nsku = \"H1\"";
        let leaf = "[[nanoleaf.devices]]\nid = \"a\"\nname = \"\"\nmodel = \"\"\naddress = \"192.168.1.31:16021\"";
        for follows in [
            "[hue]\nlights = [\"a\"]",
            "[homeassistant]\nlights = [\"light.a\"]",
            "[dirigera]\nlights = [\"a\"]",
            "[wled]\ndevices = [\"192.168.1.50\"]",
            &format!("[[lifx.bulbs]]\n{bulb}\nselected = true"),
            govee,
            &format!("{leaf}\nenabled = true"),
        ] {
            assert!(has(follows), "{follows}");
        }
        for ignored in [
            "[wled]\ndevices = [\"192.168.1.50\"]\npaused = [\"192.168.1.50\"]",
            &format!("[[lifx.bulbs]]\n{bulb}\nselected = false"),
            &format!("[govee]\npaused = [\"a\"]\n{govee}"),
            &format!("{leaf}\nenabled = false"),
        ] {
            assert!(!has(ignored), "{ignored}");
        }
    }

    #[test]
    fn missing_file_loads_defaults() {
        let path = Path::new("definitely/not/here/config.toml");
        assert_eq!(Config::load(path).unwrap(), Config::default());
    }

    #[test]
    fn the_screen_shows_busy_states_only_when_asked() {
        let mut states = States::default();
        let mut screen = Screen::default();
        assert_eq!(screen.look(&states, State::NeedsInput, 0), None, "off");
        screen.style = ScreenStyle::Edge;
        let red = screen.look(&states, State::NeedsInput, 2).unwrap();
        assert_eq!((red.color.as_str(), red.effect), ("#ff3b30", Effect::Blink));
        assert!(screen.look(&states, State::Done, 0).is_some());
        assert_eq!(screen.look(&states, State::Idle, 0), None);
        assert_eq!(screen.look(&states, State::Working, 0), None);
        screen.while_working = true;
        assert!(screen.look(&states, State::Working, 0).is_some());
        states.working.enabled = false;
        assert_eq!(screen.look(&states, State::Working, 0), None);
    }
}
