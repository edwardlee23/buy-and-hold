//! Reading, saving and deleting the API key. The key lives only in memory and in the system's key store and never goes back to
//! the front end.
//!
//! The Secret Service on Linux and the Keychain on macOS may ask the user to unlock it, and answers only then, or never. So nothing here waits for such a
//! store with the App in hand: the first read runs on a thread of its own and is taken when it comes (App::handle_key_answer), and
//! a change is a KeyChange that the shell runs with the App lock released. The Credential Manager answers at once; there the first
//! read is done before the App starts.
//!
//! A computer without any store keeps the key in memory only, and the user is told.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::Duration;

use super::App;
use crate::cache::Cache;
use crate::secrets::{KeyStore, no_answer, no_result, sentence, store_name, validate_key_format};
use crate::state::{Reason, Source};
use crate::t;
use crate::worker::{Job, Notify};

/// How long a read-only App (bnh) waits for a store that may wait for the user. It is used in scripts too, where nobody answers.
const READ_LIMIT: Duration = Duration::from_secs(5);

/// How reading the key store went. Deliberately no derive Debug: it can hold the key.
pub(super) struct KeyRead {
    result: Result<Option<String>, String>,
    /// It failed because there is no store.
    pub(super) missing: bool,
}

impl KeyRead {
    fn from(store: &dyn KeyStore) -> Self {
        let result = store.get();
        let missing = result.is_err() && store.is_missing();
        Self { result, missing }
    }

    fn failed(message: String) -> Self {
        Self {
            result: Err(message),
            missing: false,
        }
    }

    /// What to tell the user at once. Not that there is no store: that matters only to who has a key, and the key window says it.
    pub(super) fn problem(&self) -> Option<String> {
        let error = self.result.as_ref().err().filter(|_| !self.missing)?;
        Some(t!("key.not_read", error = error))
    }

    pub(super) fn into_key(self) -> Source<String> {
        match self.result {
            Ok(Some(k)) if !k.trim().is_empty() => Source::Ready(k),
            Ok(_) => Source::Unavailable(Reason::NoKey),
            Err(e) => Source::failed(e),
        }
    }
}

/// The first read of the key: its result, or where it will arrive, after which notify is called. Only a read-only App waits for a
/// store that may take long, as nothing comes to it later.
pub(super) fn start_reading(
    store: &Arc<dyn KeyStore + Send + Sync>,
    read_only: bool,
    notify: &Notify,
) -> (Option<KeyRead>, Option<Receiver<KeyRead>>) {
    if !store.may_wait() {
        return (Some(KeyRead::from(&**store)), None);
    }
    let answer = read_aside(store.clone(), notify.clone());
    if read_only {
        return (Some(wait_for(&answer, READ_LIMIT)), None);
    }
    (None, Some(answer))
}

/// Reads on a thread that nobody waits for: the program can end while the store still asks the user. When there is no thread, the
/// channel closes without a result.
fn read_aside(store: Arc<dyn KeyStore + Send + Sync>, notify: Notify) -> Receiver<KeyRead> {
    let (sender, answer) = channel();
    let _ = std::thread::Builder::new()
        .name("key".into())
        .spawn(move || {
            let _ = sender.send(KeyRead::from(&*store));
            notify();
        });
    answer
}

fn wait_for(answer: &Receiver<KeyRead>, limit: Duration) -> KeyRead {
    answer.recv_timeout(limit).unwrap_or_else(|e| {
        KeyRead::failed(match e {
            RecvTimeoutError::Timeout => no_answer(),
            RecvTimeoutError::Disconnected => no_result(),
        })
    })
}

/// A key to save, or to delete, that has been checked. Can block for long: run it without the App lock, one at a time, and give the
/// result to App::key_changed. No derive Debug here either.
pub struct KeyChange {
    store: Arc<dyn KeyStore + Send + Sync>,
    /// None deletes the key.
    key: Option<String>,
}

/// How a KeyChange went.
pub struct KeyChanged {
    key: Option<String>,
    result: Result<(), String>,
    missing: bool,
}

impl KeyChange {
    pub fn run(self) -> KeyChanged {
        let result = match &self.key {
            Some(key) => self.store.set(key),
            None => self.store.delete(),
        };
        let missing = result.is_err() && self.store.is_missing();
        KeyChanged {
            key: self.key,
            result,
            missing,
        }
    }
}

impl App {
    /// Takes a read of the key once it has come. A key saved or deleted meanwhile is newer and stays.
    pub(super) fn handle_key_answer(&mut self) {
        let Some(answer) = &self.key_answer else {
            return;
        };
        let read = match answer.try_recv() {
            Ok(read) => read,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => KeyRead::failed(no_result()),
        };
        self.key_answer = None;
        if !self.key.is_loading() {
            return;
        }
        self.key_store_missing = read.missing;
        let problem = read.problem();
        match read.into_key() {
            Source::Ready(key) => self.use_key(key, false),
            no_key => {
                self.key = no_key;
                self.touch(false);
                // Without a key for sure, the selection may not be valid; until now that was unknown.
                if self.fix_choice() {
                    self.rebuild_all(true);
                }
            }
        }
        if let Some(problem) = problem {
            self.push_error(problem);
        }
    }

    /// Reads the key again when that failed before: on a thread of its own with every store, as the App is in use by now.
    pub(super) fn read_key_again(&mut self) {
        if matches!(self.key, Source::Failed { .. }) {
            self.key = Source::Loading { last: None };
            self.key_answer = Some(read_aside(self.key_store.clone(), self.notify.clone()));
        }
    }

    /// Checks a new key (trimmed), or None to delete the key, before it goes to the store.
    pub fn change_key(&self, input: Option<&str>) -> Result<KeyChange, String> {
        self.writable()?;
        if input.is_some_and(|input| !validate_key_format(input)) {
            return Err(t!("key.bad_format"));
        }
        Ok(KeyChange {
            store: self.key_store.clone(),
            key: input.map(|input| input.trim().to_string()),
        })
    }

    /// Uses the new key, or none, once the store has it. When the store failed it returns a message (fixed text, without the key)
    /// and the old key stays; but without any store the change is made in memory.
    pub fn key_changed(&mut self, changed: KeyChanged) -> Result<(), String> {
        if !changed.missing {
            changed.result?;
        }
        self.key_store_missing = changed.missing;
        match changed.key {
            Some(key) => {
                self.use_key(key, true);
                if changed.missing {
                    self.notice = Some(memory_only());
                }
            }
            None => self.forget_key(),
        }
        Ok(())
    }

    /// That the key could not be read: then there may be one, but not without any store.
    pub(super) fn key_problem(&self) -> Option<String> {
        let error = self.key.error().filter(|_| !self.key_store_missing)?;
        Some(t!("key.not_read", error = error))
    }

    /// The lines of the key window that say whether there is a key, and what is special about it.
    pub(super) fn key_status(&self) -> Vec<String> {
        if self.key.is_loading() {
            return vec![t!("key.waiting", store = store_name())];
        }
        let mut lines = vec![match (self.key.value(), self.key_problem()) {
            (Some(_), _) => t!("key.is_set"),
            (None, Some(problem)) => problem,
            (None, None) => t!("key.not_set"),
        }];
        if self.key_store_missing {
            lines.push(memory_only());
        }
        lines
    }

    /// Fetches the owned games and the friends' libraries with this key; retry also what the key before could not get.
    fn use_key(&mut self, key: String, retry: bool) {
        self.key = Source::Ready(key);
        // What was asked with the key before says nothing about this one. Raised before the cache is
        // emptied: see Cache::write_if.
        self.key_version.fetch_add(1, Ordering::Relaxed);
        self.touch(false);
        self.friends.clear();
        if retry {
            self.forget_friend_list();
        }
        self.load_friend_list();
        self.load_api_achievements();
        self.request_owned();
        self.request_achievements(retry);
        self.request_friends(false);
        self.show_loading_if_waiting();
    }

    /// Clears the key, and the owned games, the friends and their libraries it brought.
    fn forget_key(&mut self) {
        // The key is really deleted: rewrite only when the selection is no longer valid.
        self.key = Source::Unavailable(Reason::NoKey);
        self.key_version.fetch_add(1, Ordering::Relaxed);
        self.owned = Source::Unavailable(Reason::NoKey);
        // Also when there is no worker; the worker deletes them again after a fetch still running.
        if let Some(Err(e)) = self.cache.as_ref().map(Cache::remove_key_lists) {
            self.push_error(t!("cache.not_written", error = e));
        }
        self.friends.clear();
        self.friend_list = Source::NotLoaded;
        // When the selection did not change the list's appids stay the same: only rebuild the rows (without the owned games' hours), fetch nothing.
        let changed = self.fix_choice();
        self.load_api_achievements();
        self.send(Job::ForgetKey);
        self.rebuild_all(changed);
        if !changed {
            // Wishlist games known as owned only through the owned games list now show prices.
            self.send_prices();
        }
    }

    /// Saves a key as the shell does.
    #[cfg(test)]
    pub(super) fn set_key(&mut self, input: &str) -> Result<(), String> {
        let changed = self.change_key(Some(input))?.run();
        self.key_changed(changed)
    }

    /// Deletes the key as the shell does.
    #[cfg(test)]
    pub(super) fn delete_key(&mut self) -> Result<(), String> {
        let changed = self.change_key(None)?.run();
        self.key_changed(changed)
    }
}

fn memory_only() -> String {
    sentence(t!("key.memory_only", store = store_name()))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::Sender;

    use super::super::action::Action;
    use super::super::test_app::{FakeKeyStore, add_collection, app, friend_col, refreshed};
    use super::*;
    use crate::fetch::parse::{OwnedGame, WishlistItem};
    use crate::i18n::{Lang, with_lang};
    use crate::settings::CollectionChoice;
    use crate::steam::collections::FriendLibrary;
    use crate::worker::{Event, FriendResult};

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
                matches!(j, Job::FriendGames { key, accountids, .. } if key == KEY && accountids == [111])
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

    /// The same for a friend's library: what became of a request with the key before is dropped.
    #[test]
    fn saving_another_key_drops_a_friends_answer_for_the_one_before() {
        let (mut app, jobs, ev) = app();
        FakeKeyStore::install(&mut app);
        add_collection(&mut app, friend_col("uc-f"));
        app.set_key(KEY).unwrap();
        app.set_key(&KEY.replace('0', "1")).unwrap();
        let versions: Vec<u64> = jobs
            .try_iter()
            .filter_map(|j| match j {
                Job::FriendGames { key_version, .. } => Some(key_version),
                _ => None,
            })
            .collect();
        let answer = |key_version, result| Event::FriendGames {
            key_version,
            accountid: 111,
            result,
        };
        let refused = FriendResult::Failed("The API key is not valid".into());
        ev.send(answer(versions[0], refused)).unwrap();
        app.handle_events();
        assert!(app.friends[&111].is_loading(), "still waits");
        assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
        ev.send(answer(versions[1], FriendResult::Private)).unwrap();
        app.handle_events();
        assert_eq!(
            app.friends[&111],
            Source::Ready(FriendLibrary::Private),
            "the new one counts"
        );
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

    type Read = Result<Option<String>, String>;

    /// A Secret Service whose user answers the prompt of a read only when the test sends the
    /// answer; without a sender it never comes.
    struct SlowStore {
        answers: Mutex<Receiver<Read>>,
        /// What set and delete return.
        change: Result<(), String>,
        missing: bool,
    }

    impl KeyStore for SlowStore {
        fn get(&self) -> Read {
            let answers = self.answers.lock().unwrap();
            answers.recv().unwrap_or(Err("the test is over".into()))
        }
        fn set(&self, _: &str) -> Result<(), String> {
            self.change.clone()
        }
        fn delete(&self) -> Result<(), String> {
            self.change.clone()
        }
        fn may_wait(&self) -> bool {
            true
        }
        fn is_missing(&self) -> bool {
            self.missing
        }
    }

    /// An App whose key is still being read, the user's answer to the prompt, and a channel that
    /// gets a message when the App is notified of it.
    fn waiting_app(
        change: Result<(), String>,
        missing: bool,
    ) -> (App, Receiver<Job>, Sender<Read>, Receiver<()>) {
        let (mut app, jobs, _ev) = app();
        let (user, answers) = channel();
        let (told, notified) = channel();
        let notify: Notify = Arc::new(move || {
            let _ = told.send(());
        });
        app.key_store = Arc::new(SlowStore {
            answers: Mutex::new(answers),
            change,
            missing,
        });
        let (first, answer) = start_reading(&app.key_store, false, &notify);
        app.notify = notify;
        assert!(first.is_none());
        app.key_answer = answer;
        app.key = Source::Loading { last: None };
        app.settings.collection = CollectionChoice::Library;
        app.request_owned();
        app.rebuild_all(false);
        let _ = jobs.try_iter().count();
        (app, jobs, user, notified)
    }

    fn answer(app: &mut App, user: &Sender<Read>, notified: &Receiver<()>, read: Read) {
        user.send(read).unwrap();
        notified.recv_timeout(Duration::from_secs(30)).unwrap();
        app.handle_key_answer();
    }

    /// While the store waits for the user the App works, and it can be closed.
    #[test]
    fn a_slow_store_holds_nothing_up() {
        let (mut app, _jobs, _user, _notified) = waiting_app(Ok(()), false);
        app.tick();
        assert!(app.key.is_loading());
        assert_eq!(
            app.key_status(),
            [t!("key.waiting", store = store_name())],
            "not that there is no key"
        );
        let shown: Vec<u32> = app.rows.iter().map(|r| r.appid).collect();
        assert_eq!(shown, [1, 2], "all collections for now");
        assert!(!app.fix_choice(), "unknown whether there is a key");
        app.read_only = true; // Nothing to save in the test's folder.
        app.close();
    }

    #[test]
    fn a_late_key_is_used() {
        let (mut app, jobs, user, notified) = waiting_app(Ok(()), false);
        answer(&mut app, &user, &notified, Ok(Some(KEY.into())));
        assert_eq!(app.key, Source::Ready(KEY.into()));
        assert_eq!(app.key_status(), ["A key is set"]);
        assert!(app.loading, "waits for the owned games");
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            (sent.iter()).any(|j| matches!(j, Job::OwnedGames { key, .. } if key == KEY)),
            "asks for the owned games"
        );
        // It is the key of the last run, so what it could not get is not asked again.
        assert!(
            (sent.iter())
                .any(|j| matches!(j, Job::Achievements { key, retry: false, .. } if key == KEY))
        );
        assert!(app.take_changes().is_some());
        assert!(app.key_answer.is_none());
    }

    #[test]
    fn a_late_answer_without_a_key_changes_the_choice() {
        let (mut app, jobs, user, notified) = waiting_app(Ok(()), false);
        app.take_changes();
        answer(&mut app, &user, &notified, Ok(None));
        assert_eq!(app.key, Source::Unavailable(Reason::NoKey));
        assert_eq!(app.key_status(), ["No key is set"]);
        assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
        assert_eq!(refreshed(&jobs), [vec![1, 2]]);
        assert!(app.take_changes().is_some());
        assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
    }

    /// "Refresh" reads a key that could not be read again, also without the App in hand; what the
    /// store then says is used as at the start.
    #[test]
    fn refresh_reads_a_key_again_that_could_not_be_read() {
        let (mut app, jobs, user, notified) = waiting_app(Ok(()), false);
        answer(&mut app, &user, &notified, Err("dismissed".into()));
        app.act(Action::Refresh);
        assert_eq!(app.key_status(), [t!("key.waiting", store = store_name())]);
        assert_eq!(app.settings.collection, CollectionChoice::Library);
        app.act(Action::Refresh);
        let _ = jobs.try_iter().count();
        answer(&mut app, &user, &notified, Ok(Some(KEY.into())));
        assert_eq!(app.key, Source::Ready(KEY.into()));
        assert_eq!(app.key_status(), ["A key is set"]);
        let mut sent = jobs.try_iter();
        assert!(sent.any(|j| matches!(j, Job::OwnedGames { key, .. } if key == KEY)));
        // A key that is there, or surely not, is not read again.
        app.act(Action::Refresh);
        assert!(app.key_answer.is_none());
        app.delete_key().unwrap();
        app.act(Action::Refresh);
        assert!(app.key_answer.is_none());
    }

    /// Also a store that answers at once is read on a thread of its own then.
    #[test]
    fn refresh_reads_any_store_without_the_app_in_hand() {
        let (mut app, _jobs, _ev) = app();
        let store = FakeKeyStore::install(&mut app);
        store.set(KEY).unwrap();
        app.key = Source::failed("no access");
        let (told, notified) = channel();
        app.notify = Arc::new(move || {
            let _ = told.send(());
        });
        app.act(Action::Refresh);
        assert!(app.key.is_loading());
        notified.recv_timeout(Duration::from_secs(30)).unwrap();
        app.tick();
        assert_eq!(app.key, Source::Ready(KEY.into()));
    }

    /// The user closed the prompt, say.
    #[test]
    fn a_late_failure_is_told_and_keeps_the_choice() {
        let (mut app, _jobs, user, notified) = waiting_app(Ok(()), false);
        answer(&mut app, &user, &notified, Err("dismissed".into()));
        assert_eq!(app.key, Source::failed("dismissed"));
        assert_eq!(
            app.errors.lines(),
            ["Could not read the API key: dismissed"]
        );
        assert_eq!(app.settings.collection, CollectionChoice::Library);
        assert_eq!(
            app.key_status(),
            ["Could not read the API key: dismissed"],
            "there may be one"
        );
    }

    /// The thread ended without an answer.
    #[test]
    fn a_lost_answer_is_a_failure() {
        let (mut app, _jobs, _user, _notified) = waiting_app(Ok(()), false);
        app.key_answer = Some(channel().1);
        app.handle_key_answer();
        assert_eq!(app.key, Source::failed(no_result()));
        assert_eq!(app.errors.lines().len(), 1);
    }

    #[test]
    fn an_answer_after_a_change_is_dropped() {
        let old = KEY.replace('0', "1");
        for read in [Ok(Some(old)), Ok(None), Err("dismissed".into())] {
            let (mut app, _jobs, user, notified) = waiting_app(Ok(()), false);
            app.set_key(KEY).unwrap();
            answer(&mut app, &user, &notified, read.clone());
            assert_eq!(app.key, Source::Ready(KEY.into()), "saved: {read:?}");
            assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());

            let (mut app, _jobs, user, notified) = waiting_app(Ok(()), false);
            app.delete_key().unwrap();
            answer(&mut app, &user, &notified, read.clone());
            let none = Source::Unavailable(Reason::NoKey);
            assert_eq!(app.key, none, "deleted: {read:?}");
            assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
        }
    }

    /// A change that failed says nothing about the key in the store, which may still come.
    #[test]
    fn a_failed_change_still_waits_for_the_answer() {
        let (mut app, _jobs, user, notified) = waiting_app(Err("locked".into()), false);
        assert_eq!(app.set_key(KEY), Err("locked".to_string()));
        assert_eq!(app.delete_key(), Err("locked".to_string()));
        assert!(app.key.is_loading() && app.notice.is_none());
        answer(&mut app, &user, &notified, Ok(Some(KEY.into())));
        assert_eq!(app.key, Source::Ready(KEY.into()));
    }

    /// Without a store the key works until the app closes, and the user is told so, without the
    /// key in any text.
    #[test]
    fn without_a_store_the_key_stays_in_memory() {
        let (mut app, jobs, user, notified) = waiting_app(Err("no store".into()), true);
        answer(&mut app, &user, &notified, Err("no store".into()));
        assert!(app.errors.lines().is_empty(), "{:?}", app.errors.lines());
        assert_eq!(app.settings.collection, CollectionChoice::Library, "kept");
        let kept = memory_only();
        assert!(
            kept.ends_with("is not available, so the API key is kept only until the app closes")
        );
        assert_eq!(app.key_status(), ["No key is set", &kept]);

        app.set_key(KEY).unwrap();
        assert_eq!(app.key, Source::Ready(KEY.into()));
        assert_eq!(app.notice.as_deref(), Some(&*kept));
        assert_eq!(app.key_status(), ["A key is set", &kept]);
        assert!(
            (jobs.try_iter()).any(|j| matches!(j, Job::OwnedGames { key, .. } if key == KEY)),
            "the key is used"
        );
        let ui = serde_json::to_string(&app.ui()).unwrap();
        assert!(!ui.contains(KEY));

        app.delete_key().unwrap();
        assert_eq!(app.key, Source::Unavailable(Reason::NoKey));
        assert_eq!(app.key_status(), ["No key is set", &kept]);
    }

    /// The store works again after it was missing: nothing is said about memory any more.
    #[test]
    fn a_saved_key_is_not_only_in_memory() {
        let (mut app, _jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        app.key_store_missing = true;
        app.set_key(KEY).unwrap();
        assert_eq!(app.key_status(), ["A key is set"]);
        assert!(app.notice.is_none());
    }

    /// bnh has nothing to do meanwhile, but it does not wait for ever.
    #[test]
    fn a_reader_waits_for_a_limited_time() {
        let (sender, answer) = channel();
        let read = wait_for(&answer, Duration::from_millis(20));
        assert_eq!(read.into_key(), Source::failed(no_answer()));
        let key = KeyRead {
            result: Ok(Some(KEY.into())),
            missing: false,
        };
        sender.send(key).unwrap();
        let read = wait_for(&answer, Duration::from_secs(30));
        assert_eq!(read.into_key(), Source::Ready(KEY.into()));
        drop(sender);
        let read = wait_for(&answer, Duration::from_secs(30));
        assert_eq!(read.into_key(), Source::failed(no_result()));
    }

    #[test]
    fn a_blank_key_is_no_key() {
        let read = KeyRead {
            result: Ok(Some(" \n".into())),
            missing: false,
        };
        assert_eq!(read.into_key(), Source::Unavailable(Reason::NoKey));
    }

    /// A store that answers at once is read before the App starts; one that may wait only for a
    /// read-only App.
    #[test]
    fn who_waits_for_the_first_read() {
        let notify: Notify = Arc::new(|| {});
        let quick = FakeKeyStore::default();
        quick.set(KEY).unwrap();
        let quick: Arc<dyn KeyStore + Send + Sync> = Arc::new(quick);
        let (first, later) = start_reading(&quick, false, &notify);
        assert!(later.is_none());
        assert_eq!(first.unwrap().into_key(), Source::Ready(KEY.into()));

        let (user, answers) = channel();
        user.send(Ok(Some(KEY.into()))).unwrap();
        let slow: Arc<dyn KeyStore + Send + Sync> = Arc::new(SlowStore {
            answers: Mutex::new(answers),
            change: Ok(()),
            missing: false,
        });
        let (first, later) = start_reading(&slow, true, &notify);
        assert!(later.is_none());
        assert_eq!(first.unwrap().into_key(), Source::Ready(KEY.into()));
    }
}
