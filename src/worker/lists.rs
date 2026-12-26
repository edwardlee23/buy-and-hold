//! Whole lists: owned games, tag names, the wishlist.

use super::report::{ErrorKind, FetchKind, is_answer, scrub_key};
use super::source::{Step, source_kind, source_step, source_url};
use super::{Event, ListError, NET_RETRY, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http;
use crate::fetch::parse::{
    OwnedGame, WishlistItem, parse_owned_games, parse_tag_list, parse_wishlist,
};
use crate::i18n::Lang;

impl Worker {
    pub(super) fn fetch_owned(
        &mut self,
        key: &str,
        steamid64: u64,
    ) -> Result<Vec<OwnedGame>, String> {
        let url = http::owned_games_url(key, steamid64);
        // Send nothing while paused: otherwise wait_turn would sleep until the pause ends, and other hosts would stall meanwhile.
        if self.http.is_paused(&url) {
            return Err(ListError::RateLimited.to_string());
        }
        let fetched = self.http.get_text(&url);
        self.note_response(&url, &fetched);
        match fetched.and_then(|b| parse_owned_games(&b).map(|games| (b, games))) {
            Ok((body, games)) => {
                // Kept for readers that cannot fetch it; the next start fetches it again all the same.
                // A private reply replaces the last public list, so a reader does not show a list
                // the app no longer has.
                if let Ok(accountid) = u32::try_from(steamid64 & 0xFFFF_FFFF)
                    && let Err(e) =
                        self.cache
                            .put_ok(0, Source::Owned(accountid), &body, now_secs())
                {
                    self.report_cache_write(&e);
                }
                games.ok_or_else(|| ListError::PrivateProfile.to_string())
            }
            Err(FetchError::Http(401 | 403)) => Err(ListError::InvalidKey.to_string()),
            Err(FetchError::RateLimited) => Err(ListError::RateLimited.to_string()),
            Err(e) => Err(scrub_key(key, &e.to_string())),
        }
    }

    /// A list that could not be fetched before can be asked for again.
    pub(super) fn tag_names_due(&self) -> bool {
        let paused = self.http.is_paused(&http::tag_list_url(self.lang));
        !paused && (self.tag_names_retry).is_some_and(|at| self.http.now() >= at)
    }

    /// The answer to Job::TagNames: the lists of the language and of English, and what the cache
    /// has of other languages, for tags without a name in those. When a list has to be fetched
    /// first, what is at hand is sent before it.
    pub(super) fn send_tag_names(&mut self) {
        self.tag_names_retry = None;
        let mut wanted = vec![self.lang, Lang::En];
        wanted.dedup();
        let stored = self.cache.in_langs(0, Source::TagList, self.lang);
        let mut lists: Vec<_> = (stored.unwrap_or_default().into_iter())
            .filter_map(|s| Some((s.lang, parse_tag_list(&s.body).ok()?)))
            .collect();
        let waits = wanted.iter().any(|&lang| {
            let src = Source::TagList(lang);
            let paused = self.http.is_paused(&source_url(src, 0));
            (self.cache.get(0, src, now_secs()))
                .is_ok_and(|c| source_step(&c, paused) == Step::Fetch)
        });
        if waits && !lists.is_empty() {
            self.send(Event::TagNames(lists.clone()));
        }
        lists.retain(|(lang, _)| !wanted.contains(lang));
        for lang in wanted {
            lists.push((lang, self.tag_list(Source::TagList(lang))));
        }
        self.send(Event::TagNames(lists));
    }

    /// Tag name list (stored in the cache under appid 0): the cache is used when fresh; fetched when stale or missing, and the old one is used when the fetch fails (rate limit,
    /// network error, server error, a failure within one day). After the first three it is asked for again by itself (see tag_names_retry).
    fn tag_list(&mut self, src: Source) -> Vec<(u32, String)> {
        let now = now_secs();
        let stale = |w: &Self| {
            w.cache
                .body(0, src)
                .ok()
                .flatten()
                .and_then(|b| parse_tag_list(&b).ok())
                .unwrap_or_default()
        };
        let url = source_url(src, 0);
        match self.cache.get(0, src, now) {
            Ok(Cached::Fresh(b)) => return parse_tag_list(&b).unwrap_or_default(),
            Ok(Cached::FailedRecently) => return stale(self),
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => self.report_cache_read(&e),
        }
        // The other list just failed: one request is enough to know.
        if self.http.is_paused(&url) || self.tag_names_retry.is_some() {
            self.tag_names_retry = Some(self.http.now() + NET_RETRY);
            return stale(self);
        }
        let fetched = self.http.get_text(&url);
        self.note_response(&url, &fetched);
        if !is_answer(&fetched) {
            self.tag_names_retry = Some(self.http.now() + NET_RETRY);
        }
        match fetched.and_then(|b| parse_tag_list(&b).map(|t| (b, t))) {
            Ok((body, tags)) => {
                if let Err(e) = self.cache.put_ok(0, src, &body, now) {
                    self.report_cache_write(&e);
                }
                tags
            }
            Err(FetchError::RateLimited) => stale(self),
            Err(e @ FetchError::Network(_)) => {
                self.report(ErrorKind::Network, &e.to_string());
                stale(self)
            }
            // An outage says nothing about the list.
            Err(e @ FetchError::Http(500..)) => {
                self.report_fetch(source_kind(src), e);
                stale(self)
            }
            Err(e) => {
                self.report_fetch(source_kind(src), e);
                if let Err(e) = self.cache.put_failed(0, src, now) {
                    self.report_cache_write(&e);
                }
                stale(self)
            }
        }
    }

    /// Wishlist: the cache from within 1 day is used as it is; fetched when stale or missing. An empty or private one replaces the old list in the cache, so that list
    /// is not brought out again when the next fetch fails, but it is never used here: the next request fetches again, and finds a list that went public. When the fetch fails, old data is kept if there is any (the error goes to the error bar); only without it is the failure reported.
    pub(super) fn fetch_wishlist(
        &mut self,
        steamid64: u64,
    ) -> Result<Option<Vec<WishlistItem>>, ListError> {
        let Ok(accountid) = u32::try_from(steamid64 & 0xFFFF_FFFF) else {
            return Err(ListError::InvalidSteamId);
        };
        let stale = |w: &Self| {
            w.cache
                .body(accountid, Source::Wishlist)
                .ok()
                .flatten()
                .and_then(|b| parse_wishlist(&b).ok().flatten())
        };
        match self.cache.get(accountid, Source::Wishlist, now_secs()) {
            Ok(Cached::Fresh(b)) => {
                if let Ok(Some(items)) = parse_wishlist(&b) {
                    return Ok(Some(items));
                }
            }
            Ok(Cached::FailedRecently) => {
                return stale(self)
                    .map(Some)
                    .ok_or(ListError::WishlistFailedRecently);
            }
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => self.report_cache_read(&e),
        }
        let url = http::wishlist_url(steamid64);
        let fetched = if self.http.is_paused(&url) {
            Err(FetchError::RateLimited)
        } else {
            let f = self.http.get_text(&url);
            self.note_response(&url, &f);
            f
        };
        let error = match fetched.and_then(|b| parse_wishlist(&b).map(|w| (b, w))) {
            Ok((body, Some(items))) => {
                if let Err(e) = self
                    .cache
                    .put_ok(accountid, Source::Wishlist, &body, now_secs())
                {
                    self.report_cache_write(&e);
                }
                return Ok(Some(items));
            }
            Ok((body, None)) => {
                // Kept in place of the last list, so a reader says what the app says; it is not
                // used here, so it is fetched again at once after the profile goes public.
                if let Err(e) = self
                    .cache
                    .put_ok(accountid, Source::Wishlist, &body, now_secs())
                {
                    self.report_cache_write(&e);
                }
                return Ok(None);
            }
            Err(FetchError::RateLimited) => ListError::RateLimited,
            // An outage says nothing about the list either: the next request asks again.
            Err(e @ (FetchError::Network(_) | FetchError::Http(500..))) => ListError::Fetch(e),
            Err(e) => {
                if let Err(err) = self
                    .cache
                    .put_failed(accountid, Source::Wishlist, now_secs())
                {
                    self.report_cache_write(&err);
                }
                ListError::Fetch(e)
            }
        };
        match stale(self) {
            Some(items) => {
                let kind = FetchKind::Wishlist;
                self.report(ErrorKind::Fetch(kind), &kind.failed_kept(error));
                Ok(Some(items))
            }
            None => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::test_rig::{ME, Rig, fx, put};
    use super::super::{Event, Job};
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn owned_games_skips_request_while_api_paused() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route("GetOwnedGames", Reply::status(429));
            let first = r.w.fetch_owned("K", 1);
            assert_eq!(first, Err("API 暫時限流，稍後再試".to_string())); // cjk-ok: zh-TW wording
            let second = r.w.fetch_owned("K", 1);
            assert_eq!(second, Err("API 暫時限流，稍後再試".to_string())); // cjk-ok: zh-TW wording
            assert_eq!(
                r.net.calls_to("GetOwnedGames"),
                1,
                "no more requests while paused"
            );
            assert!(
                r.clock.sleeps.borrow().is_empty(),
                "no sleeping while paused"
            );
        });
    }

    #[test]
    fn owned_games_failures_are_not_an_empty_library() {
        for (reply, want) in [
            (Reply::ok(r#"{"response":{}}"#), ListError::PrivateProfile),
            (Reply::status(401), ListError::InvalidKey),
            (Reply::status(403), ListError::InvalidKey),
        ] {
            let mut r = Rig::new();
            r.net.route("GetOwnedGames", reply);
            r.w.handle(Job::OwnedGames {
                key: "K".into(),
                steamid64: ME,
                key_version: 0,
            });
            let result = Err(want.to_string());
            assert_eq!(
                r.events(),
                [Event::Owned {
                    steamid64: ME,
                    key_version: 0,
                    result
                }]
            );
        }
    }

    #[test]
    fn unreadable_owned_games_keep_the_last_list() {
        for unreadable in [
            r#"{"response":{"game_count":3}}"#,
            r#"{"response":{"game_count":3,"games":{}}}"#,
            r#"{"response":{"error":"x"}}"#,
            r#"{"response":{"game_count":3,"games":[]}}"#,
            r#"{"response":{"game_count":3,"games":[{"id":1},{"id":2},{"id":3}]}}"#,
            r#"{"response":{"games":[{"id":1}]}}"#,
        ] {
            let mut r = Rig::new();
            let good = r#"{"response":{"game_count":1,"games":[{"appid":40}]}}"#;
            put(&r.w.cache, 0, Source::Owned(1), good, now_secs());
            r.net.route("GetOwnedGames", Reply::ok(unreadable));
            assert!(r.w.fetch_owned("K", 1).is_err(), "{unreadable}");
            let kept = r.w.cache.body(0, Source::Owned(1)).unwrap();
            assert_eq!(kept.as_deref(), Some(good), "{unreadable}");
        }
    }

    /// The fake network error text holds the whole URL with the key: the message fetch_owned returns to the UI must not hold the key.
    #[test]
    fn owned_games_network_error_hides_key() {
        let mut r = Rig::new();
        r.net.route("GetOwnedGames", Reply::Network);
        let Err(msg) = r.w.fetch_owned("SECRETKEY", 1) else {
            panic!("expected a network error");
        };
        assert!(msg.contains("connection failed"), "{msg}");
        assert!(!msg.contains("SECRETKEY"), "{msg}");
    }

    fn wishlist_event(r: &Rig) -> Vec<Result<Option<Vec<u32>>, String>> {
        r.events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Wishlist { steamid64, result } => {
                    assert_eq!(steamid64, ME);
                    Some(match result {
                        Ok(list) => Ok(list.map(|v| v.into_iter().map(|i| i.appid).collect())),
                        Err(e) => Err(e.to_string()),
                    })
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wishlist_fetched_once_a_day_without_key() {
        let mut r = Rig::new();
        r.net
            .route("GetWishlist", Reply::ok(fx!("wishlist_ok.json")));
        r.w.handle(Job::Wishlist { steamid64: ME });
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(
            wishlist_event(&r),
            [Ok(Some(vec![400, 620, 70])), Ok(Some(vec![400, 620, 70]))]
        );
        assert_eq!(r.net.calls_to("GetWishlist"), 1, "the cache within 1 day");
        assert!(r.net.calls.borrow().iter().all(|u| !u.contains("key=")));
    }

    #[test]
    fn wishlist_empty_or_private_is_kept_for_readers_and_fetched_again() {
        let mut r = Rig::new();
        put(&r.w.cache, 1, Source::Wishlist, fx!("wishlist_ok.json"), 1);
        r.net
            .route("GetWishlist", Reply::ok(fx!("wishlist_empty.json")));
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(
            r.w.cache.body(1, Source::Wishlist).unwrap().as_deref(),
            Some(fx!("wishlist_empty.json")),
            "replaces the last list, so bnh says it is empty or private"
        );
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(wishlist_event(&r), [Ok(None), Ok(None)]);
        assert_eq!(
            r.net.calls_to("GetWishlist"),
            2,
            "after going public it can be tried again at once"
        );
    }

    #[test]
    fn unreadable_wishlist_keeps_the_last_list() {
        let mut r = Rig::new();
        let good = fx!("wishlist_ok.json");
        put(&r.w.cache, 1, Source::Wishlist, good, 1);
        let unreadable = r#"{"response":{"items":[{"id":1}]}}"#;
        r.net.route("GetWishlist", Reply::ok(unreadable));
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(wishlist_event(&r), [Ok(Some(vec![400, 620, 70]))]);
        let kept = r.w.cache.body(1, Source::Wishlist).unwrap();
        assert_eq!(kept.as_deref(), Some(good));
    }

    #[test]
    fn emptied_wishlist_does_not_come_back_after_failure() {
        let mut r = Rig::new();
        let old = now_secs() - 2 * 86_400;
        put(
            &r.w.cache,
            1,
            Source::Wishlist,
            fx!("wishlist_ok.json"),
            old,
        );
        r.net
            .route("GetWishlist", Reply::ok(fx!("wishlist_empty.json")));
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(wishlist_event(&r), [Ok(None)]);
        r.net.route("GetWishlist", Reply::Network);
        r.w.handle(Job::Wishlist { steamid64: ME });
        let evs = wishlist_event(&r);
        assert!(
            matches!(&evs[..], [Err(_)]),
            "the old list must not appear: {evs:?}"
        );
    }

    #[test]
    fn wishlist_failure_keeps_stale_list_or_reports() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route("GetWishlist", Reply::status(500));
            r.w.handle(Job::Wishlist { steamid64: ME });
            let first = wishlist_event(&r);
            assert!(
                matches!(&first[..], [Err(m)] if m.contains("500")),
                "{first:?}"
            );
            // With old expired data: kept, and the error goes to the error bar.
            let old = now_secs() - 2 * 86_400;
            put(
                &r.w.cache,
                1,
                Source::Wishlist,
                fx!("wishlist_ok.json"),
                old,
            );
            r.w.handle(Job::Wishlist { steamid64: ME });
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "願望清單"), 1); // cjk-ok: zh-TW wording
            assert!(evs.iter().any(|e| matches!(e,
            Event::Wishlist { result: Ok(Some(items)), .. } if items.len() == 3)));
        });
    }

    /// An outage at Steam says nothing about the list: the next request asks again.
    #[test]
    fn wishlist_comes_back_after_a_server_error() {
        for status in [500, 503, 599] {
            let mut r = Rig::new();
            r.net.route("GetWishlist", Reply::status(status));
            r.w.handle(Job::Wishlist { steamid64: ME });
            let evs = wishlist_event(&r);
            let code = status.to_string();
            assert!(matches!(&evs[..], [Err(m)] if m.contains(&code)), "{evs:?}");
            let list = Reply::ok(fx!("wishlist_ok.json"));
            r.net.route("GetWishlist", list);
            r.w.handle(Job::Wishlist { steamid64: ME });
            assert_eq!(wishlist_event(&r), [Ok(Some(vec![400, 620, 70]))]);
        }
    }

    #[test]
    fn wishlist_failure_is_not_retried_for_a_day() {
        let mut r = Rig::new();
        r.net.route("GetWishlist", Reply::status(404));
        r.w.handle(Job::Wishlist { steamid64: ME });
        r.events();
        r.w.handle(Job::Wishlist { steamid64: ME });
        assert_eq!(
            wishlist_event(&r),
            [Err(ListError::WishlistFailedRecently.to_string())]
        );
        assert_eq!(r.net.calls_to("GetWishlist"), 1);
    }

    /// When the tag list fails first at start, it must not swallow the notice that the wishlist keeps its old data.
    #[test]
    fn each_source_has_its_own_error_cooldown() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            let old = now_secs() - 2 * 86_400;
            let list = fx!("wishlist_ok.json");
            put(&r.w.cache, 1, Source::Wishlist, list, old);
            r.net.route("GetTagList", Reply::status(500));
            r.net.route("GetWishlist", Reply::status(500));
            ask(&mut r);
            r.w.handle(Job::Wishlist { steamid64: ME });
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "標籤清單"), 1); // cjk-ok: zh-TW wording
            assert_eq!(Rig::errors_containing(&evs, "願望清單"), 1); // cjk-ok: zh-TW wording
        });
    }

    fn ask(r: &mut Rig) {
        r.w.handle(Job::TagNames(Lang::ZhTw));
        assert!(std::mem::take(&mut r.w.tag_names_wanted));
        r.w.send_tag_names();
    }

    #[test]
    fn tag_lists_fetched_once_then_cached() {
        let mut r = Rig::new();
        r.net.route(
            "language=tchinese",
            Reply::ok(r#"{"response":{"tags":[{"tagid":19,"name":"動作"}]}}"#), // cjk-ok: Steam sample in tchinese
        );
        r.net.route(
            "language=english",
            Reply::ok(r#"{"response":{"tags":[{"tagid":19,"name":"Action"}]}}"#),
        );
        let want = Event::TagNames(vec![
            (Lang::ZhTw, vec![(19, "動作".into())]), // cjk-ok: Steam sample in tchinese
            (Lang::En, vec![(19, "Action".into())]),
        ]);
        ask(&mut r);
        assert_eq!(r.events(), std::slice::from_ref(&want));
        ask(&mut r);
        assert_eq!(r.events(), [want], "the cache within 30 days");
        assert_eq!(
            r.net.calls_to("GetTagList"),
            2,
            "once each for Traditional Chinese and English"
        );
    }

    #[test]
    fn tag_list_failure_uses_old_list_and_waits_a_day() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            let old = r#"{"response":{"tags":[{"tagid":19,"name":"動作"}]}}"#; // cjk-ok: Steam sample in tchinese
            put(
                &r.w.cache,
                0,
                Source::TagList(Lang::ZhTw),
                old,
                now_secs() - 31 * 86_400,
            );
            r.net.route("GetTagList", Reply::status(404));
            ask(&mut r);
            let evs = r.events();
            assert!(evs.contains(&Event::TagNames(vec![
                (Lang::ZhTw, vec![(19, "動作".into())]), // cjk-ok: Steam sample in tchinese
                (Lang::En, vec![])
            ])));
            assert_eq!(Rig::errors_containing(&evs, "標籤清單"), 1); // cjk-ok: zh-TW wording
            ask(&mut r);
            assert_eq!(
                r.net.calls_to("GetTagList"),
                2,
                "not fetched again within a day after a failure"
            );
            assert!(r.w.tag_names_retry.is_none());
        });
    }

    /// A list that a network error, a server error or a rate limit kept back is asked for again: one request at a
    /// time, not before the wait and the pause are over, and no more once it is there.
    #[test]
    fn tag_lists_kept_back_are_asked_for_again() {
        for (reply, wait) in [
            (Reply::Network, NET_RETRY),
            (Reply::status(500), NET_RETRY),
            (Reply::status(599), NET_RETRY),
            (Reply::status(429), Duration::from_secs(60)),
        ] {
            let mut r = Rig::new();
            r.net.route("GetTagList", reply);
            ask(&mut r);
            for n in 1..=2 {
                assert_eq!(r.net.calls_to("GetTagList"), n);
                r.clock.advance(wait - Duration::from_millis(1));
                assert!(!r.w.tag_names_due());
                r.clock.advance(Duration::from_millis(1));
                assert!(r.w.tag_names_due());
                r.w.send_tag_names();
            }
            let tags = r#"{"response":{"tags":[{"tagid":19,"name":"Action"}]}}"#;
            r.net.route("GetTagList", Reply::ok(tags));
            r.clock.advance(wait);
            r.events();
            r.w.send_tag_names();
            let named = |lang| (lang, vec![(19, "Action".to_owned())]);
            let want = Event::TagNames(vec![named(Lang::ZhTw), named(Lang::En)]);
            assert_eq!(r.events(), [want]);
            r.clock.advance(wait);
            assert!(!r.w.tag_names_due());
        }
    }

    /// The host is paused because of another request: nothing is sent, and it is not forgotten.
    #[test]
    fn tag_lists_wait_for_a_pause_that_was_there_before() {
        let mut r = Rig::new();
        r.net.route("GetWishlist", Reply::status(429));
        r.w.handle(Job::Wishlist { steamid64: ME });
        ask(&mut r);
        assert_eq!(r.net.calls_to("GetTagList"), 0);
        r.clock.advance(NET_RETRY);
        assert!(!r.w.tag_names_due(), "still paused");
        r.clock.advance(Duration::from_secs(60));
        assert!(r.w.tag_names_due());
    }

    /// Only the last of several languages is fetched, after what is at hand has been sent.
    #[test]
    fn tag_names_of_the_last_language_are_fetched() {
        let tags =
            |name: &str| format!(r#"{{"response":{{"tags":[{{"tagid":19,"name":"{name}"}}]}}}}"#);
        let list = |name: &str| vec![(19, name.to_owned())];
        let mut r = Rig::new();
        for (lang, name) in [
            (Lang::ZhTw, "動作"), // cjk-ok: Steam sample in tchinese
            (Lang::En, "Action"),
        ] {
            put(
                &r.w.cache,
                0,
                Source::TagList(lang),
                &tags(name),
                now_secs(),
            );
        }
        r.net
            .route("language=japanese", Reply::ok(&tags("アクション"))); // cjk-ok: Steam sample in japanese
        for lang in [Lang::De, Lang::Ja] {
            r.w.handle(Job::TagNames(lang));
        }
        assert_eq!(r.net.calls_to("GetTagList"), 0);
        r.w.send_tag_names();
        let en = (Lang::En, list("Action"));
        let zh = (Lang::ZhTw, list("動作")); // cjk-ok: Steam sample in tchinese
        let ja = (Lang::Ja, list("アクション")); // cjk-ok: Steam sample in japanese
        assert_eq!(
            r.events(),
            [
                Event::TagNames(vec![en.clone(), zh.clone()]),
                Event::TagNames(vec![zh.clone(), ja.clone(), en.clone()]),
            ]
        );
        assert_eq!(r.net.calls_to("GetTagList"), 1, "only Japanese");
        r.w.handle(Job::TagNames(Lang::En));
        r.w.send_tag_names();
        assert_eq!(
            r.events(),
            [Event::TagNames(vec![zh, ja, en])],
            "all from the cache, once"
        );
        assert_eq!(r.net.calls_to("GetTagList"), 1);
    }
}
