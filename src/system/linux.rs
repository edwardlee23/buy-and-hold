//! What the app asks of Linux (see mod.rs). There is no one place to ask: Steam is looked for in
//! the folders its packages use, the language and the region come from the environment variables of
//! the locale, and the desktop opens things through xdg-open.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::steam::paths::modified_time;

/// Where Steam can be in the home folder, the usual place first: its own package, the links that
/// it makes to its folder wherever that is, and Flatpak.
const STEAM_FOLDERS: [&str; 4] = [
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
];

/// The Steam root folder; None when Steam is not installed or no one has signed in yet.
pub(crate) fn steam_path() -> Option<PathBuf> {
    last_used(steam_folders())
}

/// Every Steam folder of this user, for the checks that nothing is written there.
pub(crate) fn steam_folders() -> Vec<PathBuf> {
    directories::BaseDirs::new().map_or(Vec::new(), |d| steam_folders_in(d.home_dir()))
}

/// Those that exist, by their real paths, so each is there once whatever links lead to it.
fn steam_folders_in(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in STEAM_FOLDERS {
        if let Ok(real) = home.join(folder).canonicalize()
            && real.is_dir()
            && !found.contains(&real)
        {
            found.push(real);
        }
    }
    found
}

/// The folder whose list of users changed last, the first of those that are equal: Steam writes
/// that list at every sign-in, so this is the Steam that is used. One without the list has no
/// accounts to show.
fn last_used(folders: Vec<PathBuf>) -> Option<PathBuf> {
    let users = |folder: &PathBuf| modified_time(&folder.join("config").join("loginusers.vdf"));
    let used = (folders.into_iter()).filter_map(|folder| Some((users(&folder)?, folder)));
    // max_by_key takes the last of equal ones.
    used.rev().max_by_key(|(time, _)| *time).map(|(_, f)| f)
}

/// The folder that holds the app's own: $XDG_DATA_HOME when it is an absolute path, else
/// ~/.local/share. LOCALAPPDATA is not looked at: a program started from Wine can inherit it.
pub(crate) fn data_base() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.data_local_dir().to_path_buf())
}

/// What takes its place when there is no home folder: a new folder in the temporary folder. All
/// users share that one, so the name is one that no one can guess and create first (the standard
/// library seeds its hashers from the system's random numbers).
pub(crate) fn temporary_base() -> PathBuf {
    let random = std::hash::RandomState::new().build_hasher().finish();
    std::env::temp_dir().join(format!("buy-and-hold-{random:016x}"))
}

/// Creates a folder of the app, and those above it that are missing, for this user only: notes are
/// private. One that exists keeps its permissions.
pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Waits until the names in the folder are on the disk: syncing a file does not include its name, so
/// after a power cut a new file could be missing although the user was told that it is there. An
/// error changes nothing, as the file itself is whole either way; some file systems cannot do it.
pub(crate) fn sync_folder(folder: &Path) {
    let _ = File::open(folder).and_then(|f| f.sync_all());
}

/// A file can be renamed and deleted while a program has it open, and that program goes on writing
/// to it: before either, a database must be known to be unused.
pub(crate) const OPEN_FILES_STAY: bool = false;

/// The lock files of the data folders this process has locked. Kept until it ends, as the locks
/// end when the files are closed.
static LOCKED: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

/// Locks the data folder for this process until it ends; Ok as well when it has it already, an
/// error when another process does. The app does so before it opens a database and works without
/// the lock too, but only the one that has it may set a damaged database aside. A process that is
/// killed leaves the file, which means nothing without the lock.
pub(crate) fn lock_data(folder: &Path) -> io::Result<()> {
    let mut locked = LOCKED.lock().unwrap_or_else(PoisonError::into_inner);
    if locked.iter().any(|(held, _)| held == folder) {
        return Ok(());
    }
    let file = lock_file(folder)?;
    file.try_lock()?;
    locked.push((folder.to_path_buf(), file));
    Ok(())
}

fn lock_file(folder: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.create(true).append(true).open(folder.join("lock"))
}

/// Never deletes: nothing tells whether another program has the file open.
pub(crate) fn remove_if_empty_and_unused(_path: &Path) -> bool {
    false
}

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

/// How long to wait for the opener to say that it failed. It may run for as long as the browser
/// that it started, so one that still runs then has opened it.
const OPENER_WAIT: Duration = Duration::from_secs(5);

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
    if !folder.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    open(folder)
}

/// Runs the opener, waiting at most for limit; any exit code but 0 is a failure.
fn run_opener(opener: &mut Command, limit: Duration) -> io::Result<()> {
    let mut child = opener.stdin(Stdio::null()).spawn()?;
    let begun = Instant::now();
    while begun.elapsed() < limit {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(io::Error::other(format!("{OPENER}: {status}"))),
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    // Someone has to take its exit code, or it stays in the process list until the app ends.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    Ok(())
}

/// The extension of a shortcut's file: a desktop entry.
pub(crate) const SHORTCUT_EXTENSION: &str = "desktop";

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

/// For tests: a file that others cannot use, until this is dropped.
#[cfg(test)]
pub(crate) struct Held {
    file: PathBuf,
    /// In the way of the file that would take its place, which is first written under this name.
    next: Option<PathBuf>,
}

#[cfg(test)]
impl Held {
    /// As that of an open file: its owner may set the time whatever the permissions are.
    pub(crate) fn set_modified(&self, time: std::time::SystemTime) -> io::Result<()> {
        set_mode(&self.file, 0o200)?;
        let file = File::options().write(true).open(&self.file);
        let set = file.and_then(|f| f.set_modified(time));
        set_mode(&self.file, 0o000)?;
        set
    }
}

/// For tests: does to the others what holding the file with a share mode does on Windows (see
/// there), with permissions, which do not hold for root.
/// 0 is exclusive; 1 lets others only read; 2 lets others only write; 4 does not allow reading, but
/// allows renaming over it.
#[cfg(test)]
pub(crate) fn hold_for_test(path: &Path, share: u32) -> Held {
    let mode = match share {
        0 | 4 => 0o000,
        1 => 0o400,
        2 => 0o200,
        _ => panic!("no such share mode: {share}"),
    };
    let next = (share < 2).then(|| {
        let mut next = path.as_os_str().to_owned();
        next.push(".tmp");
        let next = PathBuf::from(next);
        File::create_new(&next).unwrap();
        set_mode(&next, 0o400).unwrap();
        next
    });
    set_mode(path, mode).unwrap();
    Held {
        file: path.to_path_buf(),
        next,
    }
}

#[cfg(test)]
impl Drop for Held {
    fn drop(&mut self) {
        let _ = set_mode(&self.file, 0o600);
        if let Some(next) = &self.next {
            let _ = std::fs::remove_file(next);
        }
    }
}

#[cfg(test)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// For tests: has the database open as another copy of the app has it, with the lock of its folder.
#[cfg(test)]
pub(crate) fn use_for_test(database: &Path) -> File {
    let file = lock_file(database.parent().unwrap()).unwrap();
    file.try_lock().unwrap();
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{lang_from_tag, system_lang};
    use crate::region::{Region, system_region};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::SystemTime;

    /// An empty temporary folder, by its real path; removed when it leaves scope.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bnh-linux-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        /// Steam's folder in this home, whose list of users is this many seconds old.
        fn steam(&self, folder: &str, age: u64) -> PathBuf {
            let steam = self.0.join(folder);
            std::fs::create_dir_all(steam.join("config")).unwrap();
            let users = File::create(steam.join("config/loginusers.vdf")).unwrap();
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 - age);
            users.set_modified(time).unwrap();
            steam
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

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

    /// Steam may not be installed on this computer; where it is, its folder is one of them.
    #[test]
    fn steam_of_this_user() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        assert_eq!(steam_folders(), steam_folders_in(&home));
        assert_eq!(steam_path(), last_used(steam_folders()));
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

    #[test]
    fn without_a_home_the_folder_is_new_each_time() {
        let (one, two) = (temporary_base(), temporary_base());
        assert_ne!(one, two);
        for base in [one, two] {
            assert_eq!(base.parent(), Some(&*std::env::temp_dir()));
            let name = base.file_name().unwrap().to_str().unwrap();
            assert_eq!(name.len(), "buy-and-hold-".len() + 16, "{name}");
            assert!(!base.exists(), "only named");
        }
    }

    #[test]
    fn folders_of_the_app_are_private() {
        let dir = TempDir::new("private");
        let data = dir.0.join("app/data");
        create_private_dir(&data).unwrap();
        assert_eq!((mode(&dir.0.join("app")), mode(&data)), (0o700, 0o700));
        std::fs::set_permissions(&data, PermissionsExt::from_mode(0o750)).unwrap();
        create_private_dir(&data).unwrap();
        assert_eq!(mode(&data), 0o750, "the user's choice stays");
    }

    #[test]
    fn a_data_folder_has_one_owner() {
        let dir = TempDir::new("lock");
        let (mine, theirs) = (dir.0.join("mine"), dir.0.join("theirs"));
        assert!(lock_data(&mine).is_err(), "no such folder");
        for folder in [&mine, &theirs] {
            std::fs::create_dir(folder).unwrap();
        }
        lock_data(&mine).unwrap();
        lock_data(&mine).unwrap();
        let other = lock_file(&mine).unwrap();
        assert!(other.try_lock().is_err(), "kept");
        // Each folder has a lock of its own.
        let other = use_for_test(&theirs.join("notes.sqlite"));
        let err = lock_data(&theirs).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        drop(other);
        lock_data(&theirs).unwrap();
    }

    #[test]
    fn an_unused_empty_file_is_not_deleted_either() {
        let dir = TempDir::new("empty");
        let wal = dir.0.join("a.sqlite-wal");
        std::fs::write(&wal, "").unwrap();
        assert!(!remove_if_empty_and_unused(&wal));
        assert!(wal.exists());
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

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn an_opener_that_fails_is_reported() {
        let long = Duration::from_secs(60);
        assert!(run_opener(&mut shell("exit 0"), long).is_ok());
        for code in [1, 2, 3, 4] {
            let err = run_opener(&mut shell(&format!("exit {code}")), long).unwrap_err();
            assert_eq!(err.to_string(), format!("{OPENER}: exit status: {code}"));
        }
        let missing = open("steam://store/620").unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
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

    /// One that runs on with the browser is not waited for, and leaves no process behind.
    #[test]
    fn an_opener_that_runs_on_has_opened_it() {
        let dir = TempDir::new("opener");
        let file = dir.0.join("id");
        let script = format!("echo $$ > '{}'; exec sleep 1", file.display());
        let begun = Instant::now();
        assert!(run_opener(&mut shell(&script), Duration::from_millis(300)).is_ok());
        let took = begun.elapsed();
        assert!(took >= Duration::from_millis(300), "{took:?}");
        assert!(took < Duration::from_millis(900), "{took:?}");
        let id = std::fs::read_to_string(&file).unwrap();
        let process = Path::new("/proc").join(id.trim());
        assert!(process.exists(), "still runs");
        while process.exists() {
            assert!(begun.elapsed() < Duration::from_secs(30), "its end is seen");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn only_a_folder_is_opened_as_one() {
        let dir = TempDir::new("folder");
        let file = dir.0.join("run.sh");
        std::fs::write(&file, "").unwrap();
        let kind = |path: &Path| open_folder(path).unwrap_err().kind();
        assert_eq!(kind(&file), io::ErrorKind::NotADirectory);
        assert_eq!(kind(&dir.0.join("gone")), io::ErrorKind::NotFound);
        // It gets as far as the opener, which does not exist either: with a real one it opens.
        let err = open_folder(&dir.0).unwrap_err();
        let opener = open(&dir.0).unwrap_err();
        assert_eq!(err.to_string(), opener.to_string());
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
