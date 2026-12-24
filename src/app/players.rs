//! The number of players in each game now: which games to ask it for, and what the rows show.
//! What is asked for the table's last update (news.rs) is looked up along with it.

use std::collections::HashSet;

use chrono::Local;

use super::App;
use super::data::now_secs;
use super::format::{Pending, group_thousands, or_status};
use crate::cache::{Cache, Cached, Due, Source as CacheSource};
use crate::fetch::parse::parse_players;
use crate::filter::Bounds;
use crate::model::{Filter, GameRow, SortField, filter_rows};
use crate::settings::Layout;
use crate::t;
use crate::worker::Job;

/// A count older than this (1 day) does not say who is playing now: it counts as no data. A
/// younger one shows until the next one comes, also when it is due for a new request.
const COUNT_MAX_AGE_SECS: i64 = 86_400;

/// While the window is open, the games are looked through for old counts this often, in seconds.
const CHECK_SECS: i64 = 60;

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
    /// Whether the table's column is shown (unless the user hides it), or a sort level uses it.
    pub(super) fn shows(&self, column: &str, field: SortField) -> bool {
        let s = &self.settings;
        (s.layout == Layout::Table && s.column_shown(column))
            || s.sort.iter().any(|k| k.field == field)
    }

    /// Whether anything on screen needs the counts.
    fn players_wanted(&self) -> bool {
        self.shows(COLUMN, SortField::Players) || self.settings.filter.min_players.is_some()
    }

    /// What is still on its way for a row; a count is not when nothing asks for it, and is when
    /// the user asked for new data of the game.
    pub(super) fn pending_for(&self, appid: u32) -> Pending {
        let mut pending = self.pending.get(&appid).copied().unwrap_or_default();
        let forced = self.players_forced.contains(&appid);
        pending.players = forced || (pending.players && self.players_wanted());
        pending.updated &= self.updates_wanted();
        pending
    }

    /// The count in the details, from the cache: with cards nothing else keeps the age of the
    /// row's count in mind. "Not fetched" is one that nothing has asked for, not one that Steam
    /// does not have.
    pub(super) fn players_text(&self, row: &GameRow) -> String {
        let (players, due) = match &self.cache {
            Some(cache) => players_of(cache, row.appid, now_secs()),
            None => (None, false),
        };
        let forced = self.players_forced.contains(&row.appid);
        if players.is_none() && due && !forced && self.jobs.is_some() && !self.players_wanted() {
            return t!("value.not_fetched");
        }
        let due = due && self.jobs.is_some();
        or_status(players.map(group_thousands), forced || due)
    }

    /// The games in the list, in its order. The conditions on what is asked for here are left out,
    /// as they hide every game without a count or an update.
    fn asked_rows(&self) -> Vec<&GameRow> {
        let filter = Filter {
            min_players: None,
            updated_within: None,
            not_updated_for: None,
            ..self.settings.filter.clone()
        };
        filter_rows(&self.rows, &filter, &self.filter_context())
    }

    /// Asks the worker for the counts and last updates that are due by now, after everything else it
    /// has to do: first those the user asked for, then the missing ones, then the oldest. The new
    /// set takes the place of what is left of the last one, so nothing piles up.
    pub(super) fn request_players(&mut self) {
        if self.jobs.is_none() {
            return;
        }
        let now = now_secs();
        self.players_checked = now;
        self.players_changed = false;
        let wanted = self.players_wanted();
        let rows = self.asked_rows();
        let shown: Vec<u32> = rows.iter().map(|r| r.appid).collect();
        let due = |src, ids: &[u32]| match &self.cache {
            // The worker reports a cache that cannot be read.
            Some(cache) => cache.due(src, ids, now).unwrap_or_default(),
            None => Due::default(),
        };
        let Due {
            games: counts,
            failed_recently,
        } = due(CacheSource::Players, &shown);
        let updates = if self.updates_wanted() {
            due(CacheSource::News, &self.without_update(&shown)).games
        } else {
            Vec::new()
        };
        // A game that one of the two hides for certain is not asked for the other. A value that is
        // missing or due may still change.
        let filter = &self.settings.filter;
        let bounds = Bounds::of(filter, Local::now().date_naive());
        let hidden = |due: &[(u32, Option<i64>)], hides: &dyn Fn(&GameRow) -> bool| {
            let due: HashSet<u32> = due.iter().map(|(id, _)| *id).collect();
            let sure = rows.iter().filter(|r| hides(r) && !due.contains(&r.appid));
            sure.map(|r| r.appid).collect::<HashSet<u32>>()
        };
        let by_count = hidden(&counts, &|r| {
            r.players.is_some() && r.players < filter.min_players
        });
        let by_update = hidden(&updates, &|r| {
            r.last_update.is_some() && !bounds.update_matches(r.last_update)
        });
        // Also when no count is wanted: the details may show one. And also when a new one is not asked
        // for yet, as the last request failed.
        self.drop_old_counts(counts.iter().chain(&failed_recently), now);
        let updates = updates.into_iter().map(|(id, _)| id);
        let updates = updates.filter(|id| !by_count.contains(id)).collect();
        let mut ids = self.players_forced.clone();
        if wanted {
            let rest = counts.into_iter().map(|(id, _)| id);
            ids.extend(
                rest.filter(|id| !self.players_forced.contains(id) && !by_update.contains(id)),
            );
        }
        self.send_lists(ids, updates);
    }

    /// Tells the worker which games to ask for their players and for their last update.
    fn send_lists(&mut self, ids: Vec<u32>, updates: Vec<u32>) {
        if self.worker_gone {
            // Said when a job could not be sent; not again every minute.
            return;
        }
        // Nothing to ask is said once, to stop.
        if !ids.is_empty() || self.players_asked {
            self.players_asked = !ids.is_empty();
            self.send(Job::Players(ids));
        }
        if !updates.is_empty() || self.updates_asked {
            self.updates_asked = !updates.is_empty();
            self.send(Job::NewsOf(updates));
        }
    }

    /// In a window that stays open a shown count may get too old before a new one comes.
    fn drop_old_counts<'a>(
        &mut self,
        stored: impl Iterator<Item = &'a (u32, Option<i64>)>,
        now: i64,
    ) {
        let recent = |at: i64| (0..COUNT_MAX_AGE_SECS).contains(&(now - at));
        let old: HashSet<u32> = stored
            .filter(|(_, at)| at.is_some_and(|at| !recent(at)))
            .map(|(id, _)| *id)
            .collect();
        let shown = |r: &GameRow| r.players.is_some() && old.contains(&r.appid);
        if self.rows.iter().any(shown) {
            self.update_rows(&old);
        }
    }

    /// What is shown changed, and with it perhaps the games to ask for. The next tick looks them
    /// up: that takes some milliseconds with thousands of games, which no action waits for.
    pub(super) fn players_change(&mut self) {
        self.players_changed = true;
    }

    /// After a change, and now and then, so an open window gets new counts by itself. Not while
    /// nobody can see them.
    pub(super) fn renew_players(&mut self) {
        let waited = !(0..CHECK_SECS).contains(&(now_secs() - self.players_checked));
        if self.window_shown && (self.players_changed || waited) {
            self.request_players();
        }
    }

    /// Whether the window can be seen, that is not minimized or hidden; the shell says so before
    /// each tick. Once it cannot, the worker stops what it was still to ask for the table, but not
    /// what the user asked for; when it is shown again, the next tick asks for the rest.
    pub fn set_window_shown(&mut self, shown: bool) {
        if self.window_shown && !shown {
            self.players_changed = true;
            self.send_lists(self.players_forced.clone(), Vec::new());
        }
        self.window_shown = shown;
    }

    /// The user asked for new data of one game: its count comes first, also when no other is
    /// wanted, as the details panel shows it.
    pub(super) fn force_players(&mut self, appid: u32) {
        if self.jobs.is_some() {
            self.players_forced.retain(|id| *id != appid);
            self.players_forced.insert(0, appid);
        }
        self.request_players();
    }

    /// The worker asked for these.
    pub(super) fn players_told(&mut self, ids: &[u32]) {
        self.players_forced.retain(|id| !ids.contains(id));
    }

    /// Why the minimum of the filter hides every game: none has a count that is recent enough.
    pub(crate) fn players_note(&self) -> Option<String> {
        self.settings.filter.min_players?;
        self.none_known(|r| r.players.is_none())
            .then(|| t!("cli.no_player_counts"))
    }

    /// Whether there are games in the list, and what a condition compares is missing for them all.
    pub(super) fn none_known(&self, missing: impl Fn(&GameRow) -> bool) -> bool {
        let rows = self.asked_rows();
        !rows.is_empty() && rows.into_iter().all(missing)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender};

    use serde_json::json;

    use super::super::test_app::{app, col};
    use super::*;
    use crate::cache::CacheLocation;
    use crate::fetch::http::testing::Reply;
    use crate::model::SortKey;
    use crate::steam::appinfo::AppMeta;
    use crate::worker::Event;
    use crate::worker::test_rig::Rig;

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

    /// The sets of games asked for since the last call, the next tick included.
    fn asked(app: &mut App, jobs: &Receiver<Job>) -> Vec<Vec<u32>> {
        app.renew_players();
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
        // Failed: the count stays for its day, and for an hour nothing is on its way.
        let day = COUNT_MAX_AGE_SECS;
        cache.put_failed(1, src, now + day - HOUR + 1).unwrap();
        assert_eq!(at(1, day - 1), (Some(7), false));
        assert_eq!(at(1, day), (None, false));
        assert_eq!(at(1, day + 1), (None, true));
        cache
            .put_ok(2, src, r#"{"response":{"result":42}}"#, now)
            .unwrap();
        assert_eq!(at(2, day - 1), (None, false), "Steam has no count");
        assert_eq!(at(2, day), (None, true));
        cache.put_failed(3, src, now).unwrap();
        assert_eq!(at(3, 0), (None, false));
    }

    #[test]
    fn the_games_shown_without_a_recent_count_are_asked_for() {
        let (mut app, jobs, ev) = app();
        app.settings.sort = vec![SortKey {
            field: SortField::Name,
            descending: true,
        }];
        app.rebuild_all(true);
        app.tick();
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
        assert!(
            asked(&mut app, &jobs).is_empty(),
            "the worker goes on by itself"
        );
        send(&mut app, json!({"type": "add_sort", "field": "Players"}));
        send(
            &mut app,
            json!({"type": "header", "field": "Players", "shift": false}),
        );
        assert_eq!(asked(&mut app, &jobs), [[1]], "2 is not due");
    }

    /// "Fetch again" does not wait for the next look at what is due.
    #[test]
    fn a_refresh_asks_for_the_counts_that_are_due() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        assert!(asked(&mut app, &jobs).is_empty(), "nothing changed");
        send(&mut app, json!({"type": "refresh"}));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
    }

    /// An App and a worker with one cache between them.
    fn app_and_worker() -> (App, Receiver<Job>, Sender<Event>, Rig) {
        let location = CacheLocation::new_shared_memory();
        let (mut app, jobs, ev) = app();
        app.cache = Some(location.open().unwrap());
        let rig = Rig::with_cache(location.open().unwrap());
        rig.net.route(API, Reply::ok(&count(7)));
        (app, jobs, ev, rig)
    }

    const API: &str = "GetNumberOfCurrentPlayers";

    /// So much time goes by in the cache and for the App.
    fn pass(app: &mut App, secs: i64) {
        let cache = app.cache.as_ref().unwrap();
        cache.age_for_test(CacheSource::Players, secs);
        app.players_checked -= secs;
    }

    /// The worker does what the App sent, and the App hears of it.
    fn work(app: &mut App, jobs: &Receiver<Job>, ev: &Sender<Event>, rig: &mut Rig) {
        app.renew_players();
        rig.work_lists(jobs.try_iter().filter(|j| matches!(j, Job::Players(_))));
        for e in rig.events() {
            ev.send(e).unwrap();
        }
        app.handle_events();
    }

    /// An hour counts from when a count came, not from when it was asked for or last looked at.
    #[test]
    fn a_count_is_renewed_an_hour_after_it_came() {
        let (mut app, jobs, ev, mut rig) = app_and_worker();
        app.rebuild_all(true);
        // The worker has other things to do for half an hour.
        pass(&mut app, HOUR / 2);
        work(&mut app, &jobs, &ev, &mut rig);
        assert_eq!(rig.net.calls_to(API), 2);
        assert_eq!(cell(&app, 1), "7");
        let sort = json!({"type": "header", "field": "Name", "shift": false});
        pass(&mut app, HOUR / 2);
        send(&mut app, sort.clone());
        send(&mut app, json!({"type": "refresh"}));
        work(&mut app, &jobs, &ev, &mut rig);
        assert_eq!(rig.net.calls_to(API), 2, "half an hour old");
        pass(&mut app, HOUR / 2 + 60);
        send(&mut app, sort);
        work(&mut app, &jobs, &ev, &mut rig);
        assert_eq!(rig.net.calls_to(API), 4);
        // Without anyone doing anything.
        pass(&mut app, HOUR);
        app.tick();
        work(&mut app, &jobs, &ev, &mut rig);
        assert_eq!(rig.net.calls_to(API), 6);
        app.tick();
        assert!(asked(&mut app, &jobs).is_empty());
    }

    /// The first games of a long list get old before its end is reached: the end comes first.
    #[test]
    fn what_was_not_reached_comes_before_what_is_old_again() {
        let (mut app, jobs, _ev) = app();
        app.collections = crate::state::Source::Ready(vec![col("uc-a", &[1, 2, 3], false)]);
        put(&app, 1, &count(7), now_secs() - HOUR);
        put(&app, 2, &count(7), now_secs() - HOUR - 60);
        app.rebuild_all(false);
        assert_eq!(asked(&mut app, &jobs), [[3, 2, 1]]);
    }

    /// An open window looks for old counts once a minute, and only when something shows them.
    #[test]
    fn an_open_window_looks_once_a_minute() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        app.tick();
        app.players_checked -= CHECK_SECS - 5;
        app.tick();
        assert!(asked(&mut app, &jobs).is_empty());
        app.players_checked -= 5;
        app.tick();
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        app.tick();
        assert!(asked(&mut app, &jobs).is_empty());
        // The clock was set back.
        app.players_checked += 100;
        app.tick();
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]]);
        app.players_checked -= CHECK_SECS;
        app.tick();
        assert!(asked(&mut app, &jobs).is_empty());
    }

    /// Nobody looks at a minimized window: the worker stops too, but for what the user asked for.
    /// Once it is back, what waited is asked for at once.
    #[test]
    fn a_window_that_cannot_be_seen_asks_for_nothing() {
        let (mut app, jobs, _ev) = app();
        app.set_window_shown(false);
        assert!(asked(&mut app, &jobs).is_empty(), "nothing to stop");
        app.set_window_shown(true);
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        app.set_window_shown(true);
        assert!(asked(&mut app, &jobs).is_empty(), "still shown: goes on");
        app.set_window_shown(false);
        app.players_checked -= HOUR;
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]], "stops");
        app.set_window_shown(false);
        assert!(asked(&mut app, &jobs).is_empty(), "once");
        app.set_window_shown(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]], "goes on");
        send(&mut app, json!({"type": "force", "id": 2}));
        asked(&mut app, &jobs);
        app.set_window_shown(false);
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        app.players_told(&[2]);
        app.rebuild_all(false);
        assert!(asked(&mut app, &jobs).is_empty(), "nor on a new day");
        app.set_window_shown(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        assert!(asked(&mut app, &jobs).is_empty());
    }

    /// The message that fetching has stopped does not come back every minute.
    #[test]
    fn a_worker_that_is_gone_is_asked_once() {
        let (mut app, jobs, _ev) = app();
        drop(jobs);
        app.rebuild_all(false);
        for _ in 0..3 {
            app.tick();
            app.players_checked -= CHECK_SECS;
        }
        let ui = serde_json::to_value(app.ui()).unwrap();
        let errors = ui["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(app.errors.lines(), [t!("fetch.stopped")], "not repeated");
        // The user hears it again.
        send(&mut app, json!({"type": "force", "id": 1}));
        assert_ne!(app.errors.lines(), [t!("fetch.stopped")]);
    }

    /// With cards nothing asks for new counts, but an old one is not shown either.
    #[test]
    fn the_details_show_no_count_over_a_day_old() {
        let (mut app, jobs, _ev) = app();
        put(&app, 1, &count(1_234), now_secs());
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        app.rebuild_all(false);
        asked(&mut app, &jobs);
        pass(&mut app, COUNT_MAX_AGE_SECS - 60);
        assert_eq!(detail(&app, 1), "1,234");
        pass(&mut app, 60);
        assert_eq!(detail(&app, 1), "Not fetched");
        // Details that stay open are made again.
        app.take_changes();
        assert!(asked(&mut app, &jobs).is_empty());
        assert_eq!(app.take_changes(), Some(true));
        assert_eq!(app.rows[0].players, None);
        // As when the table shows it.
        send(&mut app, json!({"type": "layout", "layout": "Table"}));
        assert_eq!(detail(&app, 1), "…");
    }

    /// While no new count can be had, one that gets a day old goes from the open window.
    #[test]
    fn a_shown_count_goes_after_a_day() {
        let (mut app, _jobs, _ev) = app();
        put(&app, 1, &count(7), now_secs() - 5 * HOUR);
        app.rebuild_all(false);
        app.take_changes();
        pass(&mut app, CHECK_SECS);
        app.tick();
        assert_eq!(cell(&app, 1), "7");
        assert_eq!(app.take_changes(), None);
        pass(&mut app, 19 * HOUR);
        app.tick();
        assert_eq!(cell(&app, 1), "…");
        assert_eq!(app.take_changes(), Some(true));
        pass(&mut app, CHECK_SECS);
        app.tick();
        assert_eq!(app.take_changes(), None, "once");
    }

    /// A game whose renewal failed within the hour is not asked for yet, but its count gets old too.
    #[test]
    fn a_count_that_could_not_be_renewed_goes_after_a_day() {
        let (mut app, jobs, _ev) = app();
        put(&app, 1, &count(7), now_secs() - COUNT_MAX_AGE_SECS + 60);
        let cache = app.cache.as_ref().unwrap();
        (cache.put_failed(1, CacheSource::Players, now_secs())).unwrap();
        app.rebuild_all(false);
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        assert_eq!(cell(&app, 1), "7");
        app.take_changes();
        pass(&mut app, 60);
        app.tick();
        assert_eq!(cell(&app, 1), "No data");
        assert_eq!(detail(&app, 1), "No data");
        assert_eq!(app.rows[0].players, None, "for the sort and the filter");
        assert_eq!(app.take_changes(), Some(true));
        pass(&mut app, CHECK_SECS);
        app.tick();
        assert_eq!(app.take_changes(), None, "once");
    }

    /// "Update" on a game: its count is on its way until the reply, whatever else is chosen.
    #[test]
    fn an_update_asks_for_the_count_until_it_comes() {
        let (mut app, jobs, ev, mut rig) = app_and_worker();
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        put(&app, 2, &count(3), now_secs());
        app.rebuild_all(false);
        assert_eq!(detail(&app, 1), "Not fetched");
        assert!(asked(&mut app, &jobs).is_empty());
        send(&mut app, json!({"type": "force", "id": 1}));
        assert_eq!(asked(&mut app, &jobs), [[1]]);
        assert_eq!(detail(&app, 1), "…");
        send(&mut app, json!({"type": "add_sort", "field": "Release"}));
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": "App"}}),
        );
        assert_eq!(asked(&mut app, &jobs), [[1]], "not cancelled");
        // Its store data came, not its count.
        ev.send(Event::AppUpdated(1)).unwrap();
        app.handle_events();
        assert_eq!(detail(&app, 1), "…");
        send(&mut app, json!({"type": "force", "id": 2}));
        send(&mut app, json!({"type": "force", "id": 1}));
        assert_eq!(
            asked(&mut app, &jobs),
            [[2, 1], [1, 2]],
            "the latest first, each once"
        );
        app.request_players();
        work(&mut app, &jobs, &ev, &mut rig);
        assert_eq!(detail(&app, 1), "7");
        app.request_players();
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]], "done");
        // Of two, the one that is not there yet is still asked for.
        send(&mut app, json!({"type": "force", "id": 1}));
        send(&mut app, json!({"type": "force", "id": 2}));
        asked(&mut app, &jobs);
        ev.send(Event::Players(vec![2])).unwrap();
        app.handle_events();
        app.request_players();
        assert_eq!(asked(&mut app, &jobs), [[1]]);
        ev.send(Event::Players(vec![1])).unwrap();
        app.handle_events();
        // In the table it comes before the others, and only once.
        send(&mut app, json!({"type": "layout", "layout": "Table"}));
        pass(&mut app, HOUR);
        send(&mut app, json!({"type": "force", "id": 2}));
        assert_eq!(asked(&mut app, &jobs).last(), Some(&vec![2, 1]));
    }

    /// Without a worker nothing is asked, and nothing is on its way.
    #[test]
    fn without_a_worker_no_count_is_waited_for() {
        let (mut app, _jobs, _ev) = app();
        app.jobs = None;
        app.rebuild_all(false);
        app.force_players(1);
        assert_eq!(detail(&app, 1), "No data");
        assert_eq!(cell(&app, 1), "No data");
    }

    #[test]
    fn a_minimum_that_hides_every_game_for_want_of_counts_is_said() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        assert_eq!(app.players_note(), None);
        app.settings.filter.min_players = Some(5);
        let note = app.players_note().unwrap();
        assert!(
            note.starts_with("The filter has a minimum number of players"),
            "{note}"
        );
        put(&app, 1, &count(3), now_secs());
        app.rebuild_all(false);
        assert_eq!(app.players_note(), None, "a count, but too low");
        app.settings.filter.name_query = "App 2".into();
        assert!(app.players_note().is_some());
        app.settings.filter.name_query = "nothing".into();
        assert_eq!(app.players_note(), None, "hidden by something else");
    }

    /// A threshold hides the games without a count: were they left out, no count would ever come.
    #[test]
    fn the_filter_narrows_what_is_asked_but_not_by_the_count() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        asked(&mut app, &jobs);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"min_players": 5}}),
        );
        assert!(app.visible().is_empty());
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": "App 2"}}),
        );
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        send(&mut app, json!({"type": "clear_extra"}));
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": ""}}),
        );
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
    }

    /// A game that the filter hides for its last update is not asked for; one whose last update is
    /// still missing is, as it may come.
    #[test]
    fn games_hidden_by_their_last_update_are_not_asked_for() {
        let (mut app, jobs, _ev) = app();
        let old = AppMeta {
            updated: Some(1_700_000_000),
            ..AppMeta::EMPTY
        };
        app.app_meta = crate::state::Source::Ready([(1, old)].into());
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        let filter = |f| json!({"type": "filter", "filter": f});
        send(&mut app, filter(json!({"updated_within": 3})));
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        send(
            &mut app,
            filter(json!({"updated_within": null, "not_updated_for": 3})),
        );
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
    }

    /// A value that is due itself may change: it does not keep the other from being asked for, or a
    /// game that fails both conditions on old values would be asked for neither.
    #[test]
    fn old_values_do_not_hide_a_game_for_certain() {
        let week = 7 * 24 * HOUR;
        for (count_age, news_age, want) in [
            (HOUR, week, [vec![1], vec![1]]),
            (0, week, [vec![], vec![]]),
            (HOUR, 0, [vec![], vec![]]),
        ] {
            let (mut app, jobs, _ev) = app();
            app.app_meta = crate::state::Source::Unavailable(crate::state::Reason::NotFound);
            let news = json!({"appnews": {"newsitems": [{"gid": "1", "title": "T", "url": "",
                "feedname": "steam_community_announcements", "date": 1_700_000_000}]}});
            // Game 2 has new values, so it is asked for nothing.
            for (id, count_age, news_age) in [(1, count_age, news_age), (2, 0, 0)] {
                put(&app, id, &count(5), now_secs() - count_age);
                let cache = app.cache.as_ref().unwrap();
                let at = now_secs() - news_age;
                (cache.put_ok(id, CacheSource::News, &news.to_string(), at)).unwrap();
            }
            app.rebuild_all(false);
            let filter = json!({"min_players": 100, "updated_within": 3});
            send(&mut app, json!({"type": "filter", "filter": filter}));
            app.renew_players();
            let mut got = [vec![], vec![]];
            for job in jobs.try_iter() {
                match job {
                    Job::Players(ids) => got[0] = ids,
                    Job::NewsOf(ids) => got[1] = ids,
                    _ => {}
                }
            }
            assert_eq!(got, want, "{count_age} {news_age}");
        }
    }

    /// Nothing is asked for while nothing shows it, and then nothing counts as on its way.
    #[test]
    fn counts_are_asked_only_when_something_needs_them() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        asked(&mut app, &jobs);
        assert_eq!(detail(&app, 1), "…");
        app.take_changes();
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]], "stops");
        assert_eq!(app.take_changes(), Some(true), "the pending mark is gone");
        assert_eq!(detail(&app, 1), "Not fetched");
        send(&mut app, json!({"type": "add_sort", "field": "Players"}));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        send(&mut app, json!({"type": "remove_sort", "field": "Players"}));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]]);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"min_players": 5}}),
        );
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        send(&mut app, json!({"type": "clear_extra"}));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]]);
        send(&mut app, json!({"type": "layout", "layout": "Table"}));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        let show = |shown: bool| json!({"type": "show_column", "id": COLUMN, "shown": shown});
        app.take_changes();
        send(&mut app, show(false));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]]);
        assert_eq!(app.take_changes(), Some(true), "the pending mark is gone");
        send(&mut app, show(true));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        // A hidden column still counts for a sort or a filter.
        send(&mut app, show(false));
        send(&mut app, json!({"type": "add_sort", "field": "Players"}));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        send(&mut app, json!({"type": "remove_sort", "field": "Players"}));
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]]);
        send(&mut app, json!({"type": "reset_columns"}));
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
    }
}
