//! One-time move of the user's data from the app's earlier name. This module and backup.rs are
//! the only places that know that name.
//!
//! The old folder is only ever read, and only as plain files. SQLite is never pointed at it: to
//! read a database whose -wal has not been merged it would create or change -shm, and closing
//! the last connection would merge and delete the -wal. So each database is copied byte for byte
//! together with its sidecar files, SQLite opens that copy, and its backup API writes the final
//! file. Everything is built in data.migrating, and renaming that to data is the last step: an
//! interruption at any point leaves no data folder or a complete one.

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde::Serialize;
use serde_json::{Map, Value};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::env::AppEnv;
use crate::region::Region;
use crate::secrets::{KeyStore, WindowsKeyStore};
use crate::settings::backup_path;
use crate::t;
use crate::userdb::{corrupt_backup_path, is_corrupt, with_suffix};

/// The app's earlier name: its folder, its Credential Manager service and its exe.
const OLD_NAME: &str = "steam-collection-sorter";

const TEMP_DIR: &str = "data.migrating";
/// Inside TEMP_DIR: the byte-for-byte copies of the databases. Gone before the final rename.
const RAW_DIR: &str = "raw";
/// Open while a process migrates or skips. Windows deletes it when it is closed.
const LOCK_FILE: &str = "migrate.lock";

/// Files next to a database that hold part of its content. -shm is only an index of the -wal,
/// and SQLite builds a new one.
const SIDECARS: [&str; 2] = ["-wal", "-journal"];

/// The tables to check in each database, with the columns the app reads.
type Tables = &'static [(&'static str, &'static str)];
const NOTES: Tables = &[(
    "notes",
    "accountid, appid, status, rating, note, updated_at",
)];
const HISTORY: Tables = &[
    ("playtime", "accountid, appid, source, day, minutes"),
    (
        "prices",
        "appid, at, final_cents, original_cents, discount_pct",
    ),
    ("reads", "id, accountid, source, day"),
];
const CACHE: Tables = &[
    ("entries", "appid, source, body, fetched_at, failed_at"),
    ("thumb_failures", "appid, failed_at"),
    ("friend_games", "accountid, body, fetched_at, failed_at"),
];

/// Virus scanners and the indexer open new files for a moment, which blocks deleting and
/// renaming their folder.
const ATTEMPTS: u32 = 10;
const RETRY_DELAY: Duration = Duration::from_millis(200);

/// Data left by the app under its earlier name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Legacy {
    pub data: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    Notes,
    History,
    Settings,
    Cache,
    Thumbs,
    Key,
}

/// What was moved. Goes to the frontend: counts only, no content.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    pub notes: usize,
    pub play_records: usize,
    pub price_records: usize,
    /// Unreadable items, which start out empty. All but the cache are kept as .bak files.
    pub damaged: Vec<Item>,
    /// The API key was not copied and has to be entered again.
    pub key_failed: bool,
}

impl Item {
    /// That it was not moved, and what becomes of it.
    fn problem(self) -> String {
        match self {
            Self::Notes => t!("migrate.damaged.notes"),
            Self::History => t!("migrate.damaged.history"),
            Self::Settings => t!("migrate.damaged.settings"),
            Self::Cache => t!("migrate.damaged.cache"),
            Self::Thumbs => t!("migrate.damaged.thumbs"),
            Self::Key => t!("migrate.key_not_moved"),
        }
    }
}

impl Report {
    /// What the user has to know, for the app's error list: the migration window shows the
    /// report only once.
    pub fn problems(&self) -> Vec<String> {
        let key = self.key_failed.then_some(&Item::Key);
        self.damaged
            .iter()
            .chain(key)
            .map(|item| item.problem())
            .collect()
    }
}

/// Why nothing was moved. The text is for the user and contains no content of the files.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum MigrateError {
    #[error("{}", t!("migrate.old_app_running"))]
    OldAppRunning,
    #[error("{}", t!("migrate.copy_failed", error = .0))]
    Copy(String),
}

/// The old data, when there is some and this app has no data of its own yet.
pub fn find_legacy(env: &AppEnv, local_app_data: &Path) -> Option<Legacy> {
    if may_exist(&env.data_dir()) {
        return None;
    }
    let data = local_app_data.join(OLD_NAME).join("data");
    let found = match std::fs::metadata(&data) {
        Ok(m) => m.is_dir(),
        // Offer it when the folder cannot be looked at: the copy then says why it fails, instead
        // of the app quietly starting without the old data.
        Err(e) => e.kind() != ErrorKind::NotFound,
    };
    found.then_some(Legacy { data })
}

/// Start with empty data. The old data stays, and from now on find_legacy returns None.
pub fn skip(env: &AppEnv) -> std::io::Result<()> {
    let _lock = lock_root(&env.root)?;
    if may_exist(&env.data_dir()) {
        return Err(std::io::Error::other(already_there()));
    }
    std::fs::create_dir(env.data_dir())?;
    // Left by an interrupted run; it only wastes space.
    let _ = std::fs::remove_dir_all(env.root.join(TEMP_DIR));
    Ok(())
}

/// Copy the old data to the new place. On an error nothing is left behind, so that it can be
/// tried again. old_running tells whether the old app may be running.
pub fn migrate(
    legacy: &Legacy,
    env: &AppEnv,
    old_key: &dyn KeyStore,
    old_running: impl Fn() -> bool,
) -> Result<Report, MigrateError> {
    if old_running() {
        return Err(MigrateError::OldAppRunning);
    }
    // Held until this returns, also while cleaning up.
    let _lock = lock_root(&env.root).map_err(|e| failed(LOCK_FILE, e))?;
    let data = env.data_dir();
    if may_exist(&data) {
        return Err(MigrateError::Copy(already_there()));
    }
    let temp = env.root.join(TEMP_DIR);
    let remove_temp = || retry(|| remove_if_there(&temp), pause);
    remove_temp().map_err(|e| failed(TEMP_DIR, e))?;

    let result = copy_all(&legacy.data, &temp).and_then(|mut report| {
        // It may have been opened during the copy, and then has newer data.
        if old_running() {
            return Err(MigrateError::OldAppRunning);
        }
        report.key_failed = copy_key(old_key, env.key_store.as_ref()).is_err();
        if may_exist(&data) {
            return Err(MigrateError::Copy(already_there()));
        }
        retry(|| std::fs::rename(&temp, &data), pause).map_err(|e| failed(TEMP_DIR, e))?;
        Ok(report)
    });
    if result.is_err() {
        // What cannot be removed now is removed by the next try.
        let _ = remove_temp();
    }
    result
}

/// Where the old app kept the API key. Only read: the old entry stays.
pub fn old_key_store() -> WindowsKeyStore {
    WindowsKeyStore::for_service(OLD_NAME)
}

/// Whether the old app may be running: also true when that cannot be found out.
pub fn old_app_running() -> bool {
    may_be_running(process_list().as_deref())
}

/// list has each process id with its exe name. It has to contain this process, or it is not a
/// process list to rely on.
fn may_be_running(list: Option<&[(u32, String)]>) -> bool {
    let Some(list) = list else { return true };
    let old_exe = format!("{OLD_NAME}.exe");
    list.iter()
        .any(|(_, name)| name.eq_ignore_ascii_case(&old_exe))
        || !list.iter().any(|(id, _)| *id == std::process::id())
}

/// The running processes; None when Windows does not give a complete list. Asks Windows
/// directly, because tasklist can take most of a minute on a busy computer.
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

/// Keeps other processes of this app from migrating or skipping until the file is closed, which
/// Windows also does when a process dies. Creates root: only call it once the user has decided.
fn lock_root(root: &Path) -> std::io::Result<File> {
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    std::fs::create_dir_all(root)?;
    File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(root.join(LOCK_FILE))
        .map_err(|e| match e.raw_os_error() {
            Some(ERROR_SHARING_VIOLATION) => std::io::Error::other(t!("migrate.other_window")),
            _ => e,
        })
}

/// Also true when it cannot be found out: never write over something that may be there.
fn may_exist(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

fn already_there() -> String {
    t!("migrate.already_there")
}

/// name is a file or folder name, without the user's path.
fn failed(name: &str, e: impl std::fmt::Display) -> MigrateError {
    MigrateError::Copy(t!("migrate.file_error", name = name, error = e))
}

/// The last part of a path, for messages.
fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The full text of an SQLite error can contain the path, so use only its code.
fn without_path(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(code, _) => code.to_string(),
        other => other.to_string(),
    }
}

fn pause() {
    std::thread::sleep(RETRY_DELAY);
}

/// Tries op up to ATTEMPTS times and calls wait in between.
fn retry<T>(
    mut op: impl FnMut() -> std::io::Result<T>,
    mut wait: impl FnMut(),
) -> std::io::Result<T> {
    for _ in 1..ATTEMPTS {
        if let Ok(done) = op() {
            return Ok(done);
        }
        wait();
    }
    op()
}

fn remove_if_there(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Never replaces a key that the new entry already has. It may be newer.
fn copy_key(from: &dyn KeyStore, to: &dyn KeyStore) -> Result<(), String> {
    if to.get()?.is_some_and(|key| !key.trim().is_empty()) {
        return Ok(());
    }
    match from.get()? {
        Some(key) => to.set(&key),
        None => Ok(()),
    }
}

/// Fill temp with everything that will be in the new data folder.
fn copy_all(from: &Path, temp: &Path) -> Result<Report, MigrateError> {
    // A folder that cannot be read must not look like one without files.
    std::fs::read_dir(from).map_err(|e| failed("data", e))?;
    let raw = temp.join(RAW_DIR);
    std::fs::create_dir_all(&raw).map_err(|e| failed(TEMP_DIR, e))?;
    let now = chrono::Utc::now().timestamp();
    let mut report = Report::default();

    match copy_database(from, "notes.sqlite", NOTES, temp, back_up)? {
        Some(rows) => report.notes = rows[0],
        None => {
            keep_damaged(from, "notes.sqlite", temp, now)?;
            report.damaged.push(Item::Notes);
        }
    }
    match copy_database(from, "history.sqlite", HISTORY, temp, back_up)? {
        Some(rows) => {
            report.play_records = rows[0];
            report.price_records = rows[1];
        }
        None => {
            keep_damaged(from, "history.sqlite", temp, now)?;
            report.damaged.push(Item::History);
        }
    }
    if !copy_settings(from, temp)? {
        report.damaged.push(Item::Settings);
    }
    if copy_database(from, "cache.sqlite", CACHE, temp, back_up)?.is_none() {
        report.damaged.push(Item::Cache);
    }
    if !copy_thumbs(&from.join("thumbs"), &temp.join("thumbs"))? {
        report.damaged.push(Item::Thumbs);
    }

    retry(|| remove_if_there(&raw), pause).map_err(|e| failed(TEMP_DIR, e))?;
    Ok(report)
}

/// Copy one database and return the number of rows of each table; None when it is damaged. A
/// database that does not exist has no rows. write_copy is back_up, except in tests.
fn copy_database(
    from: &Path,
    name: &str,
    tables: Tables,
    temp: &Path,
    write_copy: impl FnOnce(&Path, &Path) -> rusqlite::Result<()>,
) -> Result<Option<Vec<usize>>, MigrateError> {
    let source = from.join(name);
    let raw = temp.join(RAW_DIR).join(name);
    let main_size = copy_parts(&source, &raw, || {})?;
    if main_size == 0 {
        // SQLite deletes a -wal without a main file, so do not let it open this one.
        let only_sidecars = SIDECARS
            .iter()
            .any(|s| std::fs::metadata(with_suffix(&raw, s)).is_ok_and(|m| m.len() > 0));
        return Ok((!only_sidecars).then(|| vec![0; tables.len()]));
    }
    let rows = match check(&raw, tables) {
        Ok(rows) => rows,
        Err(e) if is_damage(&e) => return Ok(None),
        Err(e) => return Err(failed(name, without_path(&e))),
    };
    let target = temp.join(name);
    write_copy(&raw, &target).map_err(|e| failed(name, without_path(&e)))?;
    verify(&target, tables, &rows).map_err(|e| failed(name, e))?;
    Ok(Some(rows))
}

/// Whether the finished copy is intact and complete. The source was fine, so a bad copy is a
/// failed copy and not damage.
fn verify(copy: &Path, tables: Tables, rows: &[usize]) -> Result<(), String> {
    match check(copy, tables) {
        Ok(copied) if copied == rows => Ok(()),
        Ok(_) => Err(t!("migrate.count_differs")),
        Err(e) => Err(without_path(&e)),
    }
}

/// Copy a database file and its sidecar files as they are, and make sure that nothing changed
/// them in between. Returns the size of the main file; 0 when there is none. copied is called
/// after the first pass; only tests do something there.
fn copy_parts(source: &Path, target: &Path, copied: impl FnOnce()) -> Result<u64, MigrateError> {
    let mut parts = vec![(source.to_path_buf(), target.to_path_buf())];
    for suffix in SIDECARS {
        parts.push((with_suffix(source, suffix), with_suffix(target, suffix)));
    }
    let mut main_size = None;
    for (from, to) in &parts {
        let size = copy_file(from, to).map_err(|e| failed(&file_name(from), e))?;
        main_size.get_or_insert(size.unwrap_or(0));
    }
    copied();
    // This reads each file a second time. Equal content both times means that all of them are
    // from the same moment.
    for (from, to) in &parts {
        if !same_content(from, to).map_err(|e| failed(&file_name(from), e))? {
            return Err(failed(&file_name(from), t!("migrate.file_changed")));
        }
    }
    Ok(main_size.unwrap_or(0))
}

/// Copy the content, not the attributes: a read-only file would stay read-only. Returns the
/// size; None when there is no such file.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<Option<u64>> {
    let Some(mut source) = open_if_there(from)? else {
        return Ok(None);
    };
    let mut target = File::create(to)?;
    let size = std::io::copy(&mut source, &mut target)?;
    target.sync_all()?;
    Ok(Some(size))
}

fn open_if_there(path: &Path) -> std::io::Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether both files have the same bytes, or neither exists.
fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut a, mut b) = match (open_if_there(a)?, open_if_there(b)?) {
        (Some(a), Some(b)) => (BufReader::new(a), BufReader::new(b)),
        (None, None) => return Ok(true),
        _ => return Ok(false),
    };
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let n = left.len().min(right.len());
        if left[..n] != right[..n] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        a.consume(n);
        b.consume(n);
    }
}

/// Check a database file as the app does when it opens it (see userdb), read every row of the tables and return how many there are.
fn check(path: &Path, tables: Tables) -> rusqlite::Result<Vec<usize>> {
    let conn = open_existing(path)?;
    let problems = conn
        .prepare("PRAGMA quick_check")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if problems != ["ok"] {
        return Err(quick_check_error(&problems));
    }
    let counts = tables
        .iter()
        .map(|(table, columns)| count_rows(&conn, table, columns))
        .collect::<rusqlite::Result<_>>()?;
    conn.close().map_err(|(_, e)| e)?;
    Ok(counts)
}

/// The error for what quick_check found. It also reports a page that could not be read, as
/// text with the error code: a disk error there is not damage.
fn quick_check_error(problems: &[String]) -> rusqlite::Error {
    let error = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
    problems
        .iter()
        .flat_map(|text| text.split("error code=").skip(1))
        .filter_map(|rest| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .map(error)
        .find(|e| !is_damage(e))
        .unwrap_or_else(|| error(rusqlite::ffi::SQLITE_CORRUPT))
}

/// Never creates a file. Writable, because reading a -wal needs a new -shm.
fn open_existing(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
}

/// Not count(*), which may read only an index. A table that does not exist yet has no rows: the
/// app creates missing tables when it opens the file.
fn count_rows(conn: &Connection, table: &str, columns: &str) -> rusqlite::Result<usize> {
    if !conn.table_exists(None, table)? {
        return Ok(0);
    }
    let mut statement = conn.prepare(&format!("SELECT {columns} FROM {table}"))?;
    let mut rows = statement.query([])?;
    let mut count = 0;
    while rows.next()?.is_some() {
        count += 1;
    }
    Ok(count)
}

/// The content cannot be read as what it should be: not a database, corrupt, or a table without
/// the app's columns. A locked file or a full disk is not damage.
fn is_damage(e: &rusqlite::Error) -> bool {
    use rusqlite::Error::{SqlInputError, SqliteFailure};
    is_corrupt(e)
        || matches!(e, SqlInputError { error, .. } | SqliteFailure(error, _)
            if error.code == ErrorCode::Unknown && error.extended_code == rusqlite::ffi::SQLITE_ERROR)
}

fn back_up(from: &Path, to: &Path) -> rusqlite::Result<()> {
    let source = open_existing(from)?;
    let mut target = Connection::open(to)?;
    // -1: all pages in one step. Nothing else has these files open.
    let step = Backup::new(&source, &mut target)?.step(-1)?;
    if step != StepResult::Done {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        ));
    }
    target.close().map_err(|(_, e)| e)
}

/// Keep a damaged database as it is, under the name the app uses for that (see userdb).
fn keep_damaged(from: &Path, name: &str, temp: &Path, now: i64) -> Result<(), MigrateError> {
    let bak = corrupt_backup_path(&temp.join(name), now);
    copy_parts(&from.join(name), &bak, || {}).map(drop)
}

/// False when the file is not a JSON object; it is then kept as .bak. Single values the app does
/// not understand are handled when it loads the settings.
///
/// Without a usable file, the new one has only the store region: Taiwan, where all the old prices
/// are from, and not the region of Windows that a new install gets.
fn copy_settings(from: &Path, temp: &Path) -> Result<bool, MigrateError> {
    const NAME: &str = "settings.json";
    let target = temp.join(NAME);
    copy_parts(&from.join(NAME), &target, || {})?;
    let usable = || -> std::io::Result<bool> {
        let usable = match open_if_there(&target)? {
            None => true,
            Some(mut file) => {
                let mut json = Vec::new();
                file.read_to_end(&mut json)?;
                drop(file);
                if serde_json::from_slice::<Map<String, Value>>(&json).is_ok() {
                    return Ok(true);
                }
                std::fs::rename(&target, backup_path(&target))?;
                false
            }
        };
        let only_region = serde_json::json!({ "region": Region::Tw });
        std::fs::write(&target, only_region.to_string())?;
        Ok(usable)
    };
    usable().map_err(|e| failed(NAME, e))
}

/// Anything that is not a file is left out.
fn copy_thumb(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(from)?.is_file() {
        let bytes = std::fs::read(from)?;
        File::create(to)?.write_all(&bytes)?;
    }
    Ok(())
}

/// False when thumbs is not a folder.
fn copy_thumbs(from: &Path, to: &Path) -> Result<bool, MigrateError> {
    let folder_failed = |e| failed("thumbs", e);
    match std::fs::metadata(from) {
        Ok(m) if !m.is_dir() => return Ok(false),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(folder_failed(e)),
    }
    std::fs::create_dir(to).map_err(folder_failed)?;
    for entry in std::fs::read_dir(from).map_err(folder_failed)? {
        let path = entry.map_err(folder_failed)?.path();
        let name = file_name(&path);
        copy_thumb(&path, &to.join(&name)).map_err(|e| failed(&name, e))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cache::{Cache, Source};
    use crate::env::Access;
    use crate::history::History;
    use crate::i18n::{Lang, with_lang};
    use crate::notes::{Note, NoteStatus, NotesStore};
    use crate::region::Region;
    use crate::settings::load_settings_report;

    const KEY: &str = "0123456789ABCDEF0123456789ABCDEF";

    /// A key store in memory.
    #[derive(Clone, Default)]
    struct FakeKeys {
        key: Arc<Mutex<Option<String>>>,
        get_fails: bool,
        set_fails: bool,
    }

    impl FakeKeys {
        fn with_key() -> Self {
            Self {
                key: Arc::new(Mutex::new(Some(KEY.to_string()))),
                ..Self::default()
            }
        }

        fn unreadable() -> Self {
            Self {
                get_fails: true,
                ..Self::default()
            }
        }

        fn read_only() -> Self {
            Self {
                set_fails: true,
                ..Self::default()
            }
        }

        fn saved(&self) -> Option<String> {
            self.key.lock().unwrap().clone()
        }
    }

    impl KeyStore for FakeKeys {
        fn get(&self) -> Result<Option<String>, String> {
            match self.get_fails {
                true => Err("broken".to_string()),
                false => Ok(self.saved()),
            }
        }
        fn set(&self, key: &str) -> Result<(), String> {
            if self.set_fails {
                return Err("broken".to_string());
            }
            *self.key.lock().unwrap() = Some(key.to_string());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            panic!("the migration never deletes a key");
        }
    }

    /// A made-up %LOCALAPPDATA% with the old app's data; removed afterwards.
    struct Pc {
        base: PathBuf,
        old_keys: FakeKeys,
        new_keys: FakeKeys,
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    impl Pc {
        /// Only the old data folder, without files.
        fn empty() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let base = std::env::temp_dir().join(format!("bah-migrate-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let pc = Self {
                base,
                old_keys: FakeKeys::default(),
                new_keys: FakeKeys::default(),
            };
            std::fs::create_dir_all(pc.old("")).unwrap();
            pc
        }

        /// Two notes, three play records, one price, settings, one cache entry and a picture.
        fn new() -> Self {
            let pc = Self::empty();
            let mut notes = NotesStore::open(&pc.old("notes.sqlite")).unwrap();
            for appid in [620, 730] {
                notes.set(1, appid, &note(appid), 5).unwrap();
            }
            database(
                &pc.old("history.sqlite"),
                "CREATE TABLE playtime (accountid INTEGER, appid INTEGER, source TEXT, day TEXT,
                    minutes INTEGER);
                 INSERT INTO playtime VALUES (1, 620, 'local', '2026-12-14', 60),
                    (1, 620, 'local', '2026-12-15', 90), (1, 730, 'owned', '2026-12-15', 10);
                 CREATE TABLE prices (appid INTEGER, at INTEGER, final_cents INTEGER,
                    original_cents INTEGER, discount_pct INTEGER);
                 INSERT INTO prices VALUES (620, 5, 8000, 26800, 70);",
            );
            let cache = Cache::open(&pc.old("cache.sqlite")).unwrap();
            cache
                .put_ok(620, Source::StoreItems(Lang::ZhTw), "body", 5)
                .unwrap();
            std::fs::write(
                pc.old("settings.json"),
                r#"{"account_id": 1, "column_widths": {"名稱": 300}}"#,
            )
            .unwrap();
            std::fs::create_dir(pc.old("thumbs")).unwrap();
            std::fs::write(pc.old("thumbs/620.jpg"), b"picture").unwrap();
            pc
        }

        /// A file in the old data folder.
        fn old(&self, name: &str) -> PathBuf {
            self.base.join(OLD_NAME).join("data").join(name)
        }

        fn env(&self) -> AppEnv {
            AppEnv {
                root: self.base.join("buy-and-hold"),
                steam_root: None,
                key_store: Box::new(self.new_keys.clone()),
                access: Access::Offline,
            }
        }

        /// A file in the new data folder.
        fn new_file(&self, name: &str) -> PathBuf {
            self.env().data_dir().join(name)
        }

        fn temp(&self) -> PathBuf {
            self.env().root.join(TEMP_DIR)
        }

        fn legacy(&self) -> Option<Legacy> {
            find_legacy(&self.env(), &self.base)
        }

        fn run_while(&self, old_running: impl Fn() -> bool) -> Result<Report, MigrateError> {
            let legacy = self.legacy().expect("there is old data");
            migrate(&legacy, &self.env(), &self.old_keys, old_running)
        }

        fn run(&self) -> Result<Report, MigrateError> {
            self.run_while(|| false)
        }

        fn new_notes(&self) -> crate::notes::NoteMap {
            NotesStore::open(&self.new_file("notes.sqlite"))
                .unwrap()
                .load(1)
                .unwrap()
        }

        fn assert_nothing_left(&self) {
            assert!(!self.env().data_dir().exists(), "data");
            assert!(!self.temp().exists(), "{TEMP_DIR}");
        }
    }

    fn note(appid: u32) -> Note {
        Note {
            status: Some(NoteStatus::Playing),
            rating: Some(4),
            text: format!("note {appid}"),
        }
    }

    fn database(path: &Path, sql: &str) {
        Connection::open(path).unwrap().execute_batch(sql).unwrap();
    }

    /// Every file below dir with its content.
    fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut all = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                all.extend(contents(&path));
            } else {
                all.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
        all
    }

    fn names(dir: &Path) -> Vec<String> {
        contents(dir)
            .keys()
            .map(|p| p.strip_prefix(dir).unwrap().display().to_string())
            .collect()
    }

    /// Overwrites the middle of a database, so that it opens but its content is corrupt.
    fn corrupt(path: &Path) {
        let mut bytes = std::fs::read(path).unwrap();
        let len = bytes.len();
        assert!(len > 4096, "{len}");
        bytes[4096..].fill(0xA5);
        std::fs::write(path, bytes).unwrap();
    }

    fn lock(path: &Path) -> File {
        File::options().read(true).share_mode(0).open(path).unwrap()
    }

    #[test]
    fn everything_is_copied_and_counted() {
        let pc = Pc::new();
        let want = Report {
            notes: 2,
            play_records: 3,
            price_records: 1,
            damaged: vec![],
            key_failed: false,
        };
        assert_eq!(pc.run(), Ok(want));
        assert_eq!(
            names(&pc.env().data_dir()),
            [
                "cache.sqlite",
                "history.sqlite",
                "notes.sqlite",
                "settings.json",
                "thumbs\\620.jpg"
            ]
        );
        assert!(!pc.temp().exists());
        assert_eq!(pc.new_notes(), [(620, note(620)), (730, note(730))].into());
        let cache = Cache::open(&pc.new_file("cache.sqlite")).unwrap();
        assert_eq!(
            cache
                .body(620, Source::StoreItems(Lang::ZhTw))
                .unwrap()
                .as_deref(),
            Some("body")
        );
        let (settings, problems, ..) = load_settings_report(&pc.new_file("settings.json"));
        assert_eq!(settings.account_id, Some(1));
        assert_eq!(settings.column_widths, [("name".to_string(), 300)].into());
        assert_eq!(
            settings.region,
            Region::Tw,
            "the old app showed prices in Taiwan"
        );
        assert!(problems.is_empty(), "{problems:?}");
        let (mut history, problems) =
            History::open(&pc.new_file("history.sqlite"), 5, Arc::new(|| {}));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(history.prices(620, Region::Tw, i64::MAX).0.len(), 1);
        history.close();
        assert_eq!(
            std::fs::read(pc.new_file("thumbs/620.jpg")).unwrap(),
            b"picture"
        );
        assert_eq!(pc.legacy(), None, "only once");
    }

    #[test]
    fn wal_only_notes_are_copied() {
        let pc = Pc::new();
        let mut open = NotesStore::open(&pc.old("notes.sqlite")).unwrap();
        open.set(1, 440, &note(440), 6).unwrap();
        let before = contents(&pc.old(""));
        assert!(!before[&pc.old("notes.sqlite-wal")].is_empty());

        assert_eq!(pc.run().unwrap().notes, 3);
        assert_eq!(pc.new_notes()[&440], note(440));
        // The -shm of an open database is locked memory, not data.
        let mut after = contents(&pc.old(""));
        let mut want = before;
        for files in [&mut after, &mut want] {
            files.remove(&pc.old("notes.sqlite-shm"));
        }
        assert!(after == want, "the old files changed");
        drop(open);
    }

    /// What a crash leaves: a -wal that nothing has merged, with or without its -shm.
    #[test]
    fn wal_without_a_connection_is_copied_and_left_alone() {
        for with_shm in [true, false] {
            let pc = Pc::new();
            let crashed = pc.base.join("crashed");
            std::fs::create_dir(&crashed).unwrap();
            let mut open = NotesStore::open(&pc.old("notes.sqlite")).unwrap();
            open.set(1, 440, &note(440), 6).unwrap();
            let parts = ["notes.sqlite", "notes.sqlite-wal", "notes.sqlite-shm"];
            for name in parts {
                std::fs::write(crashed.join(name), std::fs::read(pc.old(name)).unwrap()).unwrap();
            }
            drop(open);
            for name in &parts[..if with_shm { 3 } else { 2 }] {
                std::fs::copy(crashed.join(name), pc.old(name)).unwrap();
            }
            let before = contents(&pc.old(""));
            assert_eq!(pc.run().unwrap().notes, 3, "with -shm: {with_shm}");
            assert_eq!(pc.new_notes()[&440], note(440));
            assert!(contents(&pc.old("")) == before, "the old files changed");
        }
    }

    #[test]
    fn old_files_are_unchanged() {
        let pc = Pc::new();
        corrupt(&pc.old("history.sqlite"));
        let before = contents(&pc.old(""));
        assert_eq!(before.len(), 5);
        pc.run().unwrap();
        // Same files, same content, and nothing new next to them.
        assert!(contents(&pc.old("")) == before);
    }

    #[test]
    fn existing_data_dir_is_never_touched() {
        let pc = Pc::new();
        let legacy = pc.legacy().unwrap();
        assert_eq!(legacy.data, pc.old(""));
        std::fs::create_dir_all(pc.env().data_dir()).unwrap();
        assert_eq!(pc.legacy(), None, "also when it is empty");
        std::fs::write(pc.new_file("notes.sqlite"), b"mine").unwrap();
        let result = migrate(&legacy, &pc.env(), &pc.old_keys, || false);
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
        assert_eq!(names(&pc.env().data_dir()), ["notes.sqlite"]);
        assert_eq!(std::fs::read(pc.new_file("notes.sqlite")).unwrap(), b"mine");
        assert!(!pc.temp().exists());
    }

    #[test]
    fn data_dir_made_during_the_copy_is_kept() {
        let pc = Pc::new();
        let calls = Cell::new(0);
        let result = pc.run_while(|| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                std::fs::create_dir(pc.env().data_dir()).unwrap();
            }
            false
        });
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
        assert!(names(&pc.env().data_dir()).is_empty());
        assert!(!pc.temp().exists());
    }

    #[test]
    fn without_old_data_there_is_nothing_to_offer() {
        let pc = Pc::empty();
        std::fs::remove_dir(pc.old("")).unwrap();
        assert_eq!(pc.legacy(), None);
        std::fs::write(pc.base.join(OLD_NAME).join("data"), b"a file").unwrap();
        assert_eq!(pc.legacy(), None);
    }

    /// Looking for the old data creates nothing: an interrupted start offers it again.
    #[test]
    fn looking_creates_no_folder() {
        let pc = Pc::new();
        assert!(pc.legacy().is_some());
        assert!(!pc.env().root.exists());
    }

    #[test]
    fn old_folder_that_cannot_be_looked_at_is_offered_and_refused() {
        let pc = Pc::empty();
        // Not a valid path, so the lookup fails with something else than "not found".
        let base = PathBuf::from("bad\0path");
        let legacy = find_legacy(&pc.env(), &base).unwrap();
        let result = migrate(&legacy, &pc.env(), &pc.old_keys, || false);
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
        pc.assert_nothing_left();
    }

    #[test]
    fn old_folder_gone_since_the_start_is_an_error() {
        let pc = Pc::new();
        let legacy = pc.legacy().unwrap();
        std::fs::remove_dir_all(pc.old("")).unwrap();
        let result = migrate(&legacy, &pc.env(), &pc.old_keys, || false);
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
        pc.assert_nothing_left();
    }

    #[test]
    fn missing_files_are_not_damaged() {
        let pc = Pc::empty();
        assert_eq!(pc.run(), Ok(Report::default()));
        assert_eq!(names(&pc.env().data_dir()), ["settings.json"]);
    }

    /// The new settings have only the store region, Taiwan, and get the views of a new install.
    fn assert_only_region_taiwan(pc: &Pc) {
        let path = pc.new_file("settings.json");
        let json: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({"region": "TW"}));
        let (settings, problems, ..) = load_settings_report(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.region, Region::Tw);
        let (new_install, ..) = load_settings_report(&pc.new_file("missing.json"));
        assert_ne!(new_install.region, Region::Tw);
        let names = |s: &crate::settings::Settings| -> Vec<String> {
            s.views.iter().map(|v| v.name.clone()).collect()
        };
        assert_eq!(names(&settings), names(&new_install));
        assert!(!settings.views.is_empty());
    }

    /// The old app showed prices from Taiwan only, also without a settings file.
    #[test]
    fn without_old_settings_the_region_is_taiwan() {
        let pc = Pc::new();
        std::fs::remove_file(pc.old("settings.json")).unwrap();
        let report = pc.run().unwrap();
        assert!(report.damaged.is_empty());
        assert_only_region_taiwan(&pc);
        assert!(kept(&pc).is_empty());
    }

    #[test]
    fn database_without_tables_has_no_rows() {
        let pc = Pc::empty();
        database(&pc.old("notes.sqlite"), "PRAGMA user_version = 1");
        std::fs::write(pc.old("history.sqlite"), b"").unwrap();
        assert_eq!(pc.run(), Ok(Report::default()));
        assert!(pc.new_notes().is_empty());
    }

    #[test]
    fn old_app_running_copies_nothing() {
        let pc = Pc::new();
        assert_eq!(pc.run_while(|| true), Err(MigrateError::OldAppRunning));
        pc.assert_nothing_left();
    }

    #[test]
    fn old_app_started_during_the_copy_cancels_it() {
        let mut pc = Pc::new();
        pc.old_keys = FakeKeys::with_key();
        let calls = Cell::new(0);
        let started = || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        assert_eq!(pc.run_while(started), Err(MigrateError::OldAppRunning));
        pc.assert_nothing_left();
        assert_eq!(pc.new_keys.saved(), None);
        assert_eq!(pc.run().unwrap().notes, 2, "can be tried again");
    }

    /// The .bak files in the new data folder with their content.
    fn kept(pc: &Pc) -> Vec<(String, Vec<u8>)> {
        contents(&pc.env().data_dir())
            .into_iter()
            .map(|(p, bytes)| (p.file_name().unwrap().to_str().unwrap().to_string(), bytes))
            .filter(|(name, _)| name.contains(".bak"))
            .collect()
    }

    #[test]
    fn corrupt_history_keeps_notes() {
        let pc = Pc::new();
        corrupt(&pc.old("history.sqlite"));
        let report = pc.run().unwrap();
        assert_eq!(report.damaged, [Item::History]);
        assert_eq!((report.notes, report.play_records), (2, 0));
        assert_eq!(pc.new_notes().len(), 2);
        assert!(!pc.new_file("history.sqlite").exists());
        let [(name, bytes)] = &kept(&pc)[..] else {
            panic!("one .bak file");
        };
        assert!(
            name.starts_with("history.sqlite.") && name.ends_with(".bak"),
            "{name}"
        );
        assert!(*bytes == std::fs::read(pc.old("history.sqlite")).unwrap());
    }

    #[test]
    fn corrupt_notes_keep_history() {
        let pc = Pc::new();
        std::fs::write(pc.old("notes.sqlite"), b"this is not a database at all").unwrap();
        let report = pc.run().unwrap();
        assert_eq!(report.damaged, [Item::Notes]);
        assert_eq!((report.notes, report.play_records), (0, 3));
        assert!(!pc.new_file("notes.sqlite").exists());
        let [(name, bytes)] = &kept(&pc)[..] else {
            panic!("one .bak file");
        };
        assert!(name.starts_with("notes.sqlite."), "{name}");
        assert_eq!(bytes, b"this is not a database at all");
    }

    /// SQLite would delete a -wal whose main file is gone or empty; it may be all there is.
    #[test]
    fn wal_without_its_database_is_kept_as_damaged() {
        for empty_main in [true, false] {
            let pc = Pc::empty();
            std::fs::write(pc.old("notes.sqlite-wal"), b"wal").unwrap();
            if empty_main {
                std::fs::write(pc.old("notes.sqlite"), b"").unwrap();
            }
            assert_eq!(pc.run().unwrap().damaged, [Item::Notes]);
            let files = kept(&pc);
            let (name, bytes) = files.last().unwrap();
            assert!(name.ends_with(".bak-wal"), "{name}");
            assert_eq!(bytes, b"wal");
        }
    }

    #[test]
    fn empty_wal_without_its_database_is_nothing() {
        let pc = Pc::empty();
        std::fs::write(pc.old("notes.sqlite-wal"), b"").unwrap();
        assert_eq!(pc.run(), Ok(Report::default()));
    }

    #[test]
    fn table_with_other_columns_is_damaged() {
        let pc = Pc::new();
        std::fs::remove_file(pc.old("notes.sqlite")).unwrap();
        database(
            &pc.old("notes.sqlite"),
            "CREATE TABLE notes (something); INSERT INTO notes VALUES (1);",
        );
        assert_eq!(pc.run().unwrap().damaged, [Item::Notes]);
        assert_eq!(kept(&pc).len(), 1);
    }

    #[test]
    fn corrupt_cache_is_left_out() {
        let pc = Pc::new();
        corrupt(&pc.old("cache.sqlite"));
        let report = pc.run().unwrap();
        assert_eq!(report.damaged, [Item::Cache]);
        assert_eq!(report.notes, 2);
        assert!(!pc.new_file("cache.sqlite").exists());
        assert!(kept(&pc).is_empty());
    }

    #[test]
    fn corrupt_settings_are_kept_aside() {
        for bad in ["{\"account_id\": 1", "[1]"] {
            let pc = Pc::new();
            std::fs::write(pc.old("settings.json"), bad).unwrap();
            let report = pc.run().unwrap();
            assert_eq!(report.damaged, [Item::Settings]);
            assert_only_region_taiwan(&pc);
            assert_eq!(
                kept(&pc),
                [("settings.json.bak".to_string(), bad.as_bytes().to_vec())]
            );
        }
    }

    #[test]
    fn thumbs_that_are_no_folder_are_left_out() {
        let pc = Pc::new();
        std::fs::remove_dir_all(pc.old("thumbs")).unwrap();
        std::fs::write(pc.old("thumbs"), b"x").unwrap();
        assert_eq!(pc.run().unwrap().damaged, [Item::Thumbs]);
        assert!(!pc.new_file("thumbs").exists());
    }

    #[test]
    fn locked_file_aborts_cleanly() {
        with_lang(Lang::ZhTw, || {
            for name in [
                "settings.json",
                "notes.sqlite",
                "history.sqlite",
                "cache.sqlite",
                "thumbs/620.jpg",
            ] {
                let pc = Pc::new();
                let before = contents(&pc.old(""));
                let locked = lock(&pc.old(name));
                let result = pc.run();
                let Err(MigrateError::Copy(reason)) = result else {
                    panic!("{name}: {result:?}");
                };
                let file = name.split('/').next_back().unwrap();
                assert!(reason.starts_with(&format!("{file}：")), "{reason}");
                assert!(!reason.contains(pc.base.to_str().unwrap()), "{reason}");
                pc.assert_nothing_left();
                drop(locked);
                assert_eq!(pc.run().unwrap().damaged, [], "{name}");
                assert!(contents(&pc.old("")) == before);
            }
        });
    }

    #[test]
    fn locked_wal_is_named() {
        with_lang(Lang::ZhTw, || {
            let pc = Pc::new();
            std::fs::write(pc.old("notes.sqlite-wal"), b"").unwrap();
            let _locked = lock(&pc.old("notes.sqlite-wal"));
            let result = pc.run();
            let Err(MigrateError::Copy(reason)) = result else {
                panic!("{result:?}");
            };
            assert!(reason.starts_with("notes.sqlite-wal："), "{reason}");
        });
    }

    #[test]
    fn folder_in_thumbs_is_left_out() {
        let pc = Pc::new();
        std::fs::create_dir(pc.old("thumbs/folder")).unwrap();
        assert_eq!(pc.run().unwrap().damaged, []);
        assert!(!pc.new_file("thumbs/folder").exists());
        assert!(pc.new_file("thumbs/620.jpg").exists());
    }

    /// As another process of this app does it.
    #[test]
    fn only_one_process_migrates_or_skips() {
        with_lang(Lang::ZhTw, || {
            let pc = Pc::new();
            let held = lock_root(&pc.env().root).unwrap();
            std::fs::create_dir(pc.temp()).unwrap();
            std::fs::write(pc.temp().join("notes.sqlite"), b"of the other").unwrap();

            let Err(MigrateError::Copy(reason)) = pc.run() else {
                panic!("migrated without the lock");
            };
            assert!(reason.contains("另一個視窗"), "{reason}");
            let error = skip(&pc.env()).unwrap_err().to_string();
            assert!(error.contains("另一個視窗"), "{error}");
            assert!(!pc.env().data_dir().exists());
            assert_eq!(names(&pc.temp()), ["notes.sqlite"], "not touched");

            drop(held);
            assert_eq!(names(&pc.env().root), ["data.migrating\\notes.sqlite"]);
            assert_eq!(pc.run().unwrap().notes, 2, "can be tried again");
        });
    }

    #[test]
    fn lock_is_held_during_the_copy_and_gone_afterwards() {
        let pc = Pc::new();
        let calls = Cell::new(0);
        let result = pc.run_while(|| {
            calls.set(calls.get() + 1);
            assert_eq!(lock_root(&pc.env().root).is_err(), calls.get() == 2);
            false
        });
        assert_eq!(result.unwrap().notes, 2);
        assert_eq!(calls.get(), 2);
        assert!(!pc.env().root.join(LOCK_FILE).exists());
    }

    /// Another process finished first. Its data must not be taken for an empty start.
    #[test]
    fn skipping_refuses_data_that_exists() {
        let pc = Pc::new();
        pc.run().unwrap();
        assert!(skip(&pc.env()).is_err());
        assert_eq!(pc.new_notes().len(), 2);
    }

    /// The .bak is the only new copy of damaged data, so failing to write it also cancels.
    #[test]
    fn unusable_target_aborts_cleanly() {
        let pc = Pc::new();
        std::fs::write(pc.env().root, b"a file").unwrap();
        let result = pc.run();
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
        assert_eq!(std::fs::read(pc.env().root).unwrap(), b"a file");
    }

    #[test]
    fn leftover_temp_dir_is_replaced() {
        let pc = Pc::new();
        std::fs::create_dir_all(pc.temp().join(RAW_DIR)).unwrap();
        for name in ["notes.sqlite", "raw/notes.sqlite-wal", "half.tmp"] {
            std::fs::write(pc.temp().join(name), b"half").unwrap();
        }
        assert_eq!(pc.run().unwrap().notes, 2);
        assert!(!pc.new_file("half.tmp").exists());
        assert!(!pc.temp().exists());
    }

    #[test]
    fn key_is_copied_and_old_key_kept() {
        let mut pc = Pc::new();
        pc.old_keys = FakeKeys::with_key();
        assert!(!pc.run().unwrap().key_failed);
        assert_eq!(pc.new_keys.saved().as_deref(), Some(KEY));
        assert_eq!(pc.old_keys.saved().as_deref(), Some(KEY));
    }

    #[test]
    fn key_in_the_new_entry_is_not_replaced() {
        for (new, want) in [("newer", "newer"), (" ", KEY)] {
            let mut pc = Pc::new();
            pc.old_keys = FakeKeys::with_key();
            pc.new_keys.set(new).unwrap();
            assert!(!pc.run().unwrap().key_failed);
            assert_eq!(pc.new_keys.saved().as_deref(), Some(want));
        }
    }

    #[test]
    fn key_failure_only_sets_flag() {
        for (old, new) in [
            (FakeKeys::unreadable(), FakeKeys::default()),
            (FakeKeys::with_key(), FakeKeys::unreadable()),
            (FakeKeys::with_key(), FakeKeys::read_only()),
        ] {
            let mut pc = Pc::new();
            (pc.old_keys, pc.new_keys) = (old, new);
            let report = pc.run().unwrap();
            assert!(report.key_failed);
            assert_eq!(pc.new_keys.saved(), None);
            assert_eq!((report.notes, report.damaged.len()), (2, 0));
            assert_eq!(pc.new_notes().len(), 2);
        }
    }

    #[test]
    fn skipping_starts_empty_and_is_final() {
        let pc = Pc::new();
        let before = contents(&pc.old(""));
        std::fs::create_dir_all(pc.temp()).unwrap();
        skip(&pc.env()).unwrap();
        assert!(names(&pc.env().data_dir()).is_empty());
        assert!(!pc.temp().exists());
        assert_eq!(pc.legacy(), None);
        assert!(contents(&pc.old("")) == before);
    }

    #[test]
    fn failed_skip_is_reported() {
        let pc = Pc::new();
        std::fs::write(pc.env().root, b"a file").unwrap();
        assert!(skip(&pc.env()).is_err());
    }

    #[test]
    fn problems_name_what_was_not_moved() {
        with_lang(Lang::ZhTw, || {
            assert!(Report::default().problems().is_empty());
            let report = Report {
                damaged: vec![Item::Notes, Item::Thumbs],
                key_failed: true,
                ..Report::default()
            };
            let [notes, thumbs, key] = &report.problems()[..] else {
                panic!("{:?}", report.problems());
            };
            assert!(notes.contains("註記") && notes.contains(".bak"), "{notes}");
            assert!(
                thumbs.contains("縮圖") && !thumbs.contains(".bak"),
                "{thumbs}"
            );
            assert!(key.contains("重新輸入"), "{key}");
        });
    }

    #[test]
    fn report_for_the_frontend() {
        let report = Report {
            notes: 1,
            play_records: 2,
            price_records: 3,
            damaged: vec![Item::History, Item::Cache],
            key_failed: true,
        };
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({"notes": 1, "play_records": 2, "price_records": 3,
                "damaged": ["history", "cache"], "key_failed": true})
        );
    }

    #[test]
    fn unreliable_process_list_counts_as_running() {
        let own = (std::process::id(), "test.exe".to_string());
        let with = |name: &str| {
            let system = (4, "System".to_string());
            may_be_running(Some(&[system, own.clone(), (8, name.to_string())]))
        };
        assert!(!with("steam.exe"));
        assert!(with("Steam-Collection-Sorter.exe"));
        assert!(may_be_running(None));
        assert!(may_be_running(Some(&[])));
        assert!(may_be_running(Some(&[(4, "System".to_string())])));
    }

    /// Windows gives a complete list, with the names as may_be_running needs them.
    #[test]
    fn real_process_list_is_reliable() {
        let mut list = process_list().unwrap();
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_str().unwrap().to_string();
        assert!(list.contains(&(std::process::id(), own)));
        list.retain(|(_, name)| !name.to_ascii_lowercase().contains(OLD_NAME));
        assert!(!may_be_running(Some(&list)));
    }

    /// Windows' own command prompt under the old app's file name, waiting for input.
    #[test]
    fn running_old_exe_is_found() {
        let pc = Pc::empty();
        let exe = pc.base.join(format!("{OLD_NAME}.exe"));
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        std::fs::copy(system.join("System32\\cmd.exe"), &exe).unwrap();
        let mut child = Command::new(&exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let found = old_app_running();
        // Closes its input, so it ends by itself.
        child.wait().unwrap();
        assert!(found);
        // Afterwards only the real old app could still be found.
        let exe = format!("{OLD_NAME}.exe");
        let real = process_list()
            .unwrap()
            .iter()
            .any(|(_, name)| name.eq_ignore_ascii_case(&exe));
        assert_eq!(old_app_running(), real);
    }

    /// As a virus scanner does: a file in the way is released after a moment.
    #[test]
    fn short_lock_on_the_temp_dir_is_waited_out() {
        let pc = Pc::new();
        std::fs::create_dir_all(pc.temp()).unwrap();
        let path = pc.temp().join("half.tmp");
        std::fs::write(&path, b"half").unwrap();
        let locked = lock(&path);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(locked);
        });
        let result = pc.run();
        release.join().unwrap();
        assert_eq!(result.unwrap().notes, 2);
        assert!(!pc.new_file("half.tmp").exists());
    }

    #[test]
    fn only_a_missing_folder_counts_as_removed() {
        let pc = Pc::empty();
        assert!(remove_if_there(&pc.base.join("nothing")).is_ok());
        let file = pc.base.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(remove_if_there(&file).is_err());
    }

    #[test]
    fn thumbs_that_cannot_be_looked_at_are_an_error() {
        let pc = Pc::empty();
        let copy = |from: &str| copy_thumbs(&pc.base.join(from), &pc.base.join("to"));
        assert_eq!(copy("missing"), Ok(true));
        let result = copy("bad\0path");
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
    }

    /// SQLite cannot open the copy, but the content is fine: an error, not damage.
    #[test]
    fn unopenable_copy_is_an_error_and_not_damage() {
        let pc = Pc::new();
        std::fs::create_dir_all(pc.temp().join(RAW_DIR).join("notes.sqlite-shm")).unwrap();
        let result = copy_database(&pc.old(""), "notes.sqlite", NOTES, &pc.temp(), back_up);
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
    }

    /// Copies the notes with a write_copy that makes a bad copy, and expects an error.
    fn copy_with(write_copy: impl FnOnce(&Path, &Path) -> rusqlite::Result<()>) {
        let pc = Pc::new();
        std::fs::create_dir_all(pc.temp().join(RAW_DIR)).unwrap();
        let result = copy_database(&pc.old(""), "notes.sqlite", NOTES, &pc.temp(), write_copy);
        assert!(matches!(result, Err(MigrateError::Copy(_))), "{result:?}");
    }

    #[test]
    fn bad_copy_cancels_the_migration() {
        copy_with(|from, to| {
            back_up(from, to)?;
            database(to, "DELETE FROM notes WHERE appid = 620");
            Ok(())
        });
        copy_with(|from, to| {
            back_up(from, to)?;
            corrupt(to);
            Ok(())
        });
    }

    #[test]
    fn change_during_the_copy_cancels_it() {
        with_lang(Lang::ZhTw, || {
            for changed in ["notes.sqlite", "notes.sqlite-wal"] {
                let pc = Pc::new();
                let result = copy_parts(&pc.old("notes.sqlite"), &pc.base.join("copy"), || {
                    std::fs::write(pc.old(changed), b"new content").unwrap();
                });
                let Err(MigrateError::Copy(reason)) = result else {
                    panic!("{changed}: {result:?}");
                };
                assert!(reason.starts_with(&format!("{changed}：")), "{reason}");
            }
        });
    }

    /// The index has the right number of entries with other values. The old app opens such a file,
    /// so it is not damaged.
    #[test]
    fn wrong_index_is_not_damage() {
        let pc = Pc::new();
        let path = pc.old("notes.sqlite");
        database(
            &path,
            "CREATE INDEX by_rating ON notes (rating);
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET sql = 'CREATE INDEX by_rating ON notes (updated_at)'
                WHERE name = 'by_rating';",
        );
        let result: String = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_ne!(result, "ok");
        let report = pc.run().unwrap();
        assert_eq!((report.notes, report.damaged.len()), (2, 0));
        assert_eq!(pc.new_notes().len(), 2);
    }

    #[test]
    fn bad_copy_is_found() {
        with_lang(Lang::ZhTw, || {
            let pc = Pc::new();
            let copy = pc.old("notes.sqlite");
            assert_eq!(verify(&copy, NOTES, &[2]), Ok(()));
            let err = verify(&copy, NOTES, &[3]).unwrap_err();
            assert!(err.contains("筆數不同"), "{err}");
            corrupt(&copy);
            let err = verify(&copy, NOTES, &[2]).unwrap_err();
            assert!(!err.contains("筆數不同"), "{err}");
            let err = verify(&pc.old("missing.sqlite"), NOTES, &[0]).unwrap_err();
            assert!(!err.contains("bah-migrate"), "{err}");
        });
    }

    #[test]
    fn sqlite_error_does_not_show_the_path() {
        with_lang(Lang::ZhTw, || {
            let pc = Pc::new();
            std::fs::create_dir_all(pc.temp().join(RAW_DIR)).unwrap();
            std::fs::create_dir(pc.temp().join("notes.sqlite")).unwrap();
            let result = copy_database(&pc.old(""), "notes.sqlite", NOTES, &pc.temp(), back_up);
            let Err(MigrateError::Copy(reason)) = result else {
                panic!("{result:?}");
            };
            assert!(reason.starts_with("notes.sqlite："), "{reason}");
            assert!(reason.contains("open"), "still says why: {reason}");
            assert!(!reason.contains("bah-migrate"), "{reason}");
        });
    }

    #[test]
    fn unreadable_page_in_the_check_is_not_damage() {
        let damage = |problems: &[&str]| {
            let problems: Vec<String> = problems.iter().map(|p| p.to_string()).collect();
            is_damage(&quick_check_error(&problems))
        };
        let page = |code: i32| format!("Tree 2 page 3: unable to get the page. error code={code}");
        let (corrupt, io) = (
            page(rusqlite::ffi::SQLITE_CORRUPT),
            page(rusqlite::ffi::SQLITE_IOERR_READ),
        );
        assert!(damage(&[]));
        assert!(damage(&["row 1 missing from index x"]));
        assert!(damage(&[&corrupt]));
        assert!(!damage(&[&io]));
        assert!(!damage(&[
            "wrong # of entries",
            &format!("{corrupt}\n{io}\nmore")
        ]));
    }

    #[test]
    fn content_comparison_finds_any_change() {
        let pc = Pc::empty();
        let (a, b) = (pc.old("a"), pc.old("b"));
        let same = || same_content(&a, &b).unwrap();
        assert!(same(), "neither exists");
        // Longer than the read buffer.
        let long = vec![7; 20_000];
        std::fs::write(&a, &long).unwrap();
        assert!(!same(), "only one exists");
        std::fs::write(&b, &long).unwrap();
        assert!(same());
        for other in [&long[..19_999], &long[..8192], b""] {
            std::fs::write(&b, other).unwrap();
            assert!(!same(), "{}", other.len());
            assert!(!same_content(&b, &a).unwrap(), "{}", other.len());
        }
        let mut changed = long.clone();
        changed[19_999] = 8;
        std::fs::write(&b, changed).unwrap();
        assert!(!same());
    }

    #[test]
    fn retry_stops_at_the_first_success_or_the_last_attempt() {
        for (fails, want_calls) in [(0, 1), (3, 4), (ATTEMPTS - 1, ATTEMPTS), (99, ATTEMPTS)] {
            let (mut calls, mut waits) = (0, 0);
            let result = retry(
                || {
                    calls += 1;
                    match calls > fails {
                        true => Ok(()),
                        false => Err(std::io::Error::other("busy")),
                    }
                },
                || waits += 1,
            );
            assert_eq!((calls, waits), (want_calls, want_calls - 1));
            assert_eq!(result.is_ok(), fails < ATTEMPTS);
        }
    }

    #[test]
    fn only_unreadable_content_is_damage() {
        let failure = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        use rusqlite::ffi::*;
        for code in [SQLITE_NOTADB, SQLITE_CORRUPT, SQLITE_ERROR] {
            assert!(is_damage(&failure(code)), "{code}");
        }
        for code in [
            SQLITE_BUSY,
            SQLITE_LOCKED,
            SQLITE_FULL,
            SQLITE_IOERR,
            SQLITE_CANTOPEN,
            SQLITE_PERM,
            SQLITE_READONLY,
            SQLITE_NOMEM,
            SQLITE_PROTOCOL,
        ] {
            assert!(!is_damage(&failure(code)), "{code}");
        }
    }

    #[test]
    fn old_key_store_uses_the_old_service() {
        assert_eq!(
            old_key_store().target(),
            ("steam-collection-sorter", "steam-web-api-key")
        );
    }

    #[test]
    fn report_in_both_languages() {
        let report = Report {
            damaged: vec![
                Item::Notes,
                Item::History,
                Item::Settings,
                Item::Cache,
                Item::Thumbs,
            ],
            key_failed: true,
            ..Report::default()
        };
        for (lang, want) in [
            (
                Lang::En,
                [
                    "The old notes are damaged and were not moved. They start out empty; \
                     the original file is kept as .bak in the new folder",
                    "The old playtime and price records are damaged and were not moved. They start \
                     out empty; the original file is kept as .bak in the new folder",
                    "The old settings are damaged and were not moved. The defaults are used; \
                     the original file is kept as .bak in the new folder",
                    "The old cache is damaged and was not moved. It will be downloaded again",
                    "The old images are damaged and were not moved. They will be downloaded again",
                    "The API key could not be moved. Enter it again",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "舊的註記已經損壞，沒有搬移：從空白開始，原檔在新的資料夾另存為 .bak",
                    "舊的遊玩與價格紀錄已經損壞，沒有搬移：從空白開始，原檔在新的資料夾另存為 .bak",
                    "舊的設定已經損壞，沒有搬移：從空白開始，原檔在新的資料夾另存為 .bak",
                    "舊的快取已經損壞，沒有搬移：會重新下載",
                    "舊的縮圖已經損壞，沒有搬移：會重新下載",
                    "API key 沒有搬移成功，請重新輸入",
                ],
            ),
        ] {
            assert_eq!(with_lang(lang, || report.problems()), want);
        }
    }

    #[test]
    fn failures_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "The old app is still running (or it is not certain that it is closed). \
                     Close the old app, then click “Retry”.",
                    "The copy failed; the old data is unchanged: migrate.lock: Another window is \
                     working on the old data. Wait until it is done",
                    "The copy failed; the old data is unchanged: The new folder already exists and \
                     was left as it is. Open the app again",
                    "The new folder already exists and was left as it is. Open the app again",
                    "The copy failed; the old data is unchanged: notes.sqlite: the file changed \
                     while it was copied",
                    "the copy has a different number of records",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "舊版程式還在執行（或無法確認它已經關閉）。請先關閉舊版程式，再按「重試」。",
                    "複製失敗，舊資料沒有變動：migrate.lock：另一個視窗正在處理舊資料，請等它完成",
                    "複製失敗，舊資料沒有變動：新的資料夾已經存在，沒有動它。請重新開啟程式",
                    "新的資料夾已經存在，沒有動它。請重新開啟程式",
                    "複製失敗，舊資料沒有變動：notes.sqlite：檔案在複製途中有變動",
                    "複製後的筆數不同",
                ],
            ),
        ] {
            let shown = with_lang(lang, || {
                let pc = Pc::new();
                let env = pc.env();
                let run = |running| {
                    let legacy = Legacy { data: pc.old("") };
                    let result = migrate(&legacy, &env, &pc.old_keys, || running);
                    result.unwrap_err().to_string()
                };
                let running = run(true);
                let held = lock_root(&env.root).unwrap();
                let other_window = run(false);
                drop(held);
                std::fs::create_dir(env.data_dir()).unwrap();
                let there = run(false);
                let there_too = skip(&env).unwrap_err().to_string();
                let notes = pc.old("notes.sqlite");
                let differs = verify(&notes, NOTES, &[3]).unwrap_err();
                let changed = copy_parts(&notes, &pc.base.join("copy"), || {
                    std::fs::write(&notes, b"new content").unwrap();
                });
                let changed = changed.unwrap_err().to_string();
                [running, other_window, there, there_too, changed, differs]
            });
            assert_eq!(shown, want);
        }
    }
}
