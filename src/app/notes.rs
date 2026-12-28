//! The personal notes interface: reading the current account's notes, the edit window, export and import.
//!
//! Notes live in notes.sqlite (see crate::notes); each change is saved at once, then that row is rebuilt (the score and sorting follow).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::App;
use super::data::now_secs;
use super::undo::What;
use crate::days::{FIRST_DAY, local_day};
use crate::env::APP_ID;
use crate::files::{self, is_taken};
use crate::my_tags::TagMap;
use crate::notes::{Note, NoteChange, NoteMap, NotesStore, RATING_MAX};
use crate::state::{Reason, Source};
use crate::t;
use crate::targets::TargetMap;

/// Data for the edit window: the account, game and note when the window opened.
#[derive(Debug, PartialEq, Serialize)]
pub struct NoteEdit {
    /// Sent back on save: when the account switches during editing, the content is not saved to the other account.
    pub account: u32,
    pub id: u32,
    pub name: String,
    pub note: Note,
    /// The user's own tags, in display order.
    pub tags: Vec<String>,
}

/// The result of an export or import, with how many games have own tags in the file.
fn with_tags(result: String, games: usize) -> String {
    match games {
        0 => result,
        _ => t!("notes.with_tags", result = result, count = games),
    }
}

/// Default export path: `buy-and-hold-notes-<date>.json` in the "Documents" folder (the current folder when not found);
/// a number is added when a file of that name exists.
pub fn default_port_path() -> PathBuf {
    default_path("notes")
}

/// `buy-and-hold-<kind>-<date>.json` in the "Documents" folder, avoiding existing files.
pub(super) fn default_path(kind: &str) -> PathBuf {
    let dir = directories::UserDirs::new()
        .and_then(|u| u.document_dir().map(Path::to_path_buf))
        .unwrap_or_default();
    free_path(&dir.join(format!(
        "{APP_ID}-{kind}-{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    )))
}

/// A path without a file yet: path itself, else `-2`, `-3`… added before the extension in turn.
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

/// Whether path is under dir (Windows paths ignore case and slash direction).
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

/// Where the export target really is: the path after resolving `..`, relative paths and links in the parent folder (and in an existing target).
/// Returns an error when the parent folder does not exist; it is not created.
fn resolved_target(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or_else(|| t!("export.no_file_name"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let dir = std::fs::canonicalize(parent)
        .map_err(|e| t!("export.no_folder", path = parent.display(), error = e))?;
    let target = dir.join(name);
    // When the target exists and is a link, see where it really points.
    Ok(std::fs::canonicalize(&target).unwrap_or(target))
}

/// All Steam folders of this user, also those that are not used (on Linux there can be more than
/// one). Tests put invented ones in their place.
#[cfg(not(test))]
const STEAM_FOLDERS: fn() -> Vec<PathBuf> = crate::system::steam_folders;
#[cfg(test)]
const STEAM_FOLDERS: fn() -> Vec<PathBuf> = tests::fake_steam_folders;

/// Whether path, or the target it really points to, is in a Steam folder: one of steam_roots or
/// any other of this user.
pub(super) fn in_steam(path: &Path, target: &Path, steam_roots: &[&Path]) -> bool {
    let others = STEAM_FOLDERS();
    let others = others.iter().map(PathBuf::as_path);
    steam_roots.iter().copied().chain(others).any(|root| {
        let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        is_inside(path, root) || is_inside(target, &real_root)
    })
}

/// Exports content to path. An existing file is never overwritten: it may be the only backup.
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
    // The temporary file is in the same folder as target, which was checked above to be outside the Steam folders.
    files::create(&target, |f| f.write_all(content.as_bytes())).map_err(|e| match e.kind() {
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

    /// A game's note; empty when there is none.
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

    /// A game's own tags, in display order.
    pub(super) fn my_tags_of(&self, appid: u32) -> Vec<String> {
        self.my_tags.get(&appid).cloned().unwrap_or_default()
    }

    /// Reads the current account's notes, own tags, target prices and queue (called when switching accounts).
    pub(super) fn load_notes(&mut self) {
        self.my_tags = TagMap::new();
        self.targets = TargetMap::new();
        self.set_queue(&[]);
        let Some(account) = self.current_account_id() else {
            self.notes = Source::Unavailable(Reason::NoAccount);
            return;
        };
        let Some(store) = &self.note_store else {
            // Why opening the file failed was already shown at startup.
            // Never shown, so it is not translated.
            self.notes = Source::failed("no note store");
            return;
        };
        let mut notes = Source::NotLoaded;
        let mut queue = Vec::new();
        notes.apply(store.load(account).and_then(|notes| {
            self.my_tags = store.tags(account)?;
            self.targets = store.targets(account)?;
            queue = store.queue(account)?;
            Ok(notes)
        }));
        self.set_queue(&queue);
        if let Some(e) = notes.error() {
            self.push_error(t!("notes.not_read", error = e));
        }
        self.notes = notes;
    }

    /// Data for the edit window; it cannot edit when the notes were not read.
    pub fn note_edit(&self, appid: u32) -> Result<NoteEdit, String> {
        let (Some(account), Source::Ready(_)) = (self.current_account_id(), &self.notes) else {
            return Err(t!("notes.cannot_edit"));
        };
        Ok(NoteEdit {
            account,
            id: appid,
            name: self.game_name(appid),
            note: self.note_of(appid),
            tags: self.my_tags_of(appid),
        })
    }

    /// The notes database for writing to account; it cannot write without that account, or when the current account's notes were not read.
    pub(super) fn store_for(&mut self, account: u32) -> Result<&mut NotesStore, String> {
        let current = self.current_account_id() == Some(account);
        let known = self.accounts.iter().any(|a| a.account_id == account);
        let usable = known && (!current || matches!(self.notes, Source::Ready(_)));
        self.note_store
            .as_mut()
            .filter(|_| usable)
            .ok_or_else(|| t!("notes.cannot_save"))
    }

    /// Changes some fields of one or more notes of account, updating the screen only when all saves succeed. For the current account it rebuilds
    /// those rows (recomputing scores, sorting again). When the edit window sends its last content after the account switched, it still saves to the
    /// original account. Returns whether the save succeeded.
    /// `editor` tells the open editors of a remark apart (see undo.rs).
    pub(super) fn change_notes(
        &mut self,
        account: u32,
        ids: &[u32],
        change: NoteChange,
        editor: Option<u32>,
    ) -> bool {
        if let Some(Some(r)) = change.rating
            && !(1..=RATING_MAX).contains(&r)
        {
            self.push_error(t!("notes.bad_rating", max = RATING_MAX));
            return false;
        }
        let days = FIRST_DAY..=local_day(now_secs());
        if let Some(Some(day)) = change.finished_on
            && !days.contains(&day)
        {
            self.push_error(t!("notes.bad_finish_day", first = FIRST_DAY));
            return false;
        }
        let result = self.store_for(account).and_then(|store| {
            store
                .change(account, ids, &change, now_secs())
                .and_then(|saved| {
                    let queue = store.queue(account).map_err(|e| e.to_string())?;
                    Ok((saved, queue))
                })
                .map_err(|e| match ids.len() {
                    1 => t!("notes.save_failed", error = e),
                    n => t!("notes.bulk_save_failed", games = n, error = e),
                })
        });
        let ((notes, tags, replaced), queue) = match result {
            Ok(saved) => saved,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        if self.current_account_id() == Some(account) {
            self.notes = Source::Ready(notes);
            self.my_tags = tags;
            self.set_queue(&queue);
            self.update_rows(&ids.iter().copied().collect());
        }
        self.record(replaced, What::of(&change, editor));
        true
    }

    /// For tests: replaces all three fields together.
    #[cfg(test)]
    pub(super) fn save_note(&mut self, account: u32, appid: u32, note: Note) -> bool {
        let change = NoteChange {
            status: Some(note.status),
            rating: Some(note.rating),
            text: Some(Some(note.text)),
            finished_on: Some(note.finished_on),
            ..NoteChange::default()
        };
        self.change_notes(account, &[appid], change, None)
    }

    /// Exports the current account's notes; returns the result shown in the window.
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
        let done = t!("notes.exported", count = count, path = path.display());
        Ok(with_tags(done, self.my_tags.len()))
    }

    /// Imports from a file into the current account, then reads the notes again and rebuilds the list.
    pub fn import_notes(&mut self, path: &Path) -> Result<String, String> {
        self.writable()?;
        let json =
            std::fs::read_to_string(path).map_err(|e| t!("notes.import.unreadable", error = e))?;
        let account = self
            .current_account_id()
            .ok_or_else(|| t!("notes.no_account"))?;
        let store = (self.note_store.as_mut()).ok_or_else(|| t!("notes.file_not_open"))?;
        let (n, tagged) = store.import_json(account, &json, now_secs())?;
        self.undo.clear();
        self.load_notes();
        self.rebuild_all(false);
        Ok(with_tags(t!("notes.imported", count = n), tagged))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::app::action::Action;
    use crate::app::test_app::app;
    use crate::history::History;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{NoteStatus, SortField};
    use crate::score::Factor;
    use crate::steam::paths::Account;

    fn finished() -> Note {
        Note {
            status: Some(NoteStatus::Finished),
            rating: Some(4),
            text: "Great ending".into(),
            finished_on: None,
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
        assert_eq!(row_note(&app, 1), finished(), "the row follows");
        let edit = app.note_edit(1).unwrap();
        assert_eq!((edit.account, edit.note), (1, finished()));
        let stored = app.note_store.as_ref().unwrap().load(1).unwrap();
        assert_eq!(stored[&1], finished(), "saved in the database");
        assert!(app.save_note(1, 1, Note::default()));
        assert!(
            app.notes.value().unwrap().is_empty(),
            "emptied means deleted"
        );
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
        assert_eq!(
            app.notes,
            Source::Ready(NoteMap::new()),
            "account 2 has no notes"
        );
        let want = Note {
            status: Some(NoteStatus::Want),
            ..Note::default()
        };
        app.save_note(2, 1, want.clone());
        // Switching accounts during editing, sent when the window closes: saved to the original account, the current one is unchanged.
        assert!(app.save_note(1, 2, finished()));
        assert_eq!(app.note_of(2), Note::default());
        assert!(!app.save_note(99, 1, finished()), "no such account");
        app.act(Action::Account { id: 1 });
        assert_eq!(app.note_of(1), finished());
        assert_eq!(app.note_of(2), finished());
        app.act(Action::Account { id: 2 });
        assert_eq!(app.note_of(1), want);
    }

    /// The BulkNote the front end sends.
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
            finished_on: None,
        };
        let want = Some(NoteStatus::Want);
        // (fields to change, result for 1, result for 2); 1 had all three fields, 2 had no note.
        for (change, one, two) in [
            (serde_json::json!({}), finished(), Note::default()),
            (
                serde_json::json!({"status": "want"}),
                with(want, Some(4), "Great ending"),
                with(want, None, ""),
            ),
            (
                serde_json::json!({"rating": 2}),
                with(want, Some(2), "Great ending"),
                with(want, Some(2), ""),
            ),
            (
                serde_json::json!({"status": null}),
                with(None, Some(2), "Great ending"),
                with(None, Some(2), ""),
            ),
            (
                serde_json::json!({"rating": null}),
                with(None, None, "Great ending"),
                Note::default(),
            ),
        ] {
            bulk(&mut app, 1, &[1, 2], change.clone());
            assert_eq!(row_note(&app, 1), one, "{change}");
            assert_eq!(row_note(&app, 2), two, "{change}");
            assert_eq!(app.notes.value(), Some(&stored(&app, 1)), "{change}");
        }
        assert_eq!(stored(&app, 1).len(), 1, "emptied means deleted");
        assert!(app.errors.lines().is_empty());
    }

    /// A day that cannot be is refused, and the one that the game has stays.
    #[test]
    fn a_finish_day_is_from_1970_to_today() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        let today = local_day(now_secs());
        assert!(bulk(
            &mut app,
            1,
            &[1, 2],
            serde_json::json!({"status": "finished"})
        ));
        assert_eq!(row_note(&app, 2).finished_day(), Some(today));
        for day in [today.succ_opt().unwrap(), FIRST_DAY.pred_opt().unwrap()] {
            app.errors = Default::default();
            let change = serde_json::json!({"rating": 1, "finished_on": day.to_string()});
            assert!(!bulk(&mut app, 1, &[1], change));
            assert_eq!(
                app.errors.lines(),
                ["The finish date has to be from 1970-01-01 to today, so it was not saved"]
            );
            let note = row_note(&app, 1);
            assert_eq!((note.rating, note.finished_on), (None, Some(today)));
        }
        for day in [FIRST_DAY, today] {
            let change = serde_json::json!({"finished_on": day.to_string()});
            assert!(bulk(&mut app, 1, &[1], change));
            assert_eq!(row_note(&app, 1).finished_day(), Some(day));
        }
        assert!(bulk(
            &mut app,
            1,
            &[1],
            serde_json::json!({"finished_on": null})
        ));
        assert_eq!(row_note(&app, 1).finished_day(), None);
    }

    /// The edit window and the details panel send only the changed fields.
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
        want.text = "Play it again".into();
        assert_eq!(save(serde_json::json!({"text": "Play it again"})), want);
        want.status = Some(NoteStatus::Playing);
        assert_eq!(save(serde_json::json!({"status": "playing"})), want);
        want.text = String::new();
        assert_eq!(save(serde_json::json!({"text": null})), want);
        want.rating = None;
        assert_eq!(save(serde_json::json!({"rating": null})), want);
        assert_eq!(save(serde_json::json!({"status": null})), Note::default());
        assert!(
            stored(&app, 1).is_empty(),
            "the record is deleted when all three are emptied"
        );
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
        // Fails while writing the second game.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail BEFORE INSERT ON notes WHEN NEW.appid = 2
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
            )
            .unwrap();
        let before = stored(&app, 1);
        bulk(&mut app, 1, &[1, 2], serde_json::json!({"status": "want"}));
        assert!(app.errors.lines()[0].contains("disk full"));
        // A self rating out of range: nothing in the batch is saved, and it does not count as clearing.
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
        assert!(
            app.notes.value().unwrap().is_empty(),
            "the current account is unchanged"
        );
        assert!(stored(&app, 2).is_empty());
        let saved = stored(&app, 1);
        assert_eq!((saved[&1].rating, saved[&2].rating), (Some(1), Some(1)));
        assert_eq!(saved[&1].text, "Great ending");
        bulk(&mut app, 99, &[1], serde_json::json!({"rating": 1}));
        assert!(stored(&app, 99).is_empty(), "no such account");
        assert_eq!(app.errors.lines().len(), 1);
    }

    #[test]
    fn saved_notes_carry_the_current_time() {
        // Merging a backup keeps the newer time: with a wrong time, an old backup would overwrite later changes.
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

    /// The front end keeps the input or not based on ok.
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
                editor: None,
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
            assert_eq!(result.version, app.version, "the version still moves on");
            assert_eq!(app.errors.lines().len(), i + 1, "each reported once");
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
        app.notes = Source::failed("cannot read");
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
                app.errors.lines().iter().any(|l| l.contains("無法")), // cjk-ok: zh-TW wording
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
            // A form that gets around a literal comparison (`..`) must be refused too.
            std::fs::create_dir_all(&steam).unwrap();
            std::fs::create_dir_all(dir.join("other")).unwrap();
            let sneaky = dir.join("other").join("..").join("Steam").join("y.json");
            assert_eq!(
                app.export_notes(&sneaky, Some(&steam)),
                Err("不能匯出到 Steam 資料夾裡".to_string()) // cjk-ok: zh-TW wording
            );
            assert!(!steam.join("y.json").exists());
            // The App's own Steam folder is refused as well, whatever the caller passes.
            app.thumb_dirs.steam_root = Some(steam.clone());
            for other in [None, Some(dir.join("other"))] {
                let refused = app.export_notes(&steam.join("x.json"), other.as_deref());
                assert_eq!(refused, Err("不能匯出到 Steam 資料夾裡".to_string())); // cjk-ok: zh-TW wording
            }
            assert!(
                app.export_notes(&dir.join("other").join("x.json"), Some(&dir.join("other")))
                    .is_err(),
                "the caller's folder is refused too"
            );
            // The parent folder does not exist: no export.
            assert!(
                app.export_notes(&dir.join("nope").join("z.json"), Some(&steam))
                    .is_err()
            );
            let msg = app.export_notes(&file, Some(&steam)).unwrap();
            assert!(msg.contains("1 款"), "{msg}"); // cjk-ok: zh-TW wording
            app.save_note(1, 1, Note::default());
            let msg = app.import_notes(&file).unwrap();
            assert!(msg.contains("1 款"), "{msg}"); // cjk-ok: zh-TW wording
            assert_eq!(row_note(&app, 1), finished());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    thread_local! {
        /// All Steam folders of the user, for this test.
        pub(in crate::app) static FAKE_STEAM_FOLDERS: std::cell::RefCell<Vec<PathBuf>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(super) fn fake_steam_folders() -> Vec<PathBuf> {
        FAKE_STEAM_FOLDERS.with_borrow(Clone::clone)
    }

    /// Every Steam folder there is, not only the one the app reads: nothing is exported into it, by
    /// the app or by bnh, and no backup is read from it.
    #[test]
    fn all_steam_folders_are_refused() {
        let dir = TempDir::new("all-steam");
        let folders = ["one", "two"].map(|name| dir.0.join(name));
        for steam in &folders {
            std::fs::create_dir(steam).unwrap();
        }
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        assert!(app.save_note(1, 1, finished()));
        let records = dir.0.join("history.sqlite");
        app.history = History::open(&records, 5, std::sync::Arc::new(|| {})).0;
        let backup = dir.0.join("backup.json");
        app.export_backup(&backup, None).unwrap();
        FAKE_STEAM_FOLDERS.set(folders.to_vec());
        for steam in &folders {
            let refused = "Files cannot be exported into the Steam folder";
            let file = steam.join("a.json");
            assert_eq!(app.export_notes(&file, None).unwrap_err(), refused);
            assert_eq!(app.export_backup(&file, None).unwrap_err(), refused);
            assert_eq!(app.write_output(&file, Vec::new()).unwrap_err(), refused);
            assert_eq!(std::fs::read_dir(steam).unwrap().count(), 0);
            std::fs::copy(&backup, &file).unwrap();
            assert!(app.check_backup(&file, None).is_err());
        }
        assert!(app.check_backup(&backup, None).is_ok());
        app.export_notes(&dir.0.join("notes.json"), None).unwrap();
        FAKE_STEAM_FOLDERS.set(Vec::new());
    }

    /// A temporary folder for tests; removed when it leaves scope (on panic too).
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
            // Account 1 exports, then switches to account 2 without notes and exports to the same path again.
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
            assert!(err.contains("已存在"), "{err}"); // cjk-ok: zh-TW wording
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                first,
                "the first copy stays"
            );
            assert_eq!(dir.names(), ["notes.json"], "no temporary file is left");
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
                    None,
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
                "已匯出 0 款到 <0>", // cjk-ok: zh-TW wording
                "已匯出 1 款到 <1>", // cjk-ok: zh-TW wording
                "已匯出 2 款到 <2>", // cjk-ok: zh-TW wording
                "已匯入 0 款",       // cjk-ok: zh-TW wording
                "已匯入 1 款",       // cjk-ok: zh-TW wording
                "已匯入 2 款",       // cjk-ok: zh-TW wording
                "檔案已存在，沒有匯出，以免蓋掉原本的內容。請換一個檔名，例如 <free>", // cjk-ok: zh-TW wording
                "請輸入檔名",                  // cjk-ok: zh-TW wording
                "不能匯出到 Steam 資料夾裡",   // cjk-ok: zh-TW wording
                "自評不在 1–5 之間，沒有存檔", // cjk-ok: zh-TW wording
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
                "註記存檔失敗：no such table",               // cjk-ok: zh-TW wording
                "註記存檔失敗，2 款都沒有改：no such table", // cjk-ok: zh-TW wording
                "讀取註記失敗：no such table",               // cjk-ok: zh-TW wording
                "註記沒有讀到，無法存檔",                    // cjk-ok: zh-TW wording
                "註記沒有讀到，無法編輯",                    // cjk-ok: zh-TW wording
                "找不到資料夾 <folder>：",                   // cjk-ok: zh-TW wording
                "讀取匯入檔失敗：",                          // cjk-ok: zh-TW wording
                "註記檔無法開啟",                            // cjk-ok: zh-TW wording
                "註記檔無法開啟",                            // cjk-ok: zh-TW wording
                "沒有選帳號",                                // cjk-ok: zh-TW wording
                "沒有選帳號",                                // cjk-ok: zh-TW wording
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
