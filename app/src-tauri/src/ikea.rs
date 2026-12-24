//! Commands for IKEA lamps through the Dirigera hub. Thin: the core's
//! `dirigera` module does the work.

use std::time::Duration;

use serde_json::{Value, json};
use sessionglow_core::config;
use sessionglow_core::dirigera::{self, Pairing};
use sessionglow_core::hue::HueError;
use tauri::{AppHandle, Emitter};

use crate::{Lamp, Reply, blocking, rebuild_sinks, shared, text, update_config};

#[tauri::command]
pub fn ikea_status(app: AppHandle) -> Value {
    let shared = shared(&app);
    let config = shared.config.lock().unwrap();
    json!({
        "paired": dirigera::paired(&config),
        "host": config.dirigera.host,
        "lights": config.dirigera.lights,
    })
}

#[tauri::command]
pub async fn ikea_discover() -> Reply<Vec<Value>> {
    blocking(|| {
        let found = dirigera::discover(Duration::from_secs(4));
        Ok(found
            .into_iter()
            .map(|hub| json!({ "host": hub.host, "id": hub.id }))
            .collect())
    })
    .await
}

/// Wait up to 60 s for the action button, reporting the seconds left as `pair-tick`.
#[tauri::command]
pub async fn ikea_pair(app: AppHandle, host: String) -> Reply<()> {
    blocking(move || {
        // An address only: the value ends up in a URL.
        host.parse::<std::net::IpAddr>()
            .map_err(|_| "Enter the hub's IP address, for example 192.168.1.30.")?;
        let pairing = Pairing::start(&host).map_err(text)?;
        let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "pc".into());
        let mut token = None;
        for seconds_left in (1..=60).rev() {
            let _ = app.emit("pair-tick", seconds_left);
            match pairing.try_token(&format!("sessionglow {device}")) {
                Ok(t) => {
                    token = Some(t);
                    break;
                }
                Err(HueError::LinkButtonNotPressed) => std::thread::sleep(Duration::from_secs(1)),
                Err(e) => return Err(text(e)),
            }
        }
        let token = token.ok_or("The action button was not pressed in time. Try again.")?;
        let certificate = pairing
            .certificate()
            .ok_or("The hub did not present a certificate.")?;
        config::write_private(&dirigera::cert_path(), &certificate).map_err(|e| e.to_string())?;
        update_config(&app, |config| {
            dirigera::set_token(config, &token);
            config.dirigera.host = Some(host.clone());
        })?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn ikea_lamps(app: AppHandle) -> Reply<Vec<Lamp>> {
    blocking(move || {
        let config = shared(&app).config.lock().unwrap().clone();
        let lights = dirigera::client(&config)?.lights().map_err(text)?;
        Ok(lights
            .into_iter()
            .map(|l| Lamp {
                color: l.supports_color(),
                dimmable: l.dimmable(),
                on: l.on.on,
                id: l.id,
                name: l.metadata.name,
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn ikea_set_lights(app: AppHandle, ids: Vec<String>) -> Reply<()> {
    blocking(move || {
        update_config(&app, |config| config.dirigera.lights = ids)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn ikea_disconnect(app: AppHandle) -> Reply<()> {
    blocking(move || {
        update_config(&app, dirigera::disconnect)?;
        rebuild_sinks(&app);
        Ok(())
    })
    .await
}
