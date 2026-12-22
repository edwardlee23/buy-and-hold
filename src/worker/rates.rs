//! How many players have each achievement of a game, from the Web API without a key: one request,
//! for the game whose achievement list is shown.

use std::time::{Duration, Instant};

use super::report::{ErrorKind, FetchKind};
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_achievement_rates;

/// How long a request that got no answer (network error, rate limit) comes after all other work;
/// then it goes first again, so a long list of other requests does not hold it up for good.
const RATES_RETRY: Duration = Duration::from_secs(5 * 60);

impl Worker {
    /// The user updates this game: whether its rates are asked for again. Only when they were
    /// asked for before, and not in place of the game whose list is shown and still waits.
    pub(super) fn rates_to_update(&self, appid: u32) -> bool {
        let stored = self.cache.get(appid, Source::AchievementRates, now_secs());
        self.rates.is_none() && stored.is_ok_and(|s| s != Cached::Missing)
    }

    /// Its turn is before other work. Not for RATES_RETRY after a failure, whatever game is opened
    /// meanwhile: while only this request fails, the others would otherwise never get their turn.
    pub(super) fn rates_first(&self) -> bool {
        self.rates_first_from
            .is_none_or(|from| self.http.now() >= from)
    }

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
        let known = match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return,
            Ok(Cached::Stale(old)) => parse_achievement_rates(&old).is_ok_and(|r| !r.is_empty()),
            Ok(Cached::Missing) => false,
            Err(e) => {
                if self.new_rates_failure(ErrorKind::CacheRead) {
                    self.report_cache_read(&e);
                }
                return;
            }
        };
        let url = http::achievement_rates_url(appid);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        self.rates_first_from = None;
        let refused = matches!(fetched, Ok((403, _)));
        let stored = match fetched.and_then(|(status, body)| read_reply(status, body)) {
            // The game had rates: they are kept, as this may be for a while only.
            Ok(_) if refused && known => self.cache.put_failed(appid, src, now_secs()),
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
                self.rates_first_from = Some(self.http.now() + RATES_RETRY);
                return;
            }
            Err(e @ FetchError::Network(_)) => {
                self.rates = Some(appid);
                self.rates_first_from = Some(self.http.now() + RATES_RETRY);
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
    use super::super::Job;
    use super::super::test_rig::{Rig, put};
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::Lang;

    const API: &str = "GetGlobalAchievementPercentagesForApp";
    const RATES: &str =
        r#"{"achievementpercentages":{"achievements":[{"name":"A","percent":"4.9"}]}}"#;
    const DAY: i64 = 86_400;
    const HOUR: i64 = 3_600;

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
    fn a_failure_keeps_the_old_rates_and_waits_an_hour() {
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
            r.w.cache.age_for_test(Source::AchievementRates, HOUR);
            ask(&mut r, 10);
            assert_eq!(r.net.calls_to(API), 2);
        }
    }

    /// Steam's 403 for a game without public achievements does not take away rates that are known;
    /// its empty list does.
    #[test]
    fn a_refusal_keeps_known_rates_and_waits_an_hour() {
        const NONE: &str = r#"{"achievementpercentages":{"achievements":[]}}"#;
        for (old, status, body, kept) in [
            (RATES, 403, "{}", true),
            (RATES, 200, NONE, false),
            (NONE, 403, "{}", false),
        ] {
            let mut r = Rig::new();
            put(&r.w.cache, 10, Source::AchievementRates, old, 0);
            r.net.route(API, reply(status, body));
            ask(&mut r, 10);
            let stored = r.w.cache.body(10, Source::AchievementRates).unwrap();
            if !kept {
                assert_eq!(r.events(), [Event::AchievementRates(10)]);
                assert_eq!(stored.as_deref(), Some(body));
                continue;
            }
            assert_eq!(r.events(), [], "nothing new, and no error");
            assert_eq!(stored.as_deref(), Some(old));
            ask(&mut r, 10);
            assert_eq!(r.net.calls_to(API), 1);
            r.w.cache.age_for_test(Source::AchievementRates, HOUR);
            ask(&mut r, 10);
            assert_eq!(r.net.calls_to(API), 2);
        }
    }

    /// "Update" asks again for the rates of a game that has been looked at, not of any other, and
    /// does not take the place of the game whose list is shown and still waits.
    #[test]
    fn update_asks_again_but_not_before_the_game_shown() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, RATES));
        let force = |r: &mut Rig, appid| {
            r.w.handle(Job::ForceOne(Lang::ZhTw, appid));
            r.w.rates
        };
        assert_eq!(force(&mut r, 20), None, "never looked at");
        ask(&mut r, 20);
        assert_eq!(force(&mut r, 20), Some(20));
        work(&mut r);
        assert_eq!(r.net.calls_to(API), 2, "asked although it had not expired");
        r.w.cache
            .put_failed(30, Source::AchievementRates, now_secs())
            .unwrap();
        assert_eq!(force(&mut r, 30), Some(30), "failed lately");
        r.w.handle(Job::AchievementRates(10));
        assert_eq!(force(&mut r, 20), Some(10));
        work(&mut r);
        assert_eq!(r.net.calls_to(API), 3);
        ask(&mut r, 20);
        assert_eq!(r.net.calls_to(API), 4, "when it is looked at again");
    }

    /// While it keeps failing it goes before other work once in RATES_RETRY, whatever is opened;
    /// once the host answers, at once again.
    #[test]
    fn failing_rates_go_first_once_in_five_minutes() {
        for bad in [reply(429, ""), Reply::Network] {
            let mut r = Rig::new();
            r.net.route(API, bad.clone());
            assert!(r.w.rates_first());
            ask(&mut r, 1);
            for (calls, shown) in [(1, 1), (2, 2), (3, 3)] {
                assert_eq!(r.net.calls_to(API), calls);
                r.clock.advance(Duration::from_secs(60));
                r.w.probe_network();
                r.w.handle(Job::AchievementRates(shown));
                assert!(r.w.rates_ready() && !r.w.rates_first(), "{shown}");
                r.clock.advance(Duration::from_secs(239));
                assert!(!r.w.rates_first(), "{shown}");
                r.clock.advance(Duration::from_secs(1));
                assert!(r.w.rates_first(), "{shown}");
                work(&mut r);
            }
            r.clock.advance(Duration::from_secs(60));
            r.w.probe_network();
            r.net.route(API, reply(200, RATES));
            assert!(!r.w.rates_first());
            work(&mut r);
            assert!(r.w.rates_first());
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
        for (appid, said) in [(12, 1), (13, 0)] {
            r.w.last_error.clear();
            ask(&mut r, appid);
            let why = "Could not read the cache";
            assert_eq!(Rig::errors_containing(&r.events(), why), said);
        }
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
