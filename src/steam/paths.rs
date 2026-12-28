//! Steam install path and accounts (read-only throughout).

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use keyvalues_parser::{PartialVdf, Value};

use crate::system::steam_path;
use crate::t;

/// Difference between a SteamID64 and an accountid.
const STEAMID64_BASE: u64 = 76561197960265728;

/// Worded when shown, in the language of that moment.
#[derive(thiserror::Error, Debug)]
pub enum SteamError {
    NotInstalled,
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, ParseProblem),
}

impl fmt::Display for SteamError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&match self {
            Self::NotInstalled => t!("steam.not_installed"),
            Self::Io(path, e) => t!("steam_files.not_read", path = path.display(), error = e),
            Self::Parse(path, e) => t!("steam_files.not_parsed", path = path.display(), error = e),
        })
    }
}

impl SteamError {
    /// The file does not exist (not installed or not created yet).
    pub(crate) fn is_missing_file(&self) -> bool {
        matches!(self, Self::Io(_, e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    /// The same for the same error, whatever the language was when it occurred.
    pub(crate) fn identity(&self) -> String {
        format!("{self:?}")
    }
}

/// Why a Steam file could not be parsed.
#[derive(Debug)]
pub enum ParseProblem {
    /// What a parser reported.
    Text(String),
    /// The top level is a value instead of a block.
    NotABlock,
    /// The top level does not have this name.
    WrongRoot(&'static str),
    /// Damaged, or in an unknown format.
    Damaged,
}

impl fmt::Display for ParseProblem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&match self {
            Self::Text(text) => text.clone(),
            Self::NotABlock => t!("steam_files.not_a_block"),
            Self::WrongRoot(name) => t!("steam_files.wrong_root", name = name),
            Self::Damaged => t!("steam_files.damaged"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub steamid64: u64,
    pub account_id: u32,
    pub persona_name: String,
    pub most_recent: bool,
}

/// Gets the Steam root folder from where the system has it: on Windows the registry, on Linux the
/// first of the usual folders, or the one used last when there are more.
pub fn steam_root() -> Result<PathBuf, SteamError> {
    steam_path().ok_or(SteamError::NotInstalled)
}

/// Parses the text of loginusers.vdf, keeping only accounts where has_data (accountid) is true; the most recently logged-in one is marked most_recent.
/// This function does not know the path: errors carry only the file name, and list_accounts adds the full path.
pub fn parse_login_users(
    text: &str,
    has_data: impl Fn(u32) -> bool,
) -> Result<Vec<Account>, SteamError> {
    let fail = |problem| SteamError::Parse(PathBuf::from("loginusers.vdf"), problem);
    let vdf = parse_key_values(text).map_err(fail)?;
    let users = vdf
        .value
        .get_obj()
        .ok_or_else(|| fail(ParseProblem::NotABlock))?;
    let mut accounts = Vec::new();
    let mut logins = Vec::new();
    for (id, values) in users.iter() {
        // Keys that are not numbers or not in the individual account range (bad data) are skipped, so the whole file still reads.
        let Ok(steamid64) = id.parse::<u64>() else {
            continue;
        };
        let Some(account_id) = steamid64
            .checked_sub(STEAMID64_BASE)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&id| has_data(id))
        else {
            continue;
        };
        let Some(block) = values.first().and_then(Value::get_obj) else {
            continue;
        };
        let field = |name: &str| {
            block
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .and_then(|(_, v)| v.first())
                .and_then(Value::get_str)
        };
        // Old Steam versions mark MostRecent; current ones have no such key, so look at AutoLogin, then timestamp.
        logins.push((
            field("MostRecent") == Some("1"),
            field("AutoLogin") == Some("1"),
            field("timestamp")
                .and_then(|t| t.parse::<u64>().ok())
                .unwrap_or(0),
        ));
        accounts.push(Account {
            steamid64,
            account_id,
            persona_name: field("PersonaName").unwrap_or_default().to_string(),
            most_recent: false,
        });
    }
    if let Some((account, _)) = accounts
        .iter_mut()
        .zip(logins)
        .filter(|(_, login)| *login > (false, false, 0))
        .max_by_key(|(_, login)| *login)
    {
        account.most_recent = true;
    }
    Ok(accounts)
}

/// Lists the accounts in loginusers.vdf whose userdata folder exists.
pub fn list_accounts(root: &Path) -> Result<Vec<Account>, SteamError> {
    let path = root.join("config").join("loginusers.vdf");
    let text = read_text_with_retry(&path)?;
    let userdata = root.join("userdata");
    parse_login_users(&text, |id| userdata.join(id.to_string()).is_dir()).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

/// Modification time of a file (metadata only); None when the file does not exist or it cannot be read.
pub fn modified_time(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Reads a text file read-only (invalid UTF-8 becomes the replacement character); retries as read_bytes_with_retry does.
pub fn read_text_with_retry(path: &Path) -> Result<String, SteamError> {
    read_bytes_with_retry(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The most levels of blocks a text file may have; Steam's own files have fewer than 10.
const MAX_DEPTH: usize = 64;

/// Parses the text of any of Steam's text files (KeyValues). The parser calls itself for each
/// block in a block, and a stack overflow ends the program and cannot be caught, so the depth
/// is checked before the parser sees the text.
pub fn parse_key_values(text: &str) -> Result<PartialVdf<'_>, ParseProblem> {
    if nested_too_deep(text) {
        return Err(ParseProblem::Damaged);
    }
    keyvalues_parser::parse(text).map_err(|e| ParseProblem::Text(e.to_string()))
}

/// Whether blocks are nested deeper than MAX_DEPTH. Splits the text the way the parser does: a
/// quote or a brace taken differently here could hide the braces after it.
fn nested_too_deep(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let len = match first {
            '{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return true;
                }
                1
            }
            '}' => {
                // One too many is an error to the parser, which stops there.
                depth = depth.saturating_sub(1);
                1
            }
            ' ' | '\t' | '\r' | '\n' => 1,
            '"' => quoted_len(rest),
            '/' if rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
            // Includes another file, which Steam's own files never do. A backslash is no escape
            // in its file name, so it is refused rather than given rules of its own here.
            '#' if depth == 0 && rest.starts_with("#base") => return true,
            // Text without quotes: "//" inside it does not start a comment.
            _ => rest
                .find(['"', '{', '}', ' ', '\t', '\r', '\n'])
                .unwrap_or(rest.len()),
        };
        rest = &rest[len..];
    }
    false
}

/// Length of the quoted text that `text` starts with, both quotes included; all of it when the
/// closing quote is missing.
fn quoted_len(text: &str) -> usize {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            '"' if !escaped => return i + 1,
            _ => escaped = c == '\\' && !escaped,
        }
    }
    text.len()
}

/// Reads a whole file read-only; Steam may be writing it, so on failure it tries 3 times in all, 500 ms apart.
/// std::fs::read opens the file read-only and lets other programs read, write and delete it at the same time (share mode), so it does not block Steam.
/// A missing file does not appear by retrying, so that is reported at once.
pub fn read_bytes_with_retry(path: &Path) -> Result<Vec<u8>, SteamError> {
    const ATTEMPTS: u32 = 3;
    let mut attempt = 1;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(bytes),
            Err(e) if attempt >= ATTEMPTS || e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SteamError::Io(path.to_path_buf(), e));
            }
            Err(_) => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    const SAMPLE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/loginusers.vdf"
    ));

    #[test]
    fn parse_login_users_reads_two_accounts() {
        let mut accounts = parse_login_users(SAMPLE, |_| true).unwrap();
        accounts.sort_by_key(|a| a.account_id);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].steamid64, 76561197960265729);
        assert_eq!(accounts[0].account_id, 1);
        assert_eq!(accounts[0].persona_name, "測試帳號一"); // cjk-ok: persona name in the fixture
        assert!(!accounts[0].most_recent);
        assert_eq!(accounts[1].account_id, 2);
        assert_eq!(accounts[1].persona_name, "Persona Two");
        assert!(accounts[1].most_recent);
    }

    /// Steam may not be installed on this computer; that is the only error there is.
    #[test]
    fn the_root_is_what_the_system_names() {
        match steam_root() {
            Ok(root) => assert_eq!(Some(root), steam_path()),
            Err(e) => assert!(matches!(e, SteamError::NotInstalled) && steam_path().is_none()),
        }
    }

    /// loginusers.vdf with two accounts (accountid 1 and 2), each with the given fields.
    fn two_users(first: &str, second: &str) -> String {
        format!(
            r#""users" {{ "76561197960265729" {{ {first} }} "76561197960265730" {{ {second} }} }}"#
        )
    }

    fn recent_ids(accounts: &[Account]) -> Vec<u32> {
        accounts
            .iter()
            .filter(|a| a.most_recent)
            .map(|a| a.account_id)
            .collect()
    }

    /// Current Steam does not write MostRecent, only AutoLogin and timestamp.
    #[test]
    fn most_recent_falls_back_to_auto_login_then_timestamp() {
        let recent = |first, second| {
            let accounts = parse_login_users(&two_users(first, second), |_| true).unwrap();
            recent_ids(&accounts)
        };
        assert_eq!(
            recent(
                r#""AutoLogin" "0" "timestamp" "1700000000""#,
                r#""AutoLogin" "1" "timestamp" "1700000100""#
            ),
            [2]
        );
        assert_eq!(
            recent(r#""mostrecent" "1""#, r#""AUTOLOGIN" "1" "timestamp" "9""#),
            [1],
            "MostRecent comes first, keys ignore case"
        );
        assert_eq!(
            recent(r#""autologin" "1" "Timestamp" "5""#, r#""Timestamp" "9""#),
            [1],
            "AutoLogin comes before timestamp"
        );
        assert_eq!(
            recent(r#""Timestamp" "10""#, r#""timestamp" "9""#),
            [1],
            "with no marks the largest timestamp wins, compared as numbers"
        );
        assert!(recent("", "").is_empty(), "nothing to go by means no mark");
    }

    /// Temporary Steam root folder for tests; removed when it leaves scope (panics included).
    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("scs-paths-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One block in another, `depth` in all, with `inside` in the innermost.
    fn nested(depth: usize, inside: &str) -> String {
        let (open, close) = (r#""a" {"#.repeat(depth), "}".repeat(depth));
        format!("{open} {inside} {close}")
    }

    fn is_damaged(text: &str) -> bool {
        matches!(parse_key_values(text), Err(ParseProblem::Damaged))
    }

    #[test]
    fn text_files_nested_too_deep_are_damaged() {
        assert!(parse_key_values(&nested(64, "")).is_ok());
        assert!(is_damaged(&nested(65, "")));
        // Blocks next to each other are not nested.
        let siblings = nested(1, &r#""b" { "c" "d" }"#.repeat(100));
        assert!(parse_key_values(&siblings).is_ok());
    }

    /// Only the braces that the parser takes for blocks count.
    #[test]
    fn depth_counts_only_the_braces_of_blocks() {
        for inside in [
            r#""k" "{{{""#,
            r#""k" "\"{{{""#,
            r#""k" "\\" "{{{" "v""#,
            "// {{{ \"\n",
            // Only at the top level does it include a file.
            r#"#base "x""#,
        ] {
            let text = nested(64, inside);
            assert!(parse_key_values(&text).is_ok(), "{inside}");
        }
        // Text that could hide the braces after it from the count, but not from the parser.
        for before in [
            r#""k" "}}}""#,
            r#""k" "\\""#,
            "// }}} \"\n",
            "k v//",
            "k//\"v\"",
            "k /\"v\"",
        ] {
            let text = nested(1, &format!("{before} {}", nested(64, "")));
            assert!(is_damaged(&text), "{before}");
        }
        assert!(is_damaged(&format!("#base \"x\\\"\n{}", nested(65, ""))));
    }

    /// Every reader of a text file goes through the check of the depth.
    #[test]
    fn every_text_file_has_the_depth_limit() {
        use crate::steam::{installed, localconfig};
        let deep = nested(65, "");
        let fields = r#""appid" "10" "StateFlags" "4" "installdir" "Game""#;
        let manifest = |more: &str| format!(r#""AppState" {{ {fields} {more} }}"#);
        let damaged = |e| matches!(e, SteamError::Parse(_, ParseProblem::Damaged));
        assert!(parse_login_users(&deep, |_| true).is_err_and(damaged));
        assert!(localconfig::parse_localconfig(&deep).is_err_and(damaged));
        assert!(installed::parse_library_folders(&deep).is_err_and(damaged));
        assert!(installed::parse_app_manifest(&manifest("")).is_some());
        assert!(installed::parse_app_manifest(&manifest(&deep)).is_none());
        assert!(installed::parse_install_dir(&manifest("")).is_some());
        assert!(installed::parse_install_dir(&manifest(&deep)).is_none());
    }

    #[test]
    fn list_accounts_parse_error_has_full_path() {
        let root = TempRoot::new("bad-login");
        let config = root.0.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("loginusers.vdf"), "{{{").unwrap();
        match list_accounts(&root.0) {
            Err(SteamError::Parse(p, _)) => assert_eq!(p, config.join("loginusers.vdf")),
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    #[test]
    fn list_accounts_keeps_only_accounts_with_userdata() {
        let root = TempRoot::new("accounts");
        let config = root.0.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("loginusers.vdf"), SAMPLE).unwrap();
        std::fs::create_dir_all(root.0.join("userdata").join("2")).unwrap();
        let accounts = list_accounts(&root.0).unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].account_id, 2);
        assert_eq!(accounts[0].persona_name, "Persona Two");
    }

    /// When the auto-login account has no userdata, the most recently logged-in of the rest is chosen.
    #[test]
    fn most_recent_is_picked_among_accounts_with_userdata() {
        let root = TempRoot::new("recent");
        let config = root.0.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let text = two_users(
            r#""AutoLogin" "1" "timestamp" "9""#,
            r#""AutoLogin" "0" "timestamp" "5""#,
        );
        std::fs::write(config.join("loginusers.vdf"), text).unwrap();
        std::fs::create_dir_all(root.0.join("userdata").join("2")).unwrap();
        assert_eq!(recent_ids(&list_accounts(&root.0).unwrap()), [2]);
    }

    #[test]
    fn read_text_with_retry_reads_lossy_utf8() {
        let root = TempRoot::new("read-ok");
        let p = root.0.join("a.vdf");
        std::fs::write(&p, b"\"k\" \"\xE4\xB8\xAD\xFF\"").unwrap();
        assert_eq!(read_text_with_retry(&p).unwrap(), "\"k\" \"中\u{FFFD}\""); // cjk-ok: the decoded bytes E4 B8 AD
    }

    #[test]
    fn read_text_with_retry_missing_file_fails_fast() {
        let root = TempRoot::new("missing");
        let start = std::time::Instant::now();
        let r = read_text_with_retry(&root.0.join("nope.vdf"));
        assert!(
            matches!(&r, Err(SteamError::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound)
        );
        assert!(
            start.elapsed() < Duration::from_millis(400),
            "a missing file should not be retried: took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn parse_login_users_skips_invalid_steamid() {
        // Keys below the SteamID64 base are skipped like non-numeric keys; the other accounts read as usual.
        let text = "\"users\" { \"76561197960265729\" { \"PersonaName\" \"A\" } \"12345\" { \"PersonaName\" \"B\" } }";
        assert_eq!(
            parse_login_users(text, |_| true)
                .map(|a| a.len())
                .map_err(|e| e.to_string()),
            Ok(1)
        );
    }

    #[test]
    fn parse_login_users_rejects_garbage() {
        assert!(matches!(
            parse_login_users("{{{", |_| true),
            Err(SteamError::Parse(..))
        ));
    }

    #[test]
    fn errors_in_both_languages() {
        let file = || PathBuf::from("a.vdf");
        let parse = |problem| SteamError::Parse(file(), problem);
        let cases = [
            (
                SteamError::NotInstalled,
                "Steam was not found on this computer",
                "找不到 Steam 安裝", // cjk-ok: zh-TW wording
            ),
            (
                SteamError::Io(file(), std::io::Error::other("locked")),
                "Could not read a.vdf: locked",
                "讀取 a.vdf 失敗：locked", // cjk-ok: zh-TW wording
            ),
            (
                parse(ParseProblem::Text("x".into())),
                "Could not understand a.vdf: x",
                "解析 a.vdf 失敗：x", // cjk-ok: zh-TW wording
            ),
            (
                parse(ParseProblem::NotABlock),
                "Could not understand a.vdf: the top level is not a block",
                "解析 a.vdf 失敗：最上層不是區塊", // cjk-ok: zh-TW wording
            ),
            (
                parse(ParseProblem::WrongRoot("AppState")),
                "Could not understand a.vdf: the top level is not AppState",
                "解析 a.vdf 失敗：最上層不是 AppState", // cjk-ok: zh-TW wording
            ),
            (
                parse(ParseProblem::Damaged),
                "Could not understand a.vdf: the file is damaged or its format is unknown",
                "解析 a.vdf 失敗：檔案損壞或格式不認得", // cjk-ok: zh-TW wording
            ),
        ];
        for (error, en, zh) in cases {
            assert_eq!(error.to_string(), en);
            let identity = error.identity();
            with_lang(Lang::ZhTw, || {
                assert_eq!(error.to_string(), zh);
                assert_eq!(error.identity(), identity, "the same in every language");
            });
        }
    }

    #[test]
    fn different_errors_have_different_identities() {
        let parse = |file: &str, text: &str| {
            SteamError::Parse(file.into(), ParseProblem::Text(text.into())).identity()
        };
        assert_eq!(parse("a", "x"), parse("a", "x"));
        assert_ne!(parse("a", "x"), parse("b", "x"));
        assert_ne!(parse("a", "x"), parse("a", "y"));
    }
}
