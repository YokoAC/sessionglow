//! Nanoleaf commands for the settings window. Thin: the logic is in
//! `sessionglow_core::nanoleaf`.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use sessionglow_core::nanoleaf::{self, Device, Error, Found, Handle, Options, Panel};
use sessionglow_core::{Config, Output};
use tauri::AppHandle;

use super::{Reply, blocking, rebuild_sinks, shared, update_config};

/// For pushing settings to the running sinks.
static HANDLES: Mutex<Vec<Handle>> = Mutex::new(Vec::new());

/// The Nanoleaf part of `rebuild_sinks`. Blocking.
pub fn outputs(config: &Config, outputs: &mut Vec<Output>) {
    let sinks = nanoleaf::spawn_all(config);
    *HANDLES.lock().unwrap() = sinks.iter().map(|(_, sink)| sink.handle()).collect();
    outputs.extend(
        sinks
            .into_iter()
            .map(|(scope, sink)| Output::scoped(scope, sink)),
    );
}

/// The Nanoleaf part of `apply_states`.
pub fn configure(config: &Config) {
    for handle in &*HANDLES.lock().unwrap() {
        handle.configure(Options::of(&config.hue), config.states.clone());
    }
}

fn device(app: &AppHandle, id: &str) -> Reply<Device> {
    let devices = shared(app).config.lock().unwrap().nanoleaf.devices.clone();
    let found = devices.into_iter().find(|d| d.id == id);
    found.ok_or_else(|| "unknown device".into())
}

#[derive(Serialize)]
pub struct Row {
    id: String,
    name: String,
    model: String,
    address: String,
    enabled: bool,
    /// `None` when the device did not answer; then `problem` says why.
    on: Option<bool>,
    problem: Option<String>,
}

#[tauri::command]
pub async fn nanoleaf_devices(app: AppHandle) -> Reply<Vec<Row>> {
    blocking(move || {
        let devices = shared(&app).config.lock().unwrap().nanoleaf.devices.clone();
        let row = |d: Device| {
            let info = d.client().and_then(|c| c.info().map_err(|e| e.to_string()));
            let (on, problem) = match info {
                Ok(info) => (Some(info.state.on.value), None),
                Err(e) => (None, Some(e)),
            };
            Row {
                id: d.id,
                name: d.name,
                model: d.model,
                address: d.address,
                enabled: d.enabled,
                on,
                problem,
            }
        };
        Ok(devices.into_iter().map(row).collect())
    })
    .await
}

#[tauri::command]
pub async fn nanoleaf_discover() -> Reply<Vec<Found>> {
    blocking(|| Ok(nanoleaf::discover(Duration::from_secs(3)))).await
}

/// Try for 30 s, the length of the device's pairing window.
#[tauri::command]
pub async fn nanoleaf_pair(app: AppHandle, address: String) -> Reply<()> {
    blocking(move || {
        let address = nanoleaf::address(&address)
            .ok_or("Enter the device's IP address, for example 192.168.1.30.")?;
        let mut token = None;
        for _ in 0..30 {
            match nanoleaf::pair(&address) {
                Ok(t) => {
                    token = Some(t);
                    break;
                }
                Err(Error::NotPairing) => std::thread::sleep(Duration::from_secs(1)),
                Err(e) => return Err(e.to_string()),
            }
        }
        let token = token.ok_or("The device did not go into pairing mode in time. Try again.")?;
        let device = nanoleaf::connect(&address, &token)?;
        update_config(&app, |config| {
            let devices = &mut config.nanoleaf.devices;
            devices.retain(|d| d.id != device.id);
            devices.push(device);
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn nanoleaf_select(app: AppHandle, id: String, enabled: bool) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| {
            for device in config.nanoleaf.devices.iter_mut().filter(|d| d.id == id) {
                device.enabled = enabled;
            }
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn nanoleaf_forget(app: AppHandle, id: String) -> Reply<()> {
    blocking(move || {
        let device = device(&app, &id)?;
        update_config(&app, |config| {
            config.nanoleaf.devices.retain(|d| d.id != id)
        })?;
        // The sink goes first: it gives the device back while the token still works.
        rebuild_sinks(&app);
        device.forget();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn nanoleaf_identify(app: AppHandle, id: String) -> Reply<()> {
    blocking(move || {
        let client = device(&app, &id)?.client()?;
        client.identify().map_err(|e| e.to_string())
    })
    .await
}
