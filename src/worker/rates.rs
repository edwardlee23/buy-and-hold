//! How many players have each achievement of a game, from the Web API without a key: one request,
//! for the game whose achievement list is shown.

use std::time::Instant;

use super::report::{ErrorKind, FetchKind};
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_achievement_rates;

impl Worker {
    /// There is a game to ask for, and the host can be reached (as achievements_waiting).
    pub(super) fn rates_waiting(&self) -> bool {
        self.rates.is_some()
            && !self
                .down_hosts
                .contains(&host_of(&http::achievement_rates_url(0)))
    }

    /// Can ask now: the host is not paused for rate limiting either.
    pub(super) fn rates_ready(&self) -> bool {
        self.rates_waiting() && !self.http.is_paused(&http::achievement_rates_url(0))
    }

    /// Asks for the game and tells the UI once the reply is in the cache. Skipped when the cache
    /// has not expired or it failed recently; the list then shows what there is.
    pub(super) fn next_rates(&mut self) {
        let Some(appid) = self.rates.take() else {
            return;
        };
        let src = Source::AchievementRates;
        match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return,
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => return self.report_cache_read(&e),
        }
        let url = http::achievement_rates_url(appid);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        let stored = match fetched.and_then(|(status, body)| read_reply(status, body)) {
            Ok(body) => {
                let stored = self.cache.put_ok(appid, src, &body, now_secs());
                if stored.is_ok() {
                    self.rates_reported = None;
                    self.send(Event::AchievementRates(appid));
                }
                stored
            }
            Err(FetchError::RateLimited) => {
                self.rates = Some(appid);
                return;
            }
            Err(e @ FetchError::Network(_)) => {
                self.rates = Some(appid);
                // Not recorded in net_failed: that would put this game back in the store data queue.
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                if self.new_rates_failure(ErrorKind::Network) {
                    self.report(ErrorKind::Network, &e.to_string());
                }
                return;
            }
            Err(e) => {
                if self.new_rates_failure(ErrorKind::Fetch(FetchKind::AchievementRates)) {
                    self.report_fetch(FetchKind::AchievementRates, e);
                }
                self.cache.put_failed(appid, src, now_secs())
            }
        };
        if let Err(e) = stored
            && self.new_rates_failure(ErrorKind::CacheWrite)
        {
            self.report_cache_write(&e);
        }
    }

    /// Whether this kind of failure is not the one last reported since rates could be kept: an
    /// outage is said once, not again for every game opened and at every probe.
    fn new_rates_failure(&mut self, kind: ErrorKind) -> bool {
        self.rates_reported.replace(kind) != Some(kind)
    }
}

/// The content of a reply that can be read. For a game without public achievements Steam answers
/// 403 with `{}`, which is an answer and not a failure.
fn read_reply(status: u16, body: String) -> Result<String, FetchError> {
    match (status, parse_achievement_rates(&body)) {
        (200, Ok(_)) => Ok(body),
        (403, Ok(rates)) if rates.is_empty() => Ok(body),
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

    const API: &str = "GetGlobalAchievementPercentagesForApp";
    const RATES: &str =
        r#"{"achievementpercentages":{"achievements":[{"name":"A","percent":"4.9"}]}}"#;
    const DAY: i64 = 86_400;

    fn reply(status: u16, body: &str) -> Reply {
        Reply::Status(status, body.as_bytes().to_vec())
    }

    fn work(r: &mut Rig) {
        while r.w.rates_ready() {
            r.w.next_rates();
        }
    }

    fn ask(r: &mut Rig, appid: u32) {
        r.w.handle(Job::AchievementRates(appid));
        work(r);
    }

    fn cached(r: &Rig, appid: u32) -> Cached {
        let src = Source::AchievementRates;
        r.w.cache.get(appid, src, now_secs()).unwrap()
    }

    #[test]
    fn asked_once_a_day_and_told_when_kept() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, RATES));
        ask(&mut r, 10);
        assert_eq!(r.events(), [Event::AchievementRates(10)]);
        assert_eq!(cached(&r, 10), Cached::Fresh(RATES.into()));
        ask(&mut r, 10);
        assert_eq!(r.events(), []);
        assert_eq!(*r.net.calls.borrow(), [http::achievement_rates_url(10)]);
        r.w.cache.age_for_test(Source::AchievementRates, DAY);
        ask(&mut r, 10);
        assert_eq!(r.net.calls_to(API), 2);
    }

    /// Going through the games quickly asks only for the one that is still shown.
    #[test]
    fn only_the_latest_game_is_asked() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, RATES));
        r.w.handle(Job::AchievementRates(10));
        ask(&mut r, 20);
        assert_eq!(*r.net.calls.borrow(), [http::achievement_rates_url(20)]);
    }

    #[test]
    fn no_rates_is_an_answer() {
        for (status, body) in [
            (403, "{}"),
            (200, "{}"),
            (200, r#"{"achievementpercentages":{"achievements":[]}}"#),
        ] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, body));
            ask(&mut r, 10);
            assert_eq!(r.events(), [Event::AchievementRates(10)]);
            assert_eq!(cached(&r, 10), Cached::Fresh(body.into()));
        }
    }

    #[test]
    fn a_failure_keeps_the_old_rates_and_waits_a_day() {
        for (status, body, why) in [
            (500, "", "500"),
            (500, "{}", "500"),
            (403, "<html>", "403"),
            (403, RATES, "403"),
            (200, "<html>", "Could not understand the reply"),
        ] {
            let mut r = Rig::new();
            put(&r.w.cache, 10, Source::AchievementRates, RATES, 0);
            r.net.route(API, reply(status, body));
            ask(&mut r, 10);
            let evs = r.events();
            let [Event::Error(message)] = &evs[..] else {
                panic!("{status} {body}: {evs:?}");
            };
            assert!(message.starts_with("Could not fetch the achievement rarity: "));
            assert!(message.contains(why), "{message}");
            assert_eq!(cached(&r, 10), Cached::FailedRecently);
            let kept = r.w.cache.body(10, Source::AchievementRates).unwrap();
            assert_eq!(kept.as_deref(), Some(RATES));
            ask(&mut r, 10);
            assert_eq!(r.net.calls_to(API), 1);
            r.w.cache.age_for_test(Source::AchievementRates, DAY);
            ask(&mut r, 10);
            assert_eq!(r.net.calls_to(API), 2);
        }
    }

    /// An outage is said once, not again for the next games; the next outage is said again.
    #[test]
    fn a_run_of_failures_is_reported_once() {
        for (bad, why) in [
            (reply(503, ""), "Could not fetch the achievement rarity"),
            (Reply::Network, "Network error"),
        ] {
            let mut r = Rig::new();
            let mut said = |bad: &Reply, appid| {
                r.net.route(API, bad.clone());
                // The 30 seconds between two reports of a kind are over.
                r.w.last_error.clear();
                r.w.probe_network();
                ask(&mut r, appid);
                Rig::errors_containing(&r.events(), why)
            };
            assert_eq!(said(&bad, 1), 1);
            assert_eq!(said(&bad, 2), 0);
            assert_eq!(said(&bad, 3), 0);
            assert_eq!(said(&reply(200, RATES), 4), 0);
            assert_eq!(said(&bad, 5), 1);
        }
    }

    #[test]
    fn cache_errors_are_reported() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, RATES));
        r.w.cache.fail_writes_for_test();
        for (appid, said) in [(10, 1), (11, 0)] {
            r.w.last_error.clear();
            ask(&mut r, appid);
            let evs = r.events();
            assert_eq!(evs.len(), said, "not told as fetched: {evs:?}");
            let why = "Could not write to the cache";
            assert_eq!(Rig::errors_containing(&evs, why), said);
        }
        r.w.cache.fail_reads_for_test();
        ask(&mut r, 12);
        let why = "Could not read the cache";
        assert_eq!(Rig::errors_containing(&r.events(), why), 1);
        assert_eq!(r.net.calls_to(API), 2, "not asked without a cache");
    }

    #[test]
    fn rate_limit_waits_then_continues() {
        let mut r = Rig::new();
        r.net.route(API, reply(429, ""));
        ask(&mut r, 10);
        assert_eq!(r.net.calls_to(API), 1);
        assert!(r.w.rates_waiting(), "waits for the pause to end");
        assert!(!r.w.needs_probe());
        assert_eq!(r.events(), []);
        r.net.route(API, reply(200, RATES));
        r.clock.advance(Duration::from_secs(60));
        work(&mut r);
        assert_eq!(r.events(), [Event::AchievementRates(10)]);
    }

    #[test]
    fn an_unreachable_host_is_asked_again_by_the_probe() {
        let mut r = Rig::new();
        r.net.route(API, Reply::Network);
        assert!(!r.w.needs_probe());
        let before = r.w.net_tried;
        ask(&mut r, 10);
        assert_eq!(r.net.calls_to(API), 1);
        assert!(r.w.net_tried > before, "the probe waits from now");
        assert!(r.w.net_failed.is_empty(), "no store data is asked for it");
        assert!(r.w.needs_probe());
        ask(&mut r, 20);
        assert_eq!(r.net.calls_to(API), 1, "still unreachable");
        r.net.route(API, reply(200, RATES));
        r.w.probe_network();
        assert!(!r.w.needs_probe());
        r.events();
        work(&mut r);
        assert_eq!(r.events(), [Event::AchievementRates(20)]);
    }
}
