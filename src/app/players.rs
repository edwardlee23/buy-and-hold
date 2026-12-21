//! The number of players in each game now: which games to ask it for, and what the rows show.

use super::App;
use super::data::now_secs;
use super::format::Pending;
use crate::cache::{Cache, Cached, Source as CacheSource};
use crate::fetch::parse::parse_players;
use crate::model::{Filter, SortField, filter_rows};
use crate::settings::Layout;
use crate::worker::Job;

/// A count older than this (1 day) does not say who is playing now: it counts as no data. A
/// younger one shows until the next one comes, also when it is due for a new request.
const COUNT_MAX_AGE_SECS: i64 = 86_400;

/// The column's id in columns::COLUMNS.
const COLUMN: &str = "players";

/// The count to show for a game, and whether one is still to be fetched.
pub(super) fn players_of(cache: &Cache, appid: u32, now: i64) -> (Option<u32>, bool) {
    let src = CacheSource::Players;
    match cache.recent_body(appid, src, COUNT_MAX_AGE_SECS, now) {
        Ok(Some(body)) => (parse_players(&body).ok().flatten(), false),
        _ => {
            let next = cache.get(appid, src, now);
            (None, matches!(next, Ok(Cached::Missing | Cached::Stale(_))))
        }
    }
}

impl App {
    /// Whether anything on screen needs the counts: the table's column (unless its saved width
    /// folds it away), a sort level or the filter.
    fn players_wanted(&self) -> bool {
        let s = &self.settings;
        let column = s.layout == Layout::Table && s.column_widths.get(COLUMN) != Some(&0);
        column
            || s.filter.min_players.is_some()
            || s.sort.iter().any(|k| k.field == SortField::Players)
    }

    /// What is still on its way for a row; a count is not when nothing asks for it.
    pub(super) fn pending_for(&self, appid: u32) -> Pending {
        let mut pending = self.pending.get(&appid).copied().unwrap_or_default();
        pending.players &= self.players_wanted();
        pending
    }

    /// The games to ask the count for: those in the list, in its order. The threshold on the
    /// count itself is left out, as it hides every game without a count.
    fn players_ids(&self) -> Vec<u32> {
        if !self.players_wanted() {
            return Vec::new();
        }
        let filter = Filter {
            min_players: None,
            ..self.settings.filter.clone()
        };
        filter_rows(&self.rows, &filter, &self.filter_context())
            .into_iter()
            .map(|r| r.appid)
            .collect()
    }

    /// Asks the worker for the counts of the games shown, after everything else it has to do; it
    /// skips the ones it asked for within the hour. The same games as last time are not sent
    /// again within the hour, so the worker goes on where it is.
    pub(super) fn request_players(&mut self) {
        let ids = self.players_ids();
        let (last, at) = &self.players_asked;
        let recent = (0..CacheSource::Players.ttl_secs()).contains(&(now_secs() - at));
        if ids == *last && (recent || ids.is_empty()) {
            return;
        }
        self.send_players(ids);
    }

    /// The user asked for new data: the counts that are over an hour old are asked for again.
    pub(super) fn refresh_players(&mut self) {
        let ids = self.players_ids();
        self.send_players(ids);
    }

    /// The user asked for new data of one game: its count comes first, also when no other is
    /// wanted, as the details panel shows it.
    pub(super) fn force_players(&mut self, appid: u32) {
        let mut ids = self.players_ids();
        ids.retain(|id| *id != appid);
        ids.insert(0, appid);
        self.send_players(ids);
    }

    fn send_players(&mut self, ids: Vec<u32>) {
        self.players_asked = (ids.clone(), now_secs());
        self.send(Job::Players(ids));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use serde_json::json;

    use super::super::test_app::{add_collection, app, col};
    use super::*;
    use crate::model::SortKey;
    use crate::settings::CollectionChoice;
    use crate::worker::Event;

    const HOUR: i64 = 3_600;

    fn count(n: u32) -> String {
        json!({"response": {"player_count": n, "result": 1}}).to_string()
    }

    fn put(app: &App, appid: u32, body: &str, at: i64) {
        let cache = app.cache.as_ref().unwrap();
        cache.put_ok(appid, CacheSource::Players, body, at).unwrap();
    }

    /// What the front end sends.
    fn send(app: &mut App, action: serde_json::Value) {
        app.act(serde_json::from_value(action).unwrap());
    }

    /// The sets of games asked for since the last call.
    fn asked(jobs: &Receiver<Job>) -> Vec<Vec<u32>> {
        jobs.try_iter()
            .filter_map(|j| match j {
                Job::Players(ids) => Some(ids),
                _ => None,
            })
            .collect()
    }

    fn cell(app: &App, appid: u32) -> String {
        let rows = serde_json::to_value(app.table()).unwrap();
        let rows = rows.as_array().unwrap();
        let row = rows.iter().find(|r| r["id"] == appid).unwrap();
        row["c"][4].as_str().unwrap().into()
    }

    fn detail(app: &App, appid: u32) -> String {
        let details = serde_json::to_value(app.details(appid).unwrap()).unwrap();
        let fields = details["fields"].as_array().unwrap();
        let field = fields.iter().find(|f| f["id"] == "players").unwrap();
        field["value"].as_str().unwrap().into()
    }

    #[test]
    fn a_count_shows_for_a_day_and_no_count_is_no_data() {
        let cache = Cache::open_in_memory().unwrap();
        let src = CacheSource::Players;
        let now = 100 * COUNT_MAX_AGE_SECS;
        let at = |id, age| players_of(&cache, id, now + age);
        assert_eq!(at(1, 0), (None, true), "not asked yet");
        cache.put_ok(1, src, &count(7), now).unwrap();
        assert_eq!(at(1, 0), (Some(7), false));
        assert_eq!(
            at(1, 2 * HOUR),
            (Some(7), false),
            "until the next one comes"
        );
        assert_eq!(at(1, COUNT_MAX_AGE_SECS - 1), (Some(7), false));
        assert_eq!(
            at(1, COUNT_MAX_AGE_SECS),
            (None, true),
            "too old to say now"
        );
        // Failed: the count stays for its day, and then nothing is on its way.
        cache.put_failed(1, src, now + HOUR).unwrap();
        assert_eq!(at(1, 2 * HOUR), (Some(7), false));
        assert_eq!(at(1, COUNT_MAX_AGE_SECS), (None, false));
        cache
            .put_ok(2, src, r#"{"response":{"result":42}}"#, now)
            .unwrap();
        assert_eq!(at(2, 2 * HOUR), (None, false), "Steam has no count");
        cache.put_failed(3, src, now).unwrap();
        assert_eq!(at(3, 0), (None, false));
    }

    #[test]
    fn the_games_shown_are_asked_for_in_their_order() {
        let (mut app, jobs, ev) = app();
        app.settings.sort = vec![SortKey {
            field: SortField::Name,
            descending: true,
        }];
        app.rebuild_all(true);
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            matches!(&sent[..], [Job::Prices(..), Job::Refresh(..), Job::Players(ids)] if ids == &[1, 2]),
            "after the store data and prices"
        );
        assert_eq!((cell(&app, 1), cell(&app, 2)), ("…".into(), "…".into()));
        put(&app, 2, &count(1_234), now_secs());
        ev.send(Event::AppUpdated(2)).unwrap();
        app.handle_events();
        assert_eq!((cell(&app, 1), cell(&app, 2)), ("…".into(), "1,234".into()));
        assert!(asked(&jobs).is_empty(), "the worker goes on by itself");
        send(&mut app, json!({"type": "add_sort", "field": "Players"}));
        send(
            &mut app,
            json!({"type": "header", "field": "Players", "shift": false}),
        );
        assert_eq!(asked(&jobs), [[2, 1]], "in the new order");
    }

    /// Only a new set, an hour gone by or the user makes a new job.
    #[test]
    fn the_same_games_are_sent_again_only_after_an_hour_or_on_request() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        assert_eq!(asked(&jobs), [[1, 2]]);
        app.rebuild_all(true);
        assert!(asked(&jobs).is_empty());
        app.players_asked.1 -= HOUR - 10;
        app.rebuild_all(false);
        assert!(asked(&jobs).is_empty());
        app.players_asked.1 -= 10;
        app.rebuild_all(false);
        assert_eq!(asked(&jobs), [[1, 2]]);
        // The clock was set back.
        app.players_asked.1 += 100;
        app.rebuild_all(false);
        assert_eq!(asked(&jobs), [[1, 2]]);
        send(&mut app, json!({"type": "refresh"}));
        assert_eq!(asked(&jobs), [[1, 2]]);
        send(&mut app, json!({"type": "force", "id": 2}));
        assert_eq!(asked(&jobs), [[2, 1]], "that game first, once");
        add_collection(&mut app, col("uc-b", &[3], false));
        app.settings.collection = CollectionChoice::One("uc-b".into());
        app.rebuild_all(false);
        assert_eq!(asked(&jobs), [[3]]);
        app.settings.collection = CollectionChoice::One("uc-gone".into());
        app.collections = crate::state::Source::Ready(Vec::new());
        for _ in 0..2 {
            app.players_asked.1 -= 2 * HOUR;
            app.rebuild_all(false);
        }
        assert_eq!(asked(&jobs), [[0_u32; 0]], "nothing to ask is said once");
    }

    /// A threshold hides the games without a count: were they left out, no count would ever come.
    #[test]
    fn the_filter_narrows_what_is_asked_but_not_by_the_count() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        asked(&jobs);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"min_players": 5}}),
        );
        assert!(app.visible().is_empty());
        assert_eq!(app.players_ids(), [1, 2]);
        assert!(asked(&jobs).is_empty(), "already being asked for");
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": "App 2"}}),
        );
        assert_eq!(asked(&jobs), [[2]]);
        send(&mut app, json!({"type": "clear_extra"}));
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": ""}}),
        );
        assert_eq!(asked(&jobs), [[1, 2]]);
    }

    /// Nothing is asked for while nothing shows it, and then nothing counts as on its way.
    #[test]
    fn counts_are_asked_only_when_something_needs_them() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        asked(&jobs);
        assert_eq!(detail(&app, 1), "…");
        app.take_changes();
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        assert_eq!(asked(&jobs), [[0_u32; 0]], "stops");
        assert_eq!(app.take_changes(), Some(true), "the pending mark is gone");
        assert_eq!(detail(&app, 1), "No data");
        send(&mut app, json!({"type": "force", "id": 1}));
        assert_eq!(asked(&jobs), [[1]], "its details show the count");
        send(&mut app, json!({"type": "add_sort", "field": "Players"}));
        assert_eq!(asked(&jobs), [[1, 2]]);
        send(&mut app, json!({"type": "remove_sort", "field": "Players"}));
        assert_eq!(asked(&jobs), [[0_u32; 0]]);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"min_players": 5}}),
        );
        assert_eq!(asked(&jobs), [[1, 2]]);
        send(&mut app, json!({"type": "clear_extra"}));
        assert_eq!(asked(&jobs), [[0_u32; 0]]);
        send(&mut app, json!({"type": "layout", "layout": "Table"}));
        assert_eq!(asked(&jobs), [[1, 2]]);
        // Folded away, then wide again.
        let widths = |width: u16| {
            let widths: Vec<_> = (super::super::columns::COLUMNS.iter())
                .map(|c| (c.id == COLUMN).then_some(width))
                .collect();
            json!({"type": "column_widths", "widths": widths})
        };
        send(&mut app, widths(0));
        assert_eq!(asked(&jobs), [[0_u32; 0]]);
        send(&mut app, widths(80));
        assert_eq!(asked(&jobs), [[1, 2]]);
    }
}
