//! Friends' game libraries.

use std::time::Instant;

use super::report::{ErrorKind, FetchKind, is_answer, scrub_key};
use super::{Event, FriendResult, ListError, Worker, now_secs};
use crate::cache::Cached;
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::{kept_library, library_to_keep, parse_owned_games};

/// The app ids in a GetOwnedGames reply, None when the library is not public; Err when the reply is not understood.
fn library(body: &str) -> Result<Option<Vec<u32>>, FetchError> {
    let games = parse_owned_games(body)?;
    Ok(games.map(|games| games.into_iter().map(|g| g.appid).collect()))
}

impl From<Option<Vec<u32>>> for FriendResult {
    fn from(library: Option<Vec<u32>>) -> Self {
        library.map_or(Self::Private, Self::Owned)
    }
}

impl Worker {
    /// Whether the host for friend game libraries is paused for rate limiting.
    pub(super) fn friend_host_paused(&self) -> bool {
        self.http.is_paused(&http::friend_games_url("", 0))
    }

    /// A friend game library in the cache from within 1 day (or a failure within 1 day); None when it should be fetched again.
    pub(super) fn cached_friend(&mut self, accountid: u32) -> Option<FriendResult> {
        match self.cache.get_friend(accountid, now_secs()) {
            Ok(Cached::Fresh(body)) => kept_library(&body).ok().map(Into::into),
            Ok(Cached::FailedRecently) => Some(self.stale_friend(accountid).unwrap_or_else(|| {
                FriendResult::Failed(ListError::FriendFailedRecently.to_string())
            })),
            Ok(Cached::Stale(_) | Cached::Missing) => None,
            Err(e) => {
                self.report_cache_read(&e);
                None
            }
        }
    }

    /// The old friend game library in the cache (whatever its age and failure records); None when missing or not understood.
    fn stale_friend(&self, accountid: u32) -> Option<FriendResult> {
        let body = self.cache.friend_body(accountid).ok().flatten()?;
        kept_library(&body).ok().map(Into::into)
    }

    /// What to show of a friend whose library cannot be asked for: the old one if there is any.
    fn unreachable_friend(&self, accountid: u32, msg: &str) -> FriendResult {
        self.stale_friend(accountid)
            .unwrap_or_else(|| FriendResult::Failed(msg.to_owned()))
    }

    pub(super) fn send_friend(&self, accountid: u32, result: FriendResult) {
        self.send(Event::FriendGames {
            accountid,
            key_version: self.friend_key_version,
            result,
        });
    }

    /// The same for one that was asked for: with old data the error goes to the error bar.
    fn failed_friend(&mut self, accountid: u32, msg: String) -> FriendResult {
        let Some(stale) = self.stale_friend(accountid) else {
            return FriendResult::Failed(msg);
        };
        self.report_fetch(FetchKind::FriendLibrary, msg);
        stale
    }

    /// The friends still in the queue get their answer now, without a request; the next job asks again.
    fn answer_other_friends(&mut self, msg: &str) {
        for accountid in std::mem::take(&mut self.friends) {
            let result = self.unreachable_friend(accountid, msg);
            self.send_friend(accountid, result);
        }
    }

    /// Fetches the first friend in the queue; when rate limited, puts it back at the end to try again after the pause.
    /// Once the key was replaced nobody is asked for with it: whoever is still wanted comes with the job for the new one.
    pub(super) fn next_friend(&mut self) {
        if self.outdated(self.friend_key_version) {
            self.friends.clear();
            return;
        }
        let Some(accountid) = self.friends.pop_front() else {
            return;
        };
        match self.fetch_friend(accountid) {
            Some(result) => self.send_friend(accountid, result),
            None => self.friends.push_back(accountid),
        }
    }

    /// Fetches one friend's game library and stores it in the cache; None when rate limited (including while paused), or when the key was replaced meanwhile.
    /// Network errors, server errors and an invalid key are not written to the cache; when the fetch fails, old expired data is used for now if there is any.
    /// A network error, a refused key (401), or server errors for friends in a row, answer for all friends still in the queue.
    fn fetch_friend(&mut self, accountid: u32) -> Option<FriendResult> {
        let url = http::friend_games_url(&self.friend_key, accountid);
        if self.http.is_paused(&url) {
            return None;
        }
        let fetched = self.http.get_text(&url);
        self.note_response(&url, &fetched);
        // An answer to a key that was replaced says nothing about the friends still in the queue.
        if self.outdated(self.friend_key_version) {
            return None;
        }
        if is_answer(&fetched) {
            self.friend_errors.end();
        }
        Some(match fetched.and_then(|body| library(&body)) {
            Ok(library) => {
                let body = library_to_keep(library.as_deref());
                if !self.keep_of_friends(self.friend_key_version, |c| {
                    c.put_friend_ok(accountid, &body, now_secs())
                }) {
                    return None;
                }
                library.into()
            }
            Err(FetchError::RateLimited) => return None,
            // A key problem: no failure is recorded, so it can be fetched again with another key.
            Err(FetchError::Http(code @ (401 | 403))) => {
                let msg = ListError::InvalidKey.to_string();
                // 401 is about the key, and so the answer for all. Whether 403 can be about one friend alone is not known.
                if code == 401 {
                    self.answer_other_friends(&msg);
                }
                self.failed_friend(accountid, msg)
            }
            Err(e @ FetchError::Network(_)) => {
                // Not recorded in net_failed: that is for the store data queue.
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                let msg = scrub_key(&self.friend_key, &e.to_string());
                self.report(ErrorKind::Network, &msg);
                // The others would each wait for the timeout as well, and all other work with them.
                self.answer_other_friends(&msg);
                self.unreachable_friend(accountid, &msg)
            }
            // No failure is recorded: it may be an outage, which says nothing about the friend.
            Err(e @ FetchError::Http(500..)) => {
                let msg = scrub_key(&self.friend_key, &e.to_string());
                if self.friend_errors.add(accountid).is_some() {
                    self.answer_other_friends(&msg);
                }
                self.failed_friend(accountid, msg)
            }
            Err(e) => {
                if !self.keep_of_friends(self.friend_key_version, |c| {
                    c.put_friend_failed(accountid, now_secs())
                }) {
                    return None;
                }
                let msg = scrub_key(&self.friend_key, &e.to_string());
                self.failed_friend(accountid, msg)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::i18n::Lang;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::super::Job;
    use super::super::test_rig::{FRIEND, Rig};
    use super::*;
    use crate::fetch::http::testing::Reply;

    /// The SteamID64 of the friend FRIEND (not a real account).
    const FRIEND_URL: &str = "steamid=76561197960265839&";
    const FRIEND_GAMES: &str =
        r#"{"response":{"game_count":2,"games":[{"appid":40,"playtime_forever":5},{"appid":60}]}}"#;
    /// What the cache keeps of it.
    const KEPT_GAMES: &str = "[40,60]";

    fn friend_events(evs: &[Event]) -> Vec<(u32, FriendResult)> {
        evs.iter()
            .filter_map(|e| match e {
                Event::FriendGames {
                    accountid, result, ..
                } => Some((*accountid, result.clone())),
                _ => None,
            })
            .collect()
    }

    fn ask_friend(r: &mut Rig) {
        r.w.handle(Job::FriendGames {
            key_version: 0,
            key: "SECRETKEY".into(),
            accountids: vec![FRIEND, FRIEND],
        });
    }

    #[test]
    fn friend_games_fetched_once_then_served_from_cache() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        ask_friend(&mut r);
        assert_eq!(r.w.friends, [FRIEND], "the same friend is queued only once");
        assert!(
            r.events().is_empty(),
            "not in the cache: queued for fetching"
        );
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
        assert!(r.net.calls.borrow()[0].contains("skip_unvetted_apps=0"));
        // Asked again within 1 day: the cache is used, no refetch.
        ask_friend(&mut r);
        assert!(r.w.friends.is_empty());
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
    }

    /// The key changes while waiting to fetch: the new one is used.
    #[test]
    fn friend_games_use_latest_key() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        for key in ["OLDKEY", "NEWKEY"] {
            r.w.handle(Job::FriendGames {
                key_version: 0,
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
            "rate limiting is not a result; try again later"
        );
        assert_eq!(r.w.friends, [FRIEND]);
        assert!(r.w.friend_host_paused());
        r.w.next_friend();
        assert_eq!(
            r.net.calls_to("GetOwnedGames"),
            1,
            "no more requests while paused"
        );
        assert!(
            r.clock.sleeps.borrow().is_empty(),
            "no sleeping while paused"
        );
        // After the pause, fetching again succeeds.
        r.clock.advance(Duration::from_secs(61));
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        r.w.next_friend();
        assert_eq!(
            friend_events(&r.events()),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert!(r.w.friends.is_empty());
    }

    /// During an outage at Steam a few friends are asked, and all get their answer; nothing is noted,
    /// so the next job asks for all of them.
    #[test]
    fn friends_come_back_after_a_server_error() {
        for status in [500, 503, 599] {
            let mut r = Rig::new();
            r.net.route("GetOwnedGames", Reply::status(status));
            let ids: Vec<u32> = (FRIEND..FRIEND + 20).collect();
            let evs = ask_all(&mut r, &ids);
            assert_eq!(r.net.calls_to("GetOwnedGames"), 3);
            let results = friend_events(&evs);
            assert_eq!(results.len(), ids.len());
            let code = status.to_string();
            for (id, result) in results {
                assert!(
                    matches!(&result, FriendResult::Failed(m) if m.contains(&code)),
                    "{id}: {result:?}"
                );
            }
            r.net.route("GetOwnedGames", Reply::ok(FRIEND_GAMES));
            let evs = ask_all(&mut r, &ids);
            assert_eq!(r.net.calls_to("GetOwnedGames"), 3 + ids.len());
            let owned = |id: &u32| (*id, FriendResult::Owned(vec![40, 60]));
            assert_eq!(
                friend_events(&evs),
                ids.iter().map(owned).collect::<Vec<_>>()
            );
        }
    }

    /// A server error for single friends does not keep the others from being asked, neither in one
    /// job nor over several.
    #[test]
    fn server_errors_for_single_friends_do_not_stop_the_rest() {
        let mut r = Rig::new();
        r.net.route("GetOwnedGames", Reply::ok(FRIEND_GAMES));
        let url = |id: u32| format!("steamid={}&", http::STEAMID64_BASE + u64::from(id));
        for id in [1, 2, 4, 5] {
            r.net.route(&url(id), Reply::status(500));
        }
        ask_all(&mut r, &[1, 2, 3, 4, 5]);
        assert_eq!(r.net.calls_to("GetOwnedGames"), 5);
        ask_all(&mut r, &[1, 2]);
        ask_all(&mut r, &[4, 6]);
        assert_eq!(r.net.calls_to(&url(6)), 1);
    }

    /// Asks for these friends until each has its answer.
    fn ask_all(r: &mut Rig, ids: &[u32]) -> Vec<Event> {
        r.w.handle(Job::FriendGames {
            key_version: 0,
            key: "SECRETKEY".into(),
            accountids: ids.to_vec(),
        });
        while !r.w.friends.is_empty() {
            r.w.next_friend();
        }
        r.events()
    }

    #[test]
    fn friend_http_error_is_failure_not_retried_for_a_day() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::status(404));
        ask_friend(&mut r);
        r.w.next_friend();
        let evs = friend_events(&r.events());
        assert!(matches!(&evs[..], [(FRIEND, FriendResult::Failed(m))] if m.contains("404")));
        ask_friend(&mut r);
        assert_eq!(
            friend_events(&r.events()),
            [(
                FRIEND,
                FriendResult::Failed(ListError::FriendFailedRecently.to_string())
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
            "the error message must not hold the key"
        );
        // With old expired data: on a network error the old data is used first, and the error bar message holds no key either.
        r.w.cache.put_friend_ok(FRIEND, KEPT_GAMES, 0).unwrap();
        ask_friend(&mut r);
        r.w.next_friend();
        let evs = r.events();
        assert_eq!(
            friend_events(&evs),
            [(FRIEND, FriendResult::Owned(vec![40, 60]))]
        );
        assert!(!format!("{evs:?}").contains("SECRETKEY"), "{evs:?}");
    }

    /// Each request may hang until its timeout, and the friends come before all other work.
    #[test]
    fn unreachable_host_is_asked_for_one_friend_only() {
        let mut r = Rig::new();
        r.net.route("https://", Reply::Network);
        r.w.cache.put_friend_ok(FRIEND + 5, KEPT_GAMES, 0).unwrap();
        let ids: Vec<u32> = (FRIEND..FRIEND + 20).collect();
        let ask = |r: &mut Rig| ask_all(r, &ids);
        let before = r.w.net_tried;
        let evs = ask(&mut r);
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
        let mut results = friend_events(&evs);
        results.sort_unstable_by_key(|(id, _)| *id);
        assert_eq!(results.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ids);
        for (id, result) in results {
            if id == FRIEND + 5 {
                assert_eq!(result, FriendResult::Owned(vec![40, 60]), "the old library");
            } else {
                assert!(
                    matches!(&result, FriendResult::Failed(m) if m.contains("Network error")),
                    "{result:?}"
                );
            }
        }
        assert_eq!(Rig::errors_containing(&evs, "Network error"), 1);
        assert!(!format!("{evs:?}").contains("SECRETKEY"), "{evs:?}");
        // The other work of the host waits for the probe too.
        assert!(r.w.net_tried > before, "the probe waits from now");
        r.w.process(1);
        assert_eq!(r.net.calls_to("GetItems"), 0);
        // Not recorded as failures: the next job asks again.
        ask(&mut r);
        assert_eq!(r.net.calls_to("GetOwnedGames"), 2);
    }

    #[test]
    fn friend_5xx_keeps_stale_library() {
        let mut r = Rig::new();
        r.w.cache.put_friend_ok(FRIEND, KEPT_GAMES, 0).unwrap(); // old expired data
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
        r.w.cache.put_friend_ok(FRIEND, KEPT_GAMES, 0).unwrap();
        r.net.route(FRIEND_URL, Reply::ok("not JSON"));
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
            r.w.cache.put_friend_ok(FRIEND, KEPT_GAMES, 0).unwrap();
            r.net.route(FRIEND_URL, Reply::status(code));
            ask_friend(&mut r);
            r.w.next_friend();
            let evs = r.events();
            assert_eq!(
                friend_events(&evs),
                [(FRIEND, FriendResult::Owned(vec![40, 60]))]
            );
            assert_eq!(
                Rig::errors_containing(&evs, &ListError::InvalidKey.to_string()),
                1
            );
            // No failure is recorded: it can be fetched again at once with another key.
            ask_friend(&mut r);
            assert_eq!(r.w.friends, [FRIEND]);
        }
    }

    /// Steam refuses the key, whoever is asked for: the answer is the same for all friends.
    #[test]
    fn a_refused_key_is_asked_with_once() {
        let mut r = Rig::new();
        r.net.route("GetOwnedGames", Reply::status(401));
        r.w.cache.put_friend_ok(FRIEND + 5, KEPT_GAMES, 0).unwrap();
        let ids: Vec<u32> = (FRIEND..FRIEND + 20).collect();
        for calls in 1..=2 {
            let evs = ask_all(&mut r, &ids);
            assert_eq!(r.net.calls_to("GetOwnedGames"), calls, "once in each job");
            let mut results = friend_events(&evs);
            results.sort_unstable_by_key(|(id, _)| *id);
            let want = |&id: &u32| {
                let result = if id == FRIEND + 5 {
                    FriendResult::Owned(vec![40, 60])
                } else {
                    FriendResult::Failed(ListError::InvalidKey.to_string())
                };
                (id, result)
            };
            assert_eq!(results, ids.iter().map(want).collect::<Vec<_>>());
        }
    }

    /// The key was replaced after the job was sent: nothing is asked with the old one, and the
    /// answers say which key they are for.
    #[test]
    fn a_job_with_an_outdated_key_is_dropped() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::ok(FRIEND_GAMES));
        r.w.key_version
            .store(3, std::sync::atomic::Ordering::Relaxed);
        let job = |key_version| Job::FriendGames {
            key: "K".into(),
            key_version,
            accountids: vec![FRIEND],
        };
        r.w.handle(job(2));
        assert!(r.w.friends.is_empty() && r.w.friend_key.is_empty());
        for _ in 0..2 {
            // Fetched, then from the cache.
            r.w.handle(job(3));
            r.w.next_friend();
            let want = Event::FriendGames {
                accountid: FRIEND,
                key_version: 3,
                result: FriendResult::Owned(vec![40, 60]),
            };
            assert_eq!(r.events(), [want]);
        }
        assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
    }

    fn ask_with(r: &mut Rig, key: &str, key_version: u64) {
        r.w.handle(Job::FriendGames {
            key_version,
            key: key.into(),
            accountids: vec![FRIEND],
        });
    }

    /// How much somebody plays is not needed, so it is not kept.
    #[test]
    fn only_the_app_ids_of_a_library_are_kept() {
        for (reply, kept) in [(FRIEND_GAMES, KEPT_GAMES), (r#"{"response":{}}"#, "null")] {
            let mut r = Rig::new();
            r.net.route(FRIEND_URL, Reply::ok(reply));
            ask_friend(&mut r);
            r.w.next_friend();
            assert_eq!(r.w.cache.friend_body(FRIEND).unwrap().unwrap(), kept);
        }
    }

    /// What Steam shows of a library may depend on whose key asks.
    #[test]
    fn a_library_is_asked_for_again_with_another_key() {
        for first in [
            Reply::ok(r#"{"response":{}}"#),
            Reply::ok(FRIEND_GAMES),
            Reply::status(400),
            Reply::status(404),
        ] {
            let mut r = Rig::new();
            r.net.route(FRIEND_URL, first);
            ask_with(&mut r, "OLDKEY", 0);
            r.w.next_friend();
            r.events();
            r.w.key_version.store(1, Ordering::Relaxed);
            r.w.handle(Job::ForgetKey);
            assert_eq!(r.w.cache.friend_body(FRIEND).unwrap(), None);
            let games = r#"{"response":{"games":[{"appid":70}]}}"#;
            r.net.route(FRIEND_URL, Reply::ok(games));
            ask_with(&mut r, "NEWKEY", 1);
            r.w.next_friend();
            assert_eq!(r.net.calls_to("NEWKEY"), 1);
            assert_eq!(
                friend_events(&r.events()),
                [(FRIEND, FriendResult::Owned(vec![70]))]
            );
        }
    }

    /// A friend who waits for the end of a pause while the key is replaced, and whom nobody asks
    /// for with the new one.
    #[test]
    fn a_waiting_friend_is_not_asked_for_with_a_replaced_key() {
        let mut r = Rig::new();
        r.net.route(FRIEND_URL, Reply::status(429));
        ask_with(&mut r, "OLDKEY", 0);
        r.w.next_friend();
        assert_eq!(r.w.friends, [FRIEND]);
        r.w.key_version.store(1, Ordering::Relaxed);
        r.clock.advance(Duration::from_secs(61));
        r.w.next_friend();
        assert_eq!(r.net.calls_to("OLDKEY"), 1);
        assert!(r.w.friends.is_empty() && r.events().is_empty());
    }

    /// The App emptied the cache for the new key: neither a library nor a failure comes back to it.
    #[test]
    fn an_answer_to_a_key_replaced_meanwhile_is_not_kept() {
        for reply in [Reply::ok(FRIEND_GAMES), Reply::status(404), Reply::Network] {
            let mut r = Rig::new();
            r.net.route(FRIEND_URL, reply);
            let version = r.w.key_version.clone();
            r.net.during(move |_| version.store(1, Ordering::Relaxed));
            ask_with(&mut r, "OLDKEY", 0);
            r.w.next_friend();
            let kept = r.w.cache.get_friend(FRIEND, now_secs()).unwrap();
            assert_eq!(kept, Cached::Missing);
            assert!(r.events().is_empty());
            ask_with(&mut r, "NEWKEY", 1);
            r.w.next_friend();
            assert_eq!(r.net.calls_to("NEWKEY"), 1);
        }
    }

    /// The key is replaced after the worker's last look at its version, just before the write.
    #[test]
    fn an_answer_to_a_key_replaced_before_the_write_is_not_kept() {
        for reply in [Reply::ok(FRIEND_GAMES), Reply::status(404)] {
            let mut r = Rig::with_key_replaced_before_the_write();
            r.net.route(FRIEND_URL, reply);
            ask_with(&mut r, "OLDKEY", 0);
            r.w.next_friend();
            assert!(r.w.outdated(0), "replaced");
            let kept = r.w.cache.get_friend(FRIEND, now_secs()).unwrap();
            assert_eq!(kept, Cached::Missing);
            assert!(r.events().is_empty());
            ask_with(&mut r, "NEWKEY", 1);
            r.w.next_friend();
            assert_eq!(r.net.calls_to("NEWKEY"), 1);
        }
    }

    #[test]
    fn friend_failed_recently_uses_stale_library() {
        let mut r = Rig::new();
        r.w.cache.put_friend_ok(FRIEND, KEPT_GAMES, 0).unwrap();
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
            [(
                FRIEND,
                FriendResult::Failed(ListError::InvalidKey.to_string())
            )]
        );
    }

    /// After the key is deleted, friends and achievements queued during rate limiting are no longer asked with it, and the worker does not keep it.
    #[test]
    fn forgotten_key_is_never_used_again() {
        let mut r = Rig::new();
        r.net.route("https://", Reply::status(429));
        r.w.handle(Job::FriendGames {
            key_version: 0,
            key: "OLDKEY".into(),
            accountids: vec![FRIEND, FRIEND + 1],
        });
        r.w.handle(Job::Achievements {
            key: "OLDKEY".into(),
            accountid: 1,
            lang: Lang::ZhTw,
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
