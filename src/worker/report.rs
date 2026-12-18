//! 錯誤回報的節流、去 key，以及網路恢復後重試。

use std::fmt::Display;
use std::time::{Duration, Instant};

use super::{Event, Worker};
use crate::fetch::FetchError;
use crate::fetch::http::{host_of, redact_key};
use crate::t;

/// 同一類錯誤的 Event::Error 最短間隔，避免洗版。
const ERROR_COOLDOWN: Duration = Duration::from_secs(30);

/// 回報冷卻各自計算的錯誤類別。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum ErrorKind {
    Network,
    /// HTTP 錯誤狀態碼（限流除外）、回應解析失敗或缺少某些款；帶著來源，各來源分開計算。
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
    Wishlist,
    Achievements,
    FriendLibrary,
}

impl FetchKind {
    /// What the user reads, inside fetch.failed and fetch.failed_kept.
    fn label(self) -> String {
        match self {
            Self::StoreData => t!("fetch.source.store_data"),
            Self::Reviews => t!("fetch.source.reviews"),
            Self::TagList => t!("fetch.source.tag_list"),
            Self::Price => t!("fetch.source.prices"),
            Self::Wishlist => t!("fetch.source.wishlist"),
            Self::Achievements => t!("fetch.source.achievements"),
            Self::FriendLibrary => t!("fetch.source.friend_library"),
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

/// 錯誤訊息去 key：key= 參數與 key 本身都換掉。
pub(super) fn scrub_key(key: &str, msg: &str) -> String {
    let msg = redact_key(msg);
    if key.is_empty() {
        msg
    } else {
        msg.replace(key, "***")
    }
}

impl Worker {
    /// 同一類錯誤 30 秒內只回報一次；訊息一律去 key。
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

    /// 主機有回應（不是網路錯誤）就代表它通了：把先前卡在這台主機的 appid 重新排隊。
    /// 從上次試探的 appid 之後排起：有一款一直失敗時，它排在最後，不會每次都擋住其他款。
    pub(super) fn note_response<T>(&mut self, url: &str, result: &Result<T, FetchError>) {
        if matches!(result, Err(FetchError::Network(_))) {
            return;
        }
        let host = host_of(url);
        self.down_hosts.remove(&host);
        let stuck = self.net_failed.extract_if(|_, h| *h == host);
        let mut ids: Vec<u32> = stuck.map(|(id, _)| id).collect();
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable_by_key(|&id| (id <= self.last_probe, id));
        self.queue.merge(&ids);
    }

    /// 這個網址連不上：同一台主機的請求先都略過，這些 appid 等它恢復再試。
    pub(super) fn network_failed(&mut self, url: &str, appids: &[u32], e: &FetchError) {
        let host = host_of(url);
        let stuck = appids.iter().map(|&id| (id, host.clone()));
        self.net_failed.extend(stuck);
        self.down_hosts.insert(host);
        self.net_tried = Instant::now();
        self.report(ErrorKind::Network, &e.to_string());
    }

    /// 主機已知連不上時記下 appid 並回傳 true：不送請求，等主機恢復再試。
    pub(super) fn skip_down_host(&mut self, url: &str, appid: u32) -> bool {
        let host = host_of(url);
        let down = self.down_hosts.contains(&host);
        if down {
            self.net_failed.insert(appid, host);
        }
        down
    }

    /// 有事情在等連不上的主機恢復：略過的 appid、還沒查的成就，或延後的款的縮圖。
    pub(super) fn needs_probe(&self) -> bool {
        !self.net_failed.is_empty()
            || (!self.achievements.is_empty() && !self.achievements_waiting())
            || (self.blocked.values().flatten()).any(|h| self.down_hosts.contains(h))
    }

    /// 定期挑一個網路錯誤略過的 appid 重試；成功的話 note_response 會帶回同主機其餘的。
    /// 依 appid 輪流挑：有一款一直失敗（例如只有它的縮圖主機連不上）時，其他款仍會試到。
    pub(super) fn probe_network(&mut self) {
        self.net_tried = Instant::now();
        // 等著查的成就不在 net_failed 裡，也要靠這裡重試。
        self.down_hosts.clear();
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
        let msg = scrub_key("SECRETKEY", "GET ?key=SECRETKEY&x=1 失敗：SECRETKEY");
        assert!(!msg.contains("SECRETKEY"), "{msg}");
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
        r.w.report(ErrorKind::Network, "一");
        for t in r.w.last_error.values_mut() {
            *t -= ERROR_COOLDOWN;
        }
        r.w.report(ErrorKind::Network, "二");
        r.w.report(ErrorKind::Network, "三");
        assert_eq!(
            r.events(),
            [Event::Error("一".into()), Event::Error("二".into())]
        );
    }

    #[test]
    fn each_fetch_kind_has_its_own_cooldown() {
        let mut r = Rig::new();
        r.w.report(ErrorKind::Fetch(FetchKind::Price), "一");
        r.w.report(ErrorKind::Thumbnail, "二");
        r.w.report(ErrorKind::Fetch(FetchKind::Price), "三");
        assert_eq!(
            r.events(),
            [Event::Error("一".into()), Event::Error("二".into())]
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
            assert_eq!(Rig::errors_containing(&r.events(), "讀取快取失敗"), 1);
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
        assert!(r.w.queue.is_empty(), "一次只試一個");
        assert_eq!(r.w.net_failed.len(), 1);
    }

    #[test]
    fn idle_probe_takes_turns() {
        let mut r = Rig::new();
        // 第 1 款的商店資料已有，縮圖主機一直連不上；第 2 款還在等 GetItems。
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
        assert!(r.net.calls_to("GetItems") > before, "會輪到第 2 款");
    }

    #[test]
    fn network_recovery_requeues_failed_apps() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(&id_part(1), Reply::Network);
        assert_eq!(r.w.process(1), Outcome::Finished);
        assert_eq!(r.w.process(2), Outcome::Finished);
        assert_eq!(r.net.calls_to("GetItems"), 1, "同主機的先略過");
        assert_eq!(r.w.net_failed.len(), 2);
        r.w.probe_network();
        drain_queue(&mut r); // 輪到第 1 款，仍然連不上。
        r.w.probe_network();
        assert_eq!(r.w.queue.pop(), Some(2));
        assert_eq!(r.w.process(2), Outcome::Finished);
        assert!(r.w.net_failed.is_empty(), "網路恢復後應清掉");
        assert_eq!(r.w.queue.pop(), Some(1), "並重新排隊");
    }

    /// 放好這些款的商店資料（沒有圖片網址，縮圖用 CDN 網址），只缺縮圖。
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

    /// 圖片主機連不上時只送一次請求，恢復後每款都補抓。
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
        assert_eq!(r.net.calls_to("steamstatic"), 101, "每款補抓一次");
    }

    /// 強制更新馬上重試，不等網路恢復的試探。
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

    /// 快取寫不進去時每款都會重查 GetItems；它有回應不代表圖片主機恢復，不能一直重排。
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
        assert!(r.w.queue.is_empty(), "佇列應該做完");
        assert_eq!(r.net.calls_to("GetItems"), 2);
    }

    /// 只有一款的網址一直連不上時，不會每次都擋住排在它後面的款。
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

    /// GetItems 網址裡代表某個 appid 的片段（URL 編碼後的 `{"appid":N}`）。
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
            FetchKind::Wishlist,
            FetchKind::Achievements,
            FetchKind::FriendLibrary,
        ];
        assert_eq!(
            kinds.map(|k| k.failed("x")),
            [
                "Could not fetch the store data: x",
                "Could not fetch the reviews: x",
                "Could not fetch the list of tags: x",
                "Could not fetch the prices: x",
                "Could not fetch the wishlist: x",
                "Could not fetch the achievements: x",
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
                    "抓取商店資料失敗：x",
                    "抓取評論失敗：x",
                    "抓取標籤清單失敗：x",
                    "抓取價格失敗：x",
                    "抓取願望清單失敗：x",
                    "抓取成就失敗：x",
                    "抓取好友遊戲庫失敗：x",
                ]
            );
            assert_eq!(
                FetchKind::Wishlist.failed_kept("x"),
                "抓取願望清單失敗：x（沿用上次的資料）"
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
            (Lang::ZhTw, ["讀取快取失敗：", "寫入快取失敗："]),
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
