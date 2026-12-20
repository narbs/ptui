//! Shared "is there a newer ptui?" logic, used by `ptui upgrade` and the
//! passive one-line notice printed after the TUI exits.
//!
//! The latest release tag is fetched from the GitHub releases API and cached
//! for 24h in `version_cache.json` under the config directory. The cache is
//! keyed by the running CLI version, so a freshly upgraded binary re-checks.

use std::cmp::Ordering;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const REPO: &str = "narbs/ptui";
const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/narbs/ptui/releases/latest";
const VERSION_CACHE_FILE: &str = "version_cache.json";
const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
/// Set to any non-empty value to turn off the passive update notice.
pub const NO_UPDATE_CHECK_ENV: &str = "PTUI_NO_UPDATE_CHECK";

/// The version of the running binary.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

// -- Semver comparison --------------------------------------------------------

/// A parsed MAJOR.MINOR.PATCH[-pre] version. Build metadata (+...) is ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    core: (u64, u64, u64),
    pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('v');
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
        let v = (it.next()??, it.next()??, it.next()??);
        if it.next().is_some() {
            return None;
        }
        Some(Self { core: v, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A pre-release sorts before the release it precedes.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// True when candidate is a strictly newer version than current.
/// Unparseable input is never considered newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

// -- Fetching -----------------------------------------------------------------

/// Fetch the latest release version from GitHub, without the leading v.
/// Always hits the network and refreshes the cache.
pub fn fetch_latest(timeout: Duration) -> Result<String, String> {
    let body = crate::upgrade::http_get_string(LATEST_RELEASE_URL, timeout)
        .map_err(|e| format!("could not reach GitHub to check for the latest release: {e}"))?;
    let json: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| "could not parse the GitHub release response".to_string())?;
    let tag = json
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "GitHub release response has no tag_name".to_string())?
        .trim_start_matches('v')
        .to_string();
    if Version::parse(&tag).is_none() {
        return Err(format!("latest release tag {tag:?} is not a version"));
    }
    let mut cache = load_cache().unwrap_or_default();
    cache.latest = tag.clone();
    cache.checked_at = now_secs();
    cache.cli_version = current_version().to_string();
    save_cache(&cache);
    Ok(tag)
}

/// Latest version from the cache if it is fresh, otherwise from GitHub.
#[allow(dead_code)]
pub fn latest_version(timeout: Duration) -> Result<String, String> {
    if let Some(latest) = fresh_cached_latest() {
        return Ok(latest);
    }
    fetch_latest(timeout)
}

// -- Cache --------------------------------------------------------------------

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VersionCache {
    pub latest: String,
    /// Seconds since the Unix epoch when the latest version was fetched.
    pub checked_at: u64,
    pub cli_version: String,
    /// When the passive notice was last shown (epoch secs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_at: Option<u64>,
}

impl VersionCache {
    /// Fresh = written by this CLI version within the TTL.
    fn is_fresh(&self, now: u64) -> bool {
        self.cli_version == current_version()
            && !self.latest.is_empty()
            && now.saturating_sub(self.checked_at) < CACHE_TTL_SECS
    }
}

fn cache_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|p| p.join("ptui"))
}

fn cache_path() -> Option<PathBuf> {
    cache_dir().map(|p| p.join(VERSION_CACHE_FILE))
}

fn load_cache() -> Option<VersionCache> {
    let data = std::fs::read_to_string(cache_path()?).ok()?;
    serde_json::from_str(&data).ok()
}

fn save_cache(cache: &VersionCache) {
    let Some(path) = cache_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_string(cache) {
        let _ = std::fs::write(&path, data);
    }
}

/// The cached latest version, if the cache is fresh.
pub fn fresh_cached_latest() -> Option<String> {
    load_cache()
        .filter(|c| c.is_fresh(now_secs()))
        .map(|c| c.latest)
}

// -- Passive notice -----------------------------------------------------------

/// Whether the passive notice may run at all: an interactive terminal on
/// stderr, not CI, not opted out.
pub fn notice_enabled() -> bool {
    let env_set = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty());
    !env_set(NO_UPDATE_CHECK_ENV) && !env_set("CI") && std::io::stderr().is_terminal()
}

/// Make sure the cache is fresh, fetching with a short timeout if needed.
/// Errors are swallowed: the notice must never break anything.
pub fn refresh_cache_quietly() {
    if fresh_cached_latest().is_none() {
        let _ = fetch_latest(Duration::from_secs(2));
    }
}

/// The line to show if a newer version is cached and the user has not been
/// told in the last 24h. Records that the notice was shown. The message is
/// localized through the supplied bundle.
pub fn take_notice(loc: &crate::localization::Localization) -> Option<String> {
    let mut cache = load_cache()?;
    let now = now_secs();
    if !cache.is_fresh(now) || !is_newer(&cache.latest, current_version()) {
        return None;
    }
    if cache
        .notified_at
        .is_some_and(|t| now.saturating_sub(t) < CACHE_TTL_SECS)
    {
        return None;
    }
    cache.notified_at = Some(now);
    save_cache(&cache);
    let args = fluent::fluent_args![
        "latest" => cache.latest.as_str(),
        "current" => current_version()
    ];
    Some(loc.get_with_args("upgrade_notice", Some(&args)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(Version::parse("v1.2.3").unwrap().core, (1, 2, 3));
        assert_eq!(Version::parse("2.7.6").unwrap().core, (2, 7, 6));
        assert_eq!(
            Version::parse("1.0.0-rc1").unwrap().pre.as_deref(),
            Some("rc1")
        );
        assert_eq!(Version::parse("1.0.0+abc").unwrap().core, (1, 0, 0));
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("x.y.z").is_none());
        assert!(Version::parse("1.2.3-").is_none());
        assert!(Version::parse("").is_none());
    }

    #[test]
    fn compares_numerically_not_lexically() {
        assert!(is_newer("0.2.10", "0.2.9"));
        assert!(!is_newer("0.2.9", "0.2.10"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("2.7.6", "2.7.6"));
    }

    #[test]
    fn dev_build_newer_than_release_is_not_outdated() {
        assert!(!is_newer("2.7.5", "2.7.6"));
    }

    #[test]
    fn prerelease_sorts_before_release() {
        assert!(is_newer("1.0.0", "1.0.0-rc1"));
        assert!(!is_newer("1.0.0-rc1", "1.0.0"));
        assert!(is_newer("1.0.0-rc2", "1.0.0-rc1"));
    }

    #[test]
    fn garbage_is_never_newer() {
        assert!(!is_newer("", "0.1.0"));
        assert!(!is_newer("latest", "0.1.0"));
        assert!(!is_newer("1.0.0", "garbage"));
    }

    #[test]
    fn cache_roundtrip_and_old_format_compat() {
        let cache = VersionCache {
            latest: "3.0.0".into(),
            checked_at: now_secs(),
            cli_version: current_version().into(),
            notified_at: None,
        };
        let json = serde_json::to_string(&cache).unwrap();
        assert!(!json.contains("notified_at"));
        let back: VersionCache = serde_json::from_str(&json).unwrap();
        assert_eq!(back.latest, "3.0.0");
        assert!(back.is_fresh(now_secs()));
    }

    #[test]
    fn cache_freshness() {
        let now = now_secs();
        let mut c = VersionCache {
            latest: "9.9.9".into(),
            checked_at: now.saturating_sub(CACHE_TTL_SECS + 10),
            cli_version: current_version().into(),
            notified_at: None,
        };
        assert!(!c.is_fresh(now), "older than TTL");
        c.checked_at = now;
        assert!(c.is_fresh(now));
        c.cli_version = "0.0.1".into();
        assert!(!c.is_fresh(now), "written by a different CLI version");
    }
}
