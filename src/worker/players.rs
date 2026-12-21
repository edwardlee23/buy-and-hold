//! The number of players in each game now, from the Web API without a key, one game per request.
//!
//! It is the last thing asked for: only once the store data, ratings, prices and achievements are
//! done, or wait for a host.

use std::time::Instant;

use super::report::{ErrorKind, FetchKind};
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_players;

impl Worker {
    /// There is still something to ask, and the host can be reached (as achievements_waiting).
    pub(super) fn players_waiting(&self) -> bool {
        !self.players.is_empty() && !self.down_hosts.contains(&host_of(&http::players_url(0)))
    }

    /// Can ask now: the host is not paused for rate limiting either.
    pub(super) fn players_ready(&self) -> bool {
        self.players_waiting() && !self.http.is_paused(&http::players_url(0))
    }

    /// Asks for the first game in the queue and stores the reply in the cache; skipped when the
    /// cache has not expired or it failed within 1 day.
    pub(super) fn next_players(&mut self) {
        let Some(appid) = self.players.pop_front() else {
            return;
        };
        let src = Source::Players;
        match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return,
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => {
                self.report_cache_read(&e);
                return;
            }
        }
        let url = http::players_url(appid);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        let stored = match fetched.and_then(|(status, body)| read_reply(status, body)) {
            Ok(body) => self.cache.put_ok(appid, src, &body, now_secs()),
            Err(FetchError::RateLimited) => {
                self.players.push_front(appid);
                return;
            }
            Err(e @ FetchError::Network(_)) => {
                self.players.push_back(appid);
                // Not recorded in net_failed: that would put this game back in the store data queue.
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                self.report(ErrorKind::Network, &e.to_string());
                return;
            }
            Err(e) => {
                self.report_fetch(FetchKind::Players, e);
                self.cache.put_failed(appid, src, now_secs())
            }
        };
        if let Err(e) = stored {
            self.report_cache_write(&e);
        }
        // Also after a failure: the row no longer waits for a count.
        self.send(Event::AppUpdated(appid));
    }
}

/// The content of a reply that can be read. For an app that Steam has no count for it answers 404
/// with a result in the content, which is an answer and not a failure.
fn read_reply(status: u16, body: String) -> Result<String, FetchError> {
    match (status, parse_players(&body)) {
        (200, Ok(_)) | (404, Ok(None)) => Ok(body),
        (200, Err(e)) => Err(e),
        _ => Err(FetchError::Http(status)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::Job;
    use super::super::test_rig::{Rig, put};
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::Lang;

    const API: &str = "GetNumberOfCurrentPlayers";
    const SEVEN: &str = r#"{"response":{"player_count":7,"result":1}}"#;
    const UNKNOWN: &str = r#"{"response":{"result":42}}"#;

    fn reply(status: u16, body: &str) -> Reply {
        Reply::Status(status, body.as_bytes().to_vec())
    }

    fn ask(r: &mut Rig, appids: &[u32]) {
        r.w.handle(Job::Players(appids.to_vec()));
        drain(r);
    }

    fn drain(r: &mut Rig) {
        while r.w.players_ready() {
            r.w.next_players();
        }
    }

    fn cached(r: &Rig, appid: u32) -> Cached {
        r.w.cache.get(appid, Source::Players, now_secs()).unwrap()
    }

    #[test]
    fn asked_in_order_and_not_again_within_the_hour() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        put(&r.w.cache, 30, Source::Players, SEVEN, now_secs() - 3_000);
        put(&r.w.cache, 40, Source::Players, SEVEN, now_secs() - 3_600);
        ask(&mut r, &[20, 30, 10, 40]);
        assert_eq!(r.events(), [20, 10, 40].map(Event::AppUpdated));
        assert_eq!(
            *r.net.calls.borrow(),
            [20, 10, 40].map(http::players_url),
            "30 is less than an hour old"
        );
        assert_eq!(cached(&r, 20), Cached::Fresh(SEVEN.into()));
        ask(&mut r, &[20, 30, 10, 40]);
        assert_eq!(r.net.calls_to(API), 3);
    }

    /// Steam answers 404 for an app it has no count for: that is kept for an hour as well, and is
    /// no error.
    #[test]
    fn no_count_is_an_answer() {
        for status in [200, 404] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, UNKNOWN));
            ask(&mut r, &[10]);
            assert_eq!(r.events(), [Event::AppUpdated(10)]);
            assert_eq!(cached(&r, 10), Cached::Fresh(UNKNOWN.into()));
            ask(&mut r, &[10]);
            assert_eq!(r.net.calls_to(API), 1);
        }
    }

    #[test]
    fn a_failure_keeps_the_old_count_and_waits_a_day() {
        for (status, body, why) in [
            (500, "", "500"),
            (500, UNKNOWN, "500"),
            (404, "", "404"),
            (404, SEVEN, "404"),
            (200, "<html>", "Could not understand the reply"),
            (200, r#"{"response":{"result":1}}"#, "player_count"),
        ] {
            let mut r = Rig::new();
            put(&r.w.cache, 10, Source::Players, SEVEN, 0);
            r.net.route(API, reply(status, body));
            ask(&mut r, &[10]);
            let evs = r.events();
            assert_eq!(evs.len(), 2, "{status} {body}: {evs:?}");
            let Event::Error(message) = &evs[0] else {
                panic!("{evs:?}");
            };
            assert!(message.starts_with("Could not fetch the player counts: "));
            assert!(message.contains(why), "{message}");
            assert_eq!(evs[1], Event::AppUpdated(10));
            assert_eq!(cached(&r, 10), Cached::FailedRecently);
            let kept = r.w.cache.body(10, Source::Players).unwrap();
            assert_eq!(kept.as_deref(), Some(SEVEN));
            ask(&mut r, &[10]);
            assert_eq!(r.net.calls_to(API), 1);
        }
    }

    #[test]
    fn cache_errors_are_reported() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        r.w.cache.fail_writes_for_test();
        ask(&mut r, &[10]);
        assert_eq!(
            Rig::errors_containing(&r.events(), "Could not write to the cache"),
            1
        );
        r.w.cache.fail_reads_for_test();
        ask(&mut r, &[20]);
        assert_eq!(
            Rig::errors_containing(&r.events(), "Could not read the cache"),
            1
        );
        assert_eq!(r.net.calls_to(API), 1, "not asked without a cache");
    }

    #[test]
    fn rate_limit_waits_then_continues() {
        let mut r = Rig::new();
        r.net.route(API, reply(429, ""));
        ask(&mut r, &[1, 2]);
        assert_eq!(r.net.calls_to(API), 1);
        assert!(r.w.players_waiting(), "waits for the pause to end");
        assert_eq!(r.events(), []);
        r.net.route(API, reply(200, SEVEN));
        r.clock.advance(Duration::from_secs(60));
        drain(&mut r);
        assert_eq!(r.events(), [1, 2].map(Event::AppUpdated));
    }

    #[test]
    fn an_unreachable_host_is_asked_once_until_the_probe() {
        let mut r = Rig::new();
        r.net.route(API, Reply::Network);
        assert!(!r.w.needs_probe());
        let before = r.w.net_tried;
        ask(&mut r, &[1, 2]);
        assert!(r.w.net_tried > before, "the probe waits from now");
        assert_eq!(r.net.calls_to(API), 1);
        assert_eq!(Rig::errors_containing(&r.events(), "Network error"), 1);
        assert!(!r.w.players_waiting());
        assert!(r.w.needs_probe());
        r.net.route(API, reply(200, SEVEN));
        r.w.probe_network();
        assert!(!r.w.needs_probe());
        drain(&mut r);
        assert_eq!(r.events(), [2, 1].map(Event::AppUpdated));
    }

    /// A new set replaces the last one; an empty one stops.
    #[test]
    fn the_latest_job_counts() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        r.w.handle(Job::Players(vec![1, 2]));
        ask(&mut r, &[3]);
        assert_eq!(r.events(), [Event::AppUpdated(3)]);
        r.w.handle(Job::Players(vec![1, 2]));
        ask(&mut r, &[]);
        assert_eq!(r.events(), []);
    }

    /// "Update" on a game asks for its count again, however new it is.
    #[test]
    fn force_update_asks_again() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        ask(&mut r, &[10]);
        r.w.handle(Job::ForceOne(Lang::ZhTw, 10));
        ask(&mut r, &[10]);
        assert_eq!(r.net.calls_to(API), 2);
    }
}
