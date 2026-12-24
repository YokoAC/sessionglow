//! Finding the bridge: mDNS first, then the Hue discovery service (SPEC section 7).
//! Manual IP entry is the caller's last resort.

use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Deserialize;

use super::client::HueError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: Option<String>,
    pub host: String,
}

/// Bridges on the local network; empty when none answered in time.
pub fn discover() -> Vec<Found> {
    let found = mdns(Duration::from_secs(3));
    if !found.is_empty() {
        return found;
    }
    cloud().unwrap_or_default()
}

/// Listen for `_hue._tcp` announcements for `wait`.
pub fn mdns(wait: Duration) -> Vec<Found> {
    let mut found = Vec::new();
    let Ok(daemon) = ServiceDaemon::new() else {
        return found;
    };
    if let Ok(events) = daemon.browse("_hue._tcp.local.") {
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(ServiceEvent::ServiceResolved(service)) => {
                    let Some(ip) = service.get_addresses_v4().into_iter().next() else {
                        continue;
                    };
                    let bridge = Found {
                        id: service
                            .get_property_val_str("bridgeid")
                            .map(str::to_lowercase),
                        host: ip.to_string(),
                    };
                    if !found.contains(&bridge) {
                        found.push(bridge);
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

/// Ask `discovery.meethue.com`, the only outbound call besides the bridge.
pub fn cloud() -> Result<Vec<Found>, HueError> {
    super::ensure_crypto();
    let network = |e: reqwest::Error| HueError::Network(e.without_url().to_string());
    let text = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(network)?
        .get("https://discovery.meethue.com")
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(network)?;
    parse_cloud(&text)
}

fn parse_cloud(text: &str) -> Result<Vec<Found>, HueError> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        internalipaddress: String,
    }
    let entries: Vec<Entry> =
        serde_json::from_str(text).map_err(|e| HueError::Bridge(e.to_string()))?;
    Ok(entries
        .into_iter()
        .map(|e| Found {
            id: Some(e.id.to_lowercase()),
            host: e.internalipaddress,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_discovery_service_reply() {
        let reply = r#"[{"id":"001788FFFE123456","internalipaddress":"192.168.1.20","port":443}]"#;
        assert_eq!(
            parse_cloud(reply).unwrap(),
            [Found {
                id: Some("001788fffe123456".into()),
                host: "192.168.1.20".into()
            }]
        );
        assert!(parse_cloud("[]").unwrap().is_empty());
        assert!(parse_cloud("<html>rate limited</html>").is_err());
    }
}
