//! What the app asks of macOS (see mod.rs, and unix.rs for what Linux shares). Experimental: it is
//! written from the documentation, and only CI builds and tests it. No one has tried it on a Mac.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::Path;
use std::process::Command;

use objc2_foundation::NSLocale;

use super::unix::{OPENER_WAIT, check_folder, run_opener};

/// Where Steam is in the home folder.
pub(super) const STEAM_FOLDERS: [&str; 1] = ["Library/Application Support/Steam"];

/// The tag of the first language the user prefers, such as zh-Hant-TW.
pub(crate) fn ui_language() -> Option<String> {
    let first = NSLocale::preferredLanguages().firstObject()?;
    Some(first.to_string())
}

/// The code of the region the user chose, such as TW. macOS has regionCode since version 14, which
/// is the oldest that tauri.macos.conf.json allows: countryCode, which is older, can miss a region
/// that differs from that of the language.
pub(crate) fn geo_name() -> Option<String> {
    let code = NSLocale::currentLocale().regionCode()?;
    Some(code.to_string())
}

/// Opens an address or a folder with the program macOS has for it.
#[cfg(not(test))]
const OPENER: &str = "/usr/bin/open";
/// Does not exist: tests open nothing and see the message for a failure.
#[cfg(test)]
const OPENER: &str = "/buy-and-hold-test-no-such-program";

pub(crate) fn open(url: impl AsRef<OsStr>) -> io::Result<()> {
    run_opener(Command::new(OPENER).arg(url), OPENER_WAIT)
}

/// Opens a folder in the Finder, which is named because open would start a folder called x.app.
/// Anything else is refused.
pub(crate) fn open_folder(folder: &Path) -> io::Result<()> {
    check_folder(folder)?;
    let mut opener = Command::new(OPENER);
    run_opener(opener.args(["-a", "Finder"]).arg(folder), OPENER_WAIT)
}

/// Whether a game can get a shortcut on the desktop: not here, so the menu has no such item. The
/// four below are only what the other systems have, and write nothing.
pub(crate) const HAS_SHORTCUTS: bool = false;

pub(crate) const SHORTCUT_EXTENSION: &str = "";

pub(crate) const MAX_SHORTCUT_BYTES: usize = usize::MAX;

pub(crate) fn create_shortcut(_path: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(crate) fn shortcut_text(_name: &str, _url: &str, _icon: Option<&Path>) -> String {
    String::new()
}

/// None: there is no list without another library, and without one the demo only leaves the folders
/// of its earlier runs in the temporary folder.
#[cfg(feature = "demo")]
pub(crate) fn process_list() -> Option<Vec<(u32, String)>> {
    None
}

#[cfg(test)]
mod tests {
    use super::super::unix::tests::TempDir;
    use super::super::unix::{data_base, last_used, steam_folders_in};
    use super::*;
    use crate::i18n::{Lang, lang_from_tag, system_lang};
    use crate::region::{Region, system_region};

    #[test]
    fn steam_is_found_where_someone_signed_in() {
        let home = TempDir::new("steam");
        assert!(steam_folders_in(&home.0).is_empty());
        let steam = home.steam("Library/Application Support/Steam", 0);
        assert_eq!(steam_folders_in(&home.0), [&*steam]);
        assert_eq!(last_used(steam_folders_in(&home.0)), Some(steam.clone()));
        std::fs::remove_file(steam.join("config/loginusers.vdf")).unwrap();
        assert_eq!(steam_folders_in(&home.0), [&*steam], "still Steam's");
        assert_eq!(last_used(steam_folders_in(&home.0)), None);
    }

    #[test]
    fn the_data_is_in_application_support() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        let want = home.join("Library/Application Support");
        assert_eq!(data_base(), Some(want));
    }

    #[test]
    fn macos_tells_its_language() {
        let tag = ui_language().expect("macOS has a preferred language");
        assert!(tag.is_ascii() && !tag.is_empty(), "{tag}");
        assert_eq!(system_lang(), lang_from_tag(&tag));
        // The form of its tags, with the script before the region.
        assert_eq!(lang_from_tag("zh-Hant-TW"), Lang::ZhTw);
    }

    #[test]
    fn the_region_of_this_computer() {
        let code = geo_name().unwrap_or_default();
        assert!(code.is_empty() || (2..=3).contains(&code.len()), "{code}");
        assert_eq!(system_region(), Region::from_geo(&code));
    }

    #[test]
    fn no_shortcut_is_ever_written() {
        let dir = TempDir::new("shortcut");
        let path = dir.0.join("a");
        let err = create_shortcut(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(!path.exists());
    }
}
