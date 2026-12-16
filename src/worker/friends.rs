//! 好友的遊戲庫。

use super::report::{ErrorKind, FetchKind, scrub_key};
use super::{Event, FRIEND_FAILED_RECENTLY_MSG, FriendResult, INVALID_KEY_MSG, Worker, now_secs};
use crate::cache::Cached;
use crate::fetch::FetchError;
use crate::fetch::http;
use crate::fetch::parse::parse_owned_games;

/// 把 GetOwnedGames 的回應轉成好友遊戲庫結果；回應看不懂時為 Err。
fn friend_result(body: &str) -> Result<FriendResult, FetchError> {
    Ok(match parse_owned_games(body)? {
        Some(games) => FriendResult::Owned(games.into_iter().map(|g| g.appid).collect()),
        None => FriendResult::Private,
    })
}

impl Worker {
    /// 抓好友遊戲庫的主機是否因限流暫停中。
    pub(super) fn friend_host_paused(&self) -> bool {
        self.http.is_paused(&http::friend_games_url("", 0))
    }

    /// 快取裡 1 天內的好友遊戲庫（或 1 天內的失敗）；要重抓時為 None。
    pub(super) fn cached_friend(&mut self, accountid: u32) -> Option<FriendResult> {
        match self.cache.get_friend(accountid, now_secs()) {
            Ok(Cached::Fresh(body)) => friend_result(&body).ok(),
            Ok(Cached::FailedRecently) => {
                Some(self.stale_friend(accountid).unwrap_or_else(|| {
                    FriendResult::Failed(FRIEND_FAILED_RECENTLY_MSG.to_string())
                }))
            }
            Ok(Cached::Stale(_) | Cached::Missing) => None,
            Err(e) => {
                self.report(ErrorKind::CacheRead, &format!("讀取快取失敗：{e}"));
                None
            }
        }
    }

    /// 快取裡的舊好友遊戲庫（不論新舊與失敗紀錄）；沒有或看不懂時為 None。
    fn stale_friend(&self, accountid: u32) -> Option<FriendResult> {
        let body = self.cache.friend_body(accountid).ok().flatten()?;
        friend_result(&body).ok()
    }

    /// 抓佇列最前面的好友；被限流就排回隊尾，等暫停結束再試。
    pub(super) fn next_friend(&mut self) {
        let Some(accountid) = self.friends.pop_front() else {
            return;
        };
        match self.fetch_friend(accountid) {
            Some(result) => self.send(Event::FriendGames { accountid, result }),
            None => self.friends.push_back(accountid),
        }
    }

    /// 抓一位好友的遊戲庫並存進快取；限流（含暫停中）時為 None。
    /// 網路錯誤與 key 無效不寫快取；抓不到時，有過期的舊資料就先用舊的。
    fn fetch_friend(&mut self, accountid: u32) -> Option<FriendResult> {
        let url = http::friend_games_url(&self.friend_key, accountid);
        if self.http.is_paused(&url) {
            return None;
        }
        let fetched = self.http.get_text(&url);
        self.note_response(&url, &fetched);
        let fail = |w: &mut Self, e: &FetchError| {
            if let Err(err) = w.cache.put_friend_failed(accountid, now_secs()) {
                w.report(ErrorKind::CacheWrite, &format!("寫入快取失敗：{err}"));
            }
            let msg = scrub_key(&w.friend_key, &e.to_string());
            match w.stale_friend(accountid) {
                // 有舊資料就用舊的，錯誤改放錯誤列提示。
                Some(stale) => {
                    w.report(
                        ErrorKind::Fetch(FetchKind::FriendLibrary),
                        &format!("抓取好友遊戲庫失敗：{msg}"),
                    );
                    stale
                }
                None => FriendResult::Failed(msg),
            }
        };
        Some(
            match fetched.and_then(|body| friend_result(&body).map(|r| (body, r))) {
                Ok((body, result)) => {
                    if let Err(e) = self.cache.put_friend_ok(accountid, &body, now_secs()) {
                        self.report(ErrorKind::CacheWrite, &format!("寫入快取失敗：{e}"));
                    }
                    result
                }
                Err(FetchError::RateLimited) => return None,
                // key 的問題：不記失敗，換了 key 就能重試。
                Err(FetchError::Http(401 | 403)) => match self.stale_friend(accountid) {
                    Some(stale) => {
                        let msg = format!("抓取好友遊戲庫失敗：{INVALID_KEY_MSG}");
                        self.report(ErrorKind::Fetch(FetchKind::FriendLibrary), &msg);
                        stale
                    }
                    None => FriendResult::Failed(INVALID_KEY_MSG.to_string()),
                },
                Err(e @ FetchError::Network(_)) => {
                    let msg = scrub_key(&self.friend_key, &e.to_string());
                    self.report(ErrorKind::Network, &msg);
                    self.stale_friend(accountid)
                        .unwrap_or(FriendResult::Failed(msg))
                }
                Err(e) => fail(self, &e),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::Job;
    use super::super::test_rig::{FRIEND, Rig};
    use super::*;
    use crate::fetch::http::testing::Reply;

    /// 好友 FRIEND 對應的 SteamID64（不是真實帳號）。
    const FRIEND_URL: &str = "steamid=76561197960265839&";
    const FRIEND_GAMES: &str =
        r#"{"response":{"game_count":2,"games":[{"appid":40,"playtime_forever":5},{"appid":60}]}}"#;

    fn friend_events(evs: &[Event]) -> Vec<(u32, FriendResult)> {
        evs.iter()
            .filter_map(|e| match e {
                Event::FriendGames { accountid, result } => Some((*accountid, result.clone())),
                _ => None,
            })
            .collect()
    }

    fn ask_friend(r: &mut Rig) {
        r.w.handle(Job::FriendGames {
            key: "SECRETKEY".into(),
            accountids: vec![FRIEND, FRIEND],
        });
    }

    #[test]
    fn friend_games_fetched_once_then_served_from_cache() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        ask_friend(&mut r);
        assert_eq!(r.w.friends, [FRIEND], "同一位好友只排一次");
        assert!(r.events().is_empty(), "快取沒有：排隊等抓");
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
        assert!(r.net.calls.borrow()[0].contains("skip_unvetted_apps=0"));
        // 1 天內再要：直接用快取，不重抓。
        ask_friend(&mut r);
        assert!(r.w.friends.is_empty());
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
    }

    /// 等著抓的期間換了 key：用新的抓。
    #[test]
    fn friend_games_use_latest_key() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        for key in ["OLDKEY", "NEWKEY"] {
            r.w.handle(Job::FriendGames {
                key: key.into(),
                accountids: vec![FRIEND],
            });
        }
        r.w.next_friend();
        assert_eq!(r.net.calls_to("key=NEWKEY"), 1);
        assert_eq!(r.net.calls_to("key=OLDKEY"), 0);
    }

    #[test]
    fn friend_private_library_is_reported_and_cached() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(r#"{"response":{}}"#));
        ask_friend(&mut r);
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Private)]
        );
        ask_friend(&mut r);
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Private)]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
    }

    #[test]
    fn friend_rate_limit_requeues_without_hammering() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::status(429));
        ask_friend(&mut r);
        r.w.next_friend();
        assert!(
            friend_events(&r.events()).is_empty(),
            "限流不是結果，稍後再試"
        );
        assert_eq!(r.w.friends, [FRIEND]);
        assert!(r.w.friend_host_paused());
        r.w.next_friend();
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1, "暫停中不該再送請求");
        assert!(r.clock.sleeps.borrow().is_empty(), "暫停中不該睡著等");
        // 暫停結束後再抓就成功。
        r.clock.advance(Duration::from_secs(61));
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert!(r.w.friends.is_empty());
    }

    #[test]
    fn friend_server_error_is_failure_not_retried_for_a_day() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::status(500));
        ask_friend(&mut r);
        r.w.next_friend();
        let evs = friend_events(&r.events());
        assert!(matches!(&evs[..], [(FRIEND, FriendResult::Failed(m))] if m.contains("500")));
        ask_friend(&mut r);
        assert_eq!(
            friend_events(&r.events()),
            [(
                FRIEND,
                FriendResult::Failed(FRIEND_FAILED_RECENTLY_MSG.to_string())
            )]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
    }

    #[test]
    fn friend_network_error_hides_key_and_uses_stale_data() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::Network);
        ask_friend(&mut r);
        r.w.next_friend();
        let evs = r.events();
        assert!(matches!(
            &friend_events(&evs)[..],
            [(FRIEND, FriendResult::Failed(_))]
        ));
        assert!(
            !format!("{evs:?}").contains("SECRETKEY"),
            "錯誤訊息不得含 key"
        );
        // 有過期的舊資料：網路錯誤時先用舊的，錯誤列的訊息一樣不含 key。
        r.w.cache.put_friend_ok(FRIEND, FRIEND_GAMES, 0).unwrap();
        ask_friend(&mut r);
        r.w.next_friend();
        let evs = r.events();
        assert_eq!(
            friend_events(&evs),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert!(!format!("{evs:?}").contains("SECRETKEY"), "{evs:?}");
    }

    #[test]
    fn friend_5xx_keeps_stale_library() {
        let mut r = Rig::new();
        r.w.cache.put_friend_ok(FRIEND, FRIEND_GAMES, 0).unwrap(); // 過期的舊資料
        r.net.route(FRIEND_URL, Reply::status(500));
        ask_friend(&mut r);
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
    }

    #[test]
    fn friend_parse_error_keeps_stale_library() {
        let mut r = Rig::new();
        r.w.cache.put_friend_ok(FRIEND, FRIEND_GAMES, 0).unwrap();
        r.net.route(FRIEND_URL, Reply::ok("不是 JSON"));
        ask_friend(&mut r);
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
    }

    #[test]
    fn friend_invalid_key_keeps_stale_library_and_tells_user() {
        for code in [401, 403] {
            let mut r = Rig::new();
            r.w.cache.put_friend_ok(FRIEND, FRIEND_GAMES, 0).unwrap();
            r.net.route(FRIEND_URL, Reply::status(code));
            ask_friend(&mut r);
            r.w.next_friend();
            let evs = r.events();
            assert_eq!(
                friend_events(&evs),
                [(FRIEND, FriendResult::Owned(vec![40, 60]))]
            );
            assert_eq!(Rig::errors_containing(&evs, INVALID_KEY_MSG), 1);
            // 不記失敗：換了 key 馬上能再抓。
            ask_friend(&mut r);
            assert_eq!(r.w.friends, [FRIEND]);
        }
    }

    #[test]
    fn friend_failed_recently_uses_stale_library() {
        let mut r = Rig::new();
        r.w.cache.put_friend_ok(FRIEND, FRIEND_GAMES, 0).unwrap();
        r.w.cache.put_friend_failed(FRIEND, now_secs()).unwrap();
        ask_friend(&mut r);
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
    }

    #[test]
    fn friend_invalid_key_is_failure() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::status(403));
        ask_friend(&mut r);
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Failed(INVALID_KEY_MSG.to_string()))]
        );
    }

    /// 刪除 key 後，限流中排隊的好友與成就都不再用它查，worker 也不留著它。
    #[test]
    fn forgotten_key_is_never_used_again() {
        let mut r = Rig::new();
        r.net.route("https://", Reply::status(429));
        r.w.handle(Job::FriendGames {
            key: "OLDKEY".into(),
            accountids: vec![FRIEND, FRIEND + 1],
        });
        r.w.handle(Job::Achievements {
            key: "OLDKEY".into(),
            accountid: 1,
            appids: vec![10],
            retry: false,
        });
        r.w.next_friend();
        assert_eq!(r.net.calls_to("OLDKEY"), 1);
        r.w.handle(Job::ForgetKey);
        r.clock.advance(Duration::from_secs(61));
        r.w.next_friend();
        r.w.next_achievement();
        assert_eq!(r.net.calls_to("OLDKEY"), 1);
        assert!(r.w.friends.is_empty() && r.w.achievements.is_empty());
        assert!(r.w.friend_key.is_empty());
    }
}
