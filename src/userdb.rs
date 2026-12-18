//! SQLite files of user data (notes.sqlite, history.sqlite): they cannot be fetched again; they are
//! not a cache. Their content is checked when opened; a damaged file is renamed as a backup before
//! a new one is made (as with settings.json).

use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OpenFlags};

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
        let _ = std::fs::create_dir_all(parent);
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
pub(crate) struct Leftovers {
    wal: Option<PathBuf>,
    shm: Option<PathBuf>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        // Only an empty -wal holds nothing. While another connection has the files open, Windows
        // refuses to delete them: they are that connection's now, and stay.
        if let Some(wal) = &self.wal
            && wal.exists()
            && (!std::fs::metadata(wal).is_ok_and(|m| m.len() == 0)
                || std::fs::remove_file(wal).is_err())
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
fn set_aside(path: &Path, bak: &Path) -> std::io::Result<()> {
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
