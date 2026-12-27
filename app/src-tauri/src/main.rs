//! sessionglow tray app: runs the core in the background, shows the state in
//! the tray, and opens the settings window. All logic lives in the core.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sessionglow_core::agents;
use sessionglow_core::config::{
    self, Aggregation, Config, Escalation, QuietHours, StateSettings, States,
};
use sessionglow_core::daemon::Status;
use sessionglow_core::homeassistant;
use sessionglow_core::hue::{self, HueError, HueHandle, Pairing, discovery};
use sessionglow_core::lifx;
use sessionglow_core::sound::{self, Sound};
use sessionglow_core::wled;
use sessionglow_core::{Agent, Daemon, Output, Sink, State, intake};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent, Wry};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;

mod ikea;
mod nanoleaf;
mod screen;

struct Shared {
    daemon: intake::Shared,
    config: Mutex<Config>,
    /// For pushing settings to the running lamp sinks; empty when Hue is off.
    hue: Mutex<Vec<HueHandle>>,
    lifx: Mutex<Vec<lifx::LifxHandle>>,
    /// Why the hook endpoint is not listening, if it is not.
    listen_error: Mutex<Option<String>>,
    pause_item: MenuItem<Wry>,
    /// What the screen signal shows: the state and its escalation step.
    screen: Mutex<(State, u8)>,
    /// When the example shown after a screen setting changed ends.
    example: Mutex<Instant>,
    /// The window is up, minimised, only to flash in the taskbar.
    raised: Mutex<bool>,
}

type Reply<T> = Result<T, String>;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_window(app)
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            setup(app.handle())?;
            Ok(())
        })
        // Closing the window keeps the app running in the tray.
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            // The user is looking at sessionglow (also after a tray click):
            // a "finished" kept until seen has been seen.
            WindowEvent::Focused(true) if window.label() == "main" => {
                // The window can get the focus before `setup` has run.
                if let Some(shared) = window.app_handle().try_state::<Shared>() {
                    shared.daemon.lock().unwrap().seen(Instant::now());
                    // Opened from its flashing taskbar button.
                    let raised = *shared.raised.lock().unwrap();
                    if let Some(main) = window.app_handle().get_webview_window("main")
                        && raised
                    {
                        screen::opened(window.app_handle(), &main);
                    }
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            status,
            set_state,
            reset_state,
            set_hue_options,
            set_lights,
            set_quiet_hours,
            set_aggregation,
            pick_folder,
            lamps,
            identify,
            discover,
            pair,
            hue_disconnect,
            preview,
            set_paused,
            hooks_install,
            hooks_uninstall,
            set_usage,
            set_autostart,
            check_update,
            open_download_page,
            set_notify,
            screen::set_screen,
            screen::screen_look,
            screen::screens,
            set_escalation,
            set_done_until_seen,
            play_sound,
            pick_sound,
            ha_status,
            ha_is_local,
            ha_connect,
            ha_test,
            ha_lights,
            ha_set_lights,
            ha_disconnect,
            wled_devices,
            wled_discover,
            wled_add,
            wled_remove,
            wled_select,
            ikea::ikea_status,
            ikea::ikea_discover,
            ikea::ikea_pair,
            ikea::ikea_lamps,
            ikea::ikea_set_lights,
            ikea::ikea_disconnect,
            lifx_bulbs,
            lifx_discover,
            lifx_add,
            lifx_select,
            lifx_remove,
            govee_lamps,
            govee_add,
            set_govee,
            nanoleaf::nanoleaf_devices,
            nanoleaf::nanoleaf_discover,
            nanoleaf::nanoleaf_pair,
            nanoleaf::nanoleaf_select,
            nanoleaf::nanoleaf_forget,
            nanoleaf::nanoleaf_identify,
        ])
        .run(tauri::generate_context!())
        .expect("SessionGlow could not start");
}

fn setup(app: &AppHandle) -> tauri::Result<()> {
    let path = config::config_path();
    let config = Config::load(&path).unwrap_or_else(|e| {
        // Keep the unreadable file for the user instead of overwriting it later.
        eprintln!("config: {e}; using defaults");
        let _ = std::fs::copy(&path, path.with_extension("invalid.toml"));
        Config::default()
    });
    let port = config.server.port;
    let mut daemon = Daemon::new(config.session(), Vec::new());
    daemon.set_quiet_hours(config.quiet_hours.window());
    daemon.set_escalation(config.escalation.clone());
    daemon.remember_usage(config::config_path().with_file_name("usage.json"));
    let daemon = Arc::new(Mutex::new(daemon));

    let open = MenuItem::with_id(app, "open", "Open settings", true, None::<&str>)?;
    let pause_item = MenuItem::with_id(app, "pause", "Pause lamps", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &pause_item, &quit])?;
    TrayIconBuilder::with_id("main")
        .icon(tray_icon(None))
        .tooltip("SessionGlow: idle")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "pause" => {
                let paused = shared(app)
                    .daemon
                    .lock()
                    .unwrap()
                    .status(Instant::now())
                    .paused;
                pause(app, !paused);
            }
            "quit" => {
                // Dropping the sinks gives the lamps back before the process ends.
                let shared = shared(app);
                let outputs = shared
                    .daemon
                    .lock()
                    .unwrap()
                    .replace_outputs(Vec::new(), Instant::now());
                drop(outputs);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;

    app.manage(Shared {
        daemon: daemon.clone(),
        config: Mutex::new(config),
        hue: Mutex::new(Vec::new()),
        lifx: Mutex::new(Vec::new()),
        listen_error: Mutex::new(None),
        pause_item,
        screen: Mutex::new((State::Idle, 0)),
        example: Mutex::new(Instant::now()),
        raised: Mutex::new(false),
    });
    // Not here: lamps that do not answer would hold up the window and the hooks.
    let handle = app.clone();
    std::thread::spawn(move || rebuild_sinks(&handle));
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = screen::sync(&handle) {
            eprintln!("screen: {e}");
        }
        screen::refresh(&handle);
    });

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = match intake::bind(port).await {
            Ok(listener) => intake::serve(listener, daemon).await,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            *shared(&handle).listen_error.lock().unwrap() = Some(e.to_string());
        }
    });

    // Autostart passes --hidden: come up in the tray only.
    if !std::env::args().any(|arg| arg == "--hidden") {
        show_window(app);
    }
    Ok(())
}

fn shared(app: &AppHandle) -> tauri::State<'_, Shared> {
    app.state::<Shared>()
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        screen::opened(app, &window);
        let _ = window.set_focus();
    }
}

fn pause(app: &AppHandle, paused: bool) {
    let shared = shared(app);
    shared
        .daemon
        .lock()
        .unwrap()
        .set_paused(paused, Instant::now());
    let label = if paused {
        "Resume lamps"
    } else {
        "Pause lamps"
    };
    let _ = shared.pause_item.set_text(label);
}

/// Shows the aggregate state in the tray: icon colour plus a tooltip that names it.
struct TraySink(AppHandle);

impl TraySink {
    /// Posted to the main thread, never waited for: this runs under the daemon
    /// lock, and the main thread may be waiting for that lock in a command.
    fn show(&self, state: State) {
        let app = self.0.clone();
        let _ = self.0.run_on_main_thread(move || {
            let Some(tray) = app.tray_by_id("main") else {
                return;
            };
            let shared = shared(&app);
            let config = shared.config.lock().unwrap();
            let colour = config.states.get(state).and_then(|s| rgb(&s.color));
            drop(config);
            let _ = tray.set_icon(Some(tray_icon(colour)));
            let _ = tray.set_tooltip(Some(format!("SessionGlow: {}", label(state))));
        });
    }
}

impl Sink for TraySink {
    fn apply(&mut self, state: State) {
        self.show(state);
    }
    fn restore(&mut self) {
        self.show(State::Idle);
    }
}

/// Opt-in desktop notification when the sessions start waiting for the user.
// shortcut: follows the aggregate state, so a second session that needs input
// while the first still does raises no new notification; give it per-session
// events if that turns out to matter.
struct NotifySink(AppHandle);

impl Sink for NotifySink {
    fn apply(&mut self, state: State) {
        if !state.waits_for_user() {
            return;
        }
        let app = self.0.clone();
        // Same rule as the tray: never wait under the daemon lock.
        let _ = self.0.run_on_main_thread(move || {
            if !shared(&app).config.lock().unwrap().sinks.notify {
                return;
            }
            use tauri_plugin_notification::NotificationExt;
            let _ = app
                .notification()
                .builder()
                .title("SessionGlow")
                .body(match state {
                    State::PlanReady => "A plan is ready for your approval.",
                    _ => "A coding session needs your input.",
                })
                .show();
        });
    }
    fn restore(&mut self) {}
}

/// Plays the sound chosen for a state when the outputs switch to it.
// shortcut: follows the aggregate state like the lamps do, so "finished" is
// only heard once nothing more urgent is open.
struct SoundSink(AppHandle, State);

impl Sink for SoundSink {
    fn apply(&mut self, state: State) {
        self.1 = state;
        let app = self.0.clone();
        // Same rule as the tray: never wait under the daemon lock.
        let _ = self.0.run_on_main_thread(move || {
            play_state(&app, state);
        });
    }
    fn restore(&mut self) {}

    /// Still waiting for the user: the sound again at each step, if wanted.
    fn escalate(&mut self, level: u8) {
        let (app, state) = (self.0.clone(), self.1);
        let _ = self.0.run_on_main_thread(move || {
            let repeat = shared(&app).config.lock().unwrap().escalation.repeat_sound;
            if level > 0 && repeat {
                play_state(&app, state);
            }
        });
    }
}

/// Plays what is chosen for `state`. Main thread only, as `play`.
fn play_state(app: &AppHandle, state: State) {
    let settings = shared(app)
        .config
        .lock()
        .unwrap()
        .states
        .get(state)
        .cloned();
    if let Some(s) = settings
        && let Err(e) = play(state, s.sound, s.sound_file.as_deref())
    {
        eprintln!("sound: {e}");
    }
}

/// The copies of the user's own sound files.
fn sounds_dir() -> std::path::PathBuf {
    config::config_dir().join("sounds")
}

/// Start a sound and return at once. A sound still playing is cut off, and one of
/// the user's own ends after 10 seconds. Main thread only: Windows ties an open file
/// to the thread that opened it.
// shortcut: Windows only; other systems stay silent until someone needs them.
#[cfg(windows)]
fn play(state: State, sound: Sound, file: Option<&str>) -> Reply<()> {
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u8, module: *const u8, flags: u32) -> i32;
        fn mciSendStringW(command: *const u16, reply: *mut u16, size: u32, window: *mut u8) -> u32;
    }
    const ASYNC_NODEFAULT_MEMORY: u32 = 0x1 | 0x2 | 0x4;
    let mci = |command: &str| {
        let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
        // SAFETY: `wide` ends with a zero and outlives the call; no reply is asked for.
        unsafe { mciSendStringW(wide.as_ptr(), null_mut(), 0, null_mut()) == 0 }
    };
    mci("close sessionglow");
    // SAFETY: no sound given means: stop the one that plays.
    unsafe { PlaySoundW(null(), null(), 0) };

    if sound == Sound::Own {
        let path = file
            .and_then(|name| sound::own_file(&sounds_dir(), state, name))
            .filter(|path| path.exists())
            .ok_or("The sound file is missing. Choose it again.")?;
        let wav = path.extension().is_some_and(|e| e == "wav");
        let kind = if wav { "waveaudio" } else { "mpegvideo" };
        let started = mci(&format!(
            "open \"{}\" type {kind} alias sessionglow",
            path.display()
        )) && mci("set sessionglow time format milliseconds")
            // Refused when the file is shorter than that: then all of it.
            && (mci("play sessionglow from 0 to 10000") || mci("play sessionglow"));
        return started
            .then_some(())
            .ok_or_else(|| "Windows cannot play this file. Choose another one.".into());
    }

    // Windows reads the buffer while it plays, so the buffers live forever.
    static WAVS: OnceLock<[Option<Vec<u8>>; 5]> = OnceLock::new();
    let wavs = WAVS.get_or_init(|| Sound::AUDIBLE.map(Sound::wav));
    let index = Sound::AUDIBLE.iter().position(|s| *s == sound);
    if let Some(wav) = index.and_then(|index| wavs[index].as_ref()) {
        // SAFETY: `wav` is a complete WAV image that is never freed, which
        // is what SND_MEMORY with SND_ASYNC requires.
        unsafe { PlaySoundW(wav.as_ptr(), null(), ASYNC_NODEFAULT_MEMORY) };
    }
    Ok(())
}

#[cfg(not(windows))]
fn play(_state: State, _sound: Sound, _file: Option<&str>) -> Reply<()> {
    Ok(())
}

fn label(state: State) -> &'static str {
    match state {
        State::Idle => "idle",
        State::Thinking => "thinking",
        State::Working => "working",
        State::NeedsInput => "needs input",
        State::Done => "finished",
        State::Error => "error",
        State::Compacting => "compacting",
        State::RateLimited => "rate limited",
        State::PlanReady => "plan ready",
    }
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    let n = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// A 32 px dot in the state colour; idle (`None`) is a grey ring.
fn tray_icon(colour: Option<[u8; 3]>) -> Image<'static> {
    const SIZE: u32 = 32;
    let [r, g, b] = colour.unwrap_or([0x8d, 0x95, 0xa3]);
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = (x as f32 - 15.5).hypot(y as f32 - 15.5);
            let disc = (13.0 - d + 0.5).clamp(0.0, 1.0);
            let hole = if colour.is_some() {
                0.0
            } else {
                (9.0 - d + 0.5).clamp(0.0, 1.0)
            };
            rgba.extend([r, g, b, ((disc - hole) * 255.0) as u8]);
        }
    }
    Image::new_owned(rgba, SIZE, SIZE)
}

/// Build the outputs from the current config. Blocking (bridge client); call
/// from a blocking task or a thread, never from async code or the main thread.
fn rebuild_sinks(app: &AppHandle) {
    // One at a time: the old lamps must be back before the next snapshot, and the
    // last rebuild must be the one that saw the last settings.
    static REBUILDING: Mutex<()> = Mutex::new(());
    let _one = REBUILDING.lock().unwrap();
    let shared = shared(app);
    let now = Instant::now();
    // Old lamp sinks first: they must restore the lamps before new ones snapshot them.
    let old = shared
        .daemon
        .lock()
        .unwrap()
        .replace_outputs(Vec::new(), now);
    drop(old);

    // These need no lamp to answer.
    let local = vec![
        Output::all(TraySink(app.clone())),
        Output::all(NotifySink(app.clone())),
        Output::all(SoundSink(app.clone(), State::Idle)),
        Output::all(screen::ScreenSink(app.clone(), State::Idle)),
    ];
    shared.daemon.lock().unwrap().add_outputs(local, now);

    let config = shared.config.lock().unwrap().clone();
    let mut outputs = Vec::new();
    let mut handles = Vec::new();
    match hue::spawn_all(&config) {
        Ok(sinks) => {
            for (scope, sink) in sinks {
                handles.push(sink.handle());
                outputs.push(Output::scoped(scope, sink));
            }
        }
        Err(e) => eprintln!("hue: {e}"),
    }
    match homeassistant::spawn_all(&config) {
        Ok(sinks) => {
            for (scope, sink) in sinks {
                handles.push(sink.handle());
                outputs.push(Output::scoped(scope, sink));
            }
        }
        Err(e) => eprintln!("home assistant: {e}"),
    }
    match sessionglow_core::dirigera::spawn_all(&config) {
        Ok(sinks) => {
            for (scope, sink) in sinks {
                handles.push(sink.handle());
                outputs.push(Output::scoped(scope, sink));
            }
        }
        Err(e) => eprintln!("dirigera: {e}"),
    }
    *shared.hue.lock().unwrap() = handles;
    for (scope, sink) in wled::spawn_all(&config) {
        outputs.push(Output::scoped(scope, sink));
    }
    let bulbs = lifx::spawn_all(&config);
    *shared.lifx.lock().unwrap() = bulbs.iter().map(|(_, sink)| sink.handle()).collect();
    for (scope, sink) in bulbs {
        outputs.push(Output::scoped(scope, sink));
    }
    for (scope, sink) in sessionglow_core::govee::spawn_all(&config) {
        outputs.push(Output::scoped(scope, sink));
    }
    nanoleaf::outputs(&config, &mut outputs);
    let mut daemon = shared.daemon.lock().unwrap();
    daemon.add_outputs(outputs, Instant::now());
    drop(daemon);
    // A colour changed while the lamps were being asked reached none of the new sinks.
    let latest = shared.config.lock().unwrap().clone();
    if latest != config {
        apply_states(app, &latest);
    }
}

/// Change the config, validate, save. The closure edits a copy, so a rejected
/// change leaves the running config untouched.
fn update_config(app: &AppHandle, edit: impl FnOnce(&mut Config)) -> Reply<Config> {
    let shared = shared(app);
    let mut config = shared.config.lock().unwrap();
    let mut next = config.clone();
    edit(&mut next);
    next.validate()?;
    next.save(&config::config_path())?;
    *config = next.clone();
    Ok(next)
}

/// Run blocking work (bridge calls, file writes) off the UI and async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Reply<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn snapshot(app: AppHandle) -> Value {
    let shared = shared(&app);
    let config = shared.config.lock().unwrap();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "states": config.states,
        "hue": {
            "paired": config.hue.bridge_host.is_some() && config::bridge_cert_path().exists(),
            "bridge_host": config.hue.bridge_host,
            "lights": config.hue.lights,
            "max_brightness": config.hue.max_brightness,
            "leave_off_lamps_off": config.hue.leave_off_lamps_off,
            "glow_on_change": config.hue.glow_on_change,
        },
        "has_lamps": config.has_lamps(),
        "quiet_hours": config.quiet_hours,
        "aggregation": config.aggregation,
        "escalation": config.escalation,
        "done_until_seen": config.session.done_until_seen,
        "done_limit_minutes": config.session.done_limit_minutes,
        "agents": Agent::ALL.map(|a| (a.name(), a.installed())).into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "agents_outdated": Agent::ALL.into_iter().filter(|a| a.outdated()).map(Agent::name).collect::<Vec<_>>(),
        "usage": agents::usage_on(),
        "autostart": app.autolaunch().is_enabled().unwrap_or(false),
        "notify": config.sinks.notify,
        "screen": config.screen,
        "port": config.server.port,
        "listen_error": *shared.listen_error.lock().unwrap(),
    })
}

#[tauri::command]
fn status(app: AppHandle) -> Status {
    shared(&app).daemon.lock().unwrap().status(Instant::now())
}

/// Apply new state settings to the running app: lamps, timings and tray.
fn apply_states(app: &AppHandle, config: &Config) {
    let shared = shared(app);
    for hue in &*shared.hue.lock().unwrap() {
        hue.configure(config.hue.clone(), config.states.clone());
    }
    wled::configure(config);
    for lifx in &*shared.lifx.lock().unwrap() {
        lifx.configure(config.states.clone());
    }
    sessionglow_core::govee::configure(config);
    nanoleaf::configure(config);
    let mut daemon = shared.daemon.lock().unwrap();
    daemon.set_session_config(config.session());
    let shown = daemon.shown();
    drop(daemon); // the tray reads the config; do not hold both locks
    TraySink(app.clone()).show(shown);
    screen::refresh(app);
}

#[tauri::command]
fn set_state(app: AppHandle, name: State, settings: StateSettings) -> Reply<()> {
    let config = update_config(&app, |config| {
        if let Some(slot) = config.states.get_mut(name) {
            *slot = settings;
        }
    })?;
    apply_states(&app, &config);
    Ok(())
}

#[tauri::command]
fn reset_state(app: AppHandle, name: State) -> Reply<()> {
    let default = States::default().get(name).cloned();
    let settings = default.ok_or("idle has no settings")?;
    set_state(app, name, settings)?;
    sound::forget(&sounds_dir(), name);
    Ok(())
}

#[derive(Deserialize)]
struct HueOptions {
    max_brightness: u8,
    leave_off_lamps_off: bool,
    glow_on_change: bool,
}

#[tauri::command]
async fn set_hue_options(app: AppHandle, options: HueOptions) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            config.hue.max_brightness = options.max_brightness;
            config.hue.leave_off_lamps_off = options.leave_off_lamps_off;
            config.hue.glow_on_change = options.glow_on_change;
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_lights(app: AppHandle, ids: Vec<String>) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.hue.lights = ids)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
fn set_quiet_hours(app: AppHandle, quiet: QuietHours) -> Reply<()> {
    let config = update_config(&app, |config| config.quiet_hours = quiet)?;
    let window = config.quiet_hours.window();
    shared(&app).daemon.lock().unwrap().set_quiet_hours(window);
    Ok(())
}

#[tauri::command]
fn set_escalation(app: AppHandle, escalation: Escalation) -> Reply<()> {
    let config = update_config(&app, |config| config.escalation = escalation)?;
    let daemon = &shared(&app).daemon;
    daemon.lock().unwrap().set_escalation(config.escalation);
    Ok(())
}

#[tauri::command]
fn set_done_until_seen(app: AppHandle, enabled: bool, limit_minutes: u64) -> Reply<()> {
    let config = update_config(&app, |config| {
        config.session.done_until_seen = enabled;
        config.session.done_limit_minutes = limit_minutes;
    })?;
    let daemon = &shared(&app).daemon;
    daemon.lock().unwrap().set_session_config(config.session());
    Ok(())
}

#[tauri::command]
async fn set_aggregation(app: AppHandle, aggregation: Aggregation) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.aggregation = aggregation)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

/// Ask for a project folder with the system dialog; `None` when cancelled.
#[tauri::command]
async fn pick_folder(app: AppHandle) -> Reply<Option<String>> {
    blocking(move || {
        let folder = app.dialog().file().blocking_pick_folder();
        Ok(folder.map(|path| path.to_string()))
    })
    .await
}

#[derive(Serialize)]
struct Room {
    name: String,
    lamps: Vec<Lamp>,
}

#[derive(Serialize)]
struct Lamp {
    id: String,
    name: String,
    color: bool,
    dimmable: bool,
    on: bool,
}

#[tauri::command]
async fn lamps(app: AppHandle) -> Reply<Vec<Room>> {
    blocking(move || {
        let bridge = shared(&app).config.lock().unwrap().hue_client()?;
        let lights = bridge.lights().map_err(text)?;
        let groups = bridge.groups(&lights).map_err(text)?;
        let lamp = |id: &String| {
            lights.iter().find(|l| &l.id == id).map(|l| Lamp {
                id: l.id.clone(),
                name: l.metadata.name.clone(),
                color: l.supports_color(),
                dimmable: l.dimmable(),
                on: l.on.on,
            })
        };
        let mut rooms: Vec<Room> = groups
            .iter()
            .filter(|g| !g.is_zone)
            .map(|g| Room {
                name: g.name.clone(),
                lamps: g.lights.iter().filter_map(lamp).collect(),
            })
            .collect();
        let homeless: Vec<Lamp> = lights
            .iter()
            .filter(|l| {
                !groups
                    .iter()
                    .any(|g| !g.is_zone && g.lights.contains(&l.id))
            })
            .filter_map(|l| lamp(&l.id))
            .collect();
        if !homeless.is_empty() {
            rooms.push(Room {
                name: "No room".into(),
                lamps: homeless,
            });
        }
        Ok(rooms)
    })
    .await
}

#[tauri::command]
async fn identify(app: AppHandle, id: String) -> Reply<()> {
    blocking(move || {
        let bridge = shared(&app).config.lock().unwrap().hue_client()?;
        let light = sessionglow_core::hue::Bridge::light(&bridge, &id).map_err(text)?;
        bridge.identify(&light).map_err(text)
    })
    .await
}

#[tauri::command]
async fn discover() -> Reply<Vec<Value>> {
    blocking(|| {
        let found = discovery::discover();
        Ok(found
            .into_iter()
            .map(|b| json!({ "host": b.host, "id": b.id }))
            .collect())
    })
    .await
}

/// Wait up to 30 s for the link button, reporting the seconds left as `pair-tick`.
#[tauri::command]
async fn pair(app: AppHandle, host: String) -> Reply<()> {
    blocking(move || {
        // An address only: the value ends up in a URL.
        host.parse::<std::net::IpAddr>()
            .map_err(|_| "Enter the bridge's IP address, for example 192.168.1.20.")?;
        let pairing = Pairing::new(&host).map_err(text)?;
        let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "pc".into());
        let mut key = None;
        for seconds_left in (1..=30).rev() {
            let _ = app.emit("pair-tick", seconds_left);
            match pairing.try_pair(&device) {
                Ok(k) => {
                    key = Some(k);
                    break;
                }
                Err(HueError::LinkButtonNotPressed) => std::thread::sleep(Duration::from_secs(1)),
                Err(e) => return Err(text(e)),
            }
        }
        let key = key.ok_or("The link button was not pressed in time. Try again.")?;
        let bridge_id = pairing.bridge_id().map_err(text)?;
        let certificate = pairing
            .certificate()
            .ok_or("The bridge did not present a certificate.")?;
        config::write_private(&config::bridge_cert_path(), &certificate)
            .map_err(|e| e.to_string())?;
        update_config(&app, |config| {
            config.set_hue_key(&bridge_id, &key);
            config.hue.bridge_id = Some(bridge_id.clone());
            config.hue.bridge_host = Some(host.clone());
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn hue_disconnect(app: AppHandle) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.disconnect_hue())?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
fn preview(app: AppHandle, name: State) {
    let now = Instant::now();
    let shared = shared(&app);
    let mut daemon = shared.daemon.lock().unwrap();
    daemon.preview(name, now + Duration::from_secs(4), now);
}

#[tauri::command]
fn set_paused(app: AppHandle, paused: bool) {
    pause(&app, paused);
}

#[tauri::command]
fn hooks_install(app: AppHandle, agent: Agent) -> Reply<()> {
    let port = shared(&app).config.lock().unwrap().server.port;
    agent.install(port, cli_path().as_deref()).map(drop)
}

/// The CLI ships next to the app; most agents cannot be connected without it.
fn cli_path() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(format!("sessionglow-cli{}", std::env::consts::EXE_SUFFIX)))
        .filter(|cli| cli.exists())
}

#[tauri::command]
fn set_usage(app: AppHandle, enabled: bool) -> Reply<()> {
    let port = shared(&app).config.lock().unwrap().server.port;
    agents::set_usage(enabled.then_some(port))?;
    if !enabled {
        shared(&app).daemon.lock().unwrap().forget_usage();
    }
    Ok(())
}

#[tauri::command]
fn hooks_uninstall(agent: Agent) -> Reply<()> {
    agent.uninstall().map(drop)
}

/// Let the user hear a sound while choosing it.
#[tauri::command]
fn play_sound(name: State, sound: Sound, file: Option<String>) -> Reply<()> {
    play(name, sound, file.as_deref())
}

/// Ask for a sound file and copy it for this state; `None` when cancelled.
#[tauri::command]
async fn pick_sound(app: AppHandle, name: State) -> Reply<Option<String>> {
    blocking(move || {
        let dialog = app.dialog().file().add_filter("Sound", &["wav", "mp3"]);
        let Some(file) = dialog.blocking_pick_file() else {
            return Ok(None);
        };
        let file = file.into_path().map_err(|e| e.to_string())?;
        // The current copy cannot be replaced while it plays.
        let (stopped, wait) = std::sync::mpsc::channel();
        let _ = app.run_on_main_thread(move || {
            let _ = play(name, Sound::None, None);
            let _ = stopped.send(());
        });
        let _ = wait.recv();
        sound::adopt(&sounds_dir(), name, &file).map(Some)
    })
    .await
}

#[tauri::command]
fn set_notify(app: AppHandle, enabled: bool) -> Reply<()> {
    update_config(&app, |config| config.sinks.notify = enabled).map(|_| ())
}

#[tauri::command]
async fn check_update() -> Reply<Option<String>> {
    blocking(sessionglow_core::update::check).await
}

#[tauri::command]
fn open_download_page() -> Reply<()> {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(sessionglow_core::update::DOWNLOAD_PAGE)
        .spawn()
        .map(drop)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Reply<()> {
    let autostart = app.autolaunch();
    if enabled {
        autostart.enable()
    } else {
        autostart.disable()
    }
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct WledRow {
    #[serde(flatten)]
    device: wled::Device,
    selected: bool,
}

/// The WLED devices the user added, read live from each device.
#[tauri::command]
async fn wled_devices(app: AppHandle) -> Reply<Vec<WledRow>> {
    blocking(move || {
        let config = shared(&app).config.lock().unwrap().wled.clone();
        let row = |host: &String| WledRow {
            device: wled::describe(host),
            selected: !config.paused.contains(host),
        };
        Ok(config.devices.iter().map(row).collect())
    })
    .await
}

#[tauri::command]
async fn wled_discover() -> Reply<Vec<wled::Device>> {
    blocking(|| Ok(wled::discover())).await
}

#[tauri::command]
async fn wled_add(app: AppHandle, host: String) -> Reply<()> {
    blocking(move || {
        // Asked before the config lock is taken: this may take a while.
        let host = wled::check(&host)?;
        update_config(&app, |config| config.wled.add(host))?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn wled_remove(app: AppHandle, host: String) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            config.wled.devices.retain(|d| d != &host);
            config.wled.paused.retain(|d| d != &host);
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn wled_select(app: AppHandle, host: String, enabled: bool) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            config.wled.paused.retain(|d| d != &host);
            if !enabled {
                config.wled.paused.push(host);
            }
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
fn lifx_bulbs(app: AppHandle) -> Vec<lifx::Bulb> {
    shared(&app).config.lock().unwrap().lifx.bulbs.clone()
}

/// Remember what a search found and point the running sink at it.
fn lifx_found(app: &AppHandle, found: Vec<lifx::Bulb>) -> Reply<Vec<lifx::Bulb>> {
    let config = update_config(app, |config| config.lifx.merge(found))?;
    rebuild_sinks(app);
    Ok(config.lifx.bulbs)
}

#[tauri::command]
async fn lifx_discover(app: AppHandle) -> Reply<Vec<lifx::Bulb>> {
    blocking(move || lifx_found(&app, lifx::discover()?)).await
}

#[tauri::command]
async fn lifx_add(app: AppHandle, host: String) -> Reply<Vec<lifx::Bulb>> {
    blocking(move || {
        let ip = host
            .trim()
            .parse()
            .map_err(|_| "Enter the bulb's IP address, for example 192.168.1.30.")?;
        lifx_found(&app, vec![lifx::probe(ip)?])
    })
    .await
}

#[tauri::command]
async fn lifx_select(app: AppHandle, serials: Vec<String>) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            for bulb in &mut config.lifx.bulbs {
                bulb.selected = serials.contains(&bulb.serial);
            }
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn lifx_remove(app: AppHandle, serial: String) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            config.lifx.bulbs.retain(|b| b.serial != serial)
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

/// The added Govee devices and, with `scan`, those found on the network.
#[tauri::command]
async fn govee_lamps(app: AppHandle, scan: bool) -> Reply<sessionglow_core::govee::Listing> {
    blocking(move || {
        let current = shared(&app).config.lock().unwrap().govee.clone();
        let listing = sessionglow_core::govee::listing(&current, scan)?;
        // The scan found an added lamp at a new address.
        if listing.config != current {
            update_config(&app, |config| {
                config.govee.readdress(&listing.config.devices);
            })?;
            rebuild_sinks(&app);
        }
        Ok(listing)
    })
    .await
}

#[tauri::command]
async fn govee_add(ip: String) -> Reply<sessionglow_core::govee::Device> {
    blocking(move || sessionglow_core::govee::probe(&ip)).await
}

#[tauri::command]
async fn set_govee(app: AppHandle, govee: sessionglow_core::govee::GoveeConfig) -> Reply<()> {
    blocking(move || {
        govee.check()?;
        update_config(&app, |config| config.govee = govee)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

fn text(e: HueError) -> String {
    e.to_string()
}

// Home Assistant lamps.

#[tauri::command]
fn ha_status(app: AppHandle) -> Value {
    let ha = shared(&app).config.lock().unwrap().homeassistant.clone();
    json!({
        "url": ha.url,
        "lights": ha.lights,
        "local": ha.url.as_deref().is_none_or(homeassistant::is_local),
    })
}

#[tauri::command]
fn ha_is_local(url: String) -> bool {
    homeassistant::is_local(&url)
}

/// Check address and token against the instance, then keep them. Returns its name.
#[tauri::command]
async fn ha_connect(app: AppHandle, url: String, token: Option<String>) -> Reply<String> {
    blocking(move || {
        let mut ha = shared(&app).config.lock().unwrap().homeassistant.clone();
        let name = ha.connect(&url, token.as_deref())?;
        // The lights may have been changed during the check.
        update_config(&app, |config| {
            config.homeassistant.url = ha.url;
            config.homeassistant.token = ha.token;
        })?;
        rebuild_sinks(&app);
        Ok(name)
    })
    .await
}

#[tauri::command]
async fn ha_test(app: AppHandle) -> Reply<String> {
    blocking(move || {
        let ha = shared(&app).config.lock().unwrap().homeassistant.clone();
        ha.client()?.check()
    })
    .await
}

#[tauri::command]
async fn ha_lights(app: AppHandle) -> Reply<Vec<homeassistant::Entity>> {
    blocking(move || {
        let ha = shared(&app).config.lock().unwrap().homeassistant.clone();
        ha.client()?.lights()
    })
    .await
}

#[tauri::command]
async fn ha_set_lights(app: AppHandle, ids: Vec<String>) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.homeassistant.lights = ids)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn ha_disconnect(app: AppHandle) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.homeassistant.disconnect())?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}
