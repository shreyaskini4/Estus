use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use ureq::Agent;

use crate::app_core::AppState;

/// GitHub Releases API endpoint for the latest Estus release.
pub const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/shreyaskini4/Estus/releases/latest";

/// Minimum interval between automatic update checks (24 hours).
pub const CHECK_INTERVAL_SECS: i64 = 86_400;

/// User-Agent header sent with GitHub API requests.
pub const USER_AGENT: &str = concat!("Estus/", env!("CARGO_PKG_VERSION"));

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Metadata describing an available Estus release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    html_url: String,
}

/// Parses a semantic version string into `(major, minor, patch)`.
///
/// Strips leading whitespace, an optional leading `'v'` or `'V'`,
/// and ignores any pre-release (`-...`) or build metadata (`+...`) suffix.
pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    let core = without_prefix
        .split(['-', '+'])
        .next()?
        .trim();

    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;

    if parts.next().is_some() {
        return None;
    }

    Some((major, minor, patch))
}

/// Returns `true` if `latest` parses to a strictly higher `(major, minor, patch)`
/// version than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Returns `true` when an automatic update check is enabled and either has
/// never run or at least `CHECK_INTERVAL_SECS` have elapsed since `last_check_ts`.
pub fn should_check_now(enabled: bool, last_check_ts: Option<i64>, now_ts: i64) -> bool {
    if !enabled {
        return false;
    }

    match last_check_ts {
        None => true,
        Some(last) => now_ts.saturating_sub(last) >= CHECK_INTERVAL_SECS,
    }
}

/// Parses a GitHub latest-release JSON payload and returns `Some(UpdateInfo)`
/// only if the release tag represents a newer version than `current_version`.
pub fn parse_release_response(json_str: &str, current_version: &str) -> Option<UpdateInfo> {
    let release: GithubReleaseResponse = serde_json::from_str(json_str).ok()?;
    let tag_name = release.tag_name.trim().to_string();
    let html_url = release.html_url.trim().to_string();

    if !is_newer_version(current_version, &tag_name) {
        return None;
    }

    let version = tag_name
        .strip_prefix('v')
        .or_else(|| tag_name.strip_prefix('V'))
        .unwrap_or(&tag_name)
        .to_string();

    Some(UpdateInfo {
        version,
        tag_name,
        html_url,
    })
}

/// Performs a synchronous GitHub API check for the latest release.
///
/// Uses a 5-second global timeout and only reads release metadata; it never
/// downloads or installs updates automatically.
pub fn check_latest_release_sync(current_version: &str) -> Result<Option<UpdateInfo>> {
    let config = Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build();
    let agent: Agent = config.into();

    let body = agent
        .get(GITHUB_LATEST_RELEASE_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()?
        .body_mut()
        .read_to_string()?;

    Ok(parse_release_response(&body, current_version))
}

/// Spawns a background thread to run the once-per-day update check when due.
///
/// Updates `settings.last_update_check_ts` (and persists settings) after an
/// attempted check, then invokes `on_result` with the discovered update (if any).
pub fn spawn_daily_check(
    state: AppState,
    on_result: impl FnOnce(Option<UpdateInfo>) + Send + 'static,
) -> JoinHandle<Option<UpdateInfo>> {
    std::thread::spawn(move || {
        let now_ts = Utc::now().timestamp();
        let (enabled, last_check_ts) = match state.lock() {
            Ok(guard) => (
                guard.settings.update_check_enabled,
                guard.settings.last_update_check_ts,
            ),
            Err(_) => return None,
        };

        if !should_check_now(enabled, last_check_ts, now_ts) {
            return None;
        }

        let update = check_latest_release_sync(env!("CARGO_PKG_VERSION"))
            .ok()
            .flatten();

        let settings_to_save = state.lock().ok().map(|mut guard| {
            guard.settings.last_update_check_ts = Some(now_ts);
            guard.settings.clone()
        });

        if let Some(settings) = settings_to_save {
            let _ = settings.save();
        }

        on_result(update.clone());
        update
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_semver_handles_valid_inputs() {
        assert_eq!(parse_semver("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("V10.20.30"), Some((10, 20, 30)));
        assert_eq!(parse_semver("  v2.4.1-beta.1  "), Some((2, 4, 1)));
        assert_eq!(parse_semver("1.0.0+build.42"), Some((1, 0, 0)));
        assert_eq!(parse_semver("v3.1.4-rc.2+exp.sha"), Some((3, 1, 4)));
    }

    #[test]
    fn parse_semver_rejects_invalid_inputs() {
        assert_eq!(parse_semver(""), None);
        assert_eq!(parse_semver("1.2"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("v1.two.3"), None);
        assert_eq!(parse_semver("latest"), None);
    }

    #[test]
    fn is_newer_version_compares_semver_tuples() {
        assert!(is_newer_version("0.2.0", "v0.3.0"));
        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("invalid", "1.0.0"));
        assert!(!is_newer_version("1.0.0", "invalid"));
    }

    #[test]
    fn should_check_now_respects_enabled_and_interval() {
        let now = 1_700_000_000;
        assert!(!should_check_now(false, None, now));
        assert!(!should_check_now(false, Some(0), now));
        assert!(should_check_now(true, None, now));
        assert!(!should_check_now(true, Some(now), now));
        assert!(!should_check_now(
            true,
            Some(now - CHECK_INTERVAL_SECS + 1),
            now
        ));
        assert!(should_check_now(
            true,
            Some(now - CHECK_INTERVAL_SECS),
            now
        ));
        assert!(should_check_now(true, Some(now - 200_000), now));
        assert!(!should_check_now(true, Some(now + 100), now));
    }

    #[test]
    fn parse_release_response_returns_update_when_newer() {
        let json = r#"{
            "tag_name": "v0.3.0",
            "html_url": "https://github.com/shreyaskini4/Estus/releases/tag/v0.3.0"
        }"#;
        let info = parse_release_response(json, "0.2.0");
        assert_eq!(
            info,
            Some(UpdateInfo {
                version: "0.3.0".to_string(),
                tag_name: "v0.3.0".to_string(),
                html_url: "https://github.com/shreyaskini4/Estus/releases/tag/v0.3.0".to_string(),
            })
        );
    }

    #[test]
    fn parse_release_response_returns_none_when_same_older_or_invalid() {
        let same = r#"{"tag_name": "v0.2.0", "html_url": "https://example.com"}"#;
        let older = r#"{"tag_name": "v0.1.9", "html_url": "https://example.com"}"#;
        let invalid = r#"{"not_a_release": true}"#;

        assert_eq!(parse_release_response(same, "0.2.0"), None);
        assert_eq!(parse_release_response(older, "0.2.0"), None);
        assert_eq!(parse_release_response(invalid, "0.2.0"), None);
        assert_eq!(parse_release_response("{bad json", "0.2.0"), None);
    }
}
