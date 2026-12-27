//! Home Assistant output: REST client, light listing and the lamp sink.
//!
//! The lamp logic is the Hue one: `HaClient` implements `hue::Bridge` by
//! translating between the CLIP v2 shapes the `Driver` speaks and Home
//! Assistant's `light.turn_on` / `light.turn_off` actions. Written from the
//! REST API and light documentation; not yet tried with a real Home Assistant.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::HueConfig;
use crate::hue::client::{
    Bridge, Color, ColorTemperature, Dimming, HueError, Light, Metadata, On, Ref, Xy,
};
use crate::hue::sink::{Driver, HueSink, recover};

#[cfg(test)]
pub(crate) mod mock;

/// Minimum gap between light commands, as for the Hue Bridge: about 10 per second.
const COMMAND_GAP: Duration = Duration::from_millis(100);

const KEYRING_SERVICE: &str = "sessionglow";
const KEYRING_USER: &str = "homeassistant";
const NOT_CONNECTED: &str = "no Home Assistant is connected yet";

/// The `[homeassistant]` section of the config file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HaConfig {
    /// The address the user typed, reduced to scheme, host and port.
    pub url: Option<String>,
    /// Entity ids of the lights that follow the sessions.
    pub lights: Vec<String>,
    /// Only written when the OS credential store is unavailable.
    pub token: Option<String>,
}

impl HaConfig {
    /// The access token: OS credential store first, config file as fallback.
    pub fn token(&self) -> Option<String> {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .ok()
            .and_then(|entry| entry.get_password().ok())
            .or_else(|| self.token.clone())
    }

    /// A client for the connected instance. Blocking: not for the tokio runtime.
    pub fn client(&self) -> Result<HaClient, String> {
        let url = self.url.as_deref().ok_or(NOT_CONNECTED)?;
        HaClient::new(url, &self.token().ok_or(NOT_CONNECTED)?)
    }

    /// Check the address and token against the instance, then keep them.
    /// Without a new token the stored one is used. Returns the instance's name.
    pub fn connect(&mut self, url: &str, token: Option<&str>) -> Result<String, String> {
        let base = normalize(url)?;
        let new = token.map(str::trim).filter(|t| !t.is_empty());
        let token = match new {
            Some(token) => token.to_owned(),
            None => self.token().ok_or("Enter a long-lived access token.")?,
        };
        let name = HaClient::new(&base, &token)?.check()?;
        if new.is_some() {
            let stored = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
                .and_then(|entry| entry.set_password(&token))
                .is_ok();
            self.token = (!stored).then_some(token);
        }
        self.url = Some(base);
        Ok(name)
    }

    /// Forget the address, the lights and the token.
    pub fn disconnect(&mut self) {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
            let _ = entry.delete_credential();
        }
        *self = Self::default();
    }
}

/// Reduce what the user typed to `scheme://host[:port]`. Only that address is
/// ever contacted: no discovery, and redirects are not followed.
pub fn normalize(url: &str) -> Result<String, String> {
    let hint = "Enter the full address, for example http://homeassistant.local:8123.";
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| hint)?;
    let host = parsed.host_str().ok_or(hint)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(hint.into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("The address must not contain a user name or password.".into());
    }
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{}://{host}{port}", parsed.scheme()))
}

/// Whether the address points at this PC or a private network. The UI warns
/// when it does not: the token would travel over the internet.
pub fn is_local(url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    else {
        return false;
    };
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            // Unique local fc00::/7 and link-local fe80::/10.
            ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        Err(_) => {
            const LOCAL: [&str; 5] = [".local", ".lan", ".home.arpa", ".internal", ".localhost"];
            host == "localhost" || !host.contains('.') || LOCAL.iter().any(|s| host.ends_with(s))
        }
    }
}

/// A `light.*` entity as the Lamps screen lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entity {
    pub id: String,
    pub name: String,
    pub color: bool,
    /// False for on/off-only lights: they cannot show a state.
    pub dimmable: bool,
    pub on: bool,
    /// False while Home Assistant cannot reach the device.
    pub available: bool,
}

fn entity(state: &Value) -> Option<Entity> {
    let id = state["entity_id"].as_str().filter(|id| valid(id))?;
    let attributes = &state["attributes"];
    let modes: Vec<&str> = attributes["supported_color_modes"]
        .as_array()
        .map(|modes| modes.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let status = state["state"].as_str().unwrap_or_default();
    Some(Entity {
        id: id.to_owned(),
        name: attributes["friendly_name"]
            .as_str()
            .unwrap_or(id)
            .to_owned(),
        color: modes
            .iter()
            .any(|m| matches!(*m, "hs" | "xy" | "rgb" | "rgbw" | "rgbww")),
        dimmable: modes.iter().any(|m| *m != "onoff"),
        on: status == "on",
        available: matches!(status, "on" | "off"),
    })
}

/// The entity id ends up in a URL path: accept `light.<object id>` only.
fn valid(id: &str) -> bool {
    id.strip_prefix("light.").is_some_and(|object| {
        !object.is_empty()
            && object
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// The Hue driver names its journal files after `Light::id` and accepts
/// letters, digits and `-` only, so a light travels as its object id with `-`
/// for `_` (an entity id never contains `-`).
fn journal_id(entity_id: &str) -> String {
    entity_id.trim_start_matches("light.").replace('_', "-")
}

fn entity_id(id: &str) -> String {
    if id.contains('.') {
        id.to_owned()
    } else {
        format!("light.{}", id.replace('-', "_"))
    }
}

/// A light's state in the shape the Hue driver snapshots.
fn to_light(state: &Value) -> Result<Light, String> {
    let entity = entity(state).ok_or("not a light")?;
    if !entity.available {
        return Err("not available right now".into());
    }
    let attributes = &state["attributes"];
    let number = |value: &Value| value.as_f64().unwrap_or(f64::NAN);
    // NaN where there is no colour to give back: it becomes `null` in the
    // restore command, and `action` then leaves the colour out.
    let xy = &attributes["xy_color"];
    let kelvin = (attributes["color_mode"] == "color_temp")
        .then(|| attributes["color_temp_kelvin"].as_u64())
        .flatten()
        .and_then(|k| u16::try_from(k).ok());
    Ok(Light {
        id: journal_id(&entity.id),
        owner: Ref {
            rid: entity.id,
            rtype: "entity".into(),
        },
        metadata: Metadata { name: entity.name },
        on: On { on: entity.on },
        dimming: entity.dimmable.then(|| Dimming {
            // Brightness is 1 to 255 in Home Assistant, percent in the driver.
            brightness: attributes["brightness"].as_f64().unwrap_or(0.0) / 255.0 * 100.0,
        }),
        color: entity.color.then(|| Color {
            xy: Xy {
                x: number(&xy[0]),
                y: number(&xy[1]),
            },
        }),
        // The driver's mirek slot carries kelvin here, which is what Home
        // Assistant reports and takes; only `action` below reads it back.
        color_temperature: Some(ColorTemperature { mirek: kelvin }),
    })
}

/// Translate a CLIP v2 light command from the driver into a light action:
/// its name and its data.
fn action(entity_id: &str, body: &Value) -> (&'static str, Value) {
    let seconds = body["dynamics"]["duration"].as_f64().unwrap_or(0.0) / 1000.0;
    let mut data = json!({ "entity_id": entity_id, "transition": seconds });
    if body["on"]["on"] == false {
        return ("turn_off", data);
    }
    if let Some(percent) = body["dimming"]["brightness"].as_f64() {
        // 0 would switch the light off.
        data["brightness"] = json!((percent * 2.55).round().clamp(1.0, 255.0) as u8);
    }
    let xy = &body["color"]["xy"];
    if let (Some(x), Some(y)) = (xy["x"].as_f64(), xy["y"].as_f64()) {
        data["xy_color"] = json!([x, y]);
    }
    if let Some(kelvin) = body["color_temperature"]["mirek"].as_u64() {
        data["color_temp_kelvin"] = json!(kelvin);
    }
    ("turn_on", data)
}

/// Blocking REST client for one Home Assistant instance.
pub struct HaClient {
    http: Client,
    base: String,
    token: String,
    last_command: Mutex<Option<Instant>>,
}

impl HaClient {
    pub fn new(url: &str, token: &str) -> Result<Self, String> {
        crate::hue::ensure_crypto();
        let mut http = Client::builder()
            // The token goes to the address the user typed and nowhere else.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15));
        if is_local(url) {
            http = http.no_proxy(); // one on the internet may only be reachable through it
        }
        let http = http.build().map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            base: normalize(url)?,
            token: token.to_owned(),
            last_command: Mutex::new(None),
        })
    }

    fn send(&self, request: RequestBuilder) -> Result<Value, String> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            // `without_url`: the message must not echo request details.
            .map_err(|e| format!("Cannot reach Home Assistant: {}", e.without_url()))?;
        match response.status().as_u16() {
            200 | 201 => response
                .json()
                .map_err(|_| "The address answered, but not like Home Assistant.".into()),
            401 => Err("Home Assistant did not accept the access token.".into()),
            404 => Err("Home Assistant does not know this light or address.".into()),
            code => Err(format!("Home Assistant answered with HTTP {code}.")),
        }
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.get(format!("{}/api/{path}", self.base)))
    }

    /// Test the connection. Returns the instance's name and version.
    pub fn check(&self) -> Result<String, String> {
        let config = self.get("config")?;
        let version = config["version"]
            .as_str()
            .ok_or("The address answered, but not like Home Assistant.")?;
        let name = config["location_name"].as_str().unwrap_or("Home");
        Ok(format!("{name} (Home Assistant {version})"))
    }

    /// Every `light.*` entity, by name.
    pub fn lights(&self) -> Result<Vec<Entity>, String> {
        let states = self.get("states")?;
        let mut lights: Vec<Entity> = states
            .as_array()
            .map(|states| states.iter().filter_map(entity).collect())
            .unwrap_or_default();
        lights.sort_by_cached_key(|l| l.name.to_lowercase());
        Ok(lights)
    }

    /// Keep commands at least `COMMAND_GAP` apart. An action also waits until
    /// Home Assistant has carried it out, so a slow device slows the rhythm
    /// down instead of piling commands up.
    fn throttle(&self) {
        let mut last = self.last_command.lock().unwrap();
        if let Some(wait) = last.and_then(|t| COMMAND_GAP.checked_sub(t.elapsed())) {
            std::thread::sleep(wait);
        }
        *last = Some(Instant::now());
    }
}

impl Bridge for HaClient {
    fn light(&self, id: &str) -> Result<Light, HueError> {
        let found = if valid(id) {
            self.get(&format!("states/{id}"))
                .and_then(|state| to_light(&state))
        } else {
            Err("not a light entity id".into())
        };
        found.map_err(HueError::Bridge)
    }

    fn put_light(&self, id: &str, body: &Value) -> Result<(), HueError> {
        let id = entity_id(id);
        if !valid(&id) {
            return Err(HueError::Bridge("not a light entity id".into()));
        }
        let (name, data) = action(&id, body);
        self.throttle();
        let url = format!("{}/api/services/light/{name}", self.base);
        self.send(self.http.post(url).json(&data))
            .map(drop)
            .map_err(HueError::Bridge)
    }
}

/// One lamp sink per group of sessions, as `hue::spawn_all` does for the Hue
/// lamps, with the same brightness limit and "leave off lamps off" setting.
/// Lights listed under a project follow that project. Empty when no Home
/// Assistant is connected or no light is selected. Blocking.
pub fn spawn_all(config: &crate::Config) -> Result<Vec<(Option<String>, HueSink)>, String> {
    let ha = &config.homeassistant;
    let groups = config.lamp_groups(&ha.lights);
    let journal = crate::config::config_dir().join("restore-homeassistant");
    let leftovers = std::fs::read_dir(&journal).is_ok_and(|mut dir| dir.next().is_some());
    if ha.url.is_none() || (groups.is_empty() && !leftovers) {
        return Ok(Vec::new());
    }
    let client = Arc::new(ha.client()?);
    recover(&client, &journal);
    Ok(groups
        .into_iter()
        .map(|(scope, lights)| {
            let hue = HueConfig {
                lights,
                ..config.hue.clone()
            };
            let driver = Driver::new(client.clone(), hue, config.states.clone())
                .with_journal(journal.clone());
            (scope, HueSink::spawn(driver))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::mock::MockHa;
    use super::*;
    use crate::config::{Effect, States};
    use crate::session::State;
    use crate::sink::Sink;

    const DESK: &str = "light.desk_lamp";
    const CEILING: &str = "light.ceiling";
    const SHELF: &str = "light.shelf_strip";

    fn driver(mock: &MockHa, lights: &[&str], states: States) -> Driver<HaClient> {
        let hue = HueConfig {
            lights: lights.iter().map(|l| (*l).to_owned()).collect(),
            ..Default::default()
        };
        Driver::new(mock.client(MockHa::TOKEN), hue, states)
    }

    /// What a restore must bring back.
    fn look(mock: &MockHa, id: &str) -> Value {
        let state = mock.state(id);
        let a = &state["attributes"];
        json!([
            state["state"],
            a["brightness"],
            a["xy_color"],
            a["color_temp_kelvin"],
            a["color_mode"]
        ])
    }

    #[test]
    fn lists_only_lights_with_name_and_colour_support() {
        let mock = MockHa::start();
        let client = mock.client(MockHa::TOKEN);
        assert_eq!(client.check().unwrap(), "Home (Home Assistant 2026.10.0)");
        let lights = client.lights().unwrap();
        let seen: Vec<_> = lights
            .iter()
            .map(|l| (l.name.as_str(), l.color, l.dimmable, l.on, l.available))
            .collect();
        assert_eq!(
            seen,
            [
                ("Ceiling", false, true, true, true),
                ("Desk lamp", true, true, true, true),
                ("Garden spots", true, true, false, false),
                ("Reading plug", false, false, true, true),
                ("Shelf strip", true, true, false, true),
            ]
        );
        assert_eq!(lights[1].id, DESK);
    }

    #[test]
    fn a_wrong_token_is_named_as_such() {
        let mock = MockHa::start();
        let client = mock.client("not-the-token");
        assert!(client.check().unwrap_err().contains("access token"));
        assert!(client.lights().unwrap_err().contains("access token"));
        assert!(Bridge::light(&client, DESK).is_err());
    }

    #[test]
    fn an_unreachable_host_is_reported_without_hanging() {
        // A port nobody listens on: bind, note the number, close.
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = HaClient::new(&format!("http://127.0.0.1:{port}"), "token").unwrap();
        let error = client.check().unwrap_err();
        assert!(error.starts_with("Cannot reach Home Assistant"), "{error}");
        assert!(!error.contains("token"));

        // A driver whose instance is gone drives nothing and does not panic.
        let hue = HueConfig {
            lights: vec![DESK.into()],
            ..Default::default()
        };
        let mut d = Driver::new(client, hue, States::default());
        d.apply(State::Working);
        d.restore();
    }

    #[test]
    fn a_state_change_calls_turn_on_and_restore_gives_the_light_back() {
        let mock = MockHa::start();
        let before = [look(&mock, DESK), look(&mock, CEILING), look(&mock, SHELF)];
        let mut d = driver(
            &mock,
            &[DESK, CEILING, SHELF, "light.reading_plug"],
            States::default(),
        );
        d.apply(State::Working);
        // Capped at 60 %; the white lamp gets no colour; the off strip, the
        // on/off plug are left alone.
        assert_eq!(
            mock.calls(),
            [
                (
                    "turn_on".to_owned(),
                    json!({ "entity_id": DESK, "transition": 0.4, "brightness": 153, "xy_color": [0.1805, 0.1509] })
                ),
                (
                    "turn_on".to_owned(),
                    json!({ "entity_id": CEILING, "transition": 0.4, "brightness": 153 })
                ),
            ]
        );
        assert_ne!(look(&mock, DESK), before[0]);

        d.restore();
        assert_eq!(
            mock.calls(),
            [
                (
                    "turn_on".to_owned(),
                    json!({ "entity_id": DESK, "transition": 0.4, "brightness": 204, "xy_color": [0.4573, 0.41] })
                ),
                (
                    "turn_on".to_owned(),
                    json!({ "entity_id": CEILING, "transition": 0.4, "brightness": 77, "color_temp_kelvin": 2700 })
                ),
            ]
        );
        assert_eq!(
            [look(&mock, DESK), look(&mock, CEILING), look(&mock, SHELF)],
            before
        );
    }

    #[test]
    fn a_switched_off_light_joins_when_allowed_and_goes_back_off() {
        let mock = MockHa::start();
        let before = look(&mock, SHELF);
        let mut d = driver(&mock, &[SHELF], States::default());
        d.reconfigure(
            HueConfig {
                leave_off_lamps_off: false,
                ..Default::default()
            },
            States::default(),
        );
        d.apply(State::Working);
        assert_eq!(mock.state(SHELF)["state"], "on");
        mock.calls();
        d.restore();
        assert_eq!(
            mock.calls(),
            [(
                "turn_off".to_owned(),
                json!({ "entity_id": SHELF, "transition": 0.4 })
            )]
        );
        assert_eq!(look(&mock, SHELF), before);
    }

    #[test]
    fn blink_alternates_turn_on_and_turn_off() {
        let mock = MockHa::start();
        let mut states = States::default();
        states.needs_input.effect = Effect::Blink;
        let mut d = driver(&mock, &[DESK], states);
        d.apply(State::NeedsInput);
        d.phase();
        d.phase();
        let calls = mock.calls();
        let names: Vec<_> = calls.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["turn_on", "turn_off", "turn_on"]);
        assert_eq!(calls[1].1, json!({ "entity_id": DESK, "transition": 0.0 }));
        assert!(d.next_at().is_some(), "blink keeps going");
    }

    #[test]
    fn pulse_fades_between_bright_and_dim() {
        let mock = MockHa::start();
        let mut d = driver(&mock, &[DESK], States::default());
        d.apply(State::NeedsInput); // pulse, slow, by default
        d.phase();
        d.phase();
        let steps: Vec<_> = mock
            .calls()
            .into_iter()
            .map(|(_, data)| (data["brightness"].clone(), data["transition"].clone()))
            .collect();
        assert_eq!(
            steps,
            [
                (json!(153), json!(0.4)),
                (json!(46), json!(2.0)),
                (json!(153), json!(2.0)),
            ]
        );
    }

    #[test]
    fn a_killed_run_is_recovered_from_the_journal() {
        let dir = std::env::temp_dir().join(format!("sessionglow-ha-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mock = MockHa::start();
        let before = look(&mock, DESK);
        let mut d = driver(&mock, &[DESK], States::default()).with_journal(dir.clone());
        d.apply(State::Working);
        std::mem::forget(d); // the process dies with the lamp still blue
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_ne!(look(&mock, DESK), before);

        recover(&mock.client(MockHa::TOKEN), &dir);
        assert_eq!(look(&mock, DESK), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Thread, HTTP and mock together: state in, restore on drop.
    #[test]
    fn the_sink_restores_on_drop() {
        let mock = MockHa::start();
        let before = look(&mock, DESK);
        let mut sink = HueSink::spawn(driver(&mock, &[DESK], States::default()));
        sink.apply(State::Working);
        let deadline = Instant::now() + Duration::from_secs(5);
        while look(&mock, DESK) == before {
            assert!(Instant::now() < deadline, "no command reached the mock");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(sink);
        assert_eq!(look(&mock, DESK), before);
    }

    #[test]
    fn only_the_typed_address_is_kept_and_local_ones_are_recognised() {
        assert_eq!(
            normalize(" http://homeassistant.local:8123/lovelace/0?x=1 ").unwrap(),
            "http://homeassistant.local:8123"
        );
        assert_eq!(
            normalize("https://ha.example.org/").unwrap(),
            "https://ha.example.org"
        );
        for bad in [
            "homeassistant.local:8123",
            "ftp://10.0.0.2",
            "http://me:pw@10.0.0.2",
            "",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
        for local in [
            "http://homeassistant.local:8123",
            "http://homeassistant:8123",
            "http://192.168.1.5:8123",
            "http://10.0.0.2",
            "http://172.20.1.1",
            "http://127.0.0.1:8123",
            "http://localhost:8123",
            "http://[::1]:8123",
            "http://[fd12::5]:8123",
            "http://ha.lan",
        ] {
            assert!(is_local(local), "{local}");
        }
        for remote in [
            "https://ha.example.org",
            "http://8.8.8.8:8123",
            "http://172.32.0.1",
            "http://[2001:db8::1]",
            "https://abc.ui.nabu.casa",
            "nonsense",
        ] {
            assert!(!is_local(remote), "{remote}");
        }
    }

    #[test]
    fn entity_ids_survive_the_journal_name_and_odd_ids_are_refused() {
        assert_eq!(journal_id(SHELF), "shelf-strip");
        assert_eq!(entity_id("shelf-strip"), SHELF);
        assert_eq!(entity_id(SHELF), SHELF);
        for bad in [
            "switch.plug",
            "light.",
            "light.a/../b",
            "light.A",
            "light.a b",
        ] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[test]
    fn an_old_config_loads_and_the_section_parses() {
        assert_eq!(
            crate::Config::from_toml("").unwrap().homeassistant,
            HaConfig::default()
        );
        let text =
            "[homeassistant]\nurl = \"http://10.0.0.2:8123\"\nlights = [\"light.desk_lamp\"]";
        let ha = crate::Config::from_toml(text).unwrap().homeassistant;
        assert_eq!(ha.url.as_deref(), Some("http://10.0.0.2:8123"));
        assert_eq!(ha.lights, [DESK]);
    }
}
