//! The state on the PC's own screen: a click-through window that glows, and
//! the flashing taskbar button. What is shown when is `config::Screen::look`.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sessionglow_core::config::{Screen, ScreenStyle};
use sessionglow_core::{Sink, State};
use tauri::{
    AppHandle, Emitter, Manager, UserAttentionType, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::{Reply, blocking, label, shared, update_config};

const WINDOW: &str = "glow";

/// Follows the sessions like the lamps do.
pub struct ScreenSink(pub AppHandle, pub State);

impl Sink for ScreenSink {
    fn apply(&mut self, state: State) {
        self.1 = state;
        self.escalate(0);
    }

    fn restore(&mut self) {
        self.apply(State::Idle);
    }

    fn escalate(&mut self, level: u8) {
        let (app, state) = (self.0.clone(), self.1);
        // Same rule as the tray: never wait under the daemon lock.
        let _ = self.0.run_on_main_thread(move || {
            *shared(&app).screen.lock().unwrap() = (state, level);
            show(&app, state, level);
            flash(&app, state);
        });
    }
}

/// Create or remove the window to match the settings. Never call this from
/// the main thread: creating a window there deadlocks on Windows.
pub fn sync(app: &AppHandle) -> Reply<()> {
    let off = shared(app).config.lock().unwrap().screen.style == ScreenStyle::Off;
    match app.get_webview_window(WINDOW) {
        Some(window) if off => window.destroy().map_err(|e| e.to_string())?,
        None if !off => {
            let window =
                WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("index.html#glow".into()))
                    .title("SessionGlow signal")
                    .decorations(false)
                    .transparent(true)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .resizable(false)
                    .focusable(false)
                    .focused(false)
                    .visible(false)
                    .build()
                    .map_err(|e| e.to_string())?;
            window
                .set_ignore_cursor_events(true)
                .map_err(|e| e.to_string())?;
        }
        _ => {}
    }
    Ok(())
}

/// Show what the outputs show now, after a settings change.
pub fn refresh(app: &AppHandle) {
    let (state, level) = *shared(app).screen.lock().unwrap();
    show(app, state, level);
}

fn look(app: &AppHandle, state: State, level: u8) -> Value {
    let config = shared(app).config.lock().unwrap().clone();
    config.screen.look(&config.states, state, level).map_or(
        Value::Null,
        |look| json!({ "style": config.screen.style, "name": label(state), "look": look }),
    )
}

fn show(app: &AppHandle, state: State, level: u8) {
    let Some(window) = app.get_webview_window(WINDOW) else {
        return;
    };
    let look = look(app, state, level);
    let _ = window.emit_to(WINDOW, "glow", &look);
    if look.is_null() {
        let _ = window.hide();
    } else {
        // A statement of its own: `cover` waits for the main thread, which may want this lock.
        let monitor = shared(app).config.lock().unwrap().screen.monitor.clone();
        cover(&window, &monitor);
        let _ = window.show();
        hide_from_switcher(&window);
    }
}

/// Keep the signal out of Alt+Tab. Done after every `show`, which sets the
/// window's styles anew.
fn hide_from_switcher(window: &WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use std::ffi::c_void;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetWindowLongPtrW(window: *mut c_void, index: i32) -> isize;
            fn SetWindowLongPtrW(window: *mut c_void, index: i32, value: isize) -> isize;
        }
        const EXTENDED_STYLE: i32 = -20;
        const TOOL_WINDOW: isize = 0x80;
        const APP_WINDOW: isize = 0x40000;
        // SAFETY: plain style calls on our own window, which `window` keeps alive.
        unsafe {
            let style = GetWindowLongPtrW(hwnd.0, EXTENDED_STYLE);
            SetWindowLongPtrW(hwnd.0, EXTENDED_STYLE, (style | TOOL_WINDOW) & !APP_WINDOW);
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Cover the chosen screen, else the main one, up to the taskbar. One pixel short: a window that
/// fills the whole screen makes Windows think of a full-screen app.
// shortcut: one screen at a time; add a window per monitor if users ask.
fn cover(window: &WebviewWindow, name: &str) {
    let chosen = window
        .available_monitors()
        .unwrap_or_default()
        .into_iter()
        .find(|m| m.name().is_some_and(|n| n == name));
    if let Some(monitor) = chosen.or_else(|| window.primary_monitor().ok().flatten()) {
        let area = monitor.work_area();
        let mut size = area.size;
        size.height = size.height.saturating_sub(1);
        let _ = window.set_position(area.position);
        let _ = window.set_size(size);
    }
}

/// Flash the taskbar button while a session waits for the user. Closed to the
/// tray there is no button, so the window comes up minimised for it.
fn flash(app: &AppHandle, state: State) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let shared = shared(app);
    let on = shared.config.lock().unwrap().screen.flash_taskbar;
    let mut raised = shared.raised.lock().unwrap();
    if on && state.waits_for_user() {
        if !window.is_visible().unwrap_or(true) {
            show_as(&window, MINIMIZED_WITHOUT_FOCUS);
            *raised = true;
        }
        let _ = window.request_user_attention(Some(UserAttentionType::Critical));
    } else {
        let _ = window.request_user_attention(None);
        // Back to the tray, unless the user has opened it meanwhile.
        if std::mem::take(&mut *raised) && window.is_minimized().unwrap_or(false) {
            show_as(&window, HIDDEN);
        }
    }
}

/// The settings window is about to be opened, or was just opened from the
/// taskbar: make it a normal window again, also for Tauri, which does not
/// know about `show_as`.
pub fn opened(app: &AppHandle, window: &WebviewWindow) {
    *shared(app).raised.lock().unwrap() = false;
    if window.is_minimized().unwrap_or(false) {
        show_as(window, RESTORED);
    }
    let _ = window.show();
}

const HIDDEN: i32 = 0;
const MINIMIZED_WITHOUT_FOCUS: i32 = 7;
const RESTORED: i32 = 9;

/// Windows' own `ShowWindow`. Tauri's `minimize` takes the keyboard focus
/// away from the program the user is typing in.
// shortcut: Windows only; elsewhere a window closed to the tray does not flash.
fn show_as(window: &WebviewWindow, how: i32) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindow(window: *mut std::ffi::c_void, how: i32) -> i32;
        }
        // SAFETY: a plain call on our own window, which `window` keeps alive.
        unsafe { ShowWindow(hwnd.0, how) };
    }
    #[cfg(not(windows))]
    let _ = (window, how);
}

/// What the window asks for when it has loaded.
#[tauri::command]
pub fn screen_look(app: AppHandle) -> Value {
    let (state, level) = *shared(&app).screen.lock().unwrap();
    look(&app, state, level)
}

/// The PC's screens from left to right, for the choice in the settings.
#[tauri::command]
pub async fn screens(app: AppHandle) -> Reply<Vec<Value>> {
    let main = app.primary_monitor().map_err(|e| e.to_string())?;
    let main = main.as_ref().and_then(|m| m.name());
    let mut all = app.available_monitors().map_err(|e| e.to_string())?;
    all.sort_by_key(|m| (m.position().x, m.position().y));
    Ok(all
        .iter()
        .map(|m| {
            let (size, name) = (m.size(), m.name());
            json!({ "id": name, "width": size.width, "height": size.height, "main": name == main })
        })
        .collect())
}

/// Save the settings and show "needs input" for a moment as an example.
#[tauri::command]
pub async fn set_screen(app: AppHandle, screen: Screen) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.screen = screen)?;
        sync(&app)?;
        let until = Instant::now() + EXAMPLE;
        *shared(&app).example.lock().unwrap() = until;
        show(&app, State::NeedsInput, 0);
        std::thread::spawn(move || {
            std::thread::sleep(EXAMPLE);
            // A later change shows its own example.
            if *shared(&app).example.lock().unwrap() == until {
                refresh(&app);
            }
        });
        Ok(())
    })
    .await
}

const EXAMPLE: Duration = Duration::from_secs(4);
