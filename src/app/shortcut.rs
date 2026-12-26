//! The desktop shortcut of a game: a file that starts the game through Steam, with the icon Steam
//! keeps for it, in the format of the system (src/system/; on Windows an Internet Shortcut, .url).
//! It is the only file the app writes outside its own data folder on its own, and it never replaces
//! a file. macOS has no such shortcuts: there game_actions.rs does not offer one.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::files::is_taken;
use crate::system::{MAX_SHORTCUT_BYTES, SHORTCUT_EXTENSION, create_shortcut, shortcut_text};

/// The longest name in characters, so that the number and the extension always fit too. Where the
/// system counts bytes, MAX_SHORTCUT_BYTES holds as well.
const MAX_NAME: usize = 100;

/// Names Windows keeps for devices, with any extension.
const DEVICES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
/// The same with a digit after them; Windows takes a superscript 1, 2 or 3 as the digit too.
const NUMBERED_DEVICES: [&str; 2] = ["COM", "LPT"];
const SUPERSCRIPTS: [char; 3] = ['\u{b9}', '\u{b2}', '\u{b3}'];

/// Where the shortcut goes. Tests put a temporary folder or nothing in its place, never the real
/// desktop.
#[cfg(not(test))]
pub(super) const DESKTOP: fn() -> Option<PathBuf> = desktop;
#[cfg(test)]
pub(super) const DESKTOP: fn() -> Option<PathBuf> = tests::fake_desktop;

/// The user's desktop, asked from the system (FOLDERID_Desktop on Windows, XDG_DESKTOP_DIR on
/// Linux), as it can be moved, to OneDrive for example.
fn desktop() -> Option<PathBuf> {
    directories::UserDirs::new()?
        .desktop_dir()
        .map(Path::to_path_buf)
}

#[derive(Debug)]
pub(super) struct Shortcut {
    pub appid: u32,
    /// The address that starts the game.
    pub url: String,
    pub name: String,
    /// The icon file Steam would have for the game; left out when it is not there.
    pub icon: Option<PathBuf>,
}

impl Shortcut {
    /// Writes the file into the folder and returns its path. A name that is taken gets " (2)",
    /// " (3)" and so on: create_shortcut never opens a file that exists.
    pub(super) fn write(&self, folder: &Path) -> io::Result<PathBuf> {
        let text = self.text();
        let name = self.file_name();
        let mut number = 1;
        loop {
            let path = folder.join(match number {
                1 => format!("{name}.{SHORTCUT_EXTENSION}"),
                n => format!("{name} ({n}).{SHORTCUT_EXTENSION}"),
            });
            match create_shortcut(&path) {
                Ok(file) => {
                    fill(file, &path, |f| f.write_all(text.as_bytes()))?;
                    return Ok(path);
                }
                // By a file, a folder (which Windows reports as access denied) or a broken link.
                Err(_) if is_taken(&path) => number += 1,
                Err(e) => return Err(e),
            }
        }
    }

    fn text(&self) -> String {
        // A desktop entry must have a name.
        let name = match self.name.trim() {
            "" => &self.file_name(),
            name => name,
        };
        let icon = self.icon.as_deref().filter(|p| p.is_file());
        shortcut_text(name, &self.url, icon)
    }

    /// The game's name without what Windows does not allow in a file name, and without dots in front.
    fn file_name(&self) -> String {
        let allowed = |c: &char| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c);
        let name: String = self.name.chars().filter(allowed).collect();
        let words: Vec<&str> = name.split_whitespace().collect();
        let name = words.join(" ");
        // A file whose name starts with a dot is hidden on Linux.
        let name = name.trim_start_matches(['.', ' ']);
        let name = shorten(name, MAX_SHORTCUT_BYTES);
        if name.is_empty() || is_device(name) {
            format!("Steam {}", self.appid)
        } else {
            name.to_string()
        }
    }
}

/// Writes the new file at path; when that fails, the unfinished file is removed.
fn fill(
    mut file: File,
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let written = write(&mut file);
    // On Windows a file must be closed before it can be deleted.
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// The start of the name that has at most MAX_NAME characters and max_bytes bytes, without a blank
/// at its end.
fn shorten(name: &str, max_bytes: usize) -> &str {
    let ends = name.char_indices().map(|(i, c)| i + c.len_utf8());
    let end = ends
        .take(MAX_NAME)
        .take_while(|end| *end <= max_bytes)
        .last();
    name[..end.unwrap_or(0)].trim_end()
}

fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    DEVICES.contains(&stem.as_str())
        || stem
            .strip_suffix(|c: char| c.is_ascii_digit() || SUPERSCRIPTS.contains(&c))
            .is_some_and(|s| NUMBERED_DEVICES.contains(&s))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::system::HAS_SHORTCUTS;

    thread_local! {
        /// The desktop of this test; None when it has none.
        pub(in crate::app) static FAKE_DESKTOP: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn fake_desktop() -> Option<PathBuf> {
        FAKE_DESKTOP.with_borrow(Clone::clone)
    }

    /// Only asks Windows where it is.
    #[cfg(windows)]
    #[test]
    fn windows_says_where_the_desktop_is() {
        assert!(desktop().is_some_and(|p| p.is_absolute()));
    }

    /// Elsewhere there may be none, as on a server.
    #[cfg(not(windows))]
    #[test]
    fn a_desktop_is_a_whole_path() {
        assert!(desktop().is_none_or(|p| p.is_absolute()));
    }

    /// An empty temporary folder; removed when it leaves scope.
    pub(in crate::app) struct TempFolder(pub PathBuf);
    impl TempFolder {
        pub(in crate::app) fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "buy-and-hold-shortcut-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        pub(in crate::app) fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }
    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shortcut(name: &str) -> Shortcut {
        Shortcut {
            appid: 620,
            url: "steam://rungameid/620".into(),
            name: name.into(),
            icon: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_file_starts_the_game_and_shows_its_icon() {
        let dir = TempFolder::new("text");
        let mut s = shortcut("Sample");
        let bare = "[InternetShortcut]\r\nURL=steam://rungameid/620\r\n";
        assert_eq!(s.text(), bare);
        // An icon that is not there is left out.
        let icon = dir.0.join("a.ico");
        s.icon = Some(icon.clone());
        assert_eq!(s.text(), bare);
        std::fs::write(&icon, "x").unwrap();
        let path = s.write(&dir.0).unwrap();
        assert_eq!(path, dir.0.join("Sample.url"));
        let icon = icon.display();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            format!("{bare}IconIndex=0\r\nIconFile={icon}\r\n")
        );
    }

    /// The twin of the test above, whose text src/system/ knows on each system.
    #[test]
    fn the_file_has_the_text_of_the_system() {
        if !HAS_SHORTCUTS {
            return;
        }
        let dir = TempFolder::new("system-text");
        for (name, shown) in [("Sample", "Sample"), (" ", "Steam 620")] {
            let s = shortcut(name);
            let path = s.write(&dir.0).unwrap();
            assert_eq!(path, dir.0.join(file(shown)));
            let text = std::fs::read_to_string(path).unwrap();
            assert_eq!(text, shortcut_text(shown, "steam://rungameid/620", None));
            assert!(text.contains("steam://rungameid/620"), "{text}");
        }
    }

    /// The name of a shortcut's file on this system.
    fn file(name: &str) -> String {
        format!("{name}.{SHORTCUT_EXTENSION}")
    }

    #[test]
    fn a_taken_name_gets_a_number_and_nothing_is_overwritten() {
        if !HAS_SHORTCUTS {
            return;
        }
        let dir = TempFolder::new("taken");
        std::fs::write(dir.0.join(file("Sample")), "mine").unwrap();
        // A folder takes the name too.
        std::fs::create_dir(dir.0.join(file("Sample (3)"))).unwrap();
        let s = shortcut("Sample");
        assert_eq!(s.write(&dir.0).unwrap(), dir.0.join(file("Sample (2)")));
        assert_eq!(s.write(&dir.0).unwrap(), dir.0.join(file("Sample (4)")));
        assert_eq!(
            std::fs::read_to_string(dir.0.join(file("Sample"))).unwrap(),
            "mine"
        );
        assert_eq!(
            dir.files(),
            ["Sample (2)", "Sample (3)", "Sample (4)", "Sample"].map(file)
        );
    }

    #[test]
    fn a_file_that_cannot_be_written_is_removed() {
        let dir = TempFolder::new("partial");
        let path = dir.0.join("Sample.url");
        let file = File::create_new(&path).unwrap();
        let result = fill(file, &path, |f| {
            f.write_all(b"[Inter")?;
            Err(io::Error::other("disk full"))
        });
        assert_eq!(result.unwrap_err().to_string(), "disk full");
        assert!(dir.files().is_empty());
    }

    #[test]
    fn a_folder_that_is_gone_is_an_error_and_is_not_created() {
        let dir = TempFolder::new("gone");
        let gone = dir.0.join("no such folder");
        assert!(shortcut("Sample").write(&gone).is_err());
        assert!(!gone.exists());
    }

    /// 120 characters of three bytes each, as in a Chinese name: Linux allows 255 bytes, with the
    /// number and the extension.
    #[test]
    fn a_long_name_in_any_script_fits() {
        let name = "\u{5b57}".repeat(120);
        assert_eq!(shorten(&name, usize::MAX), "\u{5b57}".repeat(MAX_NAME));
        assert_eq!(shorten(&name, 200), "\u{5b57}".repeat(66));
        assert_eq!(shorten(&name, 198), "\u{5b57}".repeat(66));
        assert_eq!(shorten("ab\u{5b57}", 4), "ab");
        assert_eq!(shorten("ab c", 3), "ab");
        assert_eq!(shorten("ab", 2), "ab");
        if !HAS_SHORTCUTS {
            return;
        }
        let dir = TempFolder::new("long");
        for _ in 0..2 {
            shortcut(&name).write(&dir.0).unwrap();
        }
        let files = dir.files();
        assert_eq!(files.len(), 2);
        #[cfg(target_os = "linux")]
        assert!(files.iter().all(|f| f.len() <= 255), "{files:?}");
    }

    #[test]
    fn the_name_is_one_windows_allows() {
        let long = "x".repeat(MAX_NAME);
        for (name, want) in [
            ("Sample: The \"Game\"?", "Sample The Game"),
            ("..\\..\\a/b|<c>*", "abc"),
            // A name that starts with a dot is a hidden file on Linux.
            (".hack//Sample", "hackSample"),
            (". . x.y", "x.y"),
            ("...", "Steam 620"),
            (".con", "Steam 620"),
            ("  a \t :  b\n", "a b"),
            ("Sample\u{2122} 2", "Sample\u{2122} 2"),
            ("", "Steam 620"),
            (" ?? ", "Steam 620"),
            ("con", "Steam 620"),
            ("NUL.x", "Steam 620"),
            ("Com1", "Steam 620"),
            ("LPT9 .x", "Steam 620"),
            ("com\u{b9}", "Steam 620"),
            ("COM\u{b2}.x", "Steam 620"),
            ("LPT\u{b3}", "Steam 620"),
            ("COM\u{2074}", "COM\u{2074}"),
            ("COM", "COM"),
            ("Icon", "Icon"),
            ("Room1", "Room1"),
            (&format!("{long}yz"), &long),
            (&format!("{} bc", &long[1..]), &long[1..]),
        ] {
            assert_eq!(shortcut(name).file_name(), want, "{name:?}");
        }
    }
}
