//! 使用者資料的 SQLite 檔（notes.sqlite、history.sqlite）：抓不回來，不是快取。
//! 開檔時檢查內容；壞檔先改名備份再建新檔（同 settings.json 的做法）。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode};

/// 壞檔的備份路徑：`<檔名>.<時間>.bak`。
pub(crate) fn corrupt_backup_path(path: &Path, now: i64) -> PathBuf {
    with_suffix(path, &format!(".{now}.bak"))
}

/// 和主檔同名、加上後綴的附屬檔（`-wal`、`-shm`）。
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

/// 檔案本身壞掉（不是 SQLite 檔或內容損毀），不是被鎖住之類的暫時問題。
pub(crate) fn is_corrupt(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if matches!(f.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
}

/// 開啟（必要時建立）檔案並執行 schema；內容損毀時回傳 `DatabaseCorrupt` 錯誤。
pub fn open(path: &Path, schema: &str) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        // 建不起來時讓下面的 open 回報錯誤。
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        ));
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // WAL 下每次提交不必等磁碟同步，打字時逐字存檔也不卡；斷電最多掉最後幾筆。
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(schema)?;
    Ok(conn)
}

/// 把壞檔改名成 bak。舊的 WAL 一起移走，新檔才不會讀到它；-shm 只是索引，刪掉即可。
/// WAL 平常在開檔失敗、關閉連線時就被 SQLite 併進主檔刪掉了，只有刪不掉時還在。
fn set_aside(path: &Path, bak: &Path) -> std::io::Result<()> {
    std::fs::rename(path, bak)?;
    let wal = with_suffix(path, "-wal");
    if wal.exists() {
        let _ = std::fs::rename(&wal, with_suffix(bak, "-wal"));
    }
    let _ = std::fs::remove_file(with_suffix(path, "-shm"));
    Ok(())
}

/// 開啟檔案；壞檔先改名成 `<檔名>.<now>.bak` 再建新檔。name 是訊息裡的稱呼，例如「註記」。
/// 回傳 None 表示本次不能用（開不起來，或壞檔改名失敗而不敢動它）；訊息給錯誤列顯示。
pub fn open_or_recover(
    path: &Path,
    now: i64,
    schema: &str,
    name: &str,
) -> (Option<Connection>, Vec<String>) {
    let err = match open(path, schema) {
        Ok(c) => return (Some(c), Vec::new()),
        Err(e) => e,
    };
    if !is_corrupt(&err) {
        return (
            None,
            vec![format!("{name}檔開啟失敗，本次無法讀取或儲存{name}：{err}")],
        );
    }
    let bak = corrupt_backup_path(path, now);
    if let Err(e) = set_aside(path, &bak) {
        return (
            None,
            vec![format!(
                "{name}檔損毀（{err}），備份失敗（{e}），沒有動它；本次無法讀取或儲存{name}"
            )],
        );
    }
    match open(path, schema) {
        Ok(c) => (
            Some(c),
            vec![format!(
                "{name}檔損毀（{err}），原檔已備份為 {}，改用新的空白{name}",
                bak.display()
            )],
        ),
        Err(e) => (
            None,
            vec![format!(
                "{name}檔損毀，原檔已備份為 {}；新檔也建不起來（{e}），本次無法儲存{name}",
                bak.display()
            )],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
