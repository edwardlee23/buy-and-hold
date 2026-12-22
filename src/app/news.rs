//! A game's news: its list in the details panel, opening an item, and the last update that it
//! gives a game for which Steam's local data has none.

use serde::Serialize;

use super::App;
use super::data::{app_updated, now_secs};
use super::format::format_date;
use super::handoff::{Asked, Task};
use crate::cache::{Cache, Cached, Source as CacheSource};
use crate::fetch::http::web_page_url;
use crate::fetch::parse::{NewsItem, last_announcement, parse_news};
use crate::model::{GameRow, SortField};
use crate::state::Source;
use crate::t;
use crate::worker::Job;

/// As many items as are asked for; a longer reply is cut.
const SHOWN: usize = 5;

/// The column's id in columns::COLUMNS.
const COLUMN: &str = "updated";

/// Matches News in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct News {
    items: Vec<NewsEntry>,
    /// What is said in place of the items; None when there are some.
    note: Option<String>,
    /// A reply may be on its way: the panel keeps room for it.
    awaited: bool,
}

impl News {
    /// There is none, but a reply may be on its way.
    pub(super) fn not_here_yet(&self) -> bool {
        self.awaited && self.items.is_empty()
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct NewsEntry {
    /// Steam's id of the item, which the front end gives back to open it.
    id: String,
    /// Plain text.
    title: String,
    /// The date and who published it.
    about: String,
    /// It has an address that can be opened.
    link: bool,
}

/// What the cache has, whatever its age; None when the news was never fetched.
fn stored(cache: &Cache, appid: u32) -> Option<Vec<NewsItem>> {
    let body = cache.body(appid, CacheSource::News).ok()??;
    parse_news(&body).ok()
}

/// The last update according to the news in the cache, and whether that is still to be fetched.
pub(super) fn announced(cache: &Cache, appid: u32, now: i64) -> (Option<i64>, bool) {
    match stored(cache, appid) {
        Some(items) => (last_announcement(&items), false),
        None => {
            let next = cache.get(appid, CacheSource::News, now);
            (None, matches!(next, Ok(Cached::Missing)))
        }
    }
}

impl App {
    /// The news for the details panel.
    pub(super) fn news(&self, appid: u32) -> News {
        let cache = self.cache.as_ref();
        let stored = cache.and_then(|c| stored(c, appid));
        let next = cache.and_then(|c| c.get(appid, CacheSource::News, now_secs()).ok());
        let awaited =
            self.jobs.is_some() && matches!(next, Some(Cached::Missing | Cached::Stale(_)));
        let note = match &stored {
            Some(items) if !items.is_empty() => None,
            Some(_) => Some(t!("news.none")),
            None if awaited => Some(t!("app.loading")),
            None => Some(t!("value.not_fetched")),
        };
        let entry = |i: NewsItem| NewsEntry {
            about: format!("{} · {}", format_date(i.date), i.feed),
            link: web_page_url(&i.url).is_some(),
            id: i.id,
            title: i.title,
        };
        let items = stored.unwrap_or_default().into_iter().take(SHOWN);
        News {
            items: items.map(entry).collect(),
            note,
            awaited,
        }
    }

    /// The details panel was opened for this game: tells the worker, which asks for its news when
    /// the cache has none, or old ones, and the last request did not fail lately.
    pub fn request_news(&mut self, appid: u32) {
        // That the worker is gone was said when a job could not be sent.
        if !self.worker_gone {
            self.send(Job::News(appid));
        }
    }

    /// Opens an item in the browser. The address comes from Steam's reply, never from the front
    /// end; an item without a safe one opens nothing.
    pub(super) fn open_news(&mut self, appid: u32, item: &str) {
        let items = self.cache.as_ref().and_then(|c| stored(c, appid));
        let found = items.into_iter().flatten().find(|i| i.id == item);
        if let Some(url) = found.and_then(|i| web_page_url(&i.url)) {
            self.hand_over(Asked::News, Task::Open(url));
        }
    }

    /// Whether anything on screen needs the last update.
    pub(super) fn updates_wanted(&self) -> bool {
        let f = &self.settings.filter;
        self.shows(COLUMN, SortField::LastUpdate)
            || f.updated_within.is_some()
            || f.not_updated_for.is_some()
    }

    /// The games to ask the news of for their last update: those that Steam's local data has none
    /// for. While that data is not read, or cannot be, it is not known which those are.
    pub(super) fn without_update(&self, appids: &[u32]) -> Vec<u32> {
        let meta = self.app_meta.value();
        if meta.is_none() && !matches!(self.app_meta, Source::Unavailable(_)) {
            return Vec::new();
        }
        let missing = |id: &&u32| app_updated(meta, **id).is_none();
        appids.iter().filter(missing).copied().collect()
    }

    /// Why the conditions on the last update hide every game: it is known for none.
    pub(crate) fn updates_note(&self) -> Option<String> {
        let f = &self.settings.filter;
        f.updated_within.or(f.not_updated_for)?;
        self.none_known(|r: &GameRow| r.last_update.is_none())
            .then(|| t!("cli.no_updates"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use serde_json::{Value, json};

    use super::super::test_app::app;
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::state::Reason;
    use crate::steam::appinfo::{AppMeta, AppMetaMap};
    use crate::worker::Event;

    const DAY: i64 = 86_400;
    const OWN: &str = "steam_community_announcements";

    fn item(id: &str, feed: &str, date: i64, url: &str) -> Value {
        json!({"gid": id, "title": format!("Item {id}"), "url": url, "feedname": feed,
               "feedlabel": "Announcements", "date": date})
    }

    fn reply(items: &[Value]) -> String {
        json!({"appnews": {"newsitems": items}}).to_string()
    }

    fn put(app: &App, appid: u32, body: &str, at: i64) {
        let cache = app.cache.as_ref().unwrap();
        cache.put_ok(appid, CacheSource::News, body, at).unwrap();
    }

    fn send(app: &mut App, action: Value) {
        app.act(serde_json::from_value(action).unwrap());
    }

    /// Games 1 and 2, only 1 with a date in Steam's local data.
    fn metas() -> Source<AppMetaMap> {
        let dated = AppMeta {
            updated: Some(1_700_000_000),
            ..AppMeta::EMPTY
        };
        Source::Ready([(1, dated), (2, AppMeta::EMPTY)].into())
    }

    /// The sets of games whose last update was asked for since the last call, the next tick included.
    fn asked(app: &mut App, jobs: &Receiver<Job>) -> Vec<Vec<u32>> {
        app.renew_players();
        let ids = jobs.try_iter().filter_map(|j| match j {
            Job::NewsOf(ids) => Some(ids),
            _ => None,
        });
        ids.collect()
    }

    fn cell(app: &App, appid: u32) -> String {
        let rows = serde_json::to_value(app.table()).unwrap();
        let mut rows = rows.as_array().unwrap().iter();
        let row = rows.find(|r| r["id"] == appid).unwrap();
        row["c"][5].as_str().unwrap().into()
    }

    fn details(app: &App, appid: u32) -> Value {
        serde_json::to_value(app.details(appid).unwrap()).unwrap()
    }

    fn detail(app: &App, appid: u32) -> String {
        let details = details(app, appid);
        let mut fields = details["fields"].as_array().unwrap().iter();
        let field = fields.find(|f| f["id"] == "updated").unwrap();
        field["value"].as_str().unwrap().into()
    }

    #[test]
    fn the_newest_announcement_stands_in_for_a_missing_update() {
        let (mut app, _jobs, _ev) = app();
        app.app_meta = metas();
        let news = reply(&[
            item("1", "magazine", 1_790_000_000, "https://news.example/1"),
            item("2", OWN, 1_780_000_000, "https://news.example/2"),
            item("3", OWN, 1_770_000_000, "https://news.example/3"),
        ]);
        for id in [1, 2] {
            put(&app, id, &news, 5);
        }
        app.rebuild_all(false);
        assert_eq!(
            cell(&app, 1),
            format_date(1_700_000_000),
            "Steam's data wins"
        );
        assert_eq!(cell(&app, 2), format_date(1_780_000_000), "of any age");
        put(
            &app,
            2,
            &reply(&[item("1", "magazine", 1_790_000_000, "")]),
            5,
        );
        app.rebuild_all(false);
        assert_eq!(cell(&app, 2), "No data", "other feeds are not updates");
    }

    #[test]
    fn a_missing_update_is_on_its_way_until_the_answer() {
        let (mut app, _jobs, ev) = app();
        app.app_meta = metas();
        app.rebuild_all(false);
        assert_eq!((cell(&app, 2), detail(&app, 2)), ("…".into(), "…".into()));
        app.take_changes();
        put(
            &app,
            2,
            &reply(&[item("1", OWN, 1_780_000_000, "")]),
            now_secs(),
        );
        ev.send(Event::News(vec![2])).unwrap();
        app.handle_events();
        assert_eq!(cell(&app, 2), format_date(1_780_000_000));
        assert_eq!(app.take_changes(), Some(true));
        let cache = app.cache.as_ref().unwrap();
        cache.remove(2, CacheSource::News).unwrap();
        cache.put_failed(2, CacheSource::News, now_secs()).unwrap();
        app.rebuild_all(false);
        assert_eq!(
            (cell(&app, 2), detail(&app, 2)),
            ("No data".into(), "No data".into())
        );
        // With cards nothing asks for it, but the panel asks for its own game.
        cache_remove(&app, 2);
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        app.rebuild_all(false);
        assert_eq!(
            (cell(&app, 2), detail(&app, 2)),
            ("No data".into(), "…".into())
        );
        app.jobs = None;
        assert_eq!(detail(&app, 2), "No data", "without a worker nothing comes");
    }

    fn cache_remove(app: &App, appid: u32) {
        let cache = app.cache.as_ref().unwrap();
        cache.remove(appid, CacheSource::News).unwrap();
    }

    #[test]
    fn only_games_without_an_update_are_asked_once_a_week() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(true);
        assert!(
            asked(&mut app, &jobs).is_empty(),
            "Steam's data is not read yet"
        );
        app.app_meta = Source::failed("damaged");
        app.rebuild_all(true);
        assert!(asked(&mut app, &jobs).is_empty(), "it cannot be read");
        assert_eq!(cell(&app, 2), "No data");
        app.app_meta = metas();
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        put(&app, 2, &reply(&[]), now_secs() - 7 * DAY + 60);
        app.players_change();
        assert_eq!(asked(&mut app, &jobs), [[0_u32; 0]], "stops");
        app.players_change();
        assert!(asked(&mut app, &jobs).is_empty(), "said once");
        put(&app, 2, &reply(&[]), now_secs() - 7 * DAY);
        app.players_change();
        app.set_window_shown(false);
        assert!(asked(&mut app, &jobs).is_empty(), "nobody can see it");
        app.set_window_shown(true);
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        // Steam's data is not on this computer.
        app.app_meta = Source::Unavailable(Reason::NotFound);
        app.rebuild_all(true);
        assert_eq!(asked(&mut app, &jobs), [[1, 2]]);
        app.worker_gone = true;
        app.players_change();
        assert!(asked(&mut app, &jobs).is_empty());
    }

    #[test]
    fn updates_are_asked_only_when_something_needs_them() {
        let (mut app, jobs, _ev) = app();
        app.app_meta = metas();
        app.rebuild_all(true);
        asked(&mut app, &jobs);
        let none = [[0_u32; 0]];
        send(&mut app, json!({"type": "layout", "layout": "Cards"}));
        assert_eq!(asked(&mut app, &jobs), none);
        send(&mut app, json!({"type": "add_sort", "field": "LastUpdate"}));
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        send(
            &mut app,
            json!({"type": "remove_sort", "field": "LastUpdate"}),
        );
        assert_eq!(asked(&mut app, &jobs), none);
        for name in ["updated_within", "not_updated_for"] {
            // A minimum of players hides every game too, and is left out for the same reason.
            let filter = json!({name: 3, "min_players": 5});
            send(&mut app, json!({"type": "filter", "filter": filter}));
            assert!(!app.visible().iter().any(|r| r.appid == 2));
            assert_eq!(asked(&mut app, &jobs), [[2]], "{name}");
            send(&mut app, json!({"type": "clear_extra"}));
            assert_eq!(asked(&mut app, &jobs), none, "{name}");
        }
        send(&mut app, json!({"type": "layout", "layout": "Table"}));
        assert_eq!(asked(&mut app, &jobs), [[2]]);
        let widths: Vec<_> = (super::super::columns::COLUMNS.iter())
            .map(|c| (c.id == COLUMN).then_some(0))
            .collect();
        send(&mut app, json!({"type": "column_widths", "widths": widths}));
        assert_eq!(asked(&mut app, &jobs), none);
    }

    #[test]
    fn the_panel_lists_the_news_as_plain_text() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let note = |app: &App| {
            let news = details(app, 1)["news"].clone();
            assert_eq!(news["items"], json!([]));
            (
                news["note"].as_str().unwrap().to_owned(),
                news["awaited"] == true,
            )
        };
        assert_eq!(note(&app), ("Loading…".into(), true));
        let cache = app.cache.as_ref().unwrap();
        cache.put_failed(1, CacheSource::News, now_secs()).unwrap();
        assert_eq!(note(&app), ("Not fetched".into(), false));
        put(&app, 1, &reply(&[]), now_secs());
        assert_eq!(
            note(&app),
            ("The developer has not announced anything".into(), false)
        );
        let date = 1_780_000_000;
        let mut items: Vec<Value> = (1..=6)
            .map(|n| {
                item(
                    &n.to_string(),
                    OWN,
                    date - n * DAY,
                    "https://news.example/a",
                )
            })
            .collect();
        items[0]["title"] = "Fish &amp; <b>Chips</b>".into();
        items[1]["url"] = "file:///C:/a.exe".into();
        put(&app, 1, &reply(&items), now_secs() - DAY);
        let news = details(&app, 1)["news"].clone();
        assert_eq!(news["note"], Value::Null);
        assert_eq!(news["awaited"], true, "a day old");
        let shown = news["items"].as_array().unwrap();
        assert_eq!(shown.len(), 5);
        let about = format!("{} · Announcements", format_date(date - DAY));
        assert_eq!(
            shown[0],
            json!({"id": "1", "title": "Fish & <b>Chips</b>", "about": about, "link": true})
        );
        assert_eq!(shown[1]["link"], false);
        app.jobs = None;
        assert_eq!(details(&app, 1)["news"]["awaited"], false);
    }

    #[test]
    fn the_panel_asks_for_the_news_of_its_game() {
        let (mut app, jobs, _ev) = app();
        app.request_news(7);
        assert!(matches!(jobs.try_recv(), Ok(Job::News(7))));
        app.worker_gone = true;
        app.request_news(7);
        assert!(jobs.try_recv().is_err());
    }

    /// Only the address in the cache is opened, and only when it is https.
    #[test]
    fn an_item_is_opened_by_its_id() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            let items = [
                item("1", OWN, 9, "https://news.example/a,b"),
                item("2", OWN, 8, "http://news.example/a"),
            ];
            put(&app, 1, &reply(&items), 0);
            let mut open = |id: u32, item: &str| {
                send(
                    &mut app,
                    json!({"type": "open_news", "id": id, "item": item}),
                );
                app.take_handoff()
            };
            for (id, item) in [(1, "2"), (1, "3"), (2, "1"), (1, "https://news.example/")] {
                assert!(open(id, item).is_none(), "{id} {item}");
            }
            let handoff = open(1, "1").unwrap();
            let Task::Open(url) = &handoff.task else {
                panic!("{handoff:?}");
            };
            assert_eq!(url, "https://news.example/a%2Cb");
            let outcome = handoff.run();
            app.handed_over(outcome);
            let errors = app.errors.lines();
            assert!(
                errors[0].starts_with("Could not open the news in the browser: "),
                "{errors:?}"
            );
        });
    }

    #[test]
    fn conditions_that_hide_every_game_for_want_of_updates_are_said() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        assert_eq!(app.updates_note(), None);
        for name in ["updated_within", "not_updated_for"] {
            send(&mut app, json!({"type": "clear_extra"}));
            send(&mut app, json!({"type": "filter", "filter": {name: 3}}));
            let note = app.updates_note().unwrap();
            assert!(
                note.starts_with("The filter has a condition on the last update"),
                "{note}"
            );
        }
        app.app_meta = metas();
        app.rebuild_all(false);
        assert_eq!(app.updates_note(), None, "one has a date");
    }
}
