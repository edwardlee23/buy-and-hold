//! What the app asks of Linux (see mod.rs, and unix.rs for what macOS shares). There is no one place to ask: Steam is looked for in
//! the folders its packages use, the language and the region come from the environment variables of
//! the locale, and the desktop opens things through xdg-open.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::unix::{OPENER_WAIT, check_folder, run_opener};

/// Where Steam can be in the home folder, the usual place first: its own package, the links that
/// it makes to its folder wherever that is, and Flatpak.
pub(super) const STEAM_FOLDERS: [&str; 4] = [
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
];

/// The language the user reads, as a tag such as de-AT: the variables in the order gettext looks
/// at them.
pub(crate) fn ui_language() -> Option<String> {
    language_tag(["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(variable))
}

/// The country of the locale for amounts of money, such as AT; None when it names none (C, POSIX).
pub(crate) fn geo_name() -> Option<String> {
    territory(["LC_ALL", "LC_MONETARY", "LANG"].map(variable))
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// The tag for the first of the values that is not empty. LANGUAGE can be a list with colons,
/// whose first entry counts; a locale has none.
fn language_tag(values: [Option<String>; 4]) -> Option<String> {
    let mut entries = (values.iter().flatten()).filter_map(|v| v.split(':').next());
    let locale = entries.find(|entry| !entry.is_empty())?;
    Some(without_encoding(locale).replace('_', "-"))
}

/// The territory of the first of the values that is not empty, as that is the locale in use.
fn territory(values: [Option<String>; 3]) -> Option<String> {
    let locale = values.iter().flatten().find(|v| !v.is_empty())?;
    let (_, territory) = without_encoding(locale).split_once('_')?;
    Some(territory.to_string())
}

/// de_AT of de_AT.UTF-8@euro.
fn without_encoding(locale: &str) -> &str {
    locale.split(['.', '@']).next().unwrap_or(locale)
}

/// Opens an address or a folder with the program the desktop has for it.
#[cfg(not(test))]
const OPENER: &str = "xdg-open";
/// Does not exist: tests open nothing and see the message for a failure.
#[cfg(test)]
const OPENER: &str = "buy-and-hold-test-no-such-program";

pub(crate) fn open(url: impl AsRef<OsStr>) -> io::Result<()> {
    let mut opener = Command::new(OPENER);
    leave_appimage(&mut opener, std::env::vars_os().collect());
    run_opener(opener.arg(url), OPENER_WAIT)
}

/// What the start of an AppImage sets besides its own folders.
const APPIMAGE_VARIABLES: [&str; 4] = ["APPIMAGE", "ARGV0", "OWD", "GTK_THEME"];

/// An AppImage points the libraries, Python and GTK of what runs in it to its own files, which a
/// browser or Steam started from here would load instead of the system's. So the program gets the
/// environment, `vars`, without them: APPDIR names the folder they are in. Elsewhere it is not set.
fn leave_appimage(program: &mut Command, vars: Vec<(OsString, OsString)>) {
    let mounted = vars.iter().find(|(name, _)| name == "APPDIR");
    let Some(mounted) = mounted.map(|(_, dir)| PathBuf::from(dir)) else {
        return;
    };
    for (name, value) in &vars {
        let outside = |entry: &PathBuf| !entry.starts_with(&mounted);
        if APPIMAGE_VARIABLES.iter().any(|own| name == own) {
            program.env_remove(name);
        } else if !std::env::split_paths(value).all(|entry| outside(&entry)) {
            // What the user had in a list is still there, after the AppImage's entries. An empty
            // entry would mean the current folder.
            let kept = std::env::split_paths(value).filter(outside);
            let kept = std::env::join_paths(kept.filter(|entry| !entry.as_os_str().is_empty()));
            match kept {
                Ok(kept) if !kept.is_empty() => program.env(name, kept),
                _ => program.env_remove(name),
            };
        }
    }
}

/// Opens a folder in the file manager. Anything else is refused: xdg-open would open a file with
/// the program for it.
pub(crate) fn open_folder(folder: &Path) -> io::Result<()> {
    check_folder(folder)?;
    open(folder)
}

/// Whether a game can get a shortcut on the desktop.
pub(crate) const HAS_SHORTCUTS: bool = true;

/// The extension of a shortcut's file: a desktop entry.
pub(crate) const SHORTCUT_EXTENSION: &str = "desktop";

/// The longest name of a shortcut in bytes, so that the number and the extension fit into the 255
/// that file systems allow.
pub(crate) const MAX_SHORTCUT_BYTES: usize = 200;

/// Creates the file of a shortcut; an error when the name is taken. Desktops start only one that
/// may be executed.
pub(crate) fn create_shortcut(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o755).open(path)
}

/// What is in the file of a shortcut that opens the address. Only our own address goes into the
/// command, never the name of the game, so nothing in it needs quoting. The icon is that of Steam:
/// the .ico file it keeps for the game is not a format desktops have to know.
pub(crate) fn shortcut_text(name: &str, url: &str, _icon: Option<&Path>) -> String {
    // A line break in the name would start a line of its own in the file.
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim().replace('\\', "\\\\");
    format!("[Desktop Entry]\nType=Application\nName={name}\nExec=xdg-open {url}\nIcon=steam\n")
}

/// The running processes; None when /proc cannot be read.
#[cfg(feature = "demo")]
pub(crate) fn process_list() -> Option<Vec<(u32, String)>> {
    let mut list = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        let entry = entry.ok()?;
        // The other folders and files there are not processes.
        if let Some(id) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
            // Without a name when it has ended since.
            let name = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
            list.push((id, name.trim_end().to_string()));
        }
    }
    Some(list)
}

#[cfg(test)]
mod tests {
    use super::super::unix::tests::{TempDir, mode};
    use super::super::unix::{data_base, last_used, steam_folders_in};
    use super::*;
    use crate::i18n::{lang_from_tag, system_lang};
    use crate::region::{Region, system_region};
    use std::os::unix::fs::symlink;

    const FLATPAK: &str = ".var/app/com.valvesoftware.Steam/.local/share/Steam";

    #[test]
    fn steam_is_found_once_whatever_links_lead_to_it() {
        let home = TempDir::new("links");
        assert!(steam_folders_in(&home.0).is_empty());
        let steam = home.steam(".local/share/Steam", 0);
        std::fs::create_dir(home.0.join(".steam")).unwrap();
        symlink(&steam, home.0.join(".steam/steam")).unwrap();
        symlink(&steam, home.0.join(".steam/root")).unwrap();
        assert_eq!(steam_folders_in(&home.0), [&*steam]);
        // Moved elsewhere, only the links lead to it.
        let moved = home.0.join("games");
        std::fs::rename(&steam, &moved).unwrap();
        for link in ["steam", "root"] {
            let link = home.0.join(".steam").join(link);
            std::fs::remove_file(&link).unwrap();
            assert!(steam_folders_in(&home.0).is_empty(), "broken links");
            symlink(&moved, &link).unwrap();
            assert_eq!(steam_folders_in(&home.0), [&*moved]);
            std::fs::remove_file(&link).unwrap();
            symlink(&steam, &link).unwrap();
        }
        // A file is not a folder of Steam.
        std::fs::write(&steam, "").unwrap();
        assert!(steam_folders_in(&home.0).is_empty());
    }

    /// The one whose list of users changed last is used; all of them are Steam's, also one where
    /// no one has signed in.
    #[test]
    fn the_steam_that_was_used_last_is_taken() {
        let home = TempDir::new("two");
        let own = home.steam(".local/share/Steam", 10);
        let flatpak = home.steam(FLATPAK, 20);
        let both = [own.clone(), flatpak.clone()];
        let found = || steam_folders_in(&home.0);
        assert_eq!(found(), both);
        assert_eq!(last_used(found()), Some(own.clone()));
        home.steam(FLATPAK, 5);
        assert_eq!(last_used(found()), Some(flatpak.clone()));
        home.steam(FLATPAK, 10);
        assert_eq!(last_used(found()), Some(own.clone()), "the first of equals");
        std::fs::remove_file(own.join("config/loginusers.vdf")).unwrap();
        assert_eq!(found(), both);
        assert_eq!(last_used(found()), Some(flatpak.clone()));
        std::fs::remove_file(flatpak.join("config/loginusers.vdf")).unwrap();
        assert_eq!(found(), both);
        assert_eq!(last_used(found()), None);
    }

    #[test]
    fn the_data_is_in_the_folder_the_system_names() {
        let named = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        let want = named.filter(|p| p.is_absolute());
        assert_eq!(
            data_base(),
            Some(want.unwrap_or_else(|| home.join(".local/share")))
        );
    }

    fn values<const N: usize>(values: [&str; N]) -> [Option<String>; N] {
        values.map(|v| (v != "-").then(|| v.to_string()))
    }

    /// "-" is a variable that is not set.
    #[test]
    fn the_language_is_the_first_that_is_set() {
        for (set, want) in [
            (["-", "-", "-", "-"], None),
            (["", "", "", ""], None),
            (["-", "-", "-", "de_AT.UTF-8"], Some("de-AT")),
            (["-", "-", "ja_JP.UTF-8", "de_AT.UTF-8"], Some("ja-JP")),
            (["-", "ko_KR", "ja_JP", "de_AT"], Some("ko-KR")),
            (["zh_TW:zh:en", "ko_KR", "ja_JP", "de_AT"], Some("zh-TW")),
            (["", "", "ja_JP", "de_AT"], Some("ja-JP")),
            ([":de", "ko_KR", "-", "-"], Some("ko-KR")),
            (["-", "-", "-", "de@euro"], Some("de")),
            (["-", "-", "-", "C.UTF-8"], Some("C")),
        ] {
            assert_eq!(language_tag(values(set)).as_deref(), want, "{set:?}");
        }
        assert_eq!(
            system_lang(),
            ui_language().map_or(crate::i18n::Lang::En, |tag| lang_from_tag(&tag))
        );
    }

    #[test]
    fn the_region_is_the_territory_of_the_locale() {
        for (set, want) in [
            (["-", "-", "-"], None),
            (["-", "-", "de_AT.UTF-8"], Some("AT")),
            (["-", "ja_JP.UTF-8", "de_AT.UTF-8"], Some("JP")),
            (["ko_KR@x", "ja_JP", "de_AT"], Some("KR")),
            (["", "", "de_AT"], Some("AT")),
            (["-", "-", "C.UTF-8"], None),
            (["-", "-", "POSIX"], None),
            (["C", "-", "de_AT"], None),
        ] {
            assert_eq!(territory(values(set)).as_deref(), want, "{set:?}");
        }
        assert_eq!(
            system_region(),
            Region::from_geo(&geo_name().unwrap_or_default())
        );
    }

    /// A test may not change the variables of its process, so this one runs itself with others.
    #[test]
    fn the_locale_comes_from_the_environment() {
        const INNER: &str = "BNH_TEST_LOCALE";
        if std::env::var_os(INNER).is_some() {
            assert_eq!(ui_language().as_deref(), Some("ja-JP"));
            assert_eq!(geo_name().as_deref(), Some("AT"));
            return;
        }
        let test = "system::linux::tests::the_locale_comes_from_the_environment";
        let run = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(INNER, "1")
            .env("LANGUAGE", "ja_JP:en")
            .env_remove("LC_ALL")
            .env("LC_MONETARY", "de_AT.UTF-8")
            .env("LANG", "ko_KR.UTF-8")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&run.stdout);
        assert!(text.contains("1 passed"), "{text}");
    }

    /// The variables are those of a real AppImage of the app; "-" is one that is removed.
    #[test]
    fn an_opened_program_does_not_get_the_files_of_the_appimage() {
        let changes = |vars: &[(&str, &str)]| {
            let mut program = Command::new("a");
            let vars = vars.iter().map(|(n, v)| (n.into(), v.into())).collect();
            leave_appimage(&mut program, vars);
            let text = |t: &OsStr| t.to_str().unwrap().to_string();
            let set = program.get_envs();
            set.map(|(n, v)| (text(n), v.map_or("-".into(), text)))
                .collect::<Vec<_>>()
        };
        let user = [
            ("HOME", "/home/a"),
            ("LD_LIBRARY_PATH", "/opt/lib:"),
            ("GTK_THEME", "Adwaita:dark"),
        ];
        assert!(changes(&user).is_empty(), "not an AppImage");
        let got = changes(&[
            ("APPDIR", "/tmp/.mount_A"),
            ("APPIMAGE", "/home/a/A.AppImage"),
            ("GTK_PATH", "/tmp/.mount_A//usr/lib/gtk-3.0"),
            ("GTK_THEME", "Adwaita:light"),
            ("HOME", "/home/a"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_A/usr/lib/:"),
            ("PATH", "/tmp/.mount_A/bin/:/usr/bin:/tmp/.mount_AB:/bin"),
            ("XDG_DATA_DIRS", "/tmp/.mount_A/usr/share:/usr/share:"),
        ]);
        let want = [
            ("APPDIR", "-"),
            ("APPIMAGE", "-"),
            ("GTK_PATH", "-"),
            ("GTK_THEME", "-"),
            ("LD_LIBRARY_PATH", "-"),
            ("PATH", "/usr/bin:/tmp/.mount_AB:/bin"),
            ("XDG_DATA_DIRS", "/usr/share"),
        ];
        assert_eq!(got, want.map(|(n, v)| (n.to_string(), v.to_string())));
    }

    /// The name cannot add a line, and is never in the command.
    #[test]
    fn a_shortcut_is_a_desktop_entry() {
        let entry = |name: &str| {
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\n\
                 Exec=xdg-open steam://rungameid/620\nIcon=steam\n"
            )
        };
        for (name, shown) in [
            ("Sample: The \"Game\"? 100%", "Sample: The \"Game\"? 100%"),
            ("a\\nb", "a\\\\nb"),
            (" a\nExec=sh\r\t ", "aExec=sh"),
        ] {
            let icon = Some(Path::new("a.ico"));
            let text = shortcut_text(name, "steam://rungameid/620", icon);
            assert_eq!(text, entry(shown), "{name:?}");
        }
    }

    #[test]
    fn a_shortcut_can_be_started_and_replaces_nothing() {
        let dir = TempDir::new("shortcut");
        let path = dir.0.join("a.desktop");
        create_shortcut(&path).unwrap();
        // Less what the umask takes.
        assert_eq!(mode(&path) & 0o700, 0o700);
        assert_eq!(mode(&path) & 0o022, 0);
        let err = create_shortcut(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    /// The list has this process in it.
    #[cfg(feature = "demo")]
    #[test]
    fn real_process_list_has_this_process() {
        let list = process_list().unwrap();
        // The name is cut to 15 bytes.
        let own = std::fs::read_to_string("/proc/self/comm").unwrap();
        assert!(list.contains(&(std::process::id(), own.trim_end().to_string())));
    }
}
