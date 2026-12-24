//! Names of the app, and the environment an `App` runs in: where its data is, which Steam
//! folder it reads, where the API key is kept, and what it may do.

use std::fmt;
use std::path::PathBuf;

use crate::secrets::{KeyStore, SystemKeyStore};
use crate::steam::SteamError;
use crate::steam::paths::steam_root;
use crate::system::{data_base, temporary_base};
use crate::t;

/// Machine-readable name: the data folder, the service in the key store, the User-Agent and
/// the names of exported files.
pub const APP_ID: &str = "buy-and-hold";
/// Display name, the same in every language.
pub const APP_NAME: &str = "Buy and Hold";

/// What the app may do besides reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Network requests and writes to the app's own data.
    Full,
    /// No network.
    Offline,
    /// No network, no writes.
    ReadOnly,
}

impl Access {
    /// Whether the background worker, which makes every network request, may run.
    pub(crate) fn allows_network(self) -> bool {
        self == Self::Full
    }
}

/// Everything an `App` takes from the outside. Does not derive `Debug`: the key store may hold
/// the API key.
pub struct AppEnv {
    /// The app's own folder, `%LOCALAPPDATA%\buy-and-hold`; on Linux
    /// `$XDG_DATA_HOME/buy-and-hold`, by default in `~/.local/share`; on macOS in
    /// `~/Library/Application Support`.
    pub root: PathBuf,
    /// `None` when Steam is not installed.
    pub steam_root: Option<PathBuf>,
    pub key_store: Box<dyn KeyStore + Send + Sync>,
    pub access: Access,
}

/// What was not found while looking up the environment. The settings with the language are not
/// read yet then, so word it after the App has started.
#[derive(Debug)]
pub enum EnvProblem {
    NoUserFolder,
    Steam(SteamError),
}

impl fmt::Display for EnvProblem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NoUserFolder => f.write_str(&t!("env.no_user_folder")),
            Self::Steam(e) => e.fmt(f),
        }
    }
}

impl AppEnv {
    /// The environment of the installed app, and the problems to show the user. Only looks up
    /// locations: it creates nothing and does not read the API key.
    pub fn system() -> (Self, Vec<EnvProblem>) {
        let mut problems = Vec::new();
        let root = root_in(data_base(), &mut problems);
        let steam_root = steam_root()
            .map_err(|e| problems.push(EnvProblem::Steam(e)))
            .ok();
        let env = Self {
            root,
            steam_root,
            key_store: Box::new(SystemKeyStore::default()),
            access: Access::Full,
        };
        (env, problems)
    }

    /// Settings, databases and thumbnails.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// The web view's own files (WebView2, on Linux WebKitGTK; macOS keeps them elsewhere).
    pub fn webview_dir(&self) -> PathBuf {
        self.root.join("webview")
    }
}

/// The app's folder inside `base`, or inside the temporary folder when there is no `base`.
fn root_in(base: Option<PathBuf>, problems: &mut Vec<EnvProblem>) -> PathBuf {
    base.unwrap_or_else(|| {
        problems.push(EnvProblem::NoUserFolder);
        temporary_base()
    })
    .join(APP_ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn data_and_webview_are_separate_folders_in_the_root() {
        let (mut env, _) = AppEnv::system();
        env.root = PathBuf::from("root");
        assert_eq!(env.data_dir(), PathBuf::from("root").join("data"));
        assert_eq!(env.webview_dir(), PathBuf::from("root").join("webview"));
    }

    #[test]
    fn system_environment_has_full_access_to_the_app_folder() {
        let (env, _) = AppEnv::system();
        assert!(env.root.is_absolute(), "{}", env.root.display());
        assert_eq!(env.root.file_name().unwrap(), "buy-and-hold");
        assert_eq!(env.access, Access::Full);
    }

    #[test]
    fn missing_user_folder_falls_back_to_the_temporary_folder() {
        let mut problems = Vec::new();
        let base = std::env::temp_dir().join("base");
        assert_eq!(
            root_in(Some(base.clone()), &mut problems),
            base.join("buy-and-hold")
        );
        assert!(problems.is_empty(), "{problems:?}");
        let root = root_in(None, &mut problems);
        #[cfg(windows)]
        assert_eq!(root, std::env::temp_dir().join("buy-and-hold"));
        // A folder of its own in between, see temporary_base.
        #[cfg(not(windows))]
        assert_eq!(
            root.parent().and_then(|p| p.parent()),
            Some(&*std::env::temp_dir())
        );
        assert!(root.ends_with("buy-and-hold"));
        assert_eq!(problems.len(), 1);
        assert_eq!(
            problems[0].to_string(),
            "The user folder was not found, so the temporary folder is used"
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                problems[0].to_string(),
                "找不到使用者資料夾，改用暫存資料夾" // cjk-ok: zh-TW wording
            );
            let steam = EnvProblem::Steam(SteamError::NotInstalled);
            assert_eq!(steam.to_string(), "找不到 Steam 安裝"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn only_full_access_allows_network() {
        assert!(Access::Full.allows_network());
        assert!(!Access::Offline.allows_network());
        assert!(!Access::ReadOnly.allows_network());
    }

    /// The demo (src/demo.rs) is only in builds that ask for it: not by default, and neither the
    /// installer nor a release asks for it.
    #[test]
    fn demo_mode_is_left_out_of_other_builds() {
        let cargo = include_str!("../Cargo.toml");
        let features = cargo.split("[features]").nth(1).unwrap();
        let features = features.split("\n[").next().unwrap();
        assert!(features.contains("\ndemo = []"), "{features}");
        assert!(!features.contains("default"), "{features}");
        let lib = include_str!("lib.rs");
        assert!(lib.contains("#[cfg(feature = \"demo\")]\npub mod demo;"));
        let package: serde_json::Value =
            serde_json::from_str(include_str!("../package.json")).unwrap();
        for script in ["tauri", "installer", "build"] {
            let text = package["scripts"][script].as_str().unwrap();
            assert!(!text.contains("demo"), "{script}: {text}");
        }
        for (name, text) in [
            (
                "release.yml",
                include_str!("../.github/workflows/release.yml"),
            ),
            ("tauri.conf.json", include_str!("../tauri.conf.json")),
        ] {
            assert!(!text.contains("demo"), "{name}");
        }
    }

    /// The installer uses `%LOCALAPPDATA%\<productName>`, next to the data folder.
    #[test]
    fn tauri_config_uses_the_same_names() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["productName"], APP_NAME);
        assert_eq!(config["identifier"], "io.github.edwardlee23.buy-and-hold");
        assert!(config.get("version").is_none(), "Cargo.toml has it");
        assert!(!APP_NAME.eq_ignore_ascii_case(APP_ID));
    }
}
