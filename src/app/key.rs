//! API key 的儲存與刪除。key 只存在記憶體與 Windows 認證管理員，不傳回前端。

use std::sync::atomic::Ordering;

use super::App;
use crate::secrets::validate_key_format;
use crate::state::{Reason, Source};
use crate::t;
use crate::worker::Job;

impl App {
    /// 存新的 key（去頭尾空白）並重抓擁有清單與好友的遊戲庫；格式不對或認證管理員失敗時
    /// 回傳訊息（固定文字，不含 key），原本的 key 不變。
    pub fn set_key(&mut self, input: &str) -> Result<(), String> {
        if !validate_key_format(input) {
            return Err(t!("key.bad_format"));
        }
        let key = input.trim().to_string();
        self.key_store.set(&key)?;
        self.key = Source::Ready(key);
        self.touch(false);
        self.friends.clear();
        self.load_api_achievements();
        self.request_owned();
        self.request_achievements(true);
        self.request_friends(false);
        self.show_loading_if_waiting();
        Ok(())
    }

    /// 刪除 key，並清掉靠它取得的擁有清單與好友的遊戲庫；刪除失敗時都不變。
    pub fn delete_key(&mut self) -> Result<(), String> {
        self.key_store.delete()?;
        // key 確實被刪除：之後選擇不再有效時才改寫。
        self.key = Source::Unavailable(Reason::NoKey);
        self.key_version.fetch_add(1, Ordering::Relaxed);
        self.owned = Source::Unavailable(Reason::NoKey);
        self.friends.clear();
        // 選擇沒變時清單的 appid 不變，只重組列（去掉擁有清單的時數），不重抓。
        let changed = self.fix_choice();
        self.load_api_achievements();
        self.send(Job::ForgetKey);
        self.rebuild_all(changed);
        if !changed {
            // 願望清單裡靠擁有清單才知道已擁有的遊戲，現在要顯示價格。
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

    const KEY: &str = "0123456789ABCDEF0123456789ABCDEF";

    #[test]
    fn bad_format_is_rejected_and_keeps_old_key() {
        with_lang(Lang::ZhTw, || {
            let (mut app, jobs, _ev) = app();
            let store = FakeKeyStore::install(&mut app);
            assert_eq!(
                app.set_key("abc"),
                Err("格式不對：應為 32 個 16 進位字元".to_string())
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
        assert!(app.friends.is_empty(), "換了 key 就重新判斷好友的遊戲庫");
        assert!(app.loading, "等新的擁有清單");
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::OwnedGames { key, .. } if key == KEY))
        );
        // 先前的「不公開」紀錄不擋新的 key。
        assert!(
            sent.iter()
                .any(|j| matches!(j, Job::Achievements { key, retry: true, .. } if key == KEY))
        );
    }

    /// 所選的動態收藏要等新資料時顯示「載入中」，不留著退回時顯示的所有收藏。
    #[test]
    fn saving_shows_loading_for_dynamic_collections() {
        for (id, owned) in [
            ("uc-d", Source::failed("逾時")),
            ("uc-f", Source::Ready(Default::default())),
        ] {
            let (mut app, jobs, _ev) = app();
            FakeKeyStore::install(&mut app);
            add_collection(&mut app, friend_col("uc-f"));
            app.settings.collection = CollectionChoice::One(id.into());
            app.owned = owned;
            app.friends.insert(111, Source::failed("逾時"));
            app.rebuild_all(false);
            assert_eq!(app.rows.len(), 2, "{id}：退回所有收藏");
            app.set_key(KEY).unwrap();
            assert!(app.loading && app.rows.is_empty(), "{id}");
            let asked = jobs.try_iter().any(|j| {
                matches!(j, Job::FriendGames { key, accountids } if key == KEY && accountids == [111])
            });
            assert!(asked, "{id}：用新的 key 抓好友的遊戲庫");
        }
    }

    /// 靠擁有清單才知道已擁有的遊戲，刪除 key 後變成要顯示價格，要送出抓取。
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

    /// 刪除 key 之前排隊的擁有清單，版本和之後的不同，worker 才會丟掉它。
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
        assert_eq!(versions[1], deleted);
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
