//! Background fetch worker: fills in each game's store data, rating and tags (GetItems batches) and thumbnails in turn, and gets the tag name list.
//!
//! One std thread owns the HTTP client and the cache; the UI sends Job and receives Event over mpsc.

mod achievements;
mod batch;
mod dlc;
mod friend_list;
mod friends;
mod keyless;
mod lists;
mod panel;
mod players;
mod queue;
mod report;
mod row;
mod source;
#[cfg(test)]
pub(crate) mod test_rig;
mod thumbs;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cache::{Cache, CacheLocation, Source};
use crate::fetch::FetchError;
use crate::fetch::http::Http;
use crate::fetch::parse::{Friend, OwnedGame, WishlistItem};
use crate::i18n::Lang;
use crate::region::Region;
use crate::steam::achievements::Progress;
use crate::t;
use achievements::AchievementQueue;
use batch::Outcome;
use dlc::DlcNames;
use keyless::Asker;
use players::{GameList, LISTS};
use report::{ErrorKind, ServerErrors};

pub use queue::JobQueue;
pub use row::{last_played_date, newest_play, row_from_cache};
pub use source::{
    fallback_reviews_pending, not_in_taiwan, other_region_asked, region_item_pending,
};

/// Why a list was not fetched. Worded when shown, in the language of that moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// The games in the profile are not public, or the key belongs to another account.
    PrivateProfile,
    /// HTTP 401 or 403.
    InvalidKey,
    /// api.steampowered.com is paused.
    RateLimited,
    /// It failed within the last day, so it is not tried again yet.
    WishlistFailedRecently,
    /// As above, for the library of a friend.
    FriendFailedRecently,
    /// HTTP 401 or 403 for the friend list: it is not public, or the key is wrong. Never taken for the
    /// second, as the first is common.
    FriendListRefused,
    InvalidSteamId,
    Fetch(FetchError),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&match self {
            Self::PrivateProfile => t!("fetch.private_profile"),
            Self::InvalidKey => t!("key.invalid"),
            Self::RateLimited => t!("fetch.api_limited"),
            Self::WishlistFailedRecently => t!("wishlist.failed_recently"),
            Self::FriendFailedRecently => t!("friends.failed_recently"),
            Self::FriendListRefused => t!("friends.list_refused"),
            Self::InvalidSteamId => t!("steam.bad_id"),
            Self::Fetch(e) => e.to_string(),
        })
    }
}

/// How long each idle wait lasts when all remaining work waits on paused hosts.
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// When appids were skipped for network errors and there is no other work, how often to check whether the network has recovered.
/// Shorter in tests, so the probe after the timeout can be tested.
const NET_RETRY: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(60)
};

/// Jobs the UI sends to the worker. Deliberately no derive Debug, so the key is never printed.
///
/// Jobs for data that has texts say in which language. When it is another one than before, what
/// is still queued in the old language is dropped (see use_lang).
pub enum Job {
    /// Fills in only Missing/Stale sources.
    Refresh(Lang, Vec<u32>),
    /// Put at the front of the queue and fetched again by force; the game's old data and old thumbnail stay until it succeeds.
    ForceOne(Lang, u32),
    OwnedGames {
        key: String,
        steamid64: u64,
        /// The KeyVersion when sent; a different version when taken out means the key was replaced or deleted, so no more requests are sent.
        key_version: u64,
    },
    /// The key was deleted: stop the friend and achievement queries that use it, and keep nothing of it in memory.
    ForgetKey,
    /// Gets the tag name list (this language and English); one cached within 30 days is reported as it is, without a refetch.
    TagNames(Lang),
    /// Fetches the game libraries of these friends (32-bit accountid); ones cached within 1 day are reported as they are, without a refetch.
    FriendGames {
        key: String,
        /// As in OwnedGames.
        key_version: u64,
        accountids: Vec<u32>,
    },
    /// The friends of this account (32-bit accountid) and their names, for the menu of the filter by
    /// friends: sent only when the user opens it. One fetched within 1 day is reported as it is.
    FriendList {
        key: String,
        /// As in OwnedGames.
        key_version: u64,
        accountid: u32,
    },
    /// This account's wishlist (needs no key); one cached within 1 day is reported as it is, without a refetch.
    Wishlist { steamid64: u64 },
    /// Appids to fetch prices for (games on the wishlist that are not owned); the whole set replaces the last one; empty means fetch none.
    /// Only these appids send price requests. Prices do not depend on the language, but these appids' store data is filled in along with them.
    /// The prices are those of the store region; each answer is stored under the region it
    /// was asked for in, also when another region comes in the meantime. The App sends it before every
    /// Refresh, whose games are asked for in this region too when Taiwan's store does not have them.
    Prices(Lang, Region, Vec<u32>),
    /// Appids whose number of players now is asked, in this order; the whole set replaces the last one; empty means stop asking.
    /// Ones still valid in the cache are not fetched again, and their turn comes after everything else.
    Players(Vec<u32>),
    /// The game whose achievement list is shown: how many players have each of its achievements is
    /// asked, before everything else, as the user looks at it; for a while after a failure, after
    /// everything else. It takes the place of the last one.
    AchievementRates(u32),
    /// The game whose news is shown: asked as its AchievementRates.
    News(u32),
    /// The game whose DLC list is shown: which DLC it has is asked as its AchievementRates.
    Dlc(u32),
    /// The DLC (ids) of that game that have no fresh store data: asked for in batches, in turn with
    /// other work, the first one before it. They take the place of those of the last game, also
    /// when there are none.
    DlcNames {
        lang: Lang,
        game: u32,
        ids: Vec<u32>,
    },
    /// Appids whose news is asked for the date of the last update; as Players, with which it takes turns.
    NewsOf(Vec<u32>),
    /// Appids whose achievements are asked through the API; the whole set replaces the last one; empty means stop asking.
    /// Ones cached within 7 days are not fetched again, and their turn comes only after all store data is processed.
    Achievements {
        key: String,
        accountid: u32,
        lang: Lang,
        appids: Vec<u32>,
        /// The user asked: accounts stopped earlier because the profile is not public are tried again at once too.
        retry: bool,
    },
}

/// Fetch result of one friend's game library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendResult {
    /// Appids the friend owns.
    Owned(Vec<u32>),
    /// The friend's game details are not public.
    Private,
    /// The fetch failed; the message has the key removed.
    Failed(String),
}

/// Events the worker reports to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Progress {
        done: usize,
        total: usize,
    },
    /// On receiving it the UI rebuilds that row from the cache.
    AppUpdated(u32),
    /// The number of players now of these games was asked for: it is in the cache, or it failed.
    /// They come some at a time, so a table sorted by it does not move with every single one.
    Players(Vec<u32>),
    /// How many players have each achievement of a game was fetched and is in the cache.
    AchievementRates(u32),
    /// The news of these games was asked for: it is in the cache, or it failed. As Players, some at a time.
    News(Vec<u32>),
    /// Which DLC this game has, or the names of some of them, were asked for: they are in the cache,
    /// or it failed.
    Dlc(u32),
    ThumbReady(u32, PathBuf),
    /// There is no thumbnail for now: a download failed (not retried within 1 day, recorded in the cache), a write failed (not
    /// retried in this run), or the server had an error again (nothing is recorded, and ThumbReady can still follow).
    ThumbFailed(u32),
    /// The Err string has the key removed.
    Owned {
        /// Which account this result was fetched for; the UI uses it to drop old results from before an account switch.
        steamid64: u64,
        /// The one of the request; the UI uses it to drop results for a key that was replaced or deleted since.
        key_version: u64,
        result: Result<Vec<OwnedGame>, String>,
    },
    /// One friend's game library.
    FriendGames {
        accountid: u32,
        /// As in Owned.
        key_version: u64,
        result: FriendResult,
    },
    /// The friends of an account; no error names one of them.
    FriendList {
        accountid: u32,
        /// As in Owned.
        key_version: u64,
        result: Result<Vec<Friend>, ListError>,
    },
    /// The wishlist. Ok(None) means empty or not public (they cannot be told apart); Err is the reason for the failure (when there is no old data to keep).
    Wishlist {
        steamid64: u64,
        result: Result<Option<Vec<WishlistItem>>, ListError>,
    },
    /// Achievement progress found through the API; done is None for a game without achievements.
    Achievements {
        accountid: u32,
        appid: u32,
        done: Option<Progress>,
    },
    /// Tag name lists, one for each language at hand: (tag ID, name).
    TagNames(Vec<(Lang, Vec<(u32, String)>)>),
    Error(String),
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Number of times the key was replaced or deleted, shared by the interface and the worker: only so can a queued job know the key it carries is outdated.
pub type KeyVersion = Arc<AtomicU64>;

/// Called when there are new events, telling the interface to collect them; called on the background thread.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Starts the background worker, connected to the same cache location the UI has opened.
/// When that cannot be opened, it reports an error and fetches nothing: a separate cache the UI cannot read would show nothing of what is fetched.
pub fn spawn(
    cache: CacheLocation,
    thumbs_dir: PathBuf,
    steam_root: Option<PathBuf>,
    notify: Notify,
    key_version: KeyVersion,
) -> (Sender<Job>, Receiver<Event>) {
    let (job_tx, job_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let fail_tx = ev_tx.clone();
    let fail_notify = notify.clone();
    let spawned = std::thread::Builder::new()
        .name("fetch-worker".into())
        .spawn(move || {
            let send = |ev| {
                let _ = ev_tx.send(ev);
                notify();
            };
            let http = match Http::new() {
                Ok(h) => h,
                Err(e) => {
                    // Only the one-off event is worded; the offline transport keeps the plain
                    // cause, so later errors are worded in the language current when shown.
                    send(Event::Error(t!("fetch.no_http", error = e)));
                    let cause = match e {
                        FetchError::Network(cause) => cause,
                        other => other.to_string(),
                    };
                    Http::offline(&cause)
                }
            };
            let cache = match open_worker_cache(&cache) {
                Ok(c) => c,
                Err(ev) => {
                    send(ev);
                    return;
                }
            };
            Worker::new(
                http,
                cache,
                thumbs_dir,
                steam_root,
                notify.clone(),
                ev_tx.clone(),
                key_version,
            )
            .run(&job_rx);
        });
    if let Err(e) = spawned {
        // The thread was not created: job_rx was dropped with the closure, and the UI learns that background fetching has stopped when it next sends a Job.
        let _ = fail_tx.send(spawn_failed_event(&e));
        fail_notify();
    }
    (job_tx, ev_rx)
}

/// Opens the cache on the worker side; when it cannot, the error event for the UI (nothing is fetched this time).
fn open_worker_cache(location: &CacheLocation) -> Result<Cache, Event> {
    location
        .open()
        .map_err(|e| Event::Error(t!("fetch.no_cache", error = e)))
}

/// Error event for the UI when the background thread cannot be created.
fn spawn_failed_event(e: &std::io::Error) -> Event {
    Event::Error(t!("fetch.no_thread", error = e))
}

struct Worker {
    http: Http,
    cache: Cache,
    thumbs_dir: PathBuf,
    /// None when Steam is not found.
    steam_root: Option<PathBuf>,
    notify: Notify,
    tx: Sender<Event>,
    queue: JobQueue,
    /// The language of the queue and of tag_names_wanted, from the latest job that has one.
    lang: Lang,
    /// Job::TagNames came and is not answered yet.
    tag_names_wanted: bool,
    /// The answer lacks a list because of a network error, a server error or a rate limit: when to ask for it again,
    /// by the clock of http. A time of its own and not down_hosts and the probe: while only the tag
    /// list fails, the rest of its host's work goes on.
    tag_names_retry: Option<Instant>,
    /// Thumbnails known to have failed in this run (the UI has been told); not retried and not looked up in the cache again.
    /// Download failures are also recorded in the cache, and not retried within 1 day across runs.
    thumb_failed: HashSet<u32>,
    /// Thumbnails without a result yet after a forced update: downloaded again even when its own folder has an old file, and overwritten only on success.
    thumb_forced: HashSet<u32>,
    /// Appids that hit a network error, or a server error of GetItems or of a source with an outage (or were skipped because of one), and the unreachable hosts; nothing is written to the cache, and they are tried again once one of these hosts recovers
    /// (the next successful request), on the regular probe while idle, or on a new Refresh or ForceOne.
    net_failed: HashMap<u32, Vec<String>>,
    /// Hosts unreachable now; no requests are sent there for each game before an answer, a probe, Refresh or ForceOne.
    /// Also holds the name of a single source with an outage: "GetItems" after a server error there, others after several in a row (see batch.rs and achievements.rs);
    /// and the name of a single cover that got a server error (see thumbs.rs).
    down_hosts: HashSet<String>,
    /// The games in a row that had a server error from each source that is asked for one game at a time (see batch.rs).
    server_errors: HashMap<&'static str, ServerErrors>,
    /// The image server gave an answer about a cover in this run, so a server error may be about one cover (see thumbs.rs).
    covers_answered: bool,
    /// Appid of the last idle probe; the next pick goes on after it, so the same game is not tried over and over.
    last_probe: u32,
    /// Time of the last probe or network error; the next probe waits NET_RETRY.
    net_tried: Instant,
    /// When each kind of error was last reported.
    last_error: HashMap<ErrorKind, Instant>,
    /// Which hosts the deferred appids are stuck on (paused ones, plus unreachable thumbnail hosts);
    /// while none of these hosts can be used yet, they are skipped without reading the cache.
    blocked: HashMap<u32, Vec<String>>,
    /// Friend accountids waiting for their game library to be fetched (missing from the cache or expired).
    friends: VecDeque<u32>,
    /// Key for fetching friend game libraries (from the latest FriendGames, cleared by ForgetKey); in memory only.
    friend_key: String,
    /// The version of that key.
    friend_key_version: u64,
    /// The friends in a row that had a server error, of those in the latest FriendGames.
    friend_errors: ServerErrors,
    /// Appids to fetch prices for (the latest Job::Prices); other appids send no price requests.
    price_ids: HashSet<u32>,
    /// The store region of the last Job::Prices: prices, and the store data of games that Taiwan's
    /// store does not have, are asked for, and stored, in it.
    region: Region,
    achievements: AchievementQueue,
    /// The game shown in the details panel, for each source still to be asked for it (see panel.rs).
    panel: HashMap<Source, u32>,
    /// The DLC of that game whose names are still to be asked for (see dlc.rs).
    dlc_names: Option<DlcNames>,
    /// Other work had its turn since the last batch of them.
    dlc_turn: bool,
    /// The games that LISTS are still to be asked for (see players.rs).
    lists: [GameList; LISTS.len()],
    /// The list whose turn it is.
    list_turn: usize,
    /// Such a source is asked after all other work until then: the asker's last request got no answer (see keyless.rs).
    keyless_later: HashMap<(Asker, Source), Instant>,
    /// The kind of failure last reported since a reply of the source could be kept (see keyless.rs).
    keyless_reported: HashMap<Source, ErrorKind>,
    key_version: KeyVersion,
}

impl Worker {
    fn new(
        http: Http,
        cache: Cache,
        thumbs_dir: PathBuf,
        steam_root: Option<PathBuf>,
        notify: Notify,
        tx: Sender<Event>,
        key_version: KeyVersion,
    ) -> Self {
        Self {
            http,
            cache,
            thumbs_dir,
            steam_root,
            notify,
            tx,
            queue: JobQueue::default(),
            lang: Lang::En,
            tag_names_wanted: false,
            tag_names_retry: None,
            thumb_failed: HashSet::new(),
            thumb_forced: HashSet::new(),
            net_failed: HashMap::new(),
            down_hosts: HashSet::new(),
            server_errors: HashMap::new(),
            covers_answered: false,
            last_probe: 0,
            net_tried: Instant::now(),
            last_error: HashMap::new(),
            blocked: HashMap::new(),
            friends: VecDeque::new(),
            friend_key: String::new(),
            friend_key_version: 0,
            friend_errors: ServerErrors::default(),
            price_ids: HashSet::new(),
            region: Region::Tw,
            achievements: AchievementQueue::default(),
            panel: HashMap::new(),
            dlc_names: None,
            dlc_turn: true,
            lists: Default::default(),
            list_turn: 0,
            keyless_later: HashMap::new(),
            keyless_reported: HashMap::new(),
            key_version,
        }
    }

    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        (self.notify)();
    }

    /// Collects all new Jobs before processing each appid; ends when the UI closes (all Senders dropped).
    fn run(mut self, rx: &Receiver<Job>) {
        // Time the deferred games were last given another round.
        let mut retried = Instant::now();
        loop {
            loop {
                match rx.try_recv() {
                    Ok(job) => self.handle(job),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if std::mem::take(&mut self.tag_names_wanted) || self.tag_names_due() {
                self.send_tag_names();
                continue;
            }
            // One request each that the user waits for in the details panel.
            if let Some(src) = self.panel_ready_first() {
                self.next_panel(src);
                continue;
            }
            if self.dlc_names_ready_first() {
                self.next_dlc_names();
                continue;
            }
            self.dlc_turn = true;
            // Friend game libraries first (usually only a few friends); while the API host is paused, other work comes first.
            if !self.friends.is_empty() && !self.friend_host_paused() {
                self.next_friend();
                continue;
            }
            if self.queue.all_deferred() && retried.elapsed() >= IDLE_WAIT {
                self.queue.reset_stall();
                retried = Instant::now();
            }
            if !self.queue.all_deferred()
                && let Some(appid) = self.queue.pop()
            {
                match self.process(appid) {
                    Outcome::Finished => {
                        let (done, total) = self.queue.finish();
                        self.send(Event::Progress { done, total });
                    }
                    Outcome::Deferred { progressed } => self.queue.defer(appid, progressed),
                }
                continue;
            }
            // The queue is empty, or the rest wait on paused hosts: work for other hosts goes on.
            // Achievements are asked one game at a time and may take long: probe without waiting for them to finish.
            if self.needs_probe() && self.net_tried.elapsed() >= NET_RETRY {
                self.probe_network();
                continue;
            }
            if self.achievements_ready() {
                self.next_achievement();
                continue;
            }
            if let Some(list) = self.list_ready_first() {
                self.next_in_list(list);
                continue;
            }
            // Lately without an answer: the others had their turn since the host came back.
            if let Some(src) = self.panel_ready() {
                self.next_panel(src);
                continue;
            }
            if self.dlc_names_ready() {
                self.next_dlc_names();
                continue;
            }
            if let Some(list) = self.list_ready() {
                self.next_in_list(list);
                continue;
            }
            // Wait for a host pause to end, for the next probe, or for nothing; new Jobs are still received meanwhile.
            let wait = if self.queue.all_deferred()
                || self.tag_names_retry.is_some()
                || !self.friends.is_empty()
                || self.achievements_waiting()
                || self.panel_waiting()
                || self.dlc_names_waiting()
                || self.lists_waiting()
            {
                Some(IDLE_WAIT)
            } else if self.needs_probe() {
                Some(NET_RETRY.saturating_sub(self.net_tried.elapsed()))
            } else {
                None
            };
            let job = match wait {
                Some(t) => rx.recv_timeout(t),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match job {
                Ok(job) => self.handle(job),
                Err(RecvTimeoutError::Timeout) => {
                    #[cfg(test)]
                    self.http.waited(wait.unwrap_or_default());
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Drops what is queued in another language: it is no longer shown, and what is shown comes
    /// again in a job of the new language. So the new one does not wait for the old one.
    fn use_lang(&mut self, lang: Lang) {
        if self.lang == lang {
            return;
        }
        self.lang = lang;
        self.net_failed.clear();
        self.server_errors.clear();
        self.blocked.clear();
        self.dlc_names = None;
        // Told again, from the cache: the covers of the new language are others.
        self.thumb_failed.clear();
        let dropped = std::mem::take(&mut self.queue);
        if !dropped.is_empty() {
            self.send(Event::Progress { done: 0, total: 0 });
        }
    }

    fn handle(&mut self, job: Job) {
        // The job may put other work first: the replies there are do not wait for it.
        self.tell_lists();
        match job {
            Job::Refresh(lang, ids) => {
                self.use_lang(lang);
                self.net_failed.clear();
                self.server_errors.clear();
                self.down_hosts.clear();
                self.retry_lists();
                self.queue.merge(&ids);
                self.send_progress();
            }
            Job::ForceOne(lang, appid) => {
                self.use_lang(lang);
                let panel = self.panel_to_update(appid);
                if let Err(e) = self.cache.expire_app(appid) {
                    self.send(Event::Error(t!("cache.not_expired", error = e)));
                }
                self.thumb_failed.remove(&appid);
                self.thumb_forced.insert(appid);
                self.down_hosts.clear();
                self.panel.extend(panel.into_iter().map(|src| (src, appid)));
                self.retry_lists();
                // The user waits for this one: its count is told as soon as it is there.
                for list in &mut self.lists {
                    list.told = None;
                }
                self.blocked.remove(&appid);
                self.queue.force_front(appid);
                self.send_progress();
            }
            Job::ForgetKey => {
                // The App deleted them too; a list fetched meanwhile is gone only now.
                if let Err(e) = self.cache.remove_key_lists() {
                    self.report_cache_write(&e);
                }
                self.friends.clear();
                self.friend_key.clear();
                self.achievements = AchievementQueue::default();
            }
            // Answered once all waiting jobs are in: only the last language is asked for.
            Job::TagNames(lang) => {
                self.use_lang(lang);
                self.tag_names_wanted = true;
            }
            Job::OwnedGames {
                key,
                steamid64,
                key_version,
            } => {
                if key_version != self.key_version.load(Ordering::Relaxed) {
                    return;
                }
                let result = self.fetch_owned(&key, steamid64);
                self.send(Event::Owned {
                    steamid64,
                    key_version,
                    result,
                });
            }
            Job::FriendList {
                key,
                key_version,
                accountid,
            } => {
                if let Some(result) = self.friend_list(&key, key_version, accountid) {
                    self.send(Event::FriendList {
                        accountid,
                        key_version,
                        result,
                    });
                }
            }
            Job::Wishlist { steamid64 } => {
                let result = self.fetch_wishlist(steamid64);
                self.send(Event::Wishlist { steamid64, result });
            }
            Job::Prices(lang, region, ids) => {
                self.use_lang(lang);
                if self.region != region {
                    self.region = region;
                    // Its store may name other covers; those that failed before are told again, from the cache.
                    self.thumb_failed.clear();
                }
                self.price_ids = ids.iter().copied().collect();
                // A Refresh of the same batch does not queue duplicates; fresh prices are skipped in process.
                self.queue.merge(&ids);
                self.send_progress();
            }
            Job::Players(ids) => self.lists[0].appids = ids.into(),
            Job::NewsOf(ids) => self.lists[1].appids = ids.into(),
            Job::AchievementRates(appid) => {
                self.panel.insert(Source::AchievementRates, appid);
            }
            Job::News(appid) => {
                self.panel.insert(Source::News, appid);
            }
            Job::Dlc(appid) => {
                self.panel.insert(Source::Dlc, appid);
            }
            Job::DlcNames { lang, game, ids } => {
                self.use_lang(lang);
                self.dlc_names = (!ids.is_empty()).then_some(DlcNames { game, ids });
            }
            Job::Achievements {
                key,
                accountid,
                lang,
                appids,
                retry,
            } => self.queue_achievements(key, accountid, lang, appids, retry),
            Job::FriendGames {
                key,
                key_version,
                mut accountids,
            } => {
                if key_version != self.key_version.load(Ordering::Relaxed) {
                    return;
                }
                self.friend_key = key;
                self.friend_key_version = key_version;
                self.friend_errors = ServerErrors::default();
                accountids.sort_unstable();
                accountids.dedup();
                for accountid in accountids {
                    if self.friends.contains(&accountid) {
                        continue;
                    }
                    match self.cached_friend(accountid) {
                        Some(result) => self.send_friend(accountid, result),
                        None => self.friends.push_back(accountid),
                    }
                }
            }
        }
    }

    /// Reports progress as soon as work is queued, without waiting for the first game to finish.
    fn send_progress(&self) {
        let (done, total) = self.queue.progress();
        if done < total {
            self.send(Event::Progress { done, total });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_rig::{FRIEND, IMAGE, ME, Rig, TempDir, drain_queue, fx, put};
    use super::*;
    use crate::cache::Cached;
    use crate::fetch::FetchError;
    use crate::fetch::http;
    use crate::fetch::http::testing::{FakeClock, FakeTransport, Reply};
    use crate::i18n::with_lang;

    #[test]
    fn spawn_failure_becomes_error_event() {
        with_lang(Lang::ZhTw, || {
            let e = std::io::Error::other("out of resources");
            match spawn_failed_event(&e) {
                Event::Error(m) => {
                    assert!(m.contains("背景抓取") && m.contains("out of resources")) // cjk-ok: zh-TW wording
                }
                other => panic!("expected an error event, got {other:?}"),
            }
        });
        let e = std::io::Error::other("x");
        assert_eq!(
            spawn_failed_event(&e),
            Event::Error(
                "Fetching in the background could not be started, so no online data is fetched \
                 this time: x"
                    .into()
            )
        );
    }

    #[test]
    fn worker_cache_shares_ui_temp_cache() {
        // When the file cannot be opened, the UI hands its temporary cache location to the worker, and the UI can read what the worker writes.
        let location = CacheLocation::new_shared_memory();
        let ui = location.open().unwrap();
        let worker = open_worker_cache(&location).unwrap();
        worker
            .put_ok(10, Source::StoreItems(Lang::ZhTw), "{}", 1)
            .unwrap();
        assert_eq!(
            ui.get(10, Source::StoreItems(Lang::ZhTw), 1).unwrap(),
            Cached::Fresh("{}".into())
        );
    }

    #[test]
    fn worker_cache_open_failure_stops_fetching() {
        with_lang(Lang::ZhTw, || {
            let dir =
                std::env::temp_dir().join(format!("scs-worker-blocker-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let _guard = TempDir(dir.clone());
            // A plain file takes the parent folder's place, so creating the folder always fails.
            let blocker = dir.join("blocker");
            std::fs::write(&blocker, b"x").unwrap();
            let location = CacheLocation::File(blocker.join("sub").join("cache.sqlite"));
            match open_worker_cache(&location) {
                Err(Event::Error(m)) => assert!(m.contains("不抓取"), "message: {m}"), // cjk-ok: zh-TW wording
                Err(other) => panic!("expected an error event, got {other:?}"),
                Ok(_) => panic!("expected the open to fail"),
            }
            let english = with_lang(Lang::En, || open_worker_cache(&location));
            assert!(matches!(english, Err(Event::Error(m)) if m.starts_with(
                "The cache could not be opened for fetching, so no online data is fetched this time: \
                 Could not create the cache folder "
            )));
        });
    }

    /// A clock that moves only when the worker waits, so what is asked in which order does not depend on how busy the computer is.
    /// Sleeping takes a hundredth of the time, as probes go by real time; a wait of the main loop counts 100 times: it waits 1 second,
    /// and a 60-second rate limit pause is over.
    struct WaitClock(FakeClock);
    impl http::Clock for WaitClock {
        fn now(&self) -> Instant {
            self.0.now()
        }
        fn sleep(&self, d: Duration) {
            std::thread::sleep(d / 100);
            self.0.sleep(d);
        }
        fn waited(&self, d: Duration) {
            self.0.advance(d * 100);
        }
    }

    fn wait_clock() -> Box<WaitClock> {
        Box::new(WaitClock(FakeClock::new()))
    }

    /// The first request goes to first, all later ones to rest.
    struct FirstThen {
        first: FakeTransport,
        rest: FakeTransport,
    }
    impl http::Transport for FirstThen {
        fn get(&mut self, url: &str) -> Result<http::RawResponse, FetchError> {
            let first = self.first.calls.borrow().is_empty();
            let t = if first {
                &mut self.first
            } else {
                &mut self.rest
            };
            t.get(url)
        }
    }

    /// Runs the main loop on the current thread until an event matching done arrives (at most a minute, for a busy computer); returns the events received.
    fn run_until(
        w: Worker,
        events: Receiver<Event>,
        job: Job,
        mut done: impl FnMut(&Event) -> bool + Send + 'static,
    ) -> Vec<Event> {
        let (tx, rx) = mpsc::channel();
        tx.send(job).unwrap();
        let watcher = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut seen = Vec::new();
            while let Ok(ev) =
                events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                seen.push(ev);
                if seen.last().is_some_and(&mut done) {
                    break;
                }
            }
            drop(tx); // The main loop ends with it.
            seen
        });
        w.run(&rx);
        watcher.join().unwrap()
    }

    /// Switches to a network where the first request returns reply and later ones answer as r.net does; returns the transport that got the first request.
    fn first_reply(r: &mut Rig, reply: Reply) -> FakeTransport {
        let first = FakeTransport::default();
        first.route("https://", reply);
        r.w.http = Http::with_transport(
            Box::new(FirstThen {
                first: first.clone(),
                rest: r.net.clone(),
            }),
            wait_clock(),
        );
        first
    }

    const ONE_DONE: &str = r#"{"playerstats":{"success":true,"achievements":[{"achieved":1}]}}"#;

    fn ask_achievements(appids: &[u32]) -> Job {
        Job::Achievements {
            key: "SECRETKEY".into(),
            accountid: 1,
            lang: Lang::ZhTw,
            appids: appids.to_vec(),
            retry: false,
        }
    }

    /// Store data is processed before achievements are asked, even when the achievement job arrives first; while the API host is unreachable, wait for it to recover.
    #[test]
    fn run_fetches_achievements_after_store_data() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        let first = first_reply(&mut r, Reply::Network);
        let net = r.net.clone();
        r.w.handle(ask_achievements(&[620]));
        run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
            matches!(e, Event::Achievements { appid: 620, .. })
        });
        assert!(
            first.calls.borrow()[0].contains("GetItems"),
            "store data first"
        );
        assert_eq!(net.calls_to("GetPlayerAchievements"), 1);
    }

    const SEVEN_PLAY: &str = r#"{"response":{"player_count":7,"result":1}}"#;

    /// The number of players comes last, even when its job arrives first.
    #[test]
    fn run_asks_for_players_after_store_data_and_achievements() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        r.net
            .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
        r.w.http = Http::with_transport(Box::new(r.net.clone()), wait_clock());
        let net = r.net.clone();
        r.w.handle(Job::Players(vec![620]));
        r.w.handle(ask_achievements(&[620, 621]));
        run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
            *e == Event::Players(vec![620])
        });
        let calls = net.calls.borrow();
        let last = |part: &str| calls.iter().rposition(|u| u.contains(part)).unwrap();
        let players = last("GetNumberOfCurrentPlayers");
        assert!(last("GetItems") < players, "{calls:?}");
        assert!(last("GetPlayerAchievements") < players, "{calls:?}");
    }

    fn dlc_named(ids: std::ops::RangeInclusive<u32>) -> Reply {
        let items: Vec<String> = ids
            .map(|id| format!(r#"{{"id":{id},"success":1,"name":"N"}}"#))
            .collect();
        let items = items.join(",");
        Reply::ok(&format!(r#"{{"response":{{"store_items":[{items}]}}}}"#))
    }

    /// The names of the DLC of the opened game do not wait for the library, and hundreds of them do
    /// not hold it up: a batch, then one step of the rest.
    #[test]
    fn run_takes_turns_between_dlc_names_and_the_rest() {
        let mut r = Rig::new();
        r.net.route("GetItems", dlc_named(1..=170));
        r.net
            .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
        r.w.http = Http::with_transport(Box::new(r.net.clone()), wait_clock());
        let net = r.net.clone();
        r.w.handle(Job::Players(vec![1, 2, 3, 4, 5]));
        let names = Job::DlcNames {
            lang: Lang::ZhTw,
            game: 10,
            ids: (1..=170).collect(),
        };
        let mut told = 0;
        run_until(r.w, r.rx, names, move |e| {
            told += usize::from(*e == Event::Dlc(10));
            told == 4
        });
        let calls = net.calls.borrow();
        let order: Vec<bool> = calls.iter().map(|u| u.contains("GetItems")).collect();
        assert_eq!(
            order[..7],
            [true, false, true, false, true, false, true],
            "{calls:?}"
        );
    }

    /// With nothing else to do, the main loop goes on by itself once a pause ends or the network is back.
    #[test]
    fn run_resumes_dlc_names_after_rate_limit_or_network_error() {
        for reply in [Reply::status(429), Reply::Network] {
            let mut r = Rig::new();
            r.net.route("GetItems", dlc_named(1..=170));
            first_reply(&mut r, reply);
            let names = Job::DlcNames {
                lang: Lang::ZhTw,
                game: 10,
                ids: vec![1],
            };
            let evs = run_until(r.w, r.rx, names, |e| *e == Event::Dlc(10));
            assert_eq!(evs.last(), Some(&Event::Dlc(10)), "{evs:?}");
        }
    }

    /// The tag names that the first request did not get are asked for again without the user.
    #[test]
    fn run_asks_for_tag_names_again_after_rate_limit_or_network_error() {
        for reply in [Reply::status(429), Reply::Network] {
            let mut r = Rig::new();
            let tags = r#"{"response":{"tags":[{"tagid":19,"name":"Action"}]}}"#;
            r.net.route("GetTagList", Reply::ok(tags));
            first_reply(&mut r, reply);
            let named = |lang| (lang, vec![(19, "Action".to_owned())]);
            let want = Event::TagNames(vec![named(Lang::ZhTw), named(Lang::En)]);
            let done = want.clone();
            let evs = run_until(r.w, r.rx, Job::TagNames(Lang::ZhTw), move |e| *e == done);
            assert_eq!(evs.last(), Some(&want), "{evs:?}");
        }
    }

    const NO_RATES: &str = r#"{"achievementpercentages":{"achievements":[]}}"#;

    /// The user looks at the achievement list: its rates do not wait for the library's store data.
    #[test]
    fn run_asks_for_achievement_rates_first() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net
            .route("GetGlobalAchievementPercentages", Reply::ok(NO_RATES));
        let net = r.net.clone();
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![620]));
        run_until(r.w, r.rx, Job::AchievementRates(10), |e| {
            *e == Event::AppUpdated(620)
        });
        let calls = net.calls.borrow();
        assert_eq!(calls[0], http::achievement_rates_url(10), "{calls:?}");
        assert!(calls.len() > 1);
    }

    /// When only the rates keep failing, the rest of the host's work still gets its turn: the
    /// retry comes after it, also for a game opened while the host is paused or unreachable.
    #[test]
    fn run_does_not_let_failing_rates_hold_up_the_rest() {
        for reply in [Reply::status(429), Reply::Network] {
            for opened_meanwhile in [None, Some(10), Some(11)] {
                let mut r = Rig::new();
                r.serve_all_ok();
                r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
                r.net
                    .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
                r.net
                    .route("GetGlobalAchievementPercentages", reply.clone());
                let net = r.net.clone();
                r.w.handle(Job::AchievementRates(10));
                r.w.next_panel(Source::AchievementRates);
                if let Some(appid) = opened_meanwhile {
                    r.w.handle(Job::AchievementRates(appid));
                }
                r.w.handle(ask_achievements(&[620]));
                r.w.handle(Job::Players(vec![620]));
                // The pause ends; the probe comes from the main loop.
                r.clock.advance(Duration::from_secs(60));
                // Not Job::Refresh: it would take the host as reachable again.
                let prices = Job::Prices(Lang::ZhTw, Region::Tw, vec![620]);
                let evs = run_until(r.w, r.rx, prices, |e| *e == Event::Players(vec![620]));
                assert_eq!(evs.last(), Some(&Event::Players(vec![620])), "{evs:?}");
                let calls = net.calls.borrow();
                let rates = "GetGlobalAchievementPercentages";
                let again = calls.iter().skip(1).position(|u| u.contains(rates));
                let before = &calls[1..again.map_or(calls.len(), |i| i + 1)];
                for part in [
                    "GetItems",
                    "GetPlayerAchievements",
                    "GetNumberOfCurrentPlayers",
                ] {
                    assert!(before.iter().any(|u| u.contains(part)), "{part}: {calls:?}");
                }
            }
        }
    }

    /// After a failure the rates do not wait for the end of a long list of other requests: they go
    /// first again after RETRY, also when the same or another game is opened meanwhile.
    #[test]
    fn run_asks_for_rates_again_during_long_work() {
        for reply in [Reply::status(429), Reply::Network] {
            for shown in [10, 11] {
                let mut r = Rig::new();
                let rates = "GetGlobalAchievementPercentages";
                r.net
                    .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
                r.net.route(rates, reply.clone());
                r.w.handle(Job::AchievementRates(10));
                r.w.next_panel(Source::AchievementRates);
                r.net.route(rates, Reply::ok(NO_RATES));
                r.w.handle(Job::AchievementRates(shown));
                // The host is back.
                r.clock.advance(Duration::from_secs(60));
                r.w.probe_network();
                let net = r.net.clone();
                let told = Event::AchievementRates(shown);
                let players = Job::Players((1..=1_000).collect());
                run_until(r.w, r.rx, players, move |e| *e == told);
                let calls = net.calls.borrow();
                let again = calls.iter().rposition(|u| u.contains(rates)).unwrap();
                assert_eq!(calls[again], http::achievement_rates_url(shown));
                // One request a second for the 4 minutes left.
                assert!((230..=250).contains(&again), "after {again} requests");
            }
        }
    }

    /// With nothing else to do, the main loop goes on by itself once a pause ends or the network is back.
    #[test]
    fn run_resumes_achievement_rates_after_rate_limit_or_network_error() {
        for reply in [Reply::status(429), Reply::Network] {
            let mut r = Rig::new();
            r.net
                .route("GetGlobalAchievementPercentages", Reply::ok(NO_RATES));
            first_reply(&mut r, reply);
            let told = Event::AchievementRates(1);
            let evs = run_until(r.w, r.rx, Job::AchievementRates(1), move |e| *e == told);
            assert_eq!(evs.last(), Some(&Event::AchievementRates(1)), "{evs:?}");
        }
    }

    /// With nothing else to do, the main loop goes on by itself once a pause ends or the network is back.
    #[test]
    fn run_resumes_players_after_rate_limit_or_network_error() {
        for reply in [Reply::status(429), Reply::Network] {
            let mut r = Rig::new();
            r.net
                .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
            first_reply(&mut r, reply);
            let evs = run_until(r.w, r.rx, Job::Players(vec![1]), |e| {
                *e == Event::Players(vec![1])
            });
            assert_eq!(evs.last(), Some(&Event::Players(vec![1])), "{evs:?}");
        }
    }

    /// While one list gets no answer (rate limit, network error) the other is asked to its end,
    /// although each such request keeps the host they share from being asked for a while.
    #[test]
    fn run_does_not_let_a_failing_list_hold_up_the_other() {
        const PLAYERS: &str = "GetNumberOfCurrentPlayers";
        const NEWS: &str = "GetNewsForApp";
        let ids: Vec<u32> = (1..=100).collect();
        for bad in [PLAYERS, NEWS] {
            for reply in [Reply::status(429), Reply::Network] {
                let mut r = Rig::new();
                r.net.route(PLAYERS, Reply::ok(SEVEN_PLAY));
                r.net
                    .route(NEWS, Reply::ok(r#"{"appnews":{"newsitems":[]}}"#));
                r.net.route(bad, reply.clone());
                r.w.http = Http::with_transport(Box::new(r.net.clone()), wait_clock());
                let net = r.net.clone();
                r.w.handle(Job::Players(ids.clone()));
                let mut told = 0;
                run_until(r.w, r.rx, Job::NewsOf(ids.clone()), move |e| {
                    if let Event::Players(ids) | Event::News(ids) = e {
                        told += ids.len();
                    }
                    told == 100
                });
                let good = if bad == NEWS { PLAYERS } else { NEWS };
                assert_eq!(net.calls_to(good), 100, "{bad}");
                // Once the other is done, it may be asked again before the main loop ends.
                let calls = net.calls.borrow();
                let last = calls.iter().rposition(|u| u.contains(good)).unwrap();
                let early = calls[..last].iter().filter(|u| u.contains(bad)).count();
                assert_eq!(early, 1, "{bad}: {calls:?}");
            }
        }
    }

    /// Replies that fail in a row stop it, and the probe goes on with the rest by itself.
    #[test]
    fn run_resumes_players_after_failures_in_a_row() {
        let mut r = Rig::new();
        r.net
            .route("GetNumberOfCurrentPlayers", Reply::ok(SEVEN_PLAY));
        first_reply(&mut r, Reply::status(503));
        r.w.lists[0].failed = 2;
        let evs = run_until(
            r.w,
            r.rx,
            Job::Players(vec![1, 2, 3]),
            |e| matches!(e, Event::Players(ids) if ids.contains(&3)),
        );
        let told: Vec<u32> = (evs.iter())
            .filter_map(|e| match e {
                Event::Players(ids) => Some(ids.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(told, [1, 2, 3], "{evs:?}");
    }

    /// When the image host is unreachable once, thumbnails need not wait for all achievements to be asked.
    #[test]
    fn run_retries_thumbs_while_achievements_remain() {
        let mut r = Rig::new();
        let body = r#"{"id":620,"success":1,"name":"N","type":0}"#;
        put(
            &r.w.cache,
            620,
            Source::StoreItems(Lang::ZhTw),
            body,
            now_secs(),
        );
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        let first = first_reply(&mut r, Reply::Network);
        let ids: Vec<u32> = (1..=200).collect();
        r.w.handle(ask_achievements(&ids));
        let evs = run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
            matches!(e, Event::ThumbReady(620, _))
        });
        assert_eq!(first.calls_to("steamstatic"), 1);
        assert!(matches!(evs.last(), Some(Event::ThumbReady(620, _))));
        let found = evs
            .iter()
            .filter(|e| matches!(e, Event::Achievements { .. }))
            .count();
        assert!(
            found < 100,
            "asked {found} games' achievements before filling in thumbnails"
        );
    }

    /// When everything left in the queue is held up by store rate limiting, other hosts are still probed and achievements still asked.
    #[test]
    fn blocked_store_does_not_stop_probes_and_achievements() {
        for store in [404, 403] {
            for achievements_down in [false, true] {
                let mut r = rig_with_store_items();
                r.serve_all_ok();
                r.net.route("api/appdetails", Reply::status(store));
                r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
                r.net
                    .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
                let first = first_reply(&mut r, Reply::Network);
                r.w.handle(Job::Refresh(Lang::ZhTw, vec![3, 2]));
                if achievements_down {
                    let host = http::host_of(&http::achievements_url("", 0, 0, Lang::ZhTw));
                    r.w.down_hosts.insert(host);
                }
                let (mut thumb, mut found) = (false, false);
                let evs = run_until(r.w, r.rx, ask_achievements(&[620]), move |e| {
                    thumb |= matches!(e, Event::ThumbReady(3, _));
                    found |= matches!(e, Event::Achievements { appid: 620, .. });
                    thumb && found
                });
                assert_eq!(first.calls_to("steamstatic"), 1);
                let count = |want: fn(&Event) -> bool| evs.iter().filter(|e| want(e)).count();
                let got = (
                    count(|e| matches!(e, Event::ThumbReady(3, _))),
                    count(|e| matches!(e, Event::Achievements { .. })),
                );
                assert_eq!(
                    got,
                    (1, 1),
                    "store answers {store}, API unreachable: {achievements_down}"
                );
            }
        }
    }

    /// Prices of 3 and 4 are rate limited by the API (api is its status code), and the thumbnails hit an unreachable image host; each is processed once.
    fn rig_with_deferred_prices(api: u16) -> Rig {
        let mut r = rig_with_store_items();
        r.net.route("GetItems", Reply::status(api));
        r.net.route("steamstatic", Reply::Network);
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![3, 4]));
        for _ in 0..2 {
            let id = r.w.queue.pop().unwrap();
            match r.w.process(id) {
                Outcome::Finished => {
                    r.w.queue.finish();
                }
                Outcome::Deferred { progressed } => r.w.queue.defer(id, progressed),
            }
        }
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        r
    }

    /// While the API stays rate limited, the image host is unreachable once, and after it recovers the thumbnails are still filled in.
    #[test]
    fn rate_limited_prices_do_not_stop_thumb_retries() {
        for api in [403, 429] {
            let r = rig_with_deferred_prices(api);
            // The Rig clock does not move, so the API stays paused.
            r.net
                .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
            let net = r.net.clone();
            let is_thumb = |e: &Event| matches!(e, Event::ThumbReady(..));
            let mut ready = 0;
            let evs = run_until(
                r.w,
                r.rx,
                Job::Prices(Lang::ZhTw, Region::Tw, vec![]),
                move |e| {
                    ready += usize::from(is_thumb(e));
                    ready == 2
                },
            );
            let ready = evs.iter().filter(|e| is_thumb(e)).count();
            assert_eq!(ready, 2, "API answers {api}");
            assert_eq!(
                net.calls_to("GetItems"),
                1,
                "API answers {api}: no extra asking"
            );
        }
    }

    /// A game waiting for a rate limit to end needs a probe only when it also waits for an unreachable host; no need to reread the cache before every probe.
    #[test]
    fn down_host_is_probed_only_when_something_waits_for_it() {
        let mut r = rig_with_deferred_prices(429);
        assert!(r.w.needs_probe());
        r.events();
        r.w.cache.fail_reads_for_test();
        assert_eq!(r.w.process(3), Outcome::Deferred { progressed: false });
        assert_eq!(r.events(), [], "still waiting, no cache read");

        // The rate limit is over, but the API is now unreachable too: it only waits for the probe now, and does not stay in the queue.
        let mut r = rig_with_deferred_prices(429);
        r.clock.advance(Duration::from_secs(61));
        r.w.down_hosts.insert("api.steampowered.com".into());
        assert_eq!(r.w.process(3), Outcome::Finished);
        assert!(r.w.net_failed.contains_key(&3));

        // Once the image host recovers and the thumbnails are filled in, only the price waits for the rate limit; another host being unreachable has nothing to do with it.
        let mut r = rig_with_deferred_prices(429);
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.probe_network();
        drain_queue(&mut r);
        r.w.down_hosts.insert("store.steampowered.com".into());
        assert_eq!(r.w.blocked.len(), 2);
        assert!(!r.w.needs_probe(), "{:?}", r.w.blocked);
    }

    /// When only achievements are waiting for a rate limit to end, the main loop wakes up by itself and finishes them, without waiting for new work.
    #[test]
    fn run_resumes_achievements_after_rate_limit() {
        let mut r = Rig::new();
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        first_reply(&mut r, Reply::status(429));
        let evs = run_until(r.w, r.rx, ask_achievements(&[1]), |e| {
            matches!(e, Event::Achievements { .. })
        });
        assert!(
            matches!(evs.last(), Some(Event::Achievements { appid: 1, .. })),
            "{evs:?}"
        );
    }

    /// While a host stays unreachable it is tried again and again, but at most once every NET_RETRY.
    #[test]
    fn down_host_is_probed_once_per_interval() {
        let mut r = rig_with_store_items();
        r.net.route("steamstatic", Reply::Network);
        // This clock throttles for only 10 milliseconds, which cannot stop probes that come too often.
        r.w.http = Http::with_transport(Box::new(r.net.clone()), wait_clock());
        let (tx, rx) = mpsc::channel();
        tx.send(Job::Refresh(Lang::ZhTw, vec![3])).unwrap();
        let start = Instant::now();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(NET_RETRY * 12);
            drop(tx);
        });
        r.w.run(&rx);
        let most = start.elapsed().div_duration_f32(NET_RETRY) as usize + 1;
        stopper.join().unwrap();
        let calls = r.net.calls_to("steamstatic");
        assert!((3..=most).contains(&calls), "{calls} times, at most {most}");
    }

    /// With no other work, the main loop probes by itself too, and finishes the remaining achievements after recovery.
    #[test]
    fn run_resumes_achievements_after_network_error() {
        let mut r = Rig::new();
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        first_reply(&mut r, Reply::Network);
        let net = r.net.clone();
        // The unreachable game is queued last, so game 1 finishes last.
        run_until(r.w, r.rx, ask_achievements(&[1, 2, 3]), |e| {
            matches!(e, Event::Achievements { appid: 1, .. })
        });
        assert_eq!(net.calls_to("GetPlayerAchievements"), 3);
    }

    /// A game whose first request was rate limited or could not connect is fetched again later by the main loop by itself, without waiting for new work.
    #[test]
    fn run_retries_app_after_rate_limit_or_network_error() {
        for (name, reply) in [
            ("rate limit", Reply::status(429)),
            ("network error", Reply::Network),
        ] {
            let mut r = Rig::new();
            r.serve_all_ok();
            let first = first_reply(&mut r, reply);
            let updated = Event::AppUpdated(620);
            let evs = run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
                *e == Event::AppUpdated(620)
            });
            assert!(evs.contains(&updated), "{name}: {evs:?}");
            assert_eq!(first.calls_to("GetItems"), 1, "{name}");
            assert_eq!(r.net.calls_to("GetItems"), 1, "{name}: retried only once");
        }
    }

    /// The main loop fetches friend game libraries; when rate limited, it waits for the pause to end and fetches then, even with no other work.
    #[test]
    fn run_fetches_friends_even_after_rate_limit() {
        let games = Reply::ok(r#"{"response":{"games":[{"appid":40}]}}"#);
        for (name, reply) in [
            ("normal", games.clone()),
            ("rate limit", Reply::status(429)),
        ] {
            let mut r = Rig::new();
            r.net.route("GetOwnedGames", games.clone());
            first_reply(&mut r, reply);
            let evs = run_until(r.w, r.rx, friend_job(), |e| {
                matches!(e, Event::FriendGames { .. })
            });
            let want = Event::FriendGames {
                key_version: 0,
                accountid: FRIEND,
                result: FriendResult::Owned(vec![40]),
            };
            assert_eq!(evs, [want], "{name}");
        }
    }

    /// When the key is deleted, a queued owned list is no longer sent with it; a key saved later works as usual.
    #[test]
    fn queued_owned_list_is_dropped_after_key_is_deleted() {
        let mut r = Rig::new();
        let version = r.w.key_version.clone();
        let mut ask = |key: &str, key_version| {
            r.w.handle(Job::OwnedGames {
                key: key.into(),
                steamid64: ME,
                key_version,
            });
            let answered: Vec<u64> = (r.events().iter())
                .filter_map(|e| match e {
                    Event::Owned { key_version, .. } => Some(*key_version),
                    _ => None,
                })
                .collect();
            (r.net.calls_to(key), answered)
        };
        assert_eq!(ask("FIRSTKEY", 0), (1, vec![0]));
        version.fetch_add(1, Ordering::Relaxed);
        assert_eq!(ask("OLDKEY", 0), (0, vec![]));
        assert_eq!(ask("NEWKEY", 1), (1, vec![1]));
    }

    /// The owned list is kept for readers that cannot fetch it, without the key; a fresh one in the
    /// cache does not stop the next fetch, and deleting the key deletes every account's list.
    #[test]
    fn owned_list_is_kept_without_the_key_and_forgotten_with_it() {
        let reply = fx!("owned_ok.json");
        let mut r = Rig::new();
        r.net.route("GetOwnedGames", Reply::ok(reply));
        let me = u32::try_from(ME & 0xFFFF_FFFF).unwrap();
        let ask = |r: &mut Rig| {
            r.w.handle(Job::OwnedGames {
                key: "SECRETKEY".into(),
                steamid64: ME,
                key_version: 0,
            });
        };
        ask(&mut r);
        let stored = r.w.cache.body(0, Source::Owned(me)).unwrap().unwrap();
        assert_eq!(stored, reply);
        assert!(!stored.contains("SECRETKEY"));
        ask(&mut r);
        assert_eq!(
            r.net.calls_to("GetOwnedGames"),
            2,
            "fetched again while fresh"
        );
        put(&r.w.cache, 0, Source::Owned(7), reply, now_secs());
        put(&r.w.cache, 7, Source::Wishlist, "{}", now_secs());
        r.w.handle(Job::ForgetKey);
        for account in [me, 7] {
            assert_eq!(r.w.cache.body(0, Source::Owned(account)).unwrap(), None);
        }
        assert!(r.w.cache.body(7, Source::Wishlist).unwrap().is_some());
    }

    /// A list that cannot be kept, or forgotten, is still answered, and the error list says so.
    #[test]
    fn owned_list_cache_failures_are_reported() {
        let mut r = Rig::new();
        r.net
            .route("GetOwnedGames", Reply::ok(fx!("owned_ok.json")));
        r.w.cache.fail_writes_for_test();
        r.w.handle(Job::OwnedGames {
            key: "KEY".into(),
            steamid64: ME,
            key_version: 0,
        });
        let evs = r.events();
        assert!(
            matches!(&evs[..], [Event::Error(e), Event::Owned { result: Ok(_), .. }]
            if e.contains("write to the cache")),
            "{evs:?}"
        );
        let mut r = Rig::new();
        r.w.cache.fail_reads_for_test();
        r.w.handle(Job::ForgetKey);
        assert_eq!(Rig::errors_containing(&r.events(), "write to the cache"), 1);
    }

    /// A private profile replaces the last kept list, as the app no longer has one either; a
    /// failed fetch leaves it as it is, as the app keeps its last list then too.
    #[test]
    fn owned_list_is_replaced_when_private_and_kept_when_failed() {
        let public = fx!("owned_ok.json");
        let private = fx!("owned_private.json");
        for (reply, kept) in [
            (Reply::ok(private), private),
            (Reply::status(500), public),
            (Reply::ok("not json"), public),
        ] {
            let mut r = Rig::new();
            let me = u32::try_from(ME & 0xFFFF_FFFF).unwrap();
            put(&r.w.cache, 0, Source::Owned(me), public, 1);
            r.net.route("GetOwnedGames", reply);
            r.w.handle(Job::OwnedGames {
                key: "KEY".into(),
                steamid64: ME,
                key_version: 0,
            });
            let evs = r.events();
            assert!(
                matches!(&evs[..], [Event::Owned { result: Err(_), .. }]),
                "{evs:?}"
            );
            assert_eq!(
                r.w.cache.body(0, Source::Owned(me)).unwrap().as_deref(),
                Some(kept)
            );
        }
    }

    /// The total is there once queued, and is updated again after each game.
    #[test]
    fn run_reports_progress_when_queued_and_when_done() {
        let r = Rig::new();
        r.serve_all_ok();
        let evs = run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
            matches!(e, Event::Progress { done: 1, .. })
        });
        let progress: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                Event::Progress { done, total } => Some((*done, *total)),
                _ => None,
            })
            .collect();
        assert_eq!(progress, [(0, 1), (1, 1)]);
    }

    /// Store data put in the cache: 2 is not found (the fallback is fetched), 3 and 4 lack only thumbnails; 1 has nothing.
    fn rig_with_store_items() -> Rig {
        let r = Rig::new();
        for (id, body) in [
            (2, r#"{"id":2,"success":0}"#),
            (3, r#"{"id":3,"success":1,"name":"Three","type":0}"#),
            (4, r#"{"id":4,"success":1,"name":"Four","type":0}"#),
        ] {
            put(
                &r.w.cache,
                id,
                Source::StoreItems(Lang::ZhTw),
                body,
                now_secs(),
            );
        }
        r
    }

    /// Processes one job and the games and friends it queues (deferred ones are not tried again).
    fn do_job(r: &mut Rig, job: Job) {
        r.w.handle(job);
        if std::mem::take(&mut r.w.tag_names_wanted) {
            r.w.send_tag_names();
        }
        if !r.w.friends.is_empty() {
            r.w.next_friend();
        }
        drain_queue(r);
    }

    fn friend_job() -> Job {
        Job::FriendGames {
            key_version: 0,
            key: "K".into(),
            accountids: vec![FRIEND],
        }
    }

    /// A network error is not recorded as a failure (a failure waits 1 day): when the user asks again it is sent again at once.
    #[test]
    fn network_errors_are_retried_on_next_request() {
        type MakeJob = fn() -> Job;
        let cases: [(&str, MakeJob); 6] = [
            ("GetItems", || Job::Refresh(Lang::ZhTw, vec![1])),
            ("api/appdetails", || Job::Refresh(Lang::ZhTw, vec![2])),
            ("steamstatic", || Job::Refresh(Lang::ZhTw, vec![3])),
            ("GetTagList", || Job::TagNames(Lang::ZhTw)),
            ("GetWishlist", || Job::Wishlist { steamid64: ME }),
            ("GetOwnedGames", friend_job),
        ];
        for (url, job) in cases {
            let mut r = rig_with_store_items();
            r.net.route(url, Reply::Network);
            do_job(&mut r, job());
            let first = r.net.calls_to(url);
            assert!(first > 0, "{url}");
            do_job(&mut r, job());
            assert_eq!(
                r.net.calls_to(url),
                2 * first,
                "{url}: should be sent again"
            );
        }
    }

    /// While the host is paused for rate limiting: the next request to the same host is not sent, and there is no sleeping either.
    #[test]
    fn paused_host_is_not_asked_again() {
        type MakeJobs = fn() -> Vec<Job>;
        let cases: [(&str, MakeJobs); 3] = [
            // One request each for Traditional Chinese and English.
            ("GetTagList", || vec![Job::TagNames(Lang::ZhTw)]),
            ("GetWishlist", || {
                vec![
                    Job::Wishlist { steamid64: ME },
                    Job::Wishlist { steamid64: ME },
                ]
            }),
            ("steamstatic", || vec![Job::Refresh(Lang::ZhTw, vec![3, 4])]),
        ];
        for (url, jobs) in cases {
            let mut r = rig_with_store_items();
            r.net.route(url, Reply::status(429));
            for job in jobs() {
                do_job(&mut r, job);
            }
            assert_eq!(r.net.calls_to(url), 1, "{url}");
            assert!(
                r.clock.sleeps.borrow().is_empty(),
                "{url}: should not sleep and wait"
            );
        }
    }

    #[test]
    fn list_errors_in_both_languages() {
        let all = || {
            [
                ListError::PrivateProfile,
                ListError::InvalidKey,
                ListError::RateLimited,
                ListError::WishlistFailedRecently,
                ListError::FriendFailedRecently,
                ListError::FriendListRefused,
                ListError::InvalidSteamId,
                ListError::Fetch(FetchError::Http(500)),
            ]
            .map(|e| e.to_string())
        };
        assert_eq!(
            all(),
            [
                "“Game details” in the Steam profile is not public, or the API key belongs to \
                 another account",
                "The API key is not valid",
                "Steam is limiting the API requests for now. Try again later",
                "The wishlist could not be fetched before; the next try is a day after that",
                "it failed before; the next try is a day after that",
                "Steam refused the request. Your friend list may not be public: see “Friends List” in \
                 the privacy settings of Steam. If it is, check the API key",
                "The SteamID is not valid",
                "HTTP error: 500",
            ]
        );
        assert_eq!(
            with_lang(Lang::ZhTw, all),
            [
                "個人檔案的遊戲資料不是公開的，或 key 不屬於此帳號", // cjk-ok: zh-TW wording
                "API key 無效",                                      // cjk-ok: zh-TW wording
                "API 暫時限流，稍後再試",                            // cjk-ok: zh-TW wording
                "願望清單先前抓取失敗，1 天內不重試",                // cjk-ok: zh-TW wording
                "先前抓取失敗，1 天內不重試",                        // cjk-ok: zh-TW wording
                "Steam 拒絕了請求。好友名單可能不是公開的：請看 Steam 隱私設定的「好友名單」；如果已經公開，請檢查 API key", // cjk-ok: zh-TW wording
                "SteamID 無效",   // cjk-ok: zh-TW wording
                "HTTP 錯誤：500", // cjk-ok: zh-TW wording
            ]
        );
    }
}
