//! 備份與還原：一個檔案包含全部帳號的註記、歷史紀錄與設定。
//!
//! 還原是合併（設定除外），不刪除現有的紀錄。格式與檢查見 crate::backup。兩邊都有同一筆時：
//! - 註記留 `updated_at` 較新的，相同時留現有的；遊玩時數留分鐘數較大的。
//! - 讀取日期與價格取聯集，同一時間的價格內容不同時留現有的。
//! - 設定整份以備份檔取代。
//!
//! 三個檔案沒有共同的交易，所以先檢查整份備份檔、另存現有資料，再依序合併註記（先不提交）、
//! 合併並提交歷史紀錄、提交註記、取代設定並存檔。中途失敗時：
//! - 到歷史紀錄為止的任何一步：全部退回，現有資料不變。
//! - 提交註記：只有歷史紀錄已合併，註記與設定不變。
//! - 設定存檔：全部已套用，稍後重試存檔。
//!
//! 重複還原的結果不變，所以再還原一次就能補完。

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::App;
use super::data::now_secs;
use super::format::format_date;
use super::notes::{default_path, export_file, free_path, in_steam, write_new};
use super::views::Unusable;
use crate::backup::Backup;
use crate::i18n;
use crate::settings::{Settings, SettingsLoss};
use crate::t;
use crate::worker::Job;

/// 備份檔的預設路徑，在「文件」資料夾。
pub fn default_backup_path() -> PathBuf {
    default_path("backup")
}

impl App {
    /// 現有的全部資料；有一個資料庫讀不到就不備份，免得看起來完整、其實少了資料。
    fn collect_backup(&self) -> Result<Backup, String> {
        let store = (self.note_store.as_ref()).ok_or_else(|| t!("notes.file_not_open"))?;
        Ok(Backup {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            created_at: now_secs(),
            notes: (store.all()).map_err(|e| t!("notes.not_read", error = e))?,
            history: self.history.export()?,
            settings: self.settings.clone(),
        })
    }

    /// 備份全部資料到 path；回傳給視窗顯示的結果。
    /// `installed_steam` is refused in addition to the App's own Steam folder.
    pub fn export_backup(
        &self,
        path: &Path,
        installed_steam: Option<&Path>,
    ) -> Result<String, String> {
        let path_shown = path.display();
        let done = match &self.settings_loss {
            None => t!("backup.done", path = path_shown),
            Some(SettingsLoss::Partial) => t!("backup.done_partly", path = path_shown),
            Some(SettingsLoss::Unread(None)) => return Err(t!("backup.settings_unread")),
            Some(SettingsLoss::Unread(Some(original))) => {
                return Err(t!(
                    "backup.settings_unread_saved",
                    path = original.display()
                ));
            }
            Some(SettingsLoss::Corrupt(original)) => {
                return Err(t!("backup.settings_corrupt", path = original.display()));
            }
        };
        export_file(path, &self.steam_roots(installed_steam), || {
            self.collect_backup()?.to_json()
        })?;
        Ok(done)
    }

    /// 檢查備份檔並留著等確認；回傳內容的摘要，一行一項。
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
        let current: HashMap<(u32, u32), i64> = store
            .all()
            .map_err(|e| t!("notes.not_read", error = e))?
            .into_iter()
            .map(|n| ((n.account, n.appid), n.updated_at))
            .collect();
        let (mut added, mut replaced) = (0, 0);
        for n in &b.notes {
            match current.get(&(n.account, n.appid)) {
                None => added += 1,
                Some(at) if n.updated_at > *at => replaced += 1,
                Some(_) => {}
            }
        }
        let accounts: HashSet<u32> = (b.notes.iter().map(|n| n.account))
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

    /// 還原剛才檢查過的備份；先另存現有資料，再依序寫入。回傳給視窗顯示的結果。
    pub fn restore_backup(&mut self) -> Result<String, String> {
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

    /// 把現有資料寫成備份檔，放在程式的資料夾；不會自動刪除。
    fn save_before_restore(&self) -> Result<PathBuf, String> {
        let json = self.collect_backup()?.to_json()?;
        let now = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let name = format!("before-restore-{now}.json");
        let path = free_path(&self.paths.settings.with_file_name(name));
        write_new(&path, |f| f.write_all(json.as_bytes())).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// 合併註記與歷史紀錄。兩個檔案沒有共同的交易，所以註記等歷史紀錄成功後才提交。
    fn merge_databases(&mut self, backup: &Backup) -> Result<(), String> {
        let unchanged = |e: String| t!("restore.nothing_changed", error = e);
        let store = (self.note_store.as_mut()).ok_or_else(|| t!("notes.file_not_open"))?;
        let notes = store
            .merge(&backup.notes)
            .map_err(|e| unchanged(t!("restore.notes_not_merged", error = e)))?;
        self.history
            .merge(backup.history.clone())
            .map_err(unchanged)?;
        if let Err(e) = notes.commit() {
            self.rebuild_all(false);
            return Err(t!("restore.only_records", error = e));
        }
        Ok(())
    }

    /// 還原的設定選的收藏不能用、已退回「所有收藏」時的說明；只回傳一次。
    /// 收藏還沒讀到、不知道能不能用時先不說，下次 tick 再看。
    pub(super) fn restored_choice_problem(&mut self) -> Option<String> {
        let choice = self.restored_choice.take()?;
        if self.settings.collection == choice {
            if self.collections.value().is_none() {
                self.restored_choice = Some(choice);
            }
            return None;
        }
        // 也可能是使用者自己改選的。
        self.is_unusable(&choice)
            .then(|| match self.unusable_reason(&choice) {
                Unusable::NeedsKey => t!("restore.needs_key"),
                Unusable::Unsupported(conditions) => {
                    t!("restore.collection_unsupported", conditions = conditions)
                }
                Unusable::Gone => t!("restore.collection_gone"),
            })
    }

    /// 換成備份裡的設定並重新載入；備份裡的帳號不在這台電腦上時，留著目前的帳號。
    /// 帳號清單還沒讀到時不知道在不在，先照備份的，讀到後由 accounts_loaded 判斷。
    fn replace_settings(&mut self, settings: Settings) {
        let current = self.settings.account_id;
        self.settings = settings;
        let before = i18n::lang();
        i18n::apply(self.settings.language);
        self.settings_loss = None;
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
            // 沒有 key 這類原因不必等收藏讀完就知道。
            self.fix_choice();
        } else {
            self.load_notes();
            self.fix_choice();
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
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::Receiver;

    use rusqlite::Connection;

    use super::super::data::local_day;
    use super::super::test_app::{add_collection, app, col, refreshed};
    use super::*;
    use crate::cache::Source as CacheSource;
    use crate::fetch::parse::WishlistItem;
    use crate::history::{History, PlaySource, Total};
    use crate::i18n::{Lang, LangChoice, with_lang};
    use crate::model::Price;
    use crate::notes::{Note, NoteStatus, NotesStore};
    use crate::region::Region;
    use crate::settings::{
        CollectionChoice, backup_path, hold_for_test, load_settings, load_settings_report,
    };
    use crate::state::{Reason, Source};
    use crate::steam::appinfo::AppMeta;
    use crate::steam::collections::Unsupported;
    use crate::steam::loader::Loader;
    use crate::steam::paths::Account;

    /// 加到註記資料庫後，新增註記要到提交時才失敗（延後檢查的外鍵）。
    const COMMIT_FAILS: &str = "CREATE TABLE parent (id INTEGER PRIMARY KEY);
        CREATE TABLE child (id INTEGER REFERENCES parent DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER no AFTER INSERT ON notes BEGIN INSERT INTO child VALUES (1); END";

    /// 一台電腦：資料都在自己的暫存資料夾；離開作用域時清除。
    struct Pc {
        app: App,
        jobs: Receiver<Job>,
        dir: PathBuf,
    }

    impl Pc {
        fn new(tag: &str) -> Pc {
            let dir = std::env::temp_dir().join(format!("scs-backup-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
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

        fn file(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }

        fn note(&mut self, account: u32, appid: u32, text: &str, at: i64) {
            let note = Note {
                text: text.into(),
                ..Note::default()
            };
            let store = self.app.note_store.as_mut().unwrap();
            store.set(account, appid, &note, at).unwrap();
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

        /// 這台電腦的備份，存成 name。
        fn back_up(&self, name: &str) -> PathBuf {
            let path = self.file(name);
            self.app.export_backup(&path, None).unwrap();
            path
        }

        fn restore(&mut self, path: &Path) -> Result<String, String> {
            self.app.check_backup(path, None)?;
            self.app.restore_backup()
        }

        /// 還原前自動另存的檔案。
        fn saved(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().contains("before-restore-"))
                .collect()
        }

        /// 三個檔案裡的全部內容（不含備份時間）。
        fn content(&self) -> serde_json::Value {
            let mut b = self.app.collect_backup().unwrap();
            b.created_at = 0;
            b.settings = load_settings(&self.app.paths.settings);
            serde_json::from_str(&b.to_json().unwrap()).unwrap()
        }

        /// 用另一條連線在資料庫裡加上會讓寫入失敗的東西。
        fn sabotage(&self, db: &str, sql: &str) {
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

    /// 兩個帳號都有資料的電腦，其中一天的時鐘調快過。
    fn used(tag: &str) -> Pc {
        let mut pc = Pc::new(tag);
        pc.note(1, 1, "  結局很好\n第二行 ", 100);
        pc.app.save_note(
            1,
            2,
            Note {
                status: Some(NoteStatus::Want),
                rating: Some(5),
                text: String::new(),
            },
        );
        pc.note(2, 1, "另一個帳號", 100);
        pc.play(1, "2026-12-01", 100);
        pc.play(1, "2027-12-16", 110);
        pc.play(2, "2026-12-02", 50);
        pc.play(1, "2026-12-10", 160);
        pc.price(1_700_000_000, 1000);
        pc.price(1_700_100_000, 500);
        let view = pc.app.settings.snapshot("我的檢視");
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
                "帳號：2 個",
                "註記：3 款（新增 3 款，覆寫 0 款）",
                "遊玩紀錄：4 筆",
                "價格紀錄：2 筆",
                "含 1 個檢視",
            ] {
                assert!(summary.iter().any(|l| l.contains(want)), "{summary:?}");
            }
            assert_eq!(new.saved().len(), 0, "檢查不寫入任何東西");
            let msg = new.app.restore_backup().unwrap();
            assert_eq!(new.content(), old.content());
            assert!(msg.contains(&new.saved()[0].display().to_string()), "{msg}");
            // 記憶體裡的也換掉了。
            assert!(new.app.settings.filter.unplayed_only);
            assert_eq!(new.app.note_of(1).text, "  結局很好\n第二行 ");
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
            assert_eq!(new.content(), old.content(), "再還原一次，結果不變");
            assert!(new.app.restore_backup().is_err(), "每次都要先檢查");
        });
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
    fn merging_keeps_what_both_sides_have() {
        with_lang(Lang::ZhTw, || {
            let mut old = Pc::new("merge-old");
            let mut new = Pc::new("merge-new");
            // 註記：舊的、較新的、相同時間的、只有一邊有的。
            for (pc, text, times) in [(&mut old, "備份", [1, 9, 5]), (&mut new, "現有", [2, 8, 5])]
            {
                for (appid, at) in (1..).zip(times) {
                    pc.note(1, appid, text, at);
                }
                // 較新的有兩款，摘要的款數才分得出比較的方向。
                pc.note(1, 6, text, times[1]);
            }
            old.note(1, 4, "備份", 1);
            new.note(1, 5, "現有", 1);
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
                summary[2].contains("5 款（新增 1 款，覆寫 2 款）"),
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
                    "1\"現有\"",
                    "2\"備份\"",
                    "3\"現有\"",
                    "4\"備份\"",
                    "5\"現有\"",
                    "6\"備份\""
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
                "現有的最後一次讀取仍是最後一筆"
            );
            assert_eq!(
                list("prices", |p| format!("{} {}", p["at"], p["final_cents"])),
                ["1000 1000", "2000 800", "3000 900"]
            );
            assert_eq!(data["settings"]["filter"]["unplayed_only"], true);
            new.restore(&file).unwrap();
            assert_eq!(new.content(), after, "再還原一次，結果不變");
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
        // 這台電腦 5 小時前抓到原價；這次抓取有記錄，或和更早的同價所以沒有記錄。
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
            assert!(!trend.at_low && !trend.dropped, "顯示的仍是原價");
            assert_eq!(trend.low_cents, 500);
        }
    }

    #[test]
    fn read_order_is_kept_for_files_without_read_days() {
        // v0.5.0 的紀錄沒有讀取日期，最後一次讀取就是最後一筆紀錄。
        let mut new = Pc::new("old-reads-new");
        new.play(1, "2026-12-10", 100);
        new.app.history.export().unwrap();
        new.sabotage("history.sqlite", "DELETE FROM reads");
        let mut old = Pc::new("old-reads-old");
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
                // 先檢查過好的檔案，再換成壞的：不能還原先前那一份。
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
                assert!(err.contains("Steam 資料夾"), "{err}");
            }
            let target = steam.join("new.json");
            assert!(pc.app.export_backup(&target, Some(&steam)).is_err());
            assert!(!target.exists());
            // The App's own Steam folder is refused even when the caller passes none.
            pc.app.thumb_dirs.steam_root = Some(steam.clone());
            let err = pc.app.check_backup(&inside, None).unwrap_err();
            assert!(err.contains("Steam 資料夾"), "{err}");
            assert!(pc.app.export_backup(&target, None).is_err());
            assert!(!target.exists());
            assert!(pc.app.export_backup(&good, None).is_err(), "不覆寫");
            assert!(pc.app.import_notes(&good).is_err(), "註記匯入不收備份檔");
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
        assert!(text.contains("\"minutes\":200"), "排在前面的寫入都完成了");
        assert!(!text.contains("test-key"));
    }

    #[test]
    fn unavailable_databases_are_not_backed_up_as_empty() {
        with_lang(Lang::ZhTw, || {
            let mut pc = Pc::new("unavailable");
            let path = pc.file("backup.json");
            pc.app.history.close();
            let err = pc.app.export_backup(&path, None).unwrap_err();
            assert!(err.contains("歷史紀錄"), "{err}");
            pc.app.note_store = None;
            let err = pc.app.export_backup(&path, None).unwrap_err();
            assert!(err.contains("註記"), "{err}");
            assert!(!path.exists());
        });
    }

    #[test]
    fn settings_unread_at_start_are_not_backed_up_but_can_be_restored() {
        with_lang(Lang::ZhTw, || {
            let old = used("unread-old");
            let file = old.back_up("backup.json");
            let mut pc = Pc::new("unread");
            let view = pc.app.settings.snapshot("另一個檢視");
            pc.app.settings.views.push(view);
            pc.app.save_now();
            let path = pc.app.paths.settings.clone();
            let original = std::fs::read(&path).unwrap();
            // 啟動時被其他程式鎖住。
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, loss) = load_settings_report(&path);
            drop(lock);
            pc.app.settings = settings;
            pc.app.settings_need_backup = need_backup;
            pc.app.settings_loss = loss;
            let out = pc.file("out.json");
            for saved in [false, true] {
                if saved {
                    // 自動存檔會用預設設定蓋掉原檔，之後仍不是使用者的設定。
                    pc.app.save_now();
                }
                let err = pc.app.export_backup(&out, None).unwrap_err();
                assert!(err.contains("設定檔"), "{err}");
                assert!(!out.exists());
            }

            std::fs::write(&path, &original).unwrap();
            std::fs::remove_file(backup_path(&path)).unwrap();
            pc.app.settings_need_backup = true;
            pc.restore(&file).unwrap();
            assert_eq!(pc.content(), old.content());
            let kept = std::fs::read(backup_path(&path)).unwrap();
            assert_eq!(kept, original, "原設定檔有留下來");
            pc.app.export_backup(&out, None).unwrap();
        });
    }

    #[test]
    fn unread_settings_message_names_the_backup_really_made() {
        with_lang(Lang::ZhTw, || {
            let mut pc = Pc::new("unread-bak2");
            let path = pc.app.paths.settings.clone();
            let original = std::fs::read(&path).unwrap();
            // 以前留下的備份，內容不同。
            std::fs::write(backup_path(&path), "很久以前").unwrap();
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, loss) = load_settings_report(&path);
            drop(lock);
            pc.app.settings = settings;
            pc.app.settings_need_backup = need_backup;
            pc.app.settings_loss = loss;
            let out = pc.file("out.json");
            let err = pc.app.export_backup(&out, None).unwrap_err();
            assert!(!err.contains(".bak"), "原檔還在，重新開啟就好：{err}");
            assert!(err.contains("重新開啟"), "{err}");

            pc.app.save_now();
            let made = pc.file("settings.json.bak2");
            assert_eq!(std::fs::read(&made).unwrap(), original);
            let err = pc.app.export_backup(&out, None).unwrap_err();
            assert!(err.contains(&format!("{} ", made.display())), "{err}");
            assert!(!out.exists());
        });
    }

    /// 以 content 當設定檔重新啟動。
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
            for (i, bad) in [r#"{"views":[{"name":"我的檢視"}"#, "[1]"]
                .into_iter()
                .enumerate()
            {
                let mut pc = Pc::new(&format!("corrupt-{i}"));
                restart_with_settings(&mut pc, bad);
                let out = pc.file("out.json");
                let bak = backup_path(&pc.app.paths.settings);
                for _ in 0..2 {
                    let err = pc.app.export_backup(&out, None).unwrap_err();
                    assert!(err.contains("內容壞掉"), "{err}");
                    assert!(err.contains(&bak.display().to_string()), "{err}");
                    assert!(!out.exists());
                    // 用預設設定蓋掉原檔之後也一樣。
                    pc.app.save_now();
                }
                assert_eq!(std::fs::read_to_string(&bak).unwrap(), bad);
                pc.restore(&file).unwrap();
                pc.app.export_backup(&out, None).unwrap();
            }
        });
    }

    #[test]
    fn corrupt_settings_message_names_the_backup_made_later() {
        let mut pc = Pc::new("corrupt-late");
        // 備份位置被同名資料夾占住，啟動時備份失敗。
        let bak = backup_path(&pc.app.paths.settings);
        std::fs::create_dir(&bak).unwrap();
        restart_with_settings(&mut pc, "{");
        let out = pc.file("out.json");
        let err = pc.app.export_backup(&out, None).unwrap_err();
        assert!(err.contains("settings.json"), "{err}");
        assert!(!err.contains(".bak"), "還沒有備份：{err}");
        std::fs::remove_dir(&bak).unwrap();
        pc.app.save_now();
        let err = pc.app.export_backup(&out, None).unwrap_err();
        assert!(err.contains(&bak.display().to_string()), "{err}");
    }

    #[test]
    fn partly_unreadable_settings_are_backed_up_with_a_note() {
        with_lang(Lang::ZhTw, || {
            let note = "設定有部分內容讀不懂，沒有備份到";
            for bak_fails in [false, true] {
                let mut pc = Pc::new(&format!("partial-{bak_fails}"));
                if bak_fails {
                    std::fs::create_dir(backup_path(&pc.app.paths.settings)).unwrap();
                }
                restart_with_settings(&mut pc, r#"{"views": [{"name": "我的檢視"}, 5]}"#);
                let out = pc.file("out.json");
                let msg = pc.app.export_backup(&out, None).unwrap();
                assert!(msg.contains(note), "{msg}");
                let text = std::fs::read_to_string(&out).unwrap();
                assert!(text.contains("我的檢視"));
                pc.restore(&out).unwrap();
                let msg = pc.app.export_backup(&pc.file("again.json"), None).unwrap();
                assert!(!msg.contains(note), "{msg}");
            }
        });
    }

    /// 選了 choice、目前帳號是 account 的電腦的備份。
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
                (CollectionChoice::Library, false, Some("需要 API key")),
                (gone.clone(), true, Some("已不存在")),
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
                        assert!(msg.contains(reason) && msg.contains("所有收藏"), "{msg}");
                        assert_eq!(saved, CollectionChoice::AllCollections);
                    }
                    None => {
                        assert!(!msg.contains("所有收藏"), "{msg}");
                        assert_eq!(saved, choice);
                    }
                }
                pc.app.tick();
                assert!(pc.app.errors.lines().is_empty(), "只說一次");
            }
            // 換了帳號、又沒有 key：不必等收藏讀完。
            let (_old, file) = chosen("choice-old-key", &CollectionChoice::Library, 2);
            let mut pc = Pc::new("choice-key");
            let hour = std::time::Duration::from_secs(3600);
            pc.app.loader = Some(Loader::spawn(pc.dir.clone(), hour, || {}).unwrap());
            pc.app.accounts.push(second_account());
            pc.app.key = Source::Unavailable(Reason::NoKey);
            let msg = pc.restore(&file).unwrap();
            assert!(msg.contains("需要 API key"), "{msg}");
            // 換了帳號：收藏讀完才知道在不在。
            let (_old, file) = chosen("choice-old-switch", &gone, 2);
            let mut pc = Pc::new("choice-switch");
            pc.app.accounts.push(second_account());
            let msg = pc.restore(&file).unwrap();
            assert!(!msg.contains("所有收藏"), "還不知道：{msg}");
            pc.app.tick();
            assert!(pc.app.errors.lines().is_empty());
            pc.app.collections = Source::Ready(Vec::new());
            pc.app.fix_choice();
            pc.app.tick();
            pc.app.tick();
            let lines = pc.app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("已不存在"), "{lines:?}");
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
        assert_eq!(saved, Some(2), "不知道有哪些帳號");
        pc.app.accounts_loaded(accounts);
        assert_eq!(pc.app.settings.account_id, Some(2));
        assert_eq!(pc.app.note_of(1).text, "另一個帳號");
    }

    /// 還原 used 的備份到另一台有資料的電腦，中途失敗；回傳（還原前, 還原後, 訊息）。
    fn fail_restore(
        tag: &str,
        sabotage: impl FnOnce(&mut Pc),
    ) -> (serde_json::Value, serde_json::Value, String) {
        let old = used(&format!("{tag}-old"));
        let file = old.back_up("backup.json");
        let mut pc = Pc::new(tag);
        pc.note(1, 1, "現有", 1);
        pc.play(1, "2026-12-05", 1);
        let before = pc.content();
        sabotage(&mut pc);
        let msg = pc.restore(&file).unwrap_err();
        let after = pc.content();
        for saved in pc.saved() {
            assert!(msg.contains(&saved.display().to_string()), "{msg}");
            let mut empty = Pc::new(&format!("{tag}-empty"));
            empty.restore(&saved).unwrap();
            assert_eq!(empty.content(), before, "另存的檔案能還原");
        }
        (before, after, msg)
    }

    #[test]
    fn failures_before_the_first_commit_change_nothing() {
        with_lang(Lang::ZhTw, || {
            let block = |table: &str| {
                format!(
                    "CREATE TRIGGER no BEFORE INSERT ON {table}
                 BEGIN SELECT RAISE(ABORT, '磁碟已滿'); END"
                )
            };
            for (tag, db, table) in [
                ("fail-notes", "notes.sqlite", "notes"),
                ("fail-history", "history.sqlite", "prices"),
            ] {
                let (before, after, msg) = fail_restore(tag, |pc| pc.sabotage(db, &block(table)));
                assert_eq!(after, before, "{tag}");
                assert!(
                    msg.contains("現有資料不變") && msg.contains("磁碟已滿"),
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
            pc.note(1, 1, "現有", 1);
            let before = pc.content();
            let settings = pc.app.paths.settings.clone();
            pc.app.check_backup(&file, None).unwrap();
            pc.app.paths.settings = pc.file("沒有這個資料夾").join("settings.json");
            let msg = pc.app.restore_backup().unwrap_err();
            assert!(msg.contains("沒有還原"), "{msg}");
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
            assert!(msg.contains("只還原了遊玩與價格紀錄"), "{msg}");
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
                pc.note(1, 1, "現有", 1);
                old.note(1, 1, "備份", 2);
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
                assert_eq!(ids, [1, 2, 3], "設定不變");
            } else {
                assert_eq!(ids, [1, 3]);
                assert_eq!(sent, [[1, 3]], "新出現的遊戲要抓資料");
            }
            assert_eq!(pc.app.rows[0].recent_min, Some(60), "紀錄已還原");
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
            assert!(msg.contains("設定已套用，但存檔失敗"), "{msg}");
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
        assert_eq!(pc.app.settings.account_id, Some(1), "沒有帳號 2");
        assert_eq!(pc.app.note_of(1).text, "  結局很好\n第二行 ");
        pc.app.accounts.push(second_account());
        assert!(!pc.app.rows.is_empty());
        pc.restore(&file).unwrap();
        assert!(pc.app.rows.is_empty(), "不留著前一個帳號的列");
        assert_eq!(pc.app.settings.account_id, Some(2));
        assert_eq!(pc.app.note_of(1).text, "另一個帳號");
        let saved = load_settings(&pc.app.paths.settings);
        assert_eq!(saved.account_id, Some(2), "已存檔");
    }

    #[test]
    fn summary_in_both_languages() {
        let mut old = Pc::new("summary-old");
        let mut new = Pc::new("summary-new");
        let round = |new: &mut Pc, file: &Path, want: [&str; 6]| {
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
                "Playtime records: 0",
                "Price records: 0",
                "Settings: all current ones are replaced (includes 0 views)",
            ],
        );
        new.note(1, 1, "x", 1);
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
                    "備份日期：<date>（<version> 版）",
                    "帳號：1 個",
                    "註記：2 款（新增 1 款，覆寫 1 款）",
                    "遊玩紀錄：2 筆",
                    "價格紀錄：2 筆",
                    "設定：整份取代現有的，含 2 個檢視",
                ],
            );
        });
    }

    /// Texts that end with a colon go on with the words of Windows or SQLite.
    fn assert_texts(shown: &[String], want: &[String]) {
        assert_eq!(shown.len(), want.len(), "{shown:#?}");
        for (text, want) in shown.iter().zip(want) {
            if want.ends_with([' ', '：']) {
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
                    "已備份到 <0>",
                    "已備份到 <1>。設定有部分內容讀不懂，沒有備份到",
                    "啟動時沒有讀到設定檔，目前不是你的設定，所以沒有備份。請關閉程式，重新開啟後再備份",
                    "啟動時沒有讀到設定檔，目前不是你的設定，所以沒有備份。請關閉程式，用 old.bak 換回 settings.json，再開啟程式備份",
                    "啟動時設定檔的內容壞掉，目前不是你的設定，所以沒有備份。原檔在 old.bak；可以還原以前的備份，或關閉程式，把原檔修好後換回 settings.json，再開啟程式備份",
                    "請先檢查要還原的備份檔",
                    "找不到備份檔：",
                    "不能從 Steam 資料夾裡還原",
                    "讀取備份檔失敗：",
                    "註記檔無法開啟",
                    "註記檔無法開啟",
                    "讀取註記失敗：",
                    "讀取註記失敗：",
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
                    "已還原。還原前的資料另存在 <saved>",
                    "已還原。備份裡選的收藏已不存在；改顯示所有收藏。還原前的資料另存在 <saved>",
                    "註記與紀錄已還原；設定已套用，但存檔失敗，稍後會重試。還原前的資料另存在 <saved>",
                    "註記與紀錄已還原；設定已套用，但存檔失敗，稍後會重試。備份裡選的收藏需要 API key，請先設定；改顯示所有收藏。還原前的資料另存在 <saved>",
                    "已還原。備份裡選的收藏含不支援的條件（filterSpec 沒有格式版本、filterSpec 沒有 filterGroups）；改顯示所有收藏。還原前的資料另存在 <saved>",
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
                "還原失敗，現有資料不變：合併註記失敗：disk full。還原前的資料另存在 ",
                "只還原了遊玩與價格紀錄，註記與設定不變；再還原一次就能補完：",
                "現有資料另存失敗，沒有還原：",
                "。還原前的資料另存在 ",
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
