//! The DLC list of the details panel: which DLC a game has, their names, and which of them the player
//! is known to have.
//!
//! No source tells an app every DLC a player owns: GetOwnedGames leaves most out, whatever its
//! parameters, and the calls that could tell need the publisher's key or the player's own login. So
//! a DLC is marked only when a source says so, and one without a mark is never called "not owned".

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::PathBuf;

use serde::Serialize;

use super::App;
use super::data::now_secs;
use crate::cache::{Cache, Cached, Source as CacheSource};
use crate::fetch::parse::{locked_out_name, parse_appdetails_dlc, parse_dlc, parse_store_item};
use crate::i18n::{Lang, lang};
use crate::region::Region;
use crate::steam::installed::installed_dlc;
use crate::t;
use crate::worker::{Job, not_in_taiwan, other_region_asked};

/// Matches DlcState in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct DlcState {
    /// How many DLC are known by now; the panel keeps room for them.
    count: usize,
    /// The list is read again when it changes.
    changes: u64,
}

/// Matches DlcList in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct DlcList {
    items: Vec<DlcItem>,
    /// What is said in place of the items; None when there are some.
    note: Option<String>,
    /// What to know about the list, above it.
    hints: Vec<String>,
    /// The list, or some of the names, may be on their way.
    awaited: bool,
}

#[derive(Debug, PartialEq, Serialize)]
struct DlcItem {
    id: u32,
    /// None while the name is on its way.
    name: Option<String>,
    /// What is known about it: owned, installed.
    marks: Vec<String>,
}

/// Which DLC a game has, as far as it is known.
struct Known {
    /// The newest first, as appids go up over time; so names that arrive move nothing above them.
    ids: Vec<u32>,
    /// From the store's own list, which is complete.
    complete: bool,
    /// The store's list may be on its way.
    awaited: bool,
}

/// The list as far as it is read under the App lock; the install state is in a file (see read).
pub struct DlcSource {
    list: DlcList,
    owned: HashSet<u32>,
    steam_root: Option<PathBuf>,
    appid: u32,
}

impl DlcSource {
    /// Reads which DLC are installed, and marks them. Needs no lock on App.
    pub fn read(self) -> DlcList {
        let mut list = self.list;
        let root = self.steam_root.filter(|_| !list.items.is_empty());
        let installed = root.map(|root| installed_dlc(&root, self.appid));
        let installed = installed.unwrap_or_default();
        for item in &mut list.items {
            if self.owned.contains(&item.id) {
                item.marks.push(t!("dlc.owned"));
            }
            if installed.contains(&item.id) {
                item.marks.push(t!("dlc.installed"));
            }
        }
        list
    }
}

/// The name in the current language, or in one that stands in for it; from the user's region for a
/// DLC that Taiwan's store does not have. When neither has its data, the one Steam gives for a DLC that
/// is locked out of the region, as in the table (see row_from_cache).
fn name_of(cache: &Cache, appid: u32, region: Region) -> Option<String> {
    let full = |body: &str| {
        let name = parse_store_item(body).ok()??.name;
        (!name.is_empty()).then_some(name)
    };
    let name_in = |of: &dyn Fn(Lang) -> CacheSource, named: &dyn Fn(&str) -> Option<String>| {
        let stored = cache.in_langs(appid, of, lang()).ok()?;
        stored.iter().find_map(|s| named(&s.body))
    };
    let in_stores = |named: &dyn Fn(&str) -> Option<String>| {
        name_in(&CacheSource::StoreItems, named)
            .or_else(|| name_in(&|l| CacheSource::RegionItems(region, l), named))
    };
    in_stores(&full).or_else(|| in_stores(&locked_out_name))
}

/// The stores that are asked for this DLC: Taiwan's, and the one of the user's region when Taiwan's
/// does not have it.
fn asked_stores(cache: &Cache, appid: u32, region: Region) -> impl Iterator<Item = CacheSource> {
    let elsewhere = other_region_asked(cache, appid, region, lang());
    let in_region = elsewhere.then(|| CacheSource::RegionItems(region, lang()));
    std::iter::once(CacheSource::StoreItems(lang())).chain(in_region)
}

/// Each store asked for this DLC has answered, and the answer holds.
fn is_answered(cache: &Cache, appid: u32, region: Region) -> bool {
    asked_stores(cache, appid, region)
        .all(|src| matches!(cache.get(appid, src, now_secs()), Ok(Cached::Fresh(_))))
}

fn is_due(cache: &Cache, appid: u32, src: CacheSource) -> bool {
    let stored = cache.get(appid, src, now_secs());
    matches!(stored, Ok(Cached::Missing | Cached::Stale(_)))
}

impl App {
    fn known_dlc(&self, appid: u32) -> Known {
        let cache = self.cache.as_ref();
        let body = cache.and_then(|c| c.body(appid, CacheSource::Dlc).ok()?);
        // The list is Taiwan's: one that is empty as the game is locked out there says nothing.
        let elsewhere = cache.is_some_and(|c| not_in_taiwan(c, appid, lang()));
        let listed = body
            .and_then(|b| parse_dlc(appid, &b).ok())
            .filter(|ids| !(ids.is_empty() && elsewhere));
        let complete = listed.is_some();
        let mut ids = listed.unwrap_or_else(|| self.local_dlc(appid));
        ids.sort_unstable_by_key(|&id| Reverse(id));
        ids.dedup();
        let due = cache.is_some_and(|c| is_due(c, appid, CacheSource::Dlc));
        Known {
            ids,
            complete,
            awaited: due && self.worker_runs(),
        }
    }

    /// What is known without the store's list: a stored appdetails reply, which only games that
    /// GetItems does not have get, and the list in Steam's local data, which may lack some.
    fn local_dlc(&self, appid: u32) -> Vec<u32> {
        let stored = (self.cache.as_ref())
            .and_then(|c| c.in_langs(appid, CacheSource::AppDetails, lang()).ok());
        let stored = stored.unwrap_or_default();
        let meta = self.app_meta.value().and_then(|m| m.get(&appid));
        (stored.iter())
            .flat_map(|s| parse_appdetails_dlc(appid, &s.body))
            .chain(meta.into_iter().flat_map(|m| m.dlc.iter().copied()))
            .collect()
    }

    pub(super) fn dlc_state(&self, appid: u32) -> DlcState {
        DlcState {
            count: self.known_dlc(appid).ids.len(),
            changes: self.dlc_changes,
        }
    }

    /// The list for the details panel; read adds the install state.
    pub fn dlc_source(&self, appid: u32) -> DlcSource {
        let list = self.dlc_list(appid, self.known_dlc(appid));
        let owned = self.owned.value();
        let owned = (list.items.iter().map(|i| i.id))
            .filter(|id| owned.is_some_and(|o| o.contains_key(id)))
            .collect();
        DlcSource {
            list,
            owned,
            steam_root: self.thumb_dirs.steam_root.clone(),
            appid,
        }
    }

    /// Whether the name of this DLC of the game is still to be asked for. None is for a while after
    /// a whole batch of them failed.
    fn name_is_due(&self, game: u32) -> impl Fn(u32) -> bool {
        let cache = self.cache.as_ref();
        let failed = cache.is_some_and(|c| {
            let noted = c.get(game, CacheSource::DlcNames(lang()), now_secs());
            matches!(noted, Ok(Cached::FailedRecently))
        });
        let region = self.settings.region;
        let due = move |c, id| asked_stores(c, id, region).any(|src| is_due(c, id, src));
        move |id| !failed && cache.is_some_and(|c| due(c, id))
    }

    fn dlc_list(&self, appid: u32, known: Known) -> DlcList {
        let empty = |note, awaited| DlcList {
            items: Vec::new(),
            note: Some(note),
            hints: Vec::new(),
            awaited,
        };
        if known.awaited && !known.complete {
            return empty(t!("app.loading"), true);
        }
        if known.ids.is_empty() {
            let note = if known.complete {
                t!("dlc.none")
            } else {
                t!("value.not_fetched")
            };
            return empty(note, false);
        }
        let cache = self.cache.as_ref();
        let region = self.settings.region;
        let due = self.name_is_due(appid);
        let mut items = Vec::new();
        let (mut without_data, mut not_fetched) = (0, 0);
        for id in known.ids {
            let name = cache.and_then(|c| name_of(c, id, region));
            if name.is_some() || (self.worker_runs() && due(id)) {
                let marks = Vec::new();
                items.push(DlcItem { id, name, marks });
            } else if cache.is_some_and(|c| is_answered(c, id, region)) {
                without_data += 1;
            } else {
                not_fetched += 1;
            }
        }
        let mut hints = Vec::new();
        if !known.complete {
            hints.push(t!("dlc.incomplete"));
        }
        if !items.is_empty() {
            hints.push(t!("dlc.marks"));
        }
        if without_data > 0 {
            hints.push(t!("dlc.unnamed", count = without_data));
        }
        if not_fetched > 0 {
            hints.push(t!("dlc.not_fetched", count = not_fetched));
        }
        DlcList {
            awaited: items.iter().any(|i| i.name.is_none()),
            items,
            note: None,
            hints,
        }
    }

    /// The panel shows the DLC of this game: its list, which is then read without the App lock. The
    /// worker is told before that: a slow read could end after another game was opened, and must not
    /// take the place of what that one asks for.
    pub fn open_dlc(&mut self, appid: u32) -> DlcSource {
        let source = self.dlc_source(appid);
        self.request_dlc(appid);
        source
    }

    /// Tells the worker, which asks for the store's list when the cache has none, or an old one, and
    /// then for the store data of those without a fresh one. Also told when there are none, as they
    /// take the place of those of the last game.
    fn request_dlc(&mut self, appid: u32) {
        // That the worker is gone was said when a job could not be sent.
        if !self.worker_runs() {
            return;
        }
        let known = self.known_dlc(appid);
        self.send(Job::Dlc(appid));
        let ids = if known.awaited && !known.complete {
            // The names come once it is known which there are.
            Vec::new()
        } else {
            let due = self.name_is_due(appid);
            known.ids.into_iter().filter(|&id| due(id)).collect()
        };
        self.send(Job::DlcNames {
            lang: lang(),
            game: appid,
            ids,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::mpsc::Receiver;

    use super::super::test_app::app;
    use super::*;
    use crate::fetch::parse::OwnedGame;
    use crate::i18n::{Lang, with_lang};
    use crate::state::Source;
    use crate::steam::appinfo::AppMeta;
    use crate::worker::Event;

    const GAME: u32 = 10;

    fn put(app: &App, appid: u32, src: CacheSource, body: &str, at: i64) {
        let cache = app.cache.as_ref().unwrap();
        cache.put_ok(appid, src, body, at).unwrap();
    }

    fn put_list(app: &App, ids: &str, at: i64) {
        let body = format!(
            r#"{{"response":{{"dlc_lists":[{{"parent_appid":{GAME},"dlc_appids":[{ids}]}}]}}}}"#
        );
        put(app, GAME, CacheSource::Dlc, &body, at);
    }

    fn put_name(app: &App, id: u32, lang: Lang, name: &str) {
        let body =
            format!(r#"{{"appid":{id},"id":{id},"success":1,"visible":true,"name":"{name}"}}"#);
        put(app, id, CacheSource::StoreItems(lang), &body, now_secs());
    }

    fn fail(app: &App, id: u32, src: CacheSource) {
        let cache = app.cache.as_ref().unwrap();
        cache.put_failed(id, src, now_secs()).unwrap();
    }

    fn listed_locally(app: &mut App, ids: &[u32]) {
        let meta = AppMeta {
            dlc: ids.to_vec(),
            ..AppMeta::EMPTY
        };
        app.app_meta = Source::Ready([(GAME, meta)].into());
    }

    fn read(app: &App) -> DlcList {
        app.dlc_source(GAME).read()
    }

    /// Id, name ("…" while it is on its way) and marks of each row.
    fn rows(list: &DlcList) -> Vec<(u32, &str, String)> {
        let row = |i: &'_ DlcItem| i.marks.join("+");
        (list.items.iter())
            .map(|i| (i.id, i.name.as_deref().unwrap_or("…"), row(i)))
            .collect()
    }

    const MARKS: &str =
        "Steam does not tell apps every DLC you own: one without a mark may still be yours";
    const NONE: &str = "The store’s list has no DLC for this game (it leaves out soundtracks)";
    const INCOMPLETE: &str = "The store’s list is not available now. This one comes from data on this computer and may be incomplete";

    /// Taiwan's store lists no DLC for a game that is locked out of it, which is no answer.
    #[test]
    fn an_empty_list_of_a_game_not_in_taiwan_is_not_taken_for_none() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            put_list(&app, "", now_secs());
            assert_eq!(read(&app).note.as_deref(), Some(NONE));
            let locked = format!(r#"{{"id":{GAME},"success":15}}"#);
            let src = CacheSource::StoreItems(Lang::En);
            put(&app, GAME, src, &locked, now_secs());
            assert_eq!(read(&app).note.as_deref(), Some("Not fetched"));
            listed_locally(&mut app, &[11]);
            put_name(&app, 11, Lang::En, "A");
            let list = read(&app);
            assert_eq!(rows(&list), [(11, "A", String::new())]);
            assert_eq!(list.hints, [INCOMPLETE, MARKS]);
            put_list(&app, "12", now_secs());
            assert_eq!(app.dlc_state(GAME).count, 1, "a list with DLC counts");
            assert!(app.known_dlc(GAME).complete);
        });
    }

    /// The names of DLC that Taiwan's store does not have come from the user's region, and are on
    /// their way until it has answered.
    #[test]
    fn dlc_locked_out_of_taiwan_have_the_names_of_the_region() {
        with_lang(Lang::En, || {
            let (mut app, jobs, _ev) = app();
            app.settings.region = Region::Us;
            let us = CacheSource::RegionItems(Region::Us, Lang::En);
            let gone = |id| format!(r#"{{"id":{id},"success":15,"name":""}}"#);
            for id in [21, 22, 23] {
                let src = CacheSource::StoreItems(Lang::En);
                put(&app, id, src, &gone(id), now_secs());
            }
            put_list(&app, "21,22,23", now_secs());
            let list = read(&app);
            assert_eq!(list.items.len(), 3);
            assert!(list.awaited);
            let asked = |app: &mut App| {
                app.open_dlc(GAME);
                let ids = jobs.try_iter().find_map(|j| match j {
                    Job::DlcNames { ids, .. } => Some(ids),
                    _ => None,
                });
                ids.unwrap()
            };
            assert_eq!(asked(&mut app), [23, 22, 21]);
            let named = r#"{"appid":21,"id":21,"success":1,"visible":true,"name":"Pack"}"#;
            put(&app, 21, us, named, now_secs());
            put(&app, 22, us, &gone(22), now_secs());
            let list = read(&app);
            let (name, on_its_way) = ("Pack", "…");
            assert_eq!(
                rows(&list),
                [(23, on_its_way, String::new()), (21, name, String::new())]
            );
            let without = t!("dlc.unnamed", count = 1);
            assert_eq!(list.hints, [MARKS.to_owned(), without]);
            assert_eq!(asked(&mut app), [23]);
            // Taiwan's store has answered: nothing more is asked for there.
            app.settings.region = Region::Tw;
            let list = read(&app);
            assert!(list.items.is_empty() && !list.awaited);
            assert_eq!(asked(&mut app), [0; 0]);
        });
    }

    #[test]
    fn names_arrive_in_their_place() {
        with_lang(Lang::En, || {
            let (app, _jobs, _ev) = app();
            put_list(&app, "11,13,12,13", now_secs());
            put_name(&app, 13, Lang::En, "C");
            // One that stands in, as for the games.
            put_name(&app, 12, Lang::ZhTw, "B");
            let list = read(&app);
            let none = String::new;
            assert_eq!(
                rows(&list),
                [(13, "C", none()), (12, "B", none()), (11, "…", none())]
            );
            assert!(list.awaited);
            assert_eq!(list.note, None);
            assert_eq!(list.hints, [MARKS]);
            put_name(&app, 11, Lang::En, "A");
            let list = read(&app);
            assert_eq!(rows(&list)[2], (11, "A", none()));
            assert!(!list.awaited);
            assert_eq!(app.dlc_state(GAME).count, 3);
        });
    }

    /// Steam tells the name of what is locked out of a store region, and nothing else. A full answer
    /// of the user's own region is better.
    #[test]
    fn a_dlc_locked_out_of_the_region_has_its_name() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            put_list(&app, "11", now_secs());
            let locked = |name| format!(r#"{{"id":11,"success":15,"name":"{name}"}}"#);
            let of_taiwan = CacheSource::StoreItems(Lang::En);
            put(&app, 11, of_taiwan, &locked("Locked Pack"), now_secs());
            let shown = |app: &App, name| {
                let list = read(app);
                assert_eq!(rows(&list), [(11, name, String::new())]);
                assert_eq!(list.hints, [MARKS]);
            };
            shown(&app, "Locked Pack");
            app.settings.region = Region::Us;
            let of_region = CacheSource::RegionItems(Region::Us, Lang::En);
            shown(&app, "Locked Pack");
            assert!(app.name_is_due(GAME)(11), "still asked for in the region");
            put(&app, 11, of_region, &locked("Locked There"), now_secs());
            shown(&app, "Locked Pack");
            put(&app, 11, of_taiwan, &locked(""), now_secs());
            shown(&app, "Locked There");
            put(&app, 11, of_taiwan, &locked("Locked Pack"), now_secs());
            let full = r#"{"appid":11,"id":11,"success":1,"visible":true,"name":"Full Pack"}"#;
            put(&app, 11, of_region, full, now_secs());
            shown(&app, "Full Pack");
        });
    }

    #[test]
    fn those_without_store_data_are_counted_and_not_listed() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            put_list(&app, "11,12,13", now_secs());
            put_name(&app, 11, Lang::En, "A");
            // An answer without data, and one with an empty name.
            let nothing = r#"{"id":12,"appid":0,"success":15,"name":""}"#;
            put(
                &app,
                12,
                CacheSource::StoreItems(Lang::En),
                nothing,
                now_secs(),
            );
            put_name(&app, 13, Lang::En, "");
            let list = read(&app);
            assert_eq!(rows(&list), [(11, "A", String::new())]);
            assert_eq!(list.hints, [MARKS, "2 more have no data in the store"]);
            assert!(!list.awaited);
            put_list(&app, "12", now_secs());
            let list = read(&app);
            assert_eq!(list.hints, ["1 more has no data in the store"]);
            assert!(list.items.is_empty());
            // Without a worker no name is on its way.
            put_list(&app, "14", now_secs());
            assert!(read(&app).awaited);
            app.worker_gone = true;
            assert!(!read(&app).awaited);
            app.worker_gone = false;
            app.jobs = None;
            let list = read(&app);
            assert!(!list.awaited);
            assert_eq!(list.hints, ["The name of 1 DLC has not been fetched"]);
        });
    }

    /// Nothing is known of them then, so it is not said that the store has nothing.
    #[test]
    fn names_that_could_not_be_fetched_are_not_awaited_or_called_missing() {
        with_lang(Lang::En, || {
            let (mut app, jobs, _ev) = app();
            put_list(&app, "11,12,13", now_secs());
            put_name(&app, 11, Lang::En, "A");
            // An answer for this one alone that was of no use.
            fail(&app, 12, CacheSource::StoreItems(Lang::En));
            let list = read(&app);
            assert_eq!(list.items.len(), 2);
            assert_eq!(
                list.hints,
                [MARKS, "The name of 1 DLC has not been fetched"]
            );
            fail(&app, GAME, CacheSource::DlcNames(Lang::En));
            let list = read(&app);
            assert_eq!(rows(&list), [(11, "A", String::new())]);
            assert!(!list.awaited);
            assert_eq!(
                list.hints,
                [MARKS, "The names of 2 DLC have not been fetched"]
            );
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], vec![vec![]]));
            app.cache.as_ref().unwrap().expire_app(GAME).unwrap();
            let names = vec![vec![13]];
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], names), "an update");
        });
    }

    /// The read that follows may take long; another game may be open at its end.
    #[test]
    fn the_worker_is_told_before_the_list_is_read() {
        let (mut app, jobs, _ev) = app();
        let source = app.open_dlc(GAME);
        assert!(jobs.try_iter().any(|j| matches!(j, Job::Dlc(GAME))));
        source.read();
    }

    #[test]
    fn a_game_without_dlc_and_one_that_is_not_known() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            let said = |app: &App| {
                let list = read(app);
                assert!(list.items.is_empty() && list.hints.is_empty());
                (list.note.unwrap(), list.awaited)
            };
            assert_eq!(said(&app), ("Loading…".into(), true));
            listed_locally(&mut app, &[11]);
            assert_eq!(said(&app), ("Loading…".into(), true), "it may lack some");
            assert_eq!(app.dlc_state(GAME).count, 1, "but tells how many to expect");
            listed_locally(&mut app, &[]);
            fail(&app, GAME, CacheSource::Dlc);
            assert_eq!(said(&app), ("Not fetched".into(), false));
            put_list(&app, "", now_secs());
            assert_eq!(said(&app), (NONE.into(), false));
            app.cache = None;
            assert_eq!(said(&app), ("Not fetched".into(), false));
        });
    }

    #[test]
    fn local_lists_stand_in_and_are_called_incomplete() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            listed_locally(&mut app, &[11, 12]);
            let details = r#"{"10":{"success":true,"data":{"name":"G","dlc":[12,13]}}}"#;
            put(&app, GAME, CacheSource::AppDetails(Lang::ZhTw), details, 0);
            fail(&app, GAME, CacheSource::Dlc);
            for id in 11..=13 {
                put_name(&app, id, Lang::En, "N");
            }
            let ids = |list: &DlcList| list.items.iter().map(|i| i.id).collect::<Vec<_>>();
            let list = read(&app);
            assert_eq!(ids(&list), [13, 12, 11]);
            assert_eq!(list.hints, [INCOMPLETE, MARKS]);
            // The store's own list, also an old one, takes their place.
            put_list(&app, "12", 0);
            let list = read(&app);
            assert_eq!(ids(&list), [12]);
            assert_eq!(list.hints, [MARKS]);
        });
    }

    #[test]
    fn only_what_is_known_is_marked() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            put_list(&app, "11,12,13,14", now_secs());
            for id in 11..=14 {
                put_name(&app, id, Lang::En, "N");
            }
            let marks = |app: &App| {
                rows(&read(app))
                    .into_iter()
                    .map(|r| r.2)
                    .collect::<Vec<_>>()
            };
            assert_eq!(marks(&app), ["", "", "", ""]);
            let game = |appid| OwnedGame {
                appid,
                name: String::new(),
                playtime_min: 0,
                last_played: None,
            };
            app.owned = Source::Ready(HashMap::from([11, 12].map(|id| (id, game(id)))));
            let root = std::env::temp_dir().join(format!("scs-app-dlc-{}", std::process::id()));
            let apps = root.join("steamapps");
            std::fs::create_dir_all(&apps).unwrap();
            let path = root.display().to_string().replace('\\', "\\\\");
            let folders = format!(r#""libraryfolders" {{ "0" {{ "path" "{path}" }} }}"#);
            std::fs::write(apps.join("libraryfolders.vdf"), folders).unwrap();
            let manifest = r#""AppState" { "appid" "10" "StateFlags" "4" "InstalledDepots" {
                "1" { "dlcappid" "12" } "2" { "dlcappid" "13" } } }"#;
            std::fs::write(apps.join("appmanifest_10.acf"), manifest).unwrap();
            app.thumb_dirs.steam_root = Some(root.clone());
            let all = marks(&app);
            std::fs::remove_dir_all(&root).unwrap();
            assert_eq!(all, ["", "Installed", "Owned+Installed", "Owned"]);
        });
    }

    fn jobs_of(app: &mut App, jobs: &Receiver<Job>) -> (Vec<u32>, Vec<Vec<u32>>) {
        jobs.try_iter().for_each(drop);
        app.request_dlc(GAME);
        let (mut lists, mut names) = (Vec::new(), Vec::new());
        for job in jobs.try_iter() {
            match job {
                Job::Dlc(id) => lists.push(id),
                Job::DlcNames { lang, game, ids } => {
                    assert_eq!((lang, game), (Lang::En, GAME));
                    names.push(ids);
                }
                _ => panic!("another job"),
            }
        }
        (lists, names)
    }

    #[test]
    fn the_names_are_asked_for_once_the_list_is_known() {
        with_lang(Lang::En, || {
            let (mut app, jobs, _ev) = app();
            listed_locally(&mut app, &[21]);
            // None takes the place of those of the last game.
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], vec![vec![]]));
            fail(&app, GAME, CacheSource::Dlc);
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], vec![vec![21]]));
            put_list(&app, "11,12,13", now_secs());
            put_name(&app, 11, Lang::En, "A");
            put_name(&app, 12, Lang::ZhTw, "B");
            let names = vec![vec![13, 12]];
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], names.clone()));
            put_list(&app, "11,12,13", 0);
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], names), "an old list");
            put_list(&app, "11", now_secs());
            assert_eq!(jobs_of(&mut app, &jobs), (vec![GAME], vec![vec![]]));
            app.worker_gone = true;
            assert_eq!(jobs_of(&mut app, &jobs), (vec![], vec![]));
        });
    }

    #[test]
    fn the_panel_reads_the_list_again_when_something_came() {
        let (mut app, _jobs, ev) = app();
        app.rebuild_all(false);
        let changes = |app: &App| {
            let details = serde_json::to_value(app.details(1).unwrap()).unwrap();
            assert_eq!(details["dlc"]["count"], 0);
            details["dlc"]["changes"].as_u64().unwrap()
        };
        let before = changes(&app);
        app.take_changes();
        ev.send(Event::Dlc(1)).unwrap();
        app.handle_events();
        assert_eq!(app.take_changes(), Some(true));
        assert_eq!(changes(&app), before + 1);
        app.rebuild_all(false);
        assert_eq!(changes(&app), before + 2, "the owned games may be others");
    }
}
