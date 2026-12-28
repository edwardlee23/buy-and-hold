//! Throttling of error reports, key removal, and retries once the network recovers.

use std::fmt::Display;
use std::time::{Duration, Instant};

use super::batch::block_on;
use super::{Event, Worker};
use crate::fetch::FetchError;
use crate::fetch::http::{hide_steamids, host_of, redact_key};
use crate::t;

/// Shortest interval between Event::Error of the same kind of error, so they do not flood the screen.
const ERROR_COOLDOWN: Duration = Duration::from_secs(30);

/// After this many server errors (5xx) in a row a source is taken to have an outage. Fewer can be about games that Steam
/// has no proper answer for (seen on 2026-12-25 for the achievements of one without any).
const SERVER_ERROR_LIMIT: usize = 3;

/// After this many server errors since its last other answer a source gives up: each game is left out when it fails
/// once more. With one probe each NET_RETRY that is an outage of about two hours. A few games that never get a proper
/// answer look the same as an outage when they are all that is left to ask, and are not to be asked for ever.
const GIVE_UP_AFTER: usize = 120;

/// The server errors of one source, asked for one game (or friend) at a time, since its last other answer.
#[derive(Default)]
pub(super) struct ServerErrors {
    /// Who got one, each once.
    ids: Vec<u32>,
    /// How many there were in all.
    count: usize,
}

impl ServerErrors {
    /// One more. None: it may be about this one alone. Otherwise it is an outage, which says nothing about any of them, and
    /// these are to be asked again after a probe: first all so far, then the one that a probe tried. After GIVE_UP_AFTER
    /// one that was tried before is left out, until the source answers again or the count starts afresh: with "Refresh" or
    /// another language, for achievements with each new list of games. "Fetch again" for one game (Job::ForceOne) asks for
    /// that one once and does not start afresh.
    pub(super) fn add(&mut self, id: u32) -> Option<Vec<u32>> {
        let again = self.contains(id);
        self.count += 1;
        if !again {
            self.ids.push(id);
        }
        match self.ids.len() {
            ..SERVER_ERROR_LIMIT => None,
            _ if again && self.given_up() => Some(Vec::new()),
            SERVER_ERROR_LIMIT if !again => Some(self.ids.clone()),
            _ => Some(vec![id]),
        }
    }

    /// Whether this one got a server error since the last other answer.
    pub(super) fn contains(&self, id: u32) -> bool {
        self.ids.contains(&id)
    }

    /// Too many without another answer: it is no longer worth asking.
    pub(super) fn given_up(&self) -> bool {
        self.count >= GIVE_UP_AFTER
    }

    /// The source gave another answer: all that it kept from theirs, also when there was no outage.
    pub(super) fn take(&mut self) -> Vec<u32> {
        std::mem::take(self).ids
    }

    /// The source gave another answer. When this ends an outage, the ones that it kept from their answer.
    pub(super) fn end(&mut self) -> Vec<u32> {
        let mut ids = self.take();
        if ids.len() < SERVER_ERROR_LIMIT {
            ids.clear();
        }
        ids
    }
}

/// Whether the source works: any answer but a rate limit or a server error, which say nothing about what was asked for.
pub(super) fn is_answer<T>(result: &Result<T, FetchError>) -> bool {
    !matches!(
        result,
        Err(FetchError::Network(_) | FetchError::RateLimited | FetchError::Http(500..))
    )
}

/// Error kinds whose report cooldowns are counted separately.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum ErrorKind {
    Network,
    /// HTTP error status (rate limiting excepted), a reply that fails to parse, or some games missing; carries the source, and each source is counted separately.
    Fetch(FetchKind),
    /// A new image for a game that has an old one.
    Thumbnail,
    CacheRead,
    CacheWrite,
}

/// What was being fetched. Sources that the user sees as one (the two store data sources, the
/// two tag lists) share a kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum FetchKind {
    StoreData,
    Reviews,
    TagList,
    Price,
    Players,
    Wishlist,
    Achievements,
    AchievementRates,
    News,
    Dlc,
    FriendLibrary,
    Covers,
}

impl FetchKind {
    /// What the user reads, inside fetch.failed and fetch.failed_kept.
    fn label(self) -> String {
        match self {
            Self::StoreData => t!("fetch.source.store_data"),
            Self::Reviews => t!("fetch.source.reviews"),
            Self::TagList => t!("fetch.source.tag_list"),
            Self::Price => t!("fetch.source.prices"),
            Self::Players => t!("fetch.source.players"),
            Self::Wishlist => t!("fetch.source.wishlist"),
            Self::Achievements => t!("fetch.source.achievements"),
            Self::AchievementRates => t!("fetch.source.achievement_rates"),
            Self::News => t!("fetch.source.news"),
            Self::Dlc => t!("fetch.source.dlc"),
            Self::FriendLibrary => t!("fetch.source.friend_library"),
            Self::Covers => t!("fetch.source.covers"),
        }
    }

    /// The message that fetching it failed.
    pub(super) fn failed(self, error: impl Display) -> String {
        t!("fetch.failed", source = self.label(), error = error)
    }

    /// As failed, when the data from before is used.
    pub(super) fn failed_kept(self, error: impl Display) -> String {
        t!("fetch.failed_kept", source = self.label(), error = error)
    }
}

/// Removes the key from an error message: both the key= parameter and the key itself are replaced. The
/// SteamID64s go too: the requests that need the key name an account, the user's or a friend's.
pub(super) fn scrub_key(key: &str, msg: &str) -> String {
    let msg = hide_steamids(&redact_key(msg));
    if key.is_empty() {
        msg
    } else {
        msg.replace(key, "***")
    }
}

impl Worker {
    /// The same kind of error is reported only once in 30 seconds; the message always has the key removed.
    pub(super) fn report(&mut self, kind: ErrorKind, msg: &str) {
        let now = Instant::now();
        if self
            .last_error
            .get(&kind)
            .is_some_and(|&t| now.duration_since(t) < ERROR_COOLDOWN)
        {
            return;
        }
        self.last_error.insert(kind, now);
        self.send(Event::Error(redact_key(msg)));
    }

    pub(super) fn report_fetch(&mut self, kind: FetchKind, error: impl Display) {
        self.report(ErrorKind::Fetch(kind), &kind.failed(error));
    }

    pub(super) fn report_cache_read(&mut self, error: &rusqlite::Error) {
        self.report(ErrorKind::CacheRead, &t!("cache.not_read", error = error));
    }

    pub(super) fn report_cache_write(&mut self, error: &rusqlite::Error) {
        self.report(
            ErrorKind::CacheWrite,
            &t!("cache.not_written", error = error),
        );
    }

    /// A host that answers (not a network error) is reachable: the appids that were held up on this host are queued again.
    /// Queued from after the last probed appid: a game that keeps failing ends up last, so it does not block the others every time.
    pub(super) fn note_response<T>(&mut self, url: &str, result: &Result<T, FetchError>) {
        if matches!(result, Err(FetchError::Network(_))) {
            return;
        }
        self.requeue_stuck_on(&host_of(url));
    }

    /// This host (or one source of it, see batch.rs) answers again.
    pub(super) fn requeue_stuck_on(&mut self, host: &str) {
        self.down_hosts.remove(host);
        let stuck = self
            .net_failed
            .extract_if(|_, hosts| hosts.iter().any(|h| h == host));
        let mut ids: Vec<u32> = stuck.map(|(id, _)| id).collect();
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable_by_key(|&id| (id <= self.last_probe, id));
        self.queue.merge(&ids);
    }

    /// This URL cannot be reached: requests to the same host are skipped for now, and these appids are tried again once it recovers.
    pub(super) fn network_failed(&mut self, url: &str, appids: &[u32], e: &FetchError) {
        self.wait_for_probe(&host_of(url), appids);
        self.report(ErrorKind::Network, &e.to_string());
    }

    /// Nothing more is asked of this host (or of one source of it, see batch.rs), and these appids wait, until a probe.
    pub(super) fn wait_for_probe(&mut self, host: &str, appids: &[u32]) {
        for &appid in appids {
            self.stuck_on(host, appid);
        }
        self.down_hosts.insert(host.to_owned());
        self.net_tried = Instant::now();
    }

    /// This appid waits until the host answers, or a probe.
    pub(super) fn stuck_on(&mut self, host: &str, appid: u32) {
        block_on(self.net_failed.entry(appid).or_default(), host);
    }

    /// When the host is known to be unreachable, records the appid and returns true: no request is sent, and it is tried again once the host recovers.
    pub(super) fn skip_down_host(&mut self, url: &str, appid: u32) -> bool {
        self.skip_down(&host_of(url), appid)
    }

    /// The same for the name of a host, or of one source of it (see batch.rs).
    pub(super) fn skip_down(&mut self, host: &str, appid: u32) -> bool {
        let down = self.down_hosts.contains(host);
        if down {
            self.stuck_on(host, appid);
        }
        down
    }

    /// Something is waiting for an unreachable host to recover: skipped appids, achievements, or what the panel and the table's lists still ask for, or thumbnails of deferred games.
    pub(super) fn needs_probe(&self) -> bool {
        !self.net_failed.is_empty()
            || (!self.achievements.is_empty() && !self.achievements_waiting())
            || (!self.panel.is_empty() && !self.panel_waiting())
            || (self.dlc_names.is_some() && !self.dlc_names_waiting())
            || self.lists_need_probe()
            || (self.blocked.values().flatten()).any(|h| self.down_hosts.contains(h))
    }

    /// Regularly picks one appid skipped for a network error and retries it; on success note_response brings back the others on the same host.
    /// Picks by appid in turn: when one game keeps failing (such as when only its thumbnail host is unreachable), the other games still get tried.
    pub(super) fn probe_network(&mut self) {
        self.net_tried = Instant::now();
        // Achievements, and what the panel and the table's lists ask for, are not in net_failed, and are retried here too.
        self.down_hosts.clear();
        self.retry_lists();
        let after = self.net_failed.keys().filter(|&&id| id > self.last_probe);
        if let Some(&id) = after.min().or_else(|| self.net_failed.keys().min()) {
            self.last_probe = id;
            self.net_failed.remove(&id);
            self.queue.merge(&[id]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::batch::Outcome;
    use super::super::test_rig::{IMAGE, Rig, drain_queue, put};
    use super::super::{Job, now_secs};
    use super::*;
    use crate::cache::Source;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::{Lang, with_lang};
    use crate::thumbs::Picture;
    use crate::worker::source::source_kind;

    #[test]
    fn scrub_key_hides_key_everywhere() {
        let msg = scrub_key("SECRETKEY", "GET ?key=SECRETKEY&x=1 failed: SECRETKEY");
        assert!(!msg.contains("SECRETKEY"), "{msg}");
        let msg = scrub_key("K1", "GET ?steamid=76561197960265839 failed");
        assert_eq!(msg, "GET ?steamid=*** failed");
    }

    /// All that failed so far wait once the outage is seen, and then only the one that a probe tried.
    #[test]
    fn an_outage_asks_each_game_again() {
        let mut errors = ServerErrors::default();
        assert_eq!((errors.add(1), errors.add(2)), (None, None));
        assert_eq!(errors.add(3), Some(vec![1, 2, 3]));
        assert_eq!(errors.add(1), Some(vec![1]));
        assert_eq!(errors.add(4), Some(vec![4]));
        while !errors.given_up() {
            errors.add(2);
        }
        assert_eq!(errors.add(5), Some(vec![5]), "its first time");
        assert_eq!(errors.add(5), Some(vec![]));
        assert_eq!(errors.end(), [1, 2, 3, 4, 5]);
        assert_eq!(errors.add(1), None, "starts afresh");
    }

    #[test]
    fn server_errors_are_reported_once_per_cooldown() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(500));
        r.w.process(620);
        r.w.process(621);
        let evs = r.events();
        assert_eq!(Rig::errors_containing(&evs, "500"), 1);
    }

    #[test]
    fn errors_are_reported_again_after_cooldown() {
        let mut r = Rig::new();
        r.w.report(ErrorKind::Network, "one");
        for t in r.w.last_error.values_mut() {
            *t -= ERROR_COOLDOWN;
        }
        r.w.report(ErrorKind::Network, "two");
        r.w.report(ErrorKind::Network, "three");
        assert_eq!(
            r.events(),
            [Event::Error("one".into()), Event::Error("two".into())]
        );
    }

    #[test]
    fn each_fetch_kind_has_its_own_cooldown() {
        let mut r = Rig::new();
        r.w.report(ErrorKind::Fetch(FetchKind::Price), "one");
        r.w.report(ErrorKind::Thumbnail, "two");
        r.w.report(ErrorKind::Fetch(FetchKind::Price), "three");
        assert_eq!(
            r.events(),
            [Event::Error("one".into()), Event::Error("two".into())]
        );
    }

    #[test]
    fn cache_read_errors_are_rate_limited() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.w.cache.fail_reads_for_test();
            r.w.process(1);
            r.w.process(2);
            assert_eq!(Rig::errors_containing(&r.events(), "讀取快取失敗"), 1); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn idle_probe_retries_one_network_failure() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        r.w.process(1);
        r.w.process(2);
        assert_eq!(r.w.net_failed.len(), 2);
        r.w.probe_network();
        assert_eq!(r.w.queue.pop(), Some(1));
        assert!(r.w.queue.is_empty(), "tries only one at a time");
        assert_eq!(r.w.net_failed.len(), 1);
    }

    #[test]
    fn idle_probe_takes_turns() {
        let mut r = Rig::new();
        // Game 1 already has its store data, and its thumbnail host stays unreachable; game 2 still waits for GetItems.
        put(
            &r.w.cache,
            1,
            Source::StoreItems(Lang::ZhTw),
            r#"{"id":1,"success":1,"name":"One","type":0}"#,
            now_secs(),
        );
        r.net.route("steamstatic", Reply::Network);
        r.net.route("GetItems", Reply::Network);
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![1, 2]));
        drain_queue(&mut r);
        assert_eq!(r.w.net_failed.len(), 2);
        r.serve_all_ok();
        let before = r.net.calls_to("GetItems");
        for _ in 0..60 {
            r.w.probe_network();
            drain_queue(&mut r);
        }
        assert!(r.net.calls_to("GetItems") > before, "game 2 gets its turn");
    }

    #[test]
    fn network_recovery_requeues_failed_apps() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(&id_part(1), Reply::Network);
        assert_eq!(r.w.process(1), Outcome::Finished);
        assert_eq!(r.w.process(2), Outcome::Finished);
        assert_eq!(
            r.net.calls_to("GetItems"),
            1,
            "the same host is skipped for now"
        );
        assert_eq!(r.w.net_failed.len(), 2);
        r.w.probe_network();
        drain_queue(&mut r); // Game 1's turn; still unreachable.
        r.w.probe_network();
        assert_eq!(r.w.queue.pop(), Some(2));
        assert_eq!(r.w.process(2), Outcome::Finished);
        assert!(
            r.w.net_failed.is_empty(),
            "should be cleared once the network recovers"
        );
        assert_eq!(r.w.queue.pop(), Some(1), "and queued again");
    }

    /// Puts the store data of these games in place (without image URLs, so thumbnails use the CDN URL); only the thumbnails are missing.
    fn rig_missing_thumbs(ids: impl IntoIterator<Item = u32>) -> Rig {
        let r = Rig::new();
        for id in ids {
            let body = format!(r#"{{"id":{id},"success":1,"name":"N","type":0}}"#);
            put(
                &r.w.cache,
                id,
                Source::StoreItems(Lang::ZhTw),
                &body,
                now_secs(),
            );
        }
        r
    }

    /// When the image host is unreachable only one request is sent; once it recovers, every game's thumbnail is fetched.
    #[test]
    fn down_host_is_asked_once_then_every_app_recovers() {
        let ids: Vec<u32> = (1..=100).collect();
        let mut r = rig_missing_thumbs(ids.clone());
        r.net.route("steamstatic", Reply::Network);
        r.w.handle(Job::Refresh(Lang::ZhTw, ids.clone()));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.probe_network();
        drain_queue(&mut r);
        assert!(r.w.net_failed.is_empty());
        for id in ids {
            let name = Picture::Shared.file_name(id);
            assert!(r.w.thumbs_dir.join(name).exists(), "{id}");
        }
        assert_eq!(
            r.net.calls_to("steamstatic"),
            101,
            "each game fetched once more"
        );
    }

    /// A forced update retries at once, without waiting for the network recovery probe.
    #[test]
    fn force_one_asks_down_host_again() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![1]));
        drain_queue(&mut r);
        r.w.handle(Job::ForceOne(Lang::ZhTw, 1));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 2);
    }

    /// When the cache cannot be written, every game asks GetItems again; its answer does not mean the image host has recovered, so they must not be queued again and again.
    #[test]
    fn unwritable_cache_with_down_image_host_still_finishes() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("steamstatic", Reply::Network);
        r.w.cache.fail_writes_for_test();
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![1, 2]));
        for _ in 0..10 {
            if let Some(id) = r.w.queue.pop() {
                r.w.process(id);
                r.w.queue.finish();
            }
        }
        assert!(r.w.queue.is_empty(), "the queue should be done");
        assert_eq!(r.net.calls_to("GetItems"), 2);
    }

    /// When only one game's URL stays unreachable, it does not block the games queued after it every time.
    #[test]
    fn one_broken_app_does_not_hold_back_the_rest() {
        let ids: Vec<u32> = (1..=20).collect();
        let mut r = rig_missing_thumbs(ids.clone());
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.net.route("/apps/1/", Reply::Network);
        r.w.handle(Job::Refresh(Lang::ZhTw, ids));
        drain_queue(&mut r);
        for _ in 0..2 {
            r.w.probe_network();
            drain_queue(&mut r);
        }
        let left: Vec<u32> = r.w.net_failed.keys().copied().collect();
        assert_eq!(left, [1]);
    }

    /// The part of a GetItems URL that stands for an appid (`{"appid":N}`, URL-encoded).
    fn id_part(appid: u32) -> String {
        format!("%7B%22appid%22%3A{appid}%7D")
    }

    /// Two sources of the same data share one cooldown: the user would read the same twice.
    #[test]
    fn sources_of_the_same_data_share_one_cooldown() {
        for (first, second, want) in [
            (
                Source::StoreItems(Lang::ZhTw),
                Source::AppDetails(Lang::ZhTw),
                "Could not fetch the store data: x",
            ),
            (
                Source::TagList(Lang::ZhTw),
                Source::TagList(Lang::En),
                "Could not fetch the list of tags: x",
            ),
        ] {
            let mut r = Rig::new();
            r.w.report_fetch(source_kind(first), "x");
            r.w.report_fetch(source_kind(second), "y");
            r.w.report_fetch(FetchKind::Price, "z");
            assert_eq!(
                r.events(),
                [
                    Event::Error(want.into()),
                    Event::Error("Could not fetch the prices: z".into())
                ]
            );
        }
    }

    #[test]
    fn fetch_errors_in_both_languages() {
        let kinds = [
            FetchKind::StoreData,
            FetchKind::Reviews,
            FetchKind::TagList,
            FetchKind::Price,
            FetchKind::Players,
            FetchKind::Wishlist,
            FetchKind::Achievements,
            FetchKind::AchievementRates,
            FetchKind::News,
            FetchKind::Dlc,
            FetchKind::FriendLibrary,
        ];
        assert_eq!(
            kinds.map(|k| k.failed("x")),
            [
                "Could not fetch the store data: x",
                "Could not fetch the reviews: x",
                "Could not fetch the list of tags: x",
                "Could not fetch the prices: x",
                "Could not fetch the player counts: x",
                "Could not fetch the wishlist: x",
                "Could not fetch the achievements: x",
                "Could not fetch the achievement rarity: x",
                "Could not fetch the news: x",
                "Could not fetch the DLC list: x",
                "Could not fetch the library of a friend: x",
            ]
        );
        assert_eq!(
            FetchKind::Wishlist.failed_kept("x"),
            "Could not fetch the wishlist: x (still using the earlier data)"
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                kinds.map(|k| k.failed("x")),
                [
                    "抓取商店資料失敗：x",   // cjk-ok: zh-TW wording
                    "抓取評論失敗：x",       // cjk-ok: zh-TW wording
                    "抓取標籤清單失敗：x",   // cjk-ok: zh-TW wording
                    "抓取價格失敗：x",       // cjk-ok: zh-TW wording
                    "抓取線上人數失敗：x",   // cjk-ok: zh-TW wording
                    "抓取願望清單失敗：x",   // cjk-ok: zh-TW wording
                    "抓取成就失敗：x",       // cjk-ok: zh-TW wording
                    "抓取成就稀有度失敗：x", // cjk-ok: zh-TW wording
                    "抓取新聞失敗：x",       // cjk-ok: zh-TW wording
                    "抓取DLC 清單失敗：x",   // cjk-ok: zh-TW wording
                    "抓取好友遊戲庫失敗：x", // cjk-ok: zh-TW wording
                ]
            );
            assert_eq!(
                FetchKind::Wishlist.failed_kept("x"),
                "抓取願望清單失敗：x（沿用上次的資料）" // cjk-ok: zh-TW wording
            );
        });
    }

    #[test]
    fn cache_errors_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Could not read the cache: ",
                    "Could not write to the cache: ",
                ],
            ),
            (Lang::ZhTw, ["讀取快取失敗：", "寫入快取失敗："]), // cjk-ok: zh-TW wording
        ] {
            with_lang(lang, || {
                let mut r = Rig::new();
                let e = rusqlite::Error::InvalidQuery;
                r.w.report_cache_read(&e);
                r.w.report_cache_write(&e);
                assert_eq!(r.events(), want.map(|w| Event::Error(format!("{w}{e}"))));
            });
        }
    }
}
