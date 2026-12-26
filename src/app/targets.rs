//! The user's target prices: setting them, which are reached, and which of those are news.
//!
//! A target is reached by the price of a row, and rows have a price only while the wishlist is
//! shown. So the news is counted from what the user has on screen, and nothing is fetched for it.
//!
//! News is a target that was reached and not told before (crate::targets). It stays news for the
//! whole run, and counts as told only when the program ends normally: a crash repeats it at the
//! next start and never loses it. A price above the target makes it untold again, so the next
//! drop is news; a price that is missing or out of date says nothing and changes nothing.

use std::collections::HashSet;

use serde::Serialize;

use super::App;
use super::data::now_secs;
use super::undo::What;
use crate::model::GameRow;
use crate::region::Region;
use crate::t;
use crate::targets::Reached;

/// The highest target, in whole main units; the same as for the price limit of the filter.
const MAX_AMOUNT: u32 = 10_000_000;

/// While the window is open, prices with a target are looked through for old ones this often, in
/// seconds.
const CHECK_SECS: i64 = 60;

/// What the target price of a game is set with (matches TargetEdit in web/src/types.ts).
#[derive(Debug, PartialEq, Serialize)]
pub struct TargetEdit {
    /// Sent back on save, with the region: the account or the region may have changed meanwhile.
    account: u32,
    region: Region,
    /// The text before and after the amount.
    before: String,
    after: String,
    /// In whole main units; None when not set.
    amount: Option<u32>,
    /// What a new target starts at.
    start: u32,
}

impl App {
    /// None for a game without a price here, and when the targets were not read.
    pub(super) fn target_edit(&self, row: &GameRow) -> Option<TargetEdit> {
        self.notes.value().filter(|_| row.price_wanted)?;
        let region = self.settings.region;
        let (before, after) = region.around();
        // Just below the price now: a new target is not reached at once.
        let start = (row.price).map(|p| p.final_cents.saturating_sub(1) / 100);
        Some(TargetEdit {
            account: self.current_account()?.account_id,
            region,
            before,
            after,
            amount: (self.targets.get(&(row.appid, region))).map(|t| t.cents / 100),
            start: start
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(region.price_start()),
        })
    }

    /// Sets or clears a target; returns whether it was saved.
    pub(super) fn set_target(
        &mut self,
        account: u32,
        appid: u32,
        region: Region,
        amount: Option<u32>,
    ) -> bool {
        let cents = amount.map(|n| n.min(MAX_AMOUNT) * 100);
        let result = self.store_for(account).and_then(|store| {
            store
                .set_target(account, appid, region, cents, now_secs())
                .and_then(|replaced| {
                    let targets = store.targets(account).map_err(|e| e.to_string())?;
                    Ok((targets, replaced))
                })
                .map_err(|e| t!("target.save_failed", error = e))
        });
        match result {
            Ok((targets, replaced)) => {
                if self.current_account().map(|a| a.account_id) == Some(account) {
                    self.targets = targets;
                    self.update_rows(&HashSet::from([appid]));
                }
                self.record(replaced, What::Target);
                true
            }
            Err(e) => {
                self.push_error(e);
                false
            }
        }
    }

    /// Notes which targets the rows' prices reach now, and which no longer.
    pub(super) fn follow_targets(&mut self) {
        let account = self.current_account().map(|a| a.account_id);
        // A reader must not change what the app will call new.
        let Some(account) = account.filter(|_| !self.read_only) else {
            return;
        };
        let mut above = Vec::new();
        for r in &self.rows {
            let known = r.target.filter(|t| t.recent && r.price.is_some());
            let Some(target) = known else { continue };
            let reached = Reached {
                account,
                appid: r.appid,
                region: target.region,
                cents: target.cents,
            };
            let told = (self.targets.get(&(r.appid, target.region))).is_some_and(|t| t.told);
            if !r.at_target() {
                self.reached.remove(&reached);
                if told {
                    above.push(reached);
                }
            } else if !told {
                self.reached.insert(reached);
            }
        }
        if above.is_empty() {
            return;
        }
        for r in &above {
            if let Some(target) = self.targets.get_mut(&(r.appid, r.region)) {
                target.told = false;
            }
        }
        if let Some(store) = &mut self.note_store
            && let Err(e) = store.tell_targets(&above, false)
        {
            self.push_error(t!("target.save_failed", error = e));
        }
    }

    /// Called when the program ends: the news of this run is not news at the next start. When that
    /// cannot be written it is said once more, which is better than a message nobody can read now.
    pub(super) fn tell_reached(&mut self) {
        let told: Vec<Reached> = self.reached.iter().copied().collect();
        if let Some(store) = self.note_store.as_mut().filter(|_| !told.is_empty()) {
            let _ = store.tell_targets(&told, true);
        }
    }

    /// The line about the news; None without any. It counts the whole list, whatever the filter.
    pub(super) fn reached_text(&self) -> Option<String> {
        let account = self.current_account()?.account_id;
        let count = (self.rows.iter())
            .filter(|r| r.at_target())
            .filter_map(|r| r.target.map(|t| (r.appid, t)))
            .filter(|(appid, t)| {
                self.reached.contains(&Reached {
                    account,
                    appid: *appid,
                    region: t.region,
                    cents: t.cents,
                })
            })
            .count();
        (count > 0).then(|| t!("target.reached", count = count))
    }

    /// In a window that stays open a price gets out of date before a new one comes, if one does.
    pub(super) fn drop_old_prices(&mut self) {
        let now = now_secs();
        if (0..CHECK_SECS).contains(&(now - self.targets_checked)) {
            return;
        }
        self.targets_checked = now;
        let old: HashSet<u32> = (self.rows.iter())
            .filter(|r| r.target.is_some_and(|t| t.recent) && !self.price_recent(r.appid, now))
            .map(|r| r.appid)
            .collect();
        if !old.is_empty() {
            self.update_rows(&old);
        }
    }

    /// Why games with a target may be missing from a list filtered by it, for a reader: their
    /// price is not recent enough, and the reader cannot fetch it.
    pub(crate) fn targets_note(&self) -> Option<String> {
        let old = |r: &&GameRow| r.target.is_some_and(|t| !t.recent);
        let count = self.rows.iter().filter(old).count();
        (self.settings.filter.at_target_only && count > 0)
            .then(|| t!("cli.no_recent_prices", count = count))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::super::test_app::app;
    use super::*;
    use crate::app::action::Action;
    use crate::cache::Source as CacheSource;
    use crate::fetch::parse::WishlistItem;
    use crate::notes::NotesStore;
    use crate::settings::CollectionChoice;
    use crate::state::Source;
    use crate::targets::Target;
    use crate::worker::Job;

    const TW: Region = Region::Tw;
    const HOURS_6: i64 = 6 * 3600;

    fn put(app: &App, region: Region, appid: u32, cents: u64, at: i64) {
        let body = format!(
            r#"{{"success":1,"best_purchase_option":{{"final_price_in_cents":"{cents}"}}}}"#
        );
        let cache = app.cache.as_ref().unwrap();
        cache
            .put_ok(appid, CacheSource::Price(region), &body, at)
            .unwrap();
    }

    /// The wishlist with games 7 and 8, shown, and the notes in the file at path.
    fn start(path: &Path) -> App {
        let (mut app, _, _) = app();
        app.jobs = None;
        app.note_store = Some(NotesStore::open(path).unwrap());
        app.settings.collection = CollectionChoice::Wishlist;
        let item = |appid| WishlistItem {
            appid,
            priority: None,
            date_added: None,
        };
        app.wishlist = Source::Ready(vec![item(7), item(8)]);
        app.load_notes();
        app.rebuild_all(false);
        app
    }

    fn file(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bnh-app-targets-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("notes.sqlite")
    }

    fn remove(app: App, path: &Path) {
        drop(app);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn price(app: &mut App, cents: u64) {
        put(app, TW, 7, cents, now_secs());
        app.rebuild_all(false);
    }

    fn mark(app: &App, appid: u32) -> Option<String> {
        let rows = serde_json::to_value(app.table()).unwrap();
        let row = (rows.as_array().unwrap().iter()).find(|r| r["id"] == appid)?;
        row["s"].as_str().map(str::to_string)
    }

    fn line(app: &App) -> Option<String> {
        let ui = serde_json::to_value(app.ui()).unwrap();
        ui["reached"].as_str().map(str::to_string)
    }

    const ONE: &str = "1 game has reached your target price since the last start";

    #[test]
    fn a_target_is_reached_only_by_a_recent_price_of_its_region() {
        let path = file("reached");
        let mut app = start(&path);
        assert!(app.set_target(1, 7, TW, Some(200)));
        app.settings.filter.at_target_only = true;
        let now = now_secs();
        let mut check = |what: &str, prepare: &dyn Fn(&App), want: bool| {
            let cache = app.cache.as_ref().unwrap();
            cache.remove(7, CacheSource::Price(TW)).unwrap();
            prepare(&app);
            app.rebuild_all(false);
            let row = app.rows.iter().find(|r| r.appid == 7).unwrap();
            assert_eq!(row.at_target(), want, "{what}");
            let shown = app.visible().len();
            assert_eq!(shown, usize::from(want), "{what}: the filter");
            let expected = want.then(|| "Target reached".to_string());
            assert_eq!(mark(&app, 7), expected, "{what}: the mark");
            assert_eq!(line(&app).is_some(), want, "{what}: the line");
        };
        check("never fetched", &|_| {}, false);
        check("exactly the target", &|a| put(a, TW, 7, 20_000, now), true);
        check("one more", &|a| put(a, TW, 7, 20_001, now), false);
        check("less", &|a| put(a, TW, 7, 100, now), true);
        check("free", &|a| put(a, TW, 7, 0, now), true);
        let not_sold = |a: &App| {
            let cache = a.cache.as_ref().unwrap();
            let body = r#"{"success":1}"#;
            cache.put_ok(7, CacheSource::Price(TW), body, now).unwrap();
        };
        check("not sold", &not_sold, false);
        check(
            "another region",
            &|a| put(a, Region::Us, 7, 100, now),
            false,
        );
        check("old", &|a| put(a, TW, 7, 100, now - HOURS_6), false);
        let nearly = now - HOURS_6 + 600;
        check("nearly old", &|a| put(a, TW, 7, 100, nearly), true);
        check("from the future", &|a| put(a, TW, 7, 100, now + 900), false);
        let forced = |a: &App| {
            put(a, TW, 7, 100, now);
            a.cache.as_ref().unwrap().expire_app(7).unwrap();
        };
        check("to be fetched again", &forced, false);
        remove(app, &path);
    }

    /// Each region has a target of its own, and none counts in another.
    #[test]
    fn a_target_belongs_to_its_region_and_account() {
        let path = file("region");
        let mut app = start(&path);
        put(&app, Region::Us, 7, 999, now_secs());
        price(&mut app, 26_800);
        let act = |app: &mut App, account: u32, region: &str, amount: Option<u32>| {
            let action = json!({"type": "set_target", "account": account, "id": 7,
                "region": region, "amount": amount});
            let action: Action = serde_json::from_value(action).unwrap();
            app.act(action).ok
        };
        assert!(act(&mut app, 1, "TW", Some(300)));
        assert_eq!(line(&app).as_deref(), Some(ONE));
        app.act(Action::Region { region: Region::Us });
        assert_eq!((mark(&app, 7), line(&app)), (None, None));
        assert!(act(&mut app, 1, "US", Some(9)));
        assert_eq!(mark(&app, 7), None, "$9.99 is more than $9");
        assert!(act(&mut app, 1, "US", Some(10)));
        assert_eq!(mark(&app, 7).as_deref(), Some("Target reached"));
        assert!(act(&mut app, 1, "US", None));
        assert_eq!(mark(&app, 7), None);
        assert!(!act(&mut app, 99, "US", Some(10)), "no such account");
        assert_eq!(app.errors.lines().len(), 1);
        app.act(Action::Region { region: TW });
        assert_eq!(mark(&app, 7).as_deref(), Some("Target reached"));
        app.load_notes();
        let want = Target {
            cents: 30_000,
            told: false,
        };
        assert_eq!(app.targets, [((7, TW), want)].into(), "as saved");
        app.notes = Source::NotLoaded;
        assert!(!act(&mut app, 1, "TW", Some(1)), "the notes were not read");
        remove(app, &path);
    }

    #[test]
    fn news_is_repeated_after_a_crash_and_not_after_a_normal_end() {
        let path = file("news");
        let mut app = start(&path);
        assert!(app.set_target(1, 7, TW, Some(200)));
        price(&mut app, 26_800);
        assert_eq!(line(&app), None);
        price(&mut app, 8_000);
        assert_eq!(line(&app).as_deref(), Some(ONE));
        // It stays for the whole run, also when the list was another one meanwhile.
        for choice in [CollectionChoice::AllCollections, CollectionChoice::Wishlist] {
            app.settings.collection = choice;
            app.rebuild_all(false);
        }
        assert_eq!(line(&app).as_deref(), Some(ONE));
        // The filter changes what is shown, not what is news.
        app.settings.filter.name_query = "no such name".into();
        assert_eq!(line(&app).as_deref(), Some(ONE));
        drop(app);

        let mut app = start(&path);
        assert_eq!(line(&app), None, "no price yet");
        price(&mut app, 8_000);
        assert_eq!(line(&app).as_deref(), Some(ONE), "after a crash");
        app.close();

        let mut app = start(&path);
        price(&mut app, 8_000);
        assert_eq!(line(&app), None, "told before");
        assert_eq!(mark(&app, 7).as_deref(), Some("Target reached"));
        // Neither an old price above the target nor a missing one ends the sale.
        put(&app, TW, 7, 26_800, now_secs() - HOURS_6);
        app.rebuild_all(false);
        price(&mut app, 7_000);
        assert_eq!(line(&app), None);
        // The sale ends, and the program too, without a normal end.
        price(&mut app, 26_800);
        drop(app);
        let mut app = start(&path);
        price(&mut app, 8_000);
        assert_eq!(line(&app).as_deref(), Some(ONE), "the next sale");
        // It ends before the program does: nothing was reached for the next start to leave out.
        price(&mut app, 26_800);
        assert_eq!(line(&app), None);
        app.close();
        let mut app = start(&path);
        price(&mut app, 8_000);
        assert_eq!(line(&app).as_deref(), Some(ONE));
        // Another amount is another target.
        app.close();
        let mut app = start(&path);
        assert!(app.set_target(1, 7, TW, Some(100)));
        price(&mut app, 8_000);
        assert_eq!(line(&app).as_deref(), Some(ONE));
        remove(app, &path);
    }

    /// An update ends the program without close. When it is not installed after all, the line stays.
    #[test]
    fn an_update_is_a_normal_end() {
        let path = file("update");
        let mut app = start(&path);
        app.paths.notes = path.clone();
        app.set_target(1, 7, TW, Some(200));
        price(&mut app, 8_000);
        app.prepare_update().unwrap();
        let mut next = start(&path);
        price(&mut next, 8_000);
        assert_eq!(line(&next), None);
        drop(next);
        app.resume_after_update_failure();
        assert_eq!(line(&app).as_deref(), Some(ONE));
        remove(app, &path);
    }

    /// bnh shows the same mark, and the app's next start has the same news as without it.
    #[test]
    fn a_reader_does_not_change_the_news() {
        let path = file("reader");
        let mut app = start(&path);
        app.set_target(1, 7, TW, Some(200));
        app.set_target(1, 8, TW, Some(200));
        put(&app, TW, 8, 100, now_secs());
        price(&mut app, 26_800);
        app.close();
        let told = |path: &Path| {
            let targets = NotesStore::open(path).unwrap().targets(1).unwrap();
            [7, 8].map(|id| targets[&(id, TW)].told)
        };
        assert_eq!(told(&path), [false, true]);
        let mut reader = start(&path);
        reader.read_only = true;
        put(&reader, TW, 8, 26_800, now_secs());
        price(&mut reader, 8_000);
        assert_eq!(mark(&reader, 7).as_deref(), Some("Target reached"));
        reader.close();
        assert_eq!(told(&path), [false, true]);
        remove(reader, &path);
    }

    #[test]
    fn an_open_window_drops_the_mark_of_an_old_price_and_asks_for_nothing() {
        let path = file("open");
        let mut app = start(&path);
        let (jobs, sent) = std::sync::mpsc::channel();
        app.jobs = Some(jobs);
        app.set_target(1, 7, TW, Some(200));
        price(&mut app, 8_000);
        app.drop_old_prices();
        assert!(mark(&app, 7).is_some());
        app.targets_checked -= CHECK_SECS;
        app.take_changes();
        app.tick();
        assert_eq!(app.take_changes(), None, "a recent price stays as it is");
        let cache = app.cache.as_ref().unwrap();
        cache.age_for_test(CacheSource::Price(TW), HOURS_6);
        app.drop_old_prices();
        assert!(mark(&app, 7).is_some(), "looked at only now and then");
        app.targets_checked -= CHECK_SECS;
        app.take_changes();
        app.tick();
        assert_eq!((mark(&app, 7), line(&app)), (None, None));
        assert_eq!(app.take_changes(), Some(true), "the rows changed");
        assert!(app.rows.iter().any(|r| r.price.is_some()), "still shown");
        app.targets_checked -= CHECK_SECS;
        app.tick();
        assert_eq!(app.take_changes(), None, "once");
        assert!(
            !sent.try_iter().any(|j| matches!(j, Job::Prices(..))),
            "only the prices that are fetched anyway"
        );
        remove(app, &path);
    }

    #[test]
    fn the_details_have_what_a_target_is_set_with() {
        let path = file("details");
        let mut app = start(&path);
        let edit = |app: &App| {
            let details = serde_json::to_value(app.details(7).unwrap()).unwrap();
            (
                details["target"].clone(),
                details["history"]["price"]["target"].clone(),
            )
        };
        let set = |start: u32, amount: Option<u32>| {
            json!({"account": 1, "region": "TW", "before": "NT$ ", "after": "",
                "amount": amount, "start": start})
        };
        assert_eq!(edit(&app).0, set(300, None), "no price: the region's start");
        for (cents, start) in [(26_800, 267), (26_801, 268), (0, 0)] {
            price(&mut app, cents);
            assert_eq!(edit(&app).0, set(start, None));
        }
        price(&mut app, 26_800);
        app.set_target(1, 7, TW, Some(150));
        assert_eq!(
            edit(&app),
            (
                set(267, Some(150)),
                json!({"cents": 15_000, "price": "NT$ 150"})
            )
        );
        let rows = serde_json::to_value(app.table()).unwrap();
        let hint = (rows.as_array().unwrap().iter())
            .find_map(|r| r["h"].as_str())
            .unwrap();
        assert!(hint.starts_with("Lowest recorded price: "), "{hint}");
        assert!(hint.ends_with("\nYour target price: NT$ 150"), "{hint}");
        app.set_target(1, 7, TW, Some(u32::MAX));
        assert_eq!(app.targets[&(7, TW)].cents, 1_000_000_000);
        app.notes = Source::NotLoaded;
        assert_eq!(edit(&app).0, serde_json::Value::Null);
        app.load_notes();
        // An owned game has no price to compare with.
        app.settings.collection = CollectionChoice::AllCollections;
        app.wishlist = Source::Ready(Vec::new());
        app.rebuild_all(false);
        let details = serde_json::to_value(app.details(1).unwrap()).unwrap();
        assert_eq!(details["target"], serde_json::Value::Null);
        remove(app, &path);
    }
}
