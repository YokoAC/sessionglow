//! Blocking client for the Nanoleaf OpenAPI, plus pairing and mDNS discovery.
//! The auth token is part of every URL, so no URL is ever logged or put into
//! an error message.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use reqwest::blocking::{RequestBuilder, Response};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sink::Panel;

/// The default OpenAPI port; mDNS reports the real one.
pub const PORT: u16 = 16021;

#[derive(Debug)]
pub enum Error {
    /// Pairing: the device is not in pairing mode (HTTP 403).
    NotPairing,
    /// The device does not know the token (HTTP 401): pair again.
    Unauthorized,
    Network(String),
    Device(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotPairing => write!(f, "the device is not in pairing mode"),
            Error::Unauthorized => write!(
                f,
                "the device no longer accepts SessionGlow; connect it again"
            ),
            Error::Network(e) => write!(f, "cannot reach the device: {e}"),
            Error::Device(e) => write!(f, "device error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

// The structs below keep the shape of the OpenAPI JSON ("Get All Panel Info").

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Info {
    pub name: String,
    #[serde(rename = "serialNo")]
    pub serial_no: String,
    pub model: String,
    pub state: State,
    /// The Wi-Fi Essentials example in the docs has no `effects` block.
    #[serde(default)]
    pub effects: Effects,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct State {
    pub on: Val<bool>,
    pub brightness: Val<u8>,
    #[serde(default)]
    pub hue: Val<u16>,
    #[serde(default)]
    pub sat: Val<u8>,
    #[serde(default)]
    pub ct: Val<u16>,
    /// `effect`, `hs` or `ct`.
    #[serde(rename = "colorMode", default)]
    pub color_mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Val<T> {
    pub value: T,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Effects {
    /// The scene on show, or a reserved name: `*Solid*`, `*Static*`, `*Dynamic*`.
    #[serde(default)]
    pub select: String,
}

/// `ip` or `ip:port` as the `ip:port` the client takes. Addresses only: the
/// value ends up in a URL.
pub fn address(input: &str) -> Option<String> {
    let input = input.trim();
    let socket = input.parse::<SocketAddr>().ok();
    let ip = || input.parse::<IpAddr>().ok();
    socket
        .or_else(|| ip().map(|ip| SocketAddr::new(ip, PORT)))
        .map(|address| address.to_string())
}

fn http() -> Result<reqwest::blocking::Client> {
    crate::hue::ensure_crypto();
    reqwest::blocking::Client::builder()
        .no_proxy() // the token is in the URL, and the device is on the local network
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(network)
}

fn network(e: reqwest::Error) -> Error {
    // `without_url`: the URL holds the token.
    Error::Network(e.without_url().to_string())
}

fn send(request: RequestBuilder) -> Result<Response> {
    let response = request.send().map_err(network)?;
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::UNAUTHORIZED => Err(Error::Unauthorized),
        StatusCode::FORBIDDEN => Err(Error::NotPairing),
        status => Err(Error::Device(format!("HTTP {status}"))),
    }
}

/// One pairing attempt: `POST /api/v1/new`. Returns the auth token, or
/// `NotPairing` until the user opens the 30 second pairing window (power
/// button held for 5 to 7 seconds; in the Nanoleaf app for devices without one).
pub fn pair(address: &str) -> Result<String> {
    pair_at(&format!("http://{address}"))
}

pub(crate) fn pair_at(base: &str) -> Result<String> {
    let reply: Value = send(http()?.post(format!("{base}/api/v1/new")))?
        .json()
        .map_err(|e| Error::Device(e.without_url().to_string()))?;
    reply["auth_token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Device("the device sent no token".into()))
}

pub struct Client {
    http: reqwest::blocking::Client,
    /// `http://ip:port/api/v1/<token>`.
    base: String,
}

impl Client {
    pub fn new(address: &str, token: &str) -> Result<Self> {
        Self::at(&format!("http://{address}"), token)
    }

    pub(crate) fn at(base: &str, token: &str) -> Result<Self> {
        Ok(Self {
            http: http()?,
            base: format!("{base}/api/v1/{token}"),
        })
    }

    fn put(&self, path: &str, body: Option<&Value>) -> Result<()> {
        let request = self
            .http
            .request(Method::PUT, format!("{}{path}", self.base));
        send(match body {
            Some(body) => request.json(body),
            None => request,
        })
        .map(drop)
    }

    /// Make the panels flash so the user can see which device it is.
    pub fn identify(&self) -> Result<()> {
        self.put("/identify", None)
    }

    /// Withdraw this client's token on the device ("Delete User").
    pub fn delete_token(&self) -> Result<()> {
        send(self.http.delete(&self.base)).map(drop)
    }
}

impl Panel for Client {
    fn info(&self) -> Result<Info> {
        send(self.http.get(&self.base))?
            .json()
            .map_err(|e| Error::Device(e.without_url().to_string()))
    }

    fn put_state(&self, body: &Value) -> Result<()> {
        self.put("/state", Some(body))
    }

    fn put_effects(&self, body: &Value) -> Result<()> {
        self.put("/effects", Some(body))
    }
}

/// A device announced on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub name: String,
    /// `ip:port`.
    pub address: String,
    /// The TXT record's `md`, for example `NL42`.
    pub model: Option<String>,
}

/// Listen for `_nanoleafapi._tcp` announcements for `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    const SERVICE: &str = "_nanoleafapi._tcp.local.";
    let mut found: Vec<Found> = Vec::new();
    let Ok(daemon) = ServiceDaemon::new() else {
        return found;
    };
    if let Ok(events) = daemon.browse(SERVICE) {
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(ServiceEvent::ServiceResolved(service)) => {
                    let Some(ip) = service.get_addresses_v4().into_iter().next() else {
                        continue;
                    };
                    let address = format!("{ip}:{}", service.get_port());
                    if found.iter().all(|f| f.address != address) {
                        let name = service.get_fullname().trim_end_matches(SERVICE);
                        found.push(Found {
                            name: name.trim_end_matches('.').to_owned(),
                            address,
                            model: service.get_property_val_str("md").map(str::to_owned),
                        });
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
    use super::super::mock::MockDevice;
    use super::*;
    use serde_json::json;

    #[test]
    fn address_takes_an_ip_with_or_without_port_and_nothing_else() {
        assert_eq!(address(" 192.168.1.30 ").unwrap(), "192.168.1.30:16021");
        assert_eq!(address("192.168.1.30:16022").unwrap(), "192.168.1.30:16022");
        assert_eq!(address("panels.local"), None);
        assert_eq!(address("192.168.1.30/api"), None);
    }

    #[test]
    fn pairing_waits_for_the_power_button() {
        let mock = MockDevice::start();
        assert!(matches!(pair_at(&mock.base()), Err(Error::NotPairing)));
        mock.hold_power_button();
        assert_eq!(pair_at(&mock.base()).unwrap(), MockDevice::TOKEN);
    }

    #[test]
    fn reads_name_model_and_state() {
        let mock = MockDevice::start();
        let info = mock.client().info().unwrap();
        assert_eq!(
            (info.name.as_str(), info.serial_no.as_str()),
            ("Shapes 1A2B", "S20221A0042")
        );
        assert_eq!(info.model, "NL42");
        assert!(info.state.on.value);
        assert_eq!(info.state.brightness.value, 70);
        assert_eq!(info.state.color_mode, "effect");
        assert_eq!(info.effects.select, "Northern Lights");
    }

    #[test]
    fn a_state_change_and_identify_reach_the_device() {
        let mock = MockDevice::start();
        let client = mock.client();
        let body = json!({ "brightness": { "value": 42, "duration": 1 }, "hue": { "value": 120 } });
        client.put_state(&body).unwrap();
        client.identify().unwrap();
        let info = client.info().unwrap();
        assert_eq!(info.state.brightness.value, 42);
        assert_eq!(
            (info.state.hue.value, info.state.color_mode.as_str()),
            (120, "hs")
        );
        assert_eq!(info.effects.select, "*Solid*");
        assert_eq!(
            mock.calls(),
            [
                ("state".to_owned(), body),
                ("identify".to_owned(), Value::Null)
            ]
        );
    }

    #[test]
    fn an_unknown_scene_is_a_device_error() {
        let mock = MockDevice::start();
        let unknown = mock.client().put_effects(&json!({ "select": "Nope" }));
        assert!(matches!(unknown, Err(Error::Device(_))));
    }

    #[test]
    fn a_wrong_token_is_unauthorized_and_never_echoed() {
        let mock = MockDevice::start();
        let client = Client::at(&mock.base(), "wrong-token").unwrap();
        let error = client.info().unwrap_err();
        assert!(matches!(error, Error::Unauthorized));
        assert!(!error.to_string().contains("wrong-token"));
        let put = client.put_state(&json!({ "on": { "value": true } }));
        assert!(matches!(put, Err(Error::Unauthorized)));
        assert!(mock.calls().is_empty());
    }
}
