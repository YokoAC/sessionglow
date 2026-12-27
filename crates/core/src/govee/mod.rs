//! Govee lamps over Govee's LAN API: JSON in UDP packets on the local network,
//! no cloud and no key (SPEC section 7d). The user switches on "LAN Control"
//! per device in the Govee Home app; a device without it never answers.
//!
//! The API has four commands (`turn`, `brightness`, `colorwc`, `devStatus`),
//! no transitions, no effects and no acknowledgements. Only `devStatus` and
//! `scan` are answered, always to UDP port 4002 on the sender.
//!
//! Not yet tried with a real device: written from the official guide and
//! tested against `mock`.

pub mod sink;

#[cfg(test)]
pub(crate) mod mock;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use sink::{Driver, GoveeSink, configure, spawn_all};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SCAN_PORT: u16 = 4001;
const REPLY_PORT: u16 = 4002;
const CONTROL_PORT: u16 = 4003;

/// The `[govee]` section of the config file. Unknown fields are ignored here:
/// files from the first Govee version hold a brightness limit of Govee's own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GoveeConfig {
    /// The devices the user added.
    pub devices: Vec<Device>,
    /// Ids of added devices that do not follow the sessions.
    #[serde(default)]
    pub paused: Vec<String>,
}

impl GoveeConfig {
    /// For settings that arrive from the UI.
    pub fn check(&self) -> Result<(), String> {
        self.devices.iter().try_for_each(|d| on_lan(d.ip))
    }

    /// Take over new addresses from a scan. A lamp that got one from the router
    /// is still the same lamp; nothing else changes.
    pub fn readdress(&mut self, found: &[Device]) {
        for saved in &mut self.devices {
            if let Some(now) = found.iter().find(|f| f.id == saved.id) {
                *saved = now.clone();
            }
        }
    }

    /// The devices that follow the sessions.
    pub(crate) fn active(&self) -> Vec<Device> {
        let follows = |d: &&Device| !self.paused.contains(&d.id);
        self.devices.iter().filter(follows).cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// The device's own id from the scan reply; its address when added by IP
    /// and the device did not answer the scan.
    pub id: String,
    pub ip: Ipv4Addr,
    /// Model, such as `H6076`. Empty when unknown.
    pub sku: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// A `devStatus` reply: everything the LAN API tells about a lamp. A running
/// scene or per-segment colours are not part of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    #[serde(rename = "onOff")]
    pub on: u8,
    pub brightness: u8,
    #[serde(default)]
    pub color: Rgb,
    /// 0 when the lamp shows `color`; otherwise it is in white mode.
    #[serde(rename = "colorTemInKelvin", default)]
    pub kelvin: u32,
}

/// The app talks to devices on the user's own network only.
fn on_lan(ip: Ipv4Addr) -> Result<(), String> {
    if ip.is_private() || ip.is_link_local() || ip.is_loopback() {
        Ok(())
    } else {
        Err(format!("{ip} is not an address on your own network."))
    }
}

/// One UDP socket for everything: devices answer to port 4002 whatever port
/// asked, so the whole process shares it. The lock is held from a question to
/// its answer, so replies never reach the wrong asker.
pub struct Lan {
    socket: Mutex<UdpSocket>,
    scan_to: Vec<SocketAddr>,
    scan_port: u16,
    control_port: u16,
    /// How long to wait for one answer.
    wait: Duration,
}

impl Lan {
    /// Blocking. On Windows the first call raises the firewall prompt for the
    /// app, because this socket takes packets from other machines.
    pub fn open() -> Result<Self, String> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, REPLY_PORT)).map_err(|e| {
            format!(
                "Govee devices answer on UDP port {REPLY_PORT}, which this PC does not give us \
                 (another program for Govee lamps may be running): {e}"
            )
        })?;
        // The guide asks clients to join the group; sending works without it.
        let _ = socket.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED);
        let _ = socket.set_broadcast(true);
        Ok(Self {
            socket: Mutex::new(socket),
            // shortcut: goes out on the interface Windows prefers; on a PC with
            // several networks (VPN, virtual switches) the scan can miss the
            // lamps, and "add by IP address" is the way in. Send per interface
            // when that turns out to be common.
            scan_to: vec![
                (GROUP, SCAN_PORT).into(),
                (Ipv4Addr::BROADCAST, SCAN_PORT).into(),
            ],
            scan_port: SCAN_PORT,
            control_port: CONTROL_PORT,
            wait: Duration::from_millis(500),
        })
    }

    fn post(socket: &UdpSocket, to: SocketAddr, cmd: &str, data: Value) {
        let packet = json!({ "msg": { "cmd": cmd, "data": data } }).to_string();
        if let Err(e) = socket.send_to(packet.as_bytes(), to) {
            eprintln!("govee: {}: {e}", to.ip());
        }
    }

    /// Hand each reply (sender, command, data) to `done` until it returns true
    /// or the time is up.
    fn listen(
        socket: &UdpSocket,
        window: Duration,
        mut done: impl FnMut(IpAddr, &str, &Value) -> bool,
    ) {
        let deadline = Instant::now() + window;
        let mut packet = [0u8; 2048];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || socket.set_read_timeout(Some(left)).is_err() {
                return;
            }
            // Not only timeouts end up here: Windows reports an earlier send to
            // a closed port as an error on the next read. Keep listening.
            let Ok((length, from)) = socket.recv_from(&mut packet) else {
                continue;
            };
            let Ok(reply) = serde_json::from_slice::<Value>(&packet[..length]) else {
                continue;
            };
            let msg = &reply["msg"];
            if done(from.ip(), msg["cmd"].as_str().unwrap_or(""), &msg["data"]) {
                return;
            }
        }
    }

    /// Send a command. Nothing tells whether it arrived; see `confirm`.
    pub fn send(&self, ip: Ipv4Addr, cmd: &str, data: Value) {
        let socket = self.socket.lock().unwrap();
        Self::post(&socket, (ip, self.control_port).into(), cmd, data);
    }

    /// The lamp's state, or `None` when it does not answer (asked twice).
    pub fn status(&self, ip: Ipv4Addr) -> Option<Status> {
        let socket = self.socket.lock().unwrap();
        let mut status = None;
        for _ in 0..2 {
            Self::post(
                &socket,
                (ip, self.control_port).into(),
                "devStatus",
                json!({}),
            );
            Self::listen(&socket, self.wait, |from, cmd, data| {
                if from == ip && cmd == "devStatus" {
                    status = serde_json::from_value(data.clone()).ok();
                }
                status.is_some()
            });
            if status.is_some() {
                break;
            }
        }
        status
    }

    /// Send commands, then read the state back and send again if it is not
    /// what `ok` expects: the stand-in for the acknowledgement UDP lacks.
    /// False only when the device never answered.
    pub fn confirm(
        &self,
        ip: Ipv4Addr,
        commands: &[(&str, Value)],
        ok: impl Fn(&Status) -> bool,
    ) -> bool {
        let mut answered = false;
        for _ in 0..3 {
            for (cmd, data) in commands {
                self.send(ip, cmd, data.clone());
            }
            std::thread::sleep(self.wait / 5);
            match self.status(ip) {
                Some(status) if ok(&status) => return true,
                Some(_) => answered = true,
                None => {}
            }
        }
        let problem = if answered {
            "the change could not be confirmed"
        } else {
            "no answer"
        };
        eprintln!("govee: {ip}: {problem}");
        answered
    }

    /// Every device with LAN Control switched on that answers the scan.
    pub fn scan(&self) -> Vec<Device> {
        let socket = self.socket.lock().unwrap();
        for to in &self.scan_to {
            Self::post(&socket, *to, "scan", json!({ "account_topic": "reserve" }));
        }
        let mut found: Vec<Device> = Vec::new();
        Self::listen(&socket, self.wait * 4, |from, cmd, data| {
            if let Some(device) = scanned(from, cmd, data)
                && !found.iter().any(|d| d.id == device.id)
            {
                found.push(device);
            }
            false
        });
        found
    }

    /// A device at a known address, for networks where the scan does not get through.
    pub fn probe(&self, ip: Ipv4Addr) -> Result<Device, String> {
        on_lan(ip)?;
        let socket = self.socket.lock().unwrap();
        Self::post(
            &socket,
            (ip, self.scan_port).into(),
            "scan",
            json!({ "account_topic": "reserve" }),
        );
        Self::post(
            &socket,
            (ip, self.control_port).into(),
            "devStatus",
            json!({}),
        );
        let mut found = None;
        Self::listen(&socket, self.wait * 2, |from, cmd, data| {
            if from != ip {
                return false;
            }
            if let Some(device) = scanned(from, cmd, data) {
                found = Some(device);
            } else if cmd == "devStatus" {
                // It is a Govee lamp, but it did not say which one.
                found.get_or_insert(Device {
                    id: ip.to_string(),
                    ip,
                    sku: String::new(),
                });
            }
            found.as_ref().is_some_and(|d| !d.sku.is_empty())
        });
        found.ok_or_else(|| {
            format!("No Govee device answered at {ip}. Check that LAN Control is switched on for it in the Govee Home app.")
        })
    }
}

/// A scan reply as a device. The address is the sender's, not the one in the
/// reply, so a reply cannot point us at some other machine.
fn scanned(from: IpAddr, cmd: &str, data: &Value) -> Option<Device> {
    let IpAddr::V4(ip) = from else { return None };
    (cmd == "scan" && on_lan(ip).is_ok())
        .then(|| Device {
            id: data["device"].as_str().unwrap_or_default().to_owned(),
            ip,
            sku: data["sku"].as_str().unwrap_or_default().to_owned(),
        })
        .filter(|d| !d.id.is_empty())
}

/// The process-wide socket, opened on first use so that people without Govee
/// lamps never see a firewall prompt.
fn shared() -> Result<Arc<Lan>, String> {
    static LAN: Mutex<Option<Arc<Lan>>> = Mutex::new(None);
    let mut lan = LAN.lock().unwrap();
    if lan.is_none() {
        *lan = Some(Arc::new(Lan::open()?));
    }
    Ok(lan.clone().expect("just opened"))
}

/// A device as the Lamps screen lists it.
#[derive(Debug, Serialize)]
pub struct Lamp {
    #[serde(flatten)]
    pub device: Device,
    /// `None`: it did not answer.
    pub on: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    /// The settings, with addresses brought up to date by the scan.
    pub config: GoveeConfig,
    pub lamps: Vec<Lamp>,
}

/// The added devices and, with `scan`, those found on the network. Blocking.
pub fn listing(config: &GoveeConfig, scan: bool) -> Result<Listing, String> {
    if !scan && config.devices.is_empty() {
        return Ok(list(None, config));
    }
    Ok(list(Some((&*shared()?, scan)), config))
}

fn list(lan: Option<(&Lan, bool)>, config: &GoveeConfig) -> Listing {
    let mut config = config.clone();
    let mut lamps = Vec::new();
    if let Some((lan, scan)) = lan {
        let found = if scan { lan.scan() } else { Vec::new() };
        config.readdress(&found);
        let new = found
            .into_iter()
            .filter(|f| !config.devices.iter().any(|d| d.id == f.id));
        let all: Vec<_> = config.devices.iter().cloned().chain(new).collect();
        for device in all {
            let on = lan.status(device.ip).map(|s| s.on != 0);
            lamps.push(Lamp { device, on });
        }
    }
    Listing { config, lamps }
}

/// Look for a device at an address the user typed. Blocking.
pub fn probe(ip: &str) -> Result<Device, String> {
    let ip = ip
        .trim()
        .parse()
        .map_err(|_| "Enter the lamp's IP address, for example 192.168.1.23.")?;
    shared()?.probe(ip)
}

#[cfg(test)]
mod tests {
    use super::mock::MockDevice;
    use super::*;

    #[test]
    fn new_addresses_leave_everything_else_as_it_is() {
        let device = |id: &str, ip: &str| Device {
            id: id.into(),
            ip: ip.parse().unwrap(),
            sku: "H6076".into(),
        };
        let mut config = GoveeConfig {
            devices: vec![device("a", "192.168.1.2"), device("new", "192.168.1.3")],
            paused: vec!["a".into()],
        };
        // The scan began before "new" was added and "removed" was removed.
        config.readdress(&[device("a", "192.168.1.9"), device("removed", "192.168.1.4")]);
        let devices = vec![device("a", "192.168.1.9"), device("new", "192.168.1.3")];
        assert_eq!(config.devices, devices);
        assert_eq!(config.paused, ["a"]);
    }

    #[test]
    fn scan_finds_the_device_at_the_address_it_answered_from() {
        let mock = MockDevice::start();
        let found = mock.lan().scan();
        // The fixture claims 192.168.1.23; the sender's address counts.
        assert_eq!(
            found,
            [Device {
                id: "1F:80:C5:32:32:36:72:4E".into(),
                ip: Ipv4Addr::LOCALHOST,
                sku: "Hxxxx".into()
            }]
        );
    }

    #[test]
    fn status_reads_the_documented_reply() {
        let mock = MockDevice::start();
        let status = mock.lan().status(Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!(
            status,
            Status {
                on: 1,
                brightness: 100,
                color: Rgb { r: 255, g: 0, b: 0 },
                kelvin: 7200
            }
        );
    }

    #[test]
    fn a_silent_device_is_no_device() {
        let mock = MockDevice::start();
        mock.silence();
        let lan = mock.lan();
        assert_eq!(lan.status(Ipv4Addr::LOCALHOST), None);
        assert_eq!(lan.scan(), []);
        assert!(
            lan.probe(Ipv4Addr::LOCALHOST)
                .unwrap_err()
                .contains("LAN Control")
        );
        assert!(!lan.confirm(
            Ipv4Addr::LOCALHOST,
            &[("turn", json!({ "value": 1 }))],
            |_| true
        ));
    }

    #[test]
    fn a_lost_packet_is_sent_again_after_reading_back() {
        let mock = MockDevice::start();
        mock.lose(1);
        let lan = mock.lan();
        assert!(lan.confirm(
            Ipv4Addr::LOCALHOST,
            &[("brightness", json!({ "value": 20 }))],
            |s| s.brightness == 20
        ));
        assert_eq!(mock.status().brightness, 20);
        assert_eq!(
            mock.log(),
            [("brightness".to_owned(), json!({ "value": 20 }))]
        );
    }

    #[test]
    fn probe_and_listing_follow_a_lamp_to_its_new_address() {
        let mock = MockDevice::start();
        let lan = mock.lan();
        let device = lan.probe(Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!(device.sku, "Hxxxx");
        assert!(lan.probe(Ipv4Addr::new(8, 8, 8, 8)).is_err());

        let moved = Device {
            ip: Ipv4Addr::new(192, 168, 1, 99),
            ..device.clone()
        };
        let config = GoveeConfig {
            devices: vec![moved],
            ..Default::default()
        };
        let listing = list(Some((&lan, true)), &config);
        assert_eq!(listing.config.devices, [device]);
        assert_eq!(listing.lamps.len(), 1);
        assert_eq!(listing.lamps[0].on, Some(true));

        // Nothing added and no scan: the network is not touched at all.
        assert!(listing_without_devices_is_empty());
    }

    fn listing_without_devices_is_empty() -> bool {
        listing(&GoveeConfig::default(), false).is_ok_and(|l| l.lamps.is_empty())
    }

    #[test]
    fn settings_from_the_ui_are_checked() {
        let device = |ip: [u8; 4]| Device {
            id: "x".into(),
            ip: ip.into(),
            sku: String::new(),
        };
        let ok = GoveeConfig {
            devices: vec![device([192, 168, 1, 23])],
            ..Default::default()
        };
        assert!(ok.check().is_ok());
        assert!(
            GoveeConfig {
                devices: vec![device([8, 8, 8, 8])],
                ..Default::default()
            }
            .check()
            .is_err()
        );
    }

    #[test]
    fn old_configs_load_and_the_section_round_trips() {
        let old = crate::Config::from_toml("[hue]\nlights = [\"a\"]").unwrap();
        assert_eq!(old.govee, GoveeConfig::default());
        let text = "[govee]\nmax_brightness = 40\n[[govee.devices]]\nid = \"1F:80\"\nip = \"192.168.1.23\"\nsku = \"H6076\"";
        let config = crate::Config::from_toml(text).unwrap();
        assert_eq!(config.govee.devices[0].ip, Ipv4Addr::new(192, 168, 1, 23));
        let again = crate::Config::from_toml(&toml::to_string_pretty(&config).unwrap()).unwrap();
        assert_eq!(again, config);
        assert_eq!(config.govee.active().len(), 1);
    }

    #[test]
    fn a_paused_device_is_kept_but_does_not_follow() {
        let text = "[govee]\npaused = [\"a\"]\n[[govee.devices]]\nid = \"a\"\nip = \"192.168.1.23\"\nsku = \"\"";
        let config = crate::Config::from_toml(text).unwrap();
        assert_eq!(config.govee.devices.len(), 1);
        assert!(config.govee.active().is_empty());
    }
}
