//! Wishlist: fetching it, its menu state, the appids to price, and the price and date added on the rows.

use super::App;
use super::data::now_secs;
use super::format::Pending;
use crate::cache::{Cached, Source as CacheSource};
use crate::fetch::parse::{WishlistItem, parse_price, parse_wishlist};
use crate::i18n::lang;
use crate::model::{GameRow, Price, PriceTarget};
use crate::settings::CollectionChoice;
use crate::state::{Reason, Source};
use crate::t;
use crate::worker::{Job, ListError};

impl App {
    /// Asks the worker for the current account's wishlist (not fetched again within 1 day of the cache); the last list stays while fetching.
    pub(super) fn request_wishlist(&mut self) {
        match self.current_account().map(|a| (a.steamid64, a.account_id)) {
            // Without a worker no answer comes: the list the app kept last is all there is.
            Some((_, account_id)) if self.jobs.is_none() => {
                self.wishlist = self.saved_wishlist(account_id);
            }
            Some((steamid64, _)) => {
                self.wishlist.start_loading();
                self.send(Job::Wishlist { steamid64 });
            }
            None => self.wishlist = Source::Unavailable(Reason::NoAccount),
        }
    }

    /// The wishlist the app kept for this account, for an App without a worker, as the owned list:
    /// Unavailable when none was kept, failed with the reason when it cannot be read.
    pub(super) fn saved_wishlist(&self, account_id: u32) -> Source<Vec<WishlistItem>> {
        let Some(cache) = &self.cache else {
            return Source::Unavailable(Reason::NotFound);
        };
        let body = match cache.body(account_id, CacheSource::Wishlist) {
            Ok(Some(body)) => body,
            Ok(None) => return Source::Unavailable(Reason::NotFound),
            Err(e) => return Source::failed(t!("cache.not_read", error = e)),
        };
        match parse_wishlist(&body) {
            Ok(Some(items)) => Source::Ready(items),
            // Kept by the worker for this, so a reader says what the app says.
            Ok(None) => Source::Unavailable(Reason::EmptyOrPrivate),
            Err(e) => Source::failed(e),
        }
    }

    /// The worker reports the wishlist; a request sent before switching accounts is dropped. An empty or private list clears the old one;
    /// a failed fetch keeps the last list. The selected list is never rewritten.
    pub(super) fn wishlist_loaded(
        &mut self,
        steamid64: u64,
        result: Result<Option<Vec<WishlistItem>>, ListError>,
    ) {
        if self.current_account().map(|a| a.steamid64) != Some(steamid64) {
            return;
        }
        let before = self.wishlist.value().cloned();
        match result {
            Ok(Some(items)) => self.wishlist.apply(Ok::<_, String>(items)),
            Ok(None) => self.wishlist = Source::Unavailable(Reason::EmptyOrPrivate),
            Err(e) => {
                self.push_error(t!("wishlist.fetch_failed", error = e));
                self.wishlist.apply(Err(e));
            }
        }
        if self.settings.collection == CollectionChoice::Wishlist {
            self.rebuild_all(true);
        } else if self.wishlist.value() != before.as_ref() {
            // Games in other lists can be on the wishlist too: update the date added; the shown games did not change, so fetch nothing more.
            self.rebuild_all(false);
        }
    }

    /// "Wishlist" in the collection menu: None means no account (not shown); Err is the reason it cannot be selected.
    pub(super) fn wishlist_menu(&self) -> Option<Result<(), String>> {
        self.current_account()?;
        if self.wishlist.value().is_some() || self.wishlist.is_loading() {
            return Some(Ok(()));
        }
        Some(Err(match &self.wishlist {
            Source::Failed { error, .. } => error.to_string(),
            Source::Unavailable(Reason::EmptyOrPrivate) => t!("wishlist.empty_or_private"),
            // Without a worker, refreshing cannot help.
            _ if self.jobs.is_none() => t!("wishlist.no_network"),
            _ => t!("wishlist.not_fetched"),
        }))
    }

    /// Appids when "wishlist" is selected: Some(None) means still fetching (the table shows "loading");
    /// None means not selected or not available (handled like any list, showing all collections for now).
    pub(super) fn wishlist_ids(&self) -> Option<Option<Vec<u32>>> {
        if self.settings.collection != CollectionChoice::Wishlist {
            return None;
        }
        if self.wishlist.is_waiting() || self.local_loading() {
            return Some(None);
        }
        let mut ids: Vec<u32> = self.wishlist.value()?.iter().map(|i| i.appid).collect();
        ids.sort_unstable();
        ids.dedup();
        Some(Some(ids))
    }

    /// Owned: in the owned games, the local play records or any collection.
    pub(super) fn owns(&self, appid: u32) -> bool {
        self.owned.value().is_some_and(|m| m.contains_key(&appid))
            || self.local.value().is_some_and(|m| m.contains_key(&appid))
            || self.cols().iter().any(|c| c.apps.contains(&appid))
    }

    /// Whether the game has a page in the Steam library, which the table thumbnail opens: only an
    /// owned game has one, and only the wishlist shows games that are not owned.
    pub(super) fn has_library_page(&self, appid: u32) -> bool {
        self.settings.collection != CollectionChoice::Wishlist || self.owns(appid)
    }

    /// This game on the wishlist.
    pub(super) fn wishlist_item(&self, appid: u32) -> Option<&WishlistItem> {
        self.wishlist.value()?.iter().find(|i| i.appid == appid)
    }

    /// Fills in the date added to the wishlist and the price. Only when "wishlist" is selected do unowned games need a price;
    /// other rows leave the price column blank and fetch nothing.
    pub(super) fn fill_wishlist(&self, row: &mut GameRow, pending: &mut Pending, now: i64) {
        let Some(item) = self.wishlist_item(row.appid) else {
            return;
        };
        row.wishlist_added = item.date_added;
        row.price_wanted =
            self.settings.collection == CollectionChoice::Wishlist && !self.owns(row.appid);
        if row.price_wanted {
            pending.price = self.fill_price(row, now);
        }
    }

    /// Fills in the price and the user's target for it; returns whether the price was never fetched.
    pub(super) fn fill_price(&self, row: &mut GameRow, now: i64) -> bool {
        let Some(c) = &self.cache else {
            return false;
        };
        let region = self.settings.region;
        let state = c.get(row.appid, CacheSource::Price(region), now);
        row.price = self.cached_price(row.appid);
        row.target = (self.targets.get(&(row.appid, region))).map(|t| PriceTarget {
            region,
            cents: t.cents,
            recent: matches!(state, Ok(Cached::Fresh(_))),
        });
        matches!(state, Ok(Cached::Missing))
    }

    /// Whether the last fetched price is recent enough to say what the game costs now: as long as the
    /// worker would not fetch it again (6 hours). One from the future or marked for a forced update
    /// is not.
    pub(super) fn price_recent(&self, appid: u32, now: i64) -> bool {
        let src = CacheSource::Price(self.settings.region);
        (self.cache.as_ref())
            .is_some_and(|c| matches!(c.get(appid, src, now), Ok(Cached::Fresh(_))))
    }

    /// The last fetched price, with the fetch time; None when never fetched or that fetch had no price.
    /// For display: an expired or recently failed fetch still shows the price saved before; the worker decides whether to fetch again.
    /// Only that of the current store region: another region's price is never shown.
    pub(super) fn cached_price(&self, appid: u32) -> Option<Price> {
        let c = self.cache.as_ref()?;
        let region = self.settings.region;
        let src = CacheSource::Price(region);
        let body = c.body(appid, src).ok()??;
        let mut price = parse_price(&body, region).ok()??;
        price.updated = c.fetched_at(appid, src).ok().flatten();
        Some(price)
    }

    /// Records each row's price (writing only changes), then fills in the comparison with the records.
    pub(super) fn record_prices(&mut self) {
        let prices = self.rows.iter().filter_map(|r| Some((r.appid, r.price?)));
        self.history.record_prices(prices, now_secs());
        for r in &mut self.rows {
            if let Some(price) = &r.price {
                r.price_trend = self.history.price_trend(r.appid, price);
            }
        }
    }

    /// Asks the worker to fetch prices only for the rows that need them now (replacing the last set; an empty one stops fetching prices).
    pub(super) fn send_prices(&mut self) {
        let ids: Vec<u32> = self
            .rows
            .iter()
            .filter(|r| r.price_wanted)
            .map(|r| r.appid)
            .collect();
        self.send(Job::Prices(lang(), self.settings.region, ids));
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::{app, refreshed};
    use super::*;
    use crate::app::action::Action;
    use crate::cache::Source as CacheSource;
    use crate::fetch::FetchError;
    use crate::fetch::parse::OwnedGame;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{SortField, SortKey};
    use crate::region::Region;
    use crate::steam::localconfig::LocalPlay;
    use crate::worker::Event;
    use std::collections::HashMap;
    use std::sync::mpsc::Receiver;

    fn item(appid: u32, date_added: Option<i64>) -> WishlistItem {
        WishlistItem {
            appid,
            priority: None,
            date_added,
        }
    }

    fn prices(jobs: &Receiver<Job>) -> Vec<Vec<u32>> {
        jobs.try_iter()
            .filter_map(|j| match j {
                Job::Prices(_, _, ids) => Some(ids),
                _ => None,
            })
            .collect()
    }

    fn shown(app: &App) -> Vec<u32> {
        let mut ids: Vec<u32> = app.rows.iter().map(|r| r.appid).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn wishlist_lists_its_apps_and_prices_only_unowned() {
        let (mut app, jobs, _ev) = app();
        // Collection uc-a = [1, 2]: 2 is owned.
        app.wishlist = Source::Ready(vec![item(2, Some(100)), item(7, Some(200)), item(9, None)]);
        app.act(Action::Collection {
            choice: CollectionChoice::Wishlist,
        });
        assert_eq!(shown(&app), [2, 7, 9]);
        let sent: Vec<Job> = jobs.try_iter().collect();
        let prices: Vec<&Vec<u32>> = sent
            .iter()
            .filter_map(|j| match j {
                Job::Prices(_, _, ids) => Some(ids),
                _ => None,
            })
            .collect();
        assert_eq!(prices.len(), 1);
        let mut p = prices[0].clone();
        p.sort_unstable();
        assert_eq!(p, [7, 9], "owned games are not priced");
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Refresh(_, ids) if ids == &[2, 7, 9]))
        );
        let row = |id| app.rows.iter().find(|r| r.appid == id).unwrap();
        assert!(!row(2).price_wanted && row(7).price_wanted);
        assert_eq!(row(7).wishlist_added, Some(200));
        assert!(app.pending[&7].price, "no price fetched yet");
        app.act(Action::Refresh);
        let mut again = self::prices(&jobs);
        again.iter_mut().for_each(|ids| ids.sort_unstable());
        assert_eq!(again, [p], "asked for again: a price may have expired");
    }

    #[test]
    fn owned_lists_send_no_price_requests() {
        let (mut app, jobs, _ev) = app();
        app.wishlist = Source::Ready(vec![item(1, None), item(7, None)]);
        app.rebuild_all(true);
        app.act(Action::Refresh);
        let p = prices(&jobs);
        assert!(!p.is_empty());
        assert!(
            p.iter().all(Vec::is_empty),
            "all collections: no prices fetched {p:?}"
        );
        assert!(
            app.rows
                .iter()
                .all(|r| !r.price_wanted && r.price.is_none())
        );
        // Games in the owned games are not priced either.
        app.owned = Source::Ready(HashMap::from([(
            7,
            OwnedGame {
                appid: 7,
                name: String::new(),
                playtime_min: 0,
                last_played: None,
            },
        )]));
        app.act(Action::Collection {
            choice: CollectionChoice::Wishlist,
        });
        assert_eq!(prices(&jobs), [Vec::<u32>::new()]);
    }

    /// Games with local play records count as owned too and are not priced.
    #[test]
    fn locally_played_games_send_no_price_requests() {
        let (mut app, jobs, _ev) = app();
        app.wishlist = Source::Ready(vec![item(7, None)]);
        app.local = Source::Ready(HashMap::from([(
            7,
            LocalPlay {
                playtime_min: 60,
                last_played: None,
            },
        )]));
        app.act(Action::Collection {
            choice: CollectionChoice::Wishlist,
        });
        assert_eq!(shown(&app), [7]);
        assert_eq!(prices(&jobs), [Vec::<u32>::new()]);
    }

    #[test]
    fn cached_price_fills_row_with_update_time() {
        let (mut app, _jobs, _ev) = app();
        app.settings.collection = CollectionChoice::Wishlist;
        app.wishlist = Source::Ready(vec![item(7, None)]);
        let body = r#"{"success":1,"best_purchase_option":{"final_price_in_cents":"8000","original_price_in_cents":"26800","discount_pct":70}}"#;
        let c = app.cache.as_ref().unwrap();
        c.put_ok(7, CacheSource::Price(Region::Tw), body, 1_700_000_000)
            .unwrap();
        app.rebuild_all(false);
        assert_eq!(
            app.rows[0].price,
            Some(Price {
                region: Region::Tw,
                original_cents: 26_800,
                final_cents: 8_000,
                discount_pct: 70,
                updated: Some(1_700_000_000),
            })
        );
        assert!(!app.pending[&7].price);
    }

    #[test]
    fn price_drop_is_marked_and_survives_force_update() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, ev) = app();
            app.settings.collection = CollectionChoice::Wishlist;
            app.wishlist = Source::Ready(vec![item(7, None), item(8, None)]);
            let put = |app: &App, cents: u64, at: i64| {
                let body = format!(
                    r#"{{"success":1,"best_purchase_option":{{"final_price_in_cents":"{cents}"}}}}"#
                );
                let c = app.cache.as_ref().unwrap();
                c.put_ok(7, CacheSource::Price(Region::Tw), &body, at)
                    .unwrap();
            };
            put(&app, 26_800, 1_700_000_000);
            app.rebuild_all(false);
            let row = |app: &App, id| app.rows.iter().find(|r| r.appid == id).unwrap().clone();
            assert!(
                !row(&app, 7).price_trend.unwrap().at_low,
                "the first record"
            );
            assert_eq!(row(&app, 8).price_trend, None, "no price");

            // A forced refresh first deletes this game's cache, then fetches the new price.
            let c = app.cache.as_ref().unwrap();
            c.remove(7, CacheSource::Price(Region::Tw)).unwrap();
            put(&app, 8_000, 1_700_100_000);
            ev.send(Event::AppUpdated(7)).unwrap();
            app.handle_events();
            let t = row(&app, 7).price_trend.unwrap();
            assert!(t.at_low && t.dropped);
            assert_eq!((t.low_cents, t.since), (8_000, 1_700_000_000));
            let rows = serde_json::to_value(app.table()).unwrap();
            let r = rows.as_array().unwrap().iter().find(|r| r["id"] == 7);
            assert_eq!(r.unwrap()["s"], "史低（記錄以來）"); // cjk-ok: zh-TW wording

            // A failed forced refresh keeps the price, the update time and the mark.
            let before = row(&app, 7);
            let c = app.cache.as_ref().unwrap();
            c.expire_app(7).unwrap();
            for failed in [false, true] {
                if failed {
                    let c = app.cache.as_ref().unwrap();
                    c.put_failed(7, CacheSource::Price(Region::Tw), 1_700_200_000)
                        .unwrap();
                }
                ev.send(Event::AppUpdated(7)).unwrap();
                app.handle_events();
                let after = row(&app, 7);
                assert_eq!(after.price, before.price);
                assert_eq!(after.price_trend, before.price_trend);
            }
        });
    }

    /// The rows have the prices of the current store region only: a new region shows its own
    /// prices, or no data while they are fetched, never another region's. Going back finds the
    /// prices and records of the first region again. The language stays as it is.
    #[test]
    fn switching_the_region_switches_the_prices() {
        let (mut app, jobs, ev) = app();
        app.settings.collection = CollectionChoice::Wishlist;
        app.wishlist = Source::Ready(vec![item(7, None), item(8, None)]);
        let put = |app: &App, region, appid, cents: u64, at: i64| {
            let body = format!(
                r#"{{"success":1,"best_purchase_option":{{"final_price_in_cents":"{cents}","original_price_in_cents":"26800"}}}}"#
            );
            let c = app.cache.as_ref().unwrap();
            c.put_ok(appid, CacheSource::Price(region), &body, at)
                .unwrap();
        };
        let row = |app: &App, id| app.rows.iter().find(|r| r.appid == id).unwrap().clone();
        let cell = |app: &App, id| {
            let rows = serde_json::to_value(app.table()).unwrap();
            let r = rows.as_array().unwrap().iter().find(|r| r["id"] == id);
            let r = r.unwrap().clone();
            (r["c"][14].as_str().unwrap().to_string(), r["s"].clone())
        };
        put(&app, Region::Tw, 7, 26_800, 1_700_000_000);
        put(&app, Region::Tw, 8, 10_000, 1_700_000_000);
        app.rebuild_all(false);
        put(&app, Region::Tw, 7, 8_000, 1_700_100_000);
        ev.send(Event::AppUpdated(7)).unwrap();
        app.handle_events();
        assert!(row(&app, 7).price_trend.unwrap().at_low);
        jobs.try_iter().count();
        let (lang, language) = (crate::i18n::lang(), app.settings.language);

        app.settings_dirty = None;
        app.act(Action::Region { region: Region::Us });
        assert_eq!(app.settings.region, Region::Us);
        assert!(app.settings_dirty.is_some(), "saved");
        assert_eq!(
            (crate::i18n::lang(), app.settings.language),
            (lang, language)
        );
        for id in [7, 8] {
            let r = row(&app, id);
            assert_eq!((r.price, r.price_trend), (None, None), "{id}");
            assert!(app.pending[&id].price, "{id}");
        }
        assert_eq!(cell(&app, 7).0, "…");
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            matches!(&sent[..], [Job::Prices(_, Region::Us, ids), Job::Refresh(..), ..] if ids.len() == 2),
            "the store data of games that Taiwan's store does not have follows the region too"
        );

        // The price in the United States arrives: in dollars, and no mark from Taiwan's records.
        put(&app, Region::Us, 7, 999, 1_700_200_000);
        ev.send(Event::AppUpdated(7)).unwrap();
        app.handle_events();
        let r = row(&app, 7);
        assert_eq!(
            r.price.map(|p| (p.region, p.final_cents)),
            Some((Region::Us, 999))
        );
        let t = r.price_trend.unwrap();
        assert_eq!((t.region, t.at_low, t.dropped), (Region::Us, false, false));
        assert_eq!(cell(&app, 7), ("$9.99".into(), serde_json::Value::Null));
        // No price in this region sorts last both ways.
        for descending in [false, true] {
            app.settings.sort = vec![SortKey {
                field: SortField::Price,
                descending,
            }];
            app.rebuild_all(false);
            assert_eq!(shown_in_order(&app), [7, 8], "{descending}");
        }

        // Back to Taiwan: its prices and records are all there.
        app.act(Action::Region { region: Region::Tw });
        let r = row(&app, 7);
        assert_eq!(
            r.price.map(|p| (p.region, p.final_cents)),
            Some((Region::Tw, 8_000))
        );
        assert!(r.price_trend.unwrap().at_low);
        assert_eq!(cell(&app, 7).0, "NT$ 80");
        assert_eq!(row(&app, 8).price.unwrap().final_cents, 10_000);
        assert_eq!(app.history.prices(7, Region::Us, i64::MAX).0.len(), 1);
        assert_eq!(app.history.prices(7, Region::Tw, i64::MAX).0.len(), 2);
        // The same region again changes nothing.
        jobs.try_iter().count();
        app.settings_dirty = None;
        app.act(Action::Region { region: Region::Tw });
        assert!(app.settings_dirty.is_none() && jobs.try_iter().next().is_none());
    }

    fn shown_in_order(app: &App) -> Vec<u32> {
        app.rows.iter().map(|r| r.appid).collect()
    }

    #[test]
    fn waiting_for_wishlist_shows_loading() {
        let (mut app, jobs, ev) = app();
        app.settings.collection = CollectionChoice::Wishlist;
        app.request_wishlist();
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j, Job::Wishlist { steamid64: 1 }))
        );
        app.rebuild_all(true);
        assert!(app.loading);
        assert_eq!(
            app.wishlist_menu(),
            Some(Ok(())),
            "selectable while fetching"
        );
        ev.send(Event::Wishlist {
            steamid64: 1,
            result: Ok(Some(vec![item(5, None)])),
        })
        .unwrap();
        app.handle_events();
        assert!(!app.loading);
        assert_eq!(shown(&app), [5]);
        assert_eq!(refreshed(&jobs), [vec![5]]);
    }

    #[test]
    fn empty_or_private_wishlist_explains_and_keeps_choice() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.collection = CollectionChoice::Wishlist;
            app.wishlist = Source::Ready(vec![item(5, None)]);
            app.wishlist_loaded(1, Ok(None));
            assert_eq!(
                app.settings.collection,
                CollectionChoice::Wishlist,
                "not rewritten"
            );
            assert_eq!(shown(&app), [1, 2], "shows all collections for now");
            assert_eq!(
                app.wishlist_menu(),
                Some(Err(
                    "願望清單是空的，或 Steam 個人檔案的「遊戲詳細資料」不是公開的".to_string() // cjk-ok: zh-TW wording
                ))
            );
            assert!(!app.fix_choice(), "the selection is still valid");
        });
    }

    #[test]
    fn wishlist_arrival_updates_added_time_in_other_lists() {
        let (mut app, jobs, _ev) = app();
        app.settings.sort = vec![SortKey {
            field: SortField::WishlistAdded,
            descending: true,
        }];
        app.rebuild_all(false);
        let added = |app: &App| -> Vec<(u32, Option<i64>)> {
            app.rows
                .iter()
                .map(|r| (r.appid, r.wishlist_added))
                .collect()
        };
        assert_eq!(added(&app), [(1, None), (2, None)]);
        app.wishlist_loaded(1, Ok(Some(vec![item(2, Some(100))])));
        assert_eq!(
            added(&app),
            [(2, Some(100)), (1, None)],
            "filled in and sorted again"
        );
        app.wishlist_loaded(1, Ok(None));
        assert_eq!(
            added(&app),
            [(1, None), (2, None)],
            "updated after the list is emptied too"
        );
        assert!(
            jobs.try_iter().next().is_none(),
            "the shown games did not change, so no job is sent"
        );
    }

    #[test]
    fn failure_keeps_previous_wishlist_and_other_accounts_are_dropped() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.collection = CollectionChoice::Wishlist;
            app.wishlist_loaded(1, Err(ListError::Fetch(FetchError::Http(500))));
            assert_eq!(app.wishlist_menu(), Some(Err("HTTP 錯誤：500".into()))); // cjk-ok: zh-TW wording
            assert_eq!(shown(&app), [1, 2]);
            app.wishlist_loaded(1, Ok(Some(vec![item(5, None)])));
            app.wishlist_loaded(1, Err(ListError::RateLimited));
            assert_eq!(shown(&app), [5], "keeps the last list");
            assert_eq!(app.wishlist_menu(), Some(Ok(())));
            app.wishlist_loaded(99, Ok(Some(vec![item(6, None)])));
            assert_eq!(shown(&app), [5], "a result of another account is dropped");
            assert_eq!(app.settings.collection, CollectionChoice::Wishlist);
        });
    }

    #[test]
    fn no_account_hides_wishlist() {
        let (mut app, _jobs, _ev) = app();
        app.settings.account_id = None;
        assert_eq!(app.wishlist_menu(), None);
        app.request_wishlist();
        assert_eq!(app.wishlist, Source::Unavailable(Reason::NoAccount));
    }

    /// The reason follows the language also when the answer came before the change.
    #[test]
    fn menu_reasons_follow_the_language() {
        let (mut app, _jobs, _ev) = app();
        let reasons = |app: &App| {
            [Lang::En, Lang::ZhTw]
                .map(|lang| with_lang(lang, || app.wishlist_menu().unwrap().unwrap_err()))
        };
        assert_eq!(
            reasons(&app),
            [
                "The wishlist has not been fetched yet. Click “Refresh”",
                "還沒取得願望清單，請按「重新抓取」", // cjk-ok: zh-TW wording
            ]
        );
        app.wishlist_loaded(1, Ok(None));
        let private = reasons(&app);
        assert_eq!(
            private,
            [
                "The wishlist is empty, or “Game details” in the Steam profile is not public",
                "願望清單是空的，或 Steam 個人檔案的「遊戲詳細資料」不是公開的", // cjk-ok: zh-TW wording
            ]
        );
        app.jobs = None;
        assert_eq!(reasons(&app), private, "what Steam answered still counts");
        app.wishlist = Source::NotLoaded;
        assert_eq!(
            reasons(&app),
            [
                "This mode has no network access, so the wishlist cannot be fetched",
                "目前的模式沒有網路，無法取得願望清單", // cjk-ok: zh-TW wording
            ]
        );
    }

    #[test]
    fn failure_in_both_languages() {
        for (lang, want) in [
            (Lang::En, "Could not fetch the wishlist: Network error: x"),
            (Lang::ZhTw, "取得願望清單失敗：網路錯誤：x"), // cjk-ok: zh-TW wording
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev) = app();
                app.wishlist_loaded(1, Err(ListError::Fetch(FetchError::Network("x".into()))));
                assert_eq!(app.errors.lines(), [want]);
            });
        }
    }

    /// The reason in the menu follows the language; the message in the error list stays.
    #[test]
    fn failed_reason_follows_the_language() {
        let (mut app, _jobs, _ev) = app();
        app.wishlist_loaded(1, Err(ListError::WishlistFailedRecently));
        let lines = [
            "Could not fetch the wishlist: The wishlist could not be fetched before; \
             the next try is a day after that",
        ];
        assert_eq!(app.errors.lines(), lines);
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                app.wishlist_menu(),
                Some(Err("願望清單先前抓取失敗，1 天內不重試".into())) // cjk-ok: zh-TW wording
            );
            assert_eq!(app.errors.lines(), lines);
        });
        assert_eq!(
            app.wishlist_menu(),
            Some(Err(
                "The wishlist could not be fetched before; the next try is a day after that".into()
            ))
        );
    }
}
