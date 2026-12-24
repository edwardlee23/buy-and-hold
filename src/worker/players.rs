//! What the table shows of many games from the Web API without a key, one game per request: the
//! number of players in each game now, and the news, for the last update of a game that Steam's
//! local data has none for.
//!
//! It is the last thing asked for: only once the store data, ratings, prices and achievements are
//! done, or wait for a host. The two lists take turns; one that got no answer lately comes after the
//! other, as in panel.rs.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::keyless::{Answer, Asker};
use super::{Event, Worker};
use crate::cache::Source;

/// The sources with a list of games to ask for; a list is known by its place in here.
pub(super) const LISTS: [Source; 2] = [Source::Players, Source::News];

/// After this many failed replies in a row a list stops until the next probe, so an outage at Steam
/// does not go through all of it.
const FAILURES_IN_A_ROW: u32 = 3;

/// At least this long between two events of a list while there is more to ask.
const TELL_GAP: Duration = Duration::from_secs(10);

/// The games one source is still to be asked for.
#[derive(Default)]
pub(super) struct GameList {
    /// From the latest job.
    pub(super) appids: VecDeque<u32>,
    /// Requests that failed one after another; at FAILURES_IN_A_ROW it stops until the next probe.
    pub(super) failed: u32,
    /// Games asked for since the last event, and when that was (by the clock of http).
    done: Vec<u32>,
    pub(super) told: Option<Instant>,
}

impl GameList {
    /// There is still something to ask, and the last replies did not all fail.
    fn wants(&self) -> bool {
        !self.appids.is_empty() && self.failed < FAILURES_IN_A_ROW
    }
}

impl Worker {
    /// Something in a list waits only for its turn or for a pause to end.
    pub(super) fn lists_waiting(&self) -> bool {
        self.lists.iter().any(GameList::wants) && self.keyless_reachable()
    }

    /// Something in a list waits for a probe: the host cannot be reached, or replies failed.
    pub(super) fn lists_need_probe(&self) -> bool {
        let stuck = |l: &GameList| !l.appids.is_empty() && !(l.wants() && self.keyless_reachable());
        self.lists.iter().any(stuck)
    }

    /// The list that can ask now, the one whose turn it is first.
    pub(super) fn list_ready_first(&self) -> Option<usize> {
        self.next_list(|i| self.has_its_turn(Asker::List, LISTS[i]))
    }

    /// The same once there is no other work: also a list that got no answer lately.
    pub(super) fn list_ready(&self) -> Option<usize> {
        self.list_ready_first().or_else(|| self.next_list(|_| true))
    }

    fn next_list(&self, may_ask: impl Fn(usize) -> bool) -> Option<usize> {
        let turns = (0..LISTS.len()).map(|n| (self.list_turn + n) % LISTS.len());
        let mut turns = turns.filter(|&i| self.lists[i].wants() && may_ask(i));
        turns.next().filter(|_| self.keyless_ready())
    }

    /// After failures in a row one more request may be tried.
    pub(super) fn retry_lists(&mut self) {
        for list in &mut self.lists {
            list.failed = list.failed.min(FAILURES_IN_A_ROW - 1);
        }
    }

    /// Asks for the first game in the list, and tells the UI once in a while and at the end.
    pub(super) fn next_in_list(&mut self, i: usize) {
        let Some(appid) = self.lists[i].appids.pop_front() else {
            return;
        };
        self.list_turn = i + 1;
        let answer = self.ask_keyless(Asker::List, LISTS[i], appid);
        let list = &mut self.lists[i];
        match answer {
            Answer::Known => {}
            Answer::Kept | Answer::Refused => list.failed = 0,
            Answer::Failed => list.failed += 1,
            // What cannot be kept would be asked for again and again: only a probe tries it.
            Answer::NotKept => list.failed = FAILURES_IN_A_ROW,
            Answer::Limited => list.appids.push_front(appid),
            Answer::Unreachable => list.appids.push_back(appid),
        }
        if !matches!(answer, Answer::Limited | Answer::Unreachable) {
            list.done.push(appid);
        }
        if list.failed >= FAILURES_IN_A_ROW {
            // Only now: the probe of another host does not wait for a single failure here.
            self.net_tried = Instant::now();
        }
        let now = self.http.now();
        let told = list.told;
        let more = list.wants() && self.keyless_ready();
        if !more || told.is_none_or(|t| now.duration_since(t) >= TELL_GAP) {
            self.tell_list(i);
        }
    }

    /// Tells the UI which games were asked for since the last time.
    pub(super) fn tell_lists(&mut self) {
        for i in 0..LISTS.len() {
            self.tell_list(i);
        }
    }

    fn tell_list(&mut self, i: usize) {
        let list = &mut self.lists[i];
        if !list.done.is_empty() {
            list.told = Some(self.http.now());
            let done = std::mem::take(&mut list.done);
            self.send(match LISTS[i] {
                Source::News => Event::News(done),
                _ => Event::Players(done),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Job;
    use super::super::now_secs;
    use super::super::test_rig::{Rig, put};
    use super::*;
    use crate::cache::Cached;
    use crate::fetch::http;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::Lang;

    const API: &str = "GetNumberOfCurrentPlayers";
    const SEVEN: &str = r#"{"response":{"player_count":7,"result":1}}"#;
    const UNKNOWN: &str = r#"{"response":{"result":42}}"#;

    fn reply(status: u16, body: &str) -> Reply {
        Reply::Status(status, body.as_bytes().to_vec())
    }

    fn ask(r: &mut Rig, appids: &[u32]) {
        r.work_lists([Job::Players(appids.to_vec())]);
    }

    fn drain(r: &mut Rig) {
        r.work_lists([]);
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
        r.w.next_in_list(0);
        assert_eq!(r.events(), []);
        r.w.handle(Job::TagNames(Lang::ZhTw));
        assert_eq!(told(&r), [31]);
        r.w.next_in_list(0);
        assert_eq!(r.events(), []);
        // The user asks for one: it does not wait.
        r.w.handle(Job::ForceOne(Lang::ZhTw, 40));
        r.events();
        r.w.handle(Job::Players(vec![40, 33]));
        r.w.next_in_list(0);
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
        assert!(!r.w.lists_waiting());
        assert!(r.w.needs_probe());
        assert!(r.w.net_tried > before, "the probe waits from now");
        ask(&mut r, &[4, 5, 6, 7, 8, 9]);
        assert_eq!(r.net.calls_to(API), 3, "a new list does not start it");
        r.w.probe_network();
        drain(&mut r);
        assert_eq!(r.net.calls_to(API), 4);
        // So does the user.
        r.work_lists([Job::Refresh(Lang::ZhTw, Vec::new())]);
        assert_eq!(r.net.calls_to(API), 5);
        r.work_lists([Job::ForceOne(Lang::ZhTw, 1)]);
        assert_eq!(r.net.calls_to(API), 6);
        r.net.route(API, reply(200, SEVEN));
        r.w.probe_network();
        drain(&mut r);
        assert_eq!(r.net.calls_to(API), 9);
        assert!(!r.w.needs_probe());
        // Failures apart from each other do not stop it.
        assert_eq!(r.w.lists[0].failed, 0);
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

    /// A refusal is an answer too: the host is there, so the failures around it are not in a row.
    #[test]
    fn a_refusal_ends_a_run_of_failures() {
        for (refused, asked) in [(&[2, 4, 6, 8][..], 9), (&[2, 4], 7)] {
            let mut r = Rig::new();
            r.net.route(NEWS, reply(500, ""));
            for &id in refused {
                // Known news make the 403 a refusal; without them it says that there is none.
                put(&r.w.cache, id, Source::News, SOME_NEWS, 0);
                r.net.route(&http::news_url(id), reply(403, "{}"));
            }
            r.work_lists([Job::NewsOf((1..=9).collect())]);
            assert_eq!(r.net.calls_to(NEWS), asked, "{refused:?} refused");
            assert_eq!(r.w.needs_probe(), asked < 9);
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
        assert!(r.w.lists_waiting(), "waits for the pause to end");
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
        assert!(!r.w.lists_waiting());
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

    const NEWS: &str = "GetNewsForApp";
    const NO_NEWS: &str = r#"{"appnews":{"newsitems":[]}}"#;
    const SOME_NEWS: &str = r#"{"appnews":{"newsitems":[{"gid":"1","title":"T","url":"",
        "feedname":"steam_community_announcements","date":1700000000}]}}"#;

    /// Neither a long list nor one whose requests fail holds up the other.
    #[test]
    fn the_lists_take_turns() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, SEVEN));
        r.net.route(NEWS, reply(200, NO_NEWS));
        let jobs = || [Job::Players(vec![1, 2, 3]), Job::NewsOf(vec![4, 5])];
        r.work_lists(jobs());
        let players = http::players_url;
        let news = http::news_url;
        assert_eq!(
            *r.net.calls.borrow(),
            [players(1), news(4), players(2), news(5), players(3)]
        );
        let told = [
            Event::Players(vec![1]),
            Event::News(vec![4]),
            Event::News(vec![5]),
            Event::Players(vec![2, 3]),
        ];
        assert_eq!(r.events(), told);
        // The answer that there is no news holds.
        r.work_lists(jobs());
        assert_eq!(r.net.calls_to(NEWS), 2);

        for (bad, good, bad_job, good_job) in [
            (
                API,
                NEWS,
                Job::Players as fn(_) -> _,
                Job::NewsOf as fn(_) -> _,
            ),
            (NEWS, API, Job::NewsOf, Job::Players),
        ] {
            let mut r = Rig::new();
            r.net.route(API, reply(200, SEVEN));
            r.net.route(NEWS, reply(200, NO_NEWS));
            r.net.route(bad, reply(500, ""));
            let ids: Vec<u32> = (1..=9).collect();
            r.work_lists([bad_job(ids.clone()), good_job(ids)]);
            assert_eq!((r.net.calls_to(bad), r.net.calls_to(good)), (3, 9));
            assert!(r.w.needs_probe() && !r.w.lists_waiting());
        }
    }

    /// A list without an answer comes after the other for 5 minutes at a time, and takes its turns
    /// again once a reply comes.
    #[test]
    fn a_list_without_an_answer_is_tried_every_five_minutes() {
        for (bad, good, good_reply) in [(NEWS, API, SEVEN), (API, NEWS, NO_NEWS)] {
            for no_answer in [reply(429, ""), Reply::Network] {
                let mut r = Rig::new();
                r.net.route(good, reply(200, good_reply));
                r.net.route(bad, no_answer);
                let ids: Vec<u32> = (1..=2_000).collect();
                r.w.handle(Job::Players(ids.clone()));
                r.w.handle(Job::NewsOf(ids));
                let work = |r: &mut Rig, requests: usize| {
                    let before = r.net.calls.borrow().len();
                    for step in 0.. {
                        if r.net.calls.borrow().len() == before + requests {
                            break;
                        }
                        assert!(step < 2 * requests, "nothing is asked");
                        if let Some(list) = r.w.list_ready() {
                            r.w.next_in_list(list);
                        } else {
                            r.clock.advance(Duration::from_secs(60));
                            r.w.probe_network();
                        }
                    }
                };
                // One request a second: after each try 60 seconds of pause and 240 of the others.
                work(&mut r, 900);
                let tries = r.net.calls_to(bad);
                assert!((4..=5).contains(&tries), "{bad}: {tries}");
                r.net
                    .route(bad, reply(200, if bad == API { SEVEN } else { NO_NEWS }));
                work(&mut r, 300);
                let before = r.net.calls_to(bad);
                work(&mut r, 100);
                assert_eq!(r.net.calls_to(bad), before + 50, "in turn again");
            }
        }
    }

    /// A game opened in the panel meanwhile is not asked for twice, and an outage of the news is
    /// said once, whichever of the two asked.
    #[test]
    fn the_panel_and_the_list_share_the_news() {
        let mut r = Rig::new();
        r.net.route(NEWS, reply(200, NO_NEWS));
        r.w.handle(Job::NewsOf(vec![10]));
        r.w.handle(Job::News(10));
        r.w.next_panel(Source::News);
        r.work_lists([]);
        assert_eq!(r.net.calls_to(NEWS), 1);
        r.net.route(NEWS, reply(500, ""));
        r.events();
        r.w.handle(Job::News(11));
        r.w.next_panel(Source::News);
        r.w.last_error.clear();
        r.work_lists([Job::NewsOf(vec![12])]);
        let why = "Could not fetch the news";
        assert_eq!(Rig::errors_containing(&r.events(), why), 1);
    }
}
