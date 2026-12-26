//! SQLite files of user data (notes.sqlite, history.sqlite): they cannot be fetched again; they are
//! not a cache. Their content is checked when opened; a damaged file is renamed as a backup before
//! a new one is made (as with settings.json).

use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::system::{self, remove_if_empty_and_unused};
use crate::t;

/// Which of the files it is. The messages are written out for each: the name would not fit into
/// one sentence in every language.
#[derive(Clone, Copy, Debug)]
pub enum UserData {
    Notes,
    History,
}

impl UserData {
    pub(crate) fn not_opened(self, error: &rusqlite::Error) -> String {
        match self {
            Self::Notes => t!("userdb.notes.not_opened", error = error),
            Self::History => t!("userdb.history.not_opened", error = error),
        }
    }

    /// Damaged, and left as it is because it could not be set aside.
    fn not_set_aside(self, error: &rusqlite::Error, backup_error: &std::io::Error) -> String {
        match self {
            Self::Notes => t!(
                "userdb.notes.not_set_aside",
                error = error,
                backup_error = backup_error
            ),
            Self::History => t!(
                "userdb.history.not_set_aside",
                error = error,
                backup_error = backup_error
            ),
        }
    }

    fn replaced(self, error: &rusqlite::Error, backup: &Path) -> String {
        let path = backup.display();
        match self {
            Self::Notes => t!("userdb.notes.replaced", error = error, path = path),
            Self::History => t!("userdb.history.replaced", error = error, path = path),
        }
    }

    /// Set aside, but the new file could not be created.
    fn not_replaced(self, error: &rusqlite::Error, backup: &Path) -> String {
        let path = backup.display();
        match self {
            Self::Notes => t!("userdb.notes.not_replaced", error = error, path = path),
            Self::History => t!("userdb.history.not_replaced", error = error, path = path),
        }
    }
}

/// Backup path of a damaged file: `<file name>.<time>.bak`.
pub(crate) fn corrupt_backup_path(path: &Path, now: i64) -> PathBuf {
    with_suffix(path, &format!(".{now}.bak"))
}

/// A file next to the main file with the same name and a suffix (`-wal`, `-shm`).
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

/// The file itself is damaged (not an SQLite file, or its content is corrupt), not a passing
/// problem such as a lock.
pub(crate) fn is_corrupt(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if matches!(f.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
}

/// Opens (and if needed creates) the file and runs the schema; returns a `DatabaseCorrupt` error
/// when the content is corrupt.
pub fn open(path: &Path, schema: &str) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        // If it cannot be created, the open below reports the error.
        let _ = system::create_private_dir(parent);
    }
    let conn = Connection::open(path)?;
    quick_check(&conn)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // Under WAL a commit does not wait for the disk to sync, so saving on every keystroke does not
    // stall; a power cut loses at most the last few records.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(schema)?;
    Ok(conn)
}

/// A `DatabaseCorrupt` error when the content is corrupt.
pub(crate) fn quick_check(conn: &Connection) -> rusqlite::Result<()> {
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        ));
    }
    Ok(())
}

/// The `-wal` and `-shm` files a read-only connection made next to a database that had none.
/// SQLite needs both to read a WAL database, also without writing, and leaves them behind when the
/// connection closes; a reader must not leave files in the data folder. Removed on drop, which has
/// to come after the connection is closed.
///
/// Two cases still leave them, both harmless, as SQLite and the app use such files and the app
/// removes them when it closes: a reader that is killed before it drops them, and two readers at
/// once, where each finds the files of the other open (or made by the other) and leaves them.
///
/// Where an open file can be deleted (Linux, macOS), they always stay: nothing tells whether a writer has
/// them open, and it would go on writing to files that no one else can find, so what it commits
/// would be lost.
pub(crate) struct Leftovers {
    wal: Option<PathBuf>,
    shm: Option<PathBuf>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        if !system::OPEN_FILES_STAY {
            return;
        }
        // Only an empty -wal holds nothing. While another connection has the files open, Windows
        // refuses to delete them: they are that connection's now, and stay.
        if let Some(wal) = &self.wal
            && wal.exists()
            && !remove_if_empty_and_unused(wal)
        {
            return;
        }
        if let Some(shm) = &self.shm {
            let _ = std::fs::remove_file(shm);
        }
    }
}

/// Opens an existing database for reading only: nothing is created, converted or written, and it
/// can be read while another connection writes. A missing file is an error. Drop the connection
/// before the leftovers.
pub(crate) fn open_read_only(path: &Path) -> rusqlite::Result<(Connection, Leftovers)> {
    let missing = |suffix| Some(with_suffix(path, suffix)).filter(|p| !p.exists());
    let leftovers = Leftovers {
        wal: missing("-wal"),
        shm: missing("-shm"),
    };
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok((conn, leftovers))
}

/// Renames a damaged file to bak. The old WAL is moved with it, so the new file does not read it;
/// -shm is only an index and can be deleted.
/// SQLite usually merges the WAL into the main file and deletes it when opening fails or the
/// connection closes; it is only left when it could not be deleted.
/// An error while another copy of the app has the file open, which would go on writing to it.
pub(crate) fn set_aside(path: &Path, bak: &Path) -> std::io::Result<()> {
    system::lock_data(path.parent().unwrap_or(Path::new("")))?;
    std::fs::rename(path, bak)?;
    let wal = with_suffix(path, "-wal");
    if wal.exists() {
        let _ = std::fs::rename(&wal, with_suffix(bak, "-wal"));
    }
    let _ = std::fs::remove_file(with_suffix(path, "-shm"));
    Ok(())
}

/// Opens the file; a damaged one is renamed to `<name>.<now>.bak` and replaced with a new one.
/// None: it cannot be used this time (not opened, or damaged and not renamed, so it is left
/// alone). The messages are for the error list.
pub fn open_or_recover(
    path: &Path,
    now: i64,
    schema: &str,
    data: UserData,
) -> (Option<Connection>, Vec<String>) {
    let err = match open(path, schema) {
        Ok(c) => return (Some(c), Vec::new()),
        Err(e) => e,
    };
    if !is_corrupt(&err) {
        return (None, vec![data.not_opened(&err)]);
    }
    let bak = corrupt_backup_path(path, now);
    if let Err(e) = set_aside(path, &bak) {
        return (None, vec![data.not_set_aside(&err, &e)]);
    }
    match open(path, schema) {
        Ok(c) => (Some(c), vec![data.replaced(&err, &bak)]),
        Err(e) => (None, vec![data.not_replaced(&e, &bak)]),
    }
}

/// For tests: whether this is a file that a reader may leave next to a database, an empty -wal or a
/// -shm. On Windows there is none.
#[cfg(test)]
pub(crate) fn is_leftover(path: &Path) -> bool {
    let name = path.to_string_lossy();
    let empty = || std::fs::metadata(path).is_ok_and(|m| m.len() == 0);
    !system::OPEN_FILES_STAY && (name.ends_with("-shm") || (name.ends_with("-wal") && empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn wal_is_set_aside_with_the_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("scs-userdb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.sqlite", "a.sqlite-wal", "a.sqlite-shm"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
        set_aside(&dir.join("a.sqlite"), &dir.join("a.bak")).unwrap();
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| (p.file_name().unwrap().to_owned(), std::fs::read(p).unwrap()))
            .collect();
        // The lock of the folder, where one is needed.
        #[cfg(not(windows))]
        files.retain(|(name, _)| name != "lock");
        files.sort();
        assert_eq!(
            files,
            [
                ("a.bak".into(), b"a.sqlite".to_vec()),
                ("a.bak-wal".into(), b"a.sqlite-wal".to_vec()),
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder of its own for each test, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("bnh-userdb-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A closed WAL database with an empty table t: no -wal and no -shm next to it.
    fn closed_wal_db(dir: &TempDir) -> PathBuf {
        let path = dir.0.join("a.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
        drop(conn);
        assert!(!with_suffix(&path, "-wal").exists() && !with_suffix(&path, "-shm").exists());
        path
    }

    fn count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
            .unwrap()
    }

    /// A writer that commits and closes while the reader is open cannot merge its -wal (the
    /// reader still holds the database), so the -wal holds the only copy of the row: the reader
    /// must leave it, and the -shm, when it goes.
    #[test]
    fn reader_keeps_a_wal_a_writer_committed_to() {
        let dir = TempDir::new("committed");
        let path = closed_wal_db(&dir);
        let (reader, leftovers) = open_read_only(&path).unwrap();
        assert_eq!(count(&reader), 0);
        let writer = Connection::open(&path).unwrap();
        writer.execute("INSERT INTO t VALUES (1)", []).unwrap();
        drop(writer);
        let wal = with_suffix(&path, "-wal");
        assert!(std::fs::metadata(&wal).unwrap().len() > 0, "not merged");
        drop(reader);
        drop(leftovers);
        assert!(wal.exists() && with_suffix(&path, "-shm").exists());
        assert_eq!(count(&Connection::open(&path).unwrap()), 1);
    }

    /// A writer that is still open when the reader goes has the -wal and -shm open: they stay, also
    /// while the -wal is empty (Windows refuses to delete them, elsewhere no one tries).
    #[test]
    fn reader_leaves_the_files_of_an_open_writer() {
        let dir = TempDir::new("open-writer");
        let path = closed_wal_db(&dir);
        let (reader, leftovers) = open_read_only(&path).unwrap();
        assert_eq!(count(&reader), 0);
        let writer = Connection::open(&path).unwrap();
        assert_eq!(count(&writer), 0);
        drop(reader);
        drop(leftovers);
        assert!(with_suffix(&path, "-wal").exists() && with_suffix(&path, "-shm").exists());
        writer.execute("INSERT INTO t VALUES (1)", []).unwrap();
        drop(writer);
        assert_eq!(count(&Connection::open(&path).unwrap()), 1);
    }

    /// Where the test below runs itself again: the database to write to.
    const DATABASE: &str = "BNH_TEST_DATABASE";

    /// The other process of the test below: writes a row for each line it is sent, says so, and
    /// never closes the database.
    #[test]
    #[ignore = "only a part of a_writer_in_another_process_loses_nothing"]
    fn the_other_process() {
        let Some(path) = std::env::var_os(DATABASE) else {
            return;
        };
        let writer = Connection::open(path).unwrap();
        eprintln!("rows {}", count(&writer));
        for _ in std::io::stdin().lines() {
            writer.execute("INSERT INTO t VALUES (1)", []).unwrap();
            eprintln!("rows {}", count(&writer));
        }
    }

    /// Readers come and go while another process has the database open, as bnh does beside the app:
    /// what it commits after that is found by everyone, also when it ends without closing.
    #[test]
    fn a_writer_in_another_process_loses_nothing() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        let dir = TempDir::new("process");
        let path = closed_wal_db(&dir);
        let (reader, leftovers) = open_read_only(&path).unwrap();
        assert_eq!(count(&reader), 0);
        let mut writer = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "userdb::tests::the_other_process"])
            .args(["--ignored", "--nocapture"])
            .env(DATABASE, &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut orders = writer.stdin.take().unwrap();
        let mut answers = BufReader::new(writer.stderr.take().unwrap()).lines();
        assert_eq!(answers.next().unwrap().unwrap(), "rows 0");
        // The files were made by the reader, the -wal is still empty, and both are in use.
        drop(reader);
        drop(leftovers);
        for rows in 1..=3 {
            writeln!(orders, "write").unwrap();
            assert_eq!(answers.next().unwrap().unwrap(), format!("rows {rows}"));
            let (reader, leftovers) = open_read_only(&path).unwrap();
            assert_eq!(count(&reader), rows);
            drop(reader);
            drop(leftovers);
        }
        writer.kill().unwrap();
        writer.wait().unwrap();
        assert_eq!(count(&Connection::open(&path).unwrap()), 3);
    }

    /// Where open files can be deleted, neither file ever is, whatever is in the -wal and whether it
    /// is there at all; the app uses them and removes them when it closes.
    #[cfg(not(windows))]
    #[test]
    fn leftovers_stay_until_the_app_closes() {
        let dir = TempDir::new("leftovers-stay");
        let path = closed_wal_db(&dir);
        let wal = with_suffix(&path, "-wal");
        let shm = with_suffix(&path, "-shm");
        for wal_bytes in [Some(&b"frames"[..]), Some(b""), None] {
            let _ = std::fs::remove_file(&wal);
            if let Some(bytes) = wal_bytes {
                std::fs::write(&wal, bytes).unwrap();
            }
            std::fs::write(&shm, b"index").unwrap();
            drop(Leftovers {
                wal: Some(wal.clone()),
                shm: Some(shm.clone()),
            });
            assert_eq!(std::fs::read(&wal).ok().as_deref(), wal_bytes, "as it was");
            assert_eq!(std::fs::read(&shm).unwrap(), b"index", "{wal_bytes:?}");
        }
        std::fs::remove_file(&shm).unwrap();
        let (reader, leftovers) = open_read_only(&path).unwrap();
        assert_eq!(count(&reader), 0);
        drop(reader);
        drop(leftovers);
        assert!(is_leftover(&wal) && is_leftover(&shm));
        assert!(wal.exists() && shm.exists());
        let app = Connection::open(&path).unwrap();
        app.execute("INSERT INTO t VALUES (1)", []).unwrap();
        drop(app);
        assert!(!wal.exists() && !shm.exists());
        assert_eq!(count(&Connection::open(&path).unwrap()), 1);
    }

    /// Another copy of the app has the database open: a damaged one is left where it is, until that
    /// copy has ended.
    #[test]
    fn a_damaged_file_in_use_is_not_set_aside() {
        let dir = TempDir::new("in-use");
        let path = dir.0.join("a.sqlite");
        let garbage = b"this is not an SQLite file, only text that is long enough to be read";
        std::fs::write(&path, garbage).unwrap();
        let schema = "CREATE TABLE IF NOT EXISTS t (x INTEGER)";
        let bak = corrupt_backup_path(&path, 5);
        let other = system::use_for_test(&path);
        let (conn, problems) = open_or_recover(&path, 5, schema, UserData::Notes);
        assert!(conn.is_none() && problems.len() == 1, "{problems:?}");
        assert!(
            problems[0].contains("could not be backed up"),
            "{problems:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), garbage);
        assert!(!bak.exists());
        drop(other);
        let (conn, problems) = system::retry_for_test(|| {
            let (conn, problems) = open_or_recover(&path, 5, schema, UserData::Notes);
            conn.map(|conn| (conn, problems.clone())).ok_or(problems)
        })
        .unwrap();
        assert!(problems[0].contains("It was backed up as"), "{problems:?}");
        assert_eq!(count(&conn), 0);
        assert_eq!(std::fs::read(&bak).unwrap(), garbage);
    }

    /// The -wal is deleted only when it is empty and no one has it open, whatever the other
    /// handle shares (a delete by name alone would succeed against a handle that shares
    /// deleting); the -shm only after it.
    #[cfg(windows)]
    #[test]
    fn leftovers_delete_only_an_empty_unused_wal() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new("leftovers");
        let wal = dir.0.join("a.sqlite-wal");
        let shm = dir.0.join("a.sqlite-shm");
        let drop_leftovers = |wal_bytes: &[u8], hold: bool| {
            std::fs::write(&wal, wal_bytes).unwrap();
            std::fs::write(&shm, b"index").unwrap();
            // Shares reading, writing and deleting.
            let other = hold.then(|| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0x7)
                    .open(&wal)
                    .unwrap()
            });
            drop(Leftovers {
                wal: Some(wal.clone()),
                shm: Some(shm.clone()),
            });
            drop(other);
            (wal.exists(), shm.exists())
        };
        assert_eq!(drop_leftovers(b"frames", false), (true, true));
        assert_eq!(drop_leftovers(b"", true), (true, true));
        assert_eq!(drop_leftovers(b"", false), (false, false));
    }

    #[test]
    fn messages_in_both_languages() {
        let error = rusqlite::Error::InvalidQuery;
        let messages = |data: UserData| {
            [
                data.not_opened(&error),
                data.not_set_aside(&error, &std::io::Error::other("locked")),
                data.replaced(&error, Path::new("a.bak")),
                data.not_replaced(&error, Path::new("a.bak")),
            ]
        };
        assert_eq!(
            messages(UserData::Notes),
            [
                "Could not open the notes file, so notes cannot be read or saved this time: \
                 Query is not read-only",
                "The notes file is damaged (Query is not read-only) and could not be backed up \
                 (locked), so it was left as it is. Notes cannot be read or saved this time",
                "The notes file is damaged (Query is not read-only). It was backed up as a.bak, \
                 and the notes start out empty",
                "The notes file is damaged and was backed up as a.bak. A new file could not be \
                 created either (Query is not read-only), so notes cannot be saved this time",
            ]
        );
        assert_eq!(
            messages(UserData::History),
            [
                "Could not open the file with the playtime and price records, so they cannot be \
                 read or saved this time: Query is not read-only",
                "The file with the playtime and price records is damaged (Query is not read-only) \
                 and could not be backed up (locked), so it was left as it is. The records cannot \
                 be read or saved this time",
                "The file with the playtime and price records is damaged (Query is not read-only). \
                 It was backed up as a.bak, and the records start out empty",
                "The file with the playtime and price records is damaged and was backed up as \
                 a.bak. A new file could not be created either (Query is not read-only), so the \
                 records cannot be saved this time",
            ]
        );
        with_lang(Lang::ZhTw, || {
            for (data, name) in [
                (UserData::Notes, "註記"),       // cjk-ok: zh-TW wording
                (UserData::History, "歷史紀錄"), // cjk-ok: zh-TW wording
            ] {
                let e = "Query is not read-only";
                assert_eq!(
                    messages(data),
                    [
                        format!("{name}檔開啟失敗，本次無法讀取或儲存{name}：{e}"), // cjk-ok: zh-TW wording
                        format!(
                            "{name}檔損毀（{e}），備份失敗（locked），沒有動它；本次無法讀取或儲存{name}" // cjk-ok: zh-TW wording
                        ),
                        format!("{name}檔損毀（{e}），原檔已備份為 a.bak，改用新的空白{name}"), // cjk-ok: zh-TW wording
                        format!(
                            "{name}檔損毀，原檔已備份為 a.bak；新檔也建不起來（{e}），本次無法儲存{name}" // cjk-ok: zh-TW wording
                        ),
                    ]
                );
            }
        });
    }
}
