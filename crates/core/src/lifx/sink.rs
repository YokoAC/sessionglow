//! The LIFX lamp sink: takes over the chosen bulbs, shows the state's look and
//! gives the bulbs back exactly as they were. Same rules as the Hue sink (SPEC
//! section 7), but effects run inside the bulb (`SetWaveform`): one burst of
//! packets per state change. Only a glow needs a timer here.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::lan::Lan;
use super::packet::{Hsbk, Message, PULSE, SINE, Serial, hex_to_hue_sat};
use crate::config::{Effect, Speed, StateSettings, States};
use crate::session::State;
use crate::sink::{Glow, Sink, journal_entry};

/// A bulb to drive.
#[derive(Debug, Clone)]
pub struct Target {
    pub serial: Serial,
    pub addr: SocketAddr,
    /// False: white-only, gets brightness and effects but keeps its white tone.
    pub color: bool,
    pub label: String,
}

/// How a bulb was before we touched it. Also the journal file's content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Before {
    addr: SocketAddr,
    power: u16,
    color: Hsbk,
}

const RESTORE_FADE_MS: u32 = 400;
/// Saturated colours ignore kelvin; this is the documentation's example value.
const KELVIN: u16 = 3500;
/// "Until told otherwise": at the slowest speed this is over a month.
const ENDLESS: f32 = 1_000_000.0;

/// The lamp logic, free of threads so tests can step it.
pub struct Driver {
    lan: Lan,
    bulbs: Vec<Target>,
    /// Brightness limit in percent.
    cap: u8,
    leave_off_lamps_off: bool,
    glow_on_change: bool,
    states: States,
    /// Bulbs we took over, with their restore snapshot.
    taken: Vec<(Target, Before)>,
    shown: Option<StateSettings>,
    glow: Glow,
    /// When a glow wants its next step. The bulbs run the effects themselves.
    next_at: Option<Instant>,
    /// The state last asked for, so new settings can be re-applied to it.
    current: Option<State>,
    /// Its escalation step (`escalate`).
    level: u8,
    /// Folder with one snapshot per bulb we drive, so a later start can give
    /// the bulbs back if this process dies.
    journal: Option<PathBuf>,
}

impl Driver {
    pub fn new(
        lan: Lan,
        bulbs: Vec<Target>,
        cap: u8,
        leave_off_lamps_off: bool,
        glow_on_change: bool,
        states: States,
    ) -> Self {
        Self {
            lan,
            bulbs,
            cap,
            leave_off_lamps_off,
            glow_on_change,
            states,
            taken: Vec::new(),
            shown: None,
            glow: Glow::default(),
            next_at: None,
            current: None,
            level: 0,
            journal: None,
        }
    }

    pub fn with_journal(mut self, dir: PathBuf) -> Self {
        self.journal = Some(dir);
        self
    }

    /// Give back bulbs that a killed or crashed run left in a state colour.
    /// Call once before the first `apply`. An entry stays on disk when its bulb
    /// does not answer, so the next start tries again.
    pub fn recover(&mut self) {
        let Some(entries) = self
            .journal
            .as_ref()
            .and_then(|d| std::fs::read_dir(d).ok())
        else {
            return;
        };
        for path in entries.flatten().map(|e| e.path()) {
            let before: Option<Before> = journal_entry(&path);
            let serial = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(super::parse_serial);
            match (before, serial) {
                (Some(before), Some(serial)) => {
                    if give_back(&mut self.lan, serial, &before) {
                        let _ = std::fs::remove_file(&path);
                    } else {
                        eprintln!("lifx: could not restore a bulb from the last run");
                    }
                }
                _ => drop(std::fs::remove_file(&path)),
            }
        }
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
        self.glow.stop();
        self.next_at = None;
        self.send(&settings);
        self.shown = Some(settings);
    }

    fn send(&mut self, settings: &StateSettings) {
        for (bulb, before) in &self.taken {
            for message in look(settings, self.cap, bulb.color, before) {
                if let Err(e) = self.lan.set(bulb.addr, bulb.serial, &message) {
                    eprintln!("lifx: {}: {e}", bulb.label);
                    break;
                }
            }
        }
    }

    pub fn next_at(&self) -> Option<Instant> {
        self.next_at
    }

    /// Glow up once in the look of `state`, then go on with the current one.
    pub fn glow(&mut self, state: State) {
        if self.glow_on_change && self.shown.is_some() && self.glow.start(&self.states, state) {
            self.glow_step();
        }
    }

    /// Advance a running glow by one step.
    pub fn glow_step(&mut self) {
        self.next_at = None;
        let Some(shown) = self.shown.clone() else {
            return;
        };
        if let Some(look) = self.glow.step(&shown, self.cap) {
            self.send(&look);
            self.next_at = Some(Instant::now() + Duration::from_millis(look.transition_ms.into()));
        } else if matches!(shown.effect, Effect::Pulse | Effect::Blink) {
            self.send(&shown); // a lasting effect goes on from its start
        }
    }

    pub fn restore(&mut self) {
        for (bulb, before) in std::mem::take(&mut self.taken) {
            // Keep the journal entry if the bulb could not be reached.
            if give_back(&mut self.lan, bulb.serial, &before) {
                if let Some(file) = self.journal_file(&bulb) {
                    let _ = std::fs::remove_file(file);
                }
            } else {
                eprintln!("lifx: {}: could not be restored", bulb.label);
            }
        }
        self.shown = None;
        self.glow.stop();
        self.next_at = None;
        self.current = None;
    }

    /// New state settings while running: the current state is redrawn with
    /// them. The restore snapshot is kept, so the bulbs do not flash back.
    pub fn reconfigure(&mut self, states: States) {
        self.states = states;
        if let Some(state) = self.current {
            self.shown = None;
            self.draw(state);
        }
    }

    /// Snapshot the chosen bulbs that we are allowed to drive.
    fn take_over(&mut self) {
        for bulb in self.bulbs.clone() {
            match self.lan.light(bulb.addr, bulb.serial) {
                Ok(light) if light.power != 0 || !self.leave_off_lamps_off => {
                    let file = self.journal_file(&bulb);
                    let left = file.as_deref().and_then(journal_entry::<Before>);
                    let (power, color) =
                        left.map_or((light.power, light.color), |was| (was.power, was.color));
                    let before = Before {
                        addr: bulb.addr,
                        power,
                        color,
                    };
                    if let Some(file) = file
                        && let Ok(body) = serde_json::to_vec(&before)
                        && let Err(e) = crate::config::write_private(&file, &body)
                    {
                        eprintln!("lifx: restore journal: {e}");
                    }
                    self.taken.push((bulb, before));
                }
                Ok(_) => {} // switched off, and off lamps stay off
                Err(e) => eprintln!("lifx: {}: {e}", bulb.label),
            }
        }
    }

    fn journal_file(&self, bulb: &Target) -> Option<PathBuf> {
        let name = format!("{}.json", super::serial_text(&bulb.serial));
        Some(self.journal.as_ref()?.join(name))
    }
}

/// Put a bulb back to its snapshot. True when the bulb confirmed everything.
fn give_back(lan: &mut Lan, serial: Serial, before: &Before) -> bool {
    let power = |duration_ms| Message::SetLightPower {
        level: before.power,
        duration_ms,
    };
    let color = |duration_ms| Message::SetColor {
        color: before.color,
        duration_ms,
    };
    // SetColor also ends a running waveform. A bulb that was off goes dark
    // first and gets its old colour unseen.
    let steps = if before.power == 0 {
        [power(0), color(0)]
    } else {
        [color(RESTORE_FADE_MS), power(0)]
    };
    steps
        .iter()
        .all(|message| lan.set(before.addr, serial, message).is_ok())
}

fn same_look(a: &StateSettings, b: &StateSettings) -> bool {
    (&a.color, a.brightness, a.effect, a.speed, a.transition_ms)
        == (&b.color, b.brightness, b.effect, b.speed, b.transition_ms)
}

/// The packets that show a state on one bulb: base colour, power if the bulb
/// was off, then the waveform for an effect.
fn look(s: &StateSettings, cap: u8, color_bulb: bool, before: &Before) -> Vec<Message> {
    let percent = u32::from(s.brightness.min(cap).max(1));
    let brightness = (percent * 65535 / 100) as u16;
    let base = match hex_to_hue_sat(&s.color).filter(|_| color_bulb) {
        Some((hue, saturation)) => Hsbk {
            hue,
            saturation,
            brightness,
            kelvin: KELVIN,
        },
        // White bulbs and `keep`: the bulb's own tone, at the state's brightness.
        None => Hsbk {
            brightness,
            ..before.color
        },
    };
    let dimmed = |brightness| Hsbk { brightness, ..base };
    let low = dimmed((f64::from(brightness) * 0.3) as u16);
    // A waveform runs between the colour the bulb has and the one in the
    // message, and with `transient` ends on the first: so the base colour is
    // set first, and the waveform names the other end.
    let wave = |color, period_ms, cycles, waveform| Message::SetWaveform {
        transient: true,
        color,
        period_ms,
        cycles,
        skew_ratio: 0, // PULSE: half the period on each colour
        waveform,
    };
    let effect = match s.effect {
        Effect::Steady => None,
        // Sine: a smooth swell down to 30 % and back, once per period.
        Effect::Pulse => {
            let period = match s.speed {
                Speed::Slow => 4000,
                Speed::Medium => 2500,
                Speed::Fast => 1500,
            };
            Some(wave(low, period, ENDLESS, SINE))
        }
        // Pulse waveform: hard steps between dark and the colour.
        Effect::Blink => {
            let period = match s.speed {
                Speed::Slow => 2000,
                Speed::Medium => 1200,
                Speed::Fast => 800,
            };
            Some(wave(dimmed(0), period, ENDLESS, PULSE))
        }
        // One dip of a quarter second, then the colour stays.
        Effect::FlashOnce => Some(wave(low, 500, 1.0, PULSE)),
    };
    // shortcut: an effect starts from the base colour at once, without the
    // state's fade; a fade would need a timer to start the waveform after it.
    let duration_ms = if effect.is_some() { 0 } else { s.transition_ms };
    let mut messages = vec![Message::SetColor {
        color: base,
        duration_ms,
    }];
    if before.power == 0 {
        messages.push(Message::SetLightPower {
            level: 65535,
            duration_ms,
        });
    }
    messages.extend(effect);
    messages
}

enum Command {
    Apply(State),
    Escalate(u8),
    Glow(State),
    Restore,
    Configure(Box<States>),
    Stop,
}

/// Lets the settings UI push new state settings to a running sink.
#[derive(Clone)]
pub struct LifxHandle(mpsc::Sender<Command>);

impl LifxHandle {
    pub fn configure(&self, states: States) {
        let _ = self.0.send(Command::Configure(Box::new(states)));
    }
}

/// Runs a `Driver` on its own thread, so waiting for a bulb never holds up
/// hook handling. Dropping the sink restores the bulbs and waits for that.
pub struct LifxSink {
    commands: Option<mpsc::Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

impl LifxSink {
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
                        driver.glow_step();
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
                        Command::Configure(states) => driver.reconfigure(*states),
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

    pub fn handle(&self) -> LifxHandle {
        LifxHandle(self.commands.clone().expect("sink is running"))
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Sink for LifxSink {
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

impl Drop for LifxSink {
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
    use super::*;
    use crate::lifx::mock::{MockBulb, WARM};

    fn target(mock: &MockBulb) -> Target {
        Target {
            serial: mock.bulb.lock().unwrap().serial,
            addr: mock.addr,
            color: true,
            label: "Desk".into(),
        }
    }

    fn driver(mocks: &[&MockBulb], edit: impl FnOnce(&mut States)) -> Driver {
        let mut states = States::default();
        edit(&mut states);
        let bulbs = mocks.iter().map(|m| target(m)).collect();
        Driver::new(Lan::new().unwrap(), bulbs, 60, true, true, states)
    }

    /// #2f7bff at the 60 % limit.
    const BLUE: Hsbk = Hsbk {
        hue: 39699,
        saturation: 53456,
        brightness: 39321,
        kelvin: 3500,
    };
    /// #ff3b30 at the 60 % limit, and its 30 % low point.
    const RED: Hsbk = Hsbk {
        hue: 580,
        saturation: 53199,
        brightness: 39321,
        kelvin: 3500,
    };
    const RED_LOW: Hsbk = Hsbk {
        brightness: 11796,
        ..RED
    };

    fn set_color(color: Hsbk, duration_ms: u32) -> Message {
        Message::SetColor { color, duration_ms }
    }

    fn set_power(level: u16, duration_ms: u32) -> Message {
        Message::SetLightPower { level, duration_ms }
    }

    fn restored() -> [Message; 2] {
        [set_color(WARM, 400), set_power(65535, 0)]
    }

    #[test]
    fn a_state_changes_the_bulb_and_restore_gives_it_back_exactly() {
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |_| {});
        d.apply(State::Working);
        assert_eq!(mock.seen(), [set_color(BLUE, 400)]);
        assert_eq!(mock.look(), (65535, BLUE));

        // Same look: nothing is sent, and the first snapshot is kept.
        d.apply(State::Thinking);
        assert_eq!(mock.seen(), []);
        d.apply(State::Done);
        assert_eq!(mock.seen().len(), 1);

        d.restore();
        assert_eq!(mock.seen(), restored());
        assert_eq!(mock.look(), (65535, WARM));
        d.restore();
        assert_eq!(mock.seen(), []);
    }

    #[test]
    fn effects_are_waveforms_the_bulb_runs_itself() {
        let mock = MockBulb::start(1);
        let wave = |color, period_ms, cycles, waveform| Message::SetWaveform {
            transient: true,
            color,
            period_ms,
            cycles,
            skew_ratio: 0,
            waveform,
        };
        let cases = [
            (Effect::Pulse, wave(RED_LOW, 4000, ENDLESS, SINE)),
            (
                Effect::Blink,
                wave(
                    Hsbk {
                        brightness: 0,
                        ..RED
                    },
                    2000,
                    ENDLESS,
                    PULSE,
                ),
            ),
            (Effect::FlashOnce, wave(RED_LOW, 500, 1.0, PULSE)),
        ];
        for (effect, expected) in cases {
            let mut d = driver(&[&mock], |states| states.needs_input.effect = effect);
            d.apply(State::NeedsInput);
            assert_eq!(mock.seen(), [set_color(RED, 0), expected], "{effect:?}");
            d.restore();
            // SetColor ends the waveform and brings the old colour back.
            assert_eq!(mock.seen(), restored());
        }
    }

    #[test]
    fn a_long_wait_speeds_the_effect_up_and_then_blinks() {
        let mock = MockBulb::start(1);
        let dimmer = |states: &mut States| states.needs_input.brightness = 40;
        let mut d = driver(&[&mock], dimmer);
        // Brightness, then period and shape of the waveform.
        let seen = || {
            let mut looks = Vec::new();
            for message in mock.seen() {
                match message {
                    Message::SetColor { color, .. } => looks.push((color.brightness, None)),
                    Message::SetWaveform {
                        period_ms,
                        waveform,
                        ..
                    } => looks.last_mut().unwrap().1 = Some((period_ms, waveform)),
                    _ => {}
                }
            }
            looks
        };
        let plain = (26214, Some((4000, SINE)));
        let blink = (39321, Some((800, PULSE)));
        d.apply(State::NeedsInput);
        assert_eq!(seen(), [plain]);
        // Step 1: full brightness, capped at the 60 % limit, one speed faster.
        d.escalate(1);
        assert_eq!(seen(), [(39321, Some((2500, SINE)))]);
        d.escalate(1);
        assert_eq!(seen(), [], "the same step again changes nothing");
        // Step 2: fast blink. New settings keep the step.
        d.escalate(2);
        d.reconfigure(d.states.clone());
        assert_eq!(seen(), [blink, blink]);
        // Answered and asked again before the bulb caught up: a new wait.
        d.apply(State::NeedsInput);
        assert_eq!(seen(), [plain]);
        d.escalate(2);
        d.escalate(0);
        assert_eq!(seen(), [blink, plain]);
        d.apply(State::Working);
        d.escalate(2); // late call for a state that is gone: ignored
        assert_eq!(seen(), [(39321, None)]);
        d.restore();
        assert_eq!(mock.look(), (65535, WARM));
        mock.seen();

        let mut sink = LifxSink::spawn(driver(&[&mock], dimmer));
        sink.apply(State::NeedsInput);
        sink.escalate(2);
        drop(sink);
        assert_eq!(seen()[1], blink, "the sink passes the step on");
    }

    #[test]
    fn a_glow_swells_in_the_new_colour_and_the_effect_goes_on() {
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |_| {});
        d.apply(State::NeedsInput); // pulses
        let pulse = mock.seen();
        d.glow(State::Working);
        while d.next_at().is_some() {
            d.glow_step();
        }
        let dim = Hsbk {
            brightness: 9830, // a quarter of the 60 % limit
            ..BLUE
        };
        let seen = mock.seen();
        assert_eq!(
            seen[..3],
            [
                set_color(dim, 500),
                set_color(BLUE, 1000),
                set_color(RED, 1800)
            ]
        );
        assert_eq!(seen[3..], pulse);

        d.glow(State::Done);
        d.restore();
        assert_eq!((d.next_at(), mock.look()), (None, (65535, WARM)));
    }

    #[test]
    fn a_lost_packet_is_sent_again() {
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |_| {});
        mock.edit(|bulb| bulb.lose = 1); // the snapshot question
        d.apply(State::Working);
        assert_eq!(mock.seen(), [set_color(BLUE, 400)]);

        mock.edit(|bulb| bulb.lose = 2); // the restore, twice
        d.restore();
        assert_eq!(mock.seen(), restored());
        assert_eq!(mock.look(), (65535, WARM));
    }

    #[test]
    fn a_silent_bulb_is_skipped_and_the_others_still_follow() {
        let (gone, mock) = (MockBulb::start(1), MockBulb::start(2));
        gone.edit(|bulb| bulb.lose = u32::MAX);
        let mut d = driver(&[&gone, &mock], |_| {});
        d.apply(State::Working);
        assert_eq!(mock.look(), (65535, BLUE));
        d.restore();
        assert_eq!(mock.look(), (65535, WARM));
    }

    #[test]
    fn off_bulbs_stay_off_unless_allowed_and_go_back_off() {
        let mock = MockBulb::start(1);
        mock.edit(|bulb| bulb.power = 0);
        let mut d = driver(&[&mock], |_| {});
        d.apply(State::Working);
        assert_eq!(mock.seen(), []);

        d.leave_off_lamps_off = false;
        d.apply(State::Done);
        d.apply(State::Working);
        assert_eq!(mock.seen().len(), 4);
        assert_eq!(mock.look(), (65535, BLUE));
        d.restore();
        assert_eq!(mock.seen(), [set_power(0, 0), set_color(WARM, 0)]);
        assert_eq!(mock.look(), (0, WARM));
    }

    #[test]
    fn white_bulbs_and_keep_change_brightness_only() {
        let mock = MockBulb::start(1);
        let dimmed = Hsbk {
            brightness: 26214, // 40 %
            ..WARM
        };
        let mut d = driver(&[&mock], |states| states.working.brightness = 40);
        d.bulbs[0].color = false;
        d.apply(State::Working);
        assert_eq!(mock.seen(), [set_color(dimmed, 400)]);
        d.restore();
        mock.seen();

        let mut d = driver(&[&mock], |states| {
            states.working.brightness = 40;
            states.working.color = "keep".into();
        });
        d.apply(State::Working);
        assert_eq!(mock.seen(), [set_color(dimmed, 400)]);
    }

    #[test]
    fn disabled_states_and_new_settings() {
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |states| states.done.enabled = false);
        d.apply(State::Working);
        mock.seen();
        let mut states = States::default();
        states.working.color = "#ff3b30".into();
        d.reconfigure(states);
        assert_eq!(mock.seen(), [set_color(RED, 400)]);
        d.apply(State::Done); // disabled before, enabled by the new settings
        assert_eq!(mock.seen().len(), 1);
        d.restore();
        mock.seen();

        let mut d = driver(&[&mock], |states| states.done.enabled = false);
        d.apply(State::Working);
        mock.seen();
        d.apply(State::Done);
        assert_eq!(
            mock.seen(),
            restored(),
            "a disabled state gives the bulb back"
        );
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-lifx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |_| {}).with_journal(dir.clone());
        d.apply(State::Working);
        mock.seen();
        std::mem::forget(d); // the process dies with the bulb still blue

        std::fs::write(dir.join("not a serial.json"), "x").unwrap();
        let mut d = driver(&[&mock], |_| {}).with_journal(dir.clone());
        d.recover();
        assert_eq!(mock.seen(), restored());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // A normal restore leaves nothing behind for the next start.
        d.apply(State::Working);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        d.restore();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_does_not_make_the_state_colour_the_original() {
        let dir =
            std::env::temp_dir().join(format!("sessionglow-lifx-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockBulb::start(1);
        let mut d = driver(&[&mock], |_| {}).with_journal(dir.clone());
        d.apply(State::Working);
        mock.edit(|bulb| bulb.lose = u32::MAX);
        d.restore();
        mock.edit(|bulb| bulb.lose = 0);
        assert_eq!(mock.look(), (65535, BLUE), "still blue");

        d.apply(State::Working);
        d.restore();
        assert_eq!(mock.look(), (65535, WARM));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Thread, socket and mock bulb together: state in, restore on drop.
    #[test]
    fn sink_drives_the_bulb_and_restores_on_drop() {
        let mock = MockBulb::start(1);
        let mut sink = LifxSink::spawn(driver(&[&mock], |_| {}));
        sink.apply(State::Thinking);
        sink.apply(State::Working);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mock.look().1 != BLUE {
            assert!(Instant::now() < deadline, "no command reached the bulb");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(sink);
        assert_eq!(mock.look(), (65535, WARM));
    }
}
