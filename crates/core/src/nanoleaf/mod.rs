//! Nanoleaf output through the Nanoleaf OpenAPI: plain HTTP on the local
//! network, port 16021 (SPEC section 7e). A whole device (all its panels) is
//! one lamp. Written from the official documentation and tested against
//! `mock`; not yet tried with a real device.
//!
//! Docs: <https://nanoleaf.atlassian.net/wiki/spaces/nlapid/overview>

pub mod client;
pub mod sink;

#[cfg(test)]
pub(crate) mod mock;

use serde::{Deserialize, Serialize};

pub use client::{Client, Error, Found, Info, address, discover, pair};
pub use sink::{Driver, Handle, NanoleafSink, Options, Panel};

/// The `[nanoleaf]` section of the config file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NanoleafConfig {
    pub devices: Vec<Device>,
}

/// One paired device (`[[nanoleaf.devices]]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// The serial number: names the credential store entry and the journal file.
    pub id: String,
    pub name: String,
    pub model: String,
    /// `ip:port`.
    pub address: String,
    /// Follows the sessions; a paired device can be switched off here.
    pub enabled: bool,
    /// Only written when the OS credential store is unavailable.
    pub token: Option<String>,
}

const KEYRING_SERVICE: &str = "sessionglow";

impl Device {
    fn entry(&self) -> Option<keyring::Entry> {
        keyring::Entry::new(KEYRING_SERVICE, &format!("nanoleaf:{}", self.id)).ok()
    }

    /// The auth token: OS credential store first, config file as fallback.
    pub fn token(&self) -> Option<String> {
        self.entry()
            .and_then(|entry| entry.get_password().ok())
            .or_else(|| self.token.clone())
    }

    /// Store the token in the OS credential store, or in the config if there is none.
    pub fn set_token(&mut self, token: &str) {
        let stored = self
            .entry()
            .is_some_and(|entry| entry.set_password(token).is_ok());
        self.token = (!stored).then(|| token.to_owned());
    }

    /// A client for this device. Blocking: not for use on the tokio runtime.
    pub fn client(&self) -> Result<Client, String> {
        let token = self.token().ok_or("this device is not connected yet")?;
        Client::new(&self.address, &token).map_err(|e| e.to_string())
    }

    /// Withdraw the token on the device and remove it from the credential store.
    pub fn forget(&self) {
        if let Ok(client) = self.client() {
            let _ = client.delete_token();
        }
        if let Some(entry) = self.entry() {
            let _ = entry.delete_credential();
        }
    }
}

/// Read a freshly paired device and keep its token. Blocking.
pub fn connect(address: &str, token: &str) -> Result<Device, String> {
    let client = Client::new(address, token).map_err(|e| e.to_string())?;
    let info = Panel::info(&client).map_err(|e| e.to_string())?;
    let mut device = Device {
        id: info.serial_no,
        name: info.name,
        model: info.model,
        address: address.to_owned(),
        enabled: true,
        token: None,
    };
    device.set_token(token);
    Ok(device)
}

/// One sink per group of sessions for the enabled devices. Blocking.
pub fn spawn_all(config: &crate::Config) -> Vec<(Option<String>, NanoleafSink)> {
    let mut panels: Vec<(String, Client)> = config
        .nanoleaf
        .devices
        .iter()
        .filter(|device| device.enabled)
        .filter_map(|device| match device.client() {
            Ok(client) => Some((device.id.clone(), client)),
            Err(e) => {
                eprintln!("nanoleaf: {}: {e}", device.name);
                None
            }
        })
        .collect();
    let journal = crate::config::config_dir().join("restore-nanoleaf");
    sink::recover(&panels, &journal);
    let ids: Vec<String> = panels.iter().map(|(id, _)| id.clone()).collect();
    let mut sinks = Vec::new();
    for (scope, ids) in config.lamp_groups(&ids) {
        let own;
        (own, panels) = panels.into_iter().partition(|(id, _)| ids.contains(id));
        let driver = Driver::new(own, Options::of(&config.hue), config.states.clone())
            .with_journal(journal.clone());
        sinks.push((scope, NanoleafSink::spawn(driver)));
    }
    sinks
}

#[cfg(test)]
mod tests {
    use crate::Config;

    #[test]
    fn devices_load_from_the_config_and_survive_a_round_trip() {
        let text = r#"
            [[nanoleaf.devices]]
            id = "S20221A0042"
            name = "Shapes 1A2B"
            model = "NL42"
            address = "192.168.1.30:16021"
            enabled = true
        "#;
        let config = Config::from_toml(text).unwrap();
        assert_eq!(config.nanoleaf.devices[0].address, "192.168.1.30:16021");
        assert_eq!(config.nanoleaf.devices[0].token, None);
        let saved = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&saved).unwrap(), config);
        // A config written before Nanoleaf existed has no such section.
        assert!(Config::from_toml("").unwrap().nanoleaf.devices.is_empty());
    }
}
