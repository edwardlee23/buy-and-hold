//! 程式的狀態與規則：不依賴介面框架，由 src/shell 交給前端顯示。
//!
//! 背景執行緒送來的事件由 tick 處理，使用者動作由 act 處理；兩者之後用 take_changes
//! 得知要不要通知前端重新取得狀態。

pub mod achievements;
pub mod action;
mod backup;
pub(crate) mod columns;
mod data;
pub mod details;
mod errors;
pub(crate) mod format;
mod game_history;
mod key;
mod menus;
mod notes;
mod score_options;
pub mod snapshot;
pub mod stats;
#[cfg(test)]
mod test_app;
mod thumbs;
mod views;
mod wishlist;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chrono::NaiveDate;

use crate::backup::Backup;
use crate::cache::{Cache, CacheLocation};
use crate::env::AppEnv;
use crate::fetch::parse::{OwnedGame, WishlistItem};
use crate::history::{History, PlaySource};
use crate::i18n::{Lang, join, lang};
use crate::model::{GameRow, Tag, migrate_legacy_tags};
use crate::notes::{NoteMap, NotesStore};
use crate::secrets::KeyStore;
use crate::settings::{
    CollectionChoice, Settings, SettingsLoss, back_up, load_settings_report, save_settings,
};
use crate::state::{Reason, Source};
use crate::steam::achievements::AchievementMap;
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{Collection, FriendLibraries, FriendLibrary};
use crate::steam::loader::{Loader, LoaderEvent};
use crate::steam::localconfig::LocalPlay;
use crate::steam::paths::Account;
use crate::t;
use crate::tag_names::TagNames;
use crate::worker::{self, Event, FriendResult, Job, KeyVersion, Notify};
pub use backup::default_backup_path;
use errors::ErrorLog;
use format::Pending;
pub use notes::{NoteEdit, default_port_path};
pub use thumbs::ThumbDirs;
use thumbs::Thumbs;

/// 設定變更後等這麼久沒有新變更才存檔。
const SAVE_DEBOUNCE: Duration = Duration::from_secs(1);
/// 上次存檔失敗時，等這麼久再試。
const SAVE_RETRY: Duration = Duration::from_secs(5);
/// 關閉程式時設定檔被鎖住，最多重試這麼久、每次間隔多久。
const CLOSE_RETRY_FOR: Duration = Duration::from_secs(1);
const CLOSE_RETRY_DELAY: Duration = Duration::from_millis(50);
/// 每隔多久比對一次 Steam 檔案的修改時間，變了就自動重讀。
const WATCH_INTERVAL: Duration = Duration::from_secs(5);

/// 程式自己的資料位置。
struct DataPaths {
    settings: PathBuf,
    cache: PathBuf,
    thumbs: PathBuf,
    /// 個人註記；和快取分開，刪快取不會刪到。
    notes: PathBuf,
    /// 遊玩紀錄；同樣抓不回來，不是快取。
    history: PathBuf,
}

fn data_paths(dir: &Path, errors: &mut Vec<String>) -> DataPaths {
    if let Err(e) = std::fs::create_dir_all(dir) {
        errors.push(t!("folder.not_created", path = dir.display(), error = e));
    }
    DataPaths {
        settings: dir.join("settings.json"),
        cache: dir.join("cache.sqlite"),
        thumbs: dir.join("thumbs"),
        notes: dir.join("notes.sqlite"),
        history: dir.join("history.sqlite"),
    }
}

/// 擁有遊戲的結果只在仍有 key、且屬於目前帳號時採用。
fn accept_owned(current_steamid64: Option<u64>, from: u64, has_key: bool) -> bool {
    has_key && current_steamid64 == Some(from)
}

/// 刻意不 derive Debug：key 只在記憶體中，不得被印出。
pub struct App {
    paths: DataPaths,
    settings: Settings,
    /// 最後一次變更設定的時間；None 表示已存檔。
    settings_dirty: Option<Instant>,
    /// 啟動時沒能讀到或備份 settings.json：存檔前要先備份成功，備份不了就不覆寫。
    settings_need_backup: bool,
    /// 啟動時 settings.json 讀不到或有壞掉的內容：不能備份成看起來完整的檔案。還原後為 None。
    settings_loss: Option<SettingsLoss>,
    /// 上次存檔失敗的訊息；None 表示上次成功。相同的失敗只提示一次。
    save_error: Option<String>,
    /// 背景讀取 Steam 檔案；找不到 Steam 時為 None。
    loader: Option<Loader>,
    /// 每次切換帳號加一，用來丟掉舊帳號的讀取結果。
    load_gen: u64,
    /// 表格顯示「載入中」而不是清單。
    loading: bool,
    accounts: Vec<Account>,
    /// 目前帳號的收藏；讀取中（含讀帳號清單）為 Loading，重讀失敗時沿用上次的資料。
    /// 沒讀到時不知道所選的收藏在不在，不改寫選擇。
    collections: Source<Vec<Collection>>,
    /// 目前帳號的遊玩資料（localconfig.vdf），和收藏一起讀。
    local: Source<HashMap<u32, LocalPlay>>,
    /// Steam appinfo.vdf 的資料；沒有可用的資料時相關條件無法計算。
    app_meta: Source<AppMetaMap>,
    /// 本機已安裝的 appid；沒有可用的資料時「已安裝」條件無法計算。
    installed: Source<HashSet<u32>>,
    /// 目前帳號在本機統計檔的成就完成度；沒有統計檔的遊戲不在裡面。
    /// 和收藏一起讀，重讀失敗時沿用上次的資料。
    achievements: Source<AchievementMap>,
    /// 目前帳號用 API 查到的完成度；本機沒有資料時才用。沒有 key 時是空的。
    api_achievements: AchievementMap,
    /// 擁有的遊戲（GetOwnedGames）；取得失敗時沿用上次的清單。
    owned: Source<HashMap<u32, OwnedGame>>,
    /// 目前帳號的願望清單（不需 key）；空的或不公開時是沒有舊資料的 Failed。
    wishlist: Source<Vec<WishlistItem>>,
    /// 動態收藏「好友」條件用的好友遊戲庫（依 accountid）。
    friends: FriendLibraries,
    key_store: Box<dyn KeyStore + Send>,
    /// API key：Ready 為有 key，Unavailable 為確定沒有；讀取認證管理員失敗時為 Failed，
    /// 這時不知道有沒有 key，不因此改寫所選的收藏。
    key: Source<String>,
    /// UI 自己的讀取連線（WAL，worker 可同時寫入）。
    cache: Option<Cache>,
    /// None when the environment does not allow network: there is no worker.
    jobs: Option<Sender<Job>>,
    key_version: KeyVersion,
    events: Receiver<Event>,
    /// 目前選擇的集合，已排序。
    rows: Vec<GameRow>,
    pending: HashMap<u32, Pending>,
    thumbs: Thumbs,
    thumb_dirs: ThumbDirs,
    /// 目前清單中出現過的標籤（依名稱排序、不重複）。
    all_tags: Vec<Tag>,
    /// 標籤 ID 對名稱；標籤清單拿到前是空的。
    tag_names: TagNames,
    progress: Option<(usize, usize)>,
    errors: ErrorLog,
    /// 目前帳號的個人註記；切換帳號時重讀。
    notes: Source<NoteMap>,
    /// 註記的資料庫；None 表示開不起來，本次不能編輯。
    note_store: Option<NotesStore>,
    /// 每天的遊玩時數紀錄。
    history: History,
    /// 檢查過、等使用者確認還原的備份。
    pending_restore: Option<Backup>,
    /// 還原的設定選的收藏；還不知道能不能用時留著，收藏讀到後再說明。
    restored_choice: Option<CollectionChoice>,
    /// 上次 tick 是哪一天；「近 30 天」跟著日期變，換日要重建清單。
    today: NaiveDate,
    /// 上次 take_changes 之後的變更：None 沒有，Some(true) 表示表格的列也變了。
    changes: Option<bool>,
    /// 已處理的使用者動作數，也是給前端的狀態版本：前端用它分辨收到的狀態是否已包含
    /// 某次動作的結果。
    version: u64,
}

impl App {
    /// 啟動：讀設定、開快取、啟動 worker 與背景讀取；帳號與收藏讀完後再送出第一批工作。
    /// notify 在背景有新事件時呼叫（可能來自任何執行緒），收到後要呼叫 tick。
    ///
    /// Without network access there is no worker, and nothing is asked of it.
    pub fn new(env: AppEnv, notify: Notify) -> Self {
        let mut errors = Vec::new();
        let paths = data_paths(&env.data_dir(), &mut errors);
        // Also sets the language, before any other thread starts: they use it too.
        let (settings, settings_problems, settings_need_backup, settings_loss) =
            load_settings_report(&paths.settings);
        errors.extend(settings_problems);
        let root = env.steam_root;
        // 先由 UI 建好資料表，再讓 worker 開第二條連線。檔案開不起來時改用
        // 具名的共享記憶體資料庫，並把同一個位置交給 worker，兩邊才讀寫同一份資料。
        let file = CacheLocation::File(paths.cache.clone());
        let (cache, location) = match file.open() {
            Ok(c) => (Some(c), file),
            Err(e) => {
                let temp = CacheLocation::new_shared_memory();
                match temp.open() {
                    Ok(c) => {
                        errors.push(t!("cache.temporary", error = e));
                        (Some(c), temp)
                    }
                    Err(e2) => {
                        errors.push(t!("cache.unavailable", error = e, temporary_error = e2));
                        (None, temp)
                    }
                }
            }
        };
        let key_version = KeyVersion::default();
        let (jobs, events) = if env.access.allows_network() {
            let (jobs, events) = worker::spawn(
                location,
                paths.thumbs.clone(),
                root.clone(),
                notify.clone(),
                key_version.clone(),
            );
            (Some(jobs), events)
        } else {
            (None, channel().1)
        };
        let key = match env.key_store.get() {
            Ok(Some(k)) if !k.trim().is_empty() => Source::Ready(k),
            Ok(_) => Source::Unavailable(Reason::NoKey),
            Err(e) => {
                errors.push(t!("key.not_read", error = e));
                Source::failed(e)
            }
        };
        let thumb_dirs = ThumbDirs {
            steam_root: root.clone(),
            own_dir: paths.thumbs.clone(),
        };
        let (note_store, note_problems) =
            NotesStore::open_or_recover(&paths.notes, chrono::Utc::now().timestamp());
        errors.extend(note_problems);
        let (history, history_problems) = History::open(
            &paths.history,
            chrono::Utc::now().timestamp(),
            notify.clone(),
        );
        errors.extend(history_problems);
        let loader = root.and_then(|r| {
            Loader::spawn(r, WATCH_INTERVAL, move || notify())
                .map_err(|e| errors.push(t!("steam.no_reader", error = e)))
                .ok()
        });
        let mut app = Self {
            paths,
            settings,
            settings_dirty: None,
            settings_need_backup,
            settings_loss,
            save_error: None,
            loader,
            load_gen: 0,
            loading: false,
            accounts: Vec::new(),
            collections: Source::NotLoaded,
            local: Source::NotLoaded,
            app_meta: Source::NotLoaded,
            installed: Source::NotLoaded,
            achievements: Source::NotLoaded,
            api_achievements: AchievementMap::new(),
            owned: Source::NotLoaded,
            wishlist: Source::NotLoaded,
            friends: FriendLibraries::new(),
            key_store: env.key_store,
            key,
            cache,
            jobs,
            key_version,
            events,
            rows: Vec::new(),
            pending: HashMap::new(),
            thumbs: Thumbs::default(),
            thumb_dirs,
            all_tags: Vec::new(),
            tag_names: TagNames::default(),
            progress: None,
            errors: ErrorLog::default(),
            notes: Source::NotLoaded,
            note_store,
            history,
            pending_restore: None,
            restored_choice: None,
            today: data::local_day(data::now_secs()),
            changes: None,
            version: 0,
        };
        for e in errors {
            app.push_error(e);
        }
        app.send(Job::TagNames(lang()));
        if app.loader.is_some() {
            app.request_accounts();
        } else {
            app.load_account();
        }
        app
    }

    /// 請背景讀帳號清單；沒有 Steam 讀取執行緒時不做事。
    fn request_accounts(&mut self) {
        let Some(loader) = &self.loader else {
            return;
        };
        loader.list_accounts();
        // 帳號清單讀完才會讀收藏與遊玩資料：先標成讀取中。
        self.collections.start_loading();
        self.local.start_loading();
        self.loading = true;
    }

    /// 帳號清單讀完：沿用上次的帳號，否則選最近登入的，再讀該帳號的資料。
    fn accounts_loaded(&mut self, accounts: Vec<Account>) {
        self.accounts = accounts;
        let remembered = self
            .settings
            .account_id
            .filter(|id| self.accounts.iter().any(|a| a.account_id == *id));
        let picked = remembered.or_else(|| {
            self.accounts
                .iter()
                .find(|a| a.most_recent)
                .or(self.accounts.first())
                .map(|a| a.account_id)
        });
        if picked != self.settings.account_id {
            self.settings.account_id = picked;
            self.mark_dirty();
        }
        self.load_account();
    }

    /// 處理背景送來的所有事件，並存檔到期的設定。
    pub fn tick(&mut self) {
        self.handle_new_day();
        self.handle_loader();
        self.handle_events();
        if let Some(msg) = self.restored_choice_problem() {
            self.push_error(msg);
        }
        for e in self.history.take_errors() {
            self.push_error(e);
        }
        self.save_if_due();
    }

    /// 換日了：「近 30 天」往後移一天，重建清單。
    fn handle_new_day(&mut self) {
        let today = data::local_day(data::now_secs());
        if self.today == today {
            return;
        }
        self.today = today;
        // 檔案沒變就不會重讀，但背景一直在比對，等於今天也讀過，時數沒變。
        if matches!(self.local, Source::Ready(_)) {
            self.record_play(PlaySource::Local);
        }
        self.rebuild_all(false);
    }

    /// 記下有變更；rows 為 true 表示表格的列也變了。
    fn touch(&mut self, rows: bool) {
        self.changes = Some(rows || self.changes == Some(true));
    }

    /// 上次呼叫之後有沒有變更；Some(true) 表示表格的列也變了。
    pub fn take_changes(&mut self) -> Option<bool> {
        self.changes.take()
    }

    /// 找縮圖的位置；讀圖檔不必鎖住 App。
    pub fn thumb_dirs(&self) -> ThumbDirs {
        self.thumb_dirs.clone()
    }

    /// 收背景讀取 Steam 檔案的結果。
    fn handle_loader(&mut self) {
        while let Some(ev) = self.loader.as_ref().and_then(Loader::try_recv) {
            self.touch(false);
            match ev {
                LoaderEvent::Accounts(Ok(accounts)) => self.accounts_loaded(accounts),
                LoaderEvent::Accounts(Err(e)) => {
                    // 可能只是暫時讀不到：記住的帳號不改寫，「重新抓取」時再讀一次。
                    self.push_error(e.to_string());
                    self.load_account();
                }
                LoaderEvent::Loaded(load) => self.apply_load(*load),
            }
        }
    }

    pub fn push_error(&mut self, msg: String) {
        self.errors.push(msg);
        self.touch(false);
    }

    /// Everything on screen has been reworded; also get what Steam has in the new language. What
    /// is in the cache is not fetched again, and other languages stand in for what is missing.
    fn language_changed(&mut self) {
        self.thumbs.language_changed();
        if !self.tag_names.has(lang()) {
            self.send(Job::TagNames(lang()));
        }
        self.request_achievements(false);
    }

    /// 標籤名稱清單到了：舊版的英文標籤篩選換成 ID（對不上的丟掉並提示），再重建清單。
    fn tag_names_loaded(&mut self, lists: Vec<(Lang, Vec<(u32, String)>)>) {
        let mut en = Vec::new();
        for (lang, names) in lists {
            if names.is_empty() {
                continue;
            }
            if lang == Lang::En {
                en.clone_from(&names);
            }
            self.tag_names.set(lang, names);
        }
        let en = en.as_slice();
        if !en.is_empty() {
            // 存起來的檢視也可能帶舊版標籤；和目前的篩選一起換，切換後才不會顯示「已修改」。
            let mut dropped_by_view = Vec::new();
            for v in &mut self.settings.views {
                if !v.filter.legacy_tags.is_empty() {
                    let dropped = migrate_legacy_tags(&mut v.filter, en);
                    if !dropped.is_empty() {
                        dropped_by_view.push(t!(
                            "old_tags.view",
                            view = v.name,
                            tags = join(&dropped)
                        ));
                    }
                    self.settings_dirty = Some(Instant::now());
                }
            }
            // 合成一則：錯誤列只留最近幾則，檢視多時分開提示會互相擠掉。
            if !dropped_by_view.is_empty() {
                // Each part can contain a list of its own.
                let views = dropped_by_view.join(&t!("list.group_separator"));
                self.push_error(t!("old_tags.removed_from_views", views = views));
            }
        }
        if !self.settings.filter.legacy_tags.is_empty() && !en.is_empty() {
            let dropped = migrate_legacy_tags(&mut self.settings.filter, en);
            if !dropped.is_empty() {
                self.push_error(t!(
                    "old_tags.removed",
                    count = dropped.len(),
                    tags = join(&dropped)
                ));
            }
            self.mark_dirty();
        }
        self.rebuild_all(false);
    }

    fn mark_dirty(&mut self) {
        self.settings_dirty = Some(Instant::now());
        self.touch(false);
    }

    fn save_now(&mut self) {
        match self.try_save() {
            Ok(()) => {
                self.settings_dirty = None;
                self.save_error = None;
            }
            Err(msg) => {
                // 保留待存標記：稍後由 save_if_due 重試，關閉程式時也會補存。
                self.mark_dirty();
                if self.save_error.as_ref() != Some(&msg) {
                    self.push_error(msg.clone());
                    self.save_error = Some(msg);
                }
            }
        }
    }

    /// 存檔；啟動時沒能讀到或備份原檔的話，先備份成功才覆寫。
    fn try_save(&mut self) -> Result<(), String> {
        if self.settings_need_backup {
            let bak = back_up(&self.paths.settings)
                .map_err(|e| t!("settings.backup_before_save_failed", error = e))?;
            self.settings_need_backup = false;
            if let Some(bak) = bak {
                self.push_error(t!("settings.backed_up_before_save", path = bak.display()));
                match &mut self.settings_loss {
                    Some(SettingsLoss::Unread(original)) => *original = Some(bak),
                    Some(SettingsLoss::Corrupt(original)) => *original = bak,
                    Some(SettingsLoss::Partial) | None => {}
                }
            }
        }
        save_settings(&self.paths.settings, &self.settings)
            .map_err(|e| t!("settings.save_failed", error = e))
    }

    /// 距離下次存檔還有多久；沒有要存的就是 None。
    pub fn save_wait(&self) -> Option<Duration> {
        let wait = match self.save_error {
            Some(_) => SAVE_RETRY,
            None => SAVE_DEBOUNCE,
        };
        Some(wait.saturating_sub(self.settings_dirty?.elapsed()))
    }

    fn save_if_due(&mut self) {
        if self.save_wait() == Some(Duration::ZERO) {
            self.save_now();
        }
    }

    /// 關閉程式前呼叫：存下還沒存的設定，並關閉註記與紀錄的資料庫。
    ///
    /// 程序結束時不會自動關閉資料庫，註記會留在 notes.sqlite-wal 裡；使用者只複製
    /// notes.sqlite 備份時就會少資料。
    pub fn close(&mut self) {
        // 防毒或備份軟體可能剛好鎖住設定檔；關閉後沒有下次，所以在這裡短暫重試。
        let start = Instant::now();
        while self.settings_dirty.is_some() {
            self.save_now();
            if self.settings_dirty.is_none() || start.elapsed() >= CLOSE_RETRY_FOR {
                break;
            }
            std::thread::sleep(CLOSE_RETRY_DELAY);
        }
        self.note_store = None;
        self.history.close();
    }

    fn send(&mut self, job: Job) {
        if let Some(jobs) = &self.jobs
            && jobs.send(job).is_err()
        {
            self.push_error(t!("fetch.stopped"));
        }
    }

    /// 目前可用的收藏（沒有時為空）。
    fn cols(&self) -> &[Collection] {
        self.collections.value().map_or(&[], Vec::as_slice)
    }

    /// 正在背景讀取帳號清單或目前帳號的收藏與遊玩資料。
    fn local_loading(&self) -> bool {
        self.collections.is_loading()
    }

    fn current_account(&self) -> Option<&Account> {
        let id = self.settings.account_id?;
        self.accounts.iter().find(|a| a.account_id == id)
    }

    fn request_owned(&mut self) {
        let Some(steamid64) = self.current_account().map(|a| a.steamid64) else {
            return;
        };
        match self.key.value().cloned() {
            // Without a worker no answer comes: do not show the list as loading.
            Some(_) if self.jobs.is_none() => {}
            Some(key) => {
                self.owned.start_loading();
                self.send(Job::OwnedGames {
                    key,
                    steamid64,
                    key_version: self.key_version.load(Ordering::Relaxed),
                });
            }
            None => self.owned = Source::Unavailable(Reason::NoKey),
        }
    }

    /// 請 worker 抓動態收藏「好友」條件裡的好友遊戲庫（只抓條件裡出現的好友；
    /// 快取 1 天內的不重抓）。refresh 時連已有結果的也再問一次，抓取失敗的會改回等待中。
    fn request_friends(&mut self, refresh: bool) {
        if self.jobs.is_none() {
            return;
        }
        let Some(key) = self.key.value().cloned() else {
            return;
        };
        let mut ids: Vec<u32> = self
            .cols()
            .iter()
            .filter_map(|c| c.filter.as_ref())
            .flat_map(|f| f.friend_ids())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|a| refresh || !self.friends.contains_key(a));
        if ids.is_empty() {
            return;
        }
        for a in &ids {
            let state = self.friends.entry(*a).or_default();
            // 已有結果（含失敗但留著上次結果）的照常顯示；沒有的改成抓取中。
            if state.value().is_none() {
                state.start_loading();
            }
        }
        self.send(Job::FriendGames {
            key,
            accountids: ids,
        });
    }

    fn handle_events(&mut self) {
        let mut updated = HashSet::new();
        while let Ok(ev) = self.events.try_recv() {
            self.touch(false);
            match ev {
                Event::Progress { done, total } => {
                    self.progress = (done < total).then_some((done, total));
                }
                Event::AppUpdated(appid) => {
                    updated.insert(appid);
                }
                Event::ThumbReady(appid, _) => {
                    self.thumbs.ready(appid);
                    self.touch(true);
                }
                Event::ThumbFailed(appid) => {
                    self.thumbs.failed(appid);
                    self.touch(true);
                }
                Event::Owned { steamid64, .. }
                    if !accept_owned(
                        self.current_account().map(|a| a.steamid64),
                        steamid64,
                        self.key.value().is_some(),
                    ) =>
                {
                    // 切換帳號前送出的請求，或 key 已刪除：丟掉。
                }
                Event::Owned {
                    result: Ok(games), ..
                } => {
                    self.owned.apply(Ok::<_, String>(
                        games.into_iter().map(|g| (g.appid, g)).collect(),
                    ));
                    self.record_play(PlaySource::Owned);
                    // 動態收藏的成員此時才算得出來，可能多出新的 appid，一律請 worker 補齊
                    // （只抓沒有或過期的快取）。
                    self.rebuild_all(true);
                    self.request_achievements(false);
                    updated.clear();
                }
                Event::Owned {
                    result: Err(msg), ..
                } => {
                    self.push_error(msg.clone());
                    self.owned.apply(Err(msg));
                    // 有上次的清單就沿用，顯示的列不變。沒有時選擇保持「整個收藏庫」或動態收藏
                    // （不存檔覆寫），本次執行先顯示所有收藏；等擁有清單期間沒送過抓取工作，
                    // 這時要為顯示的列補送。
                    let refresh = match self.owned.value() {
                        Some(_) => false,
                        None => data::needs_owned(&self.settings.collection, self.cols()),
                    };
                    self.rebuild_all(refresh);
                    updated.clear();
                }
                Event::FriendGames { .. } if self.key.value().is_none() => {
                    // key 已刪除：丟掉。
                }
                Event::FriendGames { accountid, result } => {
                    let result = match result {
                        FriendResult::Owned(apps) => {
                            Ok(FriendLibrary::Owned(apps.into_iter().collect()))
                        }
                        FriendResult::Private => Ok(FriendLibrary::Private),
                        FriendResult::Failed(msg) => {
                            self.push_error(t!("friends.fetch_failed", error = msg));
                            Err(msg)
                        }
                    };
                    // 失敗時沿用上次的結果（Failed 帶著它），成員不變就不重建。
                    let state = self.friends.entry(accountid).or_default();
                    let before = state.clone();
                    state.apply(result);
                    if !state.same_data(&before) {
                        // 動態收藏的成員可能變了，補齊新的 appid（只抓沒有或過期的快取）。
                        self.rebuild_all(true);
                        updated.clear();
                    }
                }
                Event::Achievements {
                    accountid,
                    appid,
                    done,
                } => {
                    if self.achievements_fetched(accountid, appid, done) {
                        updated.insert(appid);
                    }
                }
                Event::Wishlist { steamid64, result } => self.wishlist_loaded(steamid64, result),
                Event::TagNames(lists) => self.tag_names_loaded(lists),
                Event::Error(msg) => self.push_error(msg),
            }
        }
        if !updated.is_empty() {
            self.update_rows(&updated);
        }
    }

    /// 「重新抓取」：只補沒有或過期的資料。
    fn refresh(&mut self) {
        // 順便重讀本機的收藏與遊玩資料；有變時 apply_load 會再補新的 appid。
        // 沒有帳號（例如帳號清單沒讀到）時改為重讀帳號清單。
        if !self.local_loading() {
            if self.accounts.is_empty() {
                self.request_accounts();
            } else if let Some(loader) = &self.loader {
                loader.reload();
            }
        }
        self.send_prices();
        if let Some(ids) = self.visible_appids().filter(|ids| !ids.is_empty()) {
            self.send(Job::Refresh(lang(), ids));
        }
        // 放在上面的 Refresh 之後：沒有舊清單時，等擁有清單期間算不出顯示的 appid。
        if !self.owned.is_loading() {
            self.request_owned();
        }
        self.request_wishlist();
        self.request_achievements(true);
        // 目前語言的標籤清單沒拿到，或英文清單沒拿到而舊版標籤篩選（含檢視裡的）還沒轉換：再要一次。
        let s = &self.settings;
        let unconverted = std::iter::once(&s.filter)
            .chain(s.views.iter().map(|v| &v.filter))
            .any(|f| !f.legacy_tags.is_empty());
        if !self.tag_names.has(lang()) || unconverted {
            self.send(Job::TagNames(lang()));
        }
        self.request_friends(true);
        self.show_loading_if_waiting();
    }
}

#[cfg(test)]
mod tests {
    use super::action::Action;
    use super::test_app::{FakeKeyStore, add_collection, app, col, friend_col, refreshed};
    use super::*;
    use crate::env::Access;
    use crate::i18n::{self, Lang, with_lang};
    use crate::settings::{backup_path, hold_for_test};

    #[test]
    fn owned_failure_refreshes_rows_shown_instead() {
        for choice in [
            CollectionChoice::Library,
            CollectionChoice::One("uc-d".into()),
        ] {
            let (mut app, job_rx, ev_tx) = app();
            app.settings.collection = choice.clone();
            app.owned.start_loading();
            app.rebuild_all(true);
            assert!(app.loading, "等擁有清單時顯示載入中：{choice:?}");
            ev_tx
                .send(Event::Owned {
                    steamid64: 1,
                    result: Err("x".into()),
                })
                .unwrap();
            app.handle_events();
            assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [1, 2]);
            assert_eq!(refreshed(&job_rx), [vec![1, 2]], "{choice:?}");
            assert_eq!(app.settings.collection, choice, "不改設定");
        }
    }

    #[test]
    fn owned_refetch_failure_keeps_previous_list() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::Library;
        app.owned = Source::Ready([(5, owned_game(5))].into());
        app.request_owned();
        assert!(app.owned.is_loading());
        app.rebuild_all(false);
        assert!(!app.loading, "有上次的清單就不顯示載入中");
        assert_eq!(shown(&app), [5]);
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Err("HTTP 錯誤：500".into()),
            }],
        );
        assert_eq!(shown(&app), [5], "沿用上次的清單");
        assert_eq!(app.owned.error().as_deref(), Some("HTTP 錯誤：500"));
        assert!(has_error(&app, "HTTP 錯誤：500"), "仍提示使用者");
        assert!(refreshed(&jobs).is_empty(), "顯示的列沒變，不重送");
        assert_eq!(app.settings.collection, CollectionChoice::Library);
    }

    #[test]
    fn owned_failure_does_not_refetch_when_choice_needs_no_owned_list() {
        let (mut app, job_rx, ev_tx) = app();
        app.settings.collection = CollectionChoice::One("uc-a".into());
        app.owned.start_loading();
        app.rebuild_all(true);
        assert_eq!(refreshed(&job_rx), [vec![1, 2]]);
        ev_tx
            .send(Event::Owned {
                steamid64: 1,
                result: Err("x".into()),
            })
            .unwrap();
        app.handle_events();
        assert!(refreshed(&job_rx).is_empty(), "清單沒變，不重送");
    }

    fn shown(app: &App) -> Vec<u32> {
        app.rows.iter().map(|r| r.appid).collect()
    }

    /// 送出事件後讓 App 處理一輪。
    fn deliver(app: &mut App, ev_tx: &Sender<Event>, events: Vec<Event>) {
        for ev in events {
            ev_tx.send(ev).unwrap();
        }
        app.handle_events();
    }

    fn owned_game(appid: u32) -> OwnedGame {
        OwnedGame {
            appid,
            name: format!("G{appid}"),
            playtime_min: 0,
            last_played: None,
        }
    }

    fn has_error(app: &App, needle: &str) -> bool {
        app.errors.lines().iter().any(|l| l.contains(needle))
    }

    #[test]
    fn progress_is_shown_only_while_unfinished() {
        let (mut app, _jobs, ev_tx) = app();
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Progress { done: 1, total: 3 }],
        );
        assert_eq!(app.progress, Some((1, 3)));
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Progress { done: 3, total: 3 }],
        );
        assert_eq!(app.progress, None);
    }

    #[test]
    fn app_updated_rebuilds_only_those_rows() {
        let (mut app, _jobs, ev_tx) = app();
        app.rebuild_all(false);
        let cache = app.cache.as_ref().unwrap();
        for (id, name) in [(1, "Alpha"), (2, "Beta")] {
            let body = format!(r#"{{"id":{id},"success":1,"name":"{name}","type":0}}"#);
            cache
                .put_ok(id, crate::cache::Source::StoreItems(Lang::ZhTw), &body, 1)
                .unwrap();
        }
        deliver(&mut app, &ev_tx, vec![Event::AppUpdated(1)]);
        let names: Vec<&str> = app.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names[0], "Alpha");
        assert_ne!(names[1], "Beta", "沒收到更新的列不重建");
    }

    #[test]
    fn owned_list_rebuilds_rows_and_refreshes() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::Library;
        app.owned.start_loading();
        app.rebuild_all(true);
        assert!(app.loading && refreshed(&jobs).is_empty());
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Ok(vec![owned_game(5), owned_game(6)]),
            }],
        );
        assert!(matches!(app.owned, Source::Ready(_)) && !app.loading);
        assert_eq!(shown(&app), [5, 6]);
        assert_eq!(refreshed(&jobs), [vec![5, 6]]);
    }

    #[test]
    fn owned_list_for_other_account_or_after_key_removed_is_dropped() {
        let (mut app, jobs, ev_tx) = app();
        app.owned.start_loading();
        let owned = |steamid64| Event::Owned {
            steamid64,
            result: Ok(vec![owned_game(5)]),
        };
        deliver(&mut app, &ev_tx, vec![owned(2)]);
        assert!(app.owned.is_waiting(), "別的帳號");
        app.key = Source::Unavailable(Reason::NoKey);
        deliver(&mut app, &ev_tx, vec![owned(1)]);
        assert!(app.owned.is_waiting(), "key 已刪除");
        assert!(refreshed(&jobs).is_empty());
    }

    #[test]
    fn friend_library_change_rebuilds_once() {
        with_lang(Lang::ZhTw, || {
            let (mut app, jobs, ev_tx) = app();
            let failed = || Event::FriendGames {
                accountid: 9,
                result: FriendResult::Failed("逾時".into()),
            };
            deliver(&mut app, &ev_tx, vec![failed()]);
            assert!(app.friends[&9].error().is_some() && app.friends[&9].value().is_none());
            assert!(has_error(&app, "抓取好友的遊戲庫失敗：逾時"));
            assert_eq!(refreshed(&jobs), [vec![1, 2]]);
            deliver(&mut app, &ev_tx, vec![failed()]);
            assert!(refreshed(&jobs).is_empty(), "狀態沒變不重建");
            deliver(
                &mut app,
                &ev_tx,
                vec![Event::FriendGames {
                    accountid: 9,
                    result: FriendResult::Owned(vec![1]),
                }],
            );
            assert_eq!(
                app.friends.get(&9),
                Some(&Source::Ready(FriendLibrary::Owned(HashSet::from([1]))))
            );
            assert_eq!(refreshed(&jobs), [vec![1, 2]]);
        });
    }

    #[test]
    fn friend_library_dropped_after_key_removed() {
        let (mut app, jobs, ev_tx) = app();
        app.key = Source::Unavailable(Reason::NoKey);
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::FriendGames {
                accountid: 9,
                result: FriendResult::Private,
            }],
        );
        assert!(!app.friends.contains_key(&9));
        assert!(refreshed(&jobs).is_empty());
    }

    #[test]
    fn tag_names_and_errors_are_taken() {
        let (mut app, _jobs, ev_tx) = app();
        assert!(!app.tag_names.has(Lang::ZhTw));
        deliver(
            &mut app,
            &ev_tx,
            vec![
                Event::TagNames(vec![(Lang::ZhTw, vec![(19, "動作".into())])]),
                Event::Error("測試錯誤".into()),
            ],
        );
        assert!(app.tag_names.has(Lang::ZhTw));
        assert!(has_error(&app, "測試錯誤"));
    }

    /// A list that could not be fetched is empty: it does not replace one that is there.
    #[test]
    fn tag_names_are_added_per_language() {
        let (mut app, _jobs, ev_tx) = app();
        let list = |name: &str| vec![(19, name.to_owned())];
        for lists in [
            vec![(Lang::ZhTw, list("動作")), (Lang::En, list("Action"))],
            vec![(Lang::Ja, list("アクション")), (Lang::En, vec![])],
        ] {
            deliver(&mut app, &ev_tx, vec![Event::TagNames(lists)]);
        }
        let name = |lang| with_lang(lang, || app.tag_names.name(19));
        assert_eq!(name(Lang::En), "Action");
        assert_eq!(name(Lang::ZhTw), "動作");
        assert_eq!(name(Lang::Ja), "アクション");
    }

    #[test]
    fn unmatched_legacy_tags_in_views_are_reported() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, ev_tx) = app();
            let view = |name: &str, tags: &[&str]| {
                let mut v = app.settings.snapshot(name);
                v.filter.legacy_tags = tags.iter().map(|t| t.to_string()).collect();
                v
            };
            app.settings.views = vec![
                view("甲", &["Action", "Gone", "Lost"]),
                view("乙", &["Action"]),
                view("丙", &["Old"]),
            ];
            deliver(
                &mut app,
                &ev_tx,
                vec![Event::TagNames(vec![(
                    Lang::En,
                    vec![(19, "Action".into())],
                )])],
            );
            assert_eq!(app.settings.views[0].filter.tag_ids, [19]);
            assert!(app.settings_dirty.is_some(), "要存檔");
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("檢視「甲」少了 Gone、Lost"), "{lines:?}");
            assert!(lines[0].contains("檢視「丙」少了 Old"), "{lines:?}");
            assert!(!lines[0].contains("「乙」"), "{lines:?}");
        });
    }

    #[test]
    fn choosing_collection_saves_and_refreshes() {
        let (mut app, jobs, _ev_tx) = app();
        let mut cols = app.cols().to_vec();
        cols.push(col("uc-b", &[3], false));
        app.collections = Source::Ready(cols);
        let choice = CollectionChoice::One("uc-b".into());
        app.act(Action::Collection {
            choice: choice.clone(),
        });
        assert_eq!(app.settings.collection, choice);
        assert!(app.settings_dirty.is_some(), "要存檔");
        assert_eq!(shown(&app), [3]);
        assert_eq!(refreshed(&jobs), [vec![3]]);
    }

    /// 設定檔放在自己的暫存資料夾的 App；測試結束時要自行刪掉資料夾。
    fn app_with_settings_file(tag: &str, content: &str) -> (App, PathBuf) {
        let dir = std::env::temp_dir().join(format!("scs-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, _jobs, _ev_tx) = app();
        app.paths.settings = dir.join("settings.json");
        std::fs::write(&app.paths.settings, content).unwrap();
        (app, dir)
    }

    #[test]
    fn settings_unreadable_at_start_are_backed_up_before_first_save() {
        with_lang(Lang::ZhTw, || {
            let original = r#"{"account_id":7,"views":[{"name":"我的檢視"}]}"#;
            let (mut app, dir) = app_with_settings_file("unreadable", original);
            let path = app.paths.settings.clone();
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, _) = load_settings_report(&path);
            drop(lock);
            app.settings = settings;
            app.settings_need_backup = need_backup;
            // 帳號和預設值不同，自動排定存檔。
            app.accounts_loaded(app.accounts.clone());
            assert!(app.settings_dirty.is_some());
            app.save_now();
            assert!(app.settings_dirty.is_none());
            let bak = backup_path(&path);
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
            assert!(has_error(&app, "已備份為"));
            // 之後的存檔不再備份。
            app.save_now();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn settings_are_not_overwritten_when_backup_fails() {
        with_lang(Lang::ZhTw, || {
            let (mut app, dir) = app_with_settings_file("nobak", "原檔");
            let path = app.paths.settings.clone();
            app.settings_need_backup = true;
            app.mark_dirty();
            // 讀不到原檔（不能備份），但改名覆寫會成功。
            let lock = hold_for_test(&path, 4);
            app.save_now();
            drop(lock);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "原檔");
            assert!(app.settings_dirty.is_some(), "留待重試");
            assert!(has_error(&app, "備份失敗"), "{:?}", app.errors.lines());
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn failed_save_stays_pending_and_is_saved_on_exit() {
        with_lang(Lang::ZhTw, || {
            let (mut app, dir) = app_with_settings_file("retry", "{}");
            let path = app.paths.settings.clone();
            let lock = hold_for_test(&path, 1);
            app.mark_dirty();
            app.save_now();
            assert!(app.settings_dirty.is_some(), "保留待存標記");
            assert!(
                app.save_wait().is_some_and(|w| w > SAVE_DEBOUNCE),
                "失敗後隔久一點再試"
            );
            app.save_now();
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(
                lines[0].contains("設定存檔失敗") && !lines[0].contains('×'),
                "相同的失敗只提示一次：{lines:?}"
            );
            drop(lock);
            app.close();
            assert!(app.settings_dirty.is_none());
            let saved = load_settings_report(&path).0;
            assert_eq!(saved.account_id, Some(1), "關閉時補存");
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn close_waits_for_briefly_locked_settings() {
        let (mut app, dir) = app_with_settings_file("close-brief", "{}");
        let path = app.paths.settings.clone();
        let lock = hold_for_test(&path, 1);
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(lock);
        });
        app.mark_dirty();
        app.close();
        holder.join().unwrap();
        let saved = load_settings_report(&path).0;
        assert_eq!(saved.account_id, Some(1), "{:?}", app.errors.lines());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn close_gives_up_on_settings_that_stay_locked() {
        let (mut app, dir) = app_with_settings_file("close-locked", "原檔");
        let path = app.paths.settings.clone();
        let lock = hold_for_test(&path, 1);
        app.mark_dirty();
        let start = Instant::now();
        app.close();
        let took = start.elapsed();
        drop(lock);
        assert!(took >= CLOSE_RETRY_FOR, "太早放棄：{took:?}");
        // 上限放寬：只要不是一直重試就好，機器忙碌時才不會誤報。
        assert!(took < CLOSE_RETRY_FOR * 15, "關閉太久：{took:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "原檔");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 沒有記住的帳號時選最近登入的，不是清單上的第一個。
    #[test]
    fn first_start_picks_most_recent_account() {
        let (mut app, _jobs, _ev_tx) = app();
        app.settings.account_id = None;
        let account = |account_id: u32, most_recent| Account {
            steamid64: account_id.into(),
            account_id,
            persona_name: String::new(),
            most_recent,
        };
        app.accounts_loaded(vec![account(1, false), account(2, true)]);
        assert_eq!(app.settings.account_id, Some(2));
    }

    #[test]
    fn switching_account_clears_previous_account_data() {
        let (mut app, _jobs, _ev_tx) = app();
        app.accounts.push(Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.owned = Source::Ready(HashMap::new());
        let g = app.load_gen;
        app.act(Action::Account { id: 2 });
        assert_eq!(app.settings.account_id, Some(2));
        assert!(app.settings_dirty.is_some(), "要存檔");
        assert_eq!(app.load_gen, g + 1, "舊帳號的讀取結果之後會被丟掉");
        assert!(app.cols().is_empty() && app.owned.value().is_none());
    }

    #[test]
    fn refresh_requests_shown_apps_and_missing_tag_names() {
        let (mut app, jobs, _ev_tx) = app();
        app.act(Action::Refresh);
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Refresh(_, ids) if ids == &[1, 2]))
        );
        assert!(
            sent.iter().any(|j| matches!(j, Job::TagNames(_))),
            "沒有標籤清單"
        );

        app.tag_names = TagNames::new(&[(19, "動作".into())], &[]);
        app.act(Action::Refresh);
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j, Job::TagNames(Lang::En))),
            "only the list of another language"
        );
        app.tag_names.set(Lang::En, vec![(19, "Action".into())]);
        app.act(Action::Refresh);
        assert!(
            !jobs.try_iter().any(|j| matches!(j, Job::TagNames(_))),
            "已有標籤清單就不再要"
        );
    }

    /// 目前的篩選或任一檢視還有沒轉換的舊標籤：重新抓取要再要標籤清單，拿到後轉換並存檔。
    #[test]
    fn refresh_retries_tag_names_until_legacy_tags_are_converted() {
        for in_view in [false, true] {
            let (mut app, jobs, ev_tx) = app();
            app.tag_names = TagNames::new(&[(492, "獨立".into())], &[]);
            app.settings.views = vec![app.settings.snapshot("甲")];
            let legacy = vec!["Indie".to_string()];
            if in_view {
                app.settings.views[0].filter.legacy_tags = legacy;
            } else {
                app.settings.filter.legacy_tags = legacy;
            }
            app.act(Action::Refresh);
            assert!(
                jobs.try_iter().any(|j| matches!(j, Job::TagNames(_))),
                "in_view={in_view}"
            );
            assert!(app.settings_dirty.is_none());
            deliver(
                &mut app,
                &ev_tx,
                vec![Event::TagNames(vec![(
                    Lang::En,
                    vec![(492, "Indie".into())],
                )])],
            );
            let filter = if in_view {
                &app.settings.views[0].filter
            } else {
                &app.settings.filter
            };
            assert_eq!(filter.tag_ids, [492], "in_view={in_view}");
            assert!(app.settings_dirty.is_some(), "要存檔：in_view={in_view}");
        }
    }

    /// 所選的清單先前取不到、退回顯示所有收藏；重新抓取後要等新資料，不能留著退回的列。
    #[test]
    fn refresh_shows_loading_instead_of_the_fallback_list() {
        for (choice, owned) in [
            (CollectionChoice::Library, Source::failed("逾時")),
            (CollectionChoice::One("uc-d".into()), Source::failed("逾時")),
            (CollectionChoice::Wishlist, Source::Ready(HashMap::new())),
            (
                CollectionChoice::One("uc-f".into()),
                Source::Ready([(5, owned_game(5))].into()),
            ),
        ] {
            let (mut app, jobs, _ev_tx) = app();
            add_collection(&mut app, friend_col("uc-f"));
            app.settings.collection = choice.clone();
            app.owned = owned;
            app.wishlist = Source::failed("逾時");
            app.friends.insert(111, Source::failed("逾時"));
            app.rebuild_all(false);
            assert!(!app.loading, "{choice:?}");
            assert_eq!(shown(&app), [1, 2], "{choice:?}：退回所有收藏");
            app.act(Action::Refresh);
            assert!(app.loading && app.rows.is_empty(), "{choice:?}");
            assert_eq!(
                refreshed(&jobs),
                [vec![1, 2]],
                "{choice:?}：原本顯示的列仍補抓"
            );
        }
    }

    fn owned_requests(jobs: &Receiver<Job>) -> usize {
        jobs.try_iter()
            .filter(|j| matches!(j, Job::OwnedGames { .. }))
            .count()
    }

    #[test]
    fn refresh_requests_owned_list_again_after_failure() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::Library;
        app.request_owned();
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Err("HTTP 錯誤：500".into()),
            }],
        );
        jobs.try_iter().for_each(drop);
        app.act(Action::Refresh);
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert_eq!(
            sent.iter()
                .filter(|j| matches!(j, Job::OwnedGames { .. }))
                .count(),
            1,
            "重新抓取要再要一次"
        );
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Refresh(_, ids) if ids == &[1, 2])),
            "顯示中的列仍要補抓"
        );
        app.act(Action::Refresh);
        assert_eq!(owned_requests(&jobs), 0, "還在等結果時不重複要");
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Ok(vec![owned_game(5)]),
            }],
        );
        assert_eq!(shown(&app), [5]);
    }

    #[test]
    fn refresh_keeps_previous_owned_list_until_new_one_arrives() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::Library;
        app.owned = Source::Ready([(5, owned_game(5))].into());
        app.rebuild_all(false);
        app.act(Action::Refresh);
        assert_eq!(owned_requests(&jobs), 1);
        app.rebuild_all(false);
        assert!(!app.loading, "期間沿用舊清單");
        assert_eq!(shown(&app), [5]);
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Ok(vec![owned_game(5), owned_game(6)]),
            }],
        );
        assert_eq!(shown(&app), [5, 6], "新買的遊戲出現");
    }

    /// 假的 Steam 根目錄；離開作用域（含 panic）時清除。
    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 處理背景讀檔的結果，直到條件成立。
    fn wait_loader(app: &mut App, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(start.elapsed() < Duration::from_secs(10), "等背景讀檔逾時");
            app.handle_loader();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn account_list_failure_keeps_remembered_account_and_refresh_recovers() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("scs-ui-accounts-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        for dir in ["config", "userdata/1", "userdata/2"] {
            std::fs::create_dir_all(root.0.join(dir)).unwrap();
        }
        let (mut app, _jobs, _ev_tx) = app();
        // 樣本裡最近登入的是帳號 2；記住的是帳號 1。
        app.accounts.clear();
        let loader = Loader::spawn(root.0.clone(), Duration::from_secs(3600), || {}).unwrap();
        loader.list_accounts();
        app.loader = Some(loader);
        app.collections.start_loading();
        wait_loader(&mut app, |a| !a.local_loading());
        assert!(
            has_error(&app, "loginusers.vdf"),
            "{:?}",
            app.errors.lines()
        );
        assert!(!app.loading, "讀不到帳號清單時不停在載入中");
        assert_eq!(app.settings.account_id, Some(1), "記住的帳號不變");
        assert!(app.settings_dirty.is_none(), "不改寫設定");

        std::fs::write(
            root.0.join("config/loginusers.vdf"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/loginusers.vdf"
            )),
        )
        .unwrap();
        app.act(Action::Refresh);
        assert!(app.local_loading(), "重讀帳號清單時是讀取中");
        wait_loader(&mut app, |a| !a.accounts.is_empty());
        assert_eq!(app.accounts.len(), 2);
        assert_eq!(app.current_account().map(|a| a.account_id), Some(1));
        assert!(app.settings_dirty.is_none());
    }

    #[test]
    fn refresh_rereads_steam_files() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("scs-ui-reread-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        let dir = root.0.join("userdata/1/config/cloudstorage");
        std::fs::create_dir_all(&dir).unwrap();
        let put = |appid: u32| {
            let json = format!(
                r#"[["user-collections.uc-a", {{"value": "{{\"id\":\"uc-a\",\"name\":\"甲\",\"added\":[{appid}]}}"}}]]"#
            );
            std::fs::write(dir.join("cloud-storage-namespace-1.json"), json).unwrap();
        };
        put(1);
        let (mut app, _jobs, _ev_tx) = app();
        // 監看間隔很長：只有「重新抓取」會重讀。
        app.loader = Some(Loader::spawn(root.0.clone(), Duration::from_secs(3600), || {}).unwrap());
        app.load_account();
        wait_loader(&mut app, |a| !a.local_loading());
        assert_eq!(shown(&app), [1]);
        put(2);
        app.act(Action::Refresh);
        wait_loader(&mut app, |a| shown(a) == [2]);
    }

    #[test]
    fn owned_list_playtime_is_recorded() {
        let (mut app, _jobs, ev_tx) = app();
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                result: Ok(vec![owned_game(1)]),
            }],
        );
        assert_eq!(app.rows[0].recent_min, Some(0), "第一筆是基準");
        assert_eq!(app.rows[1].recent_min, None, "沒有紀錄");
    }

    /// 紀錄存在檔案裡的 App；資料夾在 TempRoot 離開作用域時刪掉，所以要比 App 晚丟掉。
    fn app_with_history_file(tag: &str) -> (TempRoot, App) {
        let root =
            TempRoot(std::env::temp_dir().join(format!("scs-ui-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(&root.0).unwrap();
        let (mut app, _jobs, _ev_tx) = app();
        app.paths.history = root.0.join("history.sqlite");
        let (history, problems) = History::open(&app.paths.history, 5, std::sync::Arc::new(|| {}));
        assert!(problems.is_empty(), "{problems:?}");
        app.history = history;
        app.owned = Source::Ready([(5, owned_game(5))].into());
        (root, app)
    }

    #[test]
    fn closing_finishes_writing_history() {
        let (root, mut app) = app_with_history_file("history-close");
        app.record_play(PlaySource::Owned);
        app.close();
        assert!(
            !root.0.join("history.sqlite-wal").exists(),
            "內容都在主檔裡"
        );
        let (mut saved, _) = History::open(&app.paths.history, 5, std::sync::Arc::new(|| {}));
        assert!(saved.play(1).is_some());
        saved.close();
    }

    #[test]
    fn history_write_failure_is_shown() {
        with_lang(Lang::ZhTw, || {
            let (_root, mut app) = app_with_history_file("history-fail");
            rusqlite::Connection::open(&app.paths.history)
                .unwrap()
                .execute_batch("DROP TABLE playtime")
                .unwrap();
            app.record_play(PlaySource::Owned);
            let start = Instant::now();
            while !has_error(&app, "歷史紀錄存檔失敗") {
                assert!(start.elapsed() < Duration::from_secs(10), "等寫入失敗逾時");
                app.tick();
                std::thread::sleep(Duration::from_millis(5));
            }
            app.close();
        });
    }

    #[test]
    fn switching_account_with_steam_shows_nothing_of_previous_account() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("scs-ui-switch-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(&root.0).unwrap();
        let (mut app, jobs, _ev_tx) = app();
        app.accounts.push(Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.loader = Some(Loader::spawn(root.0.clone(), Duration::from_secs(3600), || {}).unwrap());
        app.owned = Source::Ready([(5, owned_game(5))].into());
        app.wishlist = Source::Ready(Vec::new());
        app.rebuild_all(false);
        app.act(Action::Account { id: 2 });
        // 新帳號的資料還在讀：不能沿用上一個帳號的，也不能當成「讀過但沒有」。
        assert_eq!(app.collections, Source::Loading { last: None });
        assert_eq!(app.local, Source::Loading { last: None });
        assert_eq!(app.achievements, Source::Loading { last: None });
        assert_eq!(app.owned, Source::Loading { last: None });
        assert!(app.wishlist.value().is_none(), "{:?}", app.wishlist);
        assert!(app.loading && app.rows.is_empty());
        let asked: Vec<u64> = jobs
            .try_iter()
            .filter_map(|j| match j {
                Job::OwnedGames { steamid64, .. } => Some(steamid64),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [2], "要的是新帳號的擁有清單");
    }

    #[test]
    fn changes_are_reported_once() {
        let (mut app, _jobs, ev_tx) = app();
        app.take_changes();
        app.tick();
        assert_eq!(app.take_changes(), None, "沒有事件就不通知");
        ev_tx.send(Event::Progress { done: 1, total: 3 }).unwrap();
        app.tick();
        assert_eq!(app.take_changes(), Some(false), "只有進度變了");
        assert_eq!(app.take_changes(), None);
        app.rebuild_all(false);
        app.push_error("錯誤".into());
        assert_eq!(app.take_changes(), Some(true), "列的變更不會被後面的蓋掉");
    }

    #[test]
    fn thumbnail_events_update_rows() {
        let (mut app, _jobs, ev_tx) = app();
        app.take_changes();
        ev_tx.send(Event::ThumbFailed(1)).unwrap();
        ev_tx
            .send(Event::ThumbReady(2, PathBuf::from("2.jpg")))
            .unwrap();
        app.tick();
        assert_eq!(app.take_changes(), Some(true));
        assert!(app.thumbs.is_failed(1));
        assert_eq!(app.thumbs.version(2), 1);
    }

    #[test]
    fn settings_are_saved_once_the_wait_is_over() {
        let (mut app, dir) = app_with_settings_file("due", "{}");
        assert_eq!(app.save_wait(), None);
        app.mark_dirty();
        app.tick();
        assert!(app.save_wait().is_some_and(|w| w > Duration::ZERO));
        assert!(app.settings_dirty.is_some(), "還沒到時間不存");
        app.settings_dirty = Instant::now().checked_sub(SAVE_DEBOUNCE);
        app.tick();
        assert_eq!(app.save_wait(), None);
        let saved = load_settings_report(&app.paths.settings).0;
        assert_eq!(saved.account_id, Some(1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An App started by `App::new` in its own temporary folder, without Steam but with a key
    /// (kept in memory). The folder has to outlive the App.
    fn app_without_network(access: Access) -> (TempRoot, App) {
        let root = TempRoot(
            std::env::temp_dir().join(format!("bnh-app-{access:?}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&root.0);
        let app = start_without_steam(&root.0, access);
        (root, app)
    }

    fn start_without_steam(root: &Path, access: Access) -> App {
        let key_store = FakeKeyStore::default();
        key_store.set("test-key").unwrap();
        let env = AppEnv {
            root: root.to_path_buf(),
            steam_root: None,
            key_store: Box::new(key_store),
            access,
        };
        App::new(env, std::sync::Arc::new(|| {}))
    }

    #[test]
    fn the_saved_language_applies_from_the_start() {
        let root = TempRoot(std::env::temp_dir().join(format!("bnh-lang-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(root.0.join("data")).unwrap();
        let file = root.0.join("data/settings.json");
        std::fs::write(file, r#"{"language": "ja"}"#).unwrap();
        let mut app = start_without_steam(&root.0, Access::Offline);
        assert_eq!(i18n::lang(), i18n::Lang::Ja);
        app.close();
    }

    #[test]
    fn without_a_saved_language_a_test_keeps_its_own() {
        let zh = i18n::Lang::ZhTw;
        i18n::with_lang(zh, || {
            let (_root, mut app) = app_without_network(Access::Offline);
            assert_eq!(i18n::lang(), zh);
            app.close();
        });
    }

    #[test]
    fn data_files_are_in_the_data_folder_of_the_environment() {
        let (root, mut app) = app_without_network(Access::Offline);
        app.mark_dirty();
        app.close();
        let data = root.0.join("data");
        for name in [
            "settings.json",
            "cache.sqlite",
            "notes.sqlite",
            "history.sqlite",
        ] {
            assert!(data.join(name).is_file(), "{name}");
        }
        assert_eq!(app.thumb_dirs.own_dir, data.join("thumbs"));
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 1);
    }

    /// Nothing is cached: every network column of the table says so, and neither the table nor
    /// the details panel waits for a value or a picture.
    fn assert_nothing_pending(app: &App) {
        let rows = serde_json::to_value(app.table()).unwrap();
        assert!(!rows.as_array().unwrap().is_empty());
        for row in rows.as_array().unwrap() {
            // Tags, reviews, release date.
            for column in [2, 3, 5] {
                assert_eq!(row["c"][column], "無資料", "{row}");
            }
            assert_eq!(row["x"], true, "no picture will come: {row}");
            assert!(!row.to_string().contains('…'), "{row}");
        }
        for row in &app.rows {
            let details = serde_json::to_value(app.details(row.appid).unwrap()).unwrap();
            assert_eq!(details["x"], true, "{details}");
            assert!(!details.to_string().contains('…'), "{details}");
        }
    }

    #[test]
    fn without_network_nothing_is_queued_or_waited_for() {
        with_lang(Lang::ZhTw, || {
            for access in [Access::Offline, Access::ReadOnly] {
                let (_root, mut app) = app_without_network(access);
                assert!(app.jobs.is_none(), "{access:?}");
                assert_eq!(app.key, Source::Ready("test-key".into()));
                app.accounts = vec![Account {
                    steamid64: 1,
                    account_id: 1,
                    persona_name: String::new(),
                    most_recent: true,
                }];
                app.settings.account_id = Some(1);
                app.collections =
                    Source::Ready(vec![col("uc-a", &[1, 2], false), friend_col("uc-f")]);
                for choice in [CollectionChoice::Library, CollectionChoice::Wishlist] {
                    app.settings.collection = choice.clone();
                    app.request_owned();
                    app.rebuild_all(true);
                    app.act(Action::Refresh);
                    app.tick();
                    assert!(!app.loading, "no answer will come: {access:?} {choice:?}");
                    assert_eq!(shown(&app), [1, 2], "{access:?} {choice:?}");
                    assert_nothing_pending(&app);
                }
                let reason = app.wishlist_menu().unwrap().unwrap_err();
                assert!(reason.contains("沒有網路"), "{reason}");
                assert!(!reason.contains("重新抓取"), "{reason}");
                // A wishlist that came with the data: its prices cannot be fetched either.
                app.wishlist = Source::Ready(vec![WishlistItem {
                    appid: 7,
                    priority: None,
                    date_added: None,
                }]);
                app.rebuild_all(true);
                assert_eq!(shown(&app), [7]);
                assert!(app.rows[0].price_wanted);
                assert_nothing_pending(&app);
                app.update_rows(&HashSet::from([7]));
                assert_nothing_pending(&app);
                assert!(app.friends.is_empty(), "{access:?}");
                assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
                app.close();
            }
        });
    }

    #[test]
    fn owned_result_needs_key_and_current_account() {
        assert!(accept_owned(Some(7), 7, true));
        assert!(!accept_owned(Some(7), 7, false), "key 已刪除");
        assert!(!accept_owned(Some(8), 7, true), "別的帳號");
        assert!(!accept_owned(None, 7, true));
    }

    /// Nothing can be created, because the app's folder is a file.
    #[test]
    fn problems_at_the_start_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Could not create the folder <data>: ",
                    "Could not open the cache, so a temporary one is used (it is cleared when the \
                     app closes): ",
                    "Could not read the API key: broken",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "無法建立資料夾 <data>：",
                    "快取開啟失敗，改用暫時快取（關閉程式後清空）：",
                    "讀取 API key 失敗：broken",
                ],
            ),
        ] {
            with_lang(lang, || {
                let name = format!("bnh-start-{lang:?}-{}", std::process::id());
                let root = std::env::temp_dir().join(name);
                std::fs::write(&root, "a file").unwrap();
                let env = AppEnv {
                    root: root.clone(),
                    steam_root: None,
                    key_store: Box::new(BrokenKey),
                    access: Access::Offline,
                };
                let data = env.data_dir();
                let mut errors = Vec::new();
                data_paths(&data, &mut errors);
                let mut app = App::new(env, std::sync::Arc::new(|| {}));
                errors.extend(app.errors.lines());
                app.close();
                std::fs::remove_file(root).unwrap();
                for want in want {
                    let want = want.replace("<data>", &data.display().to_string());
                    assert!(errors.iter().any(|e| e.starts_with(&want)), "{errors:#?}");
                }
            });
        }
    }

    struct BrokenKey;

    impl KeyStore for BrokenKey {
        fn get(&self) -> Result<Option<String>, String> {
            Err("broken".into())
        }
        fn set(&self, _: &str) -> Result<(), String> {
            Err("broken".into())
        }
        fn delete(&self) -> Result<(), String> {
            Err("broken".into())
        }
    }

    #[test]
    fn background_problems_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Could not fetch the library of a friend: x",
                    "Fetching in the background has stopped",
                ],
            ),
            (Lang::ZhTw, ["抓取好友的遊戲庫失敗：x", "背景抓取已停止"]),
        ] {
            with_lang(lang, || {
                let (mut app, jobs, ev_tx) = app();
                let failed = Event::FriendGames {
                    accountid: 111,
                    result: FriendResult::Failed("x".into()),
                };
                deliver(&mut app, &ev_tx, vec![failed]);
                drop(jobs);
                app.send(Job::TagNames(Lang::En));
                assert_eq!(app.errors.lines(), want);
            });
        }
    }

    #[test]
    fn removed_old_tags_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Old tags in the tag filters of views were not found and were removed: \
                     the view “A” lost Gone, Lost; the view “B” lost Old",
                    "1 old tag in the tag filter was not found and was removed: X",
                    "2 old tags in the tag filter were not found and were removed: X, Y",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "檢視的標籤篩選有舊標籤找不到，已移除：檢視「A」少了 Gone、Lost；檢視「B」少了 Old",
                    "標籤篩選有 1 個舊標籤找不到，已移除：X",
                    "標籤篩選有 2 個舊標籤找不到，已移除：X、Y",
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev_tx) = app();
                let strings =
                    |tags: &[&str]| -> Vec<String> { tags.iter().map(|t| t.to_string()).collect() };
                let view = |name: &str, tags: &[&str]| {
                    let mut v = app.settings.snapshot(name);
                    v.filter.legacy_tags = strings(tags);
                    v
                };
                app.settings.views = vec![view("A", &["Gone", "Lost"]), view("B", &["Old"])];
                for tags in [&["X"][..], &["X", "Y"]] {
                    app.settings.filter.legacy_tags = strings(tags);
                    app.tag_names_loaded(vec![(Lang::En, vec![(19, "Action".into())])]);
                }
                assert_eq!(app.errors.lines(), want);
            });
        }
    }

    #[test]
    fn saving_problems_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Could not back up the original settings file. To avoid overwriting it, \
                     nothing was saved; this will be tried again later: ",
                    "The original settings file was backed up as <bak>",
                    "Could not save the settings; this will be tried again later: ",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "原設定檔備份失敗，先不存檔以免覆寫它，稍後會重試：",
                    "原設定檔已備份為 <bak>",
                    "設定存檔失敗，稍後會重試：",
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, dir) = app_with_settings_file(&format!("texts-{lang:?}"), "{}");
                let path = app.paths.settings.clone();
                app.settings_need_backup = true;
                let lock = hold_for_test(&path, 0);
                app.save_now();
                drop(lock);
                // Can be read and so backed up, but not replaced.
                let lock = hold_for_test(&path, 1);
                app.save_now();
                drop(lock);
                let bak = backup_path(&path).display().to_string();
                let shown = app.errors.lines();
                assert_eq!(shown.len(), want.len(), "{shown:?}");
                for (text, want) in shown.iter().zip(want) {
                    assert!(text.starts_with(&want.replace("<bak>", &bak)), "{text}");
                }
                std::fs::remove_dir_all(dir).unwrap();
            });
        }
    }
}
