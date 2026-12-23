//! Saving and deleting the API key. The key lives only in memory and in Windows Credential Manager and never goes back to the front end.

use std::sync::atomic::Ordering;

use super::App;
use crate::cache::Cache;
use crate::secrets::validate_key_format;
use crate::state::{Reason, Source};
use crate::t;
use crate::worker::Job;

impl App {
    /// Saves a new key (trimmed) and fetches the owned games and the friends' libraries again; on a wrong format or a
    /// Credential Manager failure it returns a message (fixed text, without the key) and the old key stays.
    pub fn set_key(&mut self, input: &str) -> Result<(), String> {
        self.writable()?;
        if !validate_key_format(input) {
            return Err(t!("key.bad_format"));
        }
        let key = input.trim().to_string();
        self.key_store.set(&key)?;
        self.key = Source::Ready(key);
        // What was asked with the key before says nothing about this one.
        self.key_version.fetch_add(1, Ordering::Relaxed);
        self.touch(false);
        self.friends.clear();
        self.load_api_achievements();
        self.request_owned();
        self.request_achievements(true);
        self.request_friends(false);
        self.show_loading_if_waiting();
        Ok(())
    }

    /// Deletes the key and clears the owned games and friends' libraries it brought; when deleting fails nothing changes.
    pub fn delete_key(&mut self) -> Result<(), String> {
        self.writable()?;
        self.key_store.delete()?;
        // The key is really deleted: rewrite only when the selection is no longer valid.
        self.key = Source::Unavailable(Reason::NoKey);
        self.key_version.fetch_add(1, Ordering::Relaxed);
        self.owned = Source::Unavailable(Reason::NoKey);
        // Also when there is no worker; the worker deletes them again after a fetch still running.
        if let Some(Err(e)) = self.cache.as_ref().map(Cache::remove_owned_lists) {
            self.push_error(t!("cache.not_written", error = e));
        }
        self.friends.clear();
        // When the selection did not change the list's appids stay the same: only rebuild the rows (without the owned games' hours), fetch nothing.
        let changed = self.fix_choice();
        self.load_api_achievements();
        self.send(Job::ForgetKey);
        self.rebuild_all(changed);
        if !changed {
            // Wishlist games known as owned only through the owned games list now show prices.
            self.send_prices();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::{FakeKeyStore, add_collection, app, friend_col, refreshed};
    use super::*;
    use crate::fetch::parse::{OwnedGame, WishlistItem};
    use crate::i18n::{Lang, with_lang};
    use crate::settings::CollectionChoice;
    use crate::steam::collections::FriendLibrary;
    use crate::worker::Event;

    const KEY: &str = "0123456789ABCDEF0123456789ABCDEF";

    /// Deleting the key deletes the owned list the app kept for every account, also without a
    /// worker; the rest of the cache stays. When that cannot be written, the error list says so.
    #[test]
    fn deleting_key_deletes_kept_owned_lists() {
        use crate::cache::Source as CacheSource;
        let (mut app, _jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        app.jobs = None;
        let cache = app.cache.as_ref().unwrap();
        for account in [1, 2] {
            cache
                .put_ok(0, CacheSource::Owned(account), "{}", 1)
                .unwrap();
        }
        cache.put_ok(1, CacheSource::Wishlist, "{}", 1).unwrap();
        app.delete_key().unwrap();
        let cache = app.cache.as_ref().unwrap();
        for account in [1, 2] {
            assert_eq!(cache.body(0, CacheSource::Owned(account)).unwrap(), None);
        }
        assert!(cache.body(1, CacheSource::Wishlist).unwrap().is_some());
        assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());

        let (mut failing, _jobs, _ev) = super::super::test_app::app();
        FakeKeyStore::install(&mut failing);
        failing.cache.as_ref().unwrap().fail_reads_for_test();
        failing.delete_key().unwrap();
        let errors = failing.errors.lines();
        assert!(
            errors.iter().any(|e| e.contains("write to the cache")),
            "{errors:?}"
        );
    }

    #[test]
    fn bad_format_is_rejected_and_keeps_old_key() {
        with_lang(Lang::ZhTw, || {
            let (mut app, jobs, _ev) = app();
            let store = FakeKeyStore::install(&mut app);
            assert_eq!(
                app.set_key("abc"),
                Err("格式不對：應為 32 個 16 進位字元".to_string()) // cjk-ok: zh-TW wording
            );
            let english = with_lang(Lang::En, || app.set_key("abc"));
            assert_eq!(
                english,
                Err("Wrong format: it must be 32 hexadecimal characters".to_string())
            );
            assert_eq!(app.key, Source::Ready("test-key".into()));
            assert_eq!(store.saved(), None);
            assert!(jobs.try_iter().next().is_none());
        });
    }

    #[test]
    fn saving_trims_key_and_requests_owned_list() {
        let (mut app, jobs, _ev) = app();
        let store = FakeKeyStore::install(&mut app);
        app.friends
            .insert(111, Source::Ready(FriendLibrary::Private));
        app.settings.collection = CollectionChoice::Library;
        app.set_key(&format!("  {KEY}\n")).unwrap();
        assert_eq!(app.key, Source::Ready(KEY.into()));
        assert_eq!(store.saved().as_deref(), Some(KEY));
        assert!(
            app.friends.is_empty(),
            "a new key checks the friends' libraries again"
        );
        assert!(app.loading, "waits for the new owned games");
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::OwnedGames { key, .. } if key == KEY))
        );
        // An earlier "private" record does not block the new key.
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Achievements { key, retry: true, .. } if key == KEY))
        );
    }

    /// A selected dynamic collection that waits for new data shows "loading" instead of keeping the fallback to all collections.
    #[test]
    fn saving_shows_loading_for_dynamic_collections() {
        for (id, owned) in [
            ("uc-d", Source::failed("timed out")),
            ("uc-f", Source::Ready(Default::default())),
        ] {
            let (mut app, jobs, _ev) = app();
            FakeKeyStore::install(&mut app);
            add_collection(&mut app, friend_col("uc-f"));
            app.settings.collection = CollectionChoice::One(id.into());
            app.owned = owned;
            app.friends.insert(111, Source::failed("timed out"));
            app.rebuild_all(false);
            assert_eq!(app.rows.len(), 2, "{id}: falls back to all collections");
            app.set_key(KEY).unwrap();
            assert!(app.loading && app.rows.is_empty(), "{id}");
            let asked = jobs.try_iter().any(|j| {
                matches!(j, Job::FriendGames { key, accountids } if key == KEY && accountids == [111])
            });
            assert!(
                asked,
                "{id}: fetches the friends' libraries with the new key"
            );
        }
    }

    /// Games known as owned only through the owned games list show prices once the key is deleted, so a fetch is sent.
    #[test]
    fn deleting_requests_prices_that_became_wanted() {
        let (mut app, jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        app.settings.collection = CollectionChoice::Wishlist;
        app.wishlist = Source::Ready(vec![WishlistItem {
            appid: 7,
            priority: None,
            date_added: None,
        }]);
        let game = OwnedGame {
            appid: 7,
            name: String::new(),
            playtime_min: 0,
            last_played: None,
        };
        app.owned = Source::Ready([(7, game)].into());
        app.rebuild_all(false);
        assert!(!app.rows[0].price_wanted);
        app.delete_key().unwrap();
        assert!(app.rows[0].price_wanted);
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j, Job::Prices(_, _, ids) if ids == [7]))
        );
    }

    #[test]
    fn deleting_clears_data_that_needed_the_key() {
        let (mut app, jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        app.owned = Source::Ready(Default::default());
        app.friends
            .insert(111, Source::Ready(FriendLibrary::Private));
        app.settings.collection = CollectionChoice::Library;
        app.delete_key().unwrap();
        assert!(app.key.value().is_none());
        assert_eq!(app.owned, Source::Unavailable(Reason::NoKey));
        assert!(app.friends.is_empty());
        assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
        assert_eq!(refreshed(&jobs), [vec![1, 2]]);
    }

    /// Owned games queued before the key was deleted have a different version from then on, so the worker drops them.
    #[test]
    fn deleting_outdates_queued_owned_requests() {
        let (mut app, jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        app.request_owned();
        app.delete_key().unwrap();
        let deleted = app.key_version.load(Ordering::Relaxed);
        app.set_key(KEY).unwrap();
        let versions: Vec<u64> = jobs
            .try_iter()
            .filter_map(|j| match j {
                Job::OwnedGames { key_version, .. } => Some(key_version),
                _ => None,
            })
            .collect();
        assert_eq!(versions.len(), 2);
        assert_ne!(versions[0], deleted);
        assert_eq!(versions[1], app.key_version.load(Ordering::Relaxed));
    }

    /// The answer for a mistyped key says nothing about the one that replaced it.
    #[test]
    fn saving_another_key_drops_the_answer_for_the_one_before() {
        let (mut app, jobs, ev) = app();
        FakeKeyStore::install(&mut app);
        app.settings.collection = CollectionChoice::Library;
        app.set_key(KEY).unwrap();
        app.set_key(&KEY.replace('0', "1")).unwrap();
        let versions: Vec<u64> = jobs
            .try_iter()
            .filter_map(|j| match j {
                Job::OwnedGames { key_version, .. } => Some(key_version),
                _ => None,
            })
            .collect();
        let answer = |key_version, result| Event::Owned {
            steamid64: 1,
            key_version,
            result,
        };
        let refused = Err("The API key is not valid".into());
        ev.send(answer(versions[0], refused)).unwrap();
        app.handle_events();
        assert!(app.loading && app.owned.is_loading(), "still waits");
        assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
        ev.send(answer(versions[1], Ok(Vec::new()))).unwrap();
        app.handle_events();
        assert!(!app.loading && app.owned.value().is_some());
    }

    #[test]
    fn store_failure_changes_nothing() {
        let (mut app, jobs, _ev) = app();
        FakeKeyStore::install(&mut app).fail();
        app.owned = Source::Ready(Default::default());
        assert!(app.set_key(KEY).is_err());
        assert!(app.delete_key().is_err());
        assert_eq!(app.key, Source::Ready("test-key".into()));
        assert!(app.owned.value().is_some());
        assert!(jobs.try_iter().next().is_none());
    }
}
