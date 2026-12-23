//! The names of the DLC of the game shown in the details panel: the same GetItems batches, and the same
//! cache entries, as the store data of the games.

use super::batch::STORE_BATCH;
use super::keyless::Asker;
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;

/// The DLC still to be asked for, and their game.
pub(super) struct DlcNames {
    pub(super) game: u32,
    pub(super) ids: Vec<u32>,
}

impl Worker {
    /// There is something to ask for, and the host can be reached.
    pub(super) fn dlc_names_waiting(&self) -> bool {
        self.dlc_names.is_some() && self.keyless_reachable()
    }

    /// The next batch can be asked for now, once there is no other work.
    pub(super) fn dlc_names_ready(&self) -> bool {
        self.dlc_names.is_some() && self.keyless_ready()
    }

    /// It can be asked for before other work: not right after another one, so that a game with
    /// hundreds of DLC does not hold up the rest, and not for a while after one without an answer.
    pub(super) fn dlc_names_ready_first(&self) -> bool {
        let src = Source::StoreItems(self.lang);
        self.dlc_turn && self.dlc_names_ready() && self.has_its_turn(Asker::Panel, src)
    }

    /// Asks for one batch of those that the cache has no fresh answer for, and tells the UI once it
    /// is in the cache. One that the store has nothing for is not asked again until that expires,
    /// and no other source is tried for it.
    pub(super) fn next_dlc_names(&mut self) {
        let Some(DlcNames { game, mut ids }) = self.dlc_names.take() else {
            return;
        };
        let src = Source::StoreItems(self.lang);
        let now = now_secs();
        ids.retain(|&id| {
            let stored = self.cache.get(id, src, now);
            matches!(stored, Ok(Cached::Missing | Cached::Stale(_)))
        });
        if ids.is_empty() {
            return;
        }
        self.dlc_turn = false;
        let rest = ids.split_off(ids.len().min(STORE_BATCH));
        let fetched = self.fetch_items(src, &ids);
        self.note_turn(Asker::Panel, src, &fetched);
        match fetched {
            Ok(stored) => {
                self.keyless_reported.remove(&src);
                if !rest.is_empty() {
                    self.dlc_names = Some(DlcNames { game, ids: rest });
                }
                if stored {
                    self.send(Event::Dlc(game));
                }
            }
            Err(e) => {
                if matches!(e, FetchError::Network(_)) {
                    self.keyless_unreachable(src, &super::source::source_url(src, game), &e);
                }
                ids.extend(rest);
                self.dlc_names = Some(DlcNames { game, ids });
            }
        }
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

    const API: &str = "GetItems";
    const SRC: Source = Source::StoreItems(Lang::ZhTw);

    /// GetItems knows 1 and 2, and none of the others that are asked for.
    const REPLY: &str = r#"{"response":{"store_items":[
        {"appid":1,"id":1,"success":1,"visible":true,"name":"One"},
        {"appid":2,"id":2,"success":1,"visible":true,"name":"Two"},
        {"appid":0,"id":3,"success":15,"name":""}]}}"#;

    fn names(ids: impl IntoIterator<Item = u32>) -> Job {
        Job::DlcNames {
            lang: Lang::ZhTw,
            game: 10,
            ids: ids.into_iter().collect(),
        }
    }

    /// How often the panel's game was told of names since the last call.
    fn told(r: &Rig) -> usize {
        let evs = r.events();
        evs.iter().filter(|e| **e == Event::Dlc(10)).count()
    }

    fn left(r: &Rig) -> usize {
        r.w.dlc_names.as_ref().map_or(0, |d| d.ids.len())
    }

    fn work(r: &mut Rig) {
        while r.w.dlc_names_ready() {
            r.w.next_dlc_names();
        }
    }

    #[test]
    fn only_those_without_a_fresh_answer_are_asked_once() {
        let mut r = Rig::new();
        r.net.route(API, Reply::ok(REPLY));
        put(&r.w.cache, 4, SRC, "{}", now_secs());
        put(&r.w.cache, 2, SRC, "{}", 0);
        r.w.handle(names([1, 2, 3, 4]));
        assert!(r.w.dlc_names_waiting());
        work(&mut r);
        assert!(!r.w.dlc_names_waiting());
        assert_eq!(told(&r), 1);
        let asked = crate::fetch::http::store_items_url(&[1, 2, 3], Lang::ZhTw);
        assert_eq!(*r.net.calls.borrow(), [asked], "nothing else is asked for");
        let cached = |id| r.w.cache.get(id, SRC, now_secs()).unwrap();
        assert!(matches!(cached(1), Cached::Fresh(b) if b.contains("One")));
        assert!(matches!(cached(2), Cached::Fresh(b) if b.contains("Two")));
        assert!(!matches!(cached(3), Cached::Missing | Cached::Stale(_)));
        r.w.handle(names([1, 2, 3, 4]));
        work(&mut r);
        assert_eq!(r.net.calls_to(API), 1);
        assert_eq!(r.events(), []);
    }

    /// Hundreds are asked for in batches, and other work goes between them.
    #[test]
    fn a_long_list_takes_turns_with_other_work() {
        let mut r = Rig::new();
        r.net.route(API, Reply::ok(REPLY));
        r.w.handle(names(1..=120));
        for (rest, calls) in [(70, 1), (20, 2), (0, 3)] {
            assert!(r.w.dlc_names_ready_first());
            r.w.next_dlc_names();
            assert_eq!((left(&r), r.net.calls_to(API)), (rest, calls));
            assert_eq!(told(&r), 1);
            assert!(!r.w.dlc_names_ready_first(), "others have their turn");
            assert_eq!(r.w.dlc_names_ready(), rest > 0);
            r.w.dlc_turn = true;
        }
    }

    #[test]
    fn those_of_another_game_or_language_take_their_place() {
        let mut r = Rig::new();
        r.w.handle(names(1..=120));
        r.w.handle(names([7]));
        assert_eq!(left(&r), 1);
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![]));
        assert_eq!(left(&r), 1);
        r.w.handle(Job::Refresh(Lang::En, vec![]));
        assert_eq!(left(&r), 0);
        r.w.next_dlc_names();
        assert_eq!(r.net.calls_to(API), 0);
    }

    /// Without an answer all of them stay, behind other work for 5 minutes, and none goes into the
    /// queue of the store data.
    #[test]
    fn without_an_answer_they_wait_and_are_asked_again() {
        for bad in [Reply::status(429), Reply::Network] {
            let mut r = Rig::new();
            r.net.route(API, bad.clone());
            r.w.handle(names(1..=60));
            work(&mut r);
            assert_eq!((left(&r), r.net.calls_to(API)), (60, 1));
            let network = matches!(bad, Reply::Network);
            assert_eq!(r.w.needs_probe(), network);
            assert_eq!(r.w.dlc_names_waiting(), !network);
            assert!(r.w.net_failed.is_empty());
            let said = Rig::errors_containing(&r.events(), "Network error");
            assert_eq!(said, usize::from(network));
            r.clock.advance(Duration::from_secs(60));
            r.w.probe_network();
            r.w.dlc_turn = true;
            assert!(r.w.dlc_names_ready());
            assert!(!r.w.dlc_names_ready_first());
            r.clock.advance(Duration::from_secs(240));
            assert!(r.w.dlc_names_ready_first());
            r.net.route(API, Reply::ok(REPLY));
            r.w.next_dlc_names();
            assert_eq!(left(&r), 10);
            assert_eq!(told(&r), 1);
            r.w.dlc_turn = true;
            assert!(r.w.dlc_names_ready_first(), "it answers again");
        }
    }

    /// An outage is said once; after an answer the next one is said again.
    #[test]
    fn an_outage_is_reported_once() {
        let mut r = Rig::new();
        for (id, reply, said) in [
            (1, Reply::Network, 1),
            (5, Reply::Network, 0),
            (6, Reply::ok(REPLY), 0),
            (7, Reply::Network, 1),
        ] {
            r.net.route(API, reply);
            r.w.last_error.clear();
            r.w.probe_network();
            r.w.handle(names([id]));
            work(&mut r);
            let errors = Rig::errors_containing(&r.events(), "Network error");
            assert_eq!(errors, said, "{id}");
        }
    }

    /// Else the panel would read the list, and ask for the names, again and again.
    #[test]
    fn nothing_is_told_when_the_cache_cannot_be_written_or_read() {
        let mut r = Rig::new();
        r.net.route(API, Reply::ok(REPLY));
        r.w.cache.fail_writes_for_test();
        r.w.handle(names([1]));
        work(&mut r);
        assert_eq!(r.net.calls_to(API), 1);
        assert!(!r.events().contains(&Event::Dlc(10)));
        r.w.cache.fail_reads_for_test();
        r.w.handle(names([2]));
        work(&mut r);
        assert_eq!(r.net.calls_to(API), 1);
    }
}
