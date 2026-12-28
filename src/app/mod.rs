//! The program's state and rules: independent of the UI framework; src/shell hands them to the front end.
//!
//! Events from background threads are handled by tick, user actions by act; after either, take_changes
//! tells whether to notify the front end to fetch the state again.

pub mod achievements;
pub mod action;
mod automatic_backup;
mod backup;
pub(crate) mod columns;
mod data;
pub mod details;
pub mod dlc;
mod errors;
pub(crate) mod format;
mod friends;
pub mod game_actions;
mod game_history;
pub mod handoff;
mod key;
mod menus;
mod my_tags;
mod news;
mod notes;
mod players;
mod queue;
mod reader;
mod score_options;
mod shortcut;
pub mod snapshot;
pub mod stats;
mod targets;
#[cfg(test)]
mod test_app;
mod thumbs;
mod undo;
mod unread;
mod views;
mod wishlist;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chrono::NaiveDate;

use crate::backup::Backup;
use crate::cache::Source as CacheSource;
use crate::cache::{Cache, CacheError, CacheLocation};
use crate::env::{Access, AppEnv};
use crate::fetch::parse::{
    Friend, OwnedGame, WishlistItem, kept_library, parse_owned_games, parse_tag_list,
};
use crate::history::{History, PlaySource};
use crate::i18n::{Lang, join, lang};
use crate::model::{GameRow, Tag, migrate_legacy_tags};
use crate::my_tags::TagMap;
use crate::notes::{NoteMap, NotesStore};
use crate::secrets::KeyStore;
use crate::settings::{
    CollectionChoice, Settings, SettingsLoss, back_up, load_settings_read_only,
    load_settings_report, save_settings,
};
use crate::state::{Reason, Source};
use crate::steam::achievements::AchievementMap;
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{Collection, FriendLibraries, FriendLibrary};
use crate::steam::loader::{Loader, LoaderEvent};
use crate::steam::localconfig::LocalPlay;
use crate::steam::paths::Account;
use crate::system;
use crate::t;
use crate::tag_names::TagNames;
use crate::targets::{Reached, TargetMap};
use crate::update;
use crate::userdb::UserData;
use crate::worker::{self, Event, FriendResult, Job, KeyVersion, ListError, Notify};
pub use automatic_backup::{AutomaticBackup, AutomaticBackupItem, automatic_backups};
pub use backup::default_backup_path;
use errors::ErrorLog;
use format::Pending;
use handoff::Handoff;
use key::{KeyRead, start_reading};
pub use notes::{NoteEdit, default_port_path};
pub use thumbs::ThumbDirs;
use thumbs::Thumbs;
use unread::ReadInPart;

/// After a settings change, wait this long without new changes before saving.
const SAVE_DEBOUNCE: Duration = Duration::from_secs(1);
/// After a failed save, wait this long before trying again.
const SAVE_RETRY: Duration = Duration::from_secs(5);
/// When the settings file is locked at close, retry for at most this long, at this interval.
const CLOSE_RETRY_FOR: Duration = Duration::from_secs(1);
const CLOSE_RETRY_DELAY: Duration = Duration::from_millis(50);
/// How often to compare the modified times of the Steam files; when they change, read them again automatically.
const WATCH_INTERVAL: Duration = Duration::from_secs(5);

/// Where the program keeps its own data.
struct DataPaths {
    settings: PathBuf,
    cache: PathBuf,
    thumbs: PathBuf,
    /// Personal notes; separate from the cache, so deleting the cache does not delete them.
    notes: PathBuf,
    /// Play records; they cannot be fetched again either, so they are not a cache.
    history: PathBuf,
    /// The folder of the automatic backups.
    backups: PathBuf,
}

/// With create, a missing folder is created.
fn data_paths(dir: &Path, create: bool, errors: &mut Vec<String>) -> DataPaths {
    if create && let Err(e) = system::create_private_dir(dir) {
        errors.push(t!("folder.not_created", path = dir.display(), error = e));
    }
    DataPaths {
        settings: dir.join("settings.json"),
        cache: dir.join("cache.sqlite"),
        thumbs: dir.join("thumbs"),
        notes: dir.join("notes.sqlite"),
        history: dir.join("history.sqlite"),
        backups: dir.join("backups"),
    }
}

/// Owned games are taken only while there is still a key and they belong to the current account.
fn accept_owned(current_steamid64: Option<u64>, from: u64, has_key: bool) -> bool {
    has_key && current_steamid64 == Some(from)
}

/// Deliberately no derive Debug: the key lives only in memory and must never be printed.
pub struct App {
    paths: DataPaths,
    /// Access::ReadOnly: nothing is written to the data folder, settings included; what changes
    /// stays in memory.
    read_only: bool,
    settings: Settings,
    /// When the settings last changed; None means saved.
    settings_dirty: Option<Instant>,
    /// settings.json could not be read or backed up at startup: a backup must succeed before saving, and without one it is not overwritten.
    settings_need_backup: bool,
    /// settings.json could not be read or had broken content at startup: it must not be backed up as if complete. None after a restore.
    settings_loss: Option<SettingsLoss>,
    /// The message of the last failed save; None means the last save succeeded. The same failure is reported only once.
    save_error: Option<String>,
    /// Reads Steam files in the background; None when Steam is not found.
    loader: Option<Loader>,
    /// Goes up by one on each account switch, to drop read results of the old account.
    load_gen: u64,
    /// The table shows "loading" instead of the list.
    loading: bool,
    accounts: Vec<Account>,
    /// The current account's collections; Loading while reading (the account list too); a failed reread keeps the last data.
    /// While not read, whether the selected collection exists is unknown, so the selection is not rewritten.
    collections: Source<Vec<Collection>>,
    /// The current account's play data (localconfig.vdf), read together with the collections.
    local: Source<HashMap<u32, LocalPlay>>,
    /// Data of Steam's appinfo.vdf; without usable data the conditions on it cannot be evaluated.
    app_meta: Source<AppMetaMap>,
    /// Appids installed locally; without usable data the "installed" condition cannot be evaluated.
    installed: Source<HashSet<u32>>,
    /// The current account's achievement completion from the local stats files; games without a stats file are not in it.
    /// Read together with the collections; a failed reread keeps the last data.
    achievements: Source<AchievementMap>,
    /// Completion the API returned for the current account; used only when there is no local data. Empty without a key.
    api_achievements: AchievementMap,
    /// Owned games (GetOwnedGames); a failed fetch keeps the last list.
    owned: Source<HashMap<u32, OwnedGame>>,
    /// The current account's wishlist (no key needed); empty or private is a Failed without old data.
    wishlist: Source<Vec<WishlistItem>>,
    /// Friends' libraries (by accountid), for the "friend" condition of dynamic collections and the
    /// filter by friends; only those that one of the two asks for.
    friends: FriendLibraries,
    /// The current account's friends; asked for only when the user opens their menu (see friends.rs).
    friend_list: Source<Vec<Friend>>,
    key_store: Arc<dyn KeyStore + Send + Sync>,
    /// The first read of the key, still under way on a thread of its own (see key.rs).
    key_answer: Option<Receiver<KeyRead>>,
    /// Tells the shell that the background has something new (see App::new).
    notify: Notify,
    /// This computer has no key store, so a key lives in memory until the app closes.
    key_store_missing: bool,
    /// API key: Ready when there is a key, Unavailable when there surely is none; Failed when reading the key store failed and
    /// Loading while it has not answered, when whether there is a key is unknown, and the selected collection is not rewritten because of it.
    key: Source<String>,
    /// The UI's own read connection (WAL, so the worker can write at the same time).
    cache: Option<Cache>,
    /// For a reader: the file of the cache is there, but could not be opened or read as a whole.
    cache_unread: bool,
    /// For a reader: what of Steam's files could not be read while the rest could.
    read_in_part: ReadInPart,
    /// None when the environment does not allow network: there is no worker.
    jobs: Option<Sender<Job>>,
    key_version: KeyVersion,
    events: Receiver<Event>,
    /// The set of the current selection, sorted.
    rows: Vec<GameRow>,
    pending: HashMap<u32, Pending>,
    thumbs: Thumbs,
    thumb_dirs: ThumbDirs,
    /// Tags that appear in the current list (sorted by name, unique).
    all_tags: Vec<Tag>,
    /// Tag ID to name; empty until the tag list arrives.
    tag_names: TagNames,
    progress: Option<(usize, usize)>,
    errors: ErrorLog,
    /// A message that is not an error (where the desktop shortcut was written); a new one replaces it.
    notice: Option<String>,
    /// What the last action left to do without the App lock (see handoff.rs).
    handoff: Option<Handoff>,
    /// The current account's personal notes; read again when switching accounts.
    notes: Source<NoteMap>,
    /// The current account's own tags, read together with its notes; empty when they were not read.
    my_tags: TagMap,
    /// The current account's target prices, read together with its notes; empty when they were not
    /// read.
    targets: TargetMap,
    /// The place of each game in the current account's play queue, from 1; read together with its
    /// notes and empty when they were not read.
    queue: HashMap<u32, u32>,
    /// The targets that were reached in this run and that the user was not told of before, of every
    /// account shown in it (see targets.rs).
    reached: HashSet<Reached>,
    /// When the shown prices with a target were last looked through for old ones.
    targets_checked: i64,
    /// The last changes of the current account's notes, own tags, target prices and queue, the newest at
    /// the end (see undo.rs).
    undo: VecDeque<undo::Step>,
    /// The notes database; None means it could not be opened, so no editing this run.
    note_store: Option<NotesStore>,
    /// Records of daily play time.
    history: History,
    /// prepare_update closed the notes database; resume_after_update_failure opens it again.
    notes_closed_for_update: bool,
    backup_attempts: automatic_backup::Attempts,
    /// A checked backup waiting for the user to confirm the restore.
    pending_restore: Option<Backup>,
    /// The collection selected in the restored settings; kept while it is unknown whether it can be used, and explained once the collections are read.
    restored_choice: Option<CollectionChoice>,
    /// The choice `fix_choice` last replaced with all collections, for a reader to say so (see reader.rs).
    replaced_choice: Option<CollectionChoice>,
    /// Whether the worker was last given games to ask the number of players for (see players.rs).
    players_asked: bool,
    /// The same for games to ask the news of, for their last update (see news.rs).
    updates_asked: bool,
    /// The last update that each game's news gives, as far as it was looked up (see news.rs).
    announced: RefCell<news::Announced>,
    /// Goes up when something in the DLC list of the details panel may have changed (see dlc.rs).
    dlc_changes: u64,
    /// When it was last looked up which games are due for it.
    players_checked: i64,
    /// What is shown changed since then.
    players_changed: bool,
    /// The window can be seen (see set_window_shown).
    window_shown: bool,
    /// A job could not be sent: the worker has ended.
    worker_gone: bool,
    /// Games the user asked new data for whose number of players has not come yet, the latest first.
    players_forced: Vec<u32>,
    /// The day of the last tick; "last 30 days" moves with the date, so a new day rebuilds the list.
    today: NaiveDate,
    /// Changes since the last take_changes: None for none, Some(true) when the table rows changed too.
    changes: Option<bool>,
    /// Number of user actions handled, which is also the state version for the front end: the front end uses it to tell whether a state it received
    /// already includes the result of an action.
    version: u64,
}

impl App {
    /// Startup: reads the settings, opens the cache, starts the worker and the background reading; the first jobs are sent once the accounts and collections are read.
    /// notify is called when the background has a new event (possibly from any thread); tick must be called after it.
    ///
    /// Without network access there is no worker, and nothing is asked of it.
    pub fn new(env: AppEnv, notify: Notify) -> Self {
        let read_only = env.access == Access::ReadOnly;
        let mut errors = Vec::new();
        let data_dir = env.data_dir();
        let paths = data_paths(&data_dir, !read_only, &mut errors);
        if !read_only {
            // Before any database is opened. Without the lock (another copy of the app has it) all
            // works the same, except that a damaged database is not set aside, and no damaged cache
            // is deleted.
            let _ = system::lock_data(&data_dir);
        }
        // Also sets the language, before any other thread starts: they use it too.
        let (settings, settings_problems, settings_need_backup, settings_loss) = if read_only {
            let (settings, problems) = load_settings_read_only(&paths.settings);
            (settings, problems, false, None)
        } else {
            load_settings_report(&paths.settings)
        };
        errors.extend(settings_problems);
        let root = env.steam_root;
        // The UI creates the tables first, then the worker opens a second connection. When the file cannot be opened, use
        // a named shared in-memory database and give the worker the same location, so both read and write the same data.
        let file = CacheLocation::File(paths.cache.clone());
        let opened = if read_only && !paths.cache.exists() {
            // Nothing was kept, and nothing is created: an empty cache that is gone at the end.
            Cache::open_in_memory().map_err(CacheError::from)
        } else if read_only {
            Cache::open_read_only(&paths.cache).map_err(CacheError::from)
        } else {
            file.open()
        };
        // The empty one that takes its place can be read, but has nothing of the file.
        let unopened = read_only && opened.is_err();
        let (cache, location) = match opened {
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
        let unread = (cache.as_ref().filter(|_| read_only)).and_then(|c| c.check().err());
        let cache_unread = unopened || unread.is_some();
        errors.extend(unread.map(|e| t!("cache.not_read", error = e)));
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
        let key_store: Arc<dyn KeyStore + Send + Sync> = Arc::from(env.key_store);
        let (first_read, key_answer) = start_reading(&key_store, read_only, &notify);
        let key_store_missing = first_read.as_ref().is_some_and(|r| r.missing);
        let key = match first_read {
            Some(read) => {
                errors.extend(read.problem());
                read.into_key()
            }
            None => Source::Loading { last: None },
        };
        let thumb_dirs = ThumbDirs {
            steam_root: root.clone(),
            own_dir: paths.thumbs.clone(),
        };
        let (note_store, note_problems) = if read_only {
            NotesStore::open_read_only(&paths.notes)
        } else {
            NotesStore::open_or_recover(&paths.notes, chrono::Utc::now().timestamp())
        };
        errors.extend(note_problems);
        let (history, history_problems) = if read_only {
            History::open_read_only(&paths.history)
        } else {
            History::open(
                &paths.history,
                chrono::Utc::now().timestamp(),
                notify.clone(),
            )
        };
        errors.extend(history_problems);
        let loader = root.and_then(|r| {
            let notify = notify.clone();
            Loader::spawn(r, WATCH_INTERVAL, move || notify())
                .map_err(|e| errors.push(t!("steam.no_reader", error = e)))
                .ok()
        });
        let mut app = Self {
            paths,
            read_only,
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
            friend_list: Source::NotLoaded,
            key_store,
            key_answer,
            notify,
            key_store_missing,
            key,
            cache,
            cache_unread,
            read_in_part: ReadInPart::default(),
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
            notice: None,
            handoff: None,
            notes: Source::NotLoaded,
            my_tags: TagMap::new(),
            targets: TargetMap::new(),
            queue: HashMap::new(),
            reached: HashSet::new(),
            targets_checked: 0,
            undo: VecDeque::new(),
            note_store,
            history,
            notes_closed_for_update: false,
            backup_attempts: Default::default(),
            pending_restore: None,
            restored_choice: None,
            replaced_choice: None,
            players_asked: false,
            updates_asked: false,
            announced: RefCell::default(),
            dlc_changes: 0,
            players_checked: 0,
            players_changed: false,
            window_shown: true,
            worker_gone: false,
            players_forced: Vec::new(),
            today: crate::days::local_day(data::now_secs()),
            changes: None,
            version: 0,
        };
        for e in errors {
            app.push_error(e);
        }
        if app.jobs.is_some() {
            app.send(Job::TagNames(lang()));
        } else {
            app.saved_tag_names();
        }
        if app.loader.is_some() {
            app.request_accounts();
        } else {
            app.load_account();
        }
        app
    }

    /// Asks the background to read the account list; does nothing without a Steam reading thread.
    fn request_accounts(&mut self) {
        let Some(loader) = &self.loader else {
            return;
        };
        loader.list_accounts();
        // Collections and play data are read only after the account list: mark it as reading first.
        self.collections.start_loading();
        self.local.start_loading();
        self.loading = true;
    }

    /// The account list is read: keep the last account, else pick the most recently logged in, then read that account's data,
    /// unless it is the one shown already ("refresh" reads the list again, and the data by itself).
    /// An empty list says nothing about the accounts there were, as Steam may be writing the file: it changes no choice.
    fn accounts_loaded(&mut self, accounts: Vec<Account>) {
        if accounts.is_empty() && !self.accounts.is_empty() {
            return;
        }
        let shown = self.current_account().map(|a| a.account_id);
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
        if picked.is_some() && picked != self.settings.account_id {
            self.settings.account_id = picked;
            self.mark_dirty();
        }
        if shown.is_none() || picked != shown {
            self.load_account();
        }
    }

    /// Handles every event from the background and saves settings that are due.
    pub fn tick(&mut self) {
        self.handle_new_day();
        self.handle_key_answer();
        self.handle_loader();
        self.handle_events();
        self.renew_players();
        self.drop_old_prices();
        if let Some(msg) = self.restored_choice_problem() {
            self.push_error(msg);
        }
        for e in self.history.take_errors() {
            self.push_error(e);
        }
        self.save_if_due();
    }

    /// A new day: "last 30 days" moves on by a day and the list is rebuilt.
    fn handle_new_day(&mut self) {
        let today = crate::days::local_day(data::now_secs());
        if self.today == today {
            return;
        }
        self.today = today;
        // An unchanged file is not read again, but the background keeps comparing, so it counts as read today with unchanged hours.
        if matches!(self.local, Source::Ready(_)) {
            self.record_play(PlaySource::Local);
        }
        self.rebuild_all(false);
    }

    /// Records a change; rows true means the table rows changed too.
    fn touch(&mut self, rows: bool) {
        self.changes = Some(rows || self.changes == Some(true));
    }

    /// Whether anything changed since the last call; Some(true) means the table rows changed too.
    pub fn take_changes(&mut self) -> Option<bool> {
        self.changes.take()
    }

    /// Where to look for thumbnails; reading image files needs no lock on App.
    pub fn thumb_dirs(&self) -> ThumbDirs {
        self.thumb_dirs.clone()
    }

    /// Opens the app's data read-only and reads the Steam files and the cache before it returns,
    /// for readers such as bnh. Nothing is written to the data folder and nothing is fetched; the
    /// list is built by the same code as in the app, from what the app kept last. Before the app
    /// has been opened once there is no data folder, and nothing to read.
    pub fn load_blocking(env: AppEnv) -> Result<App, String> {
        Self::load_with_saved_account(env).map(|(app, _)| app)
    }

    /// As load_blocking, with the account that the settings name. App shows another one when that
    /// one is gone from Steam, and keeps no trace of it (see replaced_account_note).
    pub(crate) fn load_with_saved_account(env: AppEnv) -> Result<(App, Option<u32>), String> {
        let env = AppEnv {
            access: Access::ReadOnly,
            ..env
        };
        if !env.data_dir().is_dir() {
            return Err(t!("data.open_app_first"));
        }
        let mut app = App::new(env, std::sync::Arc::new(|| {}));
        // The list of accounts is handled only below, so this is still the saved one.
        let saved = app.settings.account_id;
        app.finish_local_load();
        Ok((app, saved))
    }

    /// Handles the reads of the Steam files until the account's files are read, for an App
    /// without a window, which has nothing else to do meanwhile.
    fn finish_local_load(&mut self) {
        while self.local_loading() {
            let Some(ev) = self.loader.as_ref().and_then(Loader::recv) else {
                break;
            };
            self.apply_loader_event(ev);
        }
    }

    /// Takes the results of reading Steam files in the background.
    fn handle_loader(&mut self) {
        while let Some(ev) = self.loader.as_ref().and_then(Loader::try_recv) {
            self.apply_loader_event(ev);
        }
    }

    fn apply_loader_event(&mut self, ev: LoaderEvent) {
        self.touch(false);
        match ev {
            LoaderEvent::Accounts(Ok(accounts)) => self.accounts_loaded(accounts),
            LoaderEvent::Accounts(Err(e)) => {
                // It may only be unreadable for now: the remembered account is not rewritten; "refresh" reads it again.
                self.push_error(e.to_string());
                // With a list from before, it and the data shown stay.
                if self.accounts.is_empty() {
                    self.load_account();
                    // Not an account list without accounts: which there are is not known.
                    self.collections = Source::Unavailable(Reason::NoSteam);
                }
            }
            LoaderEvent::Loaded(load) => self.apply_load(*load),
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

    /// The tag name list arrived: old English tag filters become IDs (unmatched ones are dropped with a message), then the list is rebuilt.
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
            // Saved views may carry old tags too; convert them with the current filter, so switching does not show "modified".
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
            // Combine into one message: the error bar keeps only the latest few, and with many views separate messages would push each other out.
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
                // Keep the pending mark: save_if_due retries later, and closing the program saves too.
                self.mark_dirty();
                if self.save_error.as_ref() != Some(&msg) {
                    self.push_error(msg.clone());
                    self.save_error = Some(msg);
                }
            }
        }
    }

    /// Err for an action that would write (the key, a restore, an import) when the App is
    /// read-only: it must not seem to succeed while nothing is saved.
    fn writable(&self) -> Result<(), String> {
        if self.read_only {
            return Err(t!("data.read_only"));
        }
        Ok(())
    }

    /// Saves; when the original could not be read or backed up at startup, a backup must succeed before overwriting.
    /// A read-only App keeps its settings in memory and counts that as saved.
    fn try_save(&mut self) -> Result<(), String> {
        if self.read_only {
            return Ok(());
        }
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

    /// How long until the next save; None when there is nothing to save.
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

    /// Called before the program closes: saves unsaved settings and closes the notes and records databases.
    ///
    /// Databases are not closed automatically when the process ends, and notes would stay in notes.sqlite-wal; a user copying only
    /// notes.sqlite as a backup would then miss data.
    pub fn close(&mut self) {
        self.save_before_exit();
        self.tell_reached();
        self.note_store = None;
        self.history.close();
    }

    /// Saves unsaved settings. Antivirus or backup software may lock the settings file just then; after closing there is no next time, so
    /// retry briefly here.
    fn save_before_exit(&mut self) {
        let start = Instant::now();
        while self.settings_dirty.is_some() {
            self.save_now();
            if self.settings_dirty.is_none() || start.elapsed() >= CLOSE_RETRY_FOR {
                break;
            }
            std::thread::sleep(CLOSE_RETRY_DELAY);
        }
    }

    /// Called before an update is installed, which on Windows ends the program without close: saves unsaved settings and closes the notes and
    /// records databases, so nothing is lost and nothing is left in their -wal files. Unlike close it reports failure; then nothing is
    /// closed and the program goes on as before. After success notes cannot be saved and new records wait in memory, until
    /// resume_after_update_failure. The front end sends its unsaved input before this.
    pub fn prepare_update(&mut self) -> Result<(), String> {
        self.save_before_exit();
        if self.settings_dirty.is_some() {
            // save_now sets save_error whenever a save fails, so the default is never used.
            return Err(self.save_error.clone().unwrap_or_default());
        }
        self.history.suspend()?;
        self.tell_reached();
        // Dropping the last connection merges the -wal file into the main file, as at close.
        if self.note_store.take().is_some() {
            self.notes_closed_for_update = true;
        }
        Ok(())
    }

    /// Whether to look for a new version in the background now; when so, the check is recorded, so
    /// the next waits a day even when this one fails.
    pub fn begin_auto_check(&mut self) -> bool {
        let now = data::now_secs();
        if !update::should_check(&self.settings.update, now) {
            return false;
        }
        self.settings.update.last_check = Some(now);
        self.mark_dirty();
        true
    }

    /// What to show after a check, by the user's update choices; held is the version an earlier
    /// check offered.
    pub fn after_update_check(
        &self,
        checked: update::Checked,
        manual: bool,
        held: Option<&update::Offer>,
    ) -> update::Answer {
        update::after_check(&self.settings.update, checked, manual, held)
    }

    /// What a window that opens now is shown about updates, from the last event.
    pub fn update_shown_again(
        &self,
        last: Option<&update::UpdateEvent>,
    ) -> Option<update::UpdateEvent> {
        update::shown_again(last, &self.settings.update)
    }

    /// The update was not installed: opens again what prepare_update closed, so notes and records are saved again. What cannot be
    /// opened is in the error list.
    pub fn resume_after_update_failure(&mut self) {
        if std::mem::take(&mut self.notes_closed_for_update) {
            match NotesStore::open(&self.paths.notes) {
                Ok(store) => {
                    self.note_store = Some(store);
                    // Notes read while the store was closed (an account switch, a reload, a restore)
                    // could not be read; read them again so they can be edited and shown.
                    self.load_notes();
                    self.rebuild_all(false);
                }
                Err(e) => self.push_error(UserData::Notes.not_opened(&e)),
            }
        }
        if let Err(e) = self.history.resume() {
            self.push_error(e);
        }
    }

    fn send(&mut self, job: Job) {
        if let Some(jobs) = &self.jobs
            && jobs.send(job).is_err()
        {
            let found_out = !std::mem::replace(&mut self.worker_gone, true);
            self.push_error(t!("fetch.stopped"));
            if self.stop_waiting() || found_out {
                self.rebuild_all(false);
            }
        }
    }

    /// The worker may still bring something.
    fn worker_runs(&self) -> bool {
        self.jobs.is_some() && !self.worker_gone
    }

    /// The worker is gone, so what it was asked for does not come: the lists from before stay, or
    /// else those that the app kept are used, as without a worker. Whether a list was waited for.
    fn stop_waiting(&mut self) -> bool {
        self.progress = None;
        self.players_forced.clear();
        let account = self.current_account().map(|a| a.account_id);
        let mut waited = false;
        if self.owned.is_loading()
            && let Some(id) = account
        {
            let kept = self.saved_owned(id);
            settle(&mut self.owned, kept);
            waited = true;
        }
        if self.wishlist.is_loading()
            && let Some(id) = account
        {
            let kept = self.saved_wishlist(id);
            settle(&mut self.wishlist, kept);
            waited = true;
        }
        let friends = self.friends.iter().filter(|(_, f)| f.is_loading());
        let friends: Vec<u32> = friends.map(|(id, _)| *id).collect();
        for id in friends {
            let kept = self.saved_friend(id);
            settle(self.friends.entry(id).or_default(), kept);
            waited = true;
        }
        if self.friend_list.is_loading() {
            let kept = self.saved_friend_list();
            settle(&mut self.friend_list, kept);
            waited = true;
        }
        waited
    }

    /// The collections available now (empty when none).
    fn cols(&self) -> &[Collection] {
        self.collections.value().map_or(&[], Vec::as_slice)
    }

    /// The account list or the current account's collections and play data are being read in the background.
    fn local_loading(&self) -> bool {
        self.collections.is_loading()
    }

    fn current_account(&self) -> Option<&Account> {
        let id = self.settings.account_id?;
        self.accounts.iter().find(|a| a.account_id == id)
    }

    fn request_owned(&mut self) {
        let Some((steamid64, account_id)) =
            self.current_account().map(|a| (a.steamid64, a.account_id))
        else {
            return;
        };
        match self.key.value().cloned() {
            // Without a worker no answer comes: the list the app kept last is all there is.
            Some(_) if self.jobs.is_none() => self.owned = self.saved_owned(account_id),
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

    /// The owned list the app kept for this account, for an App without a worker; Unavailable
    /// when none was kept, and failed with the same reason as in the app when the profile was
    /// private at the last fetch.
    fn saved_owned(&self, account_id: u32) -> Source<HashMap<u32, OwnedGame>> {
        let Some(cache) = &self.cache else {
            return Source::Unavailable(Reason::NotFound);
        };
        let body = match cache.body(0, CacheSource::Owned(account_id)) {
            Ok(Some(body)) => body,
            Ok(None) => return Source::Unavailable(Reason::NotFound),
            Err(e) => return Source::failed(t!("cache.not_read", error = e)),
        };
        match parse_owned_games(&body) {
            Ok(Some(games)) => Source::Ready(games.into_iter().map(|g| (g.appid, g)).collect()),
            Ok(None) => Source::failed(ListError::PrivateProfile),
            Err(e) => Source::failed(e),
        }
    }

    /// The tag names the app kept, in every language, for an App without a worker; a list that
    /// was not kept or cannot be read is left out, and its tags are named in another language.
    fn saved_tag_names(&mut self) {
        let Some(cache) = &self.cache else {
            return;
        };
        let lists = (Lang::ALL.into_iter())
            .filter_map(|l| {
                let body = cache.body(0, CacheSource::TagList(l)).ok().flatten()?;
                Some((l, parse_tag_list(&body).ok()?))
            })
            .collect();
        self.tag_names_loaded(lists);
    }

    /// The friend's library the app kept, for an App without a worker; Unavailable when none was
    /// kept or it cannot be read.
    fn saved_friend(&self, accountid: u32) -> Source<FriendLibrary> {
        let body = (self.cache.as_ref()).and_then(|c| c.friend_body(accountid).ok().flatten());
        match body.as_deref().map(kept_library) {
            Some(Ok(Some(games))) => {
                Source::Ready(FriendLibrary::Owned(games.into_iter().collect()))
            }
            Some(Ok(None)) => Source::Ready(FriendLibrary::Private),
            Some(Err(_)) | None => Source::Unavailable(Reason::NotFound),
        }
    }

    /// The friends in the "friend" conditions of dynamic collections and in the filter.
    fn wanted_friends(&self) -> impl Iterator<Item = u32> {
        (self.cols().iter())
            .filter_map(|c| c.filter.as_ref())
            .flat_map(|f| f.friend_ids())
            .chain(self.settings.filter.friends.iter().copied())
    }

    /// Asks the worker for the libraries of the wanted friends (only those friends;
    /// not fetched again within 1 day of the cache). With refresh, those with results are asked again too, and failed ones go back to waiting.
    fn request_friends(&mut self, refresh: bool) {
        let Some(key) = self.key.value().cloned() else {
            return;
        };
        let mut ids: Vec<u32> = self.wanted_friends().collect();
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|a| refresh || !self.friends.contains_key(a));
        if ids.is_empty() {
            return;
        }
        if self.jobs.is_none() {
            // Without a worker no answer comes: the libraries the app kept last are all there is.
            for a in ids {
                let saved = self.saved_friend(a);
                self.friends.insert(a, saved);
            }
            return;
        }
        for a in &ids {
            let state = self.friends.entry(*a).or_default();
            // Those with a result (a failure that keeps the last result too) show as usual; those without become fetching.
            if state.value().is_none() {
                state.start_loading();
            }
        }
        self.send(Job::FriendGames {
            key,
            key_version: self.key_version.load(Ordering::Relaxed),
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
                Event::Players(ids) => {
                    self.players_told(&ids);
                    updated.extend(ids);
                }
                // The details have the time of the rates, and are read again with the rows.
                Event::AchievementRates(_) => self.touch(true),
                // The last update may come from it; the details are read again in any case.
                Event::News(ids) => {
                    self.touch(true);
                    self.news_told(&ids);
                    updated.extend(ids);
                }
                // The details say that the list changed, and are read again with the rows.
                Event::Dlc(_) => {
                    self.dlc_changes += 1;
                    self.touch(true);
                }
                Event::ThumbReady(appid, _) => {
                    self.thumbs.ready(appid);
                    self.touch(true);
                }
                Event::ThumbFailed(appid) => {
                    self.thumbs.failed(appid);
                    self.touch(true);
                }
                Event::Owned {
                    steamid64,
                    key_version,
                    ..
                } if key_version != self.key_version.load(Ordering::Relaxed)
                    || !accept_owned(
                        self.current_account().map(|a| a.steamid64),
                        steamid64,
                        self.key.value().is_some(),
                    ) =>
                {
                    // A request sent before switching accounts, or before the key was replaced or deleted: drop it.
                }
                Event::Owned {
                    result: Ok(games), ..
                } => {
                    self.owned.apply(Ok::<_, String>(
                        games.into_iter().map(|g| (g.appid, g)).collect(),
                    ));
                    self.record_play(PlaySource::Owned);
                    // Only now can the members of dynamic collections be computed, and there may be new appids; always ask the worker to fill them in
                    // (fetching only missing or expired cache entries).
                    self.rebuild_all(true);
                    self.request_achievements(false);
                    updated.clear();
                }
                Event::Owned {
                    result: Err(msg), ..
                } => {
                    self.push_error(msg.clone());
                    self.owned.apply(Err(msg));
                    // With a last list it stays, and the rows shown do not change. Without one the selection stays "whole library" or the dynamic collection
                    // (not overwritten by a save), and this run shows all collections for now; no fetch jobs were sent while waiting for the owned games,
                    // so send them for the rows shown now.
                    let refresh = match self.owned.value() {
                        Some(_) => false,
                        None => data::needs_owned(&self.settings.collection, self.cols()),
                    };
                    self.rebuild_all(refresh);
                    updated.clear();
                }
                Event::FriendGames { key_version, .. }
                    if key_version != self.key_version.load(Ordering::Relaxed)
                        || self.key.value().is_none() =>
                {
                    // A request sent before the key was replaced or deleted: drop it.
                }
                // Asked for by the account before, or by a filter that was changed since. Without its
                // entry it is asked for again once it is wanted.
                Event::FriendGames { accountid, .. }
                    if !self.wanted_friends().any(|id| id == accountid) =>
                {
                    self.friends.remove(&accountid);
                }
                Event::FriendGames {
                    accountid, result, ..
                } => {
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
                    // On failure the last result stays (Failed carries it); unchanged members mean no rebuild.
                    let state = self.friends.entry(accountid).or_default();
                    let before = state.clone();
                    state.apply(result);
                    if !state.same_data(&before) {
                        // The members of dynamic collections may have changed; fill in new appids (fetching only missing or expired cache entries).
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
                Event::FriendList {
                    accountid,
                    key_version,
                    result,
                } => self.friend_list_loaded(accountid, key_version, result),
                Event::Wishlist { steamid64, result } => self.wishlist_loaded(steamid64, result),
                Event::TagNames(lists) => self.tag_names_loaded(lists),
                Event::Error(msg) => self.push_error(msg),
            }
        }
        if !updated.is_empty() {
            self.update_rows(&updated);
        }
    }

    /// "Refresh": fills in only missing or expired data.
    fn refresh(&mut self) {
        // Also reread the local collections and play data; when they change, apply_load fills in new appids.
        // The account list too: someone may have signed in to Steam since. Without an account (the list was not read, say),
        // the data can only be read after it.
        if !self.local_loading() {
            if self.accounts.is_empty() {
                self.request_accounts();
            } else if let Some(loader) = &self.loader {
                loader.list_accounts();
                loader.reload();
            }
        }
        self.read_key_again();
        self.send_prices();
        if let Some(ids) = self.visible_appids().filter(|ids| !ids.is_empty()) {
            self.send(Job::Refresh(lang(), ids));
        }
        // After the Refresh above: without an old list, the appids shown cannot be computed while waiting for the owned games.
        if !self.owned.is_loading() {
            self.request_owned();
        }
        self.request_wishlist();
        self.request_achievements(true);
        self.players_change();
        // The tag list of the current language did not arrive, or the English list did not and old tag filters (in views too) are not converted yet: ask again.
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

/// Ends the wait for a list that does not come: with the one from before, or else with what the app kept.
fn settle<T>(state: &mut Source<T>, kept: Source<T>) {
    if state.value().is_some() {
        state.apply(Err(t!("fetch.stopped")));
    } else {
        *state = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::action::Action;
    use super::test_app::{FakeKeyStore, add_collection, app, col, friend_col, refreshed};
    use super::*;
    use crate::env::Access;
    use crate::i18n::{self, Lang, with_lang};
    use crate::settings::backup_path;
    use crate::system::hold_for_test;
    use crate::userdb::is_leftover;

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
            assert!(
                app.loading,
                "shows loading while waiting for the owned games: {choice:?}"
            );
            ev_tx
                .send(Event::Owned {
                    steamid64: 1,
                    key_version: 0,
                    result: Err("x".into()),
                })
                .unwrap();
            app.handle_events();
            assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [1, 2]);
            assert_eq!(refreshed(&job_rx), [vec![1, 2]], "{choice:?}");
            assert_eq!(app.settings.collection, choice, "the setting is unchanged");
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
        assert!(!app.loading, "no loading with a last list");
        assert_eq!(shown(&app), [5]);
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                key_version: 0,
                result: Err("HTTP error: 500".into()),
            }],
        );
        assert_eq!(shown(&app), [5], "keeps the last list");
        assert_eq!(app.owned.error().as_deref(), Some("HTTP error: 500"));
        assert!(has_error(&app, "HTTP error: 500"), "still tells the user");
        assert!(
            refreshed(&jobs).is_empty(),
            "the rows shown did not change, so nothing is sent again"
        );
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
                key_version: 0,
                result: Err("x".into()),
            })
            .unwrap();
        app.handle_events();
        assert!(
            refreshed(&job_rx).is_empty(),
            "the list did not change, so nothing is sent again"
        );
    }

    fn shown(app: &App) -> Vec<u32> {
        app.rows.iter().map(|r| r.appid).collect()
    }

    /// Lets App handle one round after sending events.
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
        assert_ne!(names[1], "Beta", "rows without an update are not rebuilt");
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
                key_version: 0,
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
            key_version: 0,
            result: Ok(vec![owned_game(5)]),
        };
        deliver(&mut app, &ev_tx, vec![owned(2)]);
        assert!(app.owned.is_waiting(), "another account");
        app.key = Source::Unavailable(Reason::NoKey);
        deliver(&mut app, &ev_tx, vec![owned(1)]);
        assert!(app.owned.is_waiting(), "the key was deleted");
        assert!(refreshed(&jobs).is_empty());
    }

    #[test]
    fn friend_library_change_rebuilds_once() {
        with_lang(Lang::ZhTw, || {
            let (mut app, jobs, ev_tx) = app();
            app.settings.filter.friends = vec![9];
            let failed = || Event::FriendGames {
                key_version: 0,
                accountid: 9,
                result: FriendResult::Failed("timed out".into()),
            };
            deliver(&mut app, &ev_tx, vec![failed()]);
            assert!(app.friends[&9].error().is_some() && app.friends[&9].value().is_none());
            assert!(has_error(&app, "抓取好友的遊戲庫失敗：timed out")); // cjk-ok: zh-TW wording
            assert_eq!(refreshed(&jobs), [vec![1, 2]]);
            deliver(&mut app, &ev_tx, vec![failed()]);
            assert!(
                refreshed(&jobs).is_empty(),
                "the state did not change, so no rebuild"
            );
            deliver(
                &mut app,
                &ev_tx,
                vec![Event::FriendGames {
                    key_version: 0,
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
                key_version: 0,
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
                Event::TagNames(vec![(Lang::ZhTw, vec![(19, "動作".into())])]), // cjk-ok: zh-TW sample tag
                Event::Error("test error".into()),
            ],
        );
        assert!(app.tag_names.has(Lang::ZhTw));
        assert!(has_error(&app, "test error"));
    }

    /// A list that could not be fetched is empty: it does not replace one that is there.
    #[test]
    fn tag_names_are_added_per_language() {
        let (mut app, _jobs, ev_tx) = app();
        let list = |name: &str| vec![(19, name.to_owned())];
        for lists in [
            vec![(Lang::ZhTw, list("動作")), (Lang::En, list("Action"))], // cjk-ok: names in the stored language
            vec![(Lang::Ja, list("アクション")), (Lang::En, vec![])], // cjk-ok: names in the stored language
        ] {
            deliver(&mut app, &ev_tx, vec![Event::TagNames(lists)]);
        }
        let name = |lang| with_lang(lang, || app.tag_names.name(19));
        assert_eq!(name(Lang::En), "Action");
        assert_eq!(name(Lang::ZhTw), "動作"); // cjk-ok: a name in the stored language
        assert_eq!(name(Lang::Ja), "アクション"); // cjk-ok: a name in the stored language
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
                view("A", &["Action", "Gone", "Lost"]),
                view("B", &["Action"]),
                view("C", &["Old"]),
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
            assert!(app.settings_dirty.is_some(), "saves");
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("檢視「A」少了 Gone、Lost"), "{lines:?}"); // cjk-ok: zh-TW wording
            assert!(lines[0].contains("檢視「C」少了 Old"), "{lines:?}"); // cjk-ok: zh-TW wording
            assert!(!lines[0].contains("「B」"), "{lines:?}"); // cjk-ok: zh-TW wording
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
        assert!(app.settings_dirty.is_some(), "saves");
        assert_eq!(shown(&app), [3]);
        assert_eq!(refreshed(&jobs), [vec![3]]);
    }

    /// An App with the settings file in its own temporary folder; the test must delete the folder at the end.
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
            let original = r#"{"account_id":7,"views":[{"name":"My view"}]}"#;
            let (mut app, dir) = app_with_settings_file("unreadable", original);
            let path = app.paths.settings.clone();
            let lock = hold_for_test(&path, 0);
            let (settings, _, need_backup, _) = load_settings_report(&path);
            drop(lock);
            app.settings = settings;
            app.settings_need_backup = need_backup;
            // The account differs from the default, so a save is scheduled automatically.
            app.accounts_loaded(app.accounts.clone());
            assert!(app.settings_dirty.is_some());
            app.save_now();
            assert!(app.settings_dirty.is_none());
            let bak = backup_path(&path);
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
            assert!(has_error(&app, "已備份為")); // cjk-ok: zh-TW wording
            // Later saves make no backup.
            app.save_now();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn settings_are_not_overwritten_when_backup_fails() {
        with_lang(Lang::ZhTw, || {
            let (mut app, dir) = app_with_settings_file("nobak", "original");
            let path = app.paths.settings.clone();
            app.settings_need_backup = true;
            app.mark_dirty();
            // The original cannot be read (no backup possible), but overwriting by rename would succeed.
            let lock = hold_for_test(&path, 4);
            app.save_now();
            drop(lock);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
            assert!(app.settings_dirty.is_some(), "left for a retry");
            assert!(has_error(&app, "備份失敗"), "{:?}", app.errors.lines()); // cjk-ok: zh-TW wording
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
            assert!(app.settings_dirty.is_some(), "keeps the pending mark");
            assert!(
                app.save_wait().is_some_and(|w| w > SAVE_DEBOUNCE),
                "after a failure, wait longer before trying again"
            );
            app.save_now();
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(
                lines[0].contains("設定存檔失敗") && !lines[0].contains('×'), // cjk-ok: zh-TW wording
                "the same failure is reported only once: {lines:?}"
            );
            drop(lock);
            app.close();
            assert!(app.settings_dirty.is_none());
            let saved = load_settings_report(&path).0;
            assert_eq!(saved.account_id, Some(1), "saved at close");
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
        let (mut app, dir) = app_with_settings_file("close-locked", "original");
        let path = app.paths.settings.clone();
        let lock = hold_for_test(&path, 1);
        app.mark_dirty();
        let start = Instant::now();
        app.close();
        let took = start.elapsed();
        drop(lock);
        assert!(took >= CLOSE_RETRY_FOR, "gave up too early: {took:?}");
        // A loose upper limit: it only must not retry forever, so a busy machine gives no false failure.
        assert!(
            took < CLOSE_RETRY_FOR * 15,
            "closing took too long: {took:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Without a remembered account, pick the most recently logged in, not the first in the list.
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
        assert!(app.settings_dirty.is_some(), "saves");
        assert_eq!(
            app.load_gen,
            g + 1,
            "later read results of the old account are dropped"
        );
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
            "no tag list"
        );

        app.tag_names = TagNames::new(&[(19, "動作".into())], &[]); // cjk-ok: zh-TW sample tag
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
            "no new request once there is a tag list"
        );
    }

    /// The current filter or any view still has unconverted old tags: refresh asks for the tag list again, then converts and saves.
    #[test]
    fn refresh_retries_tag_names_until_legacy_tags_are_converted() {
        for in_view in [false, true] {
            let (mut app, jobs, ev_tx) = app();
            app.tag_names = TagNames::new(&[(492, "獨立".into())], &[]); // cjk-ok: zh-TW sample tag
            app.settings.views = vec![app.settings.snapshot("A")];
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
            assert!(app.settings_dirty.is_some(), "saves: in_view={in_view}");
        }
    }

    /// The selected list could not be fetched before and fell back to all collections; after a refresh it waits for new data and must not keep the fallback rows.
    #[test]
    fn refresh_shows_loading_instead_of_the_fallback_list() {
        for (choice, owned) in [
            (CollectionChoice::Library, Source::failed("timed out")),
            (
                CollectionChoice::One("uc-d".into()),
                Source::failed("timed out"),
            ),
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
            app.wishlist = Source::failed("timed out");
            app.friends.insert(111, Source::failed("timed out"));
            app.rebuild_all(false);
            assert!(!app.loading, "{choice:?}");
            assert_eq!(
                shown(&app),
                [1, 2],
                "{choice:?}: falls back to all collections"
            );
            app.act(Action::Refresh);
            assert!(app.loading && app.rows.is_empty(), "{choice:?}");
            assert_eq!(
                refreshed(&jobs),
                [vec![1, 2]],
                "{choice:?}: the rows shown before are still fetched"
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
                key_version: 0,
                result: Err("HTTP error: 500".into()),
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
            "a refresh asks again"
        );
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Refresh(_, ids) if ids == &[1, 2])),
            "the rows shown are still fetched"
        );
        app.act(Action::Refresh);
        assert_eq!(
            owned_requests(&jobs),
            0,
            "no repeated request while waiting for the result"
        );
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                key_version: 0,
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
        assert!(!app.loading, "the old list stays meanwhile");
        assert_eq!(shown(&app), [5]);
        deliver(
            &mut app,
            &ev_tx,
            vec![Event::Owned {
                steamid64: 1,
                key_version: 0,
                result: Ok(vec![owned_game(5), owned_game(6)]),
            }],
        );
        assert_eq!(shown(&app), [5, 6], "the newly bought game appears");
    }

    /// A fake Steam root folder; removed when it leaves scope (on panic too).
    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Handles the results of background file reads until the condition holds.
    fn wait_loader(app: &mut App, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out waiting for the background read"
            );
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
        // In the sample the most recently logged in is account 2; the remembered one is account 1.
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
        assert!(
            !app.loading,
            "no endless loading when the account list cannot be read"
        );
        assert_eq!(
            app.settings.account_id,
            Some(1),
            "the remembered account is unchanged"
        );
        assert!(
            app.settings_dirty.is_none(),
            "the settings are not rewritten"
        );

        std::fs::write(
            root.0.join("config/loginusers.vdf"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/loginusers.vdf"
            )),
        )
        .unwrap();
        app.act(Action::Refresh);
        assert!(
            app.local_loading(),
            "reading while the account list is read again"
        );
        wait_loader(&mut app, |a| !a.accounts.is_empty());
        assert_eq!(app.accounts.len(), 2);
        assert_eq!(app.current_account().map(|a| a.account_id), Some(1));
        assert!(app.settings_dirty.is_none());
    }

    /// Writes loginusers.vdf with these accounts, the last one the most recent, and gives each a
    /// data folder.
    fn sign_in(root: &std::path::Path, ids: &[u32]) {
        let mut text = "\"users\" {".to_owned();
        for id in ids {
            std::fs::create_dir_all(root.join(format!("userdata/{id}"))).unwrap();
            let steamid64 = 76561197960265728 + u64::from(*id);
            let recent = u8::from(Some(id) == ids.last());
            text += &format!(" \"{steamid64}\" {{ \"MostRecent\" \"{recent}\" }}");
        }
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(root.join("config/loginusers.vdf"), text + " }").unwrap();
    }

    #[test]
    fn refresh_finds_an_account_that_signed_in_since() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("scs-ui-sign-in-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        sign_in(&root.0, &[1, 2]);
        let (mut app, jobs, _ev_tx) = app();
        app.accounts.clear();
        app.loader = Some(Loader::spawn(root.0.clone(), Duration::from_secs(3600), || {}).unwrap());
        app.request_accounts();
        wait_loader(&mut app, |a| !a.local_loading());
        assert_eq!(app.accounts.len(), 2);
        app.owned = Source::Ready(HashMap::new());
        let generation = app.load_gen;
        owned_requests(&jobs);

        sign_in(&root.0, &[1, 2, 3]);
        app.act(Action::Refresh);
        wait_loader(&mut app, |a| a.accounts.len() == 3);
        assert_eq!(app.settings.account_id, Some(1), "the chosen one stays");
        assert!(app.settings_dirty.is_none());
        assert_eq!(app.load_gen, generation, "its data is not cleared");
        assert_eq!(owned_requests(&jobs), 1, "nor asked for twice");
        app.act(Action::Account { id: 3 });
        assert_eq!(app.current_account().map(|a| a.account_id), Some(3));
    }

    /// Steam may be writing the file: only a list that has accounts, without the chosen one,
    /// chooses another.
    #[test]
    fn an_empty_or_unreadable_account_list_changes_nothing() {
        use crate::steam::SteamError;
        let account = |account_id: u32| Account {
            steamid64: account_id.into(),
            account_id,
            persona_name: String::new(),
            most_recent: account_id == 2,
        };
        let (mut app, _jobs, _ev_tx) = app();
        app.accounts.clear();
        app.apply_loader_event(LoaderEvent::Accounts(Ok(Vec::new())));
        assert_eq!(app.settings.account_id, Some(1));
        app.apply_loader_event(LoaderEvent::Accounts(Ok(vec![account(1), account(2)])));
        assert_eq!(app.settings.account_id, Some(1));
        assert!(app.settings_dirty.is_none(), "nothing to save");

        // Read again after that: the accounts and the data shown stay too.
        let generation = app.load_gen;
        app.apply_loader_event(LoaderEvent::Accounts(Ok(Vec::new())));
        app.apply_loader_event(LoaderEvent::Accounts(Err(SteamError::NotInstalled)));
        assert_eq!((app.accounts.len(), app.load_gen), (2, generation));
        assert_eq!(app.errors.lines().len(), 1, "the failure is said");

        app.apply_loader_event(LoaderEvent::Accounts(Ok(vec![account(2)])));
        assert_eq!(app.settings.account_id, Some(2), "the chosen one is gone");
        assert_eq!(app.load_gen, generation + 1);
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
                r#"[["user-collections.uc-a", {{"value": "{{\"id\":\"uc-a\",\"name\":\"A\",\"added\":[{appid}]}}"}}]]"#
            );
            std::fs::write(dir.join("cloud-storage-namespace-1.json"), json).unwrap();
        };
        put(1);
        let (mut app, _jobs, _ev_tx) = app();
        // A long watch interval: only "refresh" reads again.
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
                key_version: 0,
                result: Ok(vec![owned_game(1)]),
            }],
        );
        assert_eq!(
            app.rows[0].recent_min,
            Some(0),
            "the first record is the baseline"
        );
        assert_eq!(app.rows[1].recent_min, None, "no record");
    }

    /// An App with records in files; the folder is deleted when TempRoot leaves scope, so it must be dropped after App.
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
            "everything is in the main file"
        );
        let (mut saved, _) = History::open(&app.paths.history, 5, std::sync::Arc::new(|| {}));
        assert!(saved.play(1).is_some());
        saved.close();
    }

    /// An App with notes and records in files, and unsaved settings in the same folder.
    fn app_with_data_files(tag: &str) -> (TempRoot, App) {
        let (root, mut app) = app_with_history_file(tag);
        app.paths.notes = root.0.join("notes.sqlite");
        app.paths.settings = root.0.join("settings.json");
        app.note_store = Some(NotesStore::open(&app.paths.notes).unwrap());
        app.load_notes();
        app.mark_dirty();
        (root, app)
    }

    fn note(text: &str) -> crate::notes::Note {
        crate::notes::Note {
            text: text.into(),
            ..Default::default()
        }
    }

    fn saved_note(app: &App, appid: u32) -> Option<String> {
        let store = NotesStore::open(&app.paths.notes).unwrap();
        store.load(1).unwrap().get(&appid).map(|n| n.text.clone())
    }

    #[test]
    fn preparing_an_update_fails_while_settings_stay_locked_and_data_is_still_saved() {
        with_lang(Lang::En, || {
            let (root, mut app) = app_with_data_files("update-locked");
            std::fs::write(&app.paths.settings, "{}").unwrap();
            let lock = hold_for_test(&app.paths.settings, 1);
            let err = app.prepare_update().unwrap_err();
            drop(lock);
            assert!(err.starts_with("Could not save the settings"), "{err}");
            assert!(app.settings_dirty.is_some(), "saved later");
            assert!(app.save_note(1, 1, note("after")), "notes are still saved");
            app.record_play(PlaySource::Owned);
            // Nothing was closed, so even this resume opens nothing again.
            app.resume_after_update_failure();
            assert!(app.errors.lines().iter().all(|l| !l.contains("open")));
            app.close();
            assert_eq!(saved_note(&app, 1).as_deref(), Some("after"));
            let (mut saved, _) = History::open(&app.paths.history, 5, std::sync::Arc::new(|| {}));
            assert!(saved.play(1).is_some(), "records are still saved");
            saved.close();
            drop(root);
        });
    }

    #[test]
    fn preparing_an_update_saves_and_closes_everything_and_failure_opens_it_again() {
        let (root, mut app) = app_with_data_files("update-ready");
        assert!(app.save_note(1, 1, note("before")));
        app.record_play(PlaySource::Owned);
        assert!(root.0.join("notes.sqlite-wal").exists());
        assert_eq!(app.prepare_update(), Ok(()));
        assert!(app.settings_dirty.is_none());
        assert_eq!(
            load_settings_report(&app.paths.settings).0.account_id,
            Some(1)
        );
        for wal in ["notes.sqlite-wal", "history.sqlite-wal"] {
            assert!(
                !root.0.join(wal).exists(),
                "{wal} is merged into the main file"
            );
        }
        assert_eq!(saved_note(&app, 1).as_deref(), Some("before"));
        assert!(!app.save_note(1, 2, note("while closed")), "notes wait");
        app.owned = Source::Ready(
            [(
                5,
                OwnedGame {
                    playtime_min: 30,
                    ..owned_game(5)
                },
            )]
            .into(),
        );
        app.record_play(PlaySource::Owned);

        app.resume_after_update_failure();
        assert!(
            app.errors.lines().iter().all(|l| !l.contains("open")),
            "{:?}",
            app.errors.lines()
        );
        assert!(app.save_note(1, 2, note("after")));
        app.close();
        assert_eq!(saved_note(&app, 2).as_deref(), Some("after"));
        let (mut saved, _) = History::open(&app.paths.history, 5, std::sync::Arc::new(|| {}));
        let playtime = saved.export().unwrap().playtime;
        assert!(
            playtime.iter().any(|r| r.minutes == 30),
            "the playtime recorded while closed is saved too: {playtime:?}"
        );
        saved.close();
        drop(root);
    }

    #[test]
    fn notes_read_while_closed_for_an_update_are_read_again_on_resume() {
        let (root, mut app) = app_with_data_files("update-reload");
        assert!(app.save_note(1, 1, note("kept")));
        assert_eq!(app.prepare_update(), Ok(()));
        // An account reload while the store is closed cannot read the notes.
        app.load_notes();
        assert!(!matches!(app.notes, Source::Ready(_)));
        app.resume_after_update_failure();
        assert_eq!(app.note_of(1).text, "kept", "read again");
        assert!(app.save_note(1, 2, note("after")), "and editable");
        app.close();
        assert_eq!(saved_note(&app, 2).as_deref(), Some("after"));
        drop(root);
    }

    #[test]
    fn an_automatic_check_runs_once_a_day_and_is_saved() {
        let (mut app, _jobs, _ev) = app();
        app.settings_dirty = None;
        assert!(app.begin_auto_check(), "never checked");
        let last = app.settings.update.last_check.expect("recorded");
        assert!((data::now_secs() - last).abs() <= 1);
        assert!(app.settings_dirty.is_some(), "saved");
        app.settings_dirty = None;
        assert!(!app.begin_auto_check(), "checked just now");
        assert!(app.settings_dirty.is_none(), "nothing changed");
        assert_eq!(app.settings.update.last_check, Some(last));
        app.settings.update.last_check = Some(last - update::CHECK_INTERVAL_SECS);
        assert!(app.begin_auto_check(), "a day later");
        app.settings.update.auto_check = false;
        app.settings.update.last_check = None;
        assert!(!app.begin_auto_check(), "turned off");
        assert_eq!(app.settings.update.last_check, None);
    }

    #[test]
    fn what_a_check_shows_follows_the_skipped_version() {
        let (mut app, _jobs, _ev) = app();
        let offer = update::Offer {
            version: "1.1.0".into(),
            notes: None,
        };
        let found = || update::Checked::Found(offer.clone());
        let shown = Some(update::UpdateEvent::Available(offer.clone()));
        let event = |app: &App, manual| app.after_update_check(found(), manual, None).event;
        assert_eq!(event(&app, false), shown);
        app.settings.update.skipped = Some("1.1.0".into());
        assert_eq!(event(&app, false), None);
        assert_eq!(event(&app, true), shown);
        assert_eq!(app.update_shown_again(shown.as_ref()), None, "skipped");
        app.settings.update.skipped = None;
        assert_eq!(app.update_shown_again(shown.as_ref()), shown);
    }

    #[test]
    fn notes_that_cannot_be_opened_again_are_reported() {
        with_lang(Lang::En, || {
            let (root, mut app) = app_with_data_files("update-reopen");
            assert_eq!(app.prepare_update(), Ok(()));
            app.paths.notes = root.0.join("missing").join("notes.sqlite");
            std::fs::write(root.0.join("missing"), "a file, not a folder").unwrap();
            app.resume_after_update_failure();
            assert!(app.note_store.is_none());
            let lines = app.errors.lines();
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("Could not open the notes")),
                "{lines:?}"
            );
            app.close();
            drop(root);
        });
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
            while !has_error(
                &app,
                "歷史紀錄存檔失敗", // cjk-ok: zh-TW wording
            ) {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "timed out waiting for the write to fail"
                );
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
        // The new account's data is still being read: neither keep the previous account's nor treat it as "read but empty".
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
        assert_eq!(asked, [2], "asks for the new account's owned games");
    }

    #[test]
    fn changes_are_reported_once() {
        let (mut app, _jobs, ev_tx) = app();
        app.take_changes();
        app.tick();
        assert_eq!(app.take_changes(), None, "no event, no notice");
        ev_tx.send(Event::Progress { done: 1, total: 3 }).unwrap();
        app.tick();
        assert_eq!(app.take_changes(), Some(false), "only the progress changed");
        assert_eq!(app.take_changes(), None);
        app.rebuild_all(false);
        app.push_error("error".into());
        assert_eq!(
            app.take_changes(),
            Some(true),
            "a row change is not overwritten by later ones"
        );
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
        assert!(app.settings_dirty.is_some(), "not saved before it is due");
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
        // Tests run at the same time: each App gets a folder of its own.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = TempRoot(
            std::env::temp_dir().join(format!("bnh-app-{access:?}-{}-{n}", std::process::id())),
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
            for id in ["tags", "rating", "players", "updated", "released"] {
                let column = columns::cell_index(id).unwrap();
                assert_eq!(row["c"][column], "無資料", "{id}: {row}"); // cjk-ok: zh-TW wording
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
                assert!(reason.contains("沒有網路"), "{reason}"); // cjk-ok: zh-TW wording
                assert!(!reason.contains("重新抓取"), "{reason}"); // cjk-ok: zh-TW wording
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
                assert!(app.friends.values().all(|f| !f.is_loading()), "{access:?}");
                assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
                app.close();
            }
        });
    }

    #[test]
    fn owned_result_needs_key_and_current_account() {
        assert!(accept_owned(Some(7), 7, true));
        assert!(!accept_owned(Some(7), 7, false), "the key was deleted");
        assert!(!accept_owned(Some(8), 7, true), "another account");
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
                    "無法建立資料夾 <data>：",                        // cjk-ok: zh-TW wording
                    "快取開啟失敗，改用暫時快取（關閉程式後清空）：", // cjk-ok: zh-TW wording
                    "讀取 API key 失敗：broken",                      // cjk-ok: zh-TW wording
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
                data_paths(&data, true, &mut errors);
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

    /// Lists that are asked for when the worker has ended do not come: the ones from before stay,
    /// or the ones that the app kept in the cache are used.
    #[test]
    fn lists_are_not_waited_for_once_the_worker_is_gone() {
        let wish = |appid| WishlistItem {
            appid,
            priority: None,
            date_added: None,
        };
        for before in [false, true] {
            let (mut app, jobs, _ev) = app();
            add_collection(&mut app, friend_col("uc-f"));
            let cache = app.cache.as_ref().unwrap();
            let games = |id: u32| {
                format!(r#"{{"response":{{"game_count":1,"games":[{{"appid":{id}}}]}}}}"#)
            };
            cache
                .put_ok(0, CacheSource::Owned(1), &games(5), 1)
                .unwrap();
            cache.put_friend_ok(111, "[6]", 1).unwrap();
            let list = r#"{"response":{"items":[{"appid":7}]}}"#;
            cache.put_ok(1, CacheSource::Wishlist, list, 1).unwrap();
            if before {
                app.owned = Source::Ready(HashMap::new());
                app.wishlist = Source::Ready(vec![wish(8)]);
                let private = Source::Ready(FriendLibrary::Private);
                app.friends.insert(111, private);
            }
            app.settings.collection = CollectionChoice::Library;
            drop(jobs);
            for _ in 0..2 {
                app.act(Action::Refresh);
                assert!(!app.loading, "{before}");
                let owned = app.owned.value().unwrap();
                assert_eq!(owned.contains_key(&5), !before);
                let wanted = wish(if before { 8 } else { 7 });
                assert_eq!(app.wishlist.value(), Some(&vec![wanted]));
                let friend = if before {
                    FriendLibrary::Private
                } else {
                    FriendLibrary::Owned([6].into())
                };
                assert_eq!(app.friends[&111].value(), Some(&friend));
                let waiting = app.owned.is_loading()
                    || app.wishlist.is_loading()
                    || app.friends[&111].is_loading();
                assert!(!waiting, "{before}");
            }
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
            (Lang::ZhTw, ["抓取好友的遊戲庫失敗：x", "背景抓取已停止"]), // cjk-ok: zh-TW wording
        ] {
            with_lang(lang, || {
                let (mut app, jobs, ev_tx) = app();
                app.settings.filter.friends = vec![111];
                let failed = Event::FriendGames {
                    key_version: 0,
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
                    "檢視的標籤篩選有舊標籤找不到，已移除：檢視「A」少了 Gone、Lost；檢視「B」少了 Old", // cjk-ok: zh-TW wording
                    "標籤篩選有 1 個舊標籤找不到，已移除：X", // cjk-ok: zh-TW wording
                    "標籤篩選有 2 個舊標籤找不到，已移除：X、Y", // cjk-ok: zh-TW wording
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
                    "原設定檔備份失敗，先不存檔以免覆寫它，稍後會重試：", // cjk-ok: zh-TW wording
                    "原設定檔已備份為 <bak>",                             // cjk-ok: zh-TW wording
                    "設定存檔失敗，稍後會重試：",                         // cjk-ok: zh-TW wording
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

    const OWNED: &str = include_str!("../../tests/fixtures/api/owned_ok.json");
    const WISHLIST: &str = include_str!("../../tests/fixtures/api/wishlist_ok.json");
    /// Account 2 of tests/fixtures/loginusers.vdf, the most recent one.
    const ACCOUNT: u32 = 2;
    const STEAMID: u64 = 76_561_197_960_265_730;

    /// The fixtures as a Steam folder: account 2 has the collections and localconfig.vdf of
    /// tests/fixtures.
    fn fake_steam(root: &Path) {
        let fixture = |name: &str| std::fs::read(Path::new("tests/fixtures").join(name)).unwrap();
        for (path, name) in [
            (root.join("config/loginusers.vdf"), "loginusers.vdf"),
            (
                crate::steam::collections::collections_path(root, ACCOUNT),
                "cloud-storage-namespace-1.json",
            ),
            (
                crate::steam::localconfig::localconfig_path(root, ACCOUNT),
                "localconfig.vdf",
            ),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, fixture(name)).unwrap();
        }
    }

    /// The app's folder in root/app, as the app leaves it, and Steam in root/steam: the app was
    /// run once without Steam, and the cache holds the owned list and the wishlist of account 2.
    fn installed(name: &str) -> TempRoot {
        let root =
            TempRoot(std::env::temp_dir().join(format!("bnh-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        fake_steam(&root.0.join("steam"));
        let mut app = start_without_steam(&root.0.join("app"), Access::Offline);
        app.mark_dirty();
        app.close();
        drop(app);
        let cache = Cache::open(&root.0.join("app/data/cache.sqlite")).unwrap();
        let now = data::now_secs();
        cache
            .put_ok(0, CacheSource::Owned(ACCOUNT), OWNED, now)
            .unwrap();
        cache
            .put_ok(ACCOUNT, CacheSource::Wishlist, WISHLIST, now)
            .unwrap();
        root
    }

    fn env_in(root: &Path, access: Access) -> AppEnv {
        let key_store = FakeKeyStore::default();
        key_store.set("test-key").unwrap();
        AppEnv {
            root: root.join("app"),
            steam_root: Some(root.join("steam")),
            key_store: Box::new(key_store),
            access,
        }
    }

    /// Every file in the folder and its subfolders, with its content.
    fn files_in(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(files_in(&path));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.push((path, bytes));
            }
        }
        out.sort();
        out
    }

    /// The names of every file in the folder and its subfolders.
    fn names_in(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(names_in(&path));
            } else {
                out.push(path);
            }
        }
        out.sort();
        out
    }

    /// The main files and settings.json, which no reader may change. The -wal and -shm files of
    /// an open database belong to it, and parts of them are locked.
    fn main_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let names = names_in(dir).into_iter();
        let main = names.filter(|p| !p.to_string_lossy().ends_with("-wal"));
        let main = main.filter(|p| !p.to_string_lossy().ends_with("-shm"));
        main.map(|p| {
            let bytes = std::fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect()
    }

    /// The account is picked, the play time read and the list shown, all of which the app would
    /// save; the read-only App leaves every file as it was and adds none (asked for full access,
    /// it still gets read-only).
    #[test]
    fn load_blocking_reads_everything_and_writes_nothing() {
        let root = installed("ro-hash");
        let data = root.0.join("app/data");
        let before = files_in(&data);
        let mut app = App::load_blocking(env_in(&root.0, Access::Full))
            .ok()
            .unwrap();
        assert!(app.jobs.is_none() && !app.local_loading());
        assert_eq!(app.settings.account_id, Some(ACCOUNT));
        assert!(app.local.value().is_some_and(|m| !m.is_empty()));
        app.settings.collection = CollectionChoice::Library;
        app.rebuild_all(true);
        assert!(!app.loading);
        // 10 is hidden.
        assert_eq!(shown(&app), [20], "the owned list the app kept");
        app.settings.collection = CollectionChoice::Wishlist;
        app.rebuild_all(true);
        assert_eq!(shown(&app), [70, 400, 620]);
        // The fake Steam folder has no appinfo data; nothing else is wrong.
        let errors = app.errors.lines();
        assert!(errors.iter().all(|e| e.contains("appinfo")), "{errors:?}");
        app.mark_dirty();
        app.save_now();
        assert!(app.settings_dirty.is_none() && app.save_error.is_none());
        app.close();
        drop(app);
        let mut after = files_in(&data);
        after.retain(|(path, _)| !is_leftover(path));
        assert_eq!(after, before);
    }

    /// The app keeps the lock of its data folder until it ends, where one is needed; bnh takes none
    /// (load_blocking_creates_no_missing_file).
    #[test]
    fn the_app_locks_its_data_folder() {
        let root = installed("data-lock");
        let lock = root.0.join("app/data/lock");
        #[cfg(windows)]
        assert!(!lock.exists(), "open files protect themselves");
        #[cfg(not(windows))]
        assert!(std::fs::File::open(lock).unwrap().try_lock().is_err());
    }

    /// Steam installs its own runtime on Linux with a manifest like that of a game (1628350): it is
    /// known to be installed, and never listed.
    #[test]
    fn the_steam_runtime_is_not_a_game() {
        const RUNTIME: u32 = 1_628_350;
        let root = installed("runtime");
        let apps = root.0.join("steam/steamapps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("libraryfolders.vdf"), r#""libraryfolders" { }"#).unwrap();
        for id in [20, RUNTIME] {
            let manifest = format!(
                r#""AppState" {{ "appid" "{id}" "Universe" "1" "StateFlags" "4" "installdir" "Dir {id}" }}"#
            );
            std::fs::write(apps.join(format!("appmanifest_{id}.acf")), manifest).unwrap();
        }
        let mut app = App::load_blocking(env_in(&root.0, Access::ReadOnly))
            .ok()
            .unwrap();
        assert_eq!(app.installed.value(), Some(&HashSet::from([20, RUNTIME])));
        app.settings.filter.show_non_games = true;
        for choice in [
            CollectionChoice::AllCollections,
            CollectionChoice::Library,
            CollectionChoice::Wishlist,
        ] {
            app.settings.collection = choice;
            app.rebuild_all(false);
            assert!(!shown(&app).is_empty() && !shown(&app).contains(&RUNTIME));
        }
    }

    /// The app is open and writing: its -wal and -shm files are there, a committed note and owned
    /// list are still only in the -wal, and a write is under way. All that was committed is read,
    /// and the main files stay as they are.
    #[test]
    fn load_blocking_reads_while_the_app_writes() {
        let root = installed("ro-busy");
        let data = root.0.join("app/data");
        let writer = Cache::open(&data.join("cache.sqlite")).unwrap();
        let more = r#"{"response":{"games":[{"appid":10},{"appid":20},{"appid":30}]}}"#;
        writer
            .put_ok(0, CacheSource::Owned(ACCOUNT), more, data::now_secs())
            .unwrap();
        let mut notes = NotesStore::open(&data.join("notes.sqlite")).unwrap();
        let note = crate::notes::Note {
            rating: Some(4),
            ..Default::default()
        };
        notes.set(ACCOUNT, 10, &note, 1).unwrap();
        let busy = rusqlite::Connection::open(data.join("cache.sqlite")).unwrap();
        busy.execute_batch("BEGIN IMMEDIATE; DELETE FROM entries;")
            .unwrap();
        let before = main_files(&data);
        let names = names_in(&data);
        let mut app = App::load_blocking(env_in(&root.0, Access::ReadOnly))
            .ok()
            .unwrap();
        app.settings.collection = CollectionChoice::Library;
        app.rebuild_all(false);
        assert_eq!(shown(&app), [20, 30]);
        assert_eq!(app.note_of(10), note);
        // The fake Steam folder has no appinfo data; nothing else is wrong.
        let errors = app.errors.lines();
        assert!(errors.iter().all(|e| e.contains("appinfo")), "{errors:?}");
        app.close();
        drop(app);
        assert_eq!(main_files(&data), before);
        let mut after = names_in(&data);
        after.retain(|path| names.contains(path) || !is_leftover(path));
        assert_eq!(after, names);
        busy.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn load_blocking_needs_the_data_folder() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("bnh-ro-none-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        fake_steam(&root.0.join("steam"));
        for (lang, want) in [
            (Lang::En, "There is no data yet. Open the app once first"),
            (Lang::ZhTw, "還沒有資料，請先開主程式一次"), // cjk-ok: zh-TW wording
        ] {
            with_lang(lang, || {
                let err = App::load_blocking(env_in(&root.0, Access::ReadOnly)).err();
                assert_eq!(err.as_deref(), Some(want));
            });
        }
        assert!(!root.0.join("app").exists());
    }

    /// A read-only App refuses what would write, rather than seem to succeed while nothing is
    /// saved: the key stays as it is in the Credential Manager.
    #[test]
    fn read_only_refuses_what_would_write() {
        let (mut app, _jobs, _ev) = app();
        let store = FakeKeyStore::install(&mut app);
        store.set("OLDKEY").unwrap();
        app.read_only = true;
        let refused = "Opened read-only, so nothing can be changed here";
        with_lang(Lang::En, || {
            let key = "0123456789ABCDEF0123456789ABCDEF";
            assert_eq!(app.set_key(key).err().as_deref(), Some(refused));
            assert_eq!(app.delete_key().err().as_deref(), Some(refused));
            assert_eq!(app.restore_backup().err().as_deref(), Some(refused));
            let missing = Path::new("no-such-notes.json");
            assert_eq!(app.import_notes(missing).err().as_deref(), Some(refused));
        });
        assert_eq!(store.saved().as_deref(), Some("OLDKEY"));
    }

    /// Without the files the app makes, nothing is made either: no notes, no records, no
    /// settings; the cache that cannot be opened is replaced by an empty one in memory.
    #[test]
    fn load_blocking_creates_no_missing_file() {
        let root =
            TempRoot(std::env::temp_dir().join(format!("bnh-ro-empty-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        fake_steam(&root.0.join("steam"));
        let data = root.0.join("app/data");
        std::fs::create_dir_all(&data).unwrap();
        let mut app = App::load_blocking(env_in(&root.0, Access::ReadOnly))
            .ok()
            .unwrap();
        assert!(app.cache.is_some() && app.note_store.is_some());
        assert_eq!(app.notes, Source::Ready(NoteMap::new()));
        assert_eq!(app.owned, Source::Unavailable(Reason::NotFound));
        assert!(!app.rows.is_empty());
        app.mark_dirty();
        app.close();
        drop(app);
        assert_eq!(names_in(&data), Vec::<PathBuf>::new());
    }

    /// The same environment shows the same lists, in the same order, read-only as in the app,
    /// which got the owned list and the wishlist from its worker.
    #[test]
    fn load_blocking_shows_what_the_app_shows() {
        let root = installed("ro-same");
        let mut app = App::new(env_in(&root.0, Access::Offline), std::sync::Arc::new(|| {}));
        let (jobs, _job_rx) = channel();
        let (ev_tx, events) = channel();
        app.jobs = Some(jobs);
        app.events = events;
        wait_loader(&mut app, |a| !a.local_loading() && !a.accounts.is_empty());
        let games = crate::fetch::parse::parse_owned_games(OWNED)
            .unwrap()
            .unwrap();
        let wishlist = crate::fetch::parse::parse_wishlist(WISHLIST).unwrap();
        deliver(
            &mut app,
            &ev_tx,
            vec![
                Event::Owned {
                    steamid64: STEAMID,
                    key_version: 0,
                    result: Ok(games),
                },
                Event::Wishlist {
                    steamid64: STEAMID,
                    result: Ok(wishlist),
                },
            ],
        );
        // Records and settings are saved, so both read the same.
        app.close();
        let mut ro = App::load_blocking(env_in(&root.0, Access::ReadOnly))
            .ok()
            .unwrap();
        let rows = |app: &App| -> Vec<String> {
            app.visible()
                .into_iter()
                .map(|r| {
                    format!(
                        "{:?}",
                        GameRow {
                            score: None,
                            ..r.clone()
                        }
                    )
                })
                .collect()
        };
        // uc-unplayed is the dynamic collection; uc-dyn of the fixtures is empty in both, which
        // proves nothing, so it is left out.
        for choice in [
            CollectionChoice::AllCollections,
            CollectionChoice::One("uc-act".into()),
            CollectionChoice::One("uc-unplayed".into()),
            CollectionChoice::Library,
            CollectionChoice::Wishlist,
        ] {
            for a in [&mut app, &mut ro] {
                a.settings.collection = choice.clone();
                a.rebuild_all(false);
                assert!(!a.loading, "{choice:?}");
            }
            assert!(!rows(&app).is_empty(), "{choice:?}");
            assert_eq!(rows(&ro), rows(&app), "{choice:?}");
        }
        ro.close();
    }

    /// Without a worker the lists come from what the app kept: the owned list, the wishlist and
    /// the friends' libraries. What was not kept, or cannot be read, is not waited for.
    #[test]
    fn without_a_worker_the_kept_lists_are_used() {
        let (mut app, _jobs, _ev) = app();
        app.jobs = None;
        add_collection(&mut app, friend_col("uc-f"));
        let games = |ids: &str| format!(r#"{{"response":{{"games":[{ids}]}}}}"#);
        let private = include_str!("../../tests/fixtures/api/owned_private.json");
        let cache = app.cache.as_ref().unwrap();
        let owned = games(r#"{"appid":5},{"appid":6}"#);
        cache.put_ok(0, CacheSource::Owned(1), &owned, 1).unwrap();
        cache.put_ok(1, CacheSource::Wishlist, WISHLIST, 1).unwrap();
        cache.put_friend_ok(111, "[6]", 1).unwrap();
        app.request_owned();
        app.request_wishlist();
        app.request_friends(false);
        for (choice, want) in [
            (CollectionChoice::One("uc-f".into()), vec![6]),
            (CollectionChoice::Library, vec![5, 6]),
            (CollectionChoice::Wishlist, vec![70, 400, 620]),
        ] {
            app.settings.collection = choice.clone();
            app.rebuild_all(false);
            assert_eq!(shown(&app), want, "{choice:?}");
        }
        let friend = |app: &mut App, body: &str| {
            app.cache
                .as_ref()
                .unwrap()
                .put_friend_ok(111, body, 1)
                .unwrap();
            app.request_friends(true);
            app.friends[&111].clone()
        };
        assert_eq!(
            friend(&mut app, "null"),
            Source::Ready(FriendLibrary::Private)
        );
        assert_eq!(friend(&mut app, "not json"), not_kept());
        let owned = |app: &mut App, body: Option<&str>| {
            let cache = app.cache.as_ref().unwrap();
            match body {
                Some(body) => cache.put_ok(0, CacheSource::Owned(1), body, 1).unwrap(),
                None => cache.remove(0, CacheSource::Owned(1)).unwrap(),
            }
            app.request_owned();
            app.owned.clone()
        };
        assert!(matches!(
            owned(&mut app, Some("not json")),
            Source::Failed { last: None, .. }
        ));
        // As in the app, which got the private reply from its worker.
        let private_owned = owned(&mut app, Some(private));
        assert_eq!(private_owned, Source::failed(ListError::PrivateProfile));
        let (shown, said) = with_lang(Lang::En, || {
            (private_owned.error(), ListError::PrivateProfile.to_string())
        });
        assert_eq!(shown, Some(said));
        assert_eq!(owned(&mut app, None), not_kept());
        let wishlist = |app: &mut App, body: Option<&str>| {
            let cache = app.cache.as_ref().unwrap();
            match body {
                Some(body) => cache.put_ok(1, CacheSource::Wishlist, body, 1).unwrap(),
                None => cache.remove(1, CacheSource::Wishlist).unwrap(),
            }
            app.request_wishlist();
            app.wishlist.clone()
        };
        assert!(matches!(
            wishlist(&mut app, Some("not json")),
            Source::Failed { last: None, .. }
        ));
        assert_eq!(
            wishlist(&mut app, Some(r#"{"response":{}}"#)),
            Source::Unavailable(Reason::EmptyOrPrivate)
        );
        assert_eq!(wishlist(&mut app, None), not_kept());
        wishlist(&mut app, Some(WISHLIST));
        app.cache.as_ref().unwrap().fail_reads_for_test();
        app.request_wishlist();
        assert!(
            (app.wishlist.error()).is_some_and(|e| e.contains("read the cache")),
            "{:?}",
            app.wishlist
        );
        app.cache = None;
        app.wishlist = Source::NotLoaded;
        app.request_owned();
        app.request_wishlist();
        assert_eq!(app.owned, not_kept());
        assert_eq!(app.wishlist, not_kept());
        assert_eq!(friend_without_cache(&mut app), not_kept());
    }

    fn not_kept<T>() -> Source<T> {
        Source::Unavailable(Reason::NotFound)
    }

    fn friend_without_cache(app: &mut App) -> Source<FriendLibrary> {
        app.request_friends(true);
        app.friends[&111].clone()
    }
}
