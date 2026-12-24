//! "Check for updates": asks GitHub for the latest release, only when the user clicks
//! (SPEC section 11). Nothing is downloaded or installed.

use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/YokoAC/sessionglow/releases/latest";

/// The page the app opens. Fixed, so no reply can send the user elsewhere.
pub const DOWNLOAD_PAGE: &str = "https://github.com/YokoAC/sessionglow/releases/latest";

/// The newer version, or `None` when this one is the latest. Blocking.
pub fn check() -> Result<Option<String>, String> {
    crate::hue::ensure_crypto();
    let offline = |_| "Could not reach GitHub. Check your internet connection.".to_string();
    let reply = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        // GitHub refuses requests without one.
        .user_agent("sessionglow")
        .build()
        .map_err(offline)?
        .get(LATEST)
        .send()
        .map_err(offline)?;
    if !reply.status().is_success() {
        return Err("GitHub gave no answer. Try again later.".into());
    }
    newer(&reply.text().map_err(offline)?, env!("CARGO_PKG_VERSION"))
}

fn newer(reply: &str, current: &str) -> Result<Option<String>, String> {
    let latest = serde_json::from_str::<serde_json::Value>(reply)
        .ok()
        .and_then(|release| version(release["tag_name"].as_str()?))
        .ok_or("GitHub gave an answer SessionGlow does not understand.")?;
    let [major, minor, patch] = latest;
    Ok((Some(latest) > version(current)).then(|| format!("{major}.{minor}.{patch}")))
}

fn version(text: &str) -> Option<[u32; 3]> {
    let parts: Result<Vec<u32>, _> = text
        .trim_start_matches('v')
        .split('.')
        .map(str::parse)
        .collect();
    parts.ok()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_is_an_update() {
        let check = |tag: &str| newer(&format!(r#"{{"tag_name":"{tag}"}}"#), "0.9.0");
        assert_eq!(check("v0.10.0").unwrap().as_deref(), Some("0.10.0"));
        assert_eq!(check("v1.0.0").unwrap().as_deref(), Some("1.0.0"));
        assert_eq!(check("v0.9.0").unwrap(), None);
        assert_eq!(check("v0.8.9").unwrap(), None);
        for odd in ["", "v1", "v1.0.0-beta", "<b>9.9.9</b>"] {
            assert!(check(odd).is_err(), "{odd}");
        }
        assert!(newer("not json", "0.9.0").is_err());
    }
}
