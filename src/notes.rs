//! 個人註記：每款遊戲的狀態、自評與備註，依帳號分開存在 notes.sqlite。
//!
//! 和 cache.sqlite 分開：快取可以刪，註記是使用者唯一的一份資料。寫入都在交易裡；
//! 壞檔先改名備份再建新檔（同 settings.json 的做法）。

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Deserializer, Serialize};

use crate::t;
use crate::userdb::{self, UserData};

/// 狀態：固定四個。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteStatus {
    Want,
    Playing,
    Finished,
    Abandoned,
}

impl NoteStatus {
    /// 依排序與選單的順序。
    pub const ALL: [NoteStatus; 4] = [
        NoteStatus::Want,
        NoteStatus::Playing,
        NoteStatus::Finished,
        NoteStatus::Abandoned,
    ];

    /// 資料庫與匯出檔裡的穩定文字值（和 serde 相同）。
    pub fn as_str(self) -> &'static str {
        match self {
            NoteStatus::Want => "want",
            NoteStatus::Playing => "playing",
            NoteStatus::Finished => "finished",
            NoteStatus::Abandoned => "abandoned",
        }
    }

    /// 文字值換回狀態；不認得的值為 None。
    pub fn parse(s: &str) -> Option<NoteStatus> {
        NoteStatus::ALL.into_iter().find(|v| v.as_str() == s)
    }

    pub fn label(self) -> String {
        match self {
            NoteStatus::Want => t!("note.status.want"),
            NoteStatus::Playing => t!("note.status.playing"),
            NoteStatus::Finished => t!("note.status.finished"),
            NoteStatus::Abandoned => t!("note.status.abandoned"),
        }
    }

    /// 排序用的順序（想玩、玩到一半、玩完、放棄）。
    pub fn rank(self) -> u8 {
        match self {
            NoteStatus::Want => 0,
            NoteStatus::Playing => 1,
            NoteStatus::Finished => 2,
            NoteStatus::Abandoned => 3,
        }
    }

    /// 分數因子「註記狀態」的值：想玩、玩到一半加分，玩完居中，放棄扣分。
    pub fn score_value(self) -> f64 {
        match self {
            NoteStatus::Want | NoteStatus::Playing => 1.0,
            NoteStatus::Finished => 0.5,
            NoteStatus::Abandoned => 0.0,
        }
    }
}

/// 一款遊戲的註記；三項都沒設定時等於沒有註記。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub status: Option<NoteStatus>,
    /// 自評 1–5。
    pub rating: Option<u8>,
    /// 備註；空字串表示沒有。
    pub text: String,
}

impl Note {
    /// 沒有狀態、自評，備註也只有空白。
    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.rating.is_none() && self.text.trim().is_empty()
    }
}

/// 要改的欄位；None 是不動，Some(None) 是清除。
/// JSON 裡沒有的欄位是不動，`null` 是清除。
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct NoteChange {
    #[serde(default, deserialize_with = "present")]
    pub status: Option<Option<NoteStatus>>,
    #[serde(default, deserialize_with = "present")]
    pub rating: Option<Option<u8>>,
    #[serde(default, deserialize_with = "present")]
    pub text: Option<Option<String>>,
}

/// 欄位有出現（含 `null`）就是 Some；serde 預設會把 `null` 和沒有這個欄位都當成 None。
fn present<'de, T, D>(d: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(d).map(Some)
}

/// 自評上限。
pub const RATING_MAX: u8 = 5;

/// 自評顯示成星星：`★★★★☆`。
pub fn stars(rating: u8) -> String {
    let n = usize::from(rating.min(RATING_MAX));
    "★".repeat(n) + &"☆".repeat(usize::from(RATING_MAX) - n)
}

fn valid_rating(r: Option<i64>) -> Option<u8> {
    r.and_then(|v| u8::try_from(v).ok())
        .filter(|v| (1..=RATING_MAX).contains(v))
}

/// 一個帳號的註記（appid → 註記）。
pub type NoteMap = HashMap<u32, Note>;

/// 匯出檔格式的版本。
const EXPORT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct ExportFile {
    version: u32,
    notes: Vec<ExportEntry>,
}

#[derive(Serialize, Deserialize)]
struct ExportEntry {
    appid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<NoteStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rating: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<i64>,
}

/// 備份檔裡的一筆註記；含帳號，和上面只有一個帳號的匯出檔不同。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteRow {
    pub account: u32,
    pub appid: u32,
    // 指定 deserialize_with 之後，缺少這個欄位才算格式不對。
    #[serde(deserialize_with = "Option::deserialize")]
    pub status: Option<NoteStatus>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub rating: Option<u8>,
    pub note: String,
    pub updated_at: i64,
}

impl NoteRow {
    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.rating.is_none() && self.note.trim().is_empty()
    }
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS notes (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    status TEXT NULL,
    rating INTEGER NULL,
    note TEXT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (accountid, appid)
);";

/// 註記資料庫。
pub struct NotesStore {
    conn: Connection,
}

impl NotesStore {
    /// 開啟（必要時建立）檔案；內容損毀時回傳 `DatabaseCorrupt` 錯誤。
    pub fn open(path: &Path) -> rusqlite::Result<NotesStore> {
        userdb::open(path, SCHEMA).map(|conn| NotesStore { conn })
    }

    pub fn open_in_memory() -> rusqlite::Result<NotesStore> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(NotesStore { conn })
    }

    /// 檔案被鎖住時立刻失敗，測試才不用等 rusqlite 預設的 5 秒。
    #[cfg(test)]
    pub(crate) fn do_not_wait_for_locks(&self) {
        self.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    }

    /// 開啟註記檔；壞檔先備份再建新檔（見 userdb）。None 表示本次不能用註記。
    pub fn open_or_recover(path: &Path, now: i64) -> (Option<NotesStore>, Vec<String>) {
        let (conn, errors) = userdb::open_or_recover(path, now, SCHEMA, UserData::Notes);
        (conn.map(|conn| NotesStore { conn }), errors)
    }

    /// 讀一個帳號的所有註記。不認得的狀態、超出 1–5 的自評當成沒設定。
    pub fn load(&self, accountid: u32) -> rusqlite::Result<NoteMap> {
        load(&self.conn, accountid)
    }

    /// 存一款的整筆註記（交易內）；三項都清空時刪掉那一列。程式只改欄位，用 change。
    #[cfg(test)]
    pub fn set(
        &mut self,
        accountid: u32,
        appid: u32,
        note: &Note,
        now: i64,
    ) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        put(&tx, accountid, appid, note, now)?;
        tx.commit()
    }

    /// 改一款或多款的部分欄位：整批一個交易，有任何一筆失敗就全部不變。
    /// 內容沒變的不寫。自評要先確認在 1–5 之間。回傳這個帳號改完後的所有註記。
    pub fn change(
        &mut self,
        accountid: u32,
        ids: &[u32],
        change: &NoteChange,
        now: i64,
    ) -> rusqlite::Result<NoteMap> {
        let tx = self.conn.transaction()?;
        let mut notes = load(&tx, accountid)?;
        for &appid in ids {
            let old = notes.remove(&appid).unwrap_or_default();
            let new = Note {
                status: change.status.unwrap_or(old.status),
                rating: change.rating.unwrap_or(old.rating),
                text: match &change.text {
                    Some(text) => text.clone().unwrap_or_default(),
                    None => old.text.clone(),
                },
            };
            if new != old {
                put(&tx, accountid, appid, &new, now)?;
            }
            if !new.is_empty() {
                notes.insert(appid, new);
            }
        }
        tx.commit()?;
        Ok(notes)
    }

    /// 匯出一個帳號的註記（JSON，不含 accountid），依 appid 排序。
    pub fn export_json(&self, accountid: u32) -> Result<String, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT appid, status, rating, note, updated_at FROM notes
                 WHERE accountid = ?1 ORDER BY appid",
            )
            .map_err(|e| e.to_string())?;
        let notes = stmt
            .query_map([accountid], |r| {
                let status: Option<String> = r.get(1)?;
                Ok(ExportEntry {
                    appid: r.get(0)?,
                    status: status.as_deref().and_then(NoteStatus::parse),
                    rating: valid_rating(r.get(2)?),
                    note: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    updated_at: r.get(4)?,
                })
            })
            .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
            .map_err(|e| e.to_string())?;
        serde_json::to_string_pretty(&ExportFile {
            version: EXPORT_VERSION,
            notes,
        })
        .map_err(|e| e.to_string())
    }

    /// 匯入到一個帳號：檔案裡有的那幾款覆寫，其他不動。整批一個交易；
    /// 有任何一筆不對就整批不匯入。回傳匯入的筆數。
    pub fn import_json(&mut self, accountid: u32, json: &str, now: i64) -> Result<usize, String> {
        let file: ExportFile =
            serde_json::from_str(json).map_err(|e| t!("notes.import.bad_format", error = e))?;
        if file.version != EXPORT_VERSION {
            return Err(t!("notes.import.bad_version", version = file.version));
        }
        if let Some(bad) = file
            .notes
            .iter()
            .find(|n| n.rating.is_some_and(|r| !(1..=RATING_MAX).contains(&r)))
        {
            return Err(t!(
                "notes.import.bad_rating",
                appid = bad.appid,
                max = RATING_MAX
            ));
        }
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        for n in &file.notes {
            let note = Note {
                status: n.status,
                rating: n.rating,
                text: n.note.clone(),
            };
            put(&tx, accountid, n.appid, &note, n.updated_at.unwrap_or(now))
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(file.notes.len())
    }
}

impl NotesStore {
    /// 全部帳號的註記，依帳號與 appid 排序。不認得的狀態、超出 1–5 的自評當成沒設定。
    pub fn all(&self) -> rusqlite::Result<Vec<NoteRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT accountid, appid, status, rating, note, updated_at FROM notes
             ORDER BY accountid, appid",
        )?;
        let rows = stmt.query_map([], |r| {
            let status: Option<String> = r.get(2)?;
            Ok(NoteRow {
                account: r.get(0)?,
                appid: r.get(1)?,
                status: status.as_deref().and_then(NoteStatus::parse),
                rating: valid_rating(r.get(3)?),
                note: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                updated_at: r.get(5)?,
            })
        })?;
        rows.filter(|r| !r.as_ref().is_ok_and(NoteRow::is_empty))
            .collect()
    }

    /// 合併備份裡的註記：同一款取 updated_at 較新的，相同時留現有的。
    /// 回傳還沒提交的交易，沒有提交就全部退回。
    pub fn merge(&mut self, rows: &[NoteRow]) -> rusqlite::Result<Transaction<'_>> {
        let tx = self.conn.transaction()?;
        let mut stmt = tx.prepare(
            "INSERT INTO notes (accountid, appid, status, rating, note, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(accountid, appid) DO UPDATE SET
                status = excluded.status, rating = excluded.rating,
                note = excluded.note, updated_at = excluded.updated_at
             WHERE excluded.updated_at > notes.updated_at",
        )?;
        for r in rows {
            stmt.execute((
                r.account,
                r.appid,
                r.status.map(NoteStatus::as_str),
                r.rating,
                (!r.note.trim().is_empty()).then_some(r.note.as_str()),
                r.updated_at,
            ))?;
        }
        drop(stmt);
        Ok(tx)
    }
}

fn load(conn: &Connection, accountid: u32) -> rusqlite::Result<NoteMap> {
    let mut stmt =
        conn.prepare("SELECT appid, status, rating, note FROM notes WHERE accountid = ?1")?;
    let rows = stmt.query_map([accountid], |r| {
        let status: Option<String> = r.get(1)?;
        let rating: Option<i64> = r.get(2)?;
        let text: Option<String> = r.get(3)?;
        Ok((
            r.get::<_, u32>(0)?,
            Note {
                status: status.as_deref().and_then(NoteStatus::parse),
                rating: valid_rating(rating),
                text: text.unwrap_or_default(),
            },
        ))
    })?;
    rows.collect()
}

/// 寫入或刪除一列（呼叫端負責交易）。
fn put(
    conn: &Connection,
    accountid: u32,
    appid: u32,
    note: &Note,
    now: i64,
) -> rusqlite::Result<()> {
    if note.is_empty() {
        conn.execute(
            "DELETE FROM notes WHERE accountid = ?1 AND appid = ?2",
            (accountid, appid),
        )?;
        return Ok(());
    }
    let text = note.text.trim();
    conn.execute(
        "INSERT INTO notes (accountid, appid, status, rating, note, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(accountid, appid) DO UPDATE SET
            status = excluded.status, rating = excluded.rating,
            note = excluded.note, updated_at = excluded.updated_at",
        (
            accountid,
            appid,
            note.status.map(NoteStatus::as_str),
            note.rating.filter(|r| (1..=RATING_MAX).contains(r)),
            (!text.is_empty()).then_some(note.text.as_str()),
            now,
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use std::path::PathBuf;

    /// 測試專用的暫存資料夾（每個測試各自一個，開頭先清空）。
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("scs-notes-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn note(status: Option<NoteStatus>, rating: Option<u8>, text: &str) -> Note {
        Note {
            status,
            rating,
            text: text.into(),
        }
    }

    #[test]
    fn notes_survive_reopen() {
        let dir = temp_dir("reopen");
        let path = dir.join("notes.sqlite");
        let n = note(Some(NoteStatus::Finished), Some(4), "結局很好");
        {
            let mut s = NotesStore::open(&path).unwrap();
            s.set(1, 10, &n, 100).unwrap();
        }
        let s = NotesStore::open(&path).unwrap();
        assert_eq!(s.load(1).unwrap(), NoteMap::from([(10, n)]));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unchanged_notes_keep_their_time() {
        // 還原時留 updated_at 較新的，所以沒改到的不能變新。
        let mut s = NotesStore::open_in_memory().unwrap();
        let change = NoteChange {
            status: Some(Some(NoteStatus::Want)),
            ..NoteChange::default()
        };
        s.change(1, &[1], &change, 100).unwrap();
        s.change(1, &[1, 2], &change, 200).unwrap();
        let times: Vec<(u32, i64)> = (s.all().unwrap().iter())
            .map(|n| (n.appid, n.updated_at))
            .collect();
        assert_eq!(times, [(1, 100), (2, 200)]);
    }

    #[test]
    fn accounts_are_isolated() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let a = note(Some(NoteStatus::Want), None, "");
        let b = note(Some(NoteStatus::Abandoned), Some(1), "太難");
        s.set(1, 10, &a, 1).unwrap();
        s.set(2, 10, &b, 1).unwrap();
        assert_eq!(s.load(1).unwrap(), NoteMap::from([(10, a)]));
        assert_eq!(s.load(2).unwrap(), NoteMap::from([(10, b)]));
        assert!(s.load(3).unwrap().is_empty());
    }

    #[test]
    fn clearing_everything_deletes_the_row() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 10, &note(None, Some(3), "x"), 1).unwrap();
        s.set(1, 10, &Note::default(), 2).unwrap();
        assert!(s.load(1).unwrap().is_empty());
        let rows: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "不留空紀錄");
    }

    #[test]
    fn unknown_status_and_bad_rating_read_as_unset() {
        let s = NotesStore::open_in_memory().unwrap();
        s.conn
            .execute("INSERT INTO notes VALUES (1, 10, 'someday', 9, 'n', 1)", [])
            .unwrap();
        assert_eq!(s.load(1).unwrap()[&10], note(None, None, "n"));
    }

    #[test]
    fn corrupt_file_is_backed_up_before_starting_fresh() {
        let dir = temp_dir("corrupt");
        let path = dir.join("notes.sqlite");
        let garbage = b"this is not a sqlite database, just some bytes .........".repeat(100);
        std::fs::write(&path, &garbage).unwrap();
        let (store, errors) = NotesStore::open_or_recover(&path, 1_700_000_000);
        let mut store = store.expect("壞檔改名後建新檔");
        assert_eq!(errors.len(), 1, "{errors:?}");
        let bak = dir.join("notes.sqlite.1700000000.bak");
        assert!(errors[0].contains(&bak.display().to_string()), "{errors:?}");
        assert_eq!(std::fs::read(&bak).unwrap(), garbage, "原檔原封不動留著");
        store
            .set(1, 10, &note(Some(NoteStatus::Want), None, ""), 1)
            .unwrap();
        assert_eq!(store.load(1).unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 檔頭完好、只有中間的頁壞掉：開檔時就要發現，不能等讀到那一頁才出錯。
    #[test]
    fn damaged_page_is_detected_on_open() {
        let dir = temp_dir("damaged-page");
        let path = dir.join("notes.sqlite");
        {
            let mut s = NotesStore::open(&path).unwrap();
            let text = "x".repeat(1000);
            for appid in 1..=50 {
                s.set(1, appid, &note(None, None, &text), 1).unwrap();
            }
        }
        let mut bytes = std::fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid..mid + 4096].fill(0xFF);
        std::fs::write(&path, &bytes).unwrap();
        let (store, errors) = NotesStore::open_or_recover(&path, 5);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(store.expect("改用新檔").load(1).unwrap().is_empty());
        let bak = std::fs::read(dir.join("notes.sqlite.5.bak")).unwrap();
        assert!(bak == bytes, "壞檔原封不動留著");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 唯讀只是暫時寫不進去，不是壞檔：不能改名換成空白的新檔。
    #[test]
    fn read_only_file_is_left_alone() {
        with_lang(Lang::ZhTw, || {
            let dir = temp_dir("readonly");
            let path = dir.join("notes.sqlite");
            {
                let mut s = NotesStore::open(&path).unwrap();
                s.set(1, 10, &note(None, Some(4), "留著"), 1).unwrap();
                // 不是 WAL 模式的唯讀檔，開檔時切換模式會失敗。
                s.conn
                    .pragma_update(None, "journal_mode", "DELETE")
                    .unwrap();
            }
            let writable = std::fs::metadata(&path).unwrap().permissions();
            let mut readonly = writable.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&path, readonly).unwrap();
            let (store, errors) = NotesStore::open_or_recover(&path, 5);
            std::fs::set_permissions(&path, writable).unwrap();
            assert!(store.is_none());
            assert!(errors[0].contains("開啟失敗"), "{errors:?}");
            assert!(!dir.join("notes.sqlite.5.bak").exists());
            let notes = NotesStore::open(&path).unwrap().load(1).unwrap();
            assert_eq!(notes[&10], note(None, Some(4), "留著"));
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn healthy_or_missing_file_opens_without_errors() {
        let dir = temp_dir("healthy");
        let path = dir.join("notes.sqlite");
        let (store, errors) = NotesStore::open_or_recover(&path, 1);
        assert!(store.is_some() && errors.is_empty(), "{errors:?}");
        drop(store);
        let (store, errors) = NotesStore::open_or_recover(&path, 2);
        assert!(store.is_some() && errors.is_empty(), "{errors:?}");
        drop(store);
        let baks = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .to_string_lossy()
                    .ends_with(".bak")
            })
            .count();
        assert_eq!(baks, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_then_import_into_other_account() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(
            1,
            10,
            &note(Some(NoteStatus::Playing), Some(5), "第二章"),
            50,
        )
        .unwrap();
        s.set(1, 20, &note(None, Some(2), ""), 60).unwrap();
        let json = s.export_json(1).unwrap();
        assert!(!json.contains("accountid"), "{json}");
        // 帳號 2 原本就有 20 與 30：檔案裡的 20 覆寫，30 不動。
        s.set(2, 20, &note(Some(NoteStatus::Want), None, "舊的"), 1)
            .unwrap();
        s.set(2, 30, &note(Some(NoteStatus::Finished), None, ""), 1)
            .unwrap();
        assert_eq!(s.import_json(2, &json, 99).unwrap(), 2);
        let got = s.load(2).unwrap();
        assert_eq!(got[&10], note(Some(NoteStatus::Playing), Some(5), "第二章"));
        assert_eq!(got[&20], note(None, Some(2), ""));
        assert_eq!(got[&30], note(Some(NoteStatus::Finished), None, ""));
        assert_eq!(s.load(1).unwrap().len(), 2, "來源帳號不變");
        let times: Vec<_> = (s.all().unwrap().iter())
            .filter(|r| r.account == 2)
            .map(|r| (r.appid, r.updated_at))
            .collect();
        assert_eq!(times, [(10, 50), (20, 60), (30, 1)], "沿用檔案裡的時間");
    }

    #[test]
    fn bad_import_changes_nothing() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 10, &note(Some(NoteStatus::Want), None, ""), 1)
            .unwrap();
        let before = s.load(1).unwrap();
        for bad in [
            "not json",
            r#"{"version":2,"notes":[]}"#,
            r#"{"version":1,"notes":[{"appid":10,"status":"finished"},{"appid":11,"rating":6}]}"#,
            r#"{"version":1,"notes":[{"appid":10,"status":"someday"}]}"#,
        ] {
            assert!(s.import_json(1, bad, 2).is_err(), "{bad}");
            assert_eq!(s.load(1).unwrap(), before, "{bad}");
        }
    }

    #[test]
    fn status_strings_are_stable() {
        let all: Vec<&str> = NoteStatus::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(all, ["want", "playing", "finished", "abandoned"]);
        for s in NoteStatus::ALL {
            assert_eq!(NoteStatus::parse(s.as_str()), Some(s));
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, format!("\"{}\"", s.as_str()));
        }
        assert_eq!(NoteStatus::parse("x"), None);
    }

    #[test]
    fn stars_and_emptiness() {
        assert_eq!(stars(4), "★★★★☆");
        assert_eq!(stars(1), "★☆☆☆☆");
        assert!(Note::default().is_empty());
        assert!(!note(None, None, "x").is_empty());
        assert!(note(None, None, "  ").is_empty(), "只有空白算空");
    }

    #[test]
    fn status_labels() {
        let labels = || NoteStatus::ALL.map(NoteStatus::label);
        assert_eq!(
            with_lang(Lang::ZhTw, labels),
            ["想玩", "玩到一半", "玩完", "放棄"]
        );
        assert_eq!(
            labels(),
            ["Want to play", "Playing", "Finished", "Abandoned"]
        );
    }

    #[test]
    fn import_problems_are_explained() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let mut problems = || {
            [
                "{",
                r#"{"version": 2, "notes": []}"#,
                r#"{"version": 1, "notes": [{"appid": 10, "rating": 6}]}"#,
            ]
            .map(|json| s.import_json(1, json, 2).unwrap_err())
        };
        let zh = with_lang(Lang::ZhTw, &mut problems);
        assert!(zh[0].starts_with("匯入檔格式不對：EOF"), "{zh:?}");
        assert_eq!(zh[1], "不支援的匯入檔版本：2");
        assert_eq!(zh[2], "appid 10 的自評不在 1–5 之間");
        let en = problems();
        let format = "The import file has the wrong format: EOF";
        assert!(en[0].starts_with(format), "{en:?}");
        assert_eq!(en[1], "Unsupported version of the import file: 2");
        assert_eq!(en[2], "The rating of appid 10 is not between 1 and 5");
    }
}
