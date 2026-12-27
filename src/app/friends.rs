//! The filter by friends who own a game too: the menu to pick them from, their names, and which of
//! them have the game in the details panel. The libraries are asked for in App::request_friends, for
//! the picked friends only; the friend list only when the user opens the menu.
//!
//! The names belong to other people. They are in memory and in the cache, as long as there is the
//! key that fetched them, and in no message.

use std::sync::atomic::Ordering;

use serde::Serialize;

use super::App;
use crate::cache::{Cache, Source as CacheSource};
use crate::fetch::parse::{Friend, kept_friends};
use crate::i18n::join;
use crate::model::{MAX_PICKED_FRIENDS, cmp_tag_names};
use crate::state::Source;
use crate::steam::collections::FriendLibrary;
use crate::t;
use crate::worker::{Job, ListError};

/// The filter by friends (matches FriendMenu in web/src/types.ts).
#[derive(Debug, Serialize)]
pub struct FriendMenu {
    /// The text of its button.
    text: String,
    options: Vec<FriendOption>,
    /// No more friends can be picked, and why; None while more can be.
    full: Option<String>,
    /// The list was not asked for yet, and can be: a menu that was opened before the key came, or
    /// stayed open over a change of key or account, asks then.
    ask: bool,
    /// About the list: that it is on its way, or why there is none.
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct FriendOption {
    id: u32,
    /// The id when the name is not known.
    name: String,
    picked: bool,
    /// Why the library is not applied; None when it is, and for a friend whose library was not
    /// asked for.
    state: Option<String>,
}

impl App {
    /// Takes the friends that the cache kept, without asking for any: so picked friends have names
    /// before the menu is opened. Without a key there are none.
    pub(super) fn load_friend_list(&mut self) {
        self.friend_list = match self.key.value().and_then(|_| self.kept_friend_list()) {
            Some(friends) => Source::Ready(friends),
            None => Source::NotLoaded,
        };
    }

    fn kept_friend_list(&self) -> Option<Vec<Friend>> {
        let account = self.current_account()?.account_id;
        let body = (self.cache.as_ref()?)
            .body(0, CacheSource::Friends(account))
            .ok()??;
        kept_friends(&body).ok()
    }

    /// The kept friends when no answer can come.
    pub(super) fn saved_friend_list(&self) -> Source<Vec<Friend>> {
        match self.kept_friend_list() {
            Some(friends) => Source::Ready(friends),
            None => Source::failed(t!("fetch.stopped")),
        }
    }

    /// Another key: what the one before could see, the libraries too, says nothing about it.
    pub(super) fn forget_friend_list(&mut self) {
        self.friend_list = Source::NotLoaded;
        if let Some(Err(e)) = self.cache.as_ref().map(Cache::remove_friends) {
            self.push_error(t!("cache.not_written", error = e));
        }
    }

    /// The user opened the menu.
    pub(super) fn request_friend_list(&mut self) {
        let Some(accountid) = self.current_account().map(|a| a.account_id) else {
            return;
        };
        let Some(key) = self.key.value().cloned() else {
            return;
        };
        if self.friend_list.is_loading() {
            return;
        }
        if self.jobs.is_none() {
            self.friend_list = self.saved_friend_list();
            return;
        }
        self.friend_list.start_loading();
        self.send(Job::FriendList {
            key,
            key_version: self.key_version.load(Ordering::Relaxed),
            accountid,
        });
    }

    /// The answer; one for a key or an account from before is dropped. A failure is said in the menu,
    /// where the user waits for it, and keeps the names there are.
    pub(super) fn friend_list_loaded(
        &mut self,
        accountid: u32,
        key_version: u64,
        result: Result<Vec<Friend>, ListError>,
    ) {
        let current = self.current_account().map(|a| a.account_id);
        if key_version != self.key_version.load(Ordering::Relaxed)
            || self.key.value().is_none()
            || current != Some(accountid)
        {
            return;
        }
        self.friend_list.apply(result);
        // The details name friends.
        self.touch(true);
    }

    /// The name of a friend; the id when it is not known.
    fn friend_name(&self, id: u32) -> String {
        (self.friend_list.value().into_iter().flatten())
            .find(|f| f.id == id && !f.name.is_empty())
            .map_or_else(|| id.to_string(), |f| f.name.clone())
    }

    /// The names of these friends, in order.
    fn friend_names(&self, ids: impl IntoIterator<Item = u32>) -> Vec<String> {
        let mut names: Vec<String> = ids.into_iter().map(|id| self.friend_name(id)).collect();
        names.sort_by(|a, b| cmp_tag_names(a, b));
        names
    }

    /// The friends, and the picked ones that are not among them (so they can be unpicked), by name.
    pub(super) fn friend_menu(&self) -> FriendMenu {
        let picked = &self.settings.filter.friends;
        let friends = self.friend_list.value().map_or(&[][..], Vec::as_slice);
        let unknown = (picked.iter().copied()).filter(|id| !friends.iter().any(|f| f.id == *id));
        let named = friends.iter().map(|f| (f.id, f.name.as_str()));
        let mut options: Vec<FriendOption> = named
            .chain(unknown.map(|id| (id, "")))
            .map(|(id, name)| FriendOption {
                id,
                name: match name {
                    "" => id.to_string(),
                    name => name.to_owned(),
                },
                picked: picked.contains(&id),
                state: self.library_state(id),
            })
            .collect();
        options.sort_by(|a, b| cmp_tag_names(&a.name, &b.name).then(a.id.cmp(&b.id)));
        FriendMenu {
            text: match picked.is_empty() {
                true => t!("friend_filter.none"),
                false => {
                    let names = join(&self.friend_names(picked.iter().copied()));
                    t!("friend_filter.all", friends = names)
                }
            },
            options,
            full: (picked.len() >= MAX_PICKED_FRIENDS)
                .then(|| t!("filter.friends_full", max = MAX_PICKED_FRIENDS)),
            ask: matches!(self.friend_list, Source::NotLoaded)
                && self.key.value().is_some()
                && self.current_account().is_some(),
            note: self.friend_list_note(),
        }
    }

    fn friend_list_note(&self) -> Option<String> {
        if self.current_account().is_none() {
            return Some(t!("notes.no_account"));
        }
        if let Some(problem) = self.key_problem() {
            return Some(problem);
        }
        // While the key store has not answered yet, the list waits for it.
        if self.key.value().is_none() && !self.key.is_loading() {
            return Some(t!("friends.no_key"));
        }
        match &self.friend_list {
            Source::Ready(friends) => friends.is_empty().then(|| t!("friends.none")),
            Source::Failed { error, .. } => Some(t!("friends.list_failed", error = error)),
            list => list.value().is_none().then(|| t!("friends.list_loading")),
        }
    }

    fn library_state(&self, id: u32) -> Option<String> {
        let library = self.friends.get(&id)?;
        match (library.value(), library) {
            (Some(FriendLibrary::Owned(_)), _) => None,
            (Some(FriendLibrary::Private), _) => Some(t!("friends.library_private")),
            (None, Source::Failed { .. } | Source::Unavailable(_)) => {
                Some(t!("friends.library_failed"))
            }
            (None, _) => Some(t!("friends.library_loading")),
        }
    }

    /// Which of the friends whose library is known have the game; None when none is known.
    pub(super) fn friends_with(&self, appid: u32) -> Option<String> {
        let mut known = false;
        let mut with = Vec::new();
        for (id, library) in &self.friends {
            if let Some(FriendLibrary::Owned(games)) = library.value() {
                known = true;
                if games.contains(&appid) {
                    with.push(*id);
                }
            }
        }
        if with.is_empty() {
            return known.then(|| t!("details.no_friend"));
        }
        Some(join(&self.friend_names(with)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::mpsc::{Receiver, Sender};

    use serde_json::json;

    use super::super::test_app::{FakeKeyStore, add_collection, app, friend_col};
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::{View, ViewAction};
    use crate::state::Reason;
    use crate::worker::{Event, FriendResult};

    const KEY: &str = "0123456789ABCDEF0123456789ABCDEF";
    /// Invented friends.
    const ADA: u32 = 222;
    const BO: u32 = 333;

    fn act(app: &mut App, action: serde_json::Value) {
        app.act(serde_json::from_value(action).unwrap());
    }

    fn open(app: &mut App) {
        act(app, json!({"type": "friend_list"}));
    }

    fn pick(app: &mut App, id: u32, on: bool) {
        act(
            app,
            json!({"type": "filter_item", "item": {"friends": id}, "on": on}),
        );
    }

    fn friends(names: &[(u32, &str)]) -> Vec<Friend> {
        (names.iter())
            .map(|(id, name)| Friend {
                id: *id,
                name: (*name).into(),
            })
            .collect()
    }

    fn keep(app: &App, names: &[(u32, &str)]) {
        let body = crate::fetch::parse::friends_to_keep(&friends(names));
        let cache = app.cache.as_ref().unwrap();
        cache.put_ok(0, CacheSource::Friends(1), &body, 1).unwrap();
    }

    fn kept(app: &App) -> Option<String> {
        let cache = app.cache.as_ref().unwrap();
        cache.body(0, CacheSource::Friends(1)).unwrap()
    }

    /// What was asked about friends: how often the list, and whose libraries.
    fn asked(jobs: &Receiver<Job>) -> (usize, Vec<Vec<u32>>) {
        let (mut lists, mut libraries) = (0, Vec::new());
        for job in jobs.try_iter() {
            match job {
                Job::FriendList { accountid, .. } => {
                    assert_eq!(accountid, 1);
                    lists += 1;
                }
                Job::FriendGames { accountids, .. } => libraries.push(accountids),
                _ => {}
            }
        }
        (lists, libraries)
    }

    fn list_came(app: &mut App, ev: &Sender<Event>, result: Result<Vec<Friend>, ListError>) {
        let key_version = app.key_version.load(Ordering::Relaxed);
        ev.send(Event::FriendList {
            accountid: 1,
            key_version,
            result,
        })
        .unwrap();
        app.handle_events();
    }

    fn library_came(app: &mut App, ev: &Sender<Event>, accountid: u32, result: FriendResult) {
        let key_version = app.key_version.load(Ordering::Relaxed);
        ev.send(Event::FriendGames {
            accountid,
            key_version,
            result,
        })
        .unwrap();
        app.handle_events();
    }

    fn shown(app: &App) -> Vec<u32> {
        app.visible().iter().map(|r| r.appid).collect()
    }

    /// The menu as the front end gets it, as (name, picked, state).
    fn options(app: &App) -> Vec<(String, bool, Option<String>)> {
        (app.friend_menu().options.into_iter())
            .map(|o| (o.name, o.picked, o.state))
            .collect()
    }

    /// Nothing the app does by itself asks who the friends are; opening the menu does, once.
    #[test]
    fn the_list_is_asked_for_only_when_the_menu_is_opened() {
        let (mut app, jobs, ev) = app();
        app.settings.filter.friends = vec![ADA];
        app.load_account();
        app.refresh();
        app.rebuild_all(true);
        assert_eq!(asked(&jobs).0, 0);
        open(&mut app);
        open(&mut app);
        assert_eq!(asked(&jobs), (1, vec![]), "and not for any library");
        list_came(&mut app, &ev, Ok(friends(&[(ADA, "Ada"), (BO, "Bo")])));
        assert_eq!(asked(&jobs), (0, vec![]), "nor for those of all friends");
        open(&mut app);
        assert_eq!(asked(&jobs).0, 1, "the worker knows whether it is old");
        assert_eq!(options(&app).len(), 2, "the names stay meanwhile");
    }

    #[test]
    fn without_a_key_nothing_is_asked_and_the_menu_says_why() {
        let (mut app, jobs, _ev) = app();
        app.key = Source::Unavailable(Reason::NoKey);
        open(&mut app);
        pick(&mut app, ADA, true);
        app.load_account();
        assert_eq!(asked(&jobs), (0, vec![]));
        let note = app.friend_menu().note.unwrap();
        assert!(note.contains("need a Steam Web API key"), "{note}");
        assert_eq!(options(&app), [("222".into(), true, None)]);
        assert!(!app.friend_menu().ask);
        app.key = Source::Loading { last: None };
        assert_eq!(
            app.friend_menu().note.as_deref(),
            Some("Loading the friend list…")
        );
        open(&mut app);
        assert_eq!(asked(&jobs).0, 0, "the key is not there yet");
        assert!(!app.friend_menu().ask);
        // The key came while the menu is open: the front end asks again.
        app.key = Source::Ready("test-key".into());
        assert!(app.friend_menu().ask);
        open(&mut app);
        assert_eq!(asked(&jobs).0, 1);
        assert!(!app.friend_menu().ask, "on its way");
        app.friend_list = Source::NotLoaded;
        app.accounts.clear();
        assert_eq!(app.friend_menu().note, Some(t!("notes.no_account")));
        app.key = Source::Ready("test-key".into());
        open(&mut app);
        assert_eq!(asked(&jobs).0, 0, "no account to ask about");
    }

    /// A key that could not be read may well be there: neither the filter nor its menu says that
    /// there is none. Without any store there is none.
    #[test]
    fn a_key_that_could_not_be_read_is_not_said_to_be_missing() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            pick(&mut app, ADA, true);
            app.key = Source::failed("locked");
            let said = |app: &App| {
                let ui = serde_json::to_value(app.ui()).unwrap();
                let note = ui["note"].as_str().unwrap().to_owned();
                (note, app.friend_menu().note.unwrap())
            };
            let (note, menu) = said(&app);
            assert!(note.contains("The API key could not be read, so"), "{note}");
            assert_eq!(menu, "Could not read the API key: locked");
            app.key_store_missing = true;
            let (note, menu) = said(&app);
            assert!(note.contains("Without an API key"), "{note}");
            assert!(menu.contains("need a Steam Web API key"), "{menu}");
        });
    }

    /// A library that comes when neither the filter nor a collection has the friend any more: after
    /// a switch of accounts, or once the friend is not picked any more.
    #[test]
    fn a_library_that_nothing_asks_for_any_more_is_not_taken() {
        let (mut app, jobs, ev) = app();
        app.accounts.push(crate::steam::paths::Account {
            steamid64: 2,
            account_id: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        add_collection(&mut app, friend_col("uc-f"));
        app.request_friends(false);
        assert_eq!(asked(&jobs).1, [[111]]);
        act(&mut app, json!({"type": "account", "id": 2}));
        for result in [
            FriendResult::Owned(vec![1]),
            FriendResult::Failed("x".into()),
        ] {
            library_came(&mut app, &ev, 111, result);
            assert_eq!(app.friends_with(1), None);
            assert!(app.friends.is_empty() && app.errors.lines().is_empty());
        }
        pick(&mut app, ADA, true);
        pick(&mut app, ADA, false);
        asked(&jobs);
        library_came(&mut app, &ev, ADA, FriendResult::Owned(vec![1]));
        assert_eq!(app.friends_with(1), None);
        pick(&mut app, ADA, true);
        assert_eq!(asked(&jobs).1, [[ADA]], "asked for again, not awaited");
    }

    /// Only the library of a picked friend is asked for, and only once.
    #[test]
    fn picking_a_friend_asks_for_that_library_only() {
        let (mut app, jobs, ev) = app();
        list_came(
            &mut app,
            &ev,
            Ok(friends(&[(ADA, "Ada"), (BO, "Bo"), (444, "Cy")])),
        );
        pick(&mut app, ADA, true);
        assert_eq!(asked(&jobs).1, [[ADA]]);
        pick(&mut app, BO, true);
        assert_eq!(asked(&jobs).1, [[BO]]);
        pick(&mut app, ADA, false);
        pick(&mut app, ADA, true);
        assert!(asked(&jobs).1.is_empty());
        assert_eq!(app.settings.filter.friends, [BO, ADA]);
        app.refresh();
        assert_eq!(asked(&jobs).1, [[ADA, BO]], "again only on a refresh");
    }

    /// After a restart, or with a view or a restored backup, the picked friends are asked for, and
    /// nobody else.
    #[test]
    fn saved_choices_are_asked_for() {
        let (mut app, jobs, _ev) = app();
        app.settings.filter.friends = vec![ADA];
        app.settings.views = vec![View {
            name: "Bo".into(),
            filter: crate::model::Filter {
                friends: vec![BO],
                ..Default::default()
            },
            ..View::default()
        }];
        app.load_account();
        assert_eq!(asked(&jobs), (0, vec![vec![ADA]]));
        app.act(super::super::action::Action::View {
            action: ViewAction::Switch("Bo".into()),
        });
        assert_eq!(asked(&jobs), (0, vec![vec![BO]]));
        app.load_account();
        assert_eq!(asked(&jobs).1, [[BO]], "another account starts anew");
    }

    /// One friend, then two: both must have the game. While a library is not there, the list is
    /// not cut by it, and the note says what it waits for.
    #[test]
    fn games_must_be_in_every_picked_library() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, ev) = app();
            app.rebuild_all(false);
            let note = |app: &App| {
                let ui = serde_json::to_value(app.ui()).unwrap();
                ui["note"].as_str().unwrap_or_default().to_owned()
            };
            assert_eq!(shown(&app), [1, 2]);
            pick(&mut app, ADA, true);
            assert_eq!(shown(&app), [1, 2]);
            assert!(note(&app).contains("Waiting for the library of 1"));
            library_came(&mut app, &ev, ADA, FriendResult::Owned(vec![1, 2, 9]));
            assert_eq!((shown(&app), note(&app)), (vec![1, 2], String::new()));
            pick(&mut app, BO, true);
            library_came(&mut app, &ev, BO, FriendResult::Owned(vec![2]));
            assert_eq!((shown(&app), note(&app)), (vec![2], String::new()));
            library_came(&mut app, &ev, BO, FriendResult::Failed("x".into()));
            assert_eq!(shown(&app), [2], "the older copy counts");
            assert_eq!(note(&app), "");
            library_came(&mut app, &ev, BO, FriendResult::Private);
            assert_eq!(shown(&app), [1, 2]);
            assert!(note(&app).contains("not public"), "{}", note(&app));
            library_came(&mut app, &ev, ADA, FriendResult::Owned(vec![]));
            assert!(shown(&app).is_empty(), "a library known to be empty");
        });
    }

    #[test]
    fn the_menu_names_friends_and_says_what_is_wrong_with_a_library() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, ev) = app();
            assert_eq!(app.friend_menu().text, "Friends: any");
            list_came(
                &mut app,
                &ev,
                Ok(friends(&[(BO, "bo"), (ADA, "Ada"), (5, "")])),
            );
            for id in [BO, ADA, 5, 99] {
                pick(&mut app, id, true);
            }
            library_came(&mut app, &ev, BO, FriendResult::Private);
            library_came(&mut app, &ev, 5, FriendResult::Failed("x".into()));
            library_came(&mut app, &ev, 99, FriendResult::Owned(vec![1]));
            let menu = app.friend_menu();
            assert_eq!(menu.text, "Friends: 5, 99, Ada, bo");
            assert_eq!(menu.note, None);
            let state = |text: &str| Some(text.to_owned());
            assert_eq!(
                options(&app),
                [
                    ("5".into(), true, state("library could not be fetched")),
                    ("99".into(), true, None),
                    ("Ada".into(), true, state("loading the library…")),
                    ("bo".into(), true, state("library not public")),
                ]
            );
            for id in [5, 99] {
                pick(&mut app, id, false);
            }
            assert_eq!(app.friend_menu().text, "Friends: Ada, bo");
            assert_eq!(options(&app).len(), 3, "99 is no friend and not picked");
        });
    }

    /// The reason is in the menu, not in the error list, and never that the key is wrong; the
    /// names from before stay.
    #[test]
    fn a_failed_list_is_said_in_the_menu() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, ev) = app();
            open(&mut app);
            list_came(&mut app, &ev, Err(ListError::FriendListRefused));
            let note = app.friend_menu().note.unwrap();
            assert!(note.contains("may not be public"), "{note}");
            assert!(!note.contains("not valid"), "{note}");
            assert!(app.errors.lines().is_empty());
            assert!(app.key.value().is_some(), "the key stays");
            list_came(&mut app, &ev, Ok(friends(&[(ADA, "Ada")])));
            list_came(&mut app, &ev, Err(ListError::RateLimited));
            assert_eq!(options(&app).len(), 1);
            assert!(app.friend_menu().note.is_some());
            list_came(&mut app, &ev, Ok(vec![]));
            assert_eq!(
                app.friend_menu().note.as_deref(),
                Some("The friend list is empty")
            );
        });
    }

    #[test]
    fn an_answer_for_another_key_or_account_is_dropped() {
        let (mut app, _jobs, ev) = app();
        let send = |app: &mut App, accountid, key_version| {
            ev.send(Event::FriendList {
                accountid,
                key_version,
                result: Ok(friends(&[(ADA, "Ada")])),
            })
            .unwrap();
            app.handle_events();
            app.friend_list.value().is_some()
        };
        assert!(!send(&mut app, 2, 0));
        assert!(!send(&mut app, 1, 7));
        app.key = Source::Unavailable(Reason::NoKey);
        assert!(!send(&mut app, 1, 0));
        app.key = Source::Ready("test-key".into());
        assert!(send(&mut app, 1, 0));
    }

    /// Both take the names, the list and the libraries away, in the cache too.
    #[test]
    fn another_key_or_none_drops_the_friends() {
        for delete in [false, true] {
            let (mut app, jobs, ev) = app();
            FakeKeyStore::install(&mut app);
            keep(&app, &[(ADA, "Ada")]);
            let library = |app: &App| app.cache.as_ref().unwrap().friend_body(ADA).unwrap();
            let cache = app.cache.as_ref().unwrap();
            cache.put_friend_ok(ADA, "[1]", 1).unwrap();
            app.load_friend_list();
            pick(&mut app, ADA, true);
            library_came(&mut app, &ev, ADA, FriendResult::Owned(vec![1]));
            assert_eq!(app.friends_with(1).as_deref(), Some("Ada"));
            asked(&jobs);
            if delete {
                app.delete_key().unwrap();
            } else {
                app.set_key(KEY).unwrap();
            }
            assert_eq!(app.friend_list.value(), None);
            assert_eq!(kept(&app), None);
            assert_eq!(library(&app), None);
            assert_eq!(app.friends_with(1), None);
            assert_eq!(app.settings.filter.friends, [ADA], "the choice stays");
            assert_eq!(options(&app)[0].0, "222");
            let again = if delete { vec![] } else { vec![vec![ADA]] };
            assert_eq!(asked(&jobs), (0, again));
        }
    }

    /// The first read of the key is not another key: the kept names are used, without a request.
    #[test]
    fn kept_names_are_shown_before_the_menu_is_opened() {
        let (mut app, jobs, _ev) = app();
        app.settings.filter.friends = vec![ADA];
        keep(&app, &[(ADA, "Ada")]);
        app.load_account();
        assert_eq!(app.friend_menu().text, "Friends: Ada");
        assert_eq!(asked(&jobs).0, 0);
        app.key = Source::Unavailable(Reason::NoKey);
        app.load_account();
        assert_eq!(app.friend_menu().text, "Friends: 222", "not without a key");
    }

    /// Without a worker, or once it is gone, the kept list is all there is.
    #[test]
    fn without_a_worker_the_kept_friends_are_used() {
        let (mut app, _jobs, _ev) = app();
        app.jobs = None;
        open(&mut app);
        assert!(app.friend_menu().note.unwrap().contains("has stopped"));
        keep(&app, &[(ADA, "Ada")]);
        open(&mut app);
        assert_eq!(options(&app).len(), 1);
        assert_eq!(app.friend_menu().note, None);

        let (mut app, jobs, _ev) = super::super::test_app::app();
        keep(&app, &[(ADA, "Ada")]);
        drop(jobs);
        open(&mut app);
        assert!(!app.friend_list.is_loading());
        assert_eq!(options(&app).len(), 1);
    }

    #[test]
    fn only_so_many_friends_can_be_picked() {
        let (mut app, jobs, _ev) = app();
        let max = u32::try_from(MAX_PICKED_FRIENDS).unwrap();
        for id in 1..max {
            pick(&mut app, id, true);
        }
        assert_eq!(app.friend_menu().full, None);
        pick(&mut app, max, true);
        assert!(app.friend_menu().full.is_some());
        asked(&jobs);
        pick(&mut app, max + 1, true);
        assert_eq!(app.settings.filter.friends.len(), MAX_PICKED_FRIENDS);
        assert!(asked(&jobs).1.is_empty());
        pick(&mut app, 1, false);
        assert_eq!(app.friend_menu().full, None);
    }

    /// The details name the friends with a known library who have the game, those of a dynamic
    /// collection too; without any known library they say nothing.
    #[test]
    fn the_details_say_which_friends_have_the_game() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, ev) = app();
            app.rebuild_all(false);
            let field = |app: &App, id| {
                let details = serde_json::to_value(app.details(id).unwrap()).unwrap();
                let fields = details["fields"].as_array().unwrap();
                (fields.iter().find(|f| f["id"] == "friends"))
                    .map(|f| f["value"].as_str().unwrap().to_owned())
            };
            assert_eq!(field(&app, 1), None);
            add_collection(&mut app, friend_col("uc-f"));
            pick(&mut app, ADA, true);
            pick(&mut app, BO, true);
            assert_eq!(field(&app, 1), None, "none is known yet");
            library_came(&mut app, &ev, BO, FriendResult::Private);
            assert_eq!(field(&app, 1), None);
            library_came(&mut app, &ev, ADA, FriendResult::Owned(vec![1]));
            library_came(&mut app, &ev, 111, FriendResult::Owned(vec![1, 2]));
            list_came(
                &mut app,
                &ev,
                Ok(friends(&[(ADA, "Ada"), (BO, "Bo"), (111, "Cy")])),
            );
            assert_eq!(field(&app, 1).as_deref(), Some("Ada, Cy"));
            assert_eq!(
                app.friends[&111].value(),
                Some(&FriendLibrary::Owned(HashSet::from([1, 2])))
            );
            library_came(&mut app, &ev, 111, FriendResult::Owned(vec![]));
            assert_eq!(
                field(&app, 2).as_deref(),
                Some("None of those whose library is known")
            );
        });
    }
}
