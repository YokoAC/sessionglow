//! WLED output: JSON API client, discovery and the lamp sink. Written from the
//! WLED documentation (kno.wled.ge/interfaces/json-api) and tested against a
//! mock only: not yet tried with a real device.
//!
//! A whole device is one lamp. WLED speaks plain HTTP on the local network and
//! has no key, so there is nothing to pair and nothing secret to store.

pub mod sink;

#[cfg(test)]
pub(crate) mod mock;

use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use sink::{Driver, WledSink, configure, spawn_all};

/// The `[wled]` section of the config file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WledConfig {
    /// Address of each device: IP or host name, with an optional `:port`.
    pub devices: Vec<String>,
    /// Added devices that do not follow the sessions.
    #[serde(default)]
    pub paused: Vec<String>,
}

impl WledConfig {
    /// The devices that follow the sessions.
    pub(crate) fn active(&self) -> Vec<String> {
        let follows = |d: &&String| !self.paused.contains(d);
        self.devices.iter().filter(follows).cloned().collect()
    }
}

/// The parts of `/json/info` we read.
#[derive(Debug, Clone, Deserialize)]
pub struct Info {
    pub name: String,
    pub leds: Leds,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Leds {
    pub count: u32,
    /// Light capabilities; bit 0 is RGB. Missing on old firmware.
    pub lc: Option<u8>,
}

impl Info {
    /// Old firmware does not say: assume colour, as most strips are.
    pub fn color(&self) -> bool {
        self.leds.lc.is_none_or(|lc| lc & 1 != 0)
    }
}

/// A device as the Lamps screen lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Device {
    pub host: String,
    pub name: String,
    pub leds: u32,
    pub color: bool,
    pub on: bool,
    /// Why the device could not be read, if it could not.
    pub error: Option<String>,
}

const BAD_HOST: &str =
    "Enter the device's IP address or host name, for example 192.168.1.50 or wled-desk.local.";

/// The address ends up in a URL: letters, digits, dots and dashes, plus a port.
// shortcut: no IPv6 literals; add bracket parsing when someone needs them.
fn valid_host(host: &str) -> bool {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    !name.is_empty()
        && name.len() <= 253
        && name.chars().all(plain)
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

/// Blocking client for one device. Never create or drop it on the tokio runtime.
#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    base: String,
}

impl Client {
    pub fn new(host: &str) -> Result<Self, String> {
        if !valid_host(host) {
            return Err(BAD_HOST.into());
        }
        crate::hue::ensure_crypto();
        let http = reqwest::blocking::Client::builder()
            .no_proxy() // a device on the local network is never behind the system proxy
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            base: format!("http://{host}"),
        })
    }

    fn get(&self, what: &str) -> Result<Value, String> {
        self.http
            .get(format!("{}/json/{what}", self.base))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .map_err(|e| e.without_url().to_string())
    }

    /// The whole state object: on/off, brightness, preset, every segment.
    pub fn state(&self) -> Result<Value, String> {
        self.get("state")
    }

    pub fn info(&self) -> Result<Info, String> {
        serde_json::from_value(self.get("info")?).map_err(|e| e.to_string())
    }

    /// Send (parts of) a state object.
    pub fn set_state(&self, body: &Value) -> Result<(), String> {
        self.http
            .post(format!("{}/json/state", self.base))
            .json(body)
            .send()
            .and_then(|r| r.error_for_status())
            .map(drop)
            .map_err(|e| e.without_url().to_string())
    }
}

/// Read one device for the Lamps screen. Blocking.
pub fn describe(host: &str) -> Device {
    let read = Client::new(host).and_then(|client| Ok((client.info()?, client.state()?)));
    match read {
        Ok((info, state)) => Device {
            host: host.to_owned(),
            color: info.color(),
            name: info.name,
            leds: info.leds.count,
            on: state["on"] == true,
            error: None,
        },
        Err(e) => Device {
            host: host.to_owned(),
            name: host.to_owned(),
            leds: 0,
            color: false,
            on: false,
            error: Some(e),
        },
    }
}

/// Check that a WLED device answers at `host` and add it to the config.
pub fn add(config: &mut WledConfig, host: &str) -> Result<(), String> {
    let host = host.trim();
    if let Some(error) = describe(host).error {
        return Err(if error == BAD_HOST {
            error
        } else {
            format!("No WLED device answered at {host}: {error}")
        });
    }
    if !config.devices.iter().any(|d| d == host) {
        config.devices.push(host.to_owned());
    }
    Ok(())
}

/// WLED devices that announce `_wled._tcp` on the local network. Blocking, 3 s.
pub fn discover() -> Vec<Device> {
    let mut hosts: Vec<String> = Vec::new();
    let Ok(daemon) = ServiceDaemon::new() else {
        return Vec::new();
    };
    if let Ok(events) = daemon.browse("_wled._tcp.local.") {
        let deadline = Instant::now() + Duration::from_secs(3);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(ServiceEvent::ServiceResolved(service)) => {
                    let ip = service.get_addresses_v4().into_iter().next();
                    if let Some(host) = ip.map(|ip| ip.to_string())
                        && !hosts.contains(&host)
                    {
                        hosts.push(host);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    let _ = daemon.shutdown();
    // Only what really answers like WLED is offered.
    hosts
        .iter()
        .map(|host| describe(host))
        .filter(|device| device.error.is_none())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::mock::MockWled;
    use super::*;

    #[test]
    fn reads_name_led_count_and_capabilities() {
        let mock = MockWled::start();
        let info = mock.client().info().unwrap();
        assert_eq!((info.name.as_str(), info.leds.count), ("Desk strip", 60));
        assert!(info.color());

        let device = describe(&mock.host());
        assert_eq!(device.name, "Desk strip");
        assert!(device.on && device.error.is_none());

        let white: Info =
            serde_json::from_str(r#"{"name":"w","leds":{"count":1,"lc":2}}"#).unwrap();
        assert!(!white.color());
    }

    #[test]
    fn add_checks_the_device_and_rejects_bad_addresses() {
        let mock = MockWled::start();
        let mut config = WledConfig::default();
        add(&mut config, &format!(" {} ", mock.host())).unwrap();
        add(&mut config, &mock.host()).unwrap();
        assert_eq!(config.devices, [mock.host()]);

        for bad in ["", "http://x", "a/b", "host:port", "a b", "x?y=1"] {
            assert_eq!(add(&mut config, bad).unwrap_err(), BAD_HOST, "{bad}");
        }
        let gone = mock::closed_port();
        let error = add(&mut config, &gone).unwrap_err();
        assert!(error.starts_with("No WLED device answered"), "{error}");
        assert_eq!(config.devices.len(), 1);
    }

    #[test]
    fn a_paused_device_is_kept_but_does_not_follow() {
        let old = crate::Config::from_toml("[wled]\ndevices = [\"a\", \"b\"]").unwrap();
        assert_eq!(old.wled.active().len(), 2);
        let config =
            crate::Config::from_toml("[wled]\ndevices = [\"a\", \"b\"]\npaused = [\"a\"]").unwrap();
        assert_eq!(config.wled.active(), ["b"]);
    }

    #[test]
    fn an_unreachable_device_is_listed_with_its_error() {
        let device = describe(&mock::closed_port());
        assert!(device.error.is_some());
        assert_eq!(device.leds, 0);
    }
}
