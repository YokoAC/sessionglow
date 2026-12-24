//! Blocking client for the Dirigera hub's local HTTPS interface (port 8443).
//!
//! IKEA publishes no documentation for it: paths and shapes follow the
//! community libraries lpgera/dirigera and Leggin/dirigera as read on
//! 2026-12-22. Not yet tried with a real hub.
//!
//! TLS trust is the Hue rule: the certificate the hub presents at pairing
//! (when the user presses its action button) is pinned, and only that one is
//! accepted afterwards. The lamp logic is the shared `hue::sink::Driver`; this
//! client translates its commands (`impl Bridge`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Map, Value, json};

use super::color::{hs_to_xy, xy_to_hs};
use crate::hue::client::{
    Bridge, Color, ColorTemperature, Dimming, HueError, Light, Metadata, On, Ref, Result, Seen, Xy,
    network, pinned_http,
};

/// Minimum gap between commands. No limit is documented; hubs are reported
/// to become unstable under heavy traffic, so stay well below the Hue rate.
const COMMAND_GAP: Duration = Duration::from_millis(150);

fn base(host: &str) -> String {
    format!("https://{host}:8443/v1")
}

/// Hub ids end in `_1`. The shared driver's restore journal takes letters,
/// digits and `-` only, so the driver sees `--` in place of `_`.
fn safe(id: &str) -> String {
    id.replace('_', "--")
}

fn real(id: &str) -> String {
    id.replace("--", "_")
}

fn mirek(kelvin: f64) -> Option<u16> {
    (kelvin > 0.0).then(|| (1_000_000.0 / kelvin).round() as u16)
}

/// A hub device as the driver's `Light`; `None` for anything but a light.
fn to_light(device: &Value) -> Option<Light> {
    if device["type"] != "light" {
        return None;
    }
    let id = safe(device["id"].as_str()?);
    let attributes = &device["attributes"];
    let can = |name: &str| {
        let list = device["capabilities"]["canReceive"].as_array();
        list.is_some_and(|list| list.iter().any(|c| c == name))
    };
    let number = |name: &str| attributes[name].as_f64();
    Some(Light {
        owner: Ref {
            rid: id.clone(),
            rtype: "device".into(),
        },
        id,
        metadata: Metadata {
            name: attributes["customName"].as_str().unwrap_or("Lamp").into(),
        },
        on: On {
            on: attributes["isOn"].as_bool().unwrap_or(false),
        },
        dimming: can("lightLevel").then(|| Dimming {
            brightness: number("lightLevel").unwrap_or(100.0),
        }),
        color: can("colorHue").then(|| {
            let (x, y) = hs_to_xy(
                number("colorHue").unwrap_or(0.0),
                number("colorSaturation").unwrap_or(0.0),
            );
            Color { xy: Xy { x, y } }
        }),
        color_temperature: can("colorTemperature").then(|| ColorTemperature {
            // In colour mode the white tone is stale: restore the colour instead.
            mirek: (attributes["colorMode"] != "color")
                .then(|| number("colorTemperature").and_then(mirek))
                .flatten(),
        }),
    })
}

/// What the client remembers of a lamp between calls.
#[derive(Default)]
struct Memory {
    /// Attributes as they were when the driver took its snapshot, so a
    /// restore sends the hub's own numbers back, not converted ones.
    original: Value,
    /// Attributes as last sent or seen: unchanged ones are not sent again.
    sent: Map<String, Value>,
}

pub struct DirigeraClient {
    http: Client,
    base: String,
    token: String,
    last_command: Mutex<Option<Instant>>,
    memory: Mutex<HashMap<String, Memory>>,
}

impl DirigeraClient {
    /// Connect to a paired hub, trusting only `pinned_cert` (DER).
    pub fn new(host: &str, token: &str, pinned_cert: Vec<u8>) -> Result<Self> {
        let (http, _) = pinned_http(Some(pinned_cert))?;
        Ok(Self::with_http(http, base(host), token))
    }

    pub(crate) fn with_http(http: Client, base: String, token: &str) -> Self {
        Self {
            http,
            base,
            token: token.to_owned(),
            last_command: Mutex::new(None),
            memory: Mutex::default(),
        }
    }

    fn send(&self, request: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        let once = || request(&self.http).bearer_auth(&self.token).send();
        // The hub closes idle connections after about 5 s; a request sent
        // just then fails, so a network error gets one more try.
        let response = once().or_else(|_| once()).map_err(network)?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 | 403 => Err(HueError::Bridge(
                "the hub did not accept the access token; connect the hub again".into(),
            )),
            404 => Err(HueError::Bridge("the hub does not know this lamp".into())),
            status => Err(HueError::Bridge(format!("HTTP {status}"))),
        }
    }

    fn device(&self, id: &str) -> Result<Value> {
        let url = format!("{}/devices/{id}", self.base);
        let response = self.send(|http| http.get(&url))?;
        response.json().map_err(|e| HueError::Bridge(e.to_string()))
    }

    /// All lights the hub knows, in its order. Ids are the hub's own.
    pub fn lights(&self) -> Result<Vec<Light>> {
        let url = format!("{}/devices", self.base);
        let devices: Vec<Value> = self
            .send(|http| http.get(&url))?
            .json()
            .map_err(|e| HueError::Bridge(e.to_string()))?;
        let lights = devices.iter().filter_map(to_light);
        Ok(lights
            .map(|light| Light {
                id: real(&light.id),
                ..light
            })
            .collect())
    }

    /// One attribute group per request: the hub rejects most combinations.
    fn patch(
        &self,
        id: &str,
        attributes: &Map<String, Value>,
        transition: Option<u64>,
    ) -> Result<()> {
        let mut change = json!({ "attributes": attributes });
        // The libraries never send a transition time with on/off.
        if let Some(ms) = transition.filter(|_| !attributes.contains_key("isOn")) {
            change["transitionTime"] = json!(ms);
        }
        let body = json!([change]);
        let url = format!("{}/devices/{id}", self.base);
        self.throttle();
        self.send(|http| http.patch(&url).json(&body)).map(drop)
    }

    fn throttle(&self) {
        let mut last = self.last_command.lock().unwrap();
        if let Some(wait) = last.and_then(|t| COMMAND_GAP.checked_sub(t.elapsed())) {
            std::thread::sleep(wait);
        }
        *last = Some(Instant::now());
    }
}

/// The driver's light command as the hub's attribute groups, in sending order.
fn groups(body: &Value, original: &Value) -> Vec<Map<String, Value>> {
    let group = |value: Value| value.as_object().cloned().unwrap_or_default();
    let mut groups = Vec::new();
    let on = body["on"]["on"].as_bool();
    // Colour and level only take while the lamp is on.
    if on == Some(true) {
        groups.push(group(json!({ "isOn": true })));
    }
    // A value that is the snapshot's own, converted, goes back as the hub
    // gave it; anything else is converted.
    let xy = &body["color"]["xy"];
    if let (Some(x), Some(y)) = (xy["x"].as_f64(), xy["y"].as_f64()) {
        let (hue, saturation) = (&original["colorHue"], &original["colorSaturation"]);
        let same =
            (hue.as_f64().zip(saturation.as_f64())).is_some_and(|(h, s)| hs_to_xy(h, s) == (x, y));
        let (hue, saturation) = if same {
            (hue.clone(), saturation.clone())
        } else {
            let (h, s) = xy_to_hs(x, y);
            (json!(h), json!(s))
        };
        groups.push(group(
            json!({ "colorHue": hue, "colorSaturation": saturation }),
        ));
    } else if let Some(wanted) = body["color_temperature"]["mirek"].as_u64() {
        let was = &original["colorTemperature"];
        let same = was.as_f64().and_then(mirek).map(u64::from) == Some(wanted);
        let kelvin = if same {
            was.clone()
        } else {
            json!(1_000_000 / wanted.max(1))
        };
        groups.push(group(json!({ "colorTemperature": kelvin })));
    }
    if let Some(brightness) = body["dimming"]["brightness"].as_f64() {
        let level = brightness.round().clamp(1.0, 100.0) as u64;
        groups.push(group(json!({ "lightLevel": level })));
    }
    if on == Some(false) {
        groups.push(group(json!({ "isOn": false })));
    }
    groups
}

impl Bridge for DirigeraClient {
    /// The driver calls this once per takeover: it is the restore snapshot.
    fn light(&self, id: &str) -> Result<Light> {
        let id = real(id);
        let device = self.device(&id)?;
        let light =
            to_light(&device).ok_or_else(|| HueError::Bridge(format!("{id} is not a light")))?;
        let original = device["attributes"].clone();
        // What the lamp shows now need not be sent again; of colour and
        // white tone only the one in use is current.
        let shown: &[&str] = match to_light(&device).and_then(|l| l.color_temperature?.mirek) {
            Some(_) => &["colorTemperature"],
            None => &["colorHue", "colorSaturation"],
        };
        let sent = ["isOn", "lightLevel"]
            .iter()
            .chain(shown)
            .copied()
            .filter_map(|key| Some((key.to_owned(), original.get(key)?.clone())))
            .collect();
        let memory = Memory { original, sent };
        self.memory.lock().unwrap().insert(id, memory);
        Ok(light)
    }

    fn put_light(&self, id: &str, body: &Value) -> Result<()> {
        let id = real(id);
        let transition = body["dynamics"]["duration"].as_u64();
        let mut all = self.memory.lock().unwrap();
        let memory = all.entry(id.clone()).or_default();
        let mut groups = groups(body, &memory.original);
        let is_new = |memory: &Memory, group: &Map<String, Value>| {
            group
                .iter()
                .any(|(key, value)| memory.sent.get(key) != Some(value))
        };
        groups.retain(|group| is_new(memory, group));
        // A lamp we switched off (blink) must be on to take colour or level.
        let off = memory.sent.get("isOn") == Some(&Value::Bool(false));
        let first_is_setting = groups.first().is_some_and(|g| !g.contains_key("isOn"));
        if off && first_is_setting {
            groups.insert(
                0,
                json!({ "isOn": true })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        for group in groups {
            self.patch(&id, &group, transition)?;
            // Colour and white tone replace each other on the lamp.
            if group.contains_key("colorHue") {
                memory.sent.remove("colorTemperature");
            } else if group.contains_key("colorTemperature") {
                memory.sent.remove("colorHue");
            }
            memory.sent.extend(group);
        }
        Ok(())
    }
}

/// Pairing with a hub (PKCE): ask for a code, wait for the action button,
/// trade the code for an access token.
pub struct Pairing {
    http: Client,
    base: String,
    seen: Seen,
    code: String,
    verifier: String,
}

impl Pairing {
    /// Trust on first use: the certificate the hub presents now is recorded
    /// and becomes the pin once pairing succeeds.
    pub fn start(host: &str) -> Result<Self> {
        let (http, seen) = pinned_http(None)?;
        Self::start_with(http, base(host), seen)
    }

    pub(crate) fn start_with(http: Client, base: String, seen: Seen) -> Result<Self> {
        let provider = crate::hue::provider();
        let mut random = [0u8; 96];
        provider
            .secure_random
            .fill(&mut random)
            .map_err(|_| HueError::Network("no random numbers available".into()))?;
        let verifier = base64url(&random);
        let url = format!(
            "{base}/oauth/authorize?audience=homesmart.local&response_type=code\
             &code_challenge={}&code_challenge_method=S256",
            challenge(&verifier)
        );
        let response = http.get(url).send().map_err(network)?;
        let status = response.status();
        let reply: Value = response
            .json()
            .map_err(|e| HueError::Bridge(format!("HTTP {status}: {e}")))?;
        let code = reply["code"].as_str().ok_or_else(|| {
            HueError::Bridge(format!("HTTP {status}: the hub did not start pairing"))
        })?;
        Ok(Self {
            http,
            base,
            seen,
            code: code.to_owned(),
            verifier,
        })
    }

    /// One attempt. Returns the access token, or `LinkButtonNotPressed`
    /// until the user presses the action button.
    pub fn try_token(&self, device: &str) -> Result<String> {
        let form = [
            ("code", self.code.as_str()),
            ("name", device),
            ("grant_type", "authorization_code"),
            ("code_verifier", self.verifier.as_str()),
        ]
        .map(|(key, value)| format!("{key}={}", percent(value)))
        .join("&");
        let response = self
            .http
            .post(format!("{}/oauth/token", self.base))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .map_err(network)?;
        // What the hub answers before the press is not documented: any
        // refusal counts as "not pressed yet" and the caller's countdown ends it.
        if !response.status().is_success() {
            return Err(HueError::LinkButtonNotPressed);
        }
        let reply: Value = response
            .json()
            .map_err(|e| HueError::Bridge(e.to_string()))?;
        let token = reply["access_token"].as_str();
        token
            .map(str::to_owned)
            .ok_or_else(|| HueError::Bridge("the hub sent no access token".into()))
    }

    /// The certificate (DER) the hub presented, to be pinned.
    pub fn certificate(&self) -> Option<Vec<u8>> {
        self.seen.lock().unwrap().clone()
    }
}

/// The PKCE challenge: SHA-256 of the verifier, base64url without padding.
pub(crate) fn challenge(verifier: &str) -> String {
    // rustls' ring provider already carries SHA-256: no extra dependency.
    let suite = rustls::crypto::ring::cipher_suite::TLS13_AES_128_GCM_SHA256;
    let sha256 = suite.tls13().expect("a TLS 1.3 suite").common.hash_provider;
    base64url(sha256.hash(verifier.as_bytes()).as_ref())
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            text.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    text
}

fn percent(value: &str) -> String {
    let mut text = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            text.push(byte as char);
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Effect, HueConfig, States};
    use crate::dirigera::mock::MockHub;
    use crate::hue::sink::{Driver, recover};
    use crate::session::State;

    const DESK: &str = "0a1b2c3d-1111-4eeb-99c2-aaaaaaaaaaaa_1";
    const WINDOW: &str = "0a1b2c3d-2222-4eeb-99c2-bbbbbbbbbbbb_1";
    const WHITE: &str = "0a1b2c3d-3333-4eeb-99c2-cccccccccccc_1";

    fn driver(mock: &MockHub, lights: &[&str]) -> Driver<DirigeraClient> {
        let hue = HueConfig {
            lights: lights.iter().map(|id| (*id).to_owned()).collect(),
            ..Default::default()
        };
        Driver::new(mock.client(), hue, States::default())
    }

    #[test]
    fn encodings_match_the_standards() {
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(percent("my pc&x=1"), "my%20pc%26x%3D1");
    }

    #[test]
    fn pairing_waits_for_the_action_button() {
        let mock = MockHub::start();
        let pairing = Pairing::start_with(MockHub::http(), mock.base(), Seen::default()).unwrap();
        assert_eq!(pairing.verifier.len(), 128);
        assert!(matches!(
            pairing.try_token("my pc"),
            Err(HueError::LinkButtonNotPressed)
        ));
        mock.press_button();
        // The mock checks the verifier against the challenge, like the hub.
        assert_eq!(pairing.try_token("my pc").unwrap(), MockHub::TOKEN);
    }

    #[test]
    fn lists_lights_with_names_and_colour_capability() {
        let mock = MockHub::start();
        let lights = mock.client().lights().unwrap();
        let seen: Vec<_> = lights
            .iter()
            .map(|l| {
                (
                    l.id.as_str(),
                    l.metadata.name.as_str(),
                    l.supports_color(),
                    l.on.on,
                )
            })
            .collect();
        // The plug is not a light and is left out.
        assert_eq!(
            seen,
            [
                (DESK, "Bookshelf bulb", true, true),
                (WINDOW, "Window lamp", false, false),
                (WHITE, "Hallway white", false, true),
            ]
        );
    }

    #[test]
    fn a_wrong_token_is_reported() {
        let mock = MockHub::start();
        let client = DirigeraClient::with_http(MockHub::http(), mock.base(), "wrong");
        let error = client.lights().unwrap_err().to_string();
        assert!(error.contains("access token"), "{error}");
        assert!(client.light(DESK).is_err());
        assert!(mock.patches().is_empty());
    }

    #[test]
    fn a_state_is_shown_and_the_lamp_restored_exactly() {
        let mock = MockHub::start();
        let before = mock.attributes(DESK);
        let mut d = driver(&mock, &[DESK, WINDOW]);
        d.apply(State::Working);
        // The lamp is on already: colour, then level (capped at 60 %), one
        // group per request. The switched-off window lamp is left alone.
        assert_eq!(
            mock.patches(),
            [
                (
                    DESK.to_owned(),
                    json!([{ "attributes": { "colorHue": 218.1, "colorSaturation": 0.815 }, "transitionTime": 400 }])
                ),
                (
                    DESK.to_owned(),
                    json!([{ "attributes": { "lightLevel": 60 }, "transitionTime": 400 }])
                ),
            ]
        );
        d.restore();
        // The hub's own numbers come back, not ones converted through xy.
        assert_eq!(
            mock.patches()[2..],
            [
                (
                    DESK.to_owned(),
                    json!([{ "attributes": { "colorHue": 33.5, "colorSaturation": 0.612 }, "transitionTime": 400 }])
                ),
                (
                    DESK.to_owned(),
                    json!([{ "attributes": { "lightLevel": 80 }, "transitionTime": 400 }])
                ),
            ]
        );
        assert_eq!(mock.attributes(DESK), before);
    }

    #[test]
    fn an_off_white_spectrum_lamp_joins_when_allowed_and_goes_back_off() {
        let mock = MockHub::start();
        let before = mock.attributes(WINDOW);
        let mut d = driver(&mock, &[WINDOW]);
        let hue = HueConfig {
            leave_off_lamps_off: false,
            ..Default::default()
        };
        d.reconfigure(hue, States::default());
        d.apply(State::Working);
        assert_eq!(
            mock.patches(),
            [
                (
                    WINDOW.to_owned(),
                    json!([{ "attributes": { "isOn": true } }])
                ),
                (
                    WINDOW.to_owned(),
                    json!([{ "attributes": { "lightLevel": 60 }, "transitionTime": 400 }])
                ),
            ]
        );
        d.restore();
        // The white tone was never touched, so only level and on/off go back.
        assert_eq!(
            mock.patches()[2..],
            [
                (
                    WINDOW.to_owned(),
                    json!([{ "attributes": { "lightLevel": 43 }, "transitionTime": 400 }])
                ),
                (
                    WINDOW.to_owned(),
                    json!([{ "attributes": { "isOn": false } }])
                ),
            ]
        );
        assert_eq!(mock.attributes(WINDOW), before);
    }

    fn effect_steps(effect: Effect, steps: usize) -> Vec<Value> {
        let mock = MockHub::start();
        let mut d = driver(&mock, &[WHITE]);
        let mut states = States::default();
        states.needs_input.effect = effect;
        d.reconfigure(HueConfig::default(), states);
        d.apply(State::NeedsInput);
        for _ in 1..steps {
            d.phase();
        }
        let before_restore = mock.patches().len();
        d.restore();
        assert_eq!(mock.attributes(WHITE)["lightLevel"], 100);
        assert_eq!(mock.attributes(WHITE)["isOn"], true);
        let sent = mock.patches().into_iter().take(before_restore);
        sent.map(|(_, body)| body[0]["attributes"].clone())
            .collect()
    }

    #[test]
    fn effects_are_timed_calls_of_one_attribute_each() {
        assert_eq!(
            effect_steps(Effect::Pulse, 4),
            [
                json!({ "lightLevel": 60 }),
                json!({ "lightLevel": 18 }),
                json!({ "lightLevel": 60 }),
                json!({ "lightLevel": 18 }),
            ]
        );
        assert_eq!(
            effect_steps(Effect::Blink, 4),
            [
                json!({ "lightLevel": 60 }),
                json!({ "isOn": false }),
                json!({ "isOn": true }),
                json!({ "isOn": false }),
            ]
        );
        assert_eq!(
            effect_steps(Effect::FlashOnce, 3),
            [
                json!({ "lightLevel": 60 }),
                json!({ "lightLevel": 18 }),
                json!({ "lightLevel": 60 }),
            ]
        );
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-dirigera-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockHub::start();
        let mut d = driver(&mock, &[DESK]).with_journal(dir.clone());
        d.apply(State::Working);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::mem::forget(d); // the process dies with the lamp still blue

        // A new client has no memory of the hub's numbers: the colour comes
        // back through xy, close to what it was.
        recover(&mock.client(), &dir);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let after = mock.attributes(DESK);
        assert_eq!(after["lightLevel"], 80);
        assert!((after["colorHue"].as_f64().unwrap() - 33.5).abs() < 2.0);
        assert!((after["colorSaturation"].as_f64().unwrap() - 0.612).abs() < 0.03);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
