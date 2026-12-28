//! What Linux and macOS have in common (see mod.rs): the program that opens things is another
//! process, folders have permissions, and an open file can be renamed and deleted, which decides what
//! is safe to do with a database. What differs is in linux.rs and macos.rs.

use std::fs::{DirBuilder, File};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::STEAM_FOLDERS;
use crate::steam::paths::modified_time;

/// The Steam root folder; None when Steam is not installed or no one has signed in yet.
pub(crate) fn steam_path() -> Option<PathBuf> {
    last_used(steam_folders())
}

/// Every Steam folder of this user, for the checks that nothing is written there.
pub(crate) fn steam_folders() -> Vec<PathBuf> {
    directories::BaseDirs::new().map_or(Vec::new(), |d| steam_folders_in(d.home_dir()))
}

/// Those that exist, by their real paths, so each is there once whatever links lead to it.
pub(super) fn steam_folders_in(home: &Path) -> Vec<PathBuf> {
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
pub(super) fn last_used(folders: Vec<PathBuf>) -> Option<PathBuf> {
    let users = |folder: &PathBuf| modified_time(&folder.join("config").join("loginusers.vdf"));
    let used = (folders.into_iter()).filter_map(|folder| Some((users(&folder)?, folder)));
    // max_by_key takes the last of equal ones.
    used.rev().max_by_key(|(time, _)| *time).map(|(_, f)| f)
}

/// The folder that holds the app's own, as the system names it. LOCALAPPDATA is not looked at: a
/// program started from Wine can inherit it.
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
/// the lock too, but only the one that has it may set a damaged database aside or delete a damaged
/// cache. A process that is killed leaves the file, which means nothing without the lock.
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

/// How long to wait for the opener to say that it failed. It may run for as long as the browser
/// that it started, so one that still runs then has opened it.
pub(super) const OPENER_WAIT: Duration = Duration::from_secs(5);

/// Runs the opener, waiting at most for limit; any exit code but 0 is a failure.
pub(super) fn run_opener(opener: &mut Command, limit: Duration) -> io::Result<()> {
    let mut child = opener.stdin(Stdio::null()).spawn()?;
    let begun = Instant::now();
    while begun.elapsed() < limit {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let name = opener.get_program().display();
                return Err(io::Error::other(format!("{name}: {status}")));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    // Someone has to take its exit code, or it stays in the process list until the app ends.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    Ok(())
}

/// An error for anything but a folder: an opener would start a file, or open it with the program
/// for it.
pub(super) fn check_folder(path: &Path) -> io::Result<()> {
    if path.metadata()?.is_dir() {
        Ok(())
    } else {
        Err(io::ErrorKind::NotADirectory.into())
    }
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
pub(super) mod tests {
    use super::super::{open, open_folder};
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::SystemTime;

    /// An empty temporary folder, by its real path; removed when it leaves scope.
    pub(in crate::system) struct TempDir(pub PathBuf);
    impl TempDir {
        pub(in crate::system) fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bnh-unix-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        /// Steam's folder in this home, whose list of users is this many seconds old.
        pub(in crate::system) fn steam(&self, folder: &str, age: u64) -> PathBuf {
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

    pub(in crate::system) fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    /// Steam may not be installed on this computer; where it is, its folder is one of them.
    #[test]
    fn steam_of_this_user() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_owned();
        assert_eq!(steam_folders(), steam_folders_in(&home));
        assert_eq!(steam_path(), last_used(steam_folders()));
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
        super::super::retry_for_test(|| lock_data(&theirs)).unwrap();
    }

    #[test]
    fn an_unused_empty_file_is_not_deleted_either() {
        let dir = TempDir::new("empty");
        let wal = dir.0.join("a.sqlite-wal");
        std::fs::write(&wal, "").unwrap();
        assert!(!remove_if_empty_and_unused(&wal));
        assert!(wal.exists());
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
            assert_eq!(err.to_string(), format!("sh: exit status: {code}"));
        }
        let missing = open("steam://store/620").unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    /// Also when it has ended and no one has taken its exit code.
    fn exists(id: &str) -> bool {
        let mut kill = shell(&format!("kill -0 {id}"));
        kill.stderr(Stdio::null()).status().unwrap().success()
    }

    /// One that runs on with the browser is not waited for, and leaves no process behind.
    #[test]
    fn an_opener_that_runs_on_has_opened_it() {
        let dir = TempDir::new("opener");
        let file = dir.0.join("id");
        let script = format!("echo $$ > '{}'; exec sleep 2", file.display());
        let begun = Instant::now();
        assert!(run_opener(&mut shell(&script), Duration::from_millis(300)).is_ok());
        let took = begun.elapsed();
        assert!(took >= Duration::from_millis(300), "{took:?}");
        assert!(took < Duration::from_millis(1800), "{took:?}");
        let id = std::fs::read_to_string(&file).unwrap();
        let id = id.trim();
        assert!(exists(id), "still runs");
        while exists(id) {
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
}
