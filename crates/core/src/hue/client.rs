//! Blocking CLIP v2 client. TLS trust is a pinned bridge certificate: the
//! certificate seen at pairing (when the user pressed the link button) is the
//! only one accepted afterwards.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, Response};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// Minimum gap between light commands: about 10 per second (SPEC section 7).
const COMMAND_GAP: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub enum HueError {
    /// Pairing: the link button on the bridge has not been pressed yet.
    LinkButtonNotPressed,
    /// The bridge presented a different certificate than the pinned one.
    CertificateChanged,
    Network(String),
    Bridge(String),
}

impl fmt::Display for HueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HueError::LinkButtonNotPressed => write!(f, "link button not pressed"),
            HueError::CertificateChanged => write!(
                f,
                "the bridge certificate differs from the one pinned at pairing; pair again if \
                 the bridge was replaced or reset"
            ),
            HueError::Network(e) => write!(f, "cannot reach the bridge: {e}"),
            HueError::Bridge(e) => write!(f, "bridge error: {e}"),
        }
    }
}

impl std::error::Error for HueError {}

pub type Result<T> = std::result::Result<T, HueError>;

// The structs below keep the shape of the CLIP v2 JSON.

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Light {
    pub id: String,
    /// The device this light belongs to; rooms list devices, identify targets them.
    pub owner: Ref,
    pub metadata: Metadata,
    pub on: On,
    pub dimming: Option<Dimming>,
    /// Absent on white-only lamps.
    pub color: Option<Color>,
    pub color_temperature: Option<ColorTemperature>,
}

impl Light {
    pub fn supports_color(&self) -> bool {
        self.color.is_some()
    }

    /// Can show a state at all: by brightness, if not by colour.
    pub fn dimmable(&self) -> bool {
        self.dimming.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Ref {
    pub rid: String,
    pub rtype: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Metadata {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct On {
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Dimming {
    pub brightness: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Color {
    pub xy: Xy,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Xy {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ColorTemperature {
    /// Null while the lamp shows a colour outside the white spectrum.
    pub mirek: Option<u16>,
}

#[derive(Deserialize)]
struct RawGroup {
    metadata: Metadata,
    children: Vec<Ref>,
}

/// A room or zone with the ids of its lights.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub is_zone: bool,
    pub lights: Vec<String>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    errors: Vec<ApiError>,
    #[serde(default = "Vec::new")]
    data: Vec<T>,
}

#[derive(Deserialize)]
struct ApiError {
    description: String,
}

/// What the lamp sink needs from a bridge; lets tests drive the sink without HTTP.
pub trait Bridge: Send {
    fn light(&self, id: &str) -> Result<Light>;
    fn put_light(&self, id: &str, body: &Value) -> Result<()>;
}

impl<B: Bridge + Sync> Bridge for Arc<B> {
    fn light(&self, id: &str) -> Result<Light> {
        (**self).light(id)
    }
    fn put_light(&self, id: &str, body: &Value) -> Result<()> {
        (**self).put_light(id, body)
    }
}

pub struct HueClient {
    http: Client,
    base: String,
    key: String,
    last_command: Mutex<Option<Instant>>,
}

impl HueClient {
    /// Connect to a paired bridge, trusting only `pinned_cert` (DER).
    pub fn new(host: &str, key: &str, pinned_cert: Vec<u8>) -> Result<Self> {
        let (http, _) = pinned_http(Some(pinned_cert))?;
        Ok(Self::with_http(http, format!("https://{host}"), key))
    }

    pub(crate) fn with_http(http: Client, base: String, key: &str) -> Self {
        Self {
            http,
            base,
            key: key.to_owned(),
            last_command: Mutex::new(None),
        }
    }

    fn get<T: DeserializeOwned>(&self, resource: &str) -> Result<Vec<T>> {
        let url = format!("{}/clip/v2/resource/{resource}", self.base);
        let response = self.http.get(url).header(KEY_HEADER, &self.key).send();
        parse(response.map_err(network)?)
    }

    fn put(&self, resource: &str, body: &Value) -> Result<()> {
        self.throttle();
        let url = format!("{}/clip/v2/resource/{resource}", self.base);
        let request = self.http.put(url).header(KEY_HEADER, &self.key).json(body);
        parse::<Value>(request.send().map_err(network)?).map(drop)
    }

    /// Keep commands at least `COMMAND_GAP` apart; the bridge drops them otherwise.
    fn throttle(&self) {
        let mut last = self.last_command.lock().unwrap();
        if let Some(wait) = last.and_then(|t| COMMAND_GAP.checked_sub(t.elapsed())) {
            std::thread::sleep(wait);
        }
        *last = Some(Instant::now());
    }

    pub fn lights(&self) -> Result<Vec<Light>> {
        self.get("light")
    }

    /// Rooms, then zones. Rooms list devices, zones list lights; both are
    /// resolved to light ids here.
    pub fn groups(&self, lights: &[Light]) -> Result<Vec<Group>> {
        let resolve = |raw: RawGroup, is_zone| Group {
            name: raw.metadata.name,
            is_zone,
            lights: lights
                .iter()
                .filter(|l| {
                    raw.children
                        .iter()
                        .any(|c| c.rid == l.id || c.rid == l.owner.rid)
                })
                .map(|l| l.id.clone())
                .collect(),
        };
        let rooms = self.get::<RawGroup>("room")?;
        let zones = self.get::<RawGroup>("zone")?;
        Ok(rooms
            .into_iter()
            .map(|r| resolve(r, false))
            .chain(zones.into_iter().map(|z| resolve(z, true)))
            .collect())
    }

    /// Make the lamp blink so the user can see which one it is.
    pub fn identify(&self, light: &Light) -> Result<()> {
        self.put(
            &format!("device/{}", light.owner.rid),
            &json!({ "identify": { "action": "identify" } }),
        )
    }
}

impl Bridge for HueClient {
    fn light(&self, id: &str) -> Result<Light> {
        self.get(&format!("light/{id}"))?
            .into_iter()
            .next()
            .ok_or_else(|| HueError::Bridge(format!("light {id} not found")))
    }

    fn put_light(&self, id: &str, body: &Value) -> Result<()> {
        self.put(&format!("light/{id}"), body)
    }
}

const KEY_HEADER: &str = "hue-application-key";

fn parse<T: DeserializeOwned>(response: Response) -> Result<Vec<T>> {
    let status = response.status();
    let envelope: Envelope<T> = response
        .json()
        .map_err(|e| HueError::Bridge(format!("HTTP {status}: {e}")))?;
    if !status.is_success() || !envelope.errors.is_empty() {
        let descriptions: Vec<_> = envelope.errors.into_iter().map(|e| e.description).collect();
        return Err(HueError::Bridge(format!(
            "HTTP {status}: {}",
            descriptions.join("; ")
        )));
    }
    Ok(envelope.data)
}

pub(crate) fn network(e: reqwest::Error) -> HueError {
    // A pin mismatch surfaces as a TLS error somewhere in the source chain.
    let mut source: Option<&dyn std::error::Error> = Some(&e);
    while let Some(err) = source {
        if err.to_string().contains("ApplicationVerificationFailure") {
            return HueError::CertificateChanged;
        }
        source = err.source();
    }
    // `without_url`: the message must not echo request details.
    HueError::Network(e.without_url().to_string())
}

/// Pairing with a bridge that has no key yet (SPEC section 7).
pub struct Pairing {
    http: Client,
    base: String,
    seen: Seen,
}

impl Pairing {
    /// Trust on first use: the certificate the bridge presents now is recorded
    /// and becomes the pin once pairing succeeds.
    pub fn new(host: &str) -> Result<Self> {
        let (http, seen) = pinned_http(None)?;
        Ok(Self::with_http(http, format!("https://{host}"), seen))
    }

    pub(crate) fn with_http(http: Client, base: String, seen: Seen) -> Self {
        Self { http, base, seen }
    }

    /// One pairing attempt. Returns the application key, or
    /// `LinkButtonNotPressed` until the user presses the button.
    pub fn try_pair(&self, device: &str) -> Result<String> {
        // The bridge limits the name to 20 + '#' + 19 characters.
        let device: String = device.chars().take(19).collect();
        let body =
            json!({ "devicetype": format!("sessionglow#{device}"), "generateclientkey": true });
        let response = self
            .http
            .post(format!("{}/api", self.base))
            .json(&body)
            .send();
        let reply: Vec<Value> = response
            .map_err(network)?
            .json()
            .map_err(|e| HueError::Bridge(e.to_string()))?;
        let first = reply.first().unwrap_or(&Value::Null);
        if let Some(key) = first["success"]["username"].as_str() {
            return Ok(key.to_owned());
        }
        if first["error"]["type"] == 101 {
            return Err(HueError::LinkButtonNotPressed);
        }
        let description = first["error"]["description"].as_str();
        Err(HueError::Bridge(
            description.unwrap_or("unexpected pairing reply").to_owned(),
        ))
    }

    /// The bridge id, used as the credential store account name.
    pub fn bridge_id(&self) -> Result<String> {
        let response = self.http.get(format!("{}/api/0/config", self.base)).send();
        let config: Value = response
            .map_err(network)?
            .json()
            .map_err(|e| HueError::Bridge(e.to_string()))?;
        config["bridgeid"]
            .as_str()
            .map(str::to_lowercase)
            .ok_or_else(|| HueError::Bridge("bridge did not report its id".into()))
    }

    /// The certificate (DER) the bridge presented, to be pinned.
    pub fn certificate(&self) -> Option<Vec<u8>> {
        self.seen.lock().unwrap().clone()
    }
}

pub(crate) type Seen = Arc<Mutex<Option<Vec<u8>>>>;

/// Accepts exactly one certificate (`expected`), or any while pairing
/// (`expected` is `None`) and records what it saw. The handshake signature is
/// always verified, so the peer must hold the certificate's private key.
#[derive(Debug)]
struct PinVerifier {
    expected: Option<Vec<u8>>,
    seen: Seen,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if let Some(expected) = &self.expected
            && expected.as_slice() != end_entity.as_ref()
        {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        *self.seen.lock().unwrap() = Some(end_entity.to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(crate) fn pinned_http(expected: Option<Vec<u8>>) -> Result<(Client, Seen)> {
    let provider = Arc::new(crate::hue::provider());
    let seen = Seen::default();
    let verifier = PinVerifier {
        expected,
        seen: seen.clone(),
        provider: provider.clone(),
    };
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| HueError::Network(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let http = Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| HueError::Network(e.to_string()))?;
    Ok((http, seen))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hue::mock::MockBridge;

    fn verifier(expected: Option<&[u8]>) -> PinVerifier {
        PinVerifier {
            expected: expected.map(<[u8]>::to_vec),
            seen: Seen::default(),
            provider: Arc::new(crate::hue::provider()),
        }
    }

    fn check(v: &PinVerifier, cert: &[u8]) -> bool {
        let name = ServerName::try_from("192.168.1.2").unwrap();
        let cert = CertificateDer::from(cert.to_vec());
        v.verify_server_cert(&cert, &[], &name, &[], UnixTime::now())
            .is_ok()
    }

    #[test]
    fn pin_accepts_only_the_pinned_certificate() {
        let v = verifier(Some(b"bridge cert"));
        assert!(check(&v, b"bridge cert"));
        assert!(!check(&v, b"another cert"));
    }

    #[test]
    fn pairing_mode_records_the_certificate() {
        let v = verifier(None);
        assert!(check(&v, b"first seen"));
        assert_eq!(v.seen.lock().unwrap().as_deref(), Some(&b"first seen"[..]));
    }

    #[test]
    fn lists_lights_and_groups() {
        let mock = MockBridge::start();
        let client = mock.client();
        let lights = client.lights().unwrap();
        let names: Vec<_> = lights.iter().map(|l| l.metadata.name.as_str()).collect();
        assert_eq!(names, ["Desk lamp", "Shelf strip", "Ceiling white"]);
        assert!(lights[0].supports_color());
        assert!(!lights[2].supports_color());

        let groups = client.groups(&lights).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(
            (groups[0].name.as_str(), groups[0].is_zone),
            ("Office", false)
        );
        assert_eq!(groups[0].lights, ["light-desk", "light-white"]);
        assert_eq!(
            (groups[1].name.as_str(), groups[1].is_zone),
            ("Coding", true)
        );
        assert_eq!(groups[1].lights, ["light-desk", "light-shelf"]);
    }

    #[test]
    fn wrong_key_is_reported_as_bridge_error() {
        let mock = MockBridge::start();
        let client = HueClient::with_http(MockBridge::http(), mock.base(), "wrong");
        assert!(matches!(client.lights(), Err(HueError::Bridge(_))));
    }

    #[test]
    fn put_and_identify_reach_the_bridge() {
        let mock = MockBridge::start();
        let client = mock.client();
        let body = json!({ "on": { "on": true }, "dimming": { "brightness": 42.0 } });
        client.put_light("light-desk", &body).unwrap();
        let desk = client.light("light-desk").unwrap();
        assert_eq!(desk.dimming.as_ref().unwrap().brightness, 42.0);
        client.identify(&desk).unwrap();
        assert_eq!(
            mock.puts(),
            [
                ("light/light-desk".to_owned(), body),
                (
                    "device/device-desk".to_owned(),
                    json!({ "identify": { "action": "identify" } })
                ),
            ]
        );
        assert!(matches!(client.light("nope"), Err(HueError::Bridge(_))));
    }

    #[test]
    fn commands_are_spaced_out() {
        let mock = MockBridge::start();
        let client = mock.client();
        let start = Instant::now();
        for _ in 0..4 {
            client.put_light("light-desk", &json!({})).unwrap();
        }
        // Four commands: three gaps.
        assert!(start.elapsed() >= COMMAND_GAP * 3);
    }

    #[test]
    fn pairing_waits_for_the_link_button() {
        let mock = MockBridge::start();
        let pairing = Pairing::with_http(MockBridge::http(), mock.base(), Seen::default());
        assert!(matches!(
            pairing.try_pair("my-very-long-computer-name-indeed"),
            Err(HueError::LinkButtonNotPressed)
        ));
        mock.press_link_button();
        assert_eq!(pairing.try_pair("pc").unwrap(), MockBridge::KEY);
        assert_eq!(pairing.bridge_id().unwrap(), "001788fffe123456");
    }
}
