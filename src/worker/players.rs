//! The number of players in each game now, from the Web API without a key, one game per request.
//!
//! It is the last thing asked for: only once the store data, ratings, prices and achievements are
//! done, or wait for a host.

use std::time::{Duration, Instant};

use super::report::{ErrorKind, FetchKind};
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_players;

/// After this many failed replies in a row it stops until the next probe, so an outage at Steam
/// does not go through the whole list.
const FAILURES_IN_A_ROW: u32 = 3;

/// At least this long between two Event::Players while there is more to ask.
const TELL_GAP: Duration = Duration::from_secs(10);

impl Worker {
    /// There is still something to ask, the host can be reached (as achievements_waiting) and the
    /// last replies did not all fail.
    pub(super) fn players_waiting(&self) -> bool {
        !self.players.is_empty()
            && self.players_failed < FAILURES_IN_A_ROW
            && !self.down_hosts.contains(&host_of(&http::players_url(0)))
    }

    /// Can ask now: the host is not paused for rate limiting either.
    pub(super) fn players_ready(&self) -> bool {
        self.players_waiting() && !self.http.is_paused(&http::players_url(0))
    }

    /// After failures in a row one more request may be tried.
    pub(super) fn retry_players(&mut self) {
        self.players_failed = self.players_failed.min(FAILURES_IN_A_ROW - 1);
    }

    /// Asks for the first game in the queue, and tells the UI once in a while and at the end.
    pub(super) fn next_players(&mut self) {
        let Some(appid) = self.players.pop_front() else {
            return;
        };
        if self.ask_players(appid) {
            self.players_done.push(appid);
        }
        let now = self.http.now();
        let told = self.players_told;
        if told.is_none_or(|t| now.duration_since(t) >= TELL_GAP) || !self.players_ready() {
            self.tell_players();
        }
    }

    /// Tells the UI which games were asked for since the last time.
    pub(super) fn tell_players(&mut self) {
        if !self.players_done.is_empty() {
            self.players_told = Some(self.http.now());
            let done = std::mem::take(&mut self.players_done);
            self.send(Event::Players(done));
        }
    }

    /// Asks for one game and stores the reply in the cache; skipped when the cache has not expired
    /// or it failed recently. False when the game is back in the queue.
    fn ask_players(&mut self, appid: u32) -> bool {
        let src = Source::Players;
        match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return true,
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => {
                self.report_cache_read(&e);
                return true;
            }
        }
        let url = http::players_url(appid);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        let stored = match fetched.and_then(|(status, body)| read_reply(status, body)) {
            Ok(body) => {
                self.players_failed = 0;
                self.cache.put_ok(appid, src, &body, now_secs())
            }
            Err(FetchError::RateLimited) => {
                self.players.push_front(appid);
                return false;
            }
            Err(e @ FetchError::Network(_)) => {
                self.players.push_back(appid);
                // Not recorded in net_failed: that would put this game back in the store data queue.
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                if self.new_failure(ErrorKind::Network) {
                    self.report(ErrorKind::Network, &e.to_string());
                }
                return false;
            }
            Err(e) => {
                if self.new_failure(ErrorKind::Fetch(FetchKind::Players)) {
                    self.report_fetch(FetchKind::Players, e);
                }
                self.players_failed += 1;
                self.cache.put_failed(appid, src, now_secs())
            }
        };
        if let Err(e) = stored {
            if self.new_failure(ErrorKind::CacheWrite) {
                self.report_cache_write(&e);
            }
            // What cannot be kept would be asked for again and again: only a probe tries it.
            self.players_failed = FAILURES_IN_A_ROW;
        } else if self.players_failed == 0 {
            self.players_reported = None;
        }
        if self.players_failed >= FAILURES_IN_A_ROW {
            // Only now: the probe of another host does not wait for a single failure here.
            self.net_tried = Instant::now();
        }
        true
    }

    /// Whether this kind of failure is not the one last reported since a count could be kept: an
    /// outage is said once, not again at every probe.
    fn new_failure(&mut self, kind: ErrorKind) -> bool {
        self.players_reported.replace(kind) != Some(kind)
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
        r.work_players([Job::Players(appids.to_vec())]);
    }

    fn drain(r: &mut Rig) {
        r.work_players([]);
    }

    /// The games told about, in order; panics on another event.
    fn told(r: &Rig) -> Vec<u32> {
        let ids = r.events().into_iter().map(|e| match e {
            Event::Players(ids) => ids,
            other => panic!("{other:?}"),
        });
        ids.flatten().collect()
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
        assert_eq!(told(&r), [20, 30, 10, 40]);
        assert_eq!(
            *r.net.calls.borrow(),
            [20, 10, 40].map(http::players_url),
            "30 is less than an hour old"
        );
        assert_eq!(cached(&r, 20), Cached::Fresh(SEVEN.into()));
        ask(&mut r, &[20, 30, 10, 40]);
        assert_eq!(r.net.calls_to(API), 3);
    }

    /// Counts come some at a time: the first at once, then every 10 seconds, the rest at the end.
    #[test]
    fn counts_are_told_every_ten_seconds() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        let ids: Vec<u32> = (1..=25).collect();
        ask(&mut r, &ids);
        let batches = [&ids[..1], &ids[1..11], &ids[11..21], &ids[21..]];
        assert_eq!(r.events(), batches.map(|b| Event::Players(b.to_vec())));
        // Just told: the next one waits, but not for the work of another job.
        r.w.handle(Job::Players(vec![31, 32, 33]));
        r.w.next_players();
        assert_eq!(r.events(), []);
        r.w.handle(Job::TagNames(Lang::ZhTw));
        assert_eq!(told(&r), [31]);
        r.w.next_players();
        assert_eq!(r.events(), []);
        // The user asks for one: it does not wait.
        r.w.handle(Job::ForceOne(Lang::ZhTw, 40));
        r.events();
        r.w.handle(Job::Players(vec![40, 33]));
        r.w.next_players();
        assert_eq!(r.events(), [Event::Players(vec![40])]);
    }

    /// Steam answers 404 for an app it has no count for: that is kept, and is no error.
    #[test]
    fn no_count_is_an_answer() {
        for status in [200, 404] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, UNKNOWN));
            ask(&mut r, &[10]);
            assert_eq!(told(&r), [10]);
            assert_eq!(cached(&r, 10), Cached::Fresh(UNKNOWN.into()));
            ask(&mut r, &[10]);
            assert_eq!(r.net.calls_to(API), 1);
        }
    }

    #[test]
    fn a_failure_keeps_the_old_count_and_waits_an_hour() {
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
            assert_eq!(evs[1], Event::Players(vec![10]));
            assert_eq!(cached(&r, 10), Cached::FailedRecently);
            let kept = r.w.cache.body(10, Source::Players).unwrap();
            assert_eq!(kept.as_deref(), Some(SEVEN));
            ask(&mut r, &[10]);
            assert_eq!(r.net.calls_to(API), 1);
            r.w.cache.age_for_test(Source::Players, 3_600);
            ask(&mut r, &[10]);
            assert_eq!(r.net.calls_to(API), 2);
        }
    }

    /// An outage does not cost one request for each game: after three it is one for each probe.
    #[test]
    fn failures_in_a_row_stop_until_the_probe() {
        let mut r = Rig::new();
        r.net.route(API, reply(500, ""));
        let before = r.w.net_tried;
        ask(&mut r, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(r.net.calls_to(API), 3);
        assert!(!r.w.players_waiting());
        assert!(r.w.needs_probe());
        assert!(r.w.net_tried > before, "the probe waits from now");
        ask(&mut r, &[4, 5, 6, 7, 8, 9]);
        assert_eq!(r.net.calls_to(API), 3, "a new list does not start it");
        r.w.probe_network();
        drain(&mut r);
        assert_eq!(r.net.calls_to(API), 4);
        // So does the user.
        r.work_players([Job::Refresh(Lang::ZhTw, Vec::new())]);
        assert_eq!(r.net.calls_to(API), 5);
        r.work_players([Job::ForceOne(Lang::ZhTw, 1)]);
        assert_eq!(r.net.calls_to(API), 6);
        r.net.route(API, reply(200, SEVEN));
        r.w.probe_network();
        drain(&mut r);
        assert_eq!(r.net.calls_to(API), 9);
        assert!(!r.w.needs_probe());
        // Failures apart from each other do not stop it.
        assert_eq!(r.w.players_failed, 0);
    }

    /// An outage is said once, not again at every probe; the next one is said again.
    #[test]
    fn a_run_of_failures_is_reported_once() {
        for (bad, why) in [
            (reply(503, ""), "Could not fetch the player counts"),
            (Reply::Network, "Network error"),
            (reply(200, SEVEN), "Could not write to the cache"),
        ] {
            let mut r = Rig::new();
            let writes_fail = why.contains("cache");
            if writes_fail {
                r.w.cache.fail_writes_for_test();
            }
            let ids: Vec<u32> = (1..=9).collect();
            r.net.route(API, bad.clone());
            ask(&mut r, &ids);
            let probe = |r: &mut Rig| {
                // The 30 seconds between two reports of a kind are over.
                r.w.last_error.clear();
                r.w.probe_network();
                drain(r);
                Rig::errors_containing(&r.events(), why)
            };
            assert_eq!(Rig::errors_containing(&r.events(), why), 1);
            assert_eq!(probe(&mut r), 0);
            assert_eq!(probe(&mut r), 0);
            if writes_fail {
                continue;
            }
            // Another problem is said too.
            r.net.route(API, reply(200, "<html>"));
            r.w.last_error.clear();
            r.w.probe_network();
            drain(&mut r);
            let other = "Could not understand the reply";
            let news = Rig::errors_containing(&r.events(), other);
            assert_eq!(news, usize::from(why == "Network error"), "the kind counts");
            r.net.route(API, reply(200, SEVEN));
            assert_eq!(probe(&mut r), 0);
            assert!(!r.w.needs_probe());
            r.net.route(API, bad);
            r.w.last_error.clear();
            ask(&mut r, &[21]);
            assert_eq!(Rig::errors_containing(&r.events(), why), 1);
        }
    }

    /// The probe of another host waits from net_tried: a single failure here does not put it off.
    #[test]
    fn only_a_run_of_failures_puts_the_probe_off() {
        let mut r = Rig::new();
        r.net.route(API, reply(500, ""));
        let before = r.w.net_tried;
        ask(&mut r, &[1, 2]);
        assert_eq!(r.w.net_tried, before);
        ask(&mut r, &[3]);
        assert!(r.w.net_tried > before);
    }

    #[test]
    fn cache_errors_are_reported() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        r.w.cache.fail_writes_for_test();
        ask(&mut r, &[10, 11]);
        assert_eq!(r.net.calls_to(API), 1, "not asked when it cannot be kept");
        assert!(r.w.needs_probe());
        assert_eq!(
            Rig::errors_containing(&r.events(), "Could not write to the cache"),
            1
        );
        r.w.cache.fail_reads_for_test();
        r.w.probe_network();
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
        assert_eq!(told(&r), [1, 2]);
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
        assert_eq!(told(&r), [2, 1]);
    }

    /// A new set replaces the last one; an empty one stops.
    #[test]
    fn the_latest_job_counts() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        r.w.handle(Job::Players(vec![1, 2]));
        ask(&mut r, &[3]);
        assert_eq!(told(&r), [3]);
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
