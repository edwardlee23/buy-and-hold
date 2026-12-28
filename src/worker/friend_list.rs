//! The friend list of an account, for the menu of the filter by friends: who is on it (GetFriendList)
//! and their names (GetPlayerSummaries). Asked for only when the user opens that menu, and kept for a day.

use std::sync::atomic::Ordering;

use super::report::scrub_key;
use super::{ListError, Worker, now_secs};
use crate::cache::{Cache, Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http;
use crate::fetch::parse::{
    Friend, friends_to_keep, kept_friends, parse_friend_list, parse_player_names,
};

impl Worker {
    /// The friends of the account; None when the key was replaced or deleted since the job was sent.
    /// No failure is noted: this runs only when the user opens the menu, and may work the next time.
    pub(super) fn friend_list(
        &mut self,
        key: &str,
        key_version: u64,
        accountid: u32,
    ) -> Option<Result<Vec<Friend>, ListError>> {
        let src = Source::Friends(accountid);
        if self.outdated(key_version) {
            return None;
        }
        match self.cache.get(0, src, now_secs()) {
            Ok(Cached::Fresh(body)) => {
                if let Ok(friends) = kept_friends(&body) {
                    return Some(Ok(friends));
                }
            }
            Ok(_) => {}
            Err(e) => self.report_cache_read(&e),
        }
        let fetched = self.fetch_friend_list(key, key_version, accountid);
        if self.outdated(key_version) {
            return None;
        }
        if let Ok(friends) = &fetched {
            let body = friends_to_keep(friends);
            if !self.keep_of_friends(key_version, |c| c.put_ok(0, src, &body, now_secs())) {
                return None;
            }
        }
        Some(fetched)
    }

    /// Writes to the cache what the key of this version fetched about friends; false when the key
    /// was replaced or deleted, also at the last moment: what the App deleted then must not come back.
    /// A write that fails is reported.
    pub(super) fn keep_of_friends(
        &mut self,
        key_version: u64,
        write: impl FnOnce(&Cache) -> rusqlite::Result<()>,
    ) -> bool {
        let kept = self.cache.write_if(|| !self.outdated(key_version), write);
        kept.unwrap_or_else(|e| {
            self.report_cache_write(&e);
            true
        })
    }

    pub(super) fn outdated(&self, key_version: u64) -> bool {
        key_version != self.key_version.load(Ordering::Relaxed)
    }

    fn fetch_friend_list(
        &mut self,
        key: &str,
        key_version: u64,
        accountid: u32,
    ) -> Result<Vec<Friend>, ListError> {
        let url = http::friend_list_url(key, accountid);
        let ids = self.ask_about_friends(key, &url, parse_friend_list)?;
        let mut friends = Vec::with_capacity(ids.len());
        for ids in ids.chunks(http::MAX_SUMMARIES) {
            // Up to 20 requests, one a second: the rest is of no use without the key.
            if self.outdated(key_version) {
                break;
            }
            let url = http::player_summaries_url(key, ids);
            let mut names = self.ask_about_friends(key, &url, parse_player_names)?;
            friends.extend(ids.iter().map(|&id| Friend {
                id,
                name: names.remove(&id).unwrap_or_default(),
            }));
        }
        Ok(friends)
    }

    fn ask_about_friends<T>(
        &mut self,
        key: &str,
        url: &str,
        parse: impl Fn(&str) -> Result<T, FetchError>,
    ) -> Result<T, ListError> {
        // As for the owned games: other hosts would wait for the end of the pause too.
        if self.http.is_paused(url) {
            return Err(ListError::RateLimited);
        }
        let fetched = self.http.get_text(url);
        self.note_response(url, &fetched);
        fetched.and_then(|body| parse(&body)).map_err(|e| match e {
            FetchError::RateLimited => ListError::RateLimited,
            // Steam answers the same for a list that is not public and for a wrong key.
            FetchError::Http(401 | 403) => ListError::FriendListRefused,
            FetchError::Network(e) => ListError::Fetch(FetchError::Network(scrub_key(key, &e))),
            e => ListError::Fetch(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::super::test_rig::{FRIEND, ME, Rig};
    use super::super::{Event, Job};
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::{Lang, with_lang};

    /// The account of ME.
    const ACCOUNT: u32 = 1;

    fn steamid(accountid: u32) -> String {
        (http::STEAMID64_BASE + u64::from(accountid)).to_string()
    }

    fn list_of(ids: impl IntoIterator<Item = u32>) -> Reply {
        let friends: Vec<_> = (ids.into_iter())
            .map(|id| serde_json::json!({"steamid": steamid(id), "relationship": "friend"}))
            .collect();
        Reply::ok(&serde_json::json!({"friendslist": {"friends": friends}}).to_string())
    }

    /// As Steam answers, with more than the app needs.
    fn names_of(names: &[(u32, &str)]) -> Reply {
        let players: Vec<_> = (names.iter())
            .map(|(id, name)| {
                serde_json::json!({"steamid": steamid(*id), "personaname": name,
                    "realname": "Real Name", "loccountrycode": "XX", "avatar": "https://a.invalid/x"})
            })
            .collect();
        Reply::ok(&serde_json::json!({"response": {"players": players}}).to_string())
    }

    fn ask(r: &mut Rig) -> Vec<Event> {
        r.w.handle(Job::FriendList {
            key: "SECRETKEY".into(),
            key_version: 0,
            accountid: ACCOUNT,
        });
        r.events()
    }

    fn friend(id: u32, name: &str) -> Friend {
        Friend {
            id,
            name: name.into(),
        }
    }

    /// The only event is the answer.
    fn answer(events: &[Event]) -> &Result<Vec<Friend>, ListError> {
        match events {
            [
                Event::FriendList {
                    accountid: ACCOUNT,
                    key_version: 0,
                    result,
                },
            ] => result,
            other => panic!("expected one friend list, got {other:?}"),
        }
    }

    #[test]
    fn the_list_is_fetched_once_a_day_and_only_ids_and_names_are_kept() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([FRIEND, 222]));
        r.net.route(
            "GetPlayerSummaries",
            names_of(&[(FRIEND, "Ada\u{202e}\u{7}")]),
        );
        let want = [friend(FRIEND, "Ada"), friend(222, "")];
        assert_eq!(answer(&ask(&mut r)).as_deref(), Ok(&want[..]));
        assert_eq!(r.net.calls_to(&format!("steamid={ME}&")), 1);
        let body = r.w.cache.body(0, Source::Friends(ACCOUNT)).unwrap();
        assert_eq!(
            body.as_deref(),
            Some(r#"[{"id":111,"name":"Ada"},{"id":222,"name":""}]"#)
        );
        assert_eq!(answer(&ask(&mut r)).as_deref(), Ok(&want[..]));
        assert_eq!(r.net.calls.borrow().len(), 2, "the rest is from the cache");
        r.w.cache.age_for_test(Source::Friends(ACCOUNT), 86_400);
        assert!(answer(&ask(&mut r)).is_ok());
        assert_eq!(r.net.calls.borrow().len(), 4, "asked again after a day");
        assert_eq!(r.net.calls_to("GetOwnedGames"), 0, "no friend's library");
    }

    #[test]
    fn an_account_without_friends_needs_no_names() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([]));
        assert_eq!(answer(&ask(&mut r)).as_deref(), Ok(&[][..]));
        assert_eq!(r.net.calls.borrow().len(), 1);
    }

    /// Steam takes at most 100 ids per request.
    #[test]
    fn names_are_asked_for_in_batches_of_100() {
        for (friends, requests) in [(99, 1), (100, 1), (101, 2), (250, 3)] {
            let mut r = Rig::new();
            r.net.route("GetFriendList", list_of(1..=friends));
            r.net
                .route("GetPlayerSummaries", names_of(&[(friends, "Last")]));
            let events = ask(&mut r);
            let list = answer(&events).as_ref().unwrap();
            assert_eq!(list.last(), Some(&friend(friends, "Last")));
            assert_eq!(r.net.calls_to("GetPlayerSummaries"), requests);
            for url in r.net.calls.borrow().iter().skip(1) {
                let ids = url.split_once("steamids=").unwrap().1;
                assert!(ids.split(',').count() <= 100, "{url}");
            }
        }
    }

    /// HTTP 401 is a list that is not public, or a key that is wrong: the key is not said to be the
    /// reason, nothing is noted, and the other requests go on.
    #[test]
    fn a_private_list_is_no_wrong_key_and_stops_nothing() {
        for status in [401, 403] {
            let mut r = Rig::new();
            r.net.route("GetFriendList", Reply::status(status));
            r.net.route(
                "GetOwnedGames",
                Reply::ok(r#"{"response":{"game_count":1,"games":[{"appid":40}]}}"#),
            );
            r.w.handle(Job::FriendGames {
                key: "SECRETKEY".into(),
                key_version: 0,
                accountids: vec![FRIEND],
            });
            let events = ask(&mut r);
            assert_eq!(answer(&events), &Err(ListError::FriendListRefused));
            assert_ne!(
                ListError::FriendListRefused.to_string(),
                ListError::InvalidKey.to_string()
            );
            assert_eq!(r.w.friends, [FRIEND], "still to be asked");
            r.w.next_friend();
            assert_eq!(r.net.calls_to("GetOwnedGames"), 1);
            r.events();
            // The list can go public at any time.
            r.net.route("GetFriendList", list_of([]));
            assert!(answer(&ask(&mut r)).is_ok());
        }
    }

    /// Neither the key nor an id nor a name is in the message of any failure, and a failure is
    /// not noted: the next time the user opens the menu it is asked again.
    #[test]
    fn failures_tell_no_secret_and_are_asked_again() {
        with_lang(Lang::En, || {
            for (route, reply) in [
                ("GetFriendList", Reply::Network),
                ("GetFriendList", Reply::status(500)),
                ("GetFriendList", Reply::ok("Ada of nowhere")),
                ("GetPlayerSummaries", Reply::Network),
                ("GetPlayerSummaries", Reply::status(503)),
                ("GetPlayerSummaries", Reply::ok(r#"{"name":"Ada"}"#)),
                ("GetPlayerSummaries", Reply::status(403)),
            ] {
                let mut r = Rig::new();
                r.net.route("GetFriendList", list_of([FRIEND]));
                r.net
                    .route("GetPlayerSummaries", names_of(&[(FRIEND, "Ada")]));
                r.net.route(route, reply);
                let events = ask(&mut r);
                let error = answer(&events).as_ref().unwrap_err().to_string();
                for secret in ["SECRETKEY", "Ada", "111", "7656119"] {
                    assert!(!error.contains(secret), "{route}: {error}");
                }
                assert_eq!(r.w.cache.body(0, Source::Friends(ACCOUNT)).unwrap(), None);
                r.net.route("GetFriendList", list_of([FRIEND]));
                r.net
                    .route("GetPlayerSummaries", names_of(&[(FRIEND, "Ada")]));
                assert_eq!(
                    answer(&ask(&mut r)).as_deref(),
                    Ok(&[friend(FRIEND, "Ada")][..])
                );
            }
        });
    }

    #[test]
    fn nothing_is_asked_while_the_host_is_paused() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", Reply::status(429));
        for _ in 0..2 {
            assert_eq!(answer(&ask(&mut r)), &Err(ListError::RateLimited));
        }
        assert_eq!(r.net.calls.borrow().len(), 1);
        assert!(r.clock.sleeps.borrow().is_empty(), "no waiting");
        r.clock.advance(Duration::from_secs(61));
        r.net.route("GetFriendList", list_of([]));
        assert!(answer(&ask(&mut r)).is_ok());
    }

    /// The key was replaced or deleted since: no request with the old one.
    #[test]
    fn an_outdated_job_is_dropped() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([]));
        r.w.key_version.store(3, Ordering::Relaxed);
        assert!(ask(&mut r).is_empty());
        assert!(r.net.calls.borrow().is_empty());
    }

    /// The key was replaced or deleted during a request: no names are asked for after it, and
    /// nothing comes back to the cache, which the App emptied.
    #[test]
    fn a_key_replaced_meanwhile_stops_the_list() {
        for (during, names) in [("GetFriendList", 0), ("GetPlayerSummaries", 1)] {
            let mut r = Rig::new();
            r.net.route("GetFriendList", list_of(1..=250));
            r.net
                .route("GetPlayerSummaries", names_of(&[(FRIEND, "Ada")]));
            let version = r.w.key_version.clone();
            r.net.during(move |url| {
                if url.contains(during) {
                    version.store(1, Ordering::Relaxed);
                }
            });
            assert!(ask(&mut r).is_empty(), "{during}");
            assert_eq!(r.net.calls_to("GetPlayerSummaries"), names, "{during}");
            let kept = r.w.cache.body(0, Source::Friends(ACCOUNT)).unwrap();
            assert_eq!(kept, None, "{during}");
        }
    }

    /// The key is replaced after the worker's last look at its version, just before the write.
    #[test]
    fn a_list_for_a_key_replaced_before_the_write_is_not_kept() {
        let mut r = Rig::with_key_replaced_before_the_write();
        r.net.route("GetFriendList", list_of([]));
        assert!(ask(&mut r).is_empty());
        assert!(r.w.outdated(0), "replaced");
        let kept = r.w.cache.body(0, Source::Friends(ACCOUNT)).unwrap();
        assert_eq!(kept, None);
    }

    /// Deleting the key also deletes a list that came in the meantime.
    #[test]
    fn forgetting_the_key_deletes_the_list() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([]));
        ask(&mut r);
        r.w.handle(Job::ForgetKey);
        assert_eq!(r.w.cache.body(0, Source::Friends(ACCOUNT)).unwrap(), None);
    }

    /// A cache that cannot be read or written is reported, and the list is still there.
    #[test]
    fn a_broken_cache_does_not_hide_the_list() {
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([FRIEND]));
        r.net
            .route("GetPlayerSummaries", names_of(&[(FRIEND, "Ada")]));
        r.w.cache.fail_reads_for_test();
        let events = ask(&mut r);
        assert!(events.iter().any(|e| matches!(e, Event::Error(_))));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::FriendList { result: Ok(list), .. }
            if *list == [friend(FRIEND, "Ada")]))
        );
        // What is kept is damaged: asked for again.
        let mut r = Rig::new();
        r.net.route("GetFriendList", list_of([]));
        let now = now_secs();
        r.w.cache
            .put_ok(0, Source::Friends(ACCOUNT), "{}", now)
            .unwrap();
        assert!(answer(&ask(&mut r)).is_ok());
        assert_eq!(r.net.calls.borrow().len(), 1);
    }
}
