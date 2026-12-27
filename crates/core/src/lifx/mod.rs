//! LIFX output over the LAN protocol (UDP, port 56700): discovery, the packet
//! format and the lamp sink. No cloud and no account: bulbs on the user's own
//! network only. Written from lan.developer.lifx.com and tested against a mock
//! bulb; not yet tried with a real device.

pub mod lan;
pub mod packet;
pub mod sink;

#[cfg(test)]
pub(crate) mod mock;

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use sink::{Driver, LifxHandle, LifxSink, Target};

use lan::Lan;
use packet::Serial;

/// The `[lifx]` section of the config file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifxConfig {
    /// Every bulb found or added so far; the selected ones follow the sessions.
    pub bulbs: Vec<Bulb>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bulb {
    /// The bulb's serial number, twelve hex digits.
    pub serial: String,
    /// `ip:port` as the bulb announced it.
    pub address: String,
    pub label: String,
    /// False for white-only bulbs.
    pub color: bool,
    pub selected: bool,
}

impl LifxConfig {
    /// Take in search results: known bulbs get their new address and label and
    /// keep their selection; new ones are added unselected.
    pub fn merge(&mut self, found: Vec<Bulb>) {
        for bulb in found {
            match self.bulbs.iter_mut().find(|b| b.serial == bulb.serial) {
                Some(known) => {
                    *known = Bulb {
                        selected: known.selected,
                        ..bulb
                    }
                }
                None => self.bulbs.push(bulb),
            }
        }
    }

    pub(crate) fn selected(&self) -> Vec<String> {
        let selected = self.bulbs.iter().filter(|b| b.selected);
        selected.map(|b| b.serial.clone()).collect()
    }

    fn targets(&self, serials: &[String]) -> Vec<Target> {
        let wanted = self.bulbs.iter().filter(|b| serials.contains(&b.serial));
        wanted
            .filter_map(|b| {
                Some(Target {
                    serial: parse_serial(&b.serial)?,
                    addr: b.address.parse().ok()?,
                    color: b.color,
                    label: b.label.clone(),
                })
            })
            .collect()
    }
}

fn parse_serial(text: &str) -> Option<Serial> {
    if text.len() != 12 || !text.is_ascii() {
        return None;
    }
    let mut serial = [0; 6];
    for (i, byte) in serial.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(serial)
}

fn serial_text(serial: &Serial) -> String {
    serial.iter().map(|b| format!("{b:02x}")).collect()
}

/// LIFX products (vendor 1) without colour, from the `features.color` flags of
/// the official registry (github.com/LIFX/products, read 2026-12-22). A
/// product missing here counts as colour, which newer bulbs mostly are.
const WHITE_ONLY: [u32; 41] = [
    10, 11, 12, 13, 18, 19, 39, 50, 51, 54, 60, 61, 66, 67, 70, 71, 81, 82, 84, 85, 86, 87, 88, 89,
    96, 100, 101, 102, 113, 114, 115, 116, 125, 126, 127, 128, 131, 132, 133, 134, 226,
];

/// Ask at `to` who is there, then ask each answering bulb for its label and
/// product. Devices that are not lights (switches) do not answer the second
/// question and are left out.
fn find(to: SocketAddr, wait: Duration) -> Result<Vec<Bulb>, String> {
    let mut lan = Lan::new()?;
    let found = lan.discover(to, wait);
    Ok(found
        .into_iter()
        .filter_map(|(serial, addr)| {
            let light = lan.light(addr, serial).ok()?;
            let color = lan.version(addr, serial).map_or(true, |(vendor, product)| {
                vendor != 1 || !WHITE_ONLY.contains(&product)
            });
            Some(Bulb {
                serial: serial_text(&serial),
                address: addr.to_string(),
                label: light.label,
                color,
                selected: false,
            })
        })
        .collect())
}

/// Search the local network by broadcast. Blocking, about two seconds.
pub fn discover() -> Result<Vec<Bulb>, String> {
    let everyone = SocketAddr::from(([255, 255, 255, 255], packet::PORT));
    find(everyone, Duration::from_millis(1500))
}

/// Ask one address, for networks that do not pass broadcasts. Blocking.
pub fn probe(ip: IpAddr) -> Result<Bulb, String> {
    let found = find(
        SocketAddr::new(ip, packet::PORT),
        Duration::from_millis(1000),
    )?;
    let bulb = found.into_iter().next();
    bulb.ok_or_else(|| "No LIFX bulb answered at that address.".into())
}

/// One sink per group of sessions for the selected bulbs, after giving back
/// bulbs that an earlier run left in a state colour. Blocking. The brightness limit and the
/// "leave switched-off lamps off" rule are the ones of the `[hue]` section:
/// they are the app's lamp rules, not a second set.
pub fn spawn_all(config: &crate::Config) -> Vec<(Option<String>, LifxSink)> {
    let groups = config.lamp_groups(&config.lifx.selected());
    let journal = crate::config::config_dir().join("restore-lifx");
    let leftovers = std::fs::read_dir(&journal).is_ok_and(|mut dir| dir.next().is_some());
    let (cap, leave_off) = (config.hue.max_brightness, config.hue.leave_off_lamps_off);
    let glow = config.hue.glow_on_change;
    let driver = |bulbs| {
        let lan = Lan::new().map_err(|e| eprintln!("lifx: {e}")).ok()?;
        let driver = Driver::new(lan, bulbs, cap, leave_off, glow, config.states.clone());
        Some(driver.with_journal(journal.clone()))
    };
    // Once and before any sink runs: a later one would undo what the first has set.
    if leftovers && let Some(mut driver) = driver(Vec::new()) {
        driver.recover();
    }
    groups
        .into_iter()
        .filter_map(|(scope, serials)| {
            let driver = driver(config.lifx.targets(&serials))?;
            Some((scope, LifxSink::spawn(driver)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mock::MockBulb;

    const SOON: Duration = Duration::from_millis(200);

    #[test]
    fn a_bulb_answers_the_search_with_label_and_colour() {
        let mock = MockBulb::start(7);
        let found = find(mock.addr, SOON).unwrap();
        let bulb = Bulb {
            serial: "d073d5000007".into(),
            address: mock.addr.to_string(),
            label: "Desk".into(),
            color: true,
            selected: false,
        };
        assert_eq!(found, std::slice::from_ref(&bulb));

        // Product 10 is a white bulb; and a lost first question is asked again.
        mock.edit(|b| (b.product, b.lose) = (10, 1));
        assert!(!find(mock.addr, SOON).unwrap()[0].color);

        mock.edit(|b| b.lose = u32::MAX);
        assert_eq!(find(mock.addr, SOON).unwrap(), []);

        // Known bulbs keep their selection, new ones start unselected.
        let mut config = LifxConfig::default();
        config.merge(vec![bulb.clone()]);
        config.bulbs[0].selected = true;
        let moved = Bulb {
            address: "192.168.1.31:56700".into(),
            ..bulb
        };
        config.merge(vec![moved.clone()]);
        assert_eq!(config.bulbs.len(), 1);
        assert!(config.bulbs[0].selected);
        assert_eq!(config.bulbs[0].address, moved.address);
        assert_eq!(
            config.targets(&config.selected())[0].serial,
            [0xd0, 0x73, 0xd5, 0, 0, 7]
        );
    }

    #[test]
    fn the_config_section_is_optional_and_round_trips() {
        let old = crate::Config::from_toml("[hue]\nlights = [\"a\"]").unwrap();
        assert_eq!(old.lifx, LifxConfig::default());
        let text = r#"
            [[lifx.bulbs]]
            serial = "d073d5000007"
            address = "192.168.1.30:56700"
            label = "Desk"
            color = true
            selected = true
        "#;
        let config = crate::Config::from_toml(text).unwrap();
        assert_eq!(config.lifx.targets(&config.lifx.selected()).len(), 1);
        let again = toml::to_string_pretty(&config).unwrap();
        assert_eq!(crate::Config::from_toml(&again).unwrap(), config);
        assert_eq!(parse_serial("d073d500000"), None);
        assert_eq!(parse_serial("d073d500000g"), None);
    }
}
