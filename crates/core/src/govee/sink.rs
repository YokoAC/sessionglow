//! The Govee lamp sink: takes over the selected devices, plays the state's
//! look and effect, and gives the lamps back as `devStatus` reported them.
//!
//! Its own small driver, not `hue::sink::Driver`: that one speaks in the
//! bridge's xy colours, mirek and fade times, and a round trip through them
//! would not restore a Govee lamp exactly.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Device, Lan, Rgb, Status};
use crate::config::{Effect, Speed, StateSettings, States};
use crate::session::State;
use crate::sink::{Glow, Sink, journal_entry};

type Commands = Vec<(&'static str, Value)>;

/// The lamp logic. No threads; the only waiting is for a lamp's answer.
pub struct Driver {
    lan: Arc<Lan>,
    devices: Vec<Device>,
    /// Brightness limit in percent, for all lamps of the app.
    cap: u8,
    leave_off: bool,
    glow_on_change: bool,
    states: States,
    /// Lamps we took over, as they were before: the restore snapshot.
    taken: Vec<(Ipv4Addr, Status)>,
    /// They have shown a colour of ours since.
    recoloured: bool,
    shown: Option<StateSettings>,
    glow: Glow,
    /// The state last asked for, so new settings can be re-applied to it.
    current: Option<State>,
    /// Its escalation step (`escalate`).
    level: u8,
    phase: u32,
    /// When the running effect wants its next step.
    next_at: Option<Instant>,
    /// Folder with one snapshot per lamp we drive, for `recover`.
    journal: Option<PathBuf>,
}

/// Give back lamps that a killed or crashed run left in a state colour. An
/// entry stays when its lamp does not answer, so the next start tries again.
pub fn recover(lan: &Lan, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let status: Option<Status> = journal_entry(&path);
        let ip = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<Ipv4Addr>().ok());
        match (status, ip) {
            (Some(status), Some(ip)) if !give_back(lan, ip, &status) => {}
            _ => drop(std::fs::remove_file(&path)),
        }
    }
}

/// Put a lamp back as the snapshot says. False when it did not answer.
fn give_back(lan: &Lan, ip: Ipv4Addr, was: &Status) -> bool {
    let look = [
        own_tone(was),
        (
            "brightness",
            json!({ "value": was.brightness.clamp(1, 100) }),
        ),
    ];
    if was.on == 0 {
        // Off last, so the lamp remembers its look for the next time it is
        // switched on. shortcut: only "off" is read back here; the look of a
        // switched-off lamp is sent once, unconfirmed.
        let commands: Commands = look.into_iter().chain([turn(false)]).collect();
        return lan.confirm(ip, &commands, |now| now.on == 0);
    }
    let commands: Commands = [turn(true)].into_iter().chain(look).collect();
    lan.confirm(ip, &commands, |now| {
        now.on != 0 && now.brightness == was.brightness && same_tone(now, was)
    })
}

/// Both values go back as they were read: with a kelvin value the device
/// returns to white mode, with 0 to the colour.
fn own_tone(was: &Status) -> (&'static str, Value) {
    let tone = json!({ "color": was.color, "colorTemInKelvin": was.kelvin });
    ("colorwc", tone)
}

fn same_tone(now: &Status, was: &Status) -> bool {
    if was.kelvin == 0 {
        now.kelvin == 0 && now.color == was.color
    } else {
        now.kelvin == was.kelvin
    }
}

fn turn(on: bool) -> (&'static str, Value) {
    ("turn", json!({ "value": u8::from(on) }))
}

fn brightness(value: u8) -> (&'static str, Value) {
    ("brightness", json!({ "value": value }))
}

fn hex_rgb(hex: &str) -> Option<Rgb> {
    let n = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    Some(Rgb {
        r: (n >> 16) as u8,
        g: (n >> 8) as u8,
        b: n as u8,
    })
}

impl Driver {
    pub fn new(
        lan: Arc<Lan>,
        devices: Vec<Device>,
        cap: u8,
        leave_off: bool,
        glow_on_change: bool,
        states: States,
    ) -> Self {
        Self {
            lan,
            devices,
            cap,
            leave_off,
            glow_on_change,
            states,
            taken: Vec::new(),
            recoloured: false,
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
        if self.glow_on_change && self.shown.is_some() && self.glow.start(&self.states, state) {
            self.glow_step();
        }
    }

    /// The LAN API cannot fade: dim, bright and back are three plain jumps.
    fn glow_step(&mut self) {
        let Some(shown) = &self.shown else { return };
        self.phase = 0;
        if let Some(look) = self.glow.step(shown, self.cap) {
            let color = hex_rgb(&look.color);
            let (commands, _) = frame(look.effect, look.speed, look.brightness, color, 0);
            for (ip, _) in &self.taken {
                for (cmd, data) in &commands {
                    self.lan.send(*ip, cmd, data.clone());
                }
            }
            self.next_at = Some(Instant::now() + Duration::from_millis(look.transition_ms.into()));
        } else {
            // The shown look again, this time confirmed: a lost packet must not leave the glow's colour.
            self.send_frame();
        }
    }

    /// Advance the running effect or glow by one step.
    pub fn phase(&mut self) {
        if self.glow.running() {
            self.glow_step();
        } else if self.shown.is_some() {
            self.phase += 1;
            self.send_frame();
        }
    }

    pub fn restore(&mut self) {
        for (ip, was) in std::mem::take(&mut self.taken) {
            // Keep the journal entry if the lamp could not be reached.
            if give_back(&self.lan, ip, &was)
                && let Some(file) = self.journal_file(ip)
            {
                let _ = std::fs::remove_file(file);
            }
        }
        self.shown = None;
        self.glow.stop();
        self.current = None;
        self.next_at = None;
    }

    /// New settings while running: the current state is redrawn with them and
    /// the snapshot is kept. The device selection needs a new sink.
    pub fn reconfigure(&mut self, cap: u8, states: States) {
        self.cap = cap;
        self.states = states;
        if let Some(state) = self.current {
            self.shown = None;
            self.draw(state);
        }
    }

    /// Snapshot the devices we are allowed to drive. One that does not answer
    /// is left alone: without a snapshot it could not be given back.
    fn take_over(&mut self) {
        self.recoloured = false;
        for device in &self.devices {
            match self.lan.status(device.ip) {
                Some(mut status) if status.on != 0 || !self.leave_off => {
                    if let Some(file) = self.journal_file(device.ip) {
                        if let Some(entry) = journal_entry(&file) {
                            status = entry;
                            self.recoloured = true;
                        }
                        let body = serde_json::to_vec(&status).unwrap_or_default();
                        if let Err(e) = crate::config::write_private(&file, &body) {
                            eprintln!("govee: restore journal: {e}");
                        }
                    }
                    self.taken.push((device.ip, status));
                }
                Some(_) => {}
                None => eprintln!("govee: {}: no answer, left alone", device.ip),
            }
        }
    }

    fn send_frame(&mut self) {
        let Some(settings) = &self.shown else { return };
        let bright = settings.brightness.min(self.cap).clamp(1, 100);
        let color = hex_rgb(&settings.color);
        let (commands, next) = frame(settings.effect, settings.speed, bright, color, self.phase);
        self.recoloured |= color.is_some();
        // "Keep" means the lamp's own tone, not the colour of the last state.
        let own = color.is_none() && self.recoloured;
        for (ip, was) in &self.taken {
            if self.phase == 0 {
                let mut commands = commands.clone();
                if own {
                    commands.push(own_tone(was));
                }
                // The look itself must arrive; a lost effect step is made up
                // for by the next one.
                self.lan.confirm(*ip, &commands, |now| {
                    let toned = color.is_none_or(|c| now.color == c);
                    now.on != 0
                        && now.brightness == bright
                        && toned
                        && (!own || same_tone(now, was))
                });
            } else {
                for (cmd, data) in &commands {
                    self.lan.send(*ip, cmd, data.clone());
                }
            }
        }
        self.next_at = next.map(|wait| Instant::now() + wait);
    }

    fn journal_file(&self, ip: Ipv4Addr) -> Option<PathBuf> {
        Some(self.journal.as_deref()?.join(format!("{ip}.json")))
    }
}

// The fade time is left out: the LAN API cannot fade.
fn same_look(a: &StateSettings, b: &StateSettings) -> bool {
    (&a.color, a.brightness, a.effect, a.speed) == (&b.color, b.brightness, b.effect, b.speed)
}

/// The commands for one step of an effect, and how long until the next step
/// (`None`: the effect has settled). The LAN API has no fades and no effects
/// of its own, so every step is a plain jump, one packet per lamp, and never
/// faster than 400 ms.
fn frame(
    effect: Effect,
    speed: Speed,
    bright: u8,
    color: Option<Rgb>,
    phase: u32,
) -> (Commands, Option<Duration>) {
    let low = (u16::from(bright) * 3 / 10).max(1) as u8;
    let even = phase.is_multiple_of(2);
    let step = |ms| Some(Duration::from_millis(ms));
    if phase == 0 {
        let mut look = vec![turn(true)];
        if let Some(color) = color {
            look.push(("colorwc", json!({ "color": color, "colorTemInKelvin": 0 })));
        }
        look.push(brightness(bright));
        let next = match (effect, speed) {
            (Effect::Steady, _) => None,
            (Effect::Pulse, Speed::Slow) => step(2000),
            (Effect::Pulse, Speed::Medium) => step(1250),
            (Effect::Pulse, Speed::Fast) => step(750),
            (Effect::Blink, Speed::Slow) => step(1000),
            (Effect::Blink, Speed::Medium) => step(600),
            (Effect::Blink, Speed::Fast) | (Effect::FlashOnce, _) => step(400),
        };
        return (look, next);
    }
    let (_, pace) = frame(effect, speed, bright, color, 0);
    match effect {
        Effect::Steady => (Vec::new(), None),
        Effect::Pulse => (vec![brightness(if even { bright } else { low })], pace),
        Effect::Blink => (vec![turn(even)], pace),
        // Bright, dip, bright, then stay.
        Effect::FlashOnce => (
            vec![brightness(if even { bright } else { low })],
            pace.filter(|_| phase < 2),
        ),
    }
}

enum Command {
    Apply(State),
    Escalate(u8),
    Glow(State),
    Restore,
    Configure(Box<(u8, States)>),
    Stop,
}

/// The running sinks, so new settings reach them (`configure`).
static RUNNING: Mutex<Vec<mpsc::Sender<Command>>> = Mutex::new(Vec::new());

/// Push new state settings to the running sink; the lamps are redrawn.
pub fn configure(config: &crate::Config) {
    for sink in &*RUNNING.lock().unwrap() {
        let _ = sink.send(Command::Configure(Box::new((
            config.hue.max_brightness,
            config.states.clone(),
        ))));
    }
}

/// Runs a `Driver` on its own thread, so waiting for lamps never holds up
/// hook handling. Dropping the sink restores the lamps and waits for that.
pub struct GoveeSink {
    commands: mpsc::Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl GoveeSink {
    pub fn spawn(mut driver: Driver) -> Self {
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
            commands,
            worker: Some(worker),
        }
    }
}

/// One sink per group of sessions for the devices that follow: none when nothing is selected, so the
/// UDP socket (and the firewall prompt) only exists for people with Govee
/// lamps. Blocking.
pub fn spawn_all(config: &crate::Config) -> Vec<(Option<String>, GoveeSink)> {
    let mut running = RUNNING.lock().unwrap();
    running.clear();
    let journal = crate::config::config_dir().join("restore-govee");
    let leftovers = std::fs::read_dir(&journal).is_ok_and(|mut dir| dir.next().is_some());
    let devices = config.govee.active();
    if devices.is_empty() && !leftovers {
        return Vec::new();
    }
    let lan = match super::shared() {
        Ok(lan) => lan,
        Err(e) => {
            eprintln!("govee: {e}");
            return Vec::new();
        }
    };
    recover(&lan, &journal);
    let ids: Vec<String> = devices.iter().map(|d| d.id.clone()).collect();
    let (cap, leave_off) = (config.hue.max_brightness, config.hue.leave_off_lamps_off);
    let glow = config.hue.glow_on_change;
    let mut sinks = Vec::new();
    for (scope, ids) in config.lamp_groups(&ids) {
        let own = devices.iter().filter(|d| ids.contains(&d.id));
        let own = own.cloned().collect();
        let driver = Driver::new(
            lan.clone(),
            own,
            cap,
            leave_off,
            glow,
            config.states.clone(),
        )
        .with_journal(journal.clone());
        let sink = GoveeSink::spawn(driver);
        running.push(sink.commands.clone());
        sinks.push((scope, sink));
    }
    sinks
}

impl Sink for GoveeSink {
    fn apply(&mut self, state: State) {
        let _ = self.commands.send(Command::Apply(state));
    }

    fn restore(&mut self) {
        let _ = self.commands.send(Command::Restore);
    }

    fn escalate(&mut self, level: u8) {
        let _ = self.commands.send(Command::Escalate(level));
    }

    fn glow(&mut self, state: State) {
        let _ = self.commands.send(Command::Glow(state));
    }
}

impl Drop for GoveeSink {
    fn drop(&mut self) {
        // Explicit stop: `RUNNING` may still hold the channel open.
        let _ = self.commands.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HueConfig;
    use crate::govee::mock::MockDevice;

    const IP: Ipv4Addr = Ipv4Addr::LOCALHOST;

    fn driver(mock: &MockDevice, edit: impl FnOnce(&mut HueConfig, &mut States)) -> Driver {
        let devices = vec![Device {
            id: "mock".into(),
            ip: IP,
            sku: "Hxxxx".into(),
        }];
        let mut hue = HueConfig::default();
        let mut states = States::default();
        edit(&mut hue, &mut states);
        let (cap, leave_off) = (hue.max_brightness, hue.leave_off_lamps_off);
        let lan = Arc::new(mock.lan());
        Driver::new(lan, devices, cap, leave_off, hue.glow_on_change, states)
    }

    /// The log once the device has handled everything sent so far: it works
    /// through its packets in order, so its answer to a question comes last.
    fn log(d: &Driver, mock: &MockDevice) -> Vec<(String, Value)> {
        d.lan.status(IP);
        mock.log()
    }

    fn sent(commands: &[(&str, Value)]) -> Vec<(String, Value)> {
        commands
            .iter()
            .map(|(cmd, data)| ((*cmd).to_owned(), data.clone()))
            .collect()
    }

    fn blue() -> Value {
        json!({ "color": { "r": 0x2f, "g": 0x7b, "b": 0xff }, "colorTemInKelvin": 0 })
    }

    #[test]
    fn a_state_change_sets_power_colour_and_capped_brightness() {
        let mock = MockDevice::start();
        let mut d = driver(&mock, |_, _| {});
        d.apply(State::Working);
        // Brightness is capped at 60 %.
        assert_eq!(
            mock.log(),
            sent(&[
                ("turn", json!({ "value": 1 })),
                ("colorwc", blue()),
                ("brightness", json!({ "value": 60 }))
            ])
        );
        assert_eq!(d.next_at(), None);
        assert_eq!(
            mock.status().color,
            Rgb {
                r: 0x2f,
                g: 0x7b,
                b: 0xff
            }
        );
    }

    #[test]
    fn the_snapshot_is_restored_exactly_in_white_mode() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {});
        d.apply(State::Working);
        assert_ne!(mock.status(), before);
        mock.log();

        d.restore();
        assert_eq!(mock.status(), before);
        assert_eq!(
            mock.log(),
            sent(&[
                ("turn", json!({ "value": 1 })),
                (
                    "colorwc",
                    json!({ "color": { "r": 255, "g": 0, "b": 0 }, "colorTemInKelvin": 7200 })
                ),
                ("brightness", json!({ "value": 100 })),
            ])
        );
        d.restore();
        assert_eq!(mock.log(), []);
    }

    #[test]
    fn a_colour_snapshot_survives_state_changes() {
        let mock = MockDevice::start();
        mock.set(|s| (s.kelvin, s.brightness, s.color) = (0, 35, Rgb { r: 1, g: 2, b: 3 }));
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {});
        d.apply(State::Thinking);
        mock.log();
        // Same look as thinking: nothing is sent.
        d.apply(State::Working);
        assert_eq!(log(&d, &mock), []);
        d.apply(State::Done);
        d.restore();
        assert_eq!(mock.status(), before);
    }

    #[test]
    fn a_switched_off_lamp_is_left_alone_or_goes_back_off() {
        let mock = MockDevice::start();
        mock.set(|s| s.on = 0);
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {});
        d.apply(State::Working);
        assert_eq!(log(&d, &mock), []);

        let mut d = driver(&mock, |hue, _| hue.leave_off_lamps_off = false);
        d.apply(State::Working);
        assert_eq!(mock.status().on, 1);
        d.restore();
        assert_eq!(mock.status(), before);
        // Off is the last command, after the look went back.
        assert_eq!(
            mock.log().last().unwrap(),
            &("turn".to_owned(), json!({ "value": 0 }))
        );
    }

    #[test]
    fn a_silent_device_is_never_touched() {
        let mock = MockDevice::start();
        mock.silence();
        let mut d = driver(&mock, |_, _| {});
        d.apply(State::NeedsInput);
        assert!(d.taken.is_empty());
        d.phase();
        d.restore();
        assert_eq!(mock.log(), []);
    }

    #[test]
    fn a_lost_packet_does_not_spoil_the_look_or_the_restore() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {});
        mock.lose(2);
        d.apply(State::Working);
        assert_eq!((mock.status().brightness, mock.status().kelvin), (60, 0));
        mock.lose(1);
        d.restore();
        assert_eq!(mock.status(), before);
    }

    fn steps(effect: Effect, count: usize) -> (Vec<(String, Value)>, bool) {
        let mock = MockDevice::start();
        let mut d = driver(&mock, |_, states| states.needs_input.effect = effect);
        d.apply(State::NeedsInput);
        mock.log();
        for _ in 0..count {
            d.phase();
        }
        (log(&d, &mock), d.next_at().is_some())
    }

    #[test]
    fn effects_are_timed_single_commands() {
        let level = |value: u8| ("brightness", json!({ "value": value }));
        let power = |value: u8| ("turn", json!({ "value": value }));

        let (pulse, more) = steps(Effect::Pulse, 3);
        assert_eq!(pulse, sent(&[level(18), level(60), level(18)]));
        assert!(more);

        let (blink, more) = steps(Effect::Blink, 2);
        assert_eq!(blink, sent(&[power(0), power(1)]));
        assert!(more);

        let (flash, more) = steps(Effect::FlashOnce, 2);
        assert_eq!(flash, sent(&[level(18), level(60)]));
        assert!(!more, "flash_once settles");

        let (steady, more) = steps(Effect::Steady, 0);
        assert_eq!(steady, []);
        assert!(!more);
    }

    #[test]
    fn a_long_wait_speeds_the_effect_up_and_then_blinks() {
        let mock = MockDevice::start();
        let before = mock.status();
        let dimmer = |_: &mut HueConfig, states: &mut States| states.needs_input.brightness = 40;
        let mut d = driver(&mock, dimmer);
        // Brightness, and whether the next step comes after about `ms`.
        let shows = |d: &Driver, ms: u64| {
            let wait = d.next_at().map(|at| at - Instant::now());
            let about = |w: Duration| w.as_millis() <= ms.into() && w.as_millis() + 200 > ms.into();
            (mock.status().brightness, wait.is_some_and(about))
        };
        let off = sent(&[("turn", json!({ "value": 0 }))]);
        d.apply(State::NeedsInput);
        assert_eq!(shows(&d, 2000), (40, true), "slow pulse");
        // Step 1: full brightness, capped at the 60 % limit, one speed faster.
        d.escalate(1);
        assert_eq!(shows(&d, 1250), (60, true), "medium pulse");
        log(&d, &mock);
        d.escalate(1);
        assert_eq!(log(&d, &mock), [], "the same step again changes nothing");
        // Step 2: fast blink. New settings keep the step.
        for new_settings in [false, true] {
            if new_settings {
                d.reconfigure(d.cap, d.states.clone());
            } else {
                d.escalate(2);
            }
            assert_eq!(shows(&d, 400), (60, true), "fast blink");
            log(&d, &mock);
            d.phase();
            assert_eq!(log(&d, &mock), off);
        }
        // Answered and asked again before the lamp caught up: a new wait.
        d.apply(State::NeedsInput);
        assert_eq!((shows(&d, 2000), mock.status().on), ((40, true), 1));
        d.escalate(2);
        d.escalate(0);
        assert_eq!(shows(&d, 2000), (40, true));
        d.apply(State::Working);
        d.escalate(2); // late call for a state that is gone: ignored
        assert_eq!(d.next_at(), None);
        d.restore();
        assert_eq!(mock.status(), before);
        mock.log();

        let mut sink = GoveeSink::spawn(driver(&mock, dimmer));
        sink.apply(State::NeedsInput);
        sink.escalate(2);
        drop(sink);
        let full = ("brightness".to_owned(), json!({ "value": 60 }));
        assert!(mock.log().contains(&full), "the sink passes the step on");
    }

    #[test]
    fn a_glow_jumps_in_the_new_colour_and_the_look_comes_back() {
        let mock = MockDevice::start();
        let mut d = driver(&mock, |hue, _| hue.glow_on_change = true);
        d.apply(State::Working);
        mock.log();
        d.glow(State::Done);
        for _ in 0..2 {
            d.phase();
        }
        let green = json!({ "color": { "r": 0x30, "g": 0xd1, "b": 0x58 }, "colorTemInKelvin": 0 });
        let look = |color: Value, level: u8| {
            sent(&[
                ("turn", json!({ "value": 1 })),
                ("colorwc", color),
                ("brightness", json!({ "value": level })),
            ])
        };
        let steps = [look(green.clone(), 15), look(green, 60), look(blue(), 60)];
        assert_eq!(log(&d, &mock), steps.concat());
        d.phase();
        assert_eq!(log(&d, &mock), look(blue(), 60), "once more, confirmed");
        assert_eq!(d.next_at(), None);
    }

    #[test]
    fn effect_steps_are_never_faster_than_the_devices_take() {
        for effect in [Effect::Pulse, Effect::Blink, Effect::FlashOnce] {
            for speed in [Speed::Slow, Speed::Medium, Speed::Fast] {
                let (commands, next) = frame(effect, speed, 60, None, 1);
                assert_eq!(commands.len(), 1);
                assert!(next.unwrap() >= Duration::from_millis(400));
            }
        }
    }

    #[test]
    fn keep_colour_and_new_settings() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, states| states.working.color = "keep".into());
        d.apply(State::Working);
        assert_eq!(mock.status().kelvin, 7200, "the white tone is left alone");
        mock.log();

        let mut states = States::default();
        states.working.color = "#ff0000".into();
        d.reconfigure(30, states);
        assert_eq!((mock.status().brightness, mock.status().kelvin), (30, 0));
        d.restore();
        assert_eq!(mock.status(), before);
    }

    #[test]
    fn a_disabled_state_gives_the_lamp_back() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, states| states.done.enabled = false);
        d.apply(State::Working);
        d.apply(State::Done);
        assert_eq!(mock.status(), before);
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir =
            std::env::temp_dir().join(format!("sessionglow-govee-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        let lan = d.lan.clone();
        std::mem::forget(d); // the process dies with the lamp still blue

        std::fs::write(dir.join("not an address.json"), "x").unwrap();
        recover(&lan, &dir);
        assert_eq!(mock.status(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // A normal restore leaves nothing behind; an unreachable lamp keeps its entry.
        let mut d = driver(&mock, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        d.restore();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        d.apply(State::Working);
        mock.silence();
        d.restore();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_does_not_make_the_state_colour_the_original() {
        let dir =
            std::env::temp_dir().join(format!("sessionglow-govee-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mock, gone) = (MockDevice::start(), MockDevice::start());
        gone.silence();
        let before = mock.status();
        let mut d = driver(&mock, |_, _| {}).with_journal(dir.clone());
        d.apply(State::NeedsInput);
        let lan = std::mem::replace(&mut d.lan, Arc::new(gone.lan()));
        d.restore();
        d.lan = lan;
        assert_ne!(mock.status(), before, "still red");

        d.apply(State::NeedsInput);
        d.restore();
        assert_eq!(mock.status(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_colour_shows_the_lamps_own_tone_not_the_last_states() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut d = driver(&mock, |_, states| states.done.color = "keep".into());
        d.apply(State::NeedsInput);
        assert_ne!(mock.status().kelvin, before.kelvin);
        d.apply(State::Done);
        assert_eq!(mock.status().kelvin, before.kelvin);
    }

    /// Thread, UDP and mock device together: state in, restore on drop.
    #[test]
    fn sink_drives_the_mock_device_and_restores_on_drop() {
        let mock = MockDevice::start();
        let before = mock.status();
        let mut sink = GoveeSink::spawn(driver(&mock, |_, _| {}));
        sink.apply(State::Thinking);
        sink.apply(State::Working);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mock.status().kelvin != 0 {
            assert!(Instant::now() < deadline, "no command reached the device");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(sink);
        assert_eq!(mock.status(), before);
    }
}
