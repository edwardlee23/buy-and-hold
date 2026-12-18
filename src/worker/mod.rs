//! 背景抓取 worker：依序補齊各遊戲的商店資料、評價與標籤（GetItems 批次）和縮圖，並取得標籤名稱清單。
//!
//! 一條 std 執行緒擁有 HTTP 客戶端與快取；UI 以 mpsc 送 Job、收 Event。

mod achievements;
mod batch;
mod friends;
mod lists;
mod queue;
mod report;
mod row;
mod source;
#[cfg(test)]
mod test_rig;
mod thumbs;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cache::{Cache, CacheLocation};
use crate::fetch::FetchError;
use crate::fetch::http::Http;
use crate::fetch::parse::{OwnedGame, WishlistItem};
use crate::i18n::Lang;
use crate::region::Region;
use crate::steam::achievements::Achievements;
use crate::t;
use achievements::AchievementQueue;
use batch::Outcome;
use report::ErrorKind;

pub use queue::JobQueue;
pub use row::{newest_play, row_from_cache};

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
            Self::InvalidSteamId => t!("steam.bad_id"),
            Self::Fetch(e) => e.to_string(),
        })
    }
}

/// 所有剩餘工作都卡在暫停主機時，每次閒置等待的時間。
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// 有 appid 因網路錯誤略過、又沒有其他工作時，多久試一次網路是否恢復。
/// 測試時縮短，才測得到逾時後的試探。
const NET_RETRY: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(60)
};

/// UI 送給 worker 的工作。刻意不 derive Debug，以免 key 被印出。
///
/// Jobs for data that has texts say in which language. When it is another one than before, what
/// is still queued in the old language is dropped (see use_lang).
pub enum Job {
    /// 只補 Missing/Stale 的來源。
    Refresh(Lang, Vec<u32>),
    /// 排在佇列最前面強制重抓；成功前保留該遊戲的舊資料與舊縮圖。
    ForceOne(Lang, u32),
    OwnedGames {
        key: String,
        steamid64: u64,
        /// 送出時的 KeyVersion；取出時版本已經不同，表示 key 刪掉了，不再送請求。
        key_version: u64,
    },
    /// key 已刪除：停止用它的好友與成就查詢，記憶體裡也不留。
    ForgetKey,
    /// 取得標籤名稱清單（這個語言與英文）；快取 30 天內的直接回報，不重抓。
    TagNames(Lang),
    /// 抓這些好友（32 位元 accountid）的遊戲庫；快取 1 天內的直接回報，不重抓。
    FriendGames { key: String, accountids: Vec<u32> },
    /// 這個帳號的願望清單（不需 key）；快取 1 天內的直接回報，不重抓。
    Wishlist { steamid64: u64 },
    /// 要抓價格的 appid（願望清單上沒擁有的遊戲），整組取代上一次的；空的表示都不抓。
    /// 只有這些 appid 會發出價格請求。價格不分語言，但這些 appid 的商店資料也會一起補。
    /// The prices are those of the store region; each answer is stored under the region it
    /// was asked for in, also when another region comes in the meantime.
    Prices(Lang, Region, Vec<u32>),
    /// 要用 API 查成就的 appid，整組取代上一次的；空的表示停止查詢。
    /// 快取 7 天內的不重抓，商店資料都處理完才輪到。
    Achievements {
        key: String,
        accountid: u32,
        lang: Lang,
        appids: Vec<u32>,
        /// 使用者主動要求：先前因個人檔案不公開而停止查詢的，也馬上再試。
        retry: bool,
    },
}

/// 一位好友遊戲庫的抓取結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendResult {
    /// 好友擁有的 appid。
    Owned(Vec<u32>),
    /// 好友的遊戲資料不是公開的。
    Private,
    /// 抓取失敗；訊息已去 key。
    Failed(String),
}

/// worker 回報給 UI 的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Progress {
        done: usize,
        total: usize,
    },
    /// UI 收到後從快取重組該列。
    AppUpdated(u32),
    ThumbReady(u32, PathBuf),
    /// 縮圖下載失敗（1 天內不重試，記在快取）或寫入失敗（本次執行不再重試）。
    ThumbFailed(u32),
    /// Err 字串已去 key。
    Owned {
        /// 這份結果是替哪個帳號抓的；UI 據此丟掉切換帳號前的舊結果。
        steamid64: u64,
        result: Result<Vec<OwnedGame>, String>,
    },
    /// 一位好友的遊戲庫。
    FriendGames {
        accountid: u32,
        result: FriendResult,
    },
    /// 願望清單。Ok(None) 表示空的或不公開（分不出來）；Err 是失敗原因（沒有舊資料可沿用時）。
    Wishlist {
        steamid64: u64,
        result: Result<Option<Vec<WishlistItem>>, ListError>,
    },
    /// 用 API 查到的成就完成度；沒有成就的遊戲 done 為 None。
    Achievements {
        accountid: u32,
        appid: u32,
        done: Option<Achievements>,
    },
    /// 標籤名稱清單，每種手上有的語言一份：(標籤 ID, 名稱)。
    TagNames(Vec<(Lang, Vec<(u32, String)>)>),
    Error(String),
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// 刪除 key 的次數，介面與 worker 共用：還在排隊的工作才知道帶著的 key 已經刪除。
pub type KeyVersion = Arc<AtomicU64>;

/// 有新事件時呼叫，通知介面來收；會在背景執行緒呼叫。
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// 啟動背景 worker，連到 UI 已開好的同一個快取位置。
/// 開不了時回報錯誤並不抓取：另開一個 UI 讀不到的快取，抓了也不會顯示。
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
        // 執行緒沒建起來：job_rx 已隨閉包丟棄，UI 之後送 Job 會得知背景抓取已停止。
        let _ = fail_tx.send(spawn_failed_event(&e));
        fail_notify();
    }
    (job_tx, ev_rx)
}

/// worker 這一側開快取；開不了時給 UI 的錯誤事件（本次不抓取）。
fn open_worker_cache(location: &CacheLocation) -> Result<Cache, Event> {
    location
        .open()
        .map_err(|e| Event::Error(t!("fetch.no_cache", error = e)))
}

/// 背景執行緒建立失敗時給 UI 的錯誤事件。
fn spawn_failed_event(e: &std::io::Error) -> Event {
    Event::Error(t!("fetch.no_thread", error = e))
}

struct Worker {
    http: Http,
    cache: Cache,
    thumbs_dir: PathBuf,
    /// 找不到 Steam 時為 None。
    steam_root: Option<PathBuf>,
    notify: Notify,
    tx: Sender<Event>,
    queue: JobQueue,
    /// The language of the queue and of tag_names_wanted, from the latest job that has one.
    lang: Lang,
    /// Job::TagNames came and is not answered yet.
    tag_names_wanted: bool,
    /// 本次執行中已知失敗的縮圖（已告訴 UI），不再重試也不再查快取。
    /// 下載失敗另記在快取，跨次執行 1 天內不重試。
    thumb_failed: HashSet<u32>,
    /// 強制更新後還沒有結果的縮圖：自己的目錄已有舊檔也要重新下載，成功才覆寫。
    thumb_forced: HashSet<u32>,
    /// 遇到網路錯誤（或因此略過）的 appid 與連不上的主機；不寫快取，等那台主機恢復
    /// （下一次成功請求）、閒置時的定期試探，或新的 Refresh、ForceOne 再試。
    net_failed: HashMap<u32, String>,
    /// 目前連不上的主機；有回應、試探、Refresh 或 ForceOne 之前，不為各款送請求過去。
    down_hosts: HashSet<String>,
    /// 上次閒置試探的 appid；下次從它後面接著挑，才不會一直試同一款。
    last_probe: u32,
    /// 上次試探或遇到網路錯誤的時間；隔 NET_RETRY 才再試探。
    net_tried: Instant,
    /// 各類錯誤上次回報的時間。
    last_error: HashMap<ErrorKind, Instant>,
    /// 被延後的 appid 卡在哪些主機（暫停中的，加上連不上的縮圖主機）；
    /// 這些主機都還不能用就直接跳過，不讀快取。
    blocked: HashMap<u32, Vec<String>>,
    /// 等著抓遊戲庫的好友 accountid（快取沒有或已過期）。
    friends: VecDeque<u32>,
    /// 抓好友遊戲庫用的 key（最近一次 FriendGames 帶來的，ForgetKey 清掉）；只在記憶體中。
    friend_key: String,
    /// 要抓價格的 appid（最近一次 Job::Prices）；其他 appid 不發價格請求。
    price_ids: HashSet<u32>,
    /// The store region of the last Job::Prices: prices are asked for, and stored, in it.
    price_region: Region,
    achievements: AchievementQueue,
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
            thumb_failed: HashSet::new(),
            thumb_forced: HashSet::new(),
            net_failed: HashMap::new(),
            down_hosts: HashSet::new(),
            last_probe: 0,
            net_tried: Instant::now(),
            last_error: HashMap::new(),
            blocked: HashMap::new(),
            friends: VecDeque::new(),
            friend_key: String::new(),
            price_ids: HashSet::new(),
            price_region: Region::Tw,
            achievements: AchievementQueue::default(),
            key_version,
        }
    }

    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        (self.notify)();
    }

    /// 每處理一個 appid 前先收完新 Job；UI 關閉（Sender 全部丟棄）就結束。
    fn run(mut self, rx: &Receiver<Job>) {
        // 上次把延後的款重新試一輪的時間。
        let mut retried = Instant::now();
        loop {
            loop {
                match rx.try_recv() {
                    Ok(job) => self.handle(job),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if std::mem::take(&mut self.tag_names_wanted) {
                self.send_tag_names();
                continue;
            }
            // 好友的遊戲庫優先（通常只有幾位）；API 主機暫停中就先做其他工作。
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
            // 佇列空了，或剩下的都卡在暫停中的主機：其他主機的事照做。
            // 成就一次查一款，可能要查很久：不等它查完就試探。
            if self.needs_probe() && self.net_tried.elapsed() >= NET_RETRY {
                self.probe_network();
                continue;
            }
            if self.achievements_ready() {
                self.next_achievement();
                continue;
            }
            // 等主機暫停結束、等下一次試探，或什麼都不用等；期間仍接收新 Job。
            let wait = if self.queue.all_deferred()
                || !self.friends.is_empty()
                || self.achievements_waiting()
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
                Err(RecvTimeoutError::Timeout) => {}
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
        self.blocked.clear();
        // Told again, from the cache: the covers of the new language are others.
        self.thumb_failed.clear();
        let dropped = std::mem::take(&mut self.queue);
        if !dropped.is_empty() {
            self.send(Event::Progress { done: 0, total: 0 });
        }
    }

    fn handle(&mut self, job: Job) {
        match job {
            Job::Refresh(lang, ids) => {
                self.use_lang(lang);
                self.net_failed.clear();
                self.down_hosts.clear();
                self.queue.merge(&ids);
                self.send_progress();
            }
            Job::ForceOne(lang, appid) => {
                self.use_lang(lang);
                if let Err(e) = self.cache.expire_app(appid) {
                    self.send(Event::Error(t!("cache.not_expired", error = e)));
                }
                self.thumb_failed.remove(&appid);
                self.thumb_forced.insert(appid);
                self.down_hosts.clear();
                self.blocked.remove(&appid);
                self.queue.force_front(appid);
                self.send_progress();
            }
            Job::ForgetKey => {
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
                self.send(Event::Owned { steamid64, result });
            }
            Job::Wishlist { steamid64 } => {
                let result = self.fetch_wishlist(steamid64);
                self.send(Event::Wishlist { steamid64, result });
            }
            Job::Prices(lang, region, ids) => {
                self.use_lang(lang);
                self.price_region = region;
                self.price_ids = ids.iter().copied().collect();
                // 同一批的 Refresh 已排進佇列的不重複；價格新鮮的在 process 裡略過。
                self.queue.merge(&ids);
                self.send_progress();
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
                mut accountids,
            } => {
                self.friend_key = key;
                accountids.sort_unstable();
                accountids.dedup();
                for accountid in accountids {
                    if self.friends.contains(&accountid) {
                        continue;
                    }
                    match self.cached_friend(accountid) {
                        Some(result) => self.send(Event::FriendGames { accountid, result }),
                        None => self.friends.push_back(accountid),
                    }
                }
            }
        }
    }

    /// 排入工作後馬上回報進度，不必等第一款做完。
    fn send_progress(&self) {
        let (done, total) = self.queue.progress();
        if done < total {
            self.send(Event::Progress { done, total });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_rig::{FRIEND, IMAGE, ME, Rig, TempDir, drain_queue, put};
    use super::*;
    use crate::cache::Cached;
    use crate::cache::Source;
    use crate::fetch::FetchError;
    use crate::fetch::http;
    use crate::fetch::http::testing::{FakeTransport, Reply};
    use crate::i18n::with_lang;

    #[test]
    fn spawn_failure_becomes_error_event() {
        with_lang(Lang::ZhTw, || {
            let e = std::io::Error::other("資源不足");
            match spawn_failed_event(&e) {
                Event::Error(m) => assert!(m.contains("背景抓取") && m.contains("資源不足")),
                other => panic!("預期錯誤事件，得到 {other:?}"),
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
        // 檔案開不起來時，UI 開的暫時快取位置交給 worker，worker 寫入的資料 UI 讀得到。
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
            // 父目錄的位置被一般檔案佔住，建立資料夾必定失敗。
            let blocker = dir.join("blocker");
            std::fs::write(&blocker, b"x").unwrap();
            let location = CacheLocation::File(blocker.join("sub").join("cache.sqlite"));
            match open_worker_cache(&location) {
                Err(Event::Error(m)) => assert!(m.contains("不抓取"), "訊息：{m}"),
                Err(other) => panic!("預期錯誤事件，得到 {other:?}"),
                Ok(_) => panic!("預期開啟失敗"),
            }
            let english = with_lang(Lang::En, || open_worker_cache(&location));
            assert!(matches!(english, Err(Event::Error(m)) if m.starts_with(
                "The cache could not be opened for fetching, so no online data is fetched this time: \
                 Could not create the cache folder "
            )));
        });
    }

    /// 比真實時間快 100 倍的時鐘：主迴圈等 1 秒，60 秒的限流暫停就過了。
    struct FastClock(Instant);
    impl http::Clock for FastClock {
        fn now(&self) -> Instant {
            self.0 + self.0.elapsed() * 100
        }
        fn sleep(&self, d: Duration) {
            std::thread::sleep(d / 100);
        }
    }

    /// 第一個請求走 first，之後都走 rest。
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

    /// 在目前的執行緒跑主迴圈，直到收到符合 done 的事件（最多 10 秒）；回傳收到的事件。
    fn run_until(
        w: Worker,
        events: Receiver<Event>,
        job: Job,
        mut done: impl FnMut(&Event) -> bool + Send + 'static,
    ) -> Vec<Event> {
        let (tx, rx) = mpsc::channel();
        tx.send(job).unwrap();
        let watcher = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut seen = Vec::new();
            while let Ok(ev) =
                events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                seen.push(ev);
                if seen.last().is_some_and(&mut done) {
                    break;
                }
            }
            drop(tx); // 主迴圈隨之結束。
            seen
        });
        w.run(&rx);
        watcher.join().unwrap()
    }

    /// 換成第一個請求回 reply、之後照 r.net 回應的網路；回傳收到第一個請求的傳輸層。
    fn first_reply(r: &mut Rig, reply: Reply) -> FakeTransport {
        let first = FakeTransport::default();
        first.route("https://", reply);
        r.w.http = Http::with_transport(
            Box::new(FirstThen {
                first: first.clone(),
                rest: r.net.clone(),
            }),
            Box::new(FastClock(Instant::now())),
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

    /// 先處理商店資料才查成就，即使成就的工作先到；API 主機連不上時等它恢復。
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
        assert!(first.calls.borrow()[0].contains("GetItems"), "先抓商店資料");
        assert_eq!(net.calls_to("GetPlayerAchievements"), 1);
    }

    /// 圖片主機連不上一次時，不必等成就全部查完才補縮圖。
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
        assert!(found < 100, "先查了 {found} 款成就才補縮圖");
    }

    /// 佇列裡剩下的都被商店限流擋住時，其他主機照樣試探，成就也照樣查。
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
                    "商店回 {store}，API 連不上：{achievements_down}"
                );
            }
        }
    }

    /// 3、4 的價格被 API 限流（api 是它的狀態碼），縮圖又遇到圖片主機連不上；各處理過一次。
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

    /// API 一直限流時，圖片主機連不上一次，恢復後縮圖照樣補上。
    #[test]
    fn rate_limited_prices_do_not_stop_thumb_retries() {
        for api in [500, 429] {
            let r = rig_with_deferred_prices(api);
            // Rig 的時鐘不走，所以 API 一直在暫停中。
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
            assert_eq!(ready, 2, "API 回 {api}");
            assert_eq!(net.calls_to("GetItems"), 1, "API 回 {api}：不多問");
        }
    }

    /// 等限流結束的款只有在它也等著連不上的主機時才要試探；試探前不必每次重讀快取。
    #[test]
    fn down_host_is_probed_only_when_something_waits_for_it() {
        let mut r = rig_with_deferred_prices(429);
        assert!(r.w.needs_probe());
        r.events();
        r.w.cache.fail_reads_for_test();
        assert_eq!(r.w.process(3), Outcome::Deferred { progressed: false });
        assert_eq!(r.events(), [], "還在等，不讀快取");

        // 限流結束，但 API 也連不上了：改成只等試探，不留在佇列裡。
        let mut r = rig_with_deferred_prices(429);
        r.clock.advance(Duration::from_secs(61));
        r.w.down_hosts.insert("api.steampowered.com".into());
        assert_eq!(r.w.process(3), Outcome::Finished);
        assert!(r.w.net_failed.contains_key(&3));

        // 圖片主機恢復、縮圖補上後，只剩價格在等限流；另一台主機連不上與它無關。
        let mut r = rig_with_deferred_prices(429);
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.probe_network();
        drain_queue(&mut r);
        r.w.down_hosts.insert("store.steampowered.com".into());
        assert_eq!(r.w.blocked.len(), 2);
        assert!(!r.w.needs_probe(), "{:?}", r.w.blocked);
    }

    /// 只剩成就在等限流結束時，主迴圈自己醒來查完，不必等新的工作。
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

    /// 主機一直連不上時會一直試，但每隔 NET_RETRY 最多一次。
    #[test]
    fn down_host_is_probed_once_per_interval() {
        let mut r = rig_with_store_items();
        r.net.route("steamstatic", Reply::Network);
        // 快時鐘的節流只有 10 毫秒，擋不住太密的試探。
        r.w.http =
            Http::with_transport(Box::new(r.net.clone()), Box::new(FastClock(Instant::now())));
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
        assert!((3..=most).contains(&calls), "{calls} 次，最多 {most} 次");
    }

    /// 沒有其他工作時，主迴圈也會自己試探，恢復後查完剩下的成就。
    #[test]
    fn run_resumes_achievements_after_network_error() {
        let mut r = Rig::new();
        r.net.route("GetPlayerAchievements", Reply::ok(ONE_DONE));
        first_reply(&mut r, Reply::Network);
        let net = r.net.clone();
        // 連不上的款排到最後，所以第 1 款最後完成。
        run_until(r.w, r.rx, ask_achievements(&[1, 2, 3]), |e| {
            matches!(e, Event::Achievements { appid: 1, .. })
        });
        assert_eq!(net.calls_to("GetPlayerAchievements"), 3);
    }

    /// 第一次請求被限流或連不上的款，主迴圈之後會自己再抓到，不必等新的工作。
    #[test]
    fn run_retries_app_after_rate_limit_or_network_error() {
        for (name, reply) in [("限流", Reply::status(429)), ("網路錯誤", Reply::Network)] {
            let mut r = Rig::new();
            r.serve_all_ok();
            let first = first_reply(&mut r, reply);
            let updated = Event::AppUpdated(620);
            let evs = run_until(r.w, r.rx, Job::Refresh(Lang::ZhTw, vec![620]), |e| {
                *e == Event::AppUpdated(620)
            });
            assert!(evs.contains(&updated), "{name}：{evs:?}");
            assert_eq!(first.calls_to("GetItems"), 1, "{name}");
            assert_eq!(r.net.calls_to("GetItems"), 1, "{name}：只重試一次");
        }
    }

    /// 主迴圈會抓好友的遊戲庫；被限流時，就算沒有其他工作也會等暫停結束再抓。
    #[test]
    fn run_fetches_friends_even_after_rate_limit() {
        let games = Reply::ok(r#"{"response":{"games":[{"appid":40}]}}"#);
        for (name, reply) in [("正常", games.clone()), ("限流", Reply::status(429))] {
            let mut r = Rig::new();
            r.net.route("GetOwnedGames", games.clone());
            first_reply(&mut r, reply);
            let evs = run_until(r.w, r.rx, friend_job(), |e| {
                matches!(e, Event::FriendGames { .. })
            });
            let want = Event::FriendGames {
                accountid: FRIEND,
                result: FriendResult::Owned(vec![40]),
            };
            assert_eq!(evs, [want], "{name}");
        }
    }

    /// 刪除 key 時還在排隊的擁有清單不再用它送出；之後存的 key 照常。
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
            (r.net.calls_to(key), r.events().len())
        };
        assert_eq!(ask("FIRSTKEY", 0), (1, 1));
        version.fetch_add(1, Ordering::Relaxed);
        assert_eq!(ask("OLDKEY", 0), (0, 0));
        assert_eq!(ask("NEWKEY", 1), (1, 1));
    }

    /// 排入時就有總數，做完一款再更新一次。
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

    /// 快取裡放好商店資料：2 是查無的款（要抓備援），3、4 只缺縮圖；1 什麼都沒有。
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

    /// 處理一個工作與它排進的款、好友（延後的不再試）。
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
            key: "K".into(),
            accountids: vec![FRIEND],
        }
    }

    /// 網路錯誤不記成失敗（失敗要等 1 天）：使用者再要一次就馬上重送。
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
            assert_eq!(r.net.calls_to(url), 2 * first, "{url}：應再送一次");
        }
    }

    /// 主機限流暫停中：同主機的下一個請求不送，也不睡著等。
    #[test]
    fn paused_host_is_not_asked_again() {
        type MakeJobs = fn() -> Vec<Job>;
        let cases: [(&str, MakeJobs); 3] = [
            // 繁中、英文各一個請求。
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
            assert!(r.clock.sleeps.borrow().is_empty(), "{url}：不該睡著等");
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
                "The SteamID is not valid",
                "HTTP error: 500",
            ]
        );
        assert_eq!(
            with_lang(Lang::ZhTw, all),
            [
                "個人檔案的遊戲資料不是公開的，或 key 不屬於此帳號",
                "API key 無效",
                "API 暫時限流，稍後再試",
                "願望清單先前抓取失敗，1 天內不重試",
                "先前抓取失敗，1 天內不重試",
                "SteamID 無效",
                "HTTP 錯誤：500",
            ]
        );
    }
}
