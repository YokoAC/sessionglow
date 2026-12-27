//! The lamp sink: takes over the selected lamps, plays the state's look and
//! effect, and gives the lamps back exactly as they were (SPEC sections 6 and 7).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::client::{Bridge, Light};
use super::color::hex_to_xy;
use crate::config::{Effect, HueConfig, Speed, StateSettings, States};
use crate::session::State;
use crate::sink::{Glow, Sink, journal_entry};

/// The lamp logic, free of threads and clocks so tests can step it.
pub struct Driver<B> {
    bridge: B,
    hue: HueConfig,
    states: States,
    /// Lamps we took over, each with the command that restores it.
    taken: Vec<(Light, Value)>,
    /// They have shown a colour of ours since.
    recoloured: bool,
    shown: Option<StateSettings>,
    /// The state last asked for, so new settings can be re-applied to it.
    current: Option<State>,
    /// Its escalation step (`escalate`).
    level: u8,
    phase: u32,
    glow: Glow,
    /// When the running effect or glow wants its next phase.
    next_at: Option<Instant>,
    /// Folder that holds one restore command per lamp we currently drive, so a
    /// later start can give the lamps back if this process dies (see `recover`).
    journal: Option<PathBuf>,
}

fn journal_file(dir: &Path, light_id: &str) -> Option<PathBuf> {
    // The id becomes a file name: accept the bridge's UUID form only.
    let safe = !light_id.is_empty()
        && light_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    safe.then(|| dir.join(format!("{light_id}.json")))
}

/// Give back lamps that a killed or crashed run left in a state colour.
/// Call once before any driver takes lamps over. An entry stays on disk when
/// the bridge cannot be reached, so the next start tries again.
// shortcut: assumes one sessionglow process per config folder; a second one
// started meanwhile would restore lamps the first is still driving.
pub fn recover(bridge: &impl Bridge, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let body: Option<Value> = journal_entry(&path);
        let id = path.file_stem().and_then(|s| s.to_str());
        match (body, id) {
            (Some(body), Some(id)) => match bridge.put_light(id, &body) {
                Ok(()) => drop(std::fs::remove_file(&path)),
                Err(e) => eprintln!("hue: could not restore a lamp from the last run: {e}"),
            },
            _ => drop(std::fs::remove_file(&path)),
        }
    }
}

impl<B: Bridge> Driver<B> {
    pub fn new(bridge: B, hue: HueConfig, states: States) -> Self {
        Self {
            bridge,
            hue,
            states,
            taken: Vec::new(),
            recoloured: false,
            shown: None,
            current: None,
            level: 0,
            phase: 0,
            glow: Glow::default(),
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
        if self.hue.glow_on_change && self.shown.is_some() && self.glow.start(&self.states, state) {
            self.glow_step();
        }
    }

    fn glow_step(&mut self) {
        let Some(shown) = &self.shown else { return };
        self.phase = 0;
        if let Some(look) = self.glow.step(shown, self.hue.max_brightness) {
            self.send(&frame(&look, 100, 0).0);
            self.next_at = Some(Instant::now() + Duration::from_millis(look.transition_ms.into()));
        } else if matches!(shown.effect, Effect::Pulse | Effect::Blink) {
            self.send_frame(); // a lasting effect goes on from its start
        } else {
            self.next_at = None;
        }
    }

    /// Advance the running effect by one step.
    pub fn phase(&mut self) {
        if self.glow.running() {
            self.glow_step();
        } else if self.shown.is_some() {
            self.phase += 1;
            self.send_frame();
        }
    }

    pub fn restore(&mut self) {
        for (light, original) in std::mem::take(&mut self.taken) {
            // Keep the journal entry if the lamp could not be reached.
            if self.put(&light, &original)
                && let Some(file) = self.journal_file(&light.id)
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
    /// The restore snapshot is kept, so the lamps do not flash back in between.
    /// The lamp selection stays as it is; changing it needs a new sink.
    pub fn reconfigure(&mut self, hue: HueConfig, states: States) {
        let lights = std::mem::take(&mut self.hue.lights);
        self.hue = HueConfig { lights, ..hue };
        self.states = states;
        if let Some(state) = self.current {
            self.shown = None;
            self.draw(state);
        }
    }

    /// Snapshot the selected lamps that we are allowed to drive.
    fn take_over(&mut self) {
        self.recoloured = false;
        for id in &self.hue.lights {
            match self.bridge.light(id) {
                // On/off-only devices cannot show a state; off lamps stay off by default.
                Ok(light) if light.dimmable() && (light.on.on || !self.hue.leave_off_lamps_off) => {
                    let mut original = restore_body(&light);
                    if let Some(file) = self.journal_file(&light.id) {
                        if let Some(entry) = journal_entry(&file) {
                            original = entry;
                            self.recoloured = true;
                        }
                        let body = original.to_string();
                        if let Err(e) = crate::config::write_private(&file, body.as_bytes()) {
                            eprintln!("hue: restore journal: {e}");
                        }
                    }
                    self.taken.push((light, original));
                }
                Ok(_) => {}
                Err(e) => eprintln!("hue: light {id}: {e}"),
            }
        }
    }

    fn send_frame(&mut self) {
        let Some(settings) = &self.shown else { return };
        let (body, next) = frame(settings, self.hue.max_brightness, self.phase);
        self.send(&body);
        self.next_at = next.map(|wait| Instant::now() + wait);
    }

    fn send(&mut self, body: &Value) {
        let ours = body.get("color").is_some();
        self.recoloured |= ours;
        for (light, original) in &self.taken {
            let mut body = body.clone();
            if !light.supports_color() {
                // White lamps show brightness and the effect only; their white tone is left alone.
                body.as_object_mut().map(|o| o.remove("color"));
            } else if !ours && self.recoloured && body.get("dimming").is_some() {
                // "Keep" means the lamp's own colour, not the one of the last state.
                for key in ["color", "color_temperature"] {
                    if let Some(own) = original.get(key) {
                        body[key] = own.clone();
                    }
                }
            }
            self.put(light, &body);
        }
    }

    fn put(&self, light: &Light, body: &Value) -> bool {
        let sent = self.bridge.put_light(&light.id, body);
        if let Err(e) = &sent {
            eprintln!("hue: {}: {e}", light.metadata.name);
        }
        sent.is_ok()
    }

    fn journal_file(&self, light_id: &str) -> Option<PathBuf> {
        journal_file(self.journal.as_deref()?, light_id)
    }
}

fn same_look(a: &StateSettings, b: &StateSettings) -> bool {
    (&a.color, a.brightness, a.effect, a.speed, a.transition_ms)
        == (&b.color, b.brightness, b.effect, b.speed, b.transition_ms)
}

/// The light command for one step of a state's effect, and how long until the
/// next step (`None`: the effect has settled).
fn frame(s: &StateSettings, cap: u8, phase: u32) -> (Value, Option<Duration>) {
    let bright = f64::from(s.brightness.min(cap).max(1));
    let low = (bright * 0.3).max(1.0);
    let lit = |brightness: f64, duration: u64| {
        let mut body = json!({
            "on": { "on": true },
            "dimming": { "brightness": brightness },
            "dynamics": { "duration": duration },
        });
        if let Some((x, y)) = hex_to_xy(&s.color) {
            body["color"] = json!({ "xy": { "x": x, "y": y } });
        }
        body
    };
    let fade_in = u64::from(s.transition_ms);
    let even = phase.is_multiple_of(2);
    match s.effect {
        Effect::Steady => (lit(bright, fade_in), None),
        Effect::Pulse => {
            let half = match s.speed {
                Speed::Slow => 2000,
                Speed::Medium => 1250,
                Speed::Fast => 750,
            };
            let body = match (phase, even) {
                (0, _) => lit(bright, fade_in),
                (_, true) => lit(bright, half),
                (_, false) => lit(low, half),
            };
            (body, Some(Duration::from_millis(half)))
        }
        Effect::Blink => {
            let half = match s.speed {
                Speed::Slow => 1000,
                Speed::Medium => 600,
                Speed::Fast => 400,
            };
            let body = if even {
                lit(bright, 0)
            } else {
                json!({ "on": { "on": false }, "dynamics": { "duration": 0 } })
            };
            (body, Some(Duration::from_millis(half)))
        }
        // Bright, dip, bright, then stay.
        Effect::FlashOnce => {
            let body = if even { lit(bright, 0) } else { lit(low, 0) };
            (body, (phase < 2).then_some(Duration::from_millis(250)))
        }
    }
}

fn restore_body(light: &Light) -> Value {
    let mut body = json!({ "on": { "on": light.on.on }, "dynamics": { "duration": 400 } });
    if let Some(dimming) = &light.dimming {
        body["dimming"] = json!({ "brightness": dimming.brightness });
    }
    let mirek = light.color_temperature.as_ref().and_then(|ct| ct.mirek);
    match (mirek, &light.color) {
        // A valid mirek means the lamp was in white mode: restore that, not xy.
        (Some(mirek), _) => body["color_temperature"] = json!({ "mirek": mirek }),
        (None, Some(color)) => {
            body["color"] = json!({ "xy": { "x": color.xy.x, "y": color.xy.y } });
        }
        (None, None) => {}
    }
    body
}

enum Command {
    Apply(State),
    Escalate(u8),
    Glow(State),
    Restore,
    Configure(Box<(HueConfig, States)>),
    Stop,
}

/// Lets the settings UI push new settings to a running sink.
#[derive(Clone)]
pub struct HueHandle(mpsc::Sender<Command>);

impl HueHandle {
    pub fn configure(&self, hue: HueConfig, states: States) {
        let _ = self.0.send(Command::Configure(Box::new((hue, states))));
    }
}

/// Runs a `Driver` on its own thread, so slow bridge calls never hold up hook
/// handling. Dropping the sink restores the lamps and waits for that to finish.
pub struct HueSink {
    commands: Option<mpsc::Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

impl HueSink {
    pub fn spawn<B: Bridge + 'static>(mut driver: Driver<B>) -> Self {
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

    pub fn handle(&self) -> HueHandle {
        HueHandle(self.commands.clone().expect("sink is running"))
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

/// One lamp sink per group of `Config::lamp_groups`, all sharing one bridge
/// client so the command rate limit holds across groups. Empty when Hue is
/// switched off or no lamp is selected. Blocking.
pub fn spawn_all(config: &crate::Config) -> Result<Vec<(Option<String>, HueSink)>, String> {
    let groups = config.lamp_groups(&config.hue.lights);
    let journal = crate::config::config_dir().join("restore");
    let leftovers = std::fs::read_dir(&journal).is_ok_and(|mut dir| dir.next().is_some());
    if !config.sinks.hue || (groups.is_empty() && !leftovers) {
        return Ok(Vec::new());
    }
    let bridge = std::sync::Arc::new(config.hue_client()?);
    recover(&bridge, &journal);
    Ok(groups
        .into_iter()
        .map(|(scope, lights)| {
            let hue = HueConfig {
                lights,
                ..config.hue.clone()
            };
            let driver = Driver::new(bridge.clone(), hue, config.states.clone())
                .with_journal(journal.clone());
            (scope, HueSink::spawn(driver))
        })
        .collect())
}

impl Sink for HueSink {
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

impl Drop for HueSink {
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
    use crate::hue::client::Result;
    use crate::hue::mock::{MockBridge, fixture_lights};
    use std::sync::{Arc, Mutex};

    /// In-memory bridge: serves the fixture lights, records every PUT.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Vec<(String, Value)>>>);

    impl Fake {
        fn puts(&self) -> Vec<(String, Value)> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    impl Bridge for Fake {
        fn light(&self, id: &str) -> Result<Light> {
            Ok(fixture_lights().into_iter().find(|l| l.id == id).unwrap())
        }
        fn put_light(&self, id: &str, body: &Value) -> Result<()> {
            self.0.lock().unwrap().push((id.to_owned(), body.clone()));
            Ok(())
        }
    }

    const ALL: [&str; 2] = ["light-desk", "light-shelf"];

    fn driver(fake: &Fake, edit: impl FnOnce(&mut HueConfig, &mut States)) -> Driver<Fake> {
        let mut hue = HueConfig {
            lights: ALL.map(String::from).to_vec(),
            ..Default::default()
        };
        let mut states = States::default();
        edit(&mut hue, &mut states);
        Driver::new(fake.clone(), hue, states)
    }

    fn working_body() -> Value {
        json!({
            "on": { "on": true },
            "dimming": { "brightness": 60.0 },
            "dynamics": { "duration": 400 },
            "color": { "xy": { "x": 0.1805, "y": 0.1509 } },
        })
    }

    fn desk_restore() -> Value {
        json!({
            "on": { "on": true },
            "dynamics": { "duration": 400 },
            "dimming": { "brightness": 80.0 },
            "color": { "xy": { "x": 0.4573, "y": 0.41 } },
        })
    }

    #[test]
    fn takes_over_only_lit_colour_lamps_and_restores_them() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Working);
        // Brightness is capped at 60 %; the off strip is left alone.
        assert_eq!(fake.puts(), [("light-desk".to_owned(), working_body())]);
        assert_eq!(d.next_at(), None);

        d.restore();
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
        d.restore();
        assert_eq!(fake.puts(), []);
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fake = Fake::default();
        let mut d = driver(&fake, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        fake.puts();
        std::mem::forget(d); // the process dies with the lamp still blue

        std::fs::write(dir.join("not json.json"), "x").unwrap();
        recover(&fake, &dir);
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // A normal restore leaves nothing behind for the next start.
        let mut d = driver(&fake, |_, _| {}).with_journal(dir.clone());
        d.apply(State::Working);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        d.restore();
        fake.puts();
        recover(&fake, &dir);
        assert_eq!(fake.puts(), []);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn white_lamps_get_brightness_and_effect_without_colour() {
        let fake = Fake::default();
        let mut d = driver(&fake, |hue, _| hue.lights = vec!["light-white".into()]);
        d.apply(State::Working);
        let mut body = working_body();
        body.as_object_mut().unwrap().remove("color");
        assert_eq!(fake.puts(), [("light-white".to_owned(), body)]);

        d.restore();
        let restored = &fake.puts()[0].1;
        assert_eq!(restored["on"]["on"], true);
        assert!(restored.get("color").is_none());
    }

    #[test]
    fn off_lamps_join_when_allowed_and_go_back_off_in_white_mode() {
        let fake = Fake::default();
        let mut d = driver(&fake, |hue, _| hue.leave_off_lamps_off = false);
        d.apply(State::Working);
        let ids: Vec<_> = fake.puts().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["light-desk", "light-shelf"]);

        d.restore();
        assert_eq!(
            fake.puts()[1],
            (
                "light-shelf".to_owned(),
                json!({
                    "on": { "on": false },
                    "dynamics": { "duration": 400 },
                    "dimming": { "brightness": 35.5 },
                    "color_temperature": { "mirek": 366 },
                })
            )
        );
    }

    #[test]
    fn same_look_sends_nothing_and_a_new_state_keeps_the_first_snapshot() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Thinking);
        fake.puts();
        d.apply(State::Working);
        assert_eq!(fake.puts(), []);

        d.apply(State::Done);
        assert_eq!(fake.puts().len(), 1);
        d.restore();
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
    }

    #[test]
    fn disabled_state_gives_the_lamps_back() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, states| states.done.enabled = false);
        d.apply(State::Working);
        fake.puts();
        d.apply(State::Done);
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
    }

    #[test]
    fn new_settings_redraw_the_current_state_and_keep_the_snapshot() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, _| {});
        d.apply(State::Working);
        fake.puts();
        let mut states = States::default();
        states.working.color = "#ff0000".into();
        d.reconfigure(d.hue.clone(), states);
        let puts = fake.puts();
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0].1["color"]["xy"]["x"], 0.6401);
        d.restore();
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
    }

    #[test]
    fn keep_colour_sends_no_colour() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, states| {
            states.working.color = "keep".into();
            states.working.brightness = 40;
        });
        d.apply(State::Working);
        let (_, body) = fake.puts().remove(0);
        assert_eq!(body.get("color"), None);
        assert_eq!(body["dimming"]["brightness"], 40.0);
    }

    /// One lamp that shows what it is sent, and can be out of reach.
    #[derive(Clone)]
    struct Desk(Arc<Mutex<(Light, bool)>>);

    impl Desk {
        fn new() -> Self {
            let light = Fake::default().light("light-desk").unwrap();
            Self(Arc::new(Mutex::new((light, true))))
        }
        fn reachable(&self, yes: bool) {
            self.0.lock().unwrap().1 = yes;
        }
        fn look(&self) -> Light {
            self.0.lock().unwrap().0.clone()
        }
        fn driver(&self, states: States) -> Driver<Self> {
            let hue = HueConfig {
                lights: vec!["light-desk".into()],
                ..Default::default()
            };
            Driver::new(self.clone(), hue, states)
        }
    }

    impl Bridge for Desk {
        fn light(&self, _: &str) -> Result<Light> {
            Ok(self.look())
        }
        fn put_light(&self, _: &str, body: &Value) -> Result<()> {
            let mut desk = self.0.lock().unwrap();
            if !desk.1 {
                return Err(crate::hue::HueError::Network("out of reach".into()));
            }
            if let Some(brightness) = body["dimming"]["brightness"].as_f64() {
                desk.0.dimming.as_mut().unwrap().brightness = brightness;
            }
            if let Some(x) = body["color"]["xy"]["x"].as_f64() {
                let xy = &mut desk.0.color.as_mut().unwrap().xy;
                (xy.x, xy.y) = (x, body["color"]["xy"]["y"].as_f64().unwrap());
            }
            Ok(())
        }
    }

    #[test]
    fn a_failed_restore_does_not_make_the_state_colour_the_original() {
        let dir = std::env::temp_dir().join(format!("sessionglow-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let desk = Desk::new();
        let before = desk.look();
        let mut d = desk.driver(States::default()).with_journal(dir.clone());
        d.apply(State::NeedsInput);
        desk.reachable(false);
        d.restore();
        desk.reachable(true);
        assert_ne!(desk.look(), before, "still red");

        d.apply(State::NeedsInput);
        d.restore();
        assert_eq!(desk.look(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_colour_shows_the_lamps_own_colour_not_the_last_states() {
        let desk = Desk::new();
        let before = desk.look();
        let mut states = States::default();
        states.done.color = "keep".into();
        let mut d = desk.driver(states);
        d.apply(State::NeedsInput);
        assert_ne!(desk.look().color, before.color);
        d.apply(State::Done);
        assert_eq!(desk.look().color, before.color);
    }

    fn brightness_steps(effect: Effect, steps: usize) -> (Vec<Value>, bool) {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, states| states.needs_input.effect = effect);
        d.apply(State::NeedsInput);
        for _ in 1..steps {
            d.phase();
        }
        let seen = fake
            .puts()
            .into_iter()
            .map(|(_, body)| match body["on"]["on"] {
                Value::Bool(false) => json!("off"),
                _ => body["dimming"]["brightness"].clone(),
            })
            .collect();
        (seen, d.next_at().is_some())
    }

    #[test]
    fn effects_step_as_specified() {
        let (pulse, more) = brightness_steps(Effect::Pulse, 4);
        assert_eq!(pulse, [json!(60.0), json!(18.0), json!(60.0), json!(18.0)]);
        assert!(more);

        let (blink, more) = brightness_steps(Effect::Blink, 3);
        assert_eq!(blink, [json!(60.0), json!("off"), json!(60.0)]);
        assert!(more);

        let (flash, more) = brightness_steps(Effect::FlashOnce, 3);
        assert_eq!(flash, [json!(60.0), json!(18.0), json!(60.0)]);
        assert!(!more, "flash_once settles");

        let (steady, more) = brightness_steps(Effect::Steady, 1);
        assert_eq!(steady, [json!(60.0)]);
        assert!(!more);
    }

    #[test]
    fn a_glow_swells_in_its_own_colour_and_settles_back() {
        let fake = Fake::default();
        let mut d = driver(&fake, |hue, _| hue.glow_on_change = true);
        d.glow(State::Done);
        assert_eq!(fake.puts(), [], "nothing taken over, nothing to glow");

        d.apply(State::Working);
        d.glow(State::Done);
        d.phase();
        d.glow(State::Working); // a tool call waits for the glow to end
        d.phase();
        d.phase();
        assert_eq!(d.next_at(), None, "steady again");
        let seen = fake.puts().into_iter().map(|(_, body)| body);
        let green = json!(hex_to_xy(&States::default().done.color).unwrap());
        let look = |b: &Value| {
            let xy = &b["color"]["xy"];
            (
                json!([xy["x"], xy["y"]]) == green,
                b["dimming"]["brightness"].clone(),
            )
        };
        let steps: Vec<_> = seen.map(|b| look(&b)).collect();
        assert_eq!(
            steps,
            [
                (false, json!(60.0)),
                (true, json!(15.0)),
                (true, json!(60.0)),
                (false, json!(60.0)),
            ]
        );

        d.glow(State::Working);
        fake.puts();
        d.glow(State::Done);
        assert_eq!(fake.puts().len(), 1, "other news does not wait");

        let mut off = driver(&fake, |_, _| {});
        off.apply(State::Working);
        fake.puts();
        off.glow(State::Done);
        assert_eq!(fake.puts(), [], "off unless switched on");
    }

    #[test]
    fn a_long_wait_gets_faster_then_blinks_within_the_brightness_limit() {
        let fake = Fake::default();
        let mut d = driver(&fake, |_, states| states.needs_input.brightness = 40);
        let brightness = |fake: &Fake| -> Vec<Value> {
            let puts = fake.puts().into_iter();
            puts.map(|(_, body)| match body["on"]["on"] {
                Value::Bool(false) => json!("off"),
                _ => body["dimming"]["brightness"].clone(),
            })
            .collect()
        };
        let wait = |d: &Driver<Fake>| d.next_at().map(|at| at - Instant::now());
        let about = |wait: Option<Duration>, ms: u64| {
            wait.is_some_and(|w| w <= Duration::from_millis(ms) && w.as_millis() + 200 > ms.into())
        };

        d.apply(State::NeedsInput);
        d.phase();
        assert_eq!(brightness(&fake), [json!(40.0), json!(12.0)]);
        assert!(about(wait(&d), 2000), "slow pulse");

        // Step 1: full brightness, capped at the 60 % limit, one speed faster.
        d.escalate(1);
        d.phase();
        assert_eq!(brightness(&fake), [json!(60.0), json!(18.0)]);
        assert!(about(wait(&d), 1250), "medium pulse");
        d.escalate(1);
        assert_eq!(fake.puts(), [], "the same step again changes nothing");

        // Step 2: fast blink. New settings keep the step.
        d.escalate(2);
        d.phase();
        assert_eq!(brightness(&fake), [json!(60.0), json!("off")]);
        assert!(about(wait(&d), 400), "fast blink");
        d.reconfigure(d.hue.clone(), d.states.clone());
        d.phase();
        assert_eq!(brightness(&fake), [json!(60.0), json!("off")]);

        // A new wait starts over; so does any other state.
        d.escalate(0);
        assert_eq!(brightness(&fake), [json!(40.0)]);
        d.escalate(2);
        d.apply(State::NeedsInput);
        assert_eq!(
            brightness(&fake),
            [json!(60.0), json!(40.0)],
            "answered and asked again before the lamps caught up"
        );
        d.escalate(2);
        d.apply(State::Working);
        d.escalate(2); // late call for a state that is gone: ignored
        d.apply(State::NeedsInput);
        assert_eq!(
            brightness(&fake),
            [json!(60.0), json!(60.0), json!(40.0)],
            "blink, working, plain needs input"
        );
        d.restore();
        assert_eq!(fake.puts(), [("light-desk".to_owned(), desk_restore())]);
    }

    /// Thread, HTTP and mock bridge together: state in, restore on drop.
    #[test]
    fn sink_drives_the_mock_bridge_and_restores_on_drop() {
        let mock = MockBridge::start();
        let hue = HueConfig {
            lights: ALL.map(String::from).to_vec(),
            ..Default::default()
        };
        let mut sink = HueSink::spawn(Driver::new(mock.client(), hue, States::default()));
        sink.apply(State::Thinking);
        sink.apply(State::Working);
        let deadline = Instant::now() + Duration::from_secs(5);
        while mock.puts().is_empty() {
            assert!(Instant::now() < deadline, "no command reached the bridge");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(sink);
        assert_eq!(
            mock.puts(),
            [
                ("light/light-desk".to_owned(), working_body()),
                ("light/light-desk".to_owned(), desk_restore()),
            ]
        );
    }
}
