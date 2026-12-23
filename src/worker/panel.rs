//! What the details panel shows of one game from the Web API without a key: how many players have
//! each achievement, the news, and which DLC there is. One request each, for the game that is shown.
//! The names of the DLC are asked for in dlc.rs.

use super::keyless::{Answer, Asker};
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};

/// What is asked for the game shown, in this order.
const PANEL: [Source; 3] = [Source::AchievementRates, Source::News, Source::Dlc];

impl Worker {
    /// The user updates this game: what is asked for again. Only what was asked for before, and
    /// not in place of the game that is shown and still waits.
    pub(super) fn panel_to_update(&self, appid: u32) -> Vec<Source> {
        let again = |src: &Source| {
            let stored = self.cache.get(appid, *src, now_secs());
            !self.panel.contains_key(src) && stored.is_ok_and(|s| s != Cached::Missing)
        };
        PANEL.into_iter().filter(again).collect()
    }

    /// There is something to ask for, and the host can be reached.
    pub(super) fn panel_waiting(&self) -> bool {
        !self.panel.is_empty() && self.keyless_reachable()
    }

    /// What can be asked now, before other work.
    pub(super) fn panel_ready_first(&self) -> Option<Source> {
        let first =
            |src: &Source| self.panel.contains_key(src) && self.has_its_turn(Asker::Panel, *src);
        PANEL
            .into_iter()
            .find(first)
            .filter(|_| self.keyless_ready())
    }

    /// What can be asked now, once there is no other work.
    pub(super) fn panel_ready(&self) -> Option<Source> {
        let waits = |src: &Source| self.panel.contains_key(src);
        PANEL
            .into_iter()
            .find(waits)
            .filter(|_| self.keyless_ready())
    }

    /// Asks for the game and tells the UI once the reply is in the cache. Skipped when the cache has
    /// not expired or it failed recently; the panel then shows what there is.
    pub(super) fn next_panel(&mut self, src: Source) {
        let Some(appid) = self.panel.remove(&src) else {
            return;
        };
        let answer = self.ask_keyless(Asker::Panel, src, appid);
        match answer {
            Answer::Known | Answer::NotKept => {}
            Answer::Kept | Answer::Refused | Answer::Failed => {
                match src {
                    // These two also when nothing new came: the panel says that it waits.
                    Source::News => self.send(Event::News(vec![appid])),
                    Source::Dlc => self.send(Event::Dlc(appid)),
                    _ if answer == Answer::Kept => self.send(Event::AchievementRates(appid)),
                    _ => {}
                }
            }
            Answer::Limited | Answer::Unreachable => {
                self.panel.insert(src, appid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::Job;
    use super::super::source::source_url;
    use super::super::test_rig::{Rig, put};
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::Lang;

    const DAY: i64 = 86_400;
    const HOUR: i64 = 3_600;

    /// One of the sources, with what its tests need.
    struct Case {
        src: Source,
        api: &'static str,
        /// A reply with data, and one without.
        some: &'static str,
        none: &'static str,
        /// What Steam says of a game it has nothing for.
        nothing: &'static str,
        failed: &'static str,
        /// How long a reply holds.
        holds: i64,
        job: fn(u32) -> Job,
        told: fn(u32) -> Event,
        /// Also told when nothing new came: the panel waits for the news and the DLC, not for the rates.
        waits: bool,
    }

    impl Case {
        /// The events when the data stays as it was.
        fn told_no_news(&self, appid: u32) -> Vec<Event> {
            Vec::from_iter(self.waits.then(|| (self.told)(appid)))
        }
    }

    const CASES: [Case; 3] = [
        Case {
            src: Source::AchievementRates,
            api: "GetGlobalAchievementPercentagesForApp",
            some: r#"{"achievementpercentages":{"achievements":[{"name":"A","percent":"4.9"}]}}"#,
            none: r#"{"achievementpercentages":{"achievements":[]}}"#,
            nothing: "{}",
            failed: "Could not fetch the achievement rarity: ",
            holds: DAY,
            job: Job::AchievementRates,
            told: Event::AchievementRates,
            waits: false,
        },
        Case {
            src: Source::News,
            api: "GetNewsForApp",
            some: r#"{"appnews":{"newsitems":[{"gid":"1","title":"T","url":"","date":9}]}}"#,
            none: r#"{"appnews":{"newsitems":[]}}"#,
            nothing: "{}",
            failed: "Could not fetch the news: ",
            holds: DAY,
            job: Job::News,
            told: |id| Event::News(vec![id]),
            waits: true,
        },
        Case {
            src: Source::Dlc,
            api: "GetDLCForAppsSolr",
            some: r#"{"response":{"dlc_lists":[{"parent_appid":1,"dlc_appids":[11]},
                {"parent_appid":2,"dlc_appids":[21]},
                {"parent_appid":3,"dlc_appids":[31]},
                {"parent_appid":4,"dlc_appids":[41]},
                {"parent_appid":5,"dlc_appids":[51]},
                {"parent_appid":10,"dlc_appids":[101]},
                {"parent_appid":20,"dlc_appids":[201]},
                {"parent_appid":30,"dlc_appids":[301]}]}}"#,
            none: r#"{"response":{"dlc_lists":[{"parent_appid":10}]}}"#,
            nothing: r#"{"response":{"dlc_lists":[{"parent_appid":10}]}}"#,
            failed: "Could not fetch the DLC list: ",
            holds: 7 * DAY,
            job: Job::Dlc,
            told: Event::Dlc,
            waits: true,
        },
    ];

    fn reply(status: u16, body: &str) -> Reply {
        Reply::Status(status, body.as_bytes().to_vec())
    }

    fn work(r: &mut Rig) {
        while let Some(src) = r.w.panel_ready() {
            r.w.next_panel(src);
        }
    }

    impl Case {
        fn ask(&self, r: &mut Rig, appid: u32) {
            r.w.handle((self.job)(appid));
            work(r);
        }

        fn cached(&self, r: &Rig, appid: u32) -> Cached {
            r.w.cache.get(appid, self.src, now_secs()).unwrap()
        }
    }

    #[test]
    fn asked_once_until_it_expires_and_told_when_kept() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(200, c.some));
            c.ask(&mut r, 10);
            assert_eq!(r.events(), [(c.told)(10)]);
            assert_eq!(c.cached(&r, 10), Cached::Fresh(c.some.into()));
            c.ask(&mut r, 10);
            assert_eq!(r.events(), []);
            assert_eq!(*r.net.calls.borrow(), [source_url(c.src, 10)]);
            r.w.cache.age_for_test(c.src, c.holds - 60);
            c.ask(&mut r, 10);
            assert_eq!(r.net.calls_to(c.api), 1);
            r.w.cache.age_for_test(c.src, 60);
            c.ask(&mut r, 10);
            assert_eq!(r.net.calls_to(c.api), 2);
        }
    }

    /// Going through the games quickly asks only for the one that is still shown.
    #[test]
    fn only_the_latest_game_is_asked() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(200, c.some));
            r.w.handle((c.job)(10));
            c.ask(&mut r, 20);
            assert_eq!(*r.net.calls.borrow(), [source_url(c.src, 20)]);
        }
    }

    /// They do not take each other's place, and one that fails does not hold up the other.
    #[test]
    fn both_are_asked_for_one_game() {
        let mut r = Rig::new();
        let [rates, news, _] = CASES;
        r.net.route(rates.api, reply(429, ""));
        r.net.route(news.api, reply(200, news.some));
        r.w.handle((rates.job)(10));
        r.w.handle((news.job)(10));
        assert_eq!(r.w.panel_ready_first(), Some(rates.src));
        r.w.next_panel(rates.src);
        assert_eq!(r.w.panel_ready_first(), None, "the host is paused");
        r.clock.advance(Duration::from_secs(60));
        assert_eq!(r.w.panel_ready_first(), Some(news.src), "its first try");
        r.w.next_panel(news.src);
        assert_eq!(r.events(), [(news.told)(10)]);
        assert_eq!(r.w.panel_ready_first(), None);
        assert_eq!(r.w.panel_ready(), Some(rates.src));
    }

    #[test]
    fn nothing_is_an_answer() {
        for c in CASES {
            for (status, body) in [(403, c.nothing), (200, c.nothing), (200, c.none)] {
                let mut r = Rig::new();
                r.net.route(c.api, reply(status, body));
                c.ask(&mut r, 10);
                assert_eq!(r.events(), [(c.told)(10)]);
                assert_eq!(c.cached(&r, 10), Cached::Fresh(body.into()));
            }
        }
    }

    #[test]
    fn a_failure_keeps_the_old_data_and_waits_an_hour() {
        for c in CASES {
            for (status, body, why) in [
                (500, "", "500"),
                (500, "{}", "500"),
                (404, "{}", "404"),
                (403, "<html>", "403"),
                (403, c.some, "403"),
                (200, "<html>", "Could not understand the reply"),
            ] {
                let mut r = Rig::new();
                put(&r.w.cache, 10, c.src, c.some, 0);
                r.net.route(c.api, reply(status, body));
                c.ask(&mut r, 10);
                let evs = r.events();
                let [Event::Error(message), told @ ..] = &evs[..] else {
                    panic!("{status} {body}: {evs:?}");
                };
                assert!(message.starts_with(c.failed), "{message}");
                assert!(message.contains(why), "{message}");
                assert_eq!(told, c.told_no_news(10), "nothing is on its way now");
                assert_eq!(c.cached(&r, 10), Cached::FailedRecently);
                let kept = r.w.cache.body(10, c.src).unwrap();
                assert_eq!(kept.as_deref(), Some(c.some));
                c.ask(&mut r, 10);
                assert_eq!(r.net.calls_to(c.api), 1);
                r.w.cache.age_for_test(c.src, HOUR);
                c.ask(&mut r, 10);
                assert_eq!(r.net.calls_to(c.api), 2);
            }
        }
    }

    /// The endpoint is not documented: a reply of another shape does not count as "no DLC".
    #[test]
    fn a_dlc_reply_of_another_shape_is_a_failure() {
        let [.., c] = CASES;
        let other_game = r#"{"response":{"dlc_lists":[{"parent_appid":11}]}}"#;
        for body in ["{}", r#"{"response":{}}"#, other_game] {
            let mut r = Rig::new();
            r.net.route(c.api, reply(200, body));
            c.ask(&mut r, 10);
            assert_eq!(Rig::errors_containing(&r.events(), c.failed), 1, "{body}");
            assert_eq!(c.cached(&r, 10), Cached::FailedRecently);
            assert_eq!(r.w.cache.body(10, c.src).unwrap(), None);
        }
    }

    /// Steam's 403 for a game it has nothing for does not take away data that is known; its empty
    /// list does.
    #[test]
    fn a_refusal_keeps_known_data_and_waits_an_hour() {
        for c in CASES {
            for (old, status, body, kept) in [
                (c.some, 403, c.nothing, true),
                (c.some, 200, c.none, false),
                (c.none, 403, c.nothing, false),
            ] {
                let mut r = Rig::new();
                put(&r.w.cache, 10, c.src, old, 0);
                r.net.route(c.api, reply(status, body));
                c.ask(&mut r, 10);
                let stored = r.w.cache.body(10, c.src).unwrap();
                if !kept {
                    assert_eq!(r.events(), [(c.told)(10)]);
                    assert_eq!(stored.as_deref(), Some(body));
                    continue;
                }
                assert_eq!(r.events(), c.told_no_news(10), "no error");
                assert_eq!(stored.as_deref(), Some(old));
                c.ask(&mut r, 10);
                assert_eq!(r.net.calls_to(c.api), 1);
                r.w.cache.age_for_test(c.src, HOUR);
                c.ask(&mut r, 10);
                assert_eq!(r.net.calls_to(c.api), 2);
            }
        }
    }

    /// "Update" asks again for the data of a game that has been looked at, not of any other, and
    /// does not take the place of the game that is shown and still waits.
    #[test]
    fn update_asks_again_but_not_before_the_game_shown() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(200, c.some));
            let force = |r: &mut Rig, appid| {
                r.w.handle(Job::ForceOne(Lang::ZhTw, appid));
                assert!(r.w.panel.keys().all(|src| *src == c.src));
                r.w.panel.get(&c.src).copied()
            };
            assert_eq!(force(&mut r, 20), None, "never looked at");
            c.ask(&mut r, 20);
            assert_eq!(force(&mut r, 20), Some(20));
            work(&mut r);
            assert_eq!(
                r.net.calls_to(c.api),
                2,
                "asked although it had not expired"
            );
            r.w.cache.put_failed(30, c.src, now_secs()).unwrap();
            assert_eq!(force(&mut r, 30), Some(30), "failed lately");
            r.w.handle((c.job)(10));
            assert_eq!(force(&mut r, 20), Some(10));
            work(&mut r);
            assert_eq!(r.net.calls_to(c.api), 3);
            c.ask(&mut r, 20);
            assert_eq!(r.net.calls_to(c.api), 4, "when it is looked at again");
        }
    }

    /// A list's request without an answer does not put the opened game behind other work, nor the
    /// game's request the list; a reply to either ends both waits.
    #[test]
    fn the_panel_and_the_list_wait_for_their_own_failures() {
        let [_, news, _] = CASES;
        for bad in [reply(429, ""), Reply::Network] {
            let mut r = Rig::new();
            r.net.route(news.api, bad);
            r.w.handle(Job::NewsOf(vec![1]));
            let list = r.w.list_ready_first().unwrap();
            let again = |r: &mut Rig| {
                r.clock.advance(Duration::from_secs(60));
                r.w.probe_network();
            };
            r.w.next_in_list(list);
            again(&mut r);
            r.w.handle((news.job)(2));
            assert_eq!(r.w.panel_ready_first(), Some(news.src), "its first try");
            assert_eq!(r.w.list_ready_first(), None);
            r.w.next_panel(news.src);
            again(&mut r);
            assert_eq!(r.w.panel_ready_first(), None);
            r.clock.advance(Duration::from_secs(180));
            assert_eq!(r.w.panel_ready_first(), None);
            assert_eq!(
                r.w.list_ready_first(),
                Some(list),
                "5 minutes after its own"
            );
            r.net.route(news.api, reply(200, news.none));
            r.w.next_in_list(list);
            assert_eq!(r.w.panel_ready_first(), Some(news.src));
        }
    }

    /// While it keeps failing it goes before other work once in RETRY, whatever is opened; once
    /// the host answers, at once again.
    #[test]
    fn a_failing_request_goes_first_once_in_five_minutes() {
        for c in CASES {
            for bad in [reply(429, ""), Reply::Network] {
                let mut r = Rig::new();
                r.net.route(c.api, bad.clone());
                assert!(r.w.has_its_turn(Asker::Panel, c.src));
                c.ask(&mut r, 1);
                for (calls, shown) in [(1, 1), (2, 2), (3, 3)] {
                    assert_eq!(r.net.calls_to(c.api), calls);
                    r.clock.advance(Duration::from_secs(60));
                    r.w.probe_network();
                    r.w.handle((c.job)(shown));
                    assert_eq!(r.w.panel_ready(), Some(c.src), "{shown}");
                    assert_eq!(r.w.panel_ready_first(), None, "{shown}");
                    r.clock.advance(Duration::from_secs(239));
                    assert_eq!(r.w.panel_ready_first(), None, "{shown}");
                    r.clock.advance(Duration::from_secs(1));
                    assert_eq!(r.w.panel_ready_first(), Some(c.src), "{shown}");
                    work(&mut r);
                }
                r.clock.advance(Duration::from_secs(60));
                r.w.probe_network();
                r.net.route(c.api, reply(200, c.some));
                assert!(!r.w.has_its_turn(Asker::Panel, c.src));
                work(&mut r);
                assert!(r.w.has_its_turn(Asker::Panel, c.src));
            }
        }
    }

    /// Any reply ends the wait behind other work, also one that is of no use or cannot be kept.
    #[test]
    fn any_reply_makes_the_next_request_go_first_again() {
        for c in CASES {
            for (status, body, writes_fail) in [
                (403, c.nothing, false),
                (500, "", false),
                (200, c.some, true),
            ] {
                let mut r = Rig::new();
                put(&r.w.cache, 10, c.src, c.some, 0);
                r.net.route(c.api, reply(429, ""));
                c.ask(&mut r, 10);
                r.clock.advance(Duration::from_secs(60));
                if writes_fail {
                    r.w.cache.fail_writes_for_test();
                }
                r.net.route(c.api, reply(status, body));
                assert_eq!(r.w.panel_ready_first(), None);
                work(&mut r);
                r.w.handle((c.job)(20));
                assert_eq!(r.w.panel_ready_first(), Some(c.src), "{status} {body}");
            }
        }
    }

    /// An outage is said once, not again for the next games; the next outage is said again.
    #[test]
    fn a_run_of_failures_is_reported_once() {
        for c in CASES {
            for (bad, why) in [
                (reply(503, ""), c.failed),
                (Reply::Network, "Network error"),
            ] {
                let mut r = Rig::new();
                let mut said = |bad: &Reply, appid| {
                    r.net.route(c.api, bad.clone());
                    // The 30 seconds between two reports of a kind are over.
                    r.w.last_error.clear();
                    r.w.probe_network();
                    c.ask(&mut r, appid);
                    Rig::errors_containing(&r.events(), why)
                };
                assert_eq!(said(&bad, 1), 1);
                assert_eq!(said(&bad, 2), 0);
                assert_eq!(said(&bad, 3), 0);
                assert_eq!(said(&reply(200, c.some), 4), 0);
                assert_eq!(said(&bad, 5), 1);
            }
        }
    }

    #[test]
    fn cache_errors_are_reported() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(200, c.some));
            r.w.cache.fail_writes_for_test();
            for (appid, said) in [(10, 1), (20, 0)] {
                r.w.last_error.clear();
                c.ask(&mut r, appid);
                let evs = r.events();
                assert_eq!(evs.len(), said, "not told as fetched: {evs:?}");
                let why = "Could not write to the cache";
                assert_eq!(Rig::errors_containing(&evs, why), said);
            }
            r.w.cache.fail_reads_for_test();
            for (appid, said) in [(1, 1), (2, 0)] {
                r.w.last_error.clear();
                c.ask(&mut r, appid);
                let why = "Could not read the cache";
                assert_eq!(Rig::errors_containing(&r.events(), why), said);
            }
            assert_eq!(r.net.calls_to(c.api), 2, "not asked without a cache");
        }
    }

    /// The panel would read the list again at each event, and ask again.
    #[test]
    fn a_failure_that_cannot_be_noted_is_not_told() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(500, ""));
            r.w.cache.fail_writes_for_test();
            c.ask(&mut r, 10);
            assert!(!r.events().contains(&(c.told)(10)));
            assert_eq!(r.net.calls_to(c.api), 1);
        }
    }

    #[test]
    fn rate_limit_waits_then_continues() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, reply(429, ""));
            c.ask(&mut r, 10);
            assert_eq!(r.net.calls_to(c.api), 1);
            assert!(r.w.panel_waiting(), "waits for the pause to end");
            assert!(!r.w.needs_probe());
            assert_eq!(r.events(), []);
            r.net.route(c.api, reply(200, c.some));
            r.clock.advance(Duration::from_secs(60));
            work(&mut r);
            assert_eq!(r.events(), [(c.told)(10)]);
        }
    }

    #[test]
    fn an_unreachable_host_is_asked_again_by_the_probe() {
        for c in CASES {
            let mut r = Rig::new();
            r.net.route(c.api, Reply::Network);
            assert!(!r.w.needs_probe());
            let before = r.w.net_tried;
            c.ask(&mut r, 10);
            assert_eq!(r.net.calls_to(c.api), 1);
            assert!(r.w.net_tried > before, "the probe waits from now");
            assert!(r.w.net_failed.is_empty(), "no store data is asked for it");
            assert!(r.w.needs_probe());
            c.ask(&mut r, 20);
            assert_eq!(r.net.calls_to(c.api), 1, "still unreachable");
            r.net.route(c.api, reply(200, c.some));
            r.w.probe_network();
            assert!(!r.w.needs_probe());
            r.events();
            work(&mut r);
            assert_eq!(r.events(), [(c.told)(20)]);
        }
    }
}
