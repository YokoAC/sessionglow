//! IKEA lamps through the Dirigera hub on the local network (SPEC section 7b).
//!
//! Unofficial interface, see `client`. The lamp logic, the sink thread and
//! the restore journal are the Hue ones (`hue::sink`); this module adds the
//! hub client that translates for them, pairing, discovery and its config.

pub mod client;
pub mod color;

#[cfg(test)]
pub(crate) mod mock;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

pub use client::{DirigeraClient, Pairing};

use crate::Config;
use crate::config::{HueConfig, config_dir};
use crate::hue::discovery::Found;
use crate::hue::sink::{Driver, HueSink, recover};

/// The `[dirigera]` section. Brightness limit and "leave switched-off lamps
/// off" are the ones under `[hue]`: they are the user's rules for all lamps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirigeraConfig {
    pub host: Option<String>,
    pub lights: Vec<String>,
    /// Only written when the OS credential store is unavailable.
    pub token: Option<String>,
}

const KEYRING_SERVICE: &str = "sessionglow";
// shortcut: one hub per user, so one fixed account; key it by hub id when
// several hubs are to be supported.
const KEYRING_ACCOUNT: &str = "dirigera";

/// The hub certificate pinned at pairing (DER).
pub fn cert_path() -> PathBuf {
    config_dir().join("dirigera.der")
}

pub fn paired(config: &Config) -> bool {
    config.dirigera.host.is_some() && cert_path().exists()
}

/// Store the access token in the OS credential store, or in the config if
/// there is none. Returns true when the credential store took it.
pub fn set_token(config: &mut Config, token: &str) -> bool {
    let stored = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .and_then(|entry| entry.set_password(token))
        .is_ok();
    config.dirigera.token = (!stored).then(|| token.to_owned());
    stored
}

/// Forget the hub: its token, certificate and lamp selection.
pub fn disconnect(config: &mut Config) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT) {
        let _ = entry.delete_credential();
    }
    let _ = std::fs::remove_file(cert_path());
    config.dirigera = DirigeraConfig::default();
}

/// A client for the paired hub. Blocking: not for use on the tokio runtime.
pub fn client(config: &Config) -> Result<DirigeraClient, String> {
    let not_paired = "no Dirigera hub is connected yet";
    let host = config.dirigera.host.as_deref().ok_or(not_paired)?;
    let token = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .and_then(|entry| entry.get_password())
        .ok()
        .or_else(|| config.dirigera.token.clone())
        .ok_or(not_paired)?;
    let certificate = std::fs::read(cert_path()).map_err(|_| not_paired)?;
    DirigeraClient::new(host, &token, certificate).map_err(|e| e.to_string())
}

/// One lamp sink per group of sessions for the selected IKEA lamps, all sharing
/// one hub client. Empty when no lamp is selected. Blocking.
pub fn spawn_all(config: &Config) -> Result<Vec<(Option<String>, HueSink)>, String> {
    let groups = config.lamp_groups(&config.dirigera.lights);
    let journal = config_dir().join("restore-dirigera");
    let leftovers = std::fs::read_dir(&journal).is_ok_and(|mut dir| dir.next().is_some());
    if groups.is_empty() && !leftovers {
        return Ok(Vec::new());
    }
    let hub = Arc::new(client(config)?);
    recover(&hub, &journal);
    Ok(groups
        .into_iter()
        .map(|(scope, lights)| {
            let rules = HueConfig {
                lights,
                ..config.hue.clone()
            };
            let driver = Driver::new(hub.clone(), rules, config.states.clone())
                .with_journal(journal.clone());
            (scope, HueSink::spawn(driver))
        })
        .collect())
}

/// Hubs announcing `_ihsp._tcp` on the local network within `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    let mut found = Vec::new();
    let Ok(daemon) = ServiceDaemon::new() else {
        return found;
    };
    if let Ok(events) = daemon.browse("_ihsp._tcp.local.") {
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(ServiceEvent::ServiceResolved(service)) => {
                    let Some(ip) = service.get_addresses_v4().into_iter().next() else {
                        continue;
                    };
                    let name = service.get_hostname().trim_end_matches('.');
                    let hub = Found {
                        id: Some(name.trim_end_matches(".local").to_owned()),
                        host: ip.to_string(),
                    };
                    if !found.contains(&hub) {
                        found.push(hub);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    let _ = daemon.shutdown();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_configs_load_and_the_section_round_trips() {
        assert_eq!(
            Config::from_toml("[hue]\nlights = [\"a\"]")
                .unwrap()
                .dirigera,
            DirigeraConfig::default()
        );
        let text = "[dirigera]\nhost = \"192.168.1.30\"\nlights = [\"x_1\"]";
        let config = Config::from_toml(text).unwrap();
        assert_eq!(config.dirigera.lights, ["x_1"]);
        let again = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::from_toml(&again).unwrap(), config);
    }
}
