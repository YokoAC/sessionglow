//! The WLED lamp sink: takes a device over, shows the state's look with WLED's
//! own effects, and gives the device back exactly as it was.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Client;
use crate::config::{Effect, Speed, StateSettings, States};
use crate::session::State;
use crate::sink::{Glow, Sink, journal_entry};

// Effect ids from kno.wled.ge/features/effects.
const FX_SOLID: u8 = 0;
/// "Blinks between primary and secondary color"; speed, duty cycle.
const FX_BLINK: u8 = 1;
/// "Fades between primary and secondary color"; speed.
const FX_BREATHE: u8 = 2;

/// What we need to know about a device we drive.
struct Taken {
    /// The state object to send to get the device back as it was.
    restore: Value,
    segments: Vec<u64>,
    color: bool,
    /// It has shown a colour of ours since.
    recoloured: bool,
}

/// The lamp logic for one device, free of threads so tests can step it.
pub struct Driver {
    client: Client,
    host: String,
    /// Global brightness cap in percent.
    cap: u8,
    leave_off: bool,
    glow_on_change: bool,
    states: States,
    taken: Option<Taken>,
    shown: Option<StateSettings>,
    glow: Glow,
    /// The state last asked for, so new settings can be re-applied to it.
    current: Option<State>,
    /// Its escalation step (`escalate`).
    level: u8,
    phase: u32,
    /// When flash once or a glow wants its next step. WLED runs the other effects itself.
    next_at: Option<Instant>,
    /// Folder with one restore command per device we currently drive, so a
    /// later start can give it back if this process dies (see `recover`).
    journal: Option<PathBuf>,
}

impl Driver {
    /// The brightness cap, the switched-off rule and the glow are the ones in `[hue]`:
    /// they hold for every lamp system.
    pub fn new(client: Client, host: &str, config: &crate::Config) -> Self {
        Self {
            client,
            host: host.to_owned(),
            cap: config.hue.max_brightness,
            leave_off: config.hue.leave_off_lamps_off,
            glow_on_change: config.hue.glow_on_change,
            states: config.states.clone(),
            taken: None,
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
        if self.taken.is_none() {
            self.take_over();
        }
        if self.taken.is_some() {
            self.shown = Some(settings);
            self.phase = 0;
            self.glow.stop();
            self.send_frame();
        }
    }

    /// Glow up once in the look of `state`, then go on with the current one.
    pub fn glow(&mut self, state: State) {
        if self.glow_on_change && self.shown.is_some() && self.glow.start(&self.states, state) {
            self.glow_step();
        }
    }

    fn glow_step(&mut self) {
        let (Some(shown), Some(taken)) = (&self.shown, &self.taken) else {
            return;
        };
        self.phase = 0;
        if let Some(look) = self.glow.step(shown, self.cap) {
            self.send(&frame(&look, 100, 0, taken).0);
            self.next_at = Some(Instant::now() + Duration::from_millis(look.transition_ms.into()));
        } else if matches!(shown.effect, Effect::Pulse | Effect::Blink) {
            self.send_frame(); // a lasting effect goes on from its start
        } else {
            self.next_at = None;
        }
    }

    /// Advance flash once or a glow by one step.
    pub fn phase(&mut self) {
        if self.glow.running() {
            self.glow_step();
        } else if self.shown.is_some() {
            self.phase += 1;
            self.send_frame();
        }
    }

    pub fn restore(&mut self) {
        if let Some(taken) = self.taken.take() {
            // Keep the journal entry if the device could not be reached.
            if self.send(&taken.restore)
                && let Some(file) = self.journal_file()
            {
                let _ = std::fs::remove_file(file);
            }
        }
        self.shown = None;
        self.glow.stop();
        self.current = None;
        self.next_at = None;
    }

    /// New settings while running: the current state is redrawn with them.
    /// The restore snapshot is kept, so the strip does not flash back in between.
    pub fn reconfigure(&mut self, cap: u8, states: States) {
        self.cap = cap;
        self.states = states;
        if let Some(state) = self.current {
            self.shown = None;
            self.draw(state);
        }
    }

    /// Snapshot the device, if we are allowed to drive it.
    fn take_over(&mut self) {
        let read = self
            .client
            .state()
            .and_then(|state| Ok((state, self.client.info()?)));
        let (state, info) = match read {
            Ok(read) => read,
            Err(e) => return eprintln!("wled: {}: {e}", self.host),
        };
        // A switched-off strip stays off by default.
        if state["on"] != true && self.leave_off {
            return;
        }
        let segments = state["seg"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|segment| segment["id"].as_u64())
            .collect();
        let mut restore = restore_body(state);
        let mut recoloured = false;
        if let Some(file) = self.journal_file() {
            if let Some(mut entry) = journal_entry::<Value>(&file)
                && entry["state"].is_object()
            {
                restore = entry["state"].take();
                recoloured = true;
            }
            let entry = json!({ "host": self.host, "state": restore }).to_string();
            if let Err(e) = crate::config::write_private(&file, entry.as_bytes()) {
                eprintln!("wled: restore journal: {e}");
            }
        }
        self.taken = Some(Taken {
            restore,
            segments,
            color: info.color(),
            recoloured,
        });
    }

    fn send_frame(&mut self) {
        let (Some(settings), Some(taken)) = (&self.shown, &self.taken) else {
            return;
        };
        let (body, next) = frame(settings, self.cap, self.phase, taken);
        let ours = rgb(&settings.color).is_some();
        self.send(&body);
        self.next_at = next.map(|wait| Instant::now() + wait);
        if let Some(taken) = &mut self.taken {
            taken.recoloured |= ours;
        }
    }

    fn send(&self, body: &Value) -> bool {
        let sent = self.client.set_state(body);
        if let Err(e) = &sent {
            eprintln!("wled: {}: {e}", self.host);
        }
        sent.is_ok()
    }

    fn journal_file(&self) -> Option<PathBuf> {
        // The address becomes a file name.
        let name: String = self
            .host
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Some(self.journal.as_deref()?.join(format!("{name}.json")))
    }
}

fn same_look(a: &StateSettings, b: &StateSettings) -> bool {
    (&a.color, a.brightness, a.effect, a.speed, a.transition_ms)
        == (&b.color, b.brightness, b.effect, b.speed, b.transition_ms)
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.strip_prefix('#').filter(|h| h.len() == 6)?;
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// The state object for one step of a state's look, and how long until the
/// next step (`None`: the device carries on by itself).
fn frame(s: &StateSettings, cap: u8, phase: u32, taken: &Taken) -> (Value, Option<Duration>) {
    let percent = u32::from(s.brightness.min(cap).max(1));
    // WLED brightness is 1 to 255.
    let bri = |percent: u32| (percent * 255 / 100).max(1);
    // Do not make synced devices follow: only the devices the user added show states.
    let quiet = json!({ "nn": true });

    // Flash once has no WLED effect: bright, dip, bright, then stay.
    if s.effect == Effect::FlashOnce && phase > 0 {
        let level = if phase.is_multiple_of(2) {
            percent
        } else {
            (percent * 3 / 10).max(1)
        };
        let body = json!({ "bri": bri(level), "tt": 0, "udpn": quiet });
        return (body, (phase < 2).then_some(Duration::from_millis(250)));
    }

    // Speeds give about the periods the Hue lamps use. WLED: Breathe lasts
    // 65536 / ((sx >> 3) + 10) ms, Blink (255 - sx) * 20 ms; ix 128 is half on.
    let (fx, sx) = match (s.effect, s.speed) {
        (Effect::Steady | Effect::FlashOnce, _) => (FX_SOLID, 128),
        (Effect::Pulse, Speed::Slow) => (FX_BREATHE, 48),
        (Effect::Pulse, Speed::Medium) => (FX_BREATHE, 128),
        (Effect::Pulse, Speed::Fast) => (FX_BREATHE, 255),
        (Effect::Blink, Speed::Slow) => (FX_BLINK, 155),
        (Effect::Blink, Speed::Medium) => (FX_BLINK, 195),
        (Effect::Blink, Speed::Fast) => (FX_BLINK, 215),
    };
    let mut look = json!({ "fx": fx, "sx": sx, "ix": 128 });
    // White strips show brightness and the effect only; "keep" leaves the colour alone.
    if taken.color
        && let Some([r, g, b]) = rgb(&s.color)
    {
        // Palette 0 is "Default": these effects then use the primary colour.
        // The secondary colour is what Blink and Breathe fade to.
        look["pal"] = json!(0);
        look["col"] = json!([[r, g, b, 0], [0, 0, 0, 0]]);
    }
    let segments: Vec<Value> = taken
        .segments
        .iter()
        .map(|id| {
            let mut segment = look.clone();
            segment["id"] = json!(id);
            // "Keep" means the strip's own colours, not those of the last state.
            let own = taken.restore["seg"].as_array().into_iter().flatten();
            if s.color == "keep"
                && taken.recoloured
                && let Some(own) = own.into_iter().find(|own| own["id"] == *id)
            {
                segment["pal"] = own["pal"].clone();
                segment["col"] = own["col"].clone();
            }
            segment
        })
        .collect();
    let fade = if s.effect == Effect::FlashOnce {
        0
    } else {
        s.transition_ms / 100 // "tt" counts in units of 100 ms
    };
    let body =
        json!({ "on": true, "bri": bri(percent), "tt": fade, "udpn": quiet, "seg": segments });
    let next = (s.effect == Effect::FlashOnce).then_some(Duration::from_millis(250));
    (body, next)
}

/// The snapshot, made ready to send back: the whole state object.
fn restore_body(mut state: Value) -> Value {
    // `pl` is read-only; a playlist comes back by loading it as a preset.
    if state["pl"].as_i64().is_some_and(|playlist| playlist > 0) {
        state["ps"] = state["pl"].clone();
    }
    state["tt"] = json!(4);
    state["udpn"]["nn"] = json!(true);
    state
}

/// Give back devices that a killed or crashed run left in a state colour.
/// Call once before any driver takes a device over. An entry stays on disk
/// when the device cannot be reached, so the next start tries again.
pub fn recover(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let entry: Value = journal_entry(&path).unwrap_or_default();
        match (entry["host"].as_str(), &entry["state"]) {
            (Some(host), state) if state.is_object() => {
                match Client::new(host).and_then(|client| client.set_state(state)) {
                    Ok(()) => drop(std::fs::remove_file(&path)),
                    Err(e) => eprintln!("wled: could not restore {host} from the last run: {e}"),
                }
            }
            _ => drop(std::fs::remove_file(&path)),
        }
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

/// Runs a `Driver` on its own thread, so a slow or missing device never holds
/// up hook handling. Dropping the sink restores the device and waits for that.
pub struct WledSink {
    commands: mpsc::Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl WledSink {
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

impl Sink for WledSink {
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

impl Drop for WledSink {
    fn drop(&mut self) {
        // Explicit stop: `RUNNING` may still hold the channel open.
        let _ = self.commands.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The sinks of the last `spawn_all`, so `configure` can reach them without
/// the app keeping a handle per lamp system.
static RUNNING: Mutex<Vec<mpsc::Sender<Command>>> = Mutex::new(Vec::new());

/// Push new state settings and the brightness cap to the running sinks.
pub fn configure(config: &crate::Config) {
    for sink in &*RUNNING.lock().unwrap() {
        let new = (config.hue.max_brightness, config.states.clone());
        let _ = sink.send(Command::Configure(Box::new(new)));
    }
}

/// One sink per device in `[wled]` that is not paused, with the project folder it
/// follows (`None` = every session). Drop the old sinks first. Blocking.
pub fn spawn_all(config: &crate::Config) -> Vec<(Option<String>, WledSink)> {
    let journal = crate::config::config_dir().join("restore-wled");
    recover(&journal);
    let sinks: Vec<_> = config
        .lamp_groups(&config.wled.active())
        .into_iter()
        .flat_map(|(scope, hosts)| hosts.into_iter().map(move |host| (scope.clone(), host)))
        .filter_map(|(scope, host)| match Client::new(&host) {
            Ok(client) => {
                let driver = Driver::new(client, &host, config).with_journal(journal.clone());
                Some((scope, WledSink::spawn(driver)))
            }
            Err(e) => {
                eprintln!("wled: {host}: {e}");
                None
            }
        })
        .collect();
    *RUNNING.lock().unwrap() = sinks
        .iter()
        .map(|(_, sink)| sink.commands.clone())
        .collect();
    sinks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use crate::wled::mock::{MockWled, closed_port};

    fn driver(mock: &MockWled, edit: impl FnOnce(&mut Config)) -> Driver {
        let mut config = Config::default();
        edit(&mut config);
        Driver::new(mock.client(), &mock.host(), &config)
    }

    fn look(fx: u8, sx: u8, color: [u8; 3]) -> Value {
        let [r, g, b] = color;
        let segment = |id: u8| {
            json!({ "id": id, "fx": fx, "sx": sx, "ix": 128, "pal": 0,
                    "col": [[r, g, b, 0], [0, 0, 0, 0]] })
        };
        json!([segment(0), segment(1)])
    }

    const BLUE: [u8; 3] = [0x2f, 0x7b, 0xff];
    const RED: [u8; 3] = [0xff, 0x3b, 0x30];

    #[test]
    fn a_state_sets_colour_brightness_and_fade_on_every_segment() {
        let mock = MockWled::start();
        let mut d = driver(&mock, |_| {});
        d.apply(State::Working);
        // Brightness is capped at 60 %: 153 of 255. 400 ms are 4 units.
        assert_eq!(
            mock.posts(),
            [
                json!({ "on": true, "bri": 153, "tt": 4, "udpn": { "nn": true },
                     "seg": look(FX_SOLID, 128, BLUE) })
            ]
        );
        assert_eq!(d.next_at(), None);
        let state = mock.state();
        assert_eq!(state["bri"], 153);
        assert_eq!(state["seg"][1]["col"][0], json!([0x2f, 0x7b, 0xff, 0]));
        assert_eq!(state["seg"][0]["stop"], 40, "segment layout is left alone");
    }

    #[test]
    fn pulse_and_blink_use_the_effects_of_the_device() {
        let mock = MockWled::start();
        let mut d = driver(&mock, |_| {});
        d.apply(State::NeedsInput);
        assert_eq!(mock.posts()[0]["seg"], look(FX_BREATHE, 48, RED));
        assert_eq!(d.next_at(), None, "the strip animates by itself");

        let mut d = driver(&mock, |config| {
            config.states.needs_input.effect = Effect::Blink;
            config.states.needs_input.speed = Speed::Fast;
        });
        d.apply(State::NeedsInput);
        assert_eq!(mock.posts()[0]["seg"], look(FX_BLINK, 215, RED));
        assert_eq!(d.next_at(), None);
    }

    #[test]
    fn flash_once_dips_and_settles() {
        let mock = MockWled::start();
        let mut d = driver(&mock, |config| {
            config.states.done.effect = Effect::FlashOnce;
        });
        d.apply(State::Done);
        assert!(d.next_at().is_some());
        d.phase();
        assert!(d.next_at().is_some());
        d.phase();
        assert_eq!(d.next_at(), None, "flash once settles");
        let posts = mock.posts();
        assert_eq!(posts[0]["seg"][0]["fx"], FX_SOLID);
        let levels: Vec<_> = posts.iter().map(|p| (&p["bri"], &p["tt"])).collect();
        assert_eq!(
            levels,
            [
                (&json!(153), &json!(0)),
                (&json!(45), &json!(0)),
                (&json!(153), &json!(0))
            ]
        );
    }

    #[test]
    fn a_long_wait_speeds_the_effect_up_and_then_blinks() {
        let mock = MockWled::start();
        let before = mock.state();
        let dimmer = |config: &mut Config| config.states.needs_input.brightness = 40;
        let mut d = driver(&mock, dimmer);
        let seen = || -> Vec<_> {
            let look = |p: Value| {
                (
                    p["bri"].clone(),
                    p["seg"][0]["fx"].clone(),
                    p["seg"][0]["sx"].clone(),
                )
            };
            mock.posts().into_iter().map(look).collect()
        };
        let plain = (json!(102), json!(FX_BREATHE), json!(48));
        let blink = (json!(153), json!(FX_BLINK), json!(215));
        d.apply(State::NeedsInput);
        assert_eq!(seen(), std::slice::from_ref(&plain));
        // Step 1: full brightness, capped at the 60 % limit, one speed faster.
        d.escalate(1);
        assert_eq!(seen(), [(json!(153), json!(FX_BREATHE), json!(128))]);
        d.escalate(1);
        assert_eq!(seen(), [], "the same step again changes nothing");
        // Step 2: fast blink. New settings keep the step.
        d.escalate(2);
        d.reconfigure(d.cap, d.states.clone());
        assert_eq!(seen(), [blink.clone(), blink.clone()]);
        // Answered and asked again before the strip caught up: a new wait.
        d.apply(State::NeedsInput);
        assert_eq!(seen(), std::slice::from_ref(&plain));
        d.escalate(2);
        d.escalate(0);
        assert_eq!(seen(), [blink.clone(), plain]);
        d.apply(State::Working);
        d.escalate(2); // late call for a state that is gone: ignored
        assert_eq!(seen(), [(json!(153), json!(FX_SOLID), json!(128))]);
        d.restore();
        assert_eq!(mock.state(), before);
        mock.posts();

        let mut sink = WledSink::spawn(driver(&mock, dimmer));
        sink.apply(State::NeedsInput);
        sink.escalate(2);
        drop(sink);
        assert_eq!(seen()[1], blink, "the sink passes the step on");
    }

    #[test]
    fn a_glow_swells_in_the_new_colour_and_the_effect_goes_on() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |config| config.hue.glow_on_change = true);
        d.glow(State::Done);
        assert_eq!(mock.posts(), [] as [Value; 0], "nothing taken over");
        d.apply(State::Compacting); // pulses
        let pulse = mock.posts().remove(0);
        d.glow(State::Done);
        for _ in 0..3 {
            d.phase();
        }
        assert_eq!(d.next_at(), None, "the strip animates by itself again");
        let posts = mock.posts();
        let steps: Vec<_> = posts[..3]
            .iter()
            .map(|p| {
                (
                    &p["bri"],
                    &p["tt"],
                    &p["seg"][0]["col"][0],
                    &p["seg"][0]["fx"],
                )
            })
            .collect();
        let (green, purple) = (json!([48, 209, 88, 0]), pulse["seg"][0]["col"][0].clone());
        let solid = json!(FX_SOLID);
        assert_eq!(
            steps,
            [
                (&json!(38), &json!(5), &green, &solid),
                (&json!(153), &json!(10), &green, &solid),
                (&json!(153), &json!(18), &purple, &solid),
            ]
        );
        assert_eq!(posts[3], pulse);
        d.glow(State::Done);
        d.restore();
        assert_eq!((d.next_at(), mock.state()), (None, before));

        let mut off = driver(&mock, |_| {});
        off.apply(State::Working);
        mock.posts();
        off.glow(State::Done);
        assert_eq!(mock.posts(), [] as [Value; 0], "off unless switched on");
    }

    #[test]
    fn restore_gives_the_whole_state_back() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |_| {});
        d.apply(State::NeedsInput);
        d.apply(State::Done);
        assert_ne!(mock.state(), before);

        d.restore();
        assert_eq!(mock.state(), before);
        // The first snapshot was kept across the two states, and it is sent whole.
        let restore = mock.posts().pop().unwrap();
        assert_eq!(restore["seg"][0]["fx"], 9);
        assert_eq!(restore["tt"], 4);
        assert_eq!(restore["udpn"]["nn"], true);

        d.restore();
        assert_eq!(mock.posts(), [] as [Value; 0]);
    }

    #[test]
    fn a_preset_or_playlist_is_loaded_again() {
        let mock = MockWled::start();
        mock.edit(|state| {
            state["ps"] = json!(7);
            state["pl"] = json!(3);
        });
        let mut d = driver(&mock, |_| {});
        d.apply(State::Working);
        assert_eq!(mock.state()["pl"], -1, "our effect stopped the playlist");
        d.restore();
        assert_eq!(mock.posts().pop().unwrap()["ps"], 3);

        mock.edit(|state| state["ps"] = json!(7));
        d.apply(State::Working);
        d.restore();
        assert_eq!(mock.state()["ps"], 7);
    }

    #[test]
    fn a_switched_off_strip_stays_off_unless_allowed() {
        let mock = MockWled::start();
        mock.edit(|state| state["on"] = json!(false));
        let before = mock.state();
        let mut d = driver(&mock, |_| {});
        d.apply(State::Working);
        assert_eq!(mock.posts(), [] as [Value; 0]);

        // Switched on by hand meanwhile: the next state takes it over.
        mock.edit(|state| state["on"] = json!(true));
        d.apply(State::Done);
        assert_eq!(mock.posts().len(), 1);
        d.restore();
        mock.posts();

        mock.edit(|state| state["on"] = json!(false));
        let mut d = driver(&mock, |config| config.hue.leave_off_lamps_off = false);
        d.apply(State::Working);
        assert_eq!(mock.state()["on"], true);
        d.restore();
        assert_eq!(mock.state(), before, "and it goes back off");
    }

    #[test]
    fn same_look_sends_nothing_and_a_disabled_state_restores() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |config| config.states.done.enabled = false);
        d.apply(State::Thinking);
        mock.posts();
        d.apply(State::Working);
        assert_eq!(mock.posts(), [] as [Value; 0]);
        d.apply(State::Done);
        assert_eq!(mock.state(), before);
    }

    #[test]
    fn white_strips_and_keep_send_no_colour() {
        let mock = MockWled::start();
        let mut d = driver(&mock, |config| {
            config.states.working.color = "keep".into();
            config.states.working.brightness = 40;
        });
        d.apply(State::Working);
        let post = mock.posts().remove(0);
        assert_eq!(post["bri"], 102);
        assert_eq!(
            post["seg"][0],
            json!({ "id": 0, "fx": 0, "sx": 128, "ix": 128 })
        );

        let white = Taken {
            restore: Value::Null,
            segments: vec![0],
            color: false,
            recoloured: false,
        };
        let (body, _) = frame(&States::default().needs_input, 100, 0, &white);
        assert_eq!(
            body["seg"],
            json!([{ "id": 0, "fx": FX_BREATHE, "sx": 48, "ix": 128 }])
        );
    }

    #[test]
    fn new_settings_redraw_the_current_state_and_keep_the_snapshot() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |_| {});
        d.apply(State::Working);
        mock.posts();
        let mut states = States::default();
        states.working.color = "#ff0000".into();
        d.reconfigure(100, states);
        let posts = mock.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["bri"], 255);
        assert_eq!(posts[0]["seg"][0]["col"][0], json!([255, 0, 0, 0]));
        d.restore();
        assert_eq!(mock.state(), before);
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-wled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |_| {}).with_journal(dir.clone());
        d.apply(State::Working);
        std::mem::forget(d); // the process dies with the strip still blue

        std::fs::write(dir.join("not json.json"), "x").unwrap();
        recover(&dir);
        assert_eq!(mock.state(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // A normal restore leaves nothing behind for the next start.
        let mut d = driver(&mock, |_| {}).with_journal(dir.clone());
        d.apply(State::Working);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        d.restore();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_restore_does_not_make_the_state_colour_the_original() {
        let dir =
            std::env::temp_dir().join(format!("sessionglow-wled-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |_| {}).with_journal(dir.clone());
        d.apply(State::NeedsInput);
        d.client = Client::new(&closed_port()).unwrap();
        d.restore();
        d.client = mock.client();
        assert_ne!(mock.state(), before, "still red");

        d.apply(State::NeedsInput);
        d.restore();
        assert_eq!(mock.state(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_colour_shows_the_strips_own_colours_not_the_last_states() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut d = driver(&mock, |config| config.states.done.color = "keep".into());
        d.apply(State::NeedsInput);
        d.apply(State::Done);
        let after = mock.state();
        for id in 0..2 {
            assert_eq!(after["seg"][id]["col"], before["seg"][id]["col"]);
            assert_eq!(after["seg"][id]["pal"], before["seg"][id]["pal"]);
        }
    }

    #[test]
    fn an_unreachable_device_is_skipped_and_tried_again() {
        let host = closed_port();
        let mut d = Driver::new(Client::new(&host).unwrap(), &host, &Config::default());
        d.apply(State::Working);
        assert!(d.taken.is_none() && d.shown.is_none());
        d.restore();

        // Reachable later: the next state takes it over.
        let mock = MockWled::start();
        d.client = mock.client();
        d.apply(State::Working);
        assert_eq!(mock.posts().len(), 1);
    }

    /// Thread, HTTP and mock device together: state in, restore on drop.
    #[test]
    fn sink_drives_the_mock_device_and_restores_on_drop() {
        let mock = MockWled::start();
        let before = mock.state();
        let mut sink = WledSink::spawn(driver(&mock, |_| {}));
        sink.apply(State::Thinking);
        sink.apply(State::Working);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mock.state() == before {
            assert!(Instant::now() < deadline, "no command reached the device");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(sink);
        assert_eq!(mock.state(), before);
        assert_eq!(mock.posts().len(), 2);
    }
}
