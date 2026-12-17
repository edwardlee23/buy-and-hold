//! 個人註記的介面：讀目前帳號的註記、編輯視窗、匯出與匯入。
//!
//! 註記存在 notes.sqlite（見 crate::notes）；每次改動立刻存檔，再重建那一列（分數與排序跟著更新）。

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::App;
use super::data::now_secs;
use crate::env::APP_ID;
use crate::notes::{Note, NoteChange, NoteMap, NotesStore, RATING_MAX};
use crate::state::{Reason, Source};
use crate::t;

/// 編輯視窗要的資料：開視窗時的帳號、遊戲與註記。
#[derive(Debug, PartialEq, Serialize)]
pub struct NoteEdit {
    /// 存檔時要帶回來：編輯中切換帳號時，內容不會存到別的帳號。
    pub account: u32,
    pub id: u32,
    pub name: String,
    pub note: Note,
}

/// 匯出檔的預設路徑：「文件」資料夾（找不到時用目前資料夾）下的 `buy-and-hold-notes-<日期>.json`；
/// 已有同名的檔案時加上序號。
pub fn default_port_path() -> PathBuf {
    default_path("notes")
}

/// 「文件」資料夾下的 `buy-and-hold-<kind>-<日期>.json`，避開已有的檔案。
pub(super) fn default_path(kind: &str) -> PathBuf {
    let dir = directories::UserDirs::new()
        .and_then(|u| u.document_dir().map(Path::to_path_buf))
        .unwrap_or_default();
    free_path(&dir.join(format!(
        "{APP_ID}-{kind}-{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    )))
}

/// 路徑上是否已有東西（含指向不存在目標的連結）。
fn is_taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// 還沒有檔案的路徑：path 本身，否則在副檔名前依序加上 `-2`、`-3`…。
pub(super) fn free_path(path: &Path) -> PathBuf {
    if !is_taken(path) {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2u32..)
        .map(|n| path.with_file_name(format!("{stem}-{n}{ext}")))
        .find(|p| !is_taken(p))
        .unwrap_or_else(|| path.to_path_buf())
}

/// 建立新檔 target：先用 fill 寫同一個資料夾裡的暫存檔，寫完才改名。
/// target 已存在時回傳 AlreadyExists，不覆寫；失敗時刪掉暫存檔。
pub(super) fn write_new(
    target: &Path,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    // create_new：不碰別人的同名檔案；建立失敗時也就沒有暫存檔要刪。
    let mut file = std::fs::File::create_new(&tmp)?;
    let written = fill(&mut file).and_then(|()| file.sync_all());
    // Windows 上要先關檔才能改名或刪除。
    drop(file);
    let result = written.and_then(|()| {
        // rename 會蓋掉已存在的檔案，改名前再看一次。
        if is_taken(target) {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        std::fs::rename(&tmp, target)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// path 是否在 dir 底下（Windows 路徑不分大小寫，斜線方向不拘）。
pub fn is_inside(path: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let (p, d) = (norm(path), norm(dir));
    !d.is_empty() && (p == d || p.starts_with(&format!("{d}\\")))
}

/// 匯出目標實際的位置：上層資料夾（與已存在的目標檔）解析 `..`、相對路徑與連結後的路徑。
/// 上層資料夾不存在時回傳錯誤，不另外建立。
fn resolved_target(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or_else(|| t!("export.no_file_name"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let dir = std::fs::canonicalize(parent)
        .map_err(|e| t!("export.no_folder", path = parent.display(), error = e))?;
    let target = dir.join(name);
    // 目標檔已存在而且是連結時，看它實際指向哪裡。
    Ok(std::fs::canonicalize(&target).unwrap_or(target))
}

/// path 或它實際指向的 target 是否在 Steam 資料夾裡。
pub(super) fn in_steam(path: &Path, target: &Path, steam_roots: &[&Path]) -> bool {
    steam_roots.iter().any(|root| {
        let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        is_inside(path, root) || is_inside(target, &real_root)
    })
}

/// 把 content 的內容匯出到 path。已有的檔案不覆寫：它可能是唯一的備份。
pub(super) fn export_file(
    path: &Path,
    steam_roots: &[&Path],
    content: impl FnOnce() -> Result<String, String>,
) -> Result<(), String> {
    let target = resolved_target(path)?;
    if in_steam(path, &target, steam_roots) {
        return Err(t!("export.into_steam"));
    }
    let exists = || t!("export.file_exists", path = free_path(path).display());
    if is_taken(&target) {
        return Err(exists());
    }
    let content = content()?;
    // 暫存檔和 target 在同一個資料夾，上面已確認不在 Steam 資料夾裡。
    write_new(&target, |f| f.write_all(content.as_bytes())).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => exists(),
        _ => t!("export.failed", error = e),
    })
}

impl App {
    /// The Steam folders no file may be exported to or restored from: the one of this App's
    /// environment and `installed`, the one Windows reports now. They can differ, and either
    /// can be missing.
    pub(super) fn steam_roots<'a>(&'a self, installed: Option<&'a Path>) -> Vec<&'a Path> {
        let own = self.thumb_dirs.steam_root.as_deref();
        own.into_iter().chain(installed).collect()
    }

    /// 一款的註記；沒有時是空的。
    pub(super) fn note_of(&self, appid: u32) -> Note {
        self.notes
            .value()
            .and_then(|m| m.get(&appid))
            .cloned()
            .unwrap_or_default()
    }

    fn current_account_id(&self) -> Option<u32> {
        self.current_account().map(|a| a.account_id)
    }

    /// 讀目前帳號的註記（切換帳號時呼叫）。
    pub(super) fn load_notes(&mut self) {
        let Some(account) = self.current_account_id() else {
            self.notes = Source::Unavailable(Reason::NoAccount);
            return;
        };
        let Some(store) = &self.note_store else {
            // 開檔失敗的原因啟動時已經顯示過。
            // Never shown, so it is not translated.
            self.notes = Source::failed("no note store");
            return;
        };
        let mut notes = Source::NotLoaded;
        notes.apply(store.load(account));
        if let Some(e) = notes.error() {
            self.push_error(t!("notes.not_read", error = e));
        }
        self.notes = notes;
    }

    /// 編輯視窗要的資料；註記沒讀到時不能編輯。
    pub fn note_edit(&self, appid: u32) -> Result<NoteEdit, String> {
        let (Some(account), Source::Ready(_)) = (self.current_account_id(), &self.notes) else {
            return Err(t!("notes.cannot_edit"));
        };
        let name = self
            .rows
            .iter()
            .find(|r| r.appid == appid)
            .map_or_else(|| crate::model::placeholder_name(appid), |r| r.name.clone());
        Ok(NoteEdit {
            account,
            id: appid,
            name,
            note: self.note_of(appid),
        })
    }

    /// 要寫入 account 這個帳號時用的註記資料庫；沒有這個帳號，或目前帳號的註記沒讀到時不能寫。
    fn store_for(&mut self, account: u32) -> Result<&mut NotesStore, String> {
        let current = self.current_account_id() == Some(account);
        let known = self.accounts.iter().any(|a| a.account_id == account);
        let usable = known && (!current || matches!(self.notes, Source::Ready(_)));
        self.note_store
            .as_mut()
            .filter(|_| usable)
            .ok_or_else(|| t!("notes.cannot_save"))
    }

    /// 改 account 這個帳號一款或多款註記的部分欄位，全部存成功才更新畫面。是目前帳號時再重建
    /// 那幾列（重算分數、重新排序）。編輯視窗在切換帳號之後才送出最後的內容時，仍存到原本的
    /// 帳號。回傳是否存成功。
    pub(super) fn change_notes(&mut self, account: u32, ids: &[u32], change: NoteChange) -> bool {
        if let Some(Some(r)) = change.rating
            && !(1..=RATING_MAX).contains(&r)
        {
            self.push_error(t!("notes.bad_rating", max = RATING_MAX));
            return false;
        }
        let result = self.store_for(account).and_then(|store| {
            store
                .change(account, ids, &change, now_secs())
                .map_err(|e| match ids.len() {
                    1 => t!("notes.save_failed", error = e),
                    n => t!("notes.bulk_save_failed", games = n, error = e),
                })
        });
        let notes = match result {
            Ok(notes) => notes,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        if self.current_account_id() == Some(account) {
            self.notes = Source::Ready(notes);
            self.update_rows(&ids.iter().copied().collect());
        }
        true
    }

    /// 測試用：三個欄位一起換掉。
    #[cfg(test)]
    pub(super) fn save_note(&mut self, account: u32, appid: u32, note: Note) -> bool {
        let change = NoteChange {
            status: Some(note.status),
            rating: Some(note.rating),
            text: Some(Some(note.text)),
        };
        self.change_notes(account, &[appid], change)
    }

    /// 匯出目前帳號的註記；回傳給視窗顯示的結果。
    /// `installed_steam` is refused in addition to the App's own Steam folder.
    pub fn export_notes(
        &self,
        path: &Path,
        installed_steam: Option<&Path>,
    ) -> Result<String, String> {
        export_file(path, &self.steam_roots(installed_steam), || {
            let account = self
                .current_account_id()
                .ok_or_else(|| t!("notes.no_account"))?;
            let store = (self.note_store.as_ref()).ok_or_else(|| t!("notes.file_not_open"))?;
            store.export_json(account)
        })?;
        let count = self.notes.value().map_or(0, NoteMap::len);
        Ok(t!("notes.exported", count = count, path = path.display()))
    }

    /// 從檔案匯入到目前帳號，再重讀註記、重建清單。
    pub fn import_notes(&mut self, path: &Path) -> Result<String, String> {
        let json =
            std::fs::read_to_string(path).map_err(|e| t!("notes.import.unreadable", error = e))?;
        let account = self
            .current_account_id()
            .ok_or_else(|| t!("notes.no_account"))?;
        let store = (self.note_store.as_mut()).ok_or_else(|| t!("notes.file_not_open"))?;
        let n = store.import_json(account, &json, now_secs())?;
        self.load_notes();
        self.rebuild_all(false);
        Ok(t!("notes.imported", count = n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::action::Action;
    use crate::app::test_app::app;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{NoteStatus, SortField};
    use crate::score::Factor;
    use crate::steam::paths::Account;

    fn finished() -> Note {
        Note {
            status: Some(NoteStatus::Finished),
            rating: Some(4),
            text: "結局很好".into(),
        }
    }

    fn row_note(app: &App, appid: u32) -> Note {
        app.rows
            .iter()
            .find(|r| r.appid == appid)
            .unwrap()
            .note
            .clone()
    }

    #[test]
    fn edit_saves_and_updates_row() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        assert_eq!(row_note(&app, 1), Note::default());
        assert!(app.save_note(1, 1, finished()));
        assert_eq!(row_note(&app, 1), finished(), "列跟著更新");
        let edit = app.note_edit(1).unwrap();
        assert_eq!((edit.account, edit.note), (1, finished()));
        let stored = app.note_store.as_ref().unwrap().load(1).unwrap();
        assert_eq!(stored[&1], finished(), "已存進資料庫");
        assert!(app.save_note(1, 1, Note::default()));
        assert!(app.notes.value().unwrap().is_empty(), "清空即刪除");
    }

    #[test]
    fn edit_rescores_and_resorts() {
        let (mut app, _jobs, _ev) = app();
        let mut w = app.settings.score.weights;
        for f in crate::score::FACTORS {
            *f.weight_mut(&mut w) = 0;
        }
        *Factor::Status.weight_mut(&mut w) = 1;
        app.settings.score.weights = w;
        app.settings.sort = vec![crate::app::columns::default_key(SortField::Score)];
        app.load_notes();
        app.rebuild_all(false);
        let abandoned = Note {
            status: Some(NoteStatus::Abandoned),
            ..Note::default()
        };
        app.save_note(1, 1, abandoned);
        app.save_note(
            1,
            2,
            Note {
                status: Some(NoteStatus::Want),
                ..Note::default()
            },
        );
        let order: Vec<(u32, Option<f64>)> = app.rows.iter().map(|r| (r.appid, r.score)).collect();
        assert_eq!(order, [(2, Some(100.0)), (1, Some(0.0))]);
    }

    #[test]
    fn accounts_see_their_own_notes() {
        let (mut app, _jobs, _ev) = app();
        app.accounts.push(Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.load_notes();
        app.save_note(1, 1, finished());
        app.act(Action::Account { id: 2 });
        assert_eq!(app.notes, Source::Ready(NoteMap::new()), "帳號 2 沒有註記");
        let want = Note {
            status: Some(NoteStatus::Want),
            ..Note::default()
        };
        app.save_note(2, 1, want.clone());
        // 編輯中切換帳號，視窗關閉時才送出：存到原本的帳號，目前帳號的不變。
        assert!(app.save_note(1, 2, finished()));
        assert_eq!(app.note_of(2), Note::default());
        assert!(!app.save_note(99, 1, finished()), "沒有這個帳號");
        app.act(Action::Account { id: 1 });
        assert_eq!(app.note_of(1), finished());
        assert_eq!(app.note_of(2), finished());
        app.act(Action::Account { id: 2 });
        assert_eq!(app.note_of(1), want);
    }

    /// 前端送來的 BulkNote。
    fn bulk(app: &mut App, account: u32, ids: &[u32], change: serde_json::Value) -> bool {
        let json = serde_json::json!({
            "type": "bulk_note", "account": account, "ids": ids, "change": change
        });
        app.act(serde_json::from_value(json).unwrap()).ok
    }

    fn stored(app: &App, account: u32) -> NoteMap {
        app.note_store.as_ref().unwrap().load(account).unwrap()
    }

    #[test]
    fn bulk_changes_only_given_fields() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        app.save_note(1, 1, finished());
        let with = |status, rating, text: &str| Note {
            status,
            rating,
            text: text.into(),
        };
        let want = Some(NoteStatus::Want);
        // （要改的欄位, 1 的結果, 2 的結果）；1 原本三項都有，2 原本沒有註記。
        for (change, one, two) in [
            (serde_json::json!({}), finished(), Note::default()),
            (
                serde_json::json!({"status": "want"}),
                with(want, Some(4), "結局很好"),
                with(want, None, ""),
            ),
            (
                serde_json::json!({"rating": 2}),
                with(want, Some(2), "結局很好"),
                with(want, Some(2), ""),
            ),
            (
                serde_json::json!({"status": null}),
                with(None, Some(2), "結局很好"),
                with(None, Some(2), ""),
            ),
            (
                serde_json::json!({"rating": null}),
                with(None, None, "結局很好"),
                Note::default(),
            ),
        ] {
            bulk(&mut app, 1, &[1, 2], change.clone());
            assert_eq!(row_note(&app, 1), one, "{change}");
            assert_eq!(row_note(&app, 2), two, "{change}");
            assert_eq!(app.notes.value(), Some(&stored(&app, 1)), "{change}");
        }
        assert_eq!(stored(&app, 1).len(), 1, "清空即刪除");
        assert!(app.errors.lines().is_empty());
    }

    /// 編輯視窗與詳細面板只送改過的欄位。
    #[test]
    fn saving_one_note_changes_only_given_fields() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        app.save_note(1, 1, finished());
        let mut save = |change: serde_json::Value| {
            let json = serde_json::json!({
                "type": "save_note", "account": 1, "id": 1, "change": change
            });
            assert!(app.act(serde_json::from_value(json).unwrap()).ok);
            assert_eq!(app.notes.value(), Some(&stored(&app, 1)));
            row_note(&app, 1)
        };
        let mut want = finished();
        want.text = "重玩一次".into();
        assert_eq!(save(serde_json::json!({"text": "重玩一次"})), want);
        want.status = Some(NoteStatus::Playing);
        assert_eq!(save(serde_json::json!({"status": "playing"})), want);
        want.text = String::new();
        assert_eq!(save(serde_json::json!({"text": null})), want);
        want.rating = None;
        assert_eq!(save(serde_json::json!({"rating": null})), want);
        assert_eq!(save(serde_json::json!({"status": null})), Note::default());
        assert!(stored(&app, 1).is_empty(), "三項都清空時刪掉那一筆");
    }

    #[test]
    fn bulk_is_all_or_nothing() {
        let dir = TempDir::new("bulk-fail");
        let path = dir.0.join("notes.sqlite");
        let (mut app, _jobs, _ev) = app();
        app.note_store = Some(crate::notes::NotesStore::open(&path).unwrap());
        app.load_notes();
        app.rebuild_all(false);
        app.save_note(1, 1, finished());
        // 寫到第二款時失敗。
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail BEFORE INSERT ON notes WHEN NEW.appid = 2
                 BEGIN SELECT RAISE(ABORT, '磁碟已滿'); END",
            )
            .unwrap();
        let before = stored(&app, 1);
        bulk(&mut app, 1, &[1, 2], serde_json::json!({"status": "want"}));
        assert!(app.errors.lines()[0].contains("磁碟已滿"));
        // 自評超出範圍：整批不存，不當成清除。
        let rating = serde_json::json!({"rating": 6});
        assert!(!bulk(&mut app, 1, &[1], rating));
        assert_eq!(app.errors.lines().len(), 2, "{:?}", app.errors.lines());
        assert_eq!(stored(&app, 1), before);
        assert_eq!(app.notes.value(), Some(&before));
        assert_eq!(row_note(&app, 1), finished());
    }

    #[test]
    fn bulk_sent_before_switching_goes_to_the_original_account() {
        let (mut app, _jobs, _ev) = app();
        app.accounts.push(Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.load_notes();
        app.save_note(1, 1, finished());
        app.act(Action::Account { id: 2 });
        bulk(&mut app, 1, &[1, 2], serde_json::json!({"rating": 1}));
        assert!(app.notes.value().unwrap().is_empty(), "目前帳號的不變");
        assert!(stored(&app, 2).is_empty());
        let saved = stored(&app, 1);
        assert_eq!((saved[&1].rating, saved[&2].rating), (Some(1), Some(1)));
        assert_eq!(saved[&1].text, "結局很好");
        bulk(&mut app, 99, &[1], serde_json::json!({"rating": 1}));
        assert!(stored(&app, 99).is_empty(), "沒有這個帳號");
        assert_eq!(app.errors.lines().len(), 1);
    }

    #[test]
    fn saved_notes_carry_the_current_time() {
        // 合併備份時取時間較新的：時間記錯，舊備份會蓋掉之後的修改。
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        let start = now_secs();
        app.save_note(1, 1, finished());
        bulk(&mut app, 1, &[2], serde_json::json!({"rating": 1}));
        let rows = app.note_store.as_ref().unwrap().all().unwrap();
        assert_eq!(rows.len(), 2);
        for r in rows {
            assert!(r.updated_at >= start, "{}", r.appid);
        }
    }

    /// 前端靠 ok 決定要不要留著輸入。
    #[test]
    fn locked_database_is_reported_to_the_caller() {
        let dir = TempDir::new("locked");
        let path = dir.0.join("notes.sqlite");
        let (mut app, _jobs, _ev) = app();
        let store = NotesStore::open(&path).unwrap();
        store.do_not_wait_for_locks();
        app.note_store = Some(store);
        app.load_notes();
        app.rebuild_all(false);
        let save = |app: &mut App| {
            app.act(Action::SaveNote {
                account: 1,
                id: 1,
                change: NoteChange {
                    text: Some(Some(finished().text)),
                    ..NoteChange::default()
                },
            })
        };
        let bulk = |app: &mut App| {
            app.act(Action::BulkNote {
                account: 1,
                ids: vec![1, 2],
                change: NoteChange {
                    status: Some(Some(NoteStatus::Want)),
                    ..NoteChange::default()
                },
            })
        };
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        for (i, act) in [save, bulk].into_iter().enumerate() {
            let result = act(&mut app);
            assert!(!result.ok);
            assert_eq!(result.version, app.version, "版本仍往前");
            assert_eq!(app.errors.lines().len(), i + 1, "各提示一次");
            assert!(app.errors.lines()[i].contains("database is locked"));
        }
        assert_eq!(row_note(&app, 1), Note::default());

        other.execute_batch("ROLLBACK").unwrap();
        assert!(save(&mut app).ok);
        assert!(bulk(&mut app).ok);
        assert_eq!(row_note(&app, 1).text, finished().text);
        assert_eq!(row_note(&app, 1).status, Some(NoteStatus::Want));
    }

    #[test]
    fn unread_notes_are_not_overwritten() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.save_note(1, 1, finished());
        app.notes = Source::failed("讀不到");
        assert!(!app.save_note(1, 1, Note::default()));
        bulk(&mut app, 1, &[1], serde_json::json!({"status": null}));
        assert_eq!(stored(&app, 1)[&1], finished());
    }

    #[test]
    fn closing_puts_notes_in_the_main_file() {
        let dir = TempDir::new("close");
        let path = dir.0.join("notes.sqlite");
        let (mut app, _jobs, _ev) = app();
        app.note_store = Some(NotesStore::open(&path).unwrap());
        app.load_notes();
        app.save_note(1, 1, finished());
        assert!(dir.0.join("notes.sqlite-wal").exists());
        app.close();
        assert_eq!(dir.names(), ["notes.sqlite"]);
    }

    #[test]
    fn notes_unavailable_cannot_be_edited() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.note_store = None;
            app.load_notes();
            assert!(app.notes.error().is_some());
            assert!(!app.save_note(1, 1, finished()));
            assert!(app.note_edit(1).is_err());
            assert!(
                app.errors.lines().iter().any(|l| l.contains("無法")),
                "{:?}",
                app.errors.lines()
            );
        });
    }

    #[test]
    fn export_import_through_files_and_refuses_steam_folder() {
        with_lang(Lang::ZhTw, || {
            let dir =
                std::env::temp_dir().join(format!("scs-notes-ui-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("notes.json");
            let (mut app, _jobs, _ev) = app();
            app.load_notes();
            app.save_note(1, 1, finished());
            let steam = dir.join("Steam");
            assert!(
                app.export_notes(&steam.join("x.json"), Some(&steam))
                    .is_err()
            );
            assert!(!steam.join("x.json").exists());
            // 繞過字面比對的寫法（`..`）也要擋下。
            std::fs::create_dir_all(&steam).unwrap();
            std::fs::create_dir_all(dir.join("other")).unwrap();
            let sneaky = dir.join("other").join("..").join("Steam").join("y.json");
            assert_eq!(
                app.export_notes(&sneaky, Some(&steam)),
                Err("不能匯出到 Steam 資料夾裡".to_string())
            );
            assert!(!steam.join("y.json").exists());
            // The App's own Steam folder is refused as well, whatever the caller passes.
            app.thumb_dirs.steam_root = Some(steam.clone());
            for other in [None, Some(dir.join("other"))] {
                let refused = app.export_notes(&steam.join("x.json"), other.as_deref());
                assert_eq!(refused, Err("不能匯出到 Steam 資料夾裡".to_string()));
            }
            assert!(
                app.export_notes(&dir.join("other").join("x.json"), Some(&dir.join("other")))
                    .is_err(),
                "the caller's folder is refused too"
            );
            // 上層資料夾不存在：不匯出。
            assert!(
                app.export_notes(&dir.join("nope").join("z.json"), Some(&steam))
                    .is_err()
            );
            let msg = app.export_notes(&file, Some(&steam)).unwrap();
            assert!(msg.contains("1 款"), "{msg}");
            app.save_note(1, 1, Note::default());
            let msg = app.import_notes(&file).unwrap();
            assert!(msg.contains("1 款"), "{msg}");
            assert_eq!(row_note(&app, 1), finished());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// 測試用暫存資料夾；離開作用域（含 panic）時清除。
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("scs-notes-ui-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn export_for_second_account_keeps_first_backup() {
        with_lang(Lang::ZhTw, || {
            // 帳號 1 匯出後切到沒有註記的帳號 2，用同一個路徑再匯出。
            let dir = TempDir::new("two-accounts");
            let file = dir.0.join("notes.json");
            let (mut app, _jobs, _ev) = app();
            app.accounts.push(Account {
                steamid64: 2,
                account_id: 2,
                persona_name: String::new(),
                most_recent: false,
            });
            app.load_notes();
            app.save_note(1, 1, finished());
            app.export_notes(&file, None).unwrap();
            let first = std::fs::read_to_string(&file).unwrap();
            app.act(Action::Account { id: 2 });
            let err = app.export_notes(&file, None).unwrap_err();
            assert!(err.contains("已存在"), "{err}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), first, "第一份保留");
            assert_eq!(dir.names(), ["notes.json"], "不留下暫存檔");
        });
    }

    #[test]
    fn free_path_skips_existing_files() {
        let dir = TempDir::new("free-path");
        let base = dir.0.join("notes-2026-01-02.json");
        assert_eq!(free_path(&base), base);
        std::fs::write(&base, "1").unwrap();
        let second = dir.0.join("notes-2026-01-02-2.json");
        assert_eq!(free_path(&base), second);
        std::fs::write(&second, "2").unwrap();
        assert_eq!(free_path(&base), dir.0.join("notes-2026-01-02-3.json"));
    }

    #[test]
    fn failed_write_leaves_no_file() {
        let dir = TempDir::new("partial");
        let file = dir.0.join("notes.json");
        let r = write_new(&file, |f| {
            f.write_all(b"{\"notes\":")?;
            Err(std::io::Error::other("磁碟已滿"))
        });
        assert_eq!(r.unwrap_err().to_string(), "磁碟已滿");
        assert!(dir.names().is_empty(), "{:?}", dir.names());
    }

    #[test]
    fn file_created_while_writing_is_kept() {
        let dir = TempDir::new("race");
        let file = dir.0.join("notes.json");
        let r = write_new(&file, |f| {
            std::fs::write(&file, "別人的")?;
            f.write_all(b"new")
        });
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "別人的");
        assert_eq!(dir.names(), ["notes.json"]);
    }

    #[test]
    fn inside_is_case_and_slash_insensitive() {
        let root = Path::new(r"C:\Program Files (x86)\Steam");
        assert!(is_inside(
            Path::new(r"c:/program files (x86)/steam/a.json"),
            root
        ));
        assert!(is_inside(root, root));
        assert!(!is_inside(
            Path::new(r"C:\Program Files (x86)\SteamX\a.json"),
            root
        ));
        assert!(!is_inside(Path::new(r"D:\notes.json"), root));
    }

    #[test]
    fn messages_in_both_languages() {
        let dir = TempDir::new("messages");
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        let mut round = |lang: Lang, want: [&str; 10]| {
            with_lang(lang, || {
                let path = |n: usize| dir.0.join(format!("{lang:?}-{n}.json"));
                let mut shown = Vec::new();
                for (n, note) in [(0, Note::default()), (1, finished()), (2, finished())] {
                    let appid = u32::try_from(n).unwrap().max(1);
                    app.save_note(1, appid, note);
                    shown.push(app.export_notes(&path(n), None).unwrap());
                }
                for n in 0..3 {
                    shown.push(app.import_notes(&path(n)).unwrap());
                }
                for appid in [1, 2] {
                    app.save_note(1, appid, Note::default());
                }
                shown.push(app.export_notes(&path(0), None).unwrap_err());
                shown.push(app.export_notes(Path::new(".."), None).unwrap_err());
                let steam = dir.0.join("Steam");
                std::fs::create_dir_all(&steam).unwrap();
                let inside = app.export_notes(&steam.join("a.json"), Some(&steam));
                shown.push(inside.unwrap_err());
                app.change_notes(
                    1,
                    &[1],
                    NoteChange {
                        rating: Some(Some(6)),
                        ..NoteChange::default()
                    },
                );
                shown.push(app.errors.lines().pop().unwrap());
                let want = want.map(|text| {
                    (0..3).fold(text.to_string(), |text, n| {
                        text.replace(&format!("<{n}>"), &path(n).display().to_string())
                            .replace("<free>", &free_path(&path(0)).display().to_string())
                    })
                });
                assert_eq!(shown, want);
            });
        };
        round(
            Lang::En,
            [
                "Exported notes for 0 games to <0>",
                "Exported notes for 1 game to <1>",
                "Exported notes for 2 games to <2>",
                "Imported notes for 0 games",
                "Imported notes for 1 game",
                "Imported notes for 2 games",
                "The file already exists. Nothing was exported, so that its content is kept. \
                 Use another file name, such as <free>",
                "Enter a file name",
                "Files cannot be exported into the Steam folder",
                "The rating is not between 1 and 5, so it was not saved",
            ],
        );
        round(
            Lang::ZhTw,
            [
                "已匯出 0 款到 <0>",
                "已匯出 1 款到 <1>",
                "已匯出 2 款到 <2>",
                "已匯入 0 款",
                "已匯入 1 款",
                "已匯入 2 款",
                "檔案已存在，沒有匯出，以免蓋掉原本的內容。請換一個檔名，例如 <free>",
                "請輸入檔名",
                "不能匯出到 Steam 資料夾裡",
                "自評不在 1–5 之間，沒有存檔",
            ],
        );
    }

    /// Each problem with files and the database, in both languages.
    #[test]
    fn problems_in_both_languages() {
        let dir = TempDir::new("problems");
        let missing = dir.0.join("missing").join("a.json");
        let (mut app, _jobs, _ev) = app();
        let path = dir.0.join("notes.sqlite");
        app.note_store = Some(NotesStore::open(&path).unwrap());
        app.load_notes();
        app.rebuild_all(false);
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("DROP TABLE notes").unwrap();
        let mut problems = || {
            app.errors = Default::default();
            for ids in [&[1][..], &[1, 2]] {
                bulk(&mut app, 1, ids, serde_json::json!({"status": "want"}));
            }
            app.load_notes();
            app.save_note(1, 1, finished());
            let mut shown = app.errors.lines();
            shown.push(app.note_edit(1).unwrap_err());
            app.notes = Source::Ready(NoteMap::new());
            shown.push(app.export_notes(&missing, None).unwrap_err());
            shown.push(app.import_notes(&missing).unwrap_err());
            let store = app.note_store.take();
            let file = dir.0.join("a.json");
            std::fs::write(&file, "{}").unwrap();
            shown.push(app.import_notes(&file).unwrap_err());
            shown.push(app.export_notes(&dir.0.join("b.json"), None).unwrap_err());
            app.note_store = store;
            let account = app.settings.account_id.take();
            shown.push(app.import_notes(&file).unwrap_err());
            shown.push(app.export_notes(&dir.0.join("b.json"), None).unwrap_err());
            app.settings.account_id = account;
            shown
        };
        let folder = missing.parent().unwrap().display().to_string();
        let check = |shown: Vec<String>, want: [&str; 11]| {
            assert_eq!(shown.len(), want.len(), "{shown:#?}");
            for (text, want) in shown.iter().zip(want) {
                let want = want.replace("<folder>", &folder);
                assert!(text.starts_with(&want), "{text}\n{want}");
            }
        };
        check(
            problems(),
            [
                "Could not save the note: no such table",
                "Could not save the notes; none of the 2 games was changed: no such table",
                "Could not read the notes: no such table",
                "The notes could not be read, so nothing can be saved",
                "The notes could not be read, so they cannot be edited",
                "The folder <folder> was not found: ",
                "Could not read the import file: ",
                "The notes file could not be opened",
                "The notes file could not be opened",
                "No account is selected",
                "No account is selected",
            ],
        );
        check(
            with_lang(Lang::ZhTw, problems),
            [
                "註記存檔失敗：no such table",
                "註記存檔失敗，2 款都沒有改：no such table",
                "讀取註記失敗：no such table",
                "註記沒有讀到，無法存檔",
                "註記沒有讀到，無法編輯",
                "找不到資料夾 <folder>：",
                "讀取匯入檔失敗：",
                "註記檔無法開啟",
                "註記檔無法開啟",
                "沒有選帳號",
                "沒有選帳號",
            ],
        );
    }

    #[test]
    fn export_target_created_meanwhile_is_kept_and_named() {
        let dir = TempDir::new("meanwhile");
        let file = dir.0.join("notes.json");
        let result = export_file(&file, &[], || {
            std::fs::write(&file, "theirs").unwrap();
            Ok("ours".into())
        });
        let message = result.unwrap_err();
        assert!(message.starts_with("The file already exists."), "{message}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
    }
}
