//! 願望清單：取得、選單狀態、要抓價格的 appid，以及列上的價格與加入時間。

use super::App;
use super::data::now_secs;
use super::format::Pending;
use crate::cache::{Cached, Source as CacheSource};
use crate::fetch::parse::{WishlistItem, parse_price};
use crate::i18n::lang;
use crate::model::{GameRow, Price};
use crate::settings::CollectionChoice;
use crate::state::{Reason, Source};
use crate::t;
use crate::worker::{Job, ListError};

impl App {
    /// 請 worker 取得目前帳號的願望清單（快取 1 天內不重抓）；取得期間留著上次的清單。
    pub(super) fn request_wishlist(&mut self) {
        match self.current_account().map(|a| a.steamid64) {
            // Without a worker no answer comes: do not show the list as loading.
            Some(_) if self.jobs.is_none() => {}
            Some(steamid64) => {
                self.wishlist.start_loading();
                self.send(Job::Wishlist { steamid64 });
            }
            None => self.wishlist = Source::Unavailable(Reason::NoAccount),
        }
    }

    /// worker 回報願望清單；切換帳號前送出的請求丟掉。空的／不公開時清掉舊清單；
    /// 取得失敗時沿用上次的清單。所選的清單一律不改寫。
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
            // 其他清單裡的遊戲也可能在願望清單上：更新加入時間；顯示的遊戲沒變，不補抓。
            self.rebuild_all(false);
        }
    }

    /// 收藏選單的「願望清單」：None 表示沒有帳號（不顯示）；Err 是不能選的原因。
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

    /// 選「願望清單」時的 appid：Some(None) 表示還在取得（表格顯示「載入中」）；
    /// None 表示沒選或取不到（照一般清單處理，暫時顯示所有收藏）。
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

    /// 已擁有：擁有清單、本機遊玩紀錄或任一收藏裡有它。
    fn owns(&self, appid: u32) -> bool {
        self.owned.value().is_some_and(|m| m.contains_key(&appid))
            || self.local.value().is_some_and(|m| m.contains_key(&appid))
            || self.cols().iter().any(|c| c.apps.contains(&appid))
    }

    /// 願望清單上的這一款。
    fn wishlist_item(&self, appid: u32) -> Option<&WishlistItem> {
        self.wishlist.value()?.iter().find(|i| i.appid == appid)
    }

    /// 填入加入願望清單的時間與價格。只有選「願望清單」時、沒擁有的遊戲才要價格；
    /// 其餘的列價格欄空白，也不會去抓。
    pub(super) fn fill_wishlist(&self, row: &mut GameRow, pending: &mut Pending, now: i64) {
        let Some(item) = self.wishlist_item(row.appid) else {
            return;
        };
        row.wishlist_added = item.date_added;
        row.price_wanted =
            self.settings.collection == CollectionChoice::Wishlist && !self.owns(row.appid);
        let Some(c) = self.cache.as_ref().filter(|_| row.price_wanted) else {
            return;
        };
        row.price = self.cached_price(row.appid);
        pending.price = matches!(
            c.get(row.appid, CacheSource::Price, now),
            Ok(Cached::Missing)
        );
    }

    /// 最近一次抓到的價格，附抓取時間；沒抓過或那次沒有價格時為 None。
    /// 顯示用：過期或近期失敗時仍用先前存下的價格；要不要重抓由 worker 判斷。
    pub(super) fn cached_price(&self, appid: u32) -> Option<Price> {
        let c = self.cache.as_ref()?;
        let body = c.body(appid, CacheSource::Price).ok()??;
        let mut price = parse_price(&body).ok()??;
        price.updated = c.fetched_at(appid, CacheSource::Price).ok().flatten();
        Some(price)
    }

    /// 記下各列的價格（有變的才寫入），再填入和紀錄比較的結果。
    pub(super) fn record_prices(&mut self) {
        let prices = self.rows.iter().filter_map(|r| Some((r.appid, r.price?)));
        self.history.record_prices(prices, now_secs());
        for r in &mut self.rows {
            if let Some(price) = &r.price {
                r.price_trend = self.history.price_trend(r.appid, price);
            }
        }
    }

    /// 請 worker 只替目前要價格的列抓價格（整組取代上一次；沒有就送空的，停止抓價格）。
    pub(super) fn send_prices(&mut self) {
        let ids: Vec<u32> = self
            .rows
            .iter()
            .filter(|r| r.price_wanted)
            .map(|r| r.appid)
            .collect();
        self.send(Job::Prices(lang(), ids));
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
                Job::Prices(_, ids) => Some(ids),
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
        // 收藏 uc-a = [1, 2]：2 已擁有。
        app.wishlist = Source::Ready(vec![item(2, Some(100)), item(7, Some(200)), item(9, None)]);
        app.act(Action::Collection {
            choice: CollectionChoice::Wishlist,
        });
        assert_eq!(shown(&app), [2, 7, 9]);
        let sent: Vec<Job> = jobs.try_iter().collect();
        let prices: Vec<&Vec<u32>> = sent
            .iter()
            .filter_map(|j| match j {
                Job::Prices(_, ids) => Some(ids),
                _ => None,
            })
            .collect();
        assert_eq!(prices.len(), 1);
        let mut p = prices[0].clone();
        p.sort_unstable();
        assert_eq!(p, [7, 9], "已擁有的不抓價格");
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Refresh(_, ids) if ids == &[2, 7, 9]))
        );
        let row = |id| app.rows.iter().find(|r| r.appid == id).unwrap();
        assert!(!row(2).price_wanted && row(7).price_wanted);
        assert_eq!(row(7).wishlist_added, Some(200));
        assert!(app.pending[&7].price, "還沒抓到價格");
    }

    #[test]
    fn owned_lists_send_no_price_requests() {
        let (mut app, jobs, _ev) = app();
        app.wishlist = Source::Ready(vec![item(1, None), item(7, None)]);
        app.rebuild_all(true);
        app.act(Action::Refresh);
        let p = prices(&jobs);
        assert!(!p.is_empty());
        assert!(p.iter().all(Vec::is_empty), "所有收藏：不抓任何價格 {p:?}");
        assert!(
            app.rows
                .iter()
                .all(|r| !r.price_wanted && r.price.is_none())
        );
        // 擁有清單上的也不抓。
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

    /// 本機有遊玩紀錄的也算已擁有，不抓價格。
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
        c.put_ok(7, CacheSource::Price, body, 1_700_000_000)
            .unwrap();
        app.rebuild_all(false);
        assert_eq!(
            app.rows[0].price,
            Some(Price {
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
                c.put_ok(7, CacheSource::Price, &body, at).unwrap();
            };
            put(&app, 26_800, 1_700_000_000);
            app.rebuild_all(false);
            let row = |app: &App, id| app.rows.iter().find(|r| r.appid == id).unwrap().clone();
            assert!(!row(&app, 7).price_trend.unwrap().at_low, "第一筆");
            assert_eq!(row(&app, 8).price_trend, None, "沒有價格");

            // 強制更新會先刪掉這一款的快取，再抓到新價格。
            let c = app.cache.as_ref().unwrap();
            c.remove(7, CacheSource::Price).unwrap();
            put(&app, 8_000, 1_700_100_000);
            ev.send(Event::AppUpdated(7)).unwrap();
            app.handle_events();
            let t = row(&app, 7).price_trend.unwrap();
            assert!(t.at_low && t.dropped);
            assert_eq!((t.low_cents, t.since), (8_000, 1_700_000_000));
            let rows = serde_json::to_value(app.table()).unwrap();
            let r = rows.as_array().unwrap().iter().find(|r| r["id"] == 7);
            assert_eq!(r.unwrap()["s"], "史低（記錄以來）");

            // 強制更新失敗，價格、更新時間與標示都不變。
            let before = row(&app, 7);
            let c = app.cache.as_ref().unwrap();
            c.expire_app(7).unwrap();
            for failed in [false, true] {
                if failed {
                    let c = app.cache.as_ref().unwrap();
                    c.put_failed(7, CacheSource::Price, 1_700_200_000).unwrap();
                }
                ev.send(Event::AppUpdated(7)).unwrap();
                app.handle_events();
                let after = row(&app, 7);
                assert_eq!(after.price, before.price);
                assert_eq!(after.price_trend, before.price_trend);
            }
        });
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
        assert_eq!(app.wishlist_menu(), Some(Ok(())), "取得中也能選");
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
                "不改寫"
            );
            assert_eq!(shown(&app), [1, 2], "暫時顯示所有收藏");
            assert_eq!(
                app.wishlist_menu(),
                Some(Err(
                    "願望清單是空的，或 Steam 個人檔案的「遊戲詳細資料」不是公開的".to_string()
                ))
            );
            assert!(!app.fix_choice(), "選擇仍有效");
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
        assert_eq!(added(&app), [(2, Some(100)), (1, None)], "填入並重新排序");
        app.wishlist_loaded(1, Ok(None));
        assert_eq!(added(&app), [(1, None), (2, None)], "清單清空後也更新");
        assert!(jobs.try_iter().next().is_none(), "顯示的遊戲沒變，不送工作");
    }

    #[test]
    fn failure_keeps_previous_wishlist_and_other_accounts_are_dropped() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.collection = CollectionChoice::Wishlist;
            app.wishlist_loaded(1, Err(ListError::Fetch(FetchError::Http(500))));
            assert_eq!(app.wishlist_menu(), Some(Err("HTTP 錯誤：500".into())));
            assert_eq!(shown(&app), [1, 2]);
            app.wishlist_loaded(1, Ok(Some(vec![item(5, None)])));
            app.wishlist_loaded(1, Err(ListError::RateLimited));
            assert_eq!(shown(&app), [5], "沿用上次的清單");
            assert_eq!(app.wishlist_menu(), Some(Ok(())));
            app.wishlist_loaded(99, Ok(Some(vec![item(6, None)])));
            assert_eq!(shown(&app), [5], "別的帳號的結果丟掉");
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
                "還沒取得願望清單，請按「重新抓取」",
            ]
        );
        app.wishlist_loaded(1, Ok(None));
        let private = reasons(&app);
        assert_eq!(
            private,
            [
                "The wishlist is empty, or “Game details” in the Steam profile is not public",
                "願望清單是空的，或 Steam 個人檔案的「遊戲詳細資料」不是公開的",
            ]
        );
        app.jobs = None;
        assert_eq!(reasons(&app), private, "what Steam answered still counts");
        app.wishlist = Source::NotLoaded;
        assert_eq!(
            reasons(&app),
            [
                "This mode has no network access, so the wishlist cannot be fetched",
                "目前的模式沒有網路，無法取得願望清單",
            ]
        );
    }

    #[test]
    fn failure_in_both_languages() {
        for (lang, want) in [
            (Lang::En, "Could not fetch the wishlist: Network error: x"),
            (Lang::ZhTw, "取得願望清單失敗：網路錯誤：x"),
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
                Some(Err("願望清單先前抓取失敗，1 天內不重試".into()))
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
