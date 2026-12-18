//! When to look for a new version, and whether to offer the one found. The download and the
//! installation are in the shell; these rules decide only when.

use serde::{Deserialize, Serialize};

/// An automatic check runs at most once in this many seconds.
pub const CHECK_INTERVAL_SECS: i64 = 86_400;

/// The update choices in settings.json; a file from before there were updates has none, and gets
/// the defaults.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct UpdateSettings {
    /// Look for a new version in the background after the start.
    pub auto_check: bool,
    /// The version the user chose to skip; a later version is offered again.
    pub skipped: Option<String>,
    /// When the last automatic check ran, in Unix seconds.
    pub last_check: Option<i64>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            skipped: None,
            last_check: None,
        }
    }
}

/// Whether to check automatically now. A last check in the future means the clock was ahead
/// then, so it does not wait for that time.
pub fn should_check(s: &UpdateSettings, now: i64) -> bool {
    s.auto_check
        && s.last_check
            .is_none_or(|last| last > now || now.saturating_sub(last) >= CHECK_INTERVAL_SECS)
}

/// Whether to offer the version found. A check the user asked for offers a skipped version too.
pub fn should_offer(s: &UpdateSettings, version: &str, manual: bool) -> bool {
    manual || s.skipped.as_deref() != Some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn checked(last_check: Option<i64>) -> UpdateSettings {
        UpdateSettings {
            last_check,
            ..UpdateSettings::default()
        }
    }

    #[test]
    fn checks_at_most_once_a_day() {
        assert!(should_check(&checked(None), NOW), "never checked");
        assert!(!should_check(&checked(Some(NOW)), NOW), "just checked");
        assert!(!should_check(&checked(Some(NOW - 86_399)), NOW));
        assert!(should_check(&checked(Some(NOW - 86_400)), NOW));
        assert!(should_check(&checked(Some(i64::MIN)), NOW), "no overflow");
    }

    #[test]
    fn a_last_check_in_the_future_does_not_hold_checks_back() {
        assert!(should_check(&checked(Some(NOW + 1)), NOW));
    }

    #[test]
    fn turned_off_never_checks() {
        let off = UpdateSettings {
            auto_check: false,
            ..UpdateSettings::default()
        };
        assert!(!should_check(&off, NOW));
        let off_ahead = UpdateSettings {
            last_check: Some(NOW + 1),
            ..off
        };
        assert!(!should_check(&off_ahead, NOW));
    }

    #[test]
    fn a_skipped_version_is_offered_only_when_asked() {
        let s = UpdateSettings {
            skipped: Some("1.1.0".into()),
            ..UpdateSettings::default()
        };
        assert!(!should_offer(&s, "1.1.0", false));
        assert!(should_offer(&s, "1.2.0", false));
        assert!(should_offer(&s, "1.1.0", true));
        assert!(should_offer(&s, "1.2.0", true));
        assert!(should_offer(&UpdateSettings::default(), "1.1.0", false));
    }

    #[test]
    fn defaults_check_automatically() {
        let s: UpdateSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, UpdateSettings::default());
        assert!(s.auto_check);
        assert_eq!((s.skipped, s.last_check), (None, None));
        let s: UpdateSettings = serde_json::from_str(r#"{"skipped": "1.1.0"}"#).unwrap();
        assert!(s.auto_check, "a missing field keeps its default");
    }
}
