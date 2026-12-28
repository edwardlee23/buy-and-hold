//! Backup and restore: one file holds the notes, own tags, target prices, play queue, records and settings of every account.
//!
//! Restoring merges (except the settings) and deletes no existing record. See crate::backup for the format and checks. When both sides have the same entry:
//! - Notes and target prices keep the newer `updated_at`, the existing one when equal; play time keeps the larger number of minutes.
//! - The play queue of an account is one entry: the newer one replaces the whole other one, so two orders are never mixed.
//!   When the one here stays, the games that this restore makes finished or abandoned still leave it.
//! - The user's own tags are combined: one that was removed here but is in the backup comes back, as a deleted note does.
//! - Play time another computer read from its local file is no such entry: it is kept under that computer's id.
//! - Read days and prices are combined (union); for a price at the same time with different content the existing one stays.
//! - The settings are replaced as a whole by the backup.
//!
//! The three files share no transaction, so the whole backup is checked first and the current data saved aside; then the notes are merged (not committed yet),
//! the records merged and committed, the notes committed, and the settings replaced and saved, in that order. On a failure part way:
//! - Any step up to the records: everything goes back and the current data is unchanged.
//! - Committing the notes: only the records were merged; the notes and settings are unchanged.
//! - Saving the settings: everything was applied; saving is retried later.
//!
//! Restoring again gives the same result, so a second restore completes it.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::App;
use super::data::now_secs;
use super::format::format_date;
use super::notes::{default_path, export_file, free_path, in_steam};
use super::views::Unusable;
use crate::backup::Backup;
use crate::files;
use crate::i18n;
use crate::my_tags::{self, TagRow};
use crate::settings::{Settings, SettingsLoss};
use crate::t;
use crate::targets;
use crate::worker::Job;

/// Default path of a backup file, in the "Documents" folder.
pub fn default_backup_path() -> PathBuf {
    default_path("backup")
}

/// How many entries of a backup are new here, and how many replace an older one; both sides by key
/// with the time of the last change.
fn changes<K: Hash + Eq>(
    current: &HashMap<K, i64>,
    backup: impl Iterator<Item = (K, i64)>,
) -> (usize, usize) {
    let (mut added, mut replaced) = (0, 0);
    for (key, at) in backup {
        match current.get(&key) {
            None => added += 1,
            Some(here) if at > *here => replaced += 1,
            Some(_) => {}
        }
    }
    (added, replaced)
}

impl App {
    /// All current data; when one database cannot be read there is no backup, so it never looks complete while data is missing.
    pub(super) fn collect_backup(&self) -> Result<Backup, String> {
        let store = (self.note_store.as_ref()).ok_or_else(|| t!("notes.file_not_open"))?;
        Ok(Backup {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            created_at: now_secs(),
            notes: (store.all()).map_err(|e| t!("notes.not_read", error = e))?,
            my_tags: (store.all_tags()).map_err(|e| t!("notes.not_read", error = e))?,
            targets: (store.all_targets()).map_err(|e| t!("notes.not_read", error = e))?,
            queue: (store.all_queues()).map_err(|e| t!("notes.not_read", error = e))?,
            history: self.history.export()?,
            settings: self.settings.clone(),
        })
    }

    /// An error when the settings are only defaults because the user's could not be read at the
    /// start: a backup would look complete without them.
    pub(super) fn settings_are_the_users(&self) -> Result<(), String> {
        match &self.settings_loss {
            None | Some(SettingsLoss::Partial) => Ok(()),
            Some(SettingsLoss::Unread(None)) => Err(t!("backup.settings_unread")),
            Some(SettingsLoss::Unread(Some(original))) => Err(t!(
                "backup.settings_unread_saved",
                path = original.display()
            )),
            Some(SettingsLoss::Corrupt(original)) => {
                Err(t!("backup.settings_corrupt", path = original.display()))
            }
        }
    }

    /// Backs up all data to path; returns the result shown in the window.
    /// `installed_steam` is refused in addition to the App's own Steam folder.
    pub fn export_backup(
        &self,
        path: &Path,
        installed_steam: Option<&Path>,
    ) -> Result<String, String> {
        self.settings_are_the_users()?;
        let path_shown = path.display();
        let mut done = match &self.settings_loss {
            Some(SettingsLoss::Partial) => t!("backup.done_partly", path = path_shown),
            _ => t!("backup.done", path = path_shown),
        };
        export_file(path, &self.steam_roots(installed_steam), || {
            self.collect_backup()?.to_json()
        })?;
        if let Some(store) = &self.note_store {
            if let Ok(count @ 1..) = store.unknown_statuses() {
                done = t!("backup.without_statuses", result = done, count = count);
            }
            if let Ok(count @ 1..) = store.unknown_target_regions() {
                done = t!("backup.without_targets", result = done, count = count);
            }
        }
        Ok(done)
    }

    /// Checks a backup file and keeps it for the confirmation; returns a summary of its content, one item per line.
    /// `installed_steam` is refused in addition to the App's own Steam folder.
    pub fn check_backup(
        &mut self,
        path: &Path,
        installed_steam: Option<&Path>,
    ) -> Result<Vec<String>, String> {
        self.pending_restore = None;
        let target =
            std::fs::canonicalize(path).map_err(|e| t!("restore.file_not_found", error = e))?;
        if in_steam(path, &target, &self.steam_roots(installed_steam)) {
            return Err(t!("restore.from_steam"));
        }
        let json = std::fs::read(&target).map_err(|e| t!("restore.file_unreadable", error = e))?;
        let backup = Backup::parse(&json)?;
        let summary = self.summary(&backup)?;
        self.pending_restore = Some(backup);
        Ok(summary)
    }

    fn summary(&self, b: &Backup) -> Result<Vec<String>, String> {
        let store = (self.note_store.as_ref()).ok_or_else(|| t!("notes.file_not_open"))?;
        let current: HashMap<_, _> = store
            .all()
            .map_err(|e| t!("notes.not_read", error = e))?
            .into_iter()
            .map(|n| ((n.account, n.appid), n.updated_at))
            .collect();
        let (added, replaced) = changes(
            &current,
            (b.notes.iter()).map(|n| ((n.account, n.appid), n.updated_at)),
        );
        let current: HashMap<_, _> = store
            .all_targets()
            .map_err(|e| t!("notes.not_read", error = e))?
            .into_iter()
            .map(|t| ((t.account, t.appid, t.region), t.updated_at))
            .collect();
        let (targets_added, targets_replaced) = changes(
            &current,
            (b.targets.iter()).map(|t| ((t.account, t.appid, t.region), t.updated_at)),
        );
        let queues = store
            .all_queues()
            .map_err(|e| t!("notes.not_read", error = e))?;
        // A newer queue takes the place of the whole one here.
        let queue_replaced: usize = (queues.iter())
            .filter(|here| {
                (b.queue.iter())
                    .any(|q| q.account == here.account && q.updated_at > here.updated_at)
            })
            .map(|here| here.games.len())
            .sum();
        let tag = |t: &TagRow| (t.account, t.appid, my_tags::key(&t.name));
        let tags = store
            .all_tags()
            .map_err(|e| t!("notes.not_read", error = e))?;
        let tags: HashSet<_> = tags.iter().map(tag).collect();
        let tags_added = (b.my_tags.iter())
            .filter(|t| !tags.contains(&tag(t)))
            .count();
        let accounts: HashSet<u32> = (b.notes.iter().map(|n| n.account))
            .chain(b.my_tags.iter().map(|t| t.account))
            .chain(b.targets.iter().map(|t| t.account))
            .chain(b.queue.iter().map(|q| q.account))
            .chain(b.history.playtime.iter().map(|p| p.account))
            .chain(b.history.reads.iter().map(|r| r.account))
            .collect();
        Ok(vec![
            t!(
                "restore.summary.date",
                date = format_date(b.created_at),
                version = b.app_version
            ),
            t!("restore.summary.accounts", number = accounts.len()),
            t!(
                "restore.summary.notes",
                count = b.notes.len(),
                added = added,
                replaced = replaced
            ),
            t!(
                "restore.summary.my_tags",
                number = b.my_tags.len(),
                added = tags_added
            ),
            t!(
                "restore.summary.targets",
                number = b.targets.len(),
                added = targets_added,
                replaced = targets_replaced
            ),
            t!(
                "restore.summary.queue",
                number = b.queue.iter().map(|q| q.games.len()).sum::<usize>(),
                replaced = queue_replaced
            ),
            t!(
                "restore.summary.play_records",
                number = b.history.playtime.len()
            ),
            t!(
                "restore.summary.price_records",
                number = b.history.prices.len()
            ),
            t!("restore.summary.settings", count = b.settings.views.len()),
        ])
    }

    /// Restores the backup just checked; first saves the current data aside, then writes in order. Returns the result shown in the window.
    pub fn restore_backup(&mut self) -> Result<String, String> {
        self.writable()?;
        let backup = self
            .pending_restore
            .take()
            .ok_or_else(|| t!("restore.check_first"))?;
        let saved = self
            .save_before_restore()
            .map_err(|e| t!("restore.current_not_saved", error = e))?;
        let saved = saved.display();
        self.merge_databases(&backup)
            .map_err(|e| t!("restore.failed", problem = e, path = saved))?;
        // This can change the language, so the result is put into words afterwards.
        self.replace_settings(backup.settings);
        let problem = self.restored_choice_problem();
        Ok(match (&self.save_error, problem) {
            (None, None) => t!("restore.done", path = saved),
            (None, Some(p)) => t!("restore.done_with_problem", problem = p, path = saved),
            (Some(_), None) => t!("restore.settings_not_saved", path = saved),
            (Some(_), Some(p)) => t!(
                "restore.settings_not_saved_with_problem",
                problem = p,
                path = saved
            ),
        })
    }

    /// Writes the current data as a backup file in the program's folder; it is never deleted automatically.
    fn save_before_restore(&self) -> Result<PathBuf, String> {
        let json = self.collect_backup()?.to_json()?;
        let now = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let name = format!("before-restore-{now}.json");
        let path = free_path(&self.paths.settings.with_file_name(name));
        files::create(&path, |f| f.write_all(json.as_bytes())).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// Merges the notes and the records. The two files share no transaction, so the notes are committed only after the records succeed.
    fn merge_databases(&mut self, backup: &Backup) -> Result<(), String> {
        let unchanged = |e: String| t!("restore.nothing_changed", error = e);
        let store = (self.note_store.as_mut()).ok_or_else(|| t!("notes.file_not_open"))?;
        let notes = store
            .merge(&backup.notes, &backup.my_tags, &backup.queue)
            .and_then(|tx| {
                targets::merge(&tx, &backup.targets)?;
                Ok(tx)
            })
            .map_err(|e| unchanged(t!("restore.notes_not_merged", error = e)))?;
        self.history
            .merge(backup.history.clone())
            .map_err(unchanged)?;
        if let Err(e) = notes.commit() {
            self.rebuild_all(false);
            return Err(t!("restore.only_records", error = e));
        }
        self.undo.clear();
        Ok(())
    }

    /// Explains, only once, that the collection selected in the restored settings cannot be used and "all collections" shows instead.
    /// While the collections are not read and it is unknown whether it can be used, say nothing yet; look again at the next tick.
    pub(super) fn restored_choice_problem(&mut self) -> Option<String> {
        let choice = self.restored_choice.take()?;
        if self.settings.collection == choice {
            if self.collections.value().is_none() {
                self.restored_choice = Some(choice);
            }
            return None;
        }
        // The user may also have selected it.
        self.is_unusable(&choice)
            .then(|| match self.unusable_reason(&choice) {
                Unusable::NeedsKey => t!("restore.needs_key"),
                Unusable::Unsupported(conditions) => {
                    t!("restore.collection_unsupported", conditions = conditions)
                }
                Unusable::Gone => t!("restore.collection_gone"),
            })
    }

    /// Switches to the settings in the backup and loads again; when the backup's account is not on this computer, the current account stays.
    /// While the account list is not read it is unknown whether the account is there, so follow the backup; accounts_loaded decides once it is read.
    fn replace_settings(&mut self, settings: Settings) {
        let current = self.settings.account_id;
        // When this computer last checked for updates is not a choice the backup carries.
        let last_check = self.settings.update.last_check;
        self.settings = settings;
        self.settings.update.last_check = last_check;
        let before = i18n::lang();
        i18n::apply(self.settings.language);
        self.settings_loss = None;
        self.retry_automatic_backup();
        self.restored_choice = Some(self.settings.collection.clone());
        let listed = !self.accounts.is_empty();
        let usable = self
            .settings
            .account_id
            .is_some_and(|id| !listed || self.accounts.iter().any(|a| a.account_id == id));
        if !usable {
            self.settings.account_id = current;
        }
        if listed && self.settings.account_id != current {
            self.load_account();
            // A reason such as a missing key is known without waiting for the collections.
            self.fix_choice();
        } else {
            self.load_notes();
            self.fix_choice();
            self.request_friends(false);
            self.rebuild_all(true);
        }
        if i18n::lang() != before {
            self.language_changed();
        }
        let s = &self.settings;
        if (s.views.iter().map(|v| &v.filter))
            .chain([&s.filter])
            .any(|f| !f.legacy_tags.is_empty())
        {
            self.send(Job::TagNames(i18n::lang()));
        }
        self.save_now();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::Receiver;

    use rusqlite::Connection;

    use super::super::test_app::{add_collection, app, col, refreshed};
    use super::*;
    use crate::cache::Source as CacheSource;
    use crate::days::local_day;
    use crate::fetch::parse::WishlistItem;
    use crate::history::{History, Period, PlaySource, Total};
    use crate::i18n::{Lang, LangChoice, with_lang};
    use crate::model::Price;
    use crate::notes::{Note, NoteChange, NoteStatus, NotesStore};
    use crate::region::Region;
    use crate::settings::{CollectionChoice, backup_path, load_settings, load_settings_report};
    use crate::state::{Reason, Source};
    use crate::steam::appinfo::AppMeta;
    use crate::steam::collections::Unsupported;
    use crate::steam::loader::Loader;
    use crate::steam::paths::Account;
    use crate::system::hold_for_test;

    /// Once added to the notes database, inserting a note fails only on commit (a deferred foreign key).
    const COMMIT_FAILS: &str = "CREATE TABLE parent (id INTEGER PRIMARY KEY);
        CREATE TABLE child (id INTEGER REFERENCES parent DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER no AFTER INSERT ON notes BEGIN INSERT INTO child VALUES (1); END";

    /// One computer: its data is in its own temporary folder; removed when it leaves scope.
    pub(in crate::app) struct Pc {
        pub app: App,
        jobs: Receiver<Job>,
        dir: PathBuf,
    }

    impl Pc {
        pub fn new(tag: &str) -> Pc {
            Pc::with_id(tag, None)
        }

        /// The computer of pc once more, with its id and no data.
        fn again(tag: &str, pc: &Pc) -> Pc {
            let id = std::fs::read_to_string(pc.file("computer-id")).unwrap();
            Pc::with_id(tag, Some(&id))
        }

        fn with_id(tag: &str, id: Option<&str>) -> Pc {
            let dir = std::env::temp_dir().join(format!("scs-backup-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(id) = id {
                std::fs::write(dir.join("computer-id"), id).unwrap();
            }
            let (mut app, jobs, _ev) = app();
            app.paths.settings = dir.join("settings.json");
            app.note_store = Some(NotesStore::open(&dir.join("notes.sqlite")).unwrap());
            let (history, problems) =
                History::open(&dir.join("history.sqlite"), 5, Arc::new(|| {}));
            assert!(problems.is_empty(), "{problems:?}");
            app.history = history;
            app.load_notes();
            app.save_now();
            Pc { app, jobs, dir }
        }

        pub fn file(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }

        pub fn note(&mut self, account: u32, appid: u32, text: &str, at: i64) {
            let note = Note {
                text: text.into(),
                ..Note::default()
            };
            let store = self.app.note_store.as_mut().unwrap();
            store.set(account, appid, &note, at).unwrap();
        }

        fn tag(&mut self, account: u32, ids: &[u32], name: &str) {
            let change = NoteChange {
                add_tags: vec![name.into()],
                ..NoteChange::default()
            };
            let store = self.app.note_store.as_mut().unwrap();
            store.change(account, ids, &change, 100).unwrap();
            self.app.load_notes();
        }

        fn play(&mut self, account: u32, day: &str, minutes: u32) {
            let total = Total {
                appid: 1,
                minutes,
                last_played: None,
            };
            let day = day.parse().unwrap();
            self.app
                .history
                .record_play(account, PlaySource::Local, [total], day);
        }

        fn price(&mut self, at: i64, final_cents: u64) {
            let price = Price {
                region: Region::Tw,
                original_cents: 1000,
                final_cents,
                discount_pct: 0,
                updated: Some(at),
            };
            self.app.history.record_prices([(1, price)], at);
        }

        /// A backup of this computer, saved as name.
        pub fn back_up(&self, name: &str) -> PathBuf {
            let path = self.file(name);
            self.app.export_backup(&path, None).unwrap();
            path
        }

        pub fn restore(&mut self, path: &Path) -> Result<String, String> {
            self.app.check_backup(path, None)?;
            self.app.restore_backup()
        }

        /// The files saved aside automatically before restoring.
        fn saved(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().contains("before-restore-"))
                .collect()
        }

        /// Everything in the three files (without the backup time).
        pub fn content(&self) -> serde_json::Value {
            let mut b = self.app.collect_backup().unwrap();
            b.created_at = 0;
            b.settings = load_settings(&self.app.paths.settings);
            serde_json::from_str(&b.to_json().unwrap()).unwrap()
        }

        /// Adds something to the database through another connection that makes writes fail.
        pub fn sabotage(&self, db: &str, sql: &str) {
            let conn = Connection::open(self.file(db)).unwrap();
            conn.execute_batch(sql).unwrap();
        }
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            self.app.note_store = None;
            self.app.history.close();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A computer with data for two accounts, whose clock was ahead on one day.
    pub(in crate::app) fn used(tag: &str) -> Pc {
        let mut pc = Pc::new(tag);
        pc.note(1, 1, "  Great ending \u{e9}\u{2713}\nsecond line ", 100);
        pc.app.save_note(
            1,
            2,
            Note {
                status: Some(NoteStatus::Want),
                rating: Some(5),
                ..Note::default()
            },
        );
        pc.note(2, 1, "Another account", 100);
        pc.tag(1, &[1, 2], "Short");
        pc.tag(2, &[1], "Deck");
        pc.play(1, "2026-12-01", 100);
        pc.play(1, "2027-12-16", 110);
        pc.play(2, "2026-12-02", 50);
        pc.play(1, "2026-12-10", 160);
        pc.price(1_700_000_000, 1000);
        pc.price(1_700_100_000, 500);
        let view = pc.app.settings.snapshot("My view");
        pc.app.settings.views.push(view);
        pc.app.settings.filter.unplayed_only = true;
        pc.app.save_now();
        pc
    }

    #[test]
    fn restoring_into_an_empty_folder_gives_back_everything() {
        with_lang(Lang::ZhTw, || {
            let old = used("full-old");
            let file = old.back_up("backup.json");
            let mut new = Pc::new("full-new");
            let summary = new.app.check_backup(&file, None).unwrap();
            for want in [
                "帳號：2 個",                         // cjk-ok: zh-TW wording
                "註記：3 款（新增 3 款，覆寫 0 款）", // cjk-ok: zh-TW wording
                "自訂標籤：3 筆（新增 3 筆）",        // cjk-ok: zh-TW wording
                "遊玩紀錄：4 筆",                     // cjk-ok: zh-TW wording
                "價格紀錄：2 筆",                     // cjk-ok: zh-TW wording
                "含 1 個檢視",                        // cjk-ok: zh-TW wording
            ] {
                assert!(summary.iter().any(|l| l.contains(want)), "{summary:?}");
            }
            assert_eq!(new.saved().len(), 0, "checking writes nothing");
            let msg = new.app.restore_backup().unwrap();
            assert_eq!(new.content(), old.content());
            assert!(msg.contains(&new.saved()[0].display().to_string()), "{msg}");
            // What is in memory was replaced too.
            assert!(new.app.settings.filter.unplayed_only);
            assert_eq!(
                new.app.note_of(1).text,
                "  Great ending \u{e9}\u{2713}\nsecond line "
            );
            assert_eq!(new.app.my_tags_of(2), ["Short"], "of account 1");
            let store = new.app.note_store.as_ref().unwrap();
            assert_eq!(store.tags(2).unwrap(), [(1, vec!["Deck".into()])].into());
            assert!(new.app.play_log().unwrap().since().is_some());
            let lowest = Price {
                region: Region::Tw,
                original_cents: 1000,
                final_cents: 500,
                discount_pct: 0,
                updated: Some(1_700_100_000),
            };
            assert!(new.app.history.price_trend(1, &lowest).unwrap().at_low);

            new.restore(&file).unwrap();
            assert_eq!(
                new.content(),
                old.content(),
                "restoring again changes nothing"
            );
            assert!(
                new.app.restore_backup().is_err(),
                "each restore needs a check first"
            );
        });
    }

    /// With the day a game was finished, also the one that is kept for later; an older backup has
    /// none.
    #[test]
    fn finish_days_are_restored() {
        let mut old = Pc::new("finished-old");
        let day: chrono::NaiveDate = "2020-02-29".parse().unwrap();
        for (appid, status) in [(1, Some(NoteStatus::Finished)), (2, None)] {
            let note = Note {
                status,
                finished_on: Some(day),
                ..Note::default()
            };
            assert!(old.app.save_note(1, appid, note));
        }
        let file = old.back_up("backup.json");
        let mut new = Pc::new("finished-new");
        new.restore(&file).unwrap();
        assert_eq!(new.content(), old.content());
        assert_eq!(new.app.note_of(1).finished_day(), Some(day));
        let status = NoteChange {
            status: Some(Some(NoteStatus::Finished)),
            ..NoteChange::default()
        };
        assert!(new.app.change_notes(1, &[2], status, None));
        assert_eq!(new.app.note_of(2).finished_day(), Some(day));
        let text = std::fs::read_to_string(&file).unwrap();
        let older = new.file("older.json");
        std::fs::write(&older, text.replace("\"finished_on\":\"2020-02-29\",", "")).unwrap();
        // Its second note is empty without the day, which no version writes.
        let empty = r#",{"account":1,"appid":2,"status":null"#;
        let text = std::fs::read_to_string(&older).unwrap();
        let start = text.find(empty).unwrap();
        let end = start + text[start..].find('}').unwrap() + 1;
        std::fs::write(&older, [&text[..start], &text[end..]].concat()).unwrap();
        let mut newest = Pc::new("finished-newest");
        newest.restore(&older).unwrap();
        let note = newest.app.note_of(1);
        assert_eq!(
            (note.status, note.finished_on),
            (Some(NoteStatus::Finished), None)
        );
    }

    /// The tags of both are there afterwards, whichever is restored into which. One that was removed
    /// here comes back, as a deleted note does.
    #[test]
    fn own_tags_are_combined_in_both_directions() {
        let mut a = Pc::new("tags-a");
        let mut b = Pc::new("tags-b");
        a.tag(1, &[1], "Short");
        a.tag(1, &[1], "removed");
        b.tag(1, &[1, 2], "SHORT");
        b.tag(1, &[2], "Deck");
        // An account with tags only counts as one of the backup's.
        b.tag(2, &[1], "other");
        let (from_a, from_b) = (a.back_up("backup.json"), b.back_up("backup.json"));
        let store = a.app.note_store.as_mut().unwrap();
        store.delete_tag(1, "removed").unwrap();
        let summary = a.app.check_backup(&from_b, None).unwrap();
        assert!(summary.contains(&"Accounts: 2".to_string()), "{summary:?}");
        assert!(
            summary.contains(&"My tags: 4 (3 new)".to_string()),
            "{summary:?}"
        );
        a.app.restore_backup().unwrap();
        a.restore(&from_a).unwrap();
        b.restore(&from_a).unwrap();
        for (pc, spelling) in [(&a, "Short"), (&b, "SHORT")] {
            assert_eq!(pc.app.my_tags_of(1), ["removed", spelling]);
            assert_eq!(pc.app.my_tags_of(2), ["Deck", spelling]);
            let store = pc.app.note_store.as_ref().unwrap();
            assert_eq!(store.tags(2).unwrap()[&1], ["other"]);
        }
    }

    /// The newer target of a game in a region wins, whichever side has it, and one that was cleared
    /// here comes back, as a deleted note does. A failed restore changes none.
    #[test]
    fn targets_are_merged_by_time_and_survive_a_new_computer() {
        use Region::{Tw, Us};
        let set = |pc: &mut Pc, account, appid, region, cents, at| {
            let store = pc.app.note_store.as_mut().unwrap();
            store.set_target(account, appid, region, cents, at).unwrap();
        };
        let cents = |pc: &Pc| -> Vec<(u32, u32, Region, u32)> {
            let store = pc.app.note_store.as_ref().unwrap();
            (store.all_targets().unwrap().into_iter())
                .map(|t| (t.account, t.appid, t.region, t.cents))
                .collect()
        };
        let mut old = Pc::new("targets-old");
        for (appid, at) in [(1, 9), (2, 5), (3, 1)] {
            set(&mut old, 1, appid, Tw, Some(100), at);
        }
        set(&mut old, 1, 1, Us, Some(300), 1);
        set(&mut old, 2, 1, Tw, Some(400), 1);
        let file = old.back_up("backup.json");

        let mut empty = Pc::new("targets-empty");
        empty.restore(&file).unwrap();
        assert_eq!(empty.content(), old.content());
        assert_eq!(empty.app.targets.len(), 4, "shown at once");

        let mut new = Pc::new("targets-new");
        for appid in [1, 2, 3] {
            set(&mut new, 1, appid, Tw, Some(200), 5);
        }
        set(&mut new, 1, 1, Us, Some(5), 7);
        set(&mut new, 1, 1, Us, None, 8);
        let before = cents(&new);
        let summary = new.app.check_backup(&file, None).unwrap();
        for line in ["Accounts: 2", "Target prices: 5 (2 new, 1 overwritten)"] {
            assert!(summary.contains(&line.to_string()), "{summary:?}");
        }
        new.sabotage(
            "notes.sqlite",
            "CREATE TRIGGER t BEFORE INSERT ON price_targets WHEN NEW.accountid = 2
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        );
        assert!(new.app.restore_backup().unwrap_err().contains("disk full"));
        assert_eq!(cents(&new), before);
        new.sabotage("notes.sqlite", "DROP TRIGGER t");
        for _ in 0..2 {
            new.restore(&file).unwrap();
            assert_eq!(
                cents(&new),
                [
                    (1, 1, Tw, 100),
                    (1, 1, Us, 300),
                    (1, 2, Tw, 200),
                    (1, 3, Tw, 200),
                    (2, 1, Tw, 400),
                ]
            );
        }
    }

    /// The newer queue of an account wins as a whole, whichever side has it. A failed restore
    /// changes none.
    #[test]
    fn the_newer_queue_of_an_account_is_restored_whole() {
        use crate::queue::QueueChange;
        let add = |pc: &mut Pc, account, games: &[u32], at| {
            let store = pc.app.note_store.as_mut().unwrap();
            let change = QueueChange::Add(games.to_vec());
            store.change_queue(account, &change, at).unwrap();
        };
        let queues = |pc: &Pc| {
            let store = pc.app.note_store.as_ref().unwrap();
            [1, 2, 3].map(|account| store.queue(account).unwrap())
        };
        let mut old = Pc::new("queue-old");
        add(&mut old, 1, &[3, 1], 5);
        add(&mut old, 2, &[4, 5], 5);
        add(&mut old, 3, &[6], 1);
        let file = old.back_up("backup.json");

        let mut empty = Pc::new("queue-empty");
        empty.restore(&file).unwrap();
        assert_eq!(empty.content(), old.content());
        assert_eq!(empty.app.queue, [(3, 1), (1, 2)].into(), "shown at once");

        let mut new = Pc::new("queue-new");
        add(&mut new, 1, &[1, 2, 8], 4);
        add(&mut new, 2, &[9], 6);
        let before = queues(&new);
        let summary = new.app.check_backup(&file, None).unwrap();
        for line in ["Accounts: 3", "Games in the queue: 5 (3 overwritten)"] {
            assert!(summary.contains(&line.to_string()), "{summary:?}");
        }
        new.sabotage(
            "notes.sqlite",
            "CREATE TRIGGER t BEFORE INSERT ON queue WHEN NEW.accountid = 3
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        );
        assert!(new.app.restore_backup().unwrap_err().contains("disk full"));
        assert_eq!(queues(&new), before);
        new.sabotage("notes.sqlite", "DROP TRIGGER t");
        for _ in 0..2 {
            new.restore(&file).unwrap();
            assert_eq!(queues(&new), [vec![3, 1], vec![9], vec![6]]);
        }
    }

    /// Only what the restore made finished or abandoned leaves the queue that stays, which counts
    /// as edited when the user last did it. A newer queue is taken as it is.
    #[test]
    fn games_a_restore_finishes_leave_the_queue_here() {
        use crate::queue::QueueChange;
        let set = |pc: &mut Pc, account, appid, status, at| {
            let note = Note {
                status: Some(status),
                ..Note::default()
            };
            let store = pc.app.note_store.as_mut().unwrap();
            store.set(account, appid, &note, at).unwrap();
        };
        let add = |pc: &mut Pc, account, games: &[u32], at| {
            let store = pc.app.note_store.as_mut().unwrap();
            let change = QueueChange::Add(games.to_vec());
            store.change_queue(account, &change, at).unwrap();
        };
        let (done, given_up) = (NoteStatus::Finished, NoteStatus::Abandoned);
        let mut other = Pc::new("queue-done-other");
        set(&mut other, 1, 1, done, 200);
        set(&mut other, 1, 2, NoteStatus::Playing, 200);
        set(&mut other, 1, 3, done, 200);
        set(&mut other, 1, 4, done, 50);
        set(&mut other, 2, 5, given_up, 200);
        add(&mut other, 2, &[5, 6], 50);
        set(&mut other, 3, 8, done, 200);
        add(&mut other, 3, &[8, 9], 300);
        let file = other.back_up("backup.json");

        let mut here = Pc::new("queue-done-here");
        // Queued to be played again.
        set(&mut here, 1, 3, done, 90);
        // Newer than in the backup.
        set(&mut here, 1, 4, NoteStatus::Playing, 90);
        add(&mut here, 1, &[1, 2, 3, 4], 100);
        add(&mut here, 2, &[5], 100);
        add(&mut here, 3, &[8], 100);
        here.restore(&file).unwrap();
        let store = here.app.note_store.as_ref().unwrap();
        let queues: Vec<_> = (store.all_queues().unwrap().into_iter())
            .map(|q| (q.account, q.games, q.updated_at))
            .collect();
        assert_eq!(queues, [(1, vec![2, 3, 4], 100), (3, vec![8, 9], 300)]);
        assert_eq!(here.app.queue, [(2, 1), (3, 2), (4, 3)].into(), "shown");
    }

    /// Time of game 1 in the last 30 days as the column shows it, which the statistics repeat.
    fn recent(pc: &Pc) -> u32 {
        let today = "2026-12-16".parse().unwrap();
        let log = pc.app.history.play(1).unwrap();
        let recent = log.recent(1, today).unwrap();
        let stats = log.stats(Period::Days30, today);
        let games: Vec<_> = stats.games.iter().map(|g| g.1.minutes).collect();
        let bars: u32 = stats.bars.iter().map(|b| b.gain.minutes).sum();
        assert_eq!(games.iter().sum::<u32>(), recent.minutes);
        assert_eq!(bars, recent.minutes);
        recent.minutes
    }

    /// The totals of two computers have nothing to do with each other: the difference between them
    /// was not played.
    #[test]
    fn a_backup_from_another_computer_adds_no_time_that_was_not_played() {
        let mut a = Pc::new("computers-a");
        a.play(1, "2026-12-01", 100);
        a.play(1, "2026-12-10", 160);
        let mut b = Pc::new("computers-b");
        b.play(1, "2026-12-05", 5000);
        assert_eq!(recent(&a), 60);
        a.restore(&b.back_up("backup.json")).unwrap();
        assert_eq!(recent(&a), 60);
    }

    /// The old computer's larger total does not hide what is played on the new one, whether the
    /// backup is restored before or after the new one was read for the first time.
    #[test]
    fn a_backup_from_another_computer_hides_no_new_time() {
        // 0 as the first total: the old computer has counted all the minutes the new one is at.
        for (i, first) in [5100, 0].into_iter().enumerate() {
            let mut old = Pc::new(&format!("computers-old-{i}"));
            old.play(1, "2026-12-01", first);
            old.play(1, "2026-12-10", 5160);
            let file = old.back_up("backup.json");
            for before in [false, true] {
                let mut new = Pc::new(&format!("computers-new-{i}-{before}"));
                if before {
                    new.restore(&file).unwrap();
                }
                new.play(1, "2026-12-11", 0);
                if !before {
                    new.restore(&file).unwrap();
                }
                new.play(1, "2026-12-12", 300);
                new.play(1, "2026-12-13", 600);
                assert_eq!(recent(&new), 5160 - first + 600);
            }
        }
    }

    /// The backup in file as version 2 of the format has it, made at created_at.
    fn as_version_2(file: &Path, created_at: i64) {
        let text = std::fs::read_to_string(file).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v["version"] = 2.into();
        v["created_at"] = created_at.into();
        for part in ["playtime", "reads"] {
            for row in v["data"][part].as_array_mut().unwrap() {
                row.as_object_mut().unwrap().remove("computer").unwrap();
            }
        }
        std::fs::write(file, v.to_string()).unwrap();
    }

    /// The records were lost, and the app has recorded since: the time in between counts, as the
    /// backup is known to be from this computer.
    #[test]
    fn a_backup_from_this_computer_goes_on_where_it_ended() {
        let mut old = Pc::new("same-old");
        old.play(1, "2026-12-01", 100);
        old.play(1, "2026-12-10", 160);
        let mut new = Pc::again("same-new", &old);
        new.play(1, "2026-12-12", 300);
        new.restore(&old.back_up("backup.json")).unwrap();
        assert_eq!(recent(&new), 200);
        new.play(1, "2026-12-13", 330);
        assert_eq!(recent(&new), 230);
    }

    /// A version 2 backup does not say which computer it is from. Where it was made, its records
    /// are there already and count once, also when the total was once reset. Elsewhere they are
    /// another computer's, and each such backup is one of its own.
    #[test]
    fn version_2_backups_invent_and_hide_nothing() {
        let mut pc = Pc::new("v2-pc");
        for (day, minutes) in [("2026-12-01", 500), ("2026-12-02", 20), ("2026-12-05", 560)] {
            pc.play(1, day, minutes);
        }
        let own = pc.back_up("own.json");
        as_version_2(&own, 1);
        pc.play(1, "2026-12-10", 600);
        assert_eq!(recent(&pc), 100);
        pc.restore(&own).unwrap();
        assert_eq!(recent(&pc), 100);

        let mut other = Pc::new("v2-other");
        other.play(1, "2026-12-03", 5000);
        other.play(1, "2026-12-04", 5007);
        let from_other = other.back_up("other.json");
        as_version_2(&from_other, 2);
        pc.restore(&from_other).unwrap();
        assert_eq!(recent(&pc), 107);
        let after = pc.content();
        pc.restore(&own).unwrap();
        pc.restore(&from_other).unwrap();
        assert_eq!(pc.content(), after, "restoring again changes nothing");
        // The same records once more, with the id of the other computer this time.
        pc.restore(&other.back_up("later.json")).unwrap();
        assert_eq!(recent(&pc), 107);
        pc.play(1, "2026-12-11", 610);
        assert_eq!(recent(&pc), 117);
    }

    #[test]
    fn default_path_names_a_backup_file() {
        let path = default_backup_path();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("buy-and-hold-backup-"), "{name}");
        assert!(name.ends_with(".json"), "{name}");
    }

    #[test]
    fn the_language_is_restored_and_applied() {
        let mut old = Pc::new("language-old");
        let mut new = Pc::new("language-new");
        let german = LangChoice::Fixed(Lang::De);
        old.app.settings.language = german;
        let file = old.back_up("backup.json");
        assert_eq!(i18n::lang(), Lang::En);
        let tagged = AppMeta {
            store_tags: vec![7],
            ..AppMeta::EMPTY
        };
        new.app.app_meta = Source::Ready([(1, tagged)].into());
        new.app.rebuild_all(false);
        assert_eq!(new.app.all_tags[0].name, "Tag #7");
        let msg = new.restore(&file).unwrap();
        let start = "Wiederhergestellt. Die vorherigen Daten sind in ";
        assert!(msg.starts_with(start), "all in the new language: {msg}");
        assert_eq!(i18n::lang(), Lang::De);
        assert_eq!(new.app.all_tags[0].name, "Tag Nr. 7", "rows are rebuilt");
        let jobs: Vec<Job> = new.jobs.try_iter().collect();
        let asked = |job: fn(&Job) -> bool| jobs.iter().any(job);
        assert!(asked(|j| matches!(j, Job::TagNames(Lang::De))));
        assert!(asked(|j| matches!(j, Job::Refresh(Lang::De, _))));
        assert_eq!(new.app.thumbs.version(1), 1, "the covers too");
        assert_eq!(new.app.settings.language, german);
        assert_eq!(load_settings(&new.app.paths.settings).language, german);
    }

    #[test]
    fn a_restore_keeps_when_this_computer_last_checked_for_updates() {
        let mut old = Pc::new("update-old");
        let mut new = Pc::new("update-new");
        old.app.settings.update.auto_check = false;
        old.app.settings.update.skipped = Some("1.1.0".into());
        old.app.settings.update.last_check = Some(2_000);
        let file = old.back_up("backup.json");
        new.app.settings.update.last_check = Some(1_000);
        new.restore(&file).unwrap();
        let update = &new.app.settings.update;
        assert!(!update.auto_check, "a choice, restored");
        assert_eq!(
            update.skipped.as_deref(),
            Some("1.1.0"),
            "a choice, restored"
        );
        assert_eq!(update.last_check, Some(1_000), "this computer's, kept");
        let saved = load_settings(&new.app.paths.settings).update;
        assert_eq!(saved.last_check, Some(1_000));
    }

    #[test]
    fn merging_keeps_what_both_sides_have() {
        with_lang(Lang::ZhTw, || {
            let mut old = Pc::new("merge-old");
            let mut new = Pc::again("merge-new", &old);
            // Notes: older, newer, same time, only on one side.
            for (pc, text, times) in [
                (&mut old, "backup", [1, 9, 5]),
                (&mut new, "current", [2, 8, 5]),
            ] {
                for (appid, at) in (1..).zip(times) {
                    pc.note(1, appid, text, at);
                }
                // Two games are newer, so the summary's count shows the direction of the comparison.
                pc.note(1, 6, text, times[1]);
            }
            old.note(1, 4, "backup", 1);
            new.note(1, 5, "current", 1);
            old.play(1, "2026-12-01", 100);
            old.play(1, "2026-12-05", 130);
            old.play(1, "2026-12-10", 190);
            old.play(1, "2026-12-20", 300);
            old.play(2, "2026-12-03", 7);
            new.play(1, "2026-12-05", 120);
            new.play(1, "2026-12-10", 200);
            old.price(1000, 1000);
            old.price(2000, 300);
            new.price(2000, 800);
            new.price(3000, 900);
            old.app.settings.filter.unplayed_only = true;
            let file = old.back_up("backup.json");
            new.app.settings.sort.clear();

            let summary = new.app.check_backup(&file, None).unwrap();
            assert!(
                summary[2].contains("5 款（新增 1 款，覆寫 2 款）"), // cjk-ok: zh-TW wording
                "{summary:?}"
            );
            new.app.restore_backup().unwrap();
            let after = new.content();
            let data = &after["data"];
            let list = |part: &str, f: fn(&serde_json::Value) -> String| -> Vec<String> {
                data[part].as_array().unwrap().iter().map(f).collect()
            };
            assert_eq!(
                list("notes", |n| format!("{}{}", n["appid"], n["note"])),
                [
                    "1\"current\"",
                    "2\"backup\"",
                    "3\"current\"",
                    "4\"backup\"",
                    "5\"current\"",
                    "6\"backup\""
                ]
            );
            assert_eq!(
                list("playtime", |p| format!(
                    "{} {} {}",
                    p["account"], p["day"], p["minutes"]
                )),
                [
                    "1 \"2026-12-01\" 100",
                    "1 \"2026-12-05\" 130",
                    "1 \"2026-12-10\" 200",
                    "1 \"2026-12-20\" 300",
                    "2 \"2026-12-03\" 7",
                ]
            );
            assert_eq!(
                list("reads", |r| format!("{} {}", r["account"], r["day"])),
                [
                    "1 \"2026-12-01\"",
                    "1 \"2026-12-20\"",
                    "2 \"2026-12-03\"",
                    "1 \"2026-12-05\"",
                    "1 \"2026-12-10\"",
                ],
                "the current last read is still the last record"
            );
            assert_eq!(
                list("prices", |p| format!("{} {}", p["at"], p["final_cents"])),
                ["1000 1000", "2000 800", "3000 900"]
            );
            assert_eq!(data["settings"]["filter"]["unplayed_only"], true);
            new.restore(&file).unwrap();
            assert_eq!(new.content(), after, "restoring again changes nothing");
        });
    }

    /// Price records merge per store region: one time in two regions is two records, a record
    /// that is already there stays one. The settings bring their region; a backup from before
    /// there were regions is all from Taiwan.
    #[test]
    fn prices_and_the_region_are_restored_per_region() {
        let mut old = Pc::new("regions-old");
        let mut new = Pc::new("regions-new");
        let price = |pc: &mut Pc, region, at, final_cents| {
            let p = Price {
                region,
                original_cents: 1000,
                final_cents,
                discount_pct: 0,
                updated: Some(at),
            };
            pc.app.history.record_prices([(1, p)], at);
        };
        price(&mut old, Region::Tw, 1000, 1000);
        price(&mut old, Region::Us, 1000, 10);
        price(&mut old, Region::Us, 2000, 8);
        price(&mut new, Region::Tw, 1000, 1000);
        price(&mut new, Region::Jp, 2000, 700);
        old.app.settings.region = Region::Us;
        old.app.settings.filter.price_max = Some(9);
        old.app.settings.filter.price_region = Some(Region::Us);
        old.app.save_now();
        let file = old.back_up("backup.json");
        new.jobs.try_iter().count();
        new.restore(&file).unwrap();
        let after = new.content();
        let prices: Vec<String> = after["data"]["prices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| format!("{} {} {}", p["region"], p["at"], p["final_cents"]))
            .collect();
        assert_eq!(
            prices,
            [
                "\"TW\" 1000 1000",
                "\"US\" 1000 10",
                "\"US\" 2000 8",
                "\"JP\" 2000 700"
            ]
        );
        assert_eq!(new.app.settings.region, Region::Us);
        assert_eq!(new.app.settings.filter.price_region, Some(Region::Us));
        assert_eq!(after["data"]["settings"]["region"], "US", "saved");
        assert!(
            new.jobs
                .try_iter()
                .any(|j| matches!(j, Job::Prices(_, Region::Us, _))),
            "prices are asked for in the restored region"
        );
        let trend = new.app.history.price_trend(
            1,
            &Price {
                region: Region::Us,
                original_cents: 1000,
                final_cents: 8,
                discount_pct: 0,
                updated: Some(2000),
            },
        );
        assert!(trend.is_some_and(|t| t.at_low && t.dropped));
        new.restore(&file).unwrap();
        assert_eq!(new.content(), after, "restoring again changes nothing");

        // The same, from before there were regions.
        let mut text: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        text["version"] = 2.into();
        let data = &mut text["data"];
        data["prices"]
            .as_array_mut()
            .unwrap()
            .retain(|p| p["region"] == "US");
        for p in data["prices"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("region");
        }
        let settings = data["settings"].as_object_mut().unwrap();
        settings.remove("region");
        settings["filter"]
            .as_object_mut()
            .unwrap()
            .remove("price_region");
        let file = old.file("version-2.json");
        std::fs::write(&file, text.to_string()).unwrap();
        let mut empty = Pc::new("regions-v2");
        empty.app.settings.region = Region::Kr;
        empty.restore(&file).unwrap();
        assert_eq!(empty.app.settings.region, Region::Tw);
        assert_eq!(
            empty.app.settings.filter.price_max_region(),
            Some(Region::Tw)
        );
        let tw = empty.app.history.prices(1, Region::Tw, i64::MAX).0.len();
        let us = empty.app.history.prices(1, Region::Us, i64::MAX).0.len();
        assert_eq!((tw, us), (2, 0));
    }

    #[test]
    fn restoring_newer_prices_does_not_record_an_older_fetch_again() {
        const HOUR: i64 = 3_600;
        let now = now_secs();
        let mut other = Pc::new("price-old");
        other.app.settings.collection = CollectionChoice::Wishlist;
        other.price(now - 480 * HOUR, 1000);
        other.price(now - HOUR, 500);
        let file = other.back_up("backup.json");
        // This computer fetched the original price 5 hours ago; this fetch was recorded, or not because the price equals an earlier one.
        for (i, recorded) in [5, 48].into_iter().enumerate() {
            let mut pc = Pc::new(&format!("price-{i}"));
            pc.price(now - recorded * HOUR, 1000);
            let body = r#"{"id":1,"success":1,"type":0,"best_purchase_option":{"final_price_in_cents":"1000","original_price_in_cents":"1000"}}"#;
            let cache = pc.app.cache.as_ref().unwrap();
            cache
                .put_ok(1, CacheSource::Price(Region::Tw), body, now - 5 * HOUR)
                .unwrap();
            pc.app.collections = Source::Ready(Vec::new());
            pc.app.wishlist = Source::Ready(vec![WishlistItem {
                appid: 1,
                priority: None,
                date_added: None,
            }]);
            pc.restore(&file).unwrap();
            let prices = pc.app.history.prices(1, Region::Tw, now).0.iter();
            let got: Vec<(i64, u64)> = prices
                .map(|p| ((now - p.at) / HOUR, p.final_cents))
                .collect();
            assert_eq!(got, [(480, 1000), (recorded, 1000), (1, 500)]);
            let row = &pc.app.rows[0];
            assert_eq!(row.price.unwrap().final_cents, 1000);
            let trend = row.price_trend.unwrap();
            assert!(
                !trend.at_low && !trend.dropped,
                "the original price still shows"
            );
            assert_eq!(trend.low_cents, 500);
        }
    }

    #[test]
    fn read_order_is_kept_for_files_without_read_days() {
        // Records of v0.5.0 have no read days, so the last read is the last record.
        let mut new = Pc::new("old-reads-new");
        new.play(1, "2026-12-10", 100);
        new.app.history.export().unwrap();
        new.sabotage("history.sqlite", "DELETE FROM reads");
        let mut old = Pc::again("old-reads-old", &new);
        old.play(1, "2026-12-20", 100);
        new.restore(&old.back_up("backup.json")).unwrap();
        let days: Vec<String> = (new.app.history.export().unwrap().reads.iter())
            .map(|r| r.day.to_string())
            .collect();
        assert_eq!(days, ["2026-12-20", "2026-12-10"]);
    }

    #[test]
    fn refused_files_change_nothing() {
        with_lang(Lang::ZhTw, || {
            let mut pc = used("refuse");
            let good = pc.back_up("good.json");
            let before = pc.content();
            let text = std::fs::read_to_string(&good).unwrap();
            for (name, bad) in [
                ("half.json", text[..text.len() / 2].to_string()),
                (
                    "newer.json",
                    text.replacen("\"version\":3", "\"version\":4", 1),
                ),
                (
                    "row.json",
                    text.replacen("\"minutes\":160", "\"minutes\":-1", 1),
                ),
            ] {
                assert_ne!(bad, text, "{name}");
                std::fs::write(pc.file(name), bad).unwrap();
                // Check a good file first, then swap in a bad one: the earlier one must not be restored.
                pc.app.check_backup(&good, None).unwrap();
                assert!(pc.restore(&pc.file(name)).is_err(), "{name}");
                assert!(pc.app.restore_backup().is_err(), "{name}");
            }
            let steam = pc.file("Steam");
            std::fs::create_dir_all(&steam).unwrap();
            let inside = steam.join("backup.json");
            std::fs::copy(&good, &inside).unwrap();
            std::fs::create_dir_all(pc.file("other")).unwrap();
            let sneaky = pc
                .file("other")
                .join("..")
                .join("Steam")
                .join("backup.json");
            for path in [&inside, &sneaky] {
                let err = pc.app.check_backup(path, Some(&steam)).unwrap_err();
                assert!(err.contains("Steam 資料夾"), "{err}"); // cjk-ok: zh-TW wording
            }
            let target = steam.join("new.json");
            assert!(pc.app.export_backup(&target, Some(&steam)).is_err());
            assert!(!target.exists());
            // The App's own Steam folder is refused even when the caller passes none.
            pc.app.thumb_dirs.steam_root = Some(steam.clone());
            let err = pc.app.check_backup(&inside, None).unwrap_err();
            assert!(err.contains("Steam 資料夾"), "{err}"); // cjk-ok: zh-TW wording
            assert!(pc.app.export_backup(&target, None).is_err());
            assert!(!target.exists());
            assert!(
                pc.app.export_backup(&good, None).is_err(),
                "not overwritten"
            );
            assert!(
                pc.app.import_notes(&good).is_err(),
                "notes import takes no backup file"
            );
            assert_eq!(std::fs::read_to_string(&good).unwrap(), text);
            assert_eq!(pc.content(), before);
            assert_eq!(pc.saved().len(), 0);
        });
    }

    #[test]
    fn backup_has_queued_records_but_no_api_key() {
        let mut pc = Pc::new("queued");
        assert_eq!(pc.app.key.value().map(String::as_str), Some("test-key"));
        for minutes in 1..=200 {
            pc.play(1, "2026-12-01", minutes);
        }
        let text = std::fs::read_to_string(pc.back_up("backup.json")).unwrap();
        assert!(
            text.contains("\"minutes\":200"),
            "the writes queued before are done"
        );
        assert!(!text.contains("test-key"));
    }

    #[test]
    fn unavailable_databases_are_not_backed_up_as_empty() {
        with_lang(Lang::ZhTw, || {
            let mut pc = Pc::new("unavailable");
            let path = pc.file("backup.json");
            pc.app.history.close();
            let err = pc.app.export_backup(&path, None).unwrap_err();
            assert!(err.contains("歷史紀錄"), "{err}"); // cjk-ok: zh-TW wording
            pc.app.note_store = None;
            let err = pc.app.export_backup(&path, None).unwrap_err();
            assert!(err.contains("註記"), "{err}"); // cjk-ok: zh-TW wording
            assert!(!path.exists());
        });
    }

    #[test]
    fn settings_unread_at_start_are_not_backed_up_but_can_be_restored() {
        with_lang(Lang::ZhTw, || {
            let old = used("unread-old");
            let file = old.back_up("backup.json");
            let mut pc = Pc::new("unread");
            let view = pc.app.settings.snapshot("Another view");
            pc.app.settings.views.push(view);
            pc.app.save_now();
            let path = pc.app.paths.settings.clone();
            let original = std::fs::read(&path).unwrap();
            // Locked by another program at startup.
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, loss) = load_settings_report(&path);
            drop(lock);
            pc.app.settings = settings;
            pc.app.settings_need_backup = need_backup;
            pc.app.settings_loss = loss;
            let out = pc.file("out.json");
            for saved in [false, true] {
                if saved {
                    // Autosave overwrites the original file with the default settings; they are still not the user's settings.
                    pc.app.save_now();
                }
                let err = pc.app.export_backup(&out, None).unwrap_err();
                assert!(err.contains("設定檔"), "{err}"); // cjk-ok: zh-TW wording
                assert!(!out.exists());
            }

            std::fs::write(&path, &original).unwrap();
            std::fs::remove_file(backup_path(&path)).unwrap();
            pc.app.settings_need_backup = true;
            pc.restore(&file).unwrap();
            assert_eq!(pc.content(), old.content());
            let kept = std::fs::read(backup_path(&path)).unwrap();
            assert_eq!(kept, original, "the original settings file was kept");
            pc.app.export_backup(&out, None).unwrap();
        });
    }

    #[test]
    fn unread_settings_message_names_the_backup_really_made() {
        with_lang(Lang::ZhTw, || {
            let mut pc = Pc::new("unread-bak2");
            let path = pc.app.paths.settings.clone();
            let original = std::fs::read(&path).unwrap();
            // An older backup left behind, with different content.
            std::fs::write(backup_path(&path), "long ago").unwrap();
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, loss) = load_settings_report(&path);
            drop(lock);
            pc.app.settings = settings;
            pc.app.settings_need_backup = need_backup;
            pc.app.settings_loss = loss;
            let out = pc.file("out.json");
            let err = pc.app.export_backup(&out, None).unwrap_err();
            assert!(
                !err.contains(".bak"),
                "the original file is still there, so reopening is enough: {err}"
            );
            assert!(err.contains("重新開啟"), "{err}"); // cjk-ok: zh-TW wording

            pc.app.save_now();
            let made = pc.file("settings.json.bak2");
            assert_eq!(std::fs::read(&made).unwrap(), original);
            let err = pc.app.export_backup(&out, None).unwrap_err();
            assert!(err.contains(&format!("{} ", made.display())), "{err}");
            assert!(!out.exists());
        });
    }

    /// Restarts with content as the settings file.
    fn restart_with_settings(pc: &mut Pc, content: &str) {
        std::fs::write(&pc.app.paths.settings, content).unwrap();
        let (settings, _, need_backup, loss) = load_settings_report(&pc.app.paths.settings);
        pc.app.settings = settings;
        pc.app.settings_need_backup = need_backup;
        pc.app.settings_loss = loss;
    }

    #[test]
    fn corrupt_settings_are_not_backed_up_until_restored() {
        with_lang(Lang::ZhTw, || {
            let old = used("corrupt-old");
            let file = old.back_up("backup.json");
            for (i, bad) in [r#"{"views":[{"name":"My view"}"#, "[1]"]
                .into_iter()
                .enumerate()
            {
                let mut pc = Pc::new(&format!("corrupt-{i}"));
                restart_with_settings(&mut pc, bad);
                let out = pc.file("out.json");
                let bak = backup_path(&pc.app.paths.settings);
                for _ in 0..2 {
                    let err = pc.app.export_backup(&out, None).unwrap_err();
                    assert!(err.contains("內容壞掉"), "{err}"); // cjk-ok: zh-TW wording
                    assert!(err.contains(&bak.display().to_string()), "{err}");
                    assert!(!out.exists());
                    // The same after the default settings overwrote the original file.
                    pc.app.save_now();
                }
                assert_eq!(std::fs::read_to_string(&bak).unwrap(), bad);
                pc.restore(&file).unwrap();
                pc.app.export_backup(&out, None).unwrap();
            }
        });
    }

    #[test]
    fn a_backup_says_that_it_leaves_out_unknown_statuses() {
        let mut pc = Pc::new("newer-status");
        pc.note(1, 1, "kept", 100);
        let first = pc.file("first.json");
        let done = pc.app.export_backup(&first, None).unwrap();
        assert_eq!(done, format!("Backed up to {}", first.display()));
        pc.sabotage("notes.sqlite", "UPDATE notes SET status = 'someday'");
        let second = pc.file("second.json");
        let done = pc.app.export_backup(&second, None).unwrap();
        let want = format!(
            "Backed up to {}. 1 note has a status that this version does not know; the status is \
             not in the backup",
            second.display()
        );
        assert_eq!(done, want);
    }

    #[test]
    fn a_backup_says_that_it_leaves_out_targets_of_unknown_regions() {
        let mut pc = Pc::new("newer-region");
        let rows = "INSERT INTO price_targets VALUES (1, 1, 'XX', 5, 1, 0), (1, 2, 'XX', 5, 1, 0)";
        pc.sabotage("notes.sqlite", rows);
        let targets = "2 target prices are for store regions that this version does not know; they \
             are not in the backup";
        let path = pc.file("first.json");
        let done = pc.app.export_backup(&path, None).unwrap();
        let backed_up = format!("Backed up to {}", path.display());
        assert_eq!(done, format!("{backed_up}. {targets}"));
        pc.note(1, 1, "kept", 100);
        pc.sabotage("notes.sqlite", "UPDATE notes SET status = 'someday'");
        let path = pc.file("second.json");
        let done = pc.app.export_backup(&path, None).unwrap();
        let backed_up = format!("Backed up to {}", path.display());
        let status = "1 note has a status that this version does not know; the status is not in \
             the backup";
        assert_eq!(done, format!("{backed_up}. {status}. {targets}"), "both");
    }

    #[test]
    fn corrupt_settings_message_names_the_backup_made_later() {
        let mut pc = Pc::new("corrupt-late");
        // A folder of the same name holds the backup's place, so the backup at startup fails.
        let bak = backup_path(&pc.app.paths.settings);
        std::fs::create_dir(&bak).unwrap();
        restart_with_settings(&mut pc, "{");
        let out = pc.file("out.json");
        let err = pc.app.export_backup(&out, None).unwrap_err();
        assert!(err.contains("settings.json"), "{err}");
        assert!(!err.contains(".bak"), "no backup yet: {err}");
        std::fs::remove_dir(&bak).unwrap();
        pc.app.save_now();
        let err = pc.app.export_backup(&out, None).unwrap_err();
        assert!(err.contains(&bak.display().to_string()), "{err}");
    }

    #[test]
    fn partly_unreadable_settings_are_backed_up_with_a_note() {
        with_lang(Lang::ZhTw, || {
            let note = "設定有部分內容讀不懂，沒有備份到"; // cjk-ok: zh-TW wording
            for bak_fails in [false, true] {
                let mut pc = Pc::new(&format!("partial-{bak_fails}"));
                if bak_fails {
                    std::fs::create_dir(backup_path(&pc.app.paths.settings)).unwrap();
                }
                restart_with_settings(&mut pc, r#"{"views": [{"name": "My view"}, 5]}"#);
                let out = pc.file("out.json");
                let msg = pc.app.export_backup(&out, None).unwrap();
                assert!(msg.contains(note), "{msg}");
                let text = std::fs::read_to_string(&out).unwrap();
                assert!(text.contains("My view"));
                pc.restore(&out).unwrap();
                let msg = pc.app.export_backup(&pc.file("again.json"), None).unwrap();
                assert!(!msg.contains(note), "{msg}");
            }
        });
    }

    /// A backup from a computer where choice is selected and the current account is account.
    fn chosen(tag: &str, choice: &CollectionChoice, account: u32) -> (Pc, PathBuf) {
        let mut old = used(tag);
        old.app.settings.collection = choice.clone();
        old.app.settings.account_id = Some(account);
        let file = old.back_up("backup.json");
        (old, file)
    }

    fn second_account() -> Account {
        Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        }
    }

    #[test]
    fn unusable_collection_is_explained() {
        with_lang(Lang::ZhTw, || {
            let gone = CollectionChoice::One("uc-gone".into());
            for (i, (choice, has_key, reason)) in [
                (CollectionChoice::Library, false, Some("需要 API key")), // cjk-ok: zh-TW wording
                (gone.clone(), true, Some("已不存在")),                   // cjk-ok: zh-TW wording
                (CollectionChoice::Library, true, None),
            ]
            .into_iter()
            .enumerate()
            {
                let (_old, file) = chosen(&format!("choice-old-{i}"), &choice, 1);
                let mut pc = Pc::new(&format!("choice-{i}"));
                if !has_key {
                    pc.app.key = Source::Unavailable(Reason::NoKey);
                }
                let msg = pc.restore(&file).unwrap();
                let saved = load_settings(&pc.app.paths.settings).collection;
                match reason {
                    Some(reason) => {
                        assert!(msg.contains(reason) && msg.contains("所有收藏"), "{msg}"); // cjk-ok: zh-TW wording
                        assert_eq!(saved, CollectionChoice::AllCollections);
                    }
                    None => {
                        assert!(!msg.contains("所有收藏"), "{msg}"); // cjk-ok: zh-TW wording
                        assert_eq!(saved, choice);
                    }
                }
                pc.app.tick();
                assert!(pc.app.errors.lines().is_empty(), "said only once");
            }
            // Switched accounts and no key: no need to wait for the collections.
            let (_old, file) = chosen("choice-old-key", &CollectionChoice::Library, 2);
            let mut pc = Pc::new("choice-key");
            let hour = std::time::Duration::from_secs(3600);
            pc.app.loader = Some(Loader::spawn(pc.dir.clone(), hour, || {}).unwrap());
            pc.app.accounts.push(second_account());
            pc.app.key = Source::Unavailable(Reason::NoKey);
            let msg = pc.restore(&file).unwrap();
            assert!(msg.contains("需要 API key"), "{msg}"); // cjk-ok: zh-TW wording
            // Switched accounts: whether it exists is known only once the collections are read.
            let (_old, file) = chosen("choice-old-switch", &gone, 2);
            let mut pc = Pc::new("choice-switch");
            pc.app.accounts.push(second_account());
            let msg = pc.restore(&file).unwrap();
            assert!(!msg.contains("所有收藏"), "not known yet: {msg}"); // cjk-ok: zh-TW wording
            pc.app.tick();
            assert!(pc.app.errors.lines().is_empty());
            pc.app.collections = Source::Ready(Vec::new());
            pc.app.fix_choice();
            pc.app.tick();
            pc.app.tick();
            let lines = pc.app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("已不存在"), "{lines:?}"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn account_is_kept_until_the_account_list_is_read() {
        let (_old, file) = chosen("no-list-old", &CollectionChoice::AllCollections, 2);
        let mut pc = Pc::new("no-list");
        let accounts = [pc.app.accounts.clone(), vec![second_account()]].concat();
        pc.app.accounts.clear();
        pc.restore(&file).unwrap();
        let saved = load_settings(&pc.app.paths.settings).account_id;
        assert_eq!(saved, Some(2), "the accounts are not known");
        pc.app.accounts_loaded(accounts);
        assert_eq!(pc.app.settings.account_id, Some(2));
        assert_eq!(pc.app.note_of(1).text, "Another account");
    }

    /// Restores the backup of used to another computer with data and fails part way; returns (before restoring, after restoring, message).
    fn fail_restore(
        tag: &str,
        sabotage: impl FnOnce(&mut Pc),
    ) -> (serde_json::Value, serde_json::Value, String) {
        let old = used(&format!("{tag}-old"));
        let file = old.back_up("backup.json");
        let mut pc = Pc::new(tag);
        pc.note(1, 1, "current", 1);
        pc.play(1, "2026-12-05", 1);
        let before = pc.content();
        sabotage(&mut pc);
        let msg = pc.restore(&file).unwrap_err();
        let after = pc.content();
        for saved in pc.saved() {
            assert!(msg.contains(&saved.display().to_string()), "{msg}");
            let mut empty = Pc::new(&format!("{tag}-empty"));
            empty.restore(&saved).unwrap();
            assert_eq!(
                empty.content(),
                before,
                "the file saved aside can be restored"
            );
        }
        (before, after, msg)
    }

    #[test]
    fn failures_before_the_first_commit_change_nothing() {
        with_lang(Lang::ZhTw, || {
            let block = |table: &str| {
                format!(
                    "CREATE TRIGGER no BEFORE INSERT ON {table}
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END"
                )
            };
            for (tag, db, table) in [
                ("fail-notes", "notes.sqlite", "notes"),
                ("fail-history", "history.sqlite", "prices"),
            ] {
                let (before, after, msg) = fail_restore(tag, |pc| pc.sabotage(db, &block(table)));
                assert_eq!(after, before, "{tag}");
                assert!(
                    msg.contains("現有資料不變") && msg.contains("disk full"), // cjk-ok: zh-TW wording
                    "{msg}"
                );
            }
        });
    }

    #[test]
    fn nothing_is_restored_when_the_current_data_cannot_be_saved() {
        with_lang(Lang::ZhTw, || {
            let old = used("fail-save-old");
            let file = old.back_up("backup.json");
            let mut pc = Pc::new("fail-save");
            pc.note(1, 1, "current", 1);
            let before = pc.content();
            let settings = pc.app.paths.settings.clone();
            pc.app.check_backup(&file, None).unwrap();
            pc.app.paths.settings = pc.file("no-such-folder").join("settings.json");
            let msg = pc.app.restore_backup().unwrap_err();
            assert!(msg.contains("沒有還原"), "{msg}"); // cjk-ok: zh-TW wording
            pc.app.paths.settings = settings;
            assert_eq!(pc.content(), before);
        });
    }

    #[test]
    fn failed_notes_commit_is_completed_by_restoring_again() {
        with_lang(Lang::ZhTw, || {
            let (before, after, msg) = fail_restore("fail-commit", |pc| {
                pc.sabotage("notes.sqlite", COMMIT_FAILS)
            });
            assert!(msg.contains("只還原了遊玩與價格紀錄"), "{msg}"); // cjk-ok: zh-TW wording
            for part in ["notes", "settings"] {
                assert_eq!(after["data"][part], before["data"][part], "{part}");
            }
            assert_ne!(after["data"]["prices"], before["data"]["prices"]);
        });
    }

    #[test]
    fn rows_follow_the_restored_data() {
        let today = local_day(now_secs());
        let before = today.pred_opt().unwrap().to_string();
        let mut old = Pc::new("rows-old");
        old.play(1, &before, 100);
        old.play(1, &today.to_string(), 160);
        old.app.settings.collection = CollectionChoice::One("uc-b".into());
        old.app.save_now();
        let file = old.back_up("backup.json");
        for fail in [false, true] {
            let mut pc = Pc::new(&format!("rows-{fail}"));
            add_collection(&mut pc.app, col("uc-b", &[1, 3], false));
            pc.app.rebuild_all(false);
            assert_eq!(pc.app.rows[0].recent_min, None);
            if fail {
                pc.note(1, 1, "current", 1);
                old.note(1, 1, "backup", 2);
                let file = old.back_up("with-note.json");
                pc.sabotage(
                    "notes.sqlite",
                    &COMMIT_FAILS.replace("INSERT ON", "UPDATE ON"),
                );
                pc.restore(&file).unwrap_err();
            } else {
                pc.restore(&file).unwrap();
            }
            let ids: Vec<u32> = pc.app.rows.iter().map(|r| r.appid).collect();
            let sent = refreshed(&pc.jobs);
            if fail {
                assert_eq!(ids, [1, 2, 3], "the settings are unchanged");
            } else {
                assert_eq!(ids, [1, 3]);
                assert_eq!(sent, [[1, 3]], "games that newly appear are fetched");
            }
            assert_eq!(
                pc.app.rows[0].recent_min,
                Some(60),
                "the records were restored"
            );
        }
    }

    #[test]
    fn unsaved_settings_are_in_use_and_retried() {
        with_lang(Lang::ZhTw, || {
            let old = used("fail-settings-old");
            let file = old.back_up("backup.json");
            let mut pc = Pc::new("fail-settings");
            let lock = hold_for_test(&pc.app.paths.settings, 1);
            let msg = pc.restore(&file).unwrap();
            assert!(msg.contains("設定已套用，但存檔失敗"), "{msg}"); // cjk-ok: zh-TW wording
            assert!(pc.app.settings.filter.unplayed_only);
            assert_eq!(
                pc.content()["data"]["notes"],
                old.content()["data"]["notes"]
            );
            drop(lock);
            pc.app.save_now();
            assert_eq!(pc.content(), old.content());
        });
    }

    #[test]
    fn legacy_tags_in_the_backup_are_converted() {
        for (i, in_view) in [(0, Some(true)), (1, Some(false)), (2, None)] {
            let mut old = used(&format!("tags-old-{i}"));
            let legacy = vec!["Indie".to_string()];
            match in_view {
                Some(true) => old.app.settings.views[0].filter.legacy_tags = legacy,
                Some(false) => old.app.settings.filter.legacy_tags = legacy,
                None => {}
            }
            let file = old.back_up("backup.json");
            let mut pc = Pc::new(&format!("tags-{i}"));
            pc.restore(&file).unwrap();
            let asked = pc.jobs.try_iter().any(|j| matches!(j, Job::TagNames(_)));
            assert_eq!(asked, in_view.is_some(), "{in_view:?}");
        }
    }

    #[test]
    fn account_in_the_backup_is_used_only_if_it_is_on_this_computer() {
        let mut old = used("account-old");
        old.app.settings.account_id = Some(2);
        let file = old.back_up("backup.json");
        let mut pc = Pc::new("account");
        pc.restore(&file).unwrap();
        assert_eq!(pc.app.settings.account_id, Some(1), "no account 2");
        assert_eq!(
            pc.app.note_of(1).text,
            "  Great ending \u{e9}\u{2713}\nsecond line "
        );
        pc.app.accounts.push(second_account());
        assert!(!pc.app.rows.is_empty());
        pc.restore(&file).unwrap();
        assert!(
            pc.app.rows.is_empty(),
            "no rows of the previous account stay"
        );
        assert_eq!(pc.app.settings.account_id, Some(2));
        assert_eq!(pc.app.note_of(1).text, "Another account");
        let saved = load_settings(&pc.app.paths.settings);
        assert_eq!(saved.account_id, Some(2), "saved");
    }

    #[test]
    fn summary_in_both_languages() {
        let mut old = Pc::new("summary-old");
        let mut new = Pc::new("summary-new");
        let round = |new: &mut Pc, file: &Path, want: [&str; 9]| {
            let summary = new.app.check_backup(file, None).unwrap();
            let want = want.map(|text| {
                text.replace("<date>", &format_date(now_secs()))
                    .replace("<version>", env!("CARGO_PKG_VERSION"))
            });
            assert_eq!(summary, want);
        };
        old.app.settings.views.clear();
        let file = old.back_up("0.json");
        round(
            &mut new,
            &file,
            [
                "Backup date: <date> (version <version>)",
                "Accounts: 0",
                "Notes: 0 games (0 new, 0 overwritten)",
                "My tags: 0 (0 new)",
                "Target prices: 0 (0 new, 0 overwritten)",
                "Games in the queue: 0 (0 overwritten)",
                "Playtime records: 0",
                "Price records: 0",
                "Settings: all current ones are replaced (includes 0 views)",
            ],
        );
        new.note(1, 1, "x", 1);
        old.tag(1, &[1], "Short");
        for (n, notes, views) in [
            (1, "1 game (0 new, 1 overwritten)", "1 view"),
            (2, "2 games (1 new, 1 overwritten)", "2 views"),
        ] {
            old.note(1, n, "x", 2);
            old.play(1, &format!("2026-12-0{n}"), 100 * n);
            old.price(i64::from(n), u64::from(n));
            let view = old.app.settings.snapshot(&n.to_string());
            old.app.settings.views.push(view);
            let file = old.back_up(&format!("{n}.json"));
            round(
                &mut new,
                &file,
                [
                    "Backup date: <date> (version <version>)",
                    "Accounts: 1",
                    &format!("Notes: {notes}"),
                    "My tags: 1 (1 new)",
                    "Target prices: 0 (0 new, 0 overwritten)",
                    "Games in the queue: 0 (0 overwritten)",
                    &format!("Playtime records: {n}"),
                    &format!("Price records: {n}"),
                    &format!("Settings: all current ones are replaced (includes {views})"),
                ],
            );
        }
        with_lang(Lang::ZhTw, || {
            round(
                &mut new,
                &old.file("2.json"),
                [
                    "備份日期：<date>（<version> 版）",     // cjk-ok: zh-TW wording
                    "帳號：1 個",                           // cjk-ok: zh-TW wording
                    "註記：2 款（新增 1 款，覆寫 1 款）",   // cjk-ok: zh-TW wording
                    "自訂標籤：1 筆（新增 1 筆）",          // cjk-ok: zh-TW wording
                    "目標價：0 筆（新增 0 筆，覆寫 0 筆）", // cjk-ok: zh-TW wording
                    "佇列中的遊戲：0 款（覆寫 0 款）",      // cjk-ok: zh-TW wording
                    "遊玩紀錄：2 筆",                       // cjk-ok: zh-TW wording
                    "價格紀錄：2 筆",                       // cjk-ok: zh-TW wording
                    "設定：整份取代現有的，含 2 個檢視",    // cjk-ok: zh-TW wording
                ],
            );
        });
    }

    /// Texts that end with a colon go on with the words of Windows or SQLite.
    fn assert_texts(shown: &[String], want: &[String]) {
        assert_eq!(shown.len(), want.len(), "{shown:#?}");
        let colon = '：'; // cjk-ok: zh-TW separator
        for (text, want) in shown.iter().zip(want) {
            if want.ends_with([' ', colon]) {
                assert!(text.starts_with(want), "{text}\n{want}");
            } else {
                assert_eq!(text, want);
            }
        }
    }

    #[test]
    fn backup_messages_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Backed up to <0>",
                    "Backed up to <1>. Parts of the settings could not be read and are not in the \
                     backup",
                    "The settings file could not be read at startup. The current settings are not \
                     yours, so nothing was backed up. Close the app, open it again and then back up",
                    "The settings file could not be read at startup. The current settings are not \
                     yours, so nothing was backed up. Close the app, replace settings.json with \
                     old.bak, then open the app and back up",
                    "The settings file was damaged at startup. The current settings are not yours, \
                     so nothing was backed up. The original file is old.bak. Restore an earlier \
                     backup, or close the app, repair the original file, put it back as \
                     settings.json, then open the app and back up",
                    "Check the backup file to restore first",
                    "The backup file was not found: ",
                    "Backups cannot be restored from the Steam folder",
                    "Could not read the backup file: ",
                    "The notes file could not be opened",
                    "The notes file could not be opened",
                    "Could not read the notes: ",
                    "Could not read the notes: ",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "已備份到 <0>",                                   // cjk-ok: zh-TW wording
                    "已備份到 <1>。設定有部分內容讀不懂，沒有備份到", // cjk-ok: zh-TW wording
                    "啟動時沒有讀到設定檔，目前不是你的設定，所以沒有備份。請關閉程式，重新開啟後再備份", // cjk-ok: zh-TW wording
                    "啟動時沒有讀到設定檔，目前不是你的設定，所以沒有備份。請關閉程式，用 old.bak 換回 settings.json，再開啟程式備份", // cjk-ok: zh-TW wording
                    "啟動時設定檔的內容壞掉，目前不是你的設定，所以沒有備份。原檔在 old.bak；可以還原以前的備份，或關閉程式，把原檔修好後換回 settings.json，再開啟程式備份", // cjk-ok: zh-TW wording
                    "請先檢查要還原的備份檔",    // cjk-ok: zh-TW wording
                    "找不到備份檔：",            // cjk-ok: zh-TW wording
                    "不能從 Steam 資料夾裡還原", // cjk-ok: zh-TW wording
                    "讀取備份檔失敗：",          // cjk-ok: zh-TW wording
                    "註記檔無法開啟",            // cjk-ok: zh-TW wording
                    "註記檔無法開啟",            // cjk-ok: zh-TW wording
                    "讀取註記失敗：",            // cjk-ok: zh-TW wording
                    "讀取註記失敗：",            // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            with_lang(lang, || {
                let mut pc = Pc::new(&format!("texts-{lang:?}"));
                let files = [0, 1, 2].map(|n| pc.file(&format!("{n}.json")));
                let bak = || PathBuf::from("old.bak");
                let mut shown = Vec::new();
                for (file, loss) in [
                    (0, None),
                    (1, Some(SettingsLoss::Partial)),
                    (2, Some(SettingsLoss::Unread(None))),
                    (2, Some(SettingsLoss::Unread(Some(bak())))),
                    (2, Some(SettingsLoss::Corrupt(bak()))),
                ] {
                    pc.app.settings_loss = loss;
                    let (Ok(text) | Err(text)) = pc.app.export_backup(&files[file], None);
                    shown.push(text);
                }
                pc.app.settings_loss = None;
                shown.push(pc.app.restore_backup().unwrap_err());
                let steam = pc.file("Steam");
                std::fs::create_dir_all(&steam).unwrap();
                // A folder is found but cannot be read as a file.
                for path in [&files[2], &steam, &pc.dir.clone()] {
                    shown.push(pc.app.check_backup(path, Some(&steam)).unwrap_err());
                }
                let store = pc.app.note_store.take();
                let both = |pc: &mut Pc| {
                    let export = pc.app.export_backup(&files[2], None).unwrap_err();
                    [export, pc.app.check_backup(&files[0], None).unwrap_err()]
                };
                shown.extend(both(&mut pc));
                pc.app.note_store = store;
                pc.sabotage("notes.sqlite", "DROP TABLE notes");
                shown.extend(both(&mut pc));
                let want = want.map(|text| {
                    (0..2).fold(text.to_string(), |text, n| {
                        text.replace(&format!("<{n}>"), &files[n].display().to_string())
                    })
                });
                assert_texts(&shown, &want);
            });
        }
    }

    #[test]
    fn restore_results_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Restored. The data from before is saved in <saved>",
                    "Restored. The collection selected in the backup no longer exists. Showing all \
                     collections instead. The data from before is saved in <saved>",
                    "The notes and records were restored. The settings are in use but could not be \
                     saved; this will be tried again later. The data from before is saved in \
                     <saved>",
                    "The notes and records were restored. The settings are in use but could not be \
                     saved; this will be tried again later. The collection selected in the backup \
                     needs an API key, which is not set yet. Showing all collections instead. \
                     The data from before is saved in <saved>",
                    "Restored. The collection selected in the backup has unsupported conditions \
                     (filterSpec without a format version, filterSpec without filterGroups). \
                     Showing all collections instead. The data from before is saved in <saved>",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "已還原。還原前的資料另存在 <saved>", // cjk-ok: zh-TW wording
                    "已還原。備份裡選的收藏已不存在；改顯示所有收藏。還原前的資料另存在 <saved>", // cjk-ok: zh-TW wording
                    "註記與紀錄已還原；設定已套用，但存檔失敗，稍後會重試。還原前的資料另存在 <saved>", // cjk-ok: zh-TW wording
                    "註記與紀錄已還原；設定已套用，但存檔失敗，稍後會重試。備份裡選的收藏需要 API key，請先設定；改顯示所有收藏。還原前的資料另存在 <saved>", // cjk-ok: zh-TW wording
                    "已還原。備份裡選的收藏含不支援的條件（filterSpec 沒有格式版本、filterSpec 沒有 filterGroups）；改顯示所有收藏。還原前的資料另存在 <saved>", // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            with_lang(lang, || {
                for (i, (choice, locked)) in [
                    (CollectionChoice::AllCollections, false),
                    (CollectionChoice::One("uc-gone".into()), false),
                    (CollectionChoice::AllCollections, true),
                    (CollectionChoice::Library, true),
                    (CollectionChoice::One("uc-v".into()), false),
                ]
                .into_iter()
                .enumerate()
                {
                    let (_old, file) = chosen(&format!("result-old-{lang:?}-{i}"), &choice, 1);
                    let mut pc = Pc::new(&format!("result-{lang:?}-{i}"));
                    let mut unsupported = col("uc-v", &[], false);
                    unsupported.filter = Some(crate::steam::collections::DynamicFilter {
                        unsupported: vec![Unsupported::NoVersion, Unsupported::NoGroups],
                        ..Default::default()
                    });
                    add_collection(&mut pc.app, unsupported);
                    if choice == CollectionChoice::Library {
                        pc.app.key = Source::Unavailable(Reason::NoKey);
                    }
                    let lock = locked.then(|| hold_for_test(&pc.app.paths.settings, 1));
                    let msg = pc.restore(&file).unwrap();
                    drop(lock);
                    let saved = pc.saved()[0].display().to_string();
                    assert_eq!(msg, want[i].replace("<saved>", &saved));
                }
            });
        }
    }

    #[test]
    fn failed_restores_in_both_languages() {
        let fail = "CREATE TRIGGER no BEFORE INSERT ON notes
            BEGIN SELECT RAISE(ABORT, 'disk full'); END";
        for (lang, merge, commit, save, end) in [
            (
                Lang::En,
                "The restore failed; the current data is unchanged: Could not merge the notes: \
                 disk full. The data from before is saved in ",
                "Only the playtime and price records were restored; the notes and settings are \
                 unchanged. Restore again to complete it: ",
                "Could not save a copy of the current data, so nothing was restored: ",
                ". The data from before is saved in ",
            ),
            (
                Lang::ZhTw,
                "還原失敗，現有資料不變：合併註記失敗：disk full。還原前的資料另存在 ", // cjk-ok: zh-TW wording
                "只還原了遊玩與價格紀錄，註記與設定不變；再還原一次就能補完：", // cjk-ok: zh-TW wording
                "現有資料另存失敗，沒有還原：", // cjk-ok: zh-TW wording
                "。還原前的資料另存在 ",        // cjk-ok: zh-TW wording
            ),
        ] {
            with_lang(lang, || {
                let (.., msg) = fail_restore(&format!("texts-merge-{lang:?}"), |pc| {
                    pc.sabotage("notes.sqlite", fail)
                });
                assert!(msg.starts_with(merge), "{msg}");
                let (.., msg) = fail_restore(&format!("texts-commit-{lang:?}"), |pc| {
                    pc.sabotage("notes.sqlite", COMMIT_FAILS)
                });
                assert!(msg.starts_with(commit) && msg.contains(end), "{msg}");
                let mut pc = Pc::new(&format!("texts-save-{lang:?}"));
                let file = pc.back_up("backup.json");
                pc.app.check_backup(&file, None).unwrap();
                pc.app.paths.settings = pc.file("missing").join("settings.json");
                let msg = pc.app.restore_backup().unwrap_err();
                assert!(msg.starts_with(save), "{msg}");
            });
        }
    }
}
