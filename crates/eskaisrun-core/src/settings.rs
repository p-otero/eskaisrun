//! What the Settings view offers for each of its rows.

use crate::web::SearchEngine;

/// Actions of a Settings row. `Enter` runs the first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingAction {
    ChangeShortcut,
    ResetShortcut,
    SearchWith(SearchEngine),
    TurnUpdatesOn,
    TurnUpdatesOff,
    CheckNow,
    OpenDownload,
    RecordAgain,
}

impl SettingAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChangeShortcut => "Change Shortcut",
            Self::ResetShortcut => "Reset to Alt+Space",
            Self::SearchWith(SearchEngine::Google) => "Use Google",
            Self::SearchWith(SearchEngine::DuckDuckGo) => "Use DuckDuckGo",
            Self::SearchWith(SearchEngine::Bing) => "Use Bing",
            Self::SearchWith(SearchEngine::Brave) => "Use Brave",
            Self::TurnUpdatesOn => "Turn On",
            Self::TurnUpdatesOff => "Turn Off",
            Self::CheckNow => "Check Now",
            Self::OpenDownload => "Open Download Page",
            Self::RecordAgain => "Record Again",
        }
    }
}

/// `major.minor.patch`, with or without a leading `v`. Anything else is not a release.
fn version_parts(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.strip_prefix('v').unwrap_or(version).split('.');
    let mut next = || {
        let part = parts.next()?;
        part.bytes().all(|byte| byte.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let version = [next()?, next()?, next()?];
    parts.next().is_none().then_some(version)
}

/// Version of a release tag, written the way this program writes its own.
#[must_use]
pub fn release_version(tag: &str) -> Option<String> {
    version_parts(tag).map(|[major, minor, patch]| format!("{major}.{minor}.{patch}"))
}

/// Whether `candidate` is a later version than `current`.
#[must_use]
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (version_parts(candidate), version_parts(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("0.2.9", "0.3.0"));
    }

    #[test]
    fn only_plain_releases_count() {
        assert_eq!(release_version("v0.3.0").as_deref(), Some("0.3.0"));
        for tag in ["", "v1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-beta", "1.2.+3", "1..3", "../../x"]
        {
            assert_eq!(release_version(tag), None, "{tag}");
            assert!(!is_newer(tag, "0.0.1"), "{tag}");
        }
    }
}
