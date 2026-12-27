//! The Nanoleaf sink: takes over the enabled devices, shows the state's look,
//! and gives each device back as it was, the running scene included.
//!
//! Pulse and blink in a colour are played by the device itself: one temporary
//! effect (`write` / `display`, the Fade motion between the state colour and
//! a dim or dark copy of it), so nothing is sent while it runs. Without a
//! colour (`keep`, or the white-only Elements) and for `flash_once` the driver
//! falls back to timed brightness calls, as the Hue driver does.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::{Info, Result};
use crate::config::{Effect, HueConfig, Speed, StateSettings, States};
use crate::session::State;
use crate::sink::{Glow, Sink, journal_entry};

/// What the sink needs from a device; lets tests drive it without HTTP.
pub trait Panel: Send {
    fn info(&self) -> Result<Info>;
    fn put_state(&self, body: &Value) -> Result<()>;
    fn put_effects(&self, body: &Value) -> Result<()>;
}

/// The lamp options shared with the other lamp systems (the `[hue]` section).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Global brightness cap in percent.
    pub max_brightness: u8,
    pub leave_off_lamps_off: bool,
    pub glow_on_change: bool,
}

impl Options {
    pub fn of(hue: &HueConfig) -> Self {
        Self {
            max_brightness: hue.max_brightness,
            leave_off_lamps_off: hue.leave_off_lamps_off,
            glow_on_change: hue.glow_on_change,
        }
    }
}

/// A device as it was before the takeover.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Snapshot {
    on: bool,
    brightness: u8,
    mode: Mode,
    model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Mode {
    /// A saved scene, by name.
    Effect(String),
    HueSat(u16, u8),
    /// Colour temperature in kelvin.
    Ct(u16),
}

impl Snapshot {
    fn of(info: &Info) -> Self {
        let state = &info.state;
        let scene = &info.effects.select;
        let mode = match state.color_mode.as_str() {
            // shortcut: an unsaved look (`*Dynamic*`, `*Static*`: a preview or
            // per-panel colours made in the Nanoleaf app) has no name to select
            // again, so it comes back as the plain colour the device reports.
            // Request and re-display its data if that turns out to matter.
            "effect" if !scene.is_empty() && !scene.starts_with('*') => Mode::Effect(scene.clone()),
            "ct" => Mode::Ct(state.ct.value),
            _ if white_only(&info.model) => Mode::Ct(state.ct.value),
            _ => Mode::HueSat(state.hue.value, state.sat.value),
        };
        Self {
            on: state.on.value,
            brightness: state.brightness.value,
            mode,
            model: info.model.clone(),
        }
    }
}

/// Elements (NL52) have warm and cool white LEDs only.
fn white_only(model: &str) -> bool {
    model.starts_with("NL52")
}

/// The Wi-Fi Essentials (NL7x) take palettes as hex strings (`hexPalette`).
fn hex_palette(model: &str) -> bool {
    model.starts_with("NL7")
}

struct Taken {
    /// Index into `Driver::panels`.
    index: usize,
    before: Snapshot,
    /// It shows a colour or an effect of ours.
    recoloured: bool,
}

/// The lamp logic, free of threads and clocks so tests can step it.
pub struct Driver<P> {
    /// Device id and device.
    panels: Vec<(String, P)>,
    options: Options,
    states: States,
    taken: Vec<Taken>,
    shown: Option<StateSettings>,
    glow: Glow,
    /// The state last asked for, so new settings can be re-applied to it.
    current: Option<State>,
    /// Its escalation step (`escalate`).
    level: u8,
    phase: u32,
    /// When the timed fallback wants its next step.
    next_at: Option<Instant>,
    /// Folder that holds one snapshot per device we currently drive, so a
    /// later start can give the devices back if this process dies.
    journal: Option<PathBuf>,
}

fn journal_file(dir: &Path, id: &str) -> Option<PathBuf> {
    // The id becomes a file name: accept serial-number characters only.
    let safe = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| dir.join(format!("{id}.json")))
}

/// Give back devices that a killed or crashed run left in a state colour.
/// An entry stays on disk while its device cannot be reached.
pub fn recover<P: Panel>(panels: &[(String, P)], dir: &Path) {
    for (id, panel) in panels {
        let Some(file) = journal_file(dir, id) else {
            continue;
        };
        match journal_entry::<Snapshot>(&file) {
            Some(before) => match give_back(panel, &before) {
                Ok(()) => drop(std::fs::remove_file(&file)),
                Err(e) => eprintln!("nanoleaf: could not restore a device from the last run: {e}"),
            },
            None => drop(std::fs::remove_file(&file)),
        }
    }
}

impl<P: Panel> Driver<P> {
    pub fn new(panels: Vec<(String, P)>, options: Options, states: States) -> Self {
        Self {
            panels,
            options,
            states,
            taken: Vec::new(),
            shown: None,
            glow: Glow::default(),
            current: None,
            level: 0,
            phase: 0,
            next_at: None,
            journal: None,
        }
    }

    pub fn with_journal(mut self, dir: PathBuf) -> Self {
        self.journal = Some(dir);
        self
    }

    pub fn next_at(&self) -> Option<Instant> {
        self.next_at
    }

    pub fn apply(&mut self, state: State) {
        self.level = 0; // every new wait starts without escalation
        self.draw(state);
    }

    /// A state that waits for the user has gone unanswered long enough for step
    /// `level` (0: back to the plain look). The brightness limit holds as for any look.
    pub fn escalate(&mut self, level: u8) {
        if let Some(state) = self.current.filter(|s| s.waits_for_user()) {
            self.level = level;
            self.draw(state);
        }
    }

    fn draw(&mut self, state: State) {
        self.current = Some(state);
        let enabled = self.states.get(state).filter(|s| s.enabled);
        let Some(settings) = enabled.map(|s| s.escalated(self.level)) else {
            return self.restore();
        };
        // thinking and working share a look by default: keep the effect running.
        if self.shown.as_ref().is_some_and(|s| same_look(s, &settings)) {
            return;
        }
        // A tool call does not cut a glow short: it settles to the new look.
        if self.glow.running() && state.is_busy() {
            self.shown = Some(settings);
            return;
        }
        if self.taken.is_empty() {
            self.take_over();
        }
        self.shown = Some(settings);
        self.phase = 0;
        self.glow.stop();
        self.send_frame();
    }

    /// Glow up once in the look of `state`, then go on with the current one.
    pub fn glow(&mut self, state: State) {
        if self.options.glow_on_change
            && self.shown.is_some()
            && self.glow.start(&self.states, state)
        {
            self.glow_step();
        }
    }

    fn glow_step(&mut self) {
        let Some(shown) = self.shown.clone() else {
            return;
        };
        self.phase = 0;
        if let Some(look) = self.glow.step(&shown, self.options.max_brightness) {
            self.send(&look);
            // The devices fade in whole seconds, so each step lasts that long.
            let fade = Duration::from_secs(whole_seconds(look.transition_ms.into()));
            self.next_at = Some(Instant::now() + fade);
        } else if matches!(shown.effect, Effect::Pulse | Effect::Blink) {
            self.send_frame(); // a lasting effect goes on from its start
        } else {
            self.next_at = None;
        }
    }

    /// Advance the timed fallback or a glow by one step.
    pub fn phase(&mut self) {
        if self.glow.running() {
            self.glow_step();
        } else if self.shown.is_some() {
            self.phase += 1;
            self.send_frame();
        }
    }

    pub fn restore(&mut self) {
        for taken in std::mem::take(&mut self.taken) {
            let (id, panel) = &self.panels[taken.index];
            // Keep the journal entry if the device could not be reached.
            match give_back(panel, &taken.before) {
                Ok(()) => {
                    if let Some(file) = self.journal_file(id) {
                        let _ = std::fs::remove_file(file);
                    }
                }
                Err(e) => eprintln!("nanoleaf: {id}: {e}"),
            }
        }
        self.shown = None;
        self.glow.stop();
        self.current = None;
        self.next_at = None;
    }

    /// New settings while running: the current state is redrawn with them.
    /// The snapshot is kept, so the devices do not flash back in between.
    pub fn reconfigure(&mut self, options: Options, states: States) {
        self.options = options;
        self.states = states;
        if let Some(state) = self.current {
            self.shown = None;
            self.draw(state);
        }
    }

    /// Snapshot the devices that we are allowed to drive.
    fn take_over(&mut self) {
        for (index, (id, panel)) in self.panels.iter().enumerate() {
            match panel.info() {
                // Devices that are off stay off by default.
                Ok(info) if info.state.on.value || !self.options.leave_off_lamps_off => {
                    let mut before = Snapshot::of(&info);
                    let mut recoloured = false;
                    if let Some(file) = self.journal_file(id) {
                        if let Some(entry) = journal_entry(&file) {
                            before = entry;
                            recoloured = true;
                        }
                        let body = serde_json::to_vec(&before).unwrap_or_default();
                        if let Err(e) = crate::config::write_private(&file, &body) {
                            eprintln!("nanoleaf: restore journal: {e}");
                        }
                    }
                    self.taken.push(Taken {
                        index,
                        before,
                        recoloured,
                    });
                }
                Ok(_) => {}
                Err(e) => eprintln!("nanoleaf: {id}: {e}"),
            }
        }
    }

    fn send_frame(&mut self) {
        let Some(settings) = self.shown.clone() else {
            return;
        };
        let wait = self.send(&settings);
        self.next_at = wait.map(|wait| Instant::now() + wait);
    }

    /// Step `self.phase` of a look, to every device; the time until the next step.
    fn send(&mut self, settings: &StateSettings) -> Option<Duration> {
        let mut wait = None;
        for taken in &mut self.taken {
            let (id, panel) = &self.panels[taken.index];
            let model = &taken.before.model;
            let colour = rgb(&settings.color).filter(|_| !white_only(model));
            let cap = self.options.max_brightness;
            let (calls, next) = frame(settings, cap, self.phase, colour, hex_palette(model));
            let sent = (|| {
                // "Keep" means the device's own look, not the last state's.
                if self.phase == 0 && taken.recoloured && colour.is_none() {
                    put_mode(panel, &taken.before.mode)?;
                    taken.recoloured = false;
                }
                taken.recoloured |= colour.is_some();
                for call in &calls {
                    match call {
                        Call::State(body) => panel.put_state(body)?,
                        Call::Effects(body) => panel.put_effects(body)?,
                    }
                }
                Ok(())
            })();
            if let Err::<(), super::Error>(e) = sent {
                eprintln!("nanoleaf: {id}: {e}");
            }
            wait = wait.or(next);
        }
        wait
    }

    fn journal_file(&self, id: &str) -> Option<PathBuf> {
        journal_file(self.journal.as_deref()?, id)
    }
}

fn same_look(a: &StateSettings, b: &StateSettings) -> bool {
    (&a.color, a.brightness, a.effect, a.speed, a.transition_ms)
        == (&b.color, b.brightness, b.effect, b.speed, b.transition_ms)
}

fn put_mode(panel: &impl Panel, mode: &Mode) -> Result<()> {
    match mode {
        Mode::Effect(name) => panel.put_effects(&json!({ "select": name })),
        Mode::HueSat(hue, sat) => {
            panel.put_state(&json!({ "hue": { "value": hue }, "sat": { "value": sat } }))
        }
        Mode::Ct(kelvin) => panel.put_state(&json!({ "ct": { "value": kelvin } })),
    }
}

/// Scene or colour first, then brightness, power last: selecting a scene
/// switches the device on, and a device that was off must end up off.
fn give_back(panel: &impl Panel, before: &Snapshot) -> Result<()> {
    put_mode(panel, &before.mode)?;
    panel.put_state(&json!({ "brightness": { "value": before.brightness } }))?;
    panel.put_state(&json!({ "on": { "value": before.on } }))
}

#[derive(Debug, PartialEq)]
enum Call {
    State(Value),
    Effects(Value),
}

/// `#rrggbb` as bytes; `None` for `keep`.
fn rgb(hex: &str) -> Option<[u8; 3]> {
    let n = u32::from_str_radix(hex.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// Hue in degrees (0 to 359) and saturation in percent.
fn hue_sat([r, g, b]: [u8; 3]) -> (u16, u8) {
    let (r, g, b) = (f64::from(r), f64::from(g), f64::from(b));
    let max = r.max(g).max(b);
    let delta = max - r.min(g).min(b);
    if delta == 0.0 {
        return (0, 0);
    }
    let sixth = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (
        (sixth * 60.0).round() as u16 % 360,
        (delta / max * 100.0).round() as u8,
    )
}

/// The Fade motion, one of the plugins every controller ships with.
const FADE: &str = "b3fd723a-aae8-4c99-bf2b-087159e0ef53";

/// A temporary effect that fades between the colour at full palette
/// brightness and the same colour at `low` percent. Times in tenths of a second.
fn fade(colour: [u8; 3], low: u8, trans: u64, delay: u64, hex: bool) -> Value {
    let mut write = json!({
        "command": "display",
        "version": "2.0",
        "animType": "plugin",
        "colorType": "HSB",
        "pluginType": "color",
        "pluginUuid": FADE,
        "pluginOptions": [
            { "name": "transTime", "value": trans },
            { "name": "delayTime", "value": delay },
            { "name": "loop", "value": true },
        ],
    });
    if hex {
        // No brightness channel here: scale the colour itself, brightest channel to full.
        let max = u32::from(colour.into_iter().max().unwrap_or(0).max(1));
        let shade = |percent: u32| {
            let [r, g, b] = colour.map(|c| u32::from(c) * 255 / max * percent / 100);
            format!("{r:02X}{g:02X}{b:02X}")
        };
        write["hexPalette"] = json!([shade(100), shade(u32::from(low))]);
    } else {
        let (hue, saturation) = hue_sat(colour);
        write["palette"] = json!([
            { "hue": hue, "saturation": saturation, "brightness": 100 },
            { "hue": hue, "saturation": saturation, "brightness": low },
        ]);
    }
    json!({ "write": write })
}

fn whole_seconds(ms: u64) -> u64 {
    (ms + 500) / 1000
}

/// The calls for one step of a state's look, and how long until the next
/// step (`None`: settled, or the device animates by itself).
fn frame(
    s: &StateSettings,
    cap: u8,
    phase: u32,
    colour: Option<[u8; 3]>,
    hex: bool,
) -> (Vec<Call>, Option<Duration>) {
    let bright = s.brightness.min(cap).max(1);
    let low = (u32::from(bright) * 3 / 10).max(1) as u8;
    // The API takes whole seconds; shorter fades are left to the device.
    let lit = |brightness: u8, fade_ms: u64, with_colour: bool| {
        let mut body = json!({ "on": { "value": true }, "brightness": { "value": brightness } });
        let seconds = whole_seconds(fade_ms);
        if seconds > 0 {
            body["brightness"]["duration"] = json!(seconds);
        }
        if let Some((hue, sat)) = colour.filter(|_| with_colour).map(hue_sat) {
            body["hue"] = json!({ "value": hue });
            body["sat"] = json!({ "value": sat });
        }
        Call::State(body)
    };
    let even = phase.is_multiple_of(2);
    let half = match (s.effect, s.speed) {
        (Effect::Pulse, Speed::Slow) => 2000,
        (Effect::Pulse, Speed::Medium) => 1250,
        (Effect::Pulse, Speed::Fast) => 750,
        (Effect::Blink, Speed::Slow) => 1000,
        (Effect::Blink, Speed::Medium) => 600,
        (Effect::Blink, Speed::Fast) => 400,
        (Effect::FlashOnce, _) => 250,
        (Effect::Steady, _) => 0,
    };
    let tenths = (half + 50) / 100;
    match (s.effect, colour) {
        (Effect::Steady, _) => (vec![lit(bright, u64::from(s.transition_ms), true)], None),
        // Device-side: sent once, then the panels animate by themselves.
        (Effect::Pulse | Effect::Blink, Some(colour)) => {
            let effect = match s.effect {
                Effect::Pulse => fade(colour, 30, tenths, 0, hex),
                // Hard edges: the shortest fade, then hold. Dark, not off.
                _ => fade(colour, 0, 1, tenths - 1, hex),
            };
            let calls = match phase {
                0 => vec![lit(bright, 0, false), Call::Effects(effect)],
                _ => Vec::new(),
            };
            (calls, None)
        }
        (Effect::Pulse, None) => {
            let call = match (phase, even) {
                (0, _) => lit(bright, u64::from(s.transition_ms), false),
                (_, true) => lit(bright, half, false),
                (_, false) => lit(low, half, false),
            };
            (vec![call], Some(Duration::from_millis(half)))
        }
        (Effect::Blink, None) => {
            let call = if even {
                lit(bright, 0, false)
            } else {
                Call::State(json!({ "on": { "value": false } }))
            };
            (vec![call], Some(Duration::from_millis(half)))
        }
        // Bright, dip, bright, then stay.
        (Effect::FlashOnce, _) => {
            let call = lit(if even { bright } else { low }, 0, phase == 0);
            (
                vec![call],
                (phase < 2).then_some(Duration::from_millis(half)),
            )
        }
    }
}

enum Command {
    Apply(State),
    Escalate(u8),
    Glow(State),
    Restore,
    Configure(Box<(Options, States)>),
    Stop,
}

/// Lets the settings UI push new settings to a running sink.
#[derive(Clone)]
pub struct Handle(mpsc::Sender<Command>);

impl Handle {
    pub fn configure(&self, options: Options, states: States) {
        let _ = self.0.send(Command::Configure(Box::new((options, states))));
    }
}

/// Runs a `Driver` on its own thread, so slow device calls never hold up hook
/// handling. Dropping the sink restores the devices and waits for that to finish.
pub struct NanoleafSink {
    commands: Option<mpsc::Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

impl NanoleafSink {
    pub fn spawn<P: Panel + 'static>(mut driver: Driver<P>) -> Self {
        let (commands, inbox) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            'run: loop {
                let received = match driver.next_at() {
                    Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                    None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                let first = match received {
                    Ok(command) => command,
                    Err(RecvTimeoutError::Timeout) => {
                        driver.phase();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                let batch: Vec<_> = std::iter::once(first).chain(inbox.try_iter()).collect();
                // Coalesce: of several queued targets only the latest matters.
                let is_target = |c: &Command| matches!(c, Command::Apply(_) | Command::Restore);
                let last_target = batch.iter().rposition(is_target);
                for (i, command) in batch.into_iter().enumerate() {
                    match command {
                        Command::Apply(state) if Some(i) == last_target => driver.apply(state),
                        Command::Restore if Some(i) == last_target => driver.restore(),
                        Command::Apply(_) | Command::Restore => {}
                        Command::Escalate(level) => driver.escalate(level),
                        Command::Glow(state) => driver.glow(state),
                        Command::Configure(new) => driver.reconfigure(new.0, new.1),
                        Command::Stop => break 'run,
                    }
                }
            }
            driver.restore();
        });
        Self {
            commands: Some(commands),
            worker: Some(worker),
        }
    }

    pub fn handle(&self) -> Handle {
        Handle(self.commands.clone().expect("sink is running"))
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Sink for NanoleafSink {
    fn apply(&mut self, state: State) {
        self.send(Command::Apply(state));
    }

    fn restore(&mut self) {
        self.send(Command::Restore);
    }

    fn escalate(&mut self, level: u8) {
        self.send(Command::Escalate(level));
    }

    fn glow(&mut self, state: State) {
        self.send(Command::Glow(state));
    }
}

impl Drop for NanoleafSink {
    fn drop(&mut self) {
        // Explicit stop: handles may still hold the channel open.
        self.send(Command::Stop);
        self.commands = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::{MockDevice, fixture_info};
    use super::*;
    use std::sync::{Arc, Mutex};

    /// In-memory device: serves the fixture (edited per test), records every PUT.
    #[derive(Clone)]
    struct Fake {
        info: Info,
        calls: Arc<Mutex<Vec<(&'static str, Value)>>>,
    }

    impl Fake {
        fn new(edit: impl FnOnce(&mut Info)) -> Self {
            let mut info = fixture_info();
            edit(&mut info);
            Self {
                info,
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<(&'static str, Value)> {
            std::mem::take(&mut self.calls.lock().unwrap())
        }
    }

    impl Panel for Fake {
        fn info(&self) -> Result<Info> {
            Ok(self.info.clone())
        }
        fn put_state(&self, body: &Value) -> Result<()> {
            self.calls.lock().unwrap().push(("state", body.clone()));
            Ok(())
        }
        fn put_effects(&self, body: &Value) -> Result<()> {
            self.calls.lock().unwrap().push(("effects", body.clone()));
            Ok(())
        }
    }

    const ID: &str = "S20221A0042";

    fn driver(fake: &Fake, edit: impl FnOnce(&mut Options, &mut States)) -> Driver<Fake> {
        let mut options = Options::of(&HueConfig::default());
        let mut states = States::default();
        edit(&mut options, &mut states);
        Driver::new(vec![(ID.to_owned(), fake.clone())], options, states)
    }

    /// Default `working`: #2f7bff, capped at 60 %; the 400 ms fade is under a second.
    fn working() -> (&'static str, Value) {
        let body = json!({
            "on": { "value": true },
            "brightness": { "value": 60 },
            "hue": { "value": 218 },
            "sat": { "value": 82 },
        });
        ("state", body)
    }

    /// The fixture shows the scene "Northern Lights" at 70 %.
    fn scene_back() -> Vec<(&'static str, Value)> {
        vec![
            ("effects", json!({ "select": "Northern Lights" })),
            ("state", json!({ "brightness": { "value": 70 } })),
            ("state", json!({ "on": { "value": true } })),
        ]
    }

    #[test]
    fn a_long_wait_speeds_the_effect_up_and_then_blinks() {
        let fake = Fake::new(|_| {});
        let dimmer = |_: &mut Options, states: &mut States| states.needs_input.brightness = 40;
        let mut d = driver(&fake, dimmer);
        // Brightness, then fade time and low point of the device's own effect.
        let seen = || {
            let mut looks = Vec::new();
            for (kind, body) in fake.calls() {
                if kind == "state" {
                    looks.push((body["brightness"]["value"].clone(), None));
                } else if let Some(write) = body.get("write") {
                    let time = write["pluginOptions"][0]["value"].clone();
                    let low = write["palette"][1]["brightness"].clone();
                    looks.last_mut().unwrap().1 = Some((time, low));
                }
            }
            looks
        };
        let look = |bright: u8, time: u8, low: u8| (json!(bright), Some((json!(time), json!(low))));
        let (plain, blink) = (look(40, 20, 30), look(60, 1, 0));
        d.apply(State::NeedsInput);
        assert_eq!(seen(), std::slice::from_ref(&plain));
        // Step 1: full brightness, capped at the 60 % limit, one speed faster.
        d.escalate(1);
        assert_eq!(seen(), [look(60, 13, 30)]);
        d.escalate(1);
        assert_eq!(seen(), [], "the same step again changes nothing");
        // Step 2: fast blink. New settings keep the step.
        d.escalate(2);
        d.reconfigure(d.options, d.states.clone());
        assert_eq!(seen(), [blink.clone(), blink.clone()]);
        // Answered and asked again before the device caught up: a new wait.
        d.apply(State::NeedsInput);
        assert_eq!(seen(), std::slice::from_ref(&plain));
        d.escalate(2);
        d.escalate(0);
        assert_eq!(seen(), [blink.clone(), plain]);
        d.apply(State::Working);
        d.escalate(2); // late call for a state that is gone: ignored
        assert_eq!(seen(), [(json!(60), None)]);
        d.restore();
        assert_eq!(fake.calls(), scene_back());

        let mut sink = NanoleafSink::spawn(driver(&fake, dimmer));
        sink.apply(State::NeedsInput);
        sink.escalate(2);
        drop(sink);
        assert_eq!(seen()[1], blink, "the sink passes the step on");
    }

    #[test]
    fn a_glow_swells_in_the_new_colour_and_the_effect_goes_on() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |options, _| options.glow_on_change = true);
        d.apply(State::NeedsInput); // pulses by itself
        let pulse = fake.calls();
        d.glow(State::Done);
        for _ in 0..3 {
            d.phase();
        }
        assert_eq!(d.next_at(), None);
        let calls = fake.calls();
        let steps: Vec<_> = calls[..3]
            .iter()
            .map(|(_, b)| (&b["brightness"], &b["hue"]["value"]))
            .collect();
        let fade = |value: u8, seconds: u8| json!({ "value": value, "duration": seconds });
        assert_eq!(
            steps,
            [
                (&fade(15, 1), &json!(135)),
                (&fade(60, 1), &json!(135)),
                (&fade(60, 2), &json!(3)),
            ]
        );
        assert_eq!(calls[3..], pulse);
        d.glow(State::Done);
        fake.calls();
        d.restore();
        assert_eq!((d.next_at(), fake.calls()), (None, scene_back()));
    }

    #[test]
    fn a_state_sets_colour_and_capped_brightness_and_the_scene_comes_back() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Working);
        assert_eq!(fake.calls(), [working()]);
        assert_eq!(d.next_at(), None);

        d.restore();
        assert_eq!(fake.calls(), scene_back());
        d.restore();
        assert_eq!(fake.calls(), []);
    }

    #[test]
    fn pulse_is_one_device_side_effect() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::NeedsInput);
        let effect = json!({ "write": {
            "command": "display",
            "version": "2.0",
            "animType": "plugin",
            "colorType": "HSB",
            "pluginType": "color",
            "pluginUuid": "b3fd723a-aae8-4c99-bf2b-087159e0ef53",
            "pluginOptions": [
                { "name": "transTime", "value": 20 },
                { "name": "delayTime", "value": 0 },
                { "name": "loop", "value": true },
            ],
            "palette": [
                { "hue": 3, "saturation": 81, "brightness": 100 },
                { "hue": 3, "saturation": 81, "brightness": 30 },
            ],
        }});
        let power = json!({ "on": { "value": true }, "brightness": { "value": 60 } });
        assert_eq!(fake.calls(), [("state", power), ("effects", effect)]);
        // Nothing more to send: the panels animate by themselves.
        assert_eq!(d.next_at(), None);
        d.phase();
        assert_eq!(fake.calls(), []);

        d.restore();
        assert_eq!(fake.calls(), scene_back());
    }

    #[test]
    fn blink_fades_to_dark_with_hard_edges() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, states| {
            states.needs_input.effect = Effect::Blink;
            states.needs_input.speed = Speed::Medium;
        });
        d.apply(State::NeedsInput);
        let write = &fake.calls()[1].1["write"];
        assert_eq!(write["palette"][1]["brightness"], 0);
        assert_eq!(write["pluginOptions"][0]["value"], 1);
        assert_eq!(write["pluginOptions"][1]["value"], 5);
    }

    #[test]
    fn wifi_essentials_get_a_hex_palette() {
        let fake = Fake::new(|info| info.model = "NL72K1".into());
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::NeedsInput);
        let write = &fake.calls()[1].1["write"];
        // #ff3b30, and the same at 30 %.
        assert_eq!(write["hexPalette"], json!(["FF3B30", "4C110E"]));
        assert_eq!(write.get("palette"), None);
    }

    #[test]
    fn flash_once_and_looks_without_colour_are_timed() {
        let brightness = |calls: Vec<(&str, Value)>| -> Vec<Value> {
            let level = |(_, body): (&str, Value)| match body["on"]["value"] {
                Value::Bool(false) => json!("off"),
                _ => body["brightness"]["value"].clone(),
            };
            calls.into_iter().map(level).collect()
        };
        let run = |fake: &Fake, effect, colour: &str, steps| {
            let mut d = driver(fake, |_, states| {
                states.needs_input.effect = effect;
                states.needs_input.color = colour.into();
            });
            d.apply(State::NeedsInput);
            for _ in 1..steps {
                d.phase();
            }
            (brightness(fake.calls()), d.next_at().is_some())
        };
        let shapes = Fake::new(|_| {});
        let (flash, more) = run(&shapes, Effect::FlashOnce, "#ff3b30", 3);
        assert_eq!(flash, [json!(60), json!(18), json!(60)]);
        assert!(!more, "flash_once settles");

        let (pulse, more) = run(&shapes, Effect::Pulse, "keep", 3);
        assert_eq!(pulse, [json!(60), json!(18), json!(60)]);
        assert!(more);

        // Elements are white-only: no colour, no palette, the timed fallback.
        let elements = Fake::new(|info| info.model = "NL52".into());
        let mut d = driver(&elements, |_, states| {
            states.needs_input.effect = Effect::Blink
        });
        d.apply(State::NeedsInput);
        d.phase();
        let calls = elements.calls();
        assert!(
            calls
                .iter()
                .all(|(kind, body)| *kind == "state" && body.get("hue").is_none())
        );
        assert_eq!(brightness(calls), [json!(60), json!("off")]);
    }

    #[test]
    fn a_look_without_colour_first_stops_our_effect() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, states| states.done.color = "keep".into());
        d.apply(State::NeedsInput);
        fake.calls();
        d.apply(State::Done);
        let calls = fake.calls();
        assert_eq!(
            calls[0],
            ("effects", json!({ "select": "Northern Lights" }))
        );
        assert_eq!(calls[1].1["brightness"]["value"], 60);
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn devices_that_are_off_stay_off_unless_allowed_and_go_back_off() {
        let off = |info: &mut Info| {
            info.state.on.value = false;
            info.state.color_mode = "ct".into();
            info.effects.select = "*Solid*".into();
        };
        let fake = Fake::new(off);
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Working);
        assert_eq!(fake.calls(), []);

        let mut d = driver(&fake, |options, _| options.leave_off_lamps_off = false);
        d.apply(State::Working);
        assert_eq!(fake.calls(), [working()]);
        d.restore();
        assert_eq!(
            fake.calls(),
            [
                ("state", json!({ "ct": { "value": 4000 } })),
                ("state", json!({ "brightness": { "value": 70 } })),
                ("state", json!({ "on": { "value": false } })),
            ]
        );
    }

    #[test]
    fn an_unsaved_look_comes_back_as_its_colour() {
        let fake = Fake::new(|info| info.effects.select = "*Dynamic*".into());
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Working);
        fake.calls();
        d.restore();
        let colour = json!({ "hue": { "value": 30 }, "sat": { "value": 80 } });
        assert_eq!(fake.calls()[0], ("state", colour));
    }

    #[test]
    fn same_look_sends_nothing_and_new_settings_keep_the_snapshot() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Thinking);
        fake.calls();
        d.apply(State::Working);
        assert_eq!(fake.calls(), []);

        let mut states = States::default();
        states.working.color = "#00ff00".into();
        d.reconfigure(d.options, states.clone());
        assert_eq!(fake.calls()[0].1["hue"]["value"], 120);

        states.working.enabled = false;
        d.reconfigure(d.options, states);
        assert_eq!(fake.calls(), scene_back());
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-nanoleaf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        fake.calls();
        std::mem::forget(d); // the process dies with the panels still blue

        let panels = [(ID.to_owned(), fake.clone())];
        recover(&panels, &dir);
        assert_eq!(fake.calls(), scene_back());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // A normal restore leaves nothing behind for the next start.
        let mut d = driver(&fake, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        d.restore();
        fake.calls();
        recover(&panels, &dir);
        assert_eq!(fake.calls(), []);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_does_not_make_the_state_colour_the_original() {
        let dir = std::env::temp_dir().join(format!(
            "sessionglow-nanoleaf-failed-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockDevice::start();
        // Under a scene the reported hue means nothing, and a restore leaves it.
        let look = || {
            let info = mock.info();
            let (scene, state) = (&info["effects"]["select"], &info["state"]);
            (scene.clone(), state["brightness"].clone())
        };
        let before = look();
        let panels = vec![(ID.to_owned(), mock.client())];
        let options = Options::of(&HueConfig::default());
        let mut d = Driver::new(panels, options, States::default()).with_journal(dir.clone());
        d.apply(State::Working);
        let gone = crate::nanoleaf::Client::new("127.0.0.1:1", "x").unwrap();
        let client = std::mem::replace(&mut d.panels[0].1, gone);
        d.restore();
        d.panels[0].1 = client;
        assert_ne!(look(), before, "still blue");

        d.apply(State::Working);
        d.restore();
        assert_eq!(look(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_colour_shows_the_own_scene_after_a_steady_colour_too() {
        let fake = Fake::new(|_| {});
        let mut d = driver(&fake, |_, states| states.done.color = "keep".into());
        d.apply(State::Working);
        fake.calls();
        d.apply(State::Done);
        let calls = fake.calls();
        assert_eq!(calls[0], scene_back()[0]);
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn colours_convert_to_hue_and_saturation() {
        assert_eq!(rgb("#ff0000").map(hue_sat), Some((0, 100)));
        assert_eq!(rgb("#00ff00").map(hue_sat), Some((120, 100)));
        assert_eq!(rgb("#ffffff").map(hue_sat), Some((0, 0)));
        assert_eq!(rgb("#ff00ff").map(hue_sat), Some((300, 100)));
        assert_eq!(rgb("keep"), None);
    }

    /// Thread, HTTP and mock device together: an effect in, and on drop the
    /// device is exactly as it was, the scene included.
    #[test]
    fn sink_drives_the_mock_device_and_restores_it_exactly_on_drop() {
        let mock = MockDevice::start();
        let before = mock.info();
        let panels = vec![(ID.to_owned(), mock.client())];
        let options = Options::of(&HueConfig::default());
        let mut sink = NanoleafSink::spawn(Driver::new(panels, options, States::default()));
        sink.apply(State::Working);
        sink.apply(State::NeedsInput);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mock.info()["effects"]["select"] != "*Dynamic*" {
            assert!(Instant::now() < deadline, "no effect reached the device");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(mock.info()["state"]["brightness"]["value"], 60);
        drop(sink);
        assert_eq!(mock.info(), before);
        let kinds: Vec<_> = mock.calls().into_iter().map(|(kind, _)| kind).collect();
        assert_eq!(kinds[kinds.len() - 3..], ["effects", "state", "state"]);
    }
}
