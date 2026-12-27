//! Parses Steam's localconfig.vdf (local play time and last played time, read-only).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use keyvalues_parser::{Obj, Value};

use super::paths::{parse_key_values, read_text_with_retry};
use super::{ParseProblem, SteamError};

const FILE_NAME: &str = "localconfig.vdf";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalPlay {
    pub playtime_min: u32,
    /// Unix seconds; None when missing or 0. As Steam gives it: see last_played_date for one that is no date.
    pub last_played: Option<i64>,
}

/// Gets a child block, ignoring case.
fn child<'a>(obj: &'a Obj<'a>, name: &str) -> Option<&'a Obj<'a>> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, vs)| vs.iter().find_map(Value::get_obj))
}

/// Gets a string field, ignoring case.
fn field<'a>(obj: &'a Obj<'a>, name: &str) -> Option<&'a str> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, vs)| vs.iter().find_map(Value::get_str))
}

/// Parses the file text; only UserLocalConfigStore > Software > Valve > Steam > apps counts.
/// This function does not know the path: errors carry only the file name, and load_localconfig adds the full path.
pub fn parse_localconfig(text: &str) -> Result<HashMap<u32, LocalPlay>, SteamError> {
    let fail = |problem| SteamError::Parse(PathBuf::from(FILE_NAME), problem);
    let vdf = parse_key_values(text).map_err(fail)?;
    if !vdf.key.eq_ignore_ascii_case("UserLocalConfigStore") {
        return Err(fail(ParseProblem::WrongRoot("UserLocalConfigStore")));
    }
    let root = vdf
        .value
        .get_obj()
        .ok_or_else(|| fail(ParseProblem::NotABlock))?;
    let apps = ["Software", "Valve", "Steam", "apps"]
        .iter()
        .try_fold(root, |obj, name| child(obj, name));
    let mut out = HashMap::new();
    let Some(apps) = apps else {
        return Ok(out);
    };
    for (id, values) in apps.iter() {
        let Ok(appid) = id.parse::<u32>() else {
            continue;
        };
        let Some(block) = values.iter().find_map(Value::get_obj) else {
            continue;
        };
        let playtime_min = field(block, "Playtime")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let last_played = field(block, "LastPlayed")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&t| t != 0);
        out.insert(
            appid,
            LocalPlay {
                playtime_min,
                last_played,
            },
        );
    }
    Ok(out)
}

/// Path of the given account's localconfig.vdf.
pub fn localconfig_path(root: &Path, account_id: u32) -> PathBuf {
    root.join("userdata")
        .join(account_id.to_string())
        .join("config")
        .join(FILE_NAME)
}

/// Reads the given account's localconfig.vdf.
pub fn load_localconfig(
    root: &Path,
    account_id: u32,
) -> Result<HashMap<u32, LocalPlay>, SteamError> {
    let path = localconfig_path(root, account_id);
    let text = read_text_with_retry(&path)?;
    parse_localconfig(&text).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/localconfig.vdf"
    ));

    /// Temporary folder for tests; removed when it leaves scope (panics included).
    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn playtime_and_last_played_parsed() {
        let m = parse_localconfig(SAMPLE).unwrap();
        assert_eq!(
            m[&10],
            LocalPlay {
                playtime_min: 1200,
                last_played: Some(1700000200)
            }
        );
    }

    #[test]
    fn missing_last_played_is_none() {
        let m = parse_localconfig(SAMPLE).unwrap();
        assert_eq!(m[&20].playtime_min, 5);
        assert_eq!(m[&20].last_played, None);
    }

    #[test]
    fn zero_last_played_is_none() {
        let m = parse_localconfig(SAMPLE).unwrap();
        assert_eq!(m[&30].playtime_min, 12);
        assert_eq!(m[&30].last_played, None);
    }

    #[test]
    fn other_apps_blocks_ignored() {
        let m = parse_localconfig(SAMPLE).unwrap();
        assert!(!m.contains_key(&99));
        assert!(!m.contains_key(&98));
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn garbage_is_err() {
        assert!(matches!(
            parse_localconfig("{{{"),
            Err(SteamError::Parse(..))
        ));
    }

    #[test]
    fn load_localconfig_reads_account_file() {
        let root = std::env::temp_dir().join(format!("scs-lc-ok-{}", std::process::id()));
        let _guard = TempRoot(root.clone());
        let dir = root.join("userdata/8/config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), SAMPLE).unwrap();
        let m = load_localconfig(&root, 8).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[&10].playtime_min, 1200);
        // Another account has no file: a read error.
        assert!(matches!(
            load_localconfig(&root, 9),
            Err(SteamError::Io(..))
        ));
    }

    #[test]
    fn load_localconfig_reports_full_path_on_parse_error() {
        let root = std::env::temp_dir().join(format!("scs-lc-test-{}", std::process::id()));
        let _guard = TempRoot(root.clone());
        let dir = root.join("userdata/7/config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "{{{").unwrap();
        match load_localconfig(&root, 7).unwrap_err() {
            SteamError::Parse(p, _) => assert!(p.starts_with(&root) && p.ends_with(FILE_NAME)),
            other => panic!("unexpected: {other:?}"),
        }
    }
}
