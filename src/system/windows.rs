//! What the app asks of Windows (see mod.rs).

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};

#[cfg(feature = "demo")]
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Globalization::{
    GetUserDefaultGeoName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
#[cfg(feature = "demo")]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// The Steam root folder, from SteamPath in the registry key HKCU\Software\Valve\Steam; None when
/// Steam is not installed.
pub(crate) fn steam_path() -> Option<PathBuf> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Valve\\Steam")
        .ok()?;
    let path: String = key.get_value("SteamPath").ok()?;
    Some(PathBuf::from(path))
}

/// Every Steam folder of this user, for the checks that nothing is written there: the only one.
pub(crate) fn steam_folders() -> Vec<PathBuf> {
    steam_path().into_iter().collect()
}

/// The folder that holds the app's own: %LOCALAPPDATA%.
pub(crate) fn data_base() -> Option<PathBuf> {
    local_app_data(std::env::var_os("LOCALAPPDATA"), || {
        directories::BaseDirs::new().map(|d| d.data_local_dir().to_path_buf())
    })
}

/// The environment variable when it is an absolute path, so that tests and manual runs can use
/// another folder; otherwise what the system reports.
fn local_app_data(
    variable: Option<OsString>,
    system: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    variable
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(system)
}

/// What takes its place when there is none: the temporary folder, of which each user has one.
pub(crate) fn temporary_base() -> PathBuf {
    std::env::temp_dir()
}

/// Creates a folder of the app, and those above it that are missing. Folders in %LOCALAPPDATA% are
/// private already.
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Nothing to do: NTFS keeps a journal of the names in a folder, so a power cut leaves the old name or
/// the new one, and the content was synced before the rename.
pub(crate) fn sync_folder(_folder: &Path) {}

/// While a program has a database open, no other can rename or delete it, as SQLite opens its files
/// without sharing that.
pub(crate) const OPEN_FILES_STAY: bool = true;

/// Needs no lock and makes no file: see OPEN_FILES_STAY.
pub(crate) fn lock_data(_folder: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The tag of the first language the user prefers for Windows itself.
pub(crate) fn ui_language() -> Option<String> {
    let (mut count, mut len) = (0, 0);
    // SAFETY: the pointers are to live variables. Without a buffer and with length 0, the call
    // only writes the length needed, in UTF-16 units.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if ok == 0 {
        return None;
    }
    let mut list = vec![0; len as usize];
    // SAFETY: as above, and list has room for len units.
    let ok = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, list.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return None;
    }
    first_entry(&list)
}

/// The first entry of a Windows string list: each ends with a zero.
fn first_entry(list: &[u16]) -> Option<String> {
    let first = list.split(|c| *c == 0).next()?;
    (!first.is_empty()).then(|| String::from_utf16_lossy(first))
}

/// The code of the country or region set in Windows, such as TW; a number such as 001 when it
/// is none in particular.
pub(crate) fn geo_name() -> Option<String> {
    let mut buf = [0u16; 16];
    // SAFETY: the pointer is to a live buffer, and the call writes at most its length in UTF-16
    // units, the closing zero included.
    let written = unsafe { GetUserDefaultGeoName(buf.as_mut_ptr(), 16) };
    written_text(&buf, written)
}

/// The text that a Windows call wrote into buf: written units, the closing zero included; 0 on
/// failure.
fn written_text(buf: &[u16], written: i32) -> Option<String> {
    let len = usize::try_from(written).ok()?.checked_sub(1)?;
    let text = buf.get(..len)?;
    (!text.is_empty()).then(|| String::from_utf16_lossy(text))
}

/// Opens an address with the program Windows has for it: the default browser for https, and for
/// steam:// Steam itself, which is started if needed, without the browser asking first. Only for
/// addresses: the "open" verb would run a program. Not through explorer.exe, which takes an address
/// with an "=" in its query for something else and opens the folder "Documents".
pub(crate) fn open(url: impl AsRef<OsStr>) -> std::io::Result<()> {
    execute("open", url.as_ref())
}

/// An address or a path as a NUL-terminated wide string, the whole of it as one argument; one with
/// a NUL in it cannot be given.
fn wide(text: impl AsRef<OsStr>) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = text.as_ref().encode_wide().collect();
    if wide.contains(&0) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

/// Opens a folder in Explorer with ShellExecuteW's "explore" verb: the path is one argument with
/// no command line in between (explorer.exe would split one at commas), and the verb opens only
/// folders, never runs a file.
pub(crate) fn open_folder(folder: &Path) -> std::io::Result<()> {
    execute("explore", folder.as_os_str())
}

/// ShellExecuteW's shape. Tests put a stand-in in its place (see EXECUTE), so the code around it
/// runs in tests too, and nothing is opened; unless a test says otherwise, it fails.
type Execute = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    i32,
) -> *mut std::ffi::c_void;

#[cfg(not(test))]
const EXECUTE: Execute = windows_sys::Win32::UI::Shell::ShellExecuteW;
#[cfg(test)]
const EXECUTE: Execute = tests::fake_execute;

/// COM for the current thread while this lives: ShellExecuteW can hand the work to a shell extension
/// that needs it.
struct Com {
    /// false when the thread already has COM of another kind; it is used as it is.
    ours: bool,
}

impl Com {
    const KIND: u32 = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;

    fn start() -> Self {
        // SAFETY: the reserved pointer must be null.
        let result = unsafe { CoInitializeEx(std::ptr::null(), Self::KIND) };
        Self { ours: result >= 0 }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.ours {
            // SAFETY: matches the successful CoInitializeEx of start; Com stays on its thread, as
            // it is only a local variable of execute.
            unsafe { CoUninitialize() };
        }
    }
}

/// Has Windows do what the verb says with a file, folder or address.
fn execute(verb: &str, file: &OsStr) -> std::io::Result<()> {
    const SW_SHOWNORMAL: i32 = 1;
    let (verb, file) = (wide(verb)?, wide(file)?);
    let _com = Com::start();
    // SAFETY: both strings are NUL-terminated and outlive the call; the other pointers may be null.
    let code = unsafe {
        EXECUTE(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    // More than 32 is success. 0 is out of memory. 2, 3, 5 and 8 are the same as Windows' error
    // codes, which have a text in the user's language; the rest are ShellExecute's own.
    match code {
        33.. => Ok(()),
        0 => Err(std::io::ErrorKind::OutOfMemory.into()),
        2 | 3 | 5 | 8 => Err(std::io::Error::from_raw_os_error(code as i32)),
        _ => Err(std::io::Error::other(format!(
            "ShellExecute returned {code}"
        ))),
    }
}

/// Whether a game can get a shortcut on the desktop.
pub(crate) const HAS_SHORTCUTS: bool = true;

/// The extension of a shortcut's file: an Internet Shortcut.
pub(crate) const SHORTCUT_EXTENSION: &str = "url";

/// The longest name of a shortcut in bytes, without the number and the extension. Windows counts
/// UTF-16 units, so the limit in characters (shortcut.rs) is enough.
pub(crate) const MAX_SHORTCUT_BYTES: usize = usize::MAX;

/// Creates the file of a shortcut; an error when the name is taken.
pub(crate) fn create_shortcut(path: &Path) -> std::io::Result<File> {
    File::create_new(path)
}

/// What is in the file of a shortcut that opens the address; it has the icon when its path can be
/// written. The name shown is that of the file.
pub(crate) fn shortcut_text(_name: &str, url: &str, icon: Option<&Path>) -> String {
    let mut text = format!("[InternetShortcut]\r\nURL={url}\r\n");
    if let Some(icon) = icon.and_then(plain) {
        text += &format!("IconIndex=0\r\nIconFile={icon}\r\n");
    }
    text
}

/// The path as the file can hold it. Windows reads a .url file in the system's code page, so a
/// path with other characters than ASCII could name another file: then there is no icon.
fn plain(path: &Path) -> Option<String> {
    let path = path.to_str()?.replace('/', "\\");
    path.is_ascii().then_some(path)
}

/// Deletes the file when it is empty and no one else has it open; true when it was deleted. The
/// length is checked on a handle that shares nothing but deleting, so while it is open no other
/// connection can open the file, or write to it, between the check and the delete; and it cannot
/// be opened while anyone else has the file open.
pub(crate) fn remove_if_empty_and_unused(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    /// DELETE (0x0001_0000) and FILE_READ_ATTRIBUTES (0x80), for the length.
    const DELETE_AND_READ_ATTRIBUTES: u32 = 0x0001_0080;
    const FILE_SHARE_DELETE: u32 = 0x4;
    let Ok(file) = std::fs::OpenOptions::new()
        .access_mode(DELETE_AND_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_DELETE)
        .open(path)
    else {
        return false;
    };
    // Deleting by name while the handle is open is allowed, as it shares deleting.
    let removed = file.metadata().is_ok_and(|m| m.len() == 0) && std::fs::remove_file(path).is_ok();
    drop(file);
    removed
}

/// The running processes; None when Windows does not give a complete list. Asks Windows
/// directly, because tasklist can take most of a minute on a busy computer.
#[cfg(feature = "demo")]
pub(crate) fn process_list() -> Option<Vec<(u32, String)>> {
    // SAFETY: entry is a valid PROCESSENTRY32W with its dwSize set, as the calls need it, and
    // the handle is valid until it is closed here, once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut list = Vec::new();
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            let name = entry.szExeFile.split(|c| *c == 0).next();
            let name = String::from_utf16_lossy(name.unwrap_or_default());
            list.push((entry.th32ProcessID, name));
            found = Process32NextW(snapshot, &mut entry);
        }
        // Read before closing the handle, which can change it.
        let end = GetLastError();
        CloseHandle(snapshot);
        (end == ERROR_NO_MORE_FILES).then_some(list)
    }
}

/// For tests: keeps the file open with the given share mode, like antivirus or backup software
/// locking it.
/// 0 is exclusive; 1 lets others only read; 2 lets others only write; 4 does not allow reading, but
/// allows renaming over it.
#[cfg(test)]
pub(crate) fn hold_for_test(path: &Path, share: u32) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .share_mode(share)
        .open(path)
        .unwrap()
}

/// For tests: has the database open as another copy of the app has it, sharing reading and writing
/// (FILE_SHARE_READ and FILE_SHARE_WRITE), as SQLite does: no renaming.
#[cfg(test)]
pub(crate) fn use_for_test(database: &Path) -> File {
    hold_for_test(database, 0x3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{lang_from_tag, system_lang};
    use crate::region::{Region, system_region};
    use windows_sys::Win32::System::Com::{
        APTTYPE, APTTYPE_MAINSTA, APTTYPE_MTA, APTTYPE_STA, COINIT_MULTITHREADED,
        CoGetApartmentType,
    };

    /// Steam may not be installed on this computer; where it is, the folder is a whole path.
    #[test]
    fn the_registry_names_a_whole_path() {
        assert!(steam_path().is_none_or(|p| p.is_absolute()));
        assert_eq!(steam_folders(), Vec::from_iter(steam_path()));
    }

    #[test]
    fn windows_has_a_folder_for_data() {
        assert!(data_base().is_some_and(|p| p.is_absolute()));
    }

    #[test]
    fn absolute_variable_replaces_the_system_folder() {
        let system = || Some(PathBuf::from("C:\\system"));
        let pick = |v: Option<&str>| local_app_data(v.map(OsString::from), system);
        assert_eq!(pick(Some("D:\\temp")), Some(PathBuf::from("D:\\temp")));
        for ignored in [None, Some(""), Some("temp"), Some("\\temp")] {
            assert_eq!(pick(ignored), system(), "{ignored:?}");
        }
    }

    #[test]
    fn first_of_a_windows_list() {
        let list = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(first_entry(&list("ja-JP\0en-US\0\0")).unwrap(), "ja-JP");
        assert_eq!(first_entry(&list("\0\0")), None);
        assert_eq!(first_entry(&[]), None);
    }

    #[test]
    fn windows_tells_its_language() {
        let tag = ui_language().expect("Windows always has a UI language");
        let (language, region) = tag.split_once('-').expect("a tag such as en-US");
        assert!((2..=3).contains(&language.len()), "{tag}");
        assert!(!region.is_empty() && !region.contains('\0'), "{tag}");
        assert_eq!(system_lang(), lang_from_tag(&tag));
    }

    #[test]
    fn written_text_ends_before_the_zero() {
        let buf: Vec<u16> = "TW\0xx".encode_utf16().collect();
        assert_eq!(written_text(&buf, 3).as_deref(), Some("TW"));
        assert_eq!(written_text(&buf, 1), None, "only the zero");
        assert_eq!(written_text(&buf, 0), None, "the call failed");
        assert_eq!(written_text(&buf, -1), None);
        assert_eq!(written_text(&buf, 99), None, "longer than the buffer");
    }

    #[test]
    fn the_region_of_this_computer() {
        let code = geo_name().expect("Windows has a country or region");
        assert!(
            (code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase()))
                || (code.len() == 3 && code.chars().all(|c| c.is_ascii_digit())),
            "{code}"
        );
        assert_eq!(system_region(), Region::from_geo(&code));
    }

    thread_local! {
        /// What the stand-in for ShellExecuteW returns, and the verb and file it was given.
        static EXECUTED: std::cell::RefCell<(isize, Vec<(String, String)>)> =
            const { std::cell::RefCell::new((2, Vec::new())) };
    }

    thread_local! {
        /// The kind of COM the stand-in for ShellExecuteW ran with.
        static APARTMENT: std::cell::Cell<Option<APTTYPE>> = const { std::cell::Cell::new(None) };
    }

    /// The kind of COM of this thread; None without COM.
    fn apartment() -> Option<APTTYPE> {
        let (mut kind, mut qualifier) = (0, 0);
        // SAFETY: both point to variables of the right type.
        let result = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) };
        (result >= 0).then_some(kind)
    }

    /// A single-threaded apartment for the call only; COM the thread has already is left alone.
    #[test]
    fn a_folder_is_opened_with_com() {
        let single = |a| matches!(a, Some(APTTYPE_STA | APTTYPE_MAINSTA));
        let path = Path::new("D:\\Games");
        std::thread::spawn(move || {
            let _ = open_folder(path);
            assert!(single(APARTMENT.get()), "{:?}", APARTMENT.get());
            assert!(!single(apartment()), "ended with the call");
            // SAFETY: the reserved pointer is null; ended below.
            assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) } >= 0);
            let _ = open_folder(path);
            assert_eq!(APARTMENT.get(), Some(APTTYPE_MTA));
            // SAFETY: ends the COM started above.
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    /// Reads a NUL-terminated wide string.
    unsafe fn read(p: *const u16) -> String {
        let mut n = 0;
        // SAFETY: the caller gives a NUL-terminated string.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: n characters were read above.
        String::from_utf16(unsafe { std::slice::from_raw_parts(p, n) }).unwrap()
    }

    pub(super) unsafe extern "system" fn fake_execute(
        _: *mut std::ffi::c_void,
        verb: *const u16,
        file: *const u16,
        _: *const u16,
        _: *const u16,
        _: i32,
    ) -> *mut std::ffi::c_void {
        // SAFETY: execute passes NUL-terminated strings.
        let call = unsafe { (read(verb), read(file)) };
        APARTMENT.set(apartment());
        EXECUTED.with_borrow_mut(|(code, calls)| {
            calls.push(call);
            *code as *mut std::ffi::c_void
        })
    }

    /// The whole path, commas included, is one NUL-terminated argument of the "explore" verb;
    /// only a result above 32 is success.
    #[test]
    fn a_folder_is_given_whole() {
        let path = Path::new("D:\\Games\\a, b");
        let got = wide(path).unwrap();
        assert_eq!(got.last(), Some(&0));
        assert_eq!(got.iter().filter(|c| **c == 0).count(), 1);
        let nul = Path::new("a\0b");
        assert_eq!(
            wide(nul).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            open_folder(nul).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        for (code, ok) in [(33, true), (32, false), (2, false), (0, false)] {
            EXECUTED.with_borrow_mut(|e| *e = (code, Vec::new()));
            assert_eq!(open_folder(path).is_ok(), ok, "{code}");
            let calls = EXECUTED.with_borrow(|e| e.1.clone());
            assert_eq!(calls, [("explore".into(), "D:\\Games\\a, b".into())]);
        }
        for (code, kind, windows) in [
            (0, std::io::ErrorKind::OutOfMemory, None),
            (2, std::io::ErrorKind::NotFound, Some(2)),
            (3, std::io::ErrorKind::NotFound, Some(3)),
            (5, std::io::ErrorKind::PermissionDenied, Some(5)),
            (8, std::io::ErrorKind::OutOfMemory, Some(8)),
            (31, std::io::ErrorKind::Other, None),
        ] {
            EXECUTED.with_borrow_mut(|e| *e = (code, Vec::new()));
            let e = open_folder(path).unwrap_err();
            assert_eq!((e.kind(), e.raw_os_error()), (kind, windows), "{code}");
            if kind == std::io::ErrorKind::Other {
                assert_eq!(e.to_string(), "ShellExecute returned 31");
            }
        }
    }

    /// An address reaches Windows unchanged, as the one file of the "open" verb, and a failure is
    /// an error.
    #[test]
    fn an_address_is_given_whole() {
        for url in [
            "https://news.example/a,%20b?d=1,2&e=a%2Cb#f",
            "steam://nav/games/details/620",
        ] {
            for (code, ok) in [(33, true), (31, false)] {
                EXECUTED.with_borrow_mut(|e| *e = (code, Vec::new()));
                assert_eq!(open(url).is_ok(), ok, "{code}");
                let calls = EXECUTED.with_borrow(|e| e.1.clone());
                assert_eq!(calls, [("open".into(), url.into())]);
            }
        }
        assert_eq!(
            open("https://news.example/\0a").unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn an_icon_path_is_ascii_with_backslashes() {
        assert_eq!(
            plain(Path::new("c:/games/steam/a.ico")).as_deref(),
            Some("c:\\games\\steam\\a.ico")
        );
        assert_eq!(plain(Path::new("c:/spi\u{e9}l/a.ico")), None);
    }

    /// Windows gives a complete list, with this process in it.
    #[cfg(feature = "demo")]
    #[test]
    fn real_process_list_has_this_process() {
        let list = process_list().unwrap();
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_str().unwrap().to_string();
        assert!(list.contains(&(std::process::id(), own)));
    }
}
