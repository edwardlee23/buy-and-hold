//! The user's own tags: renaming and deleting one everywhere, and the list for the filter menu.
//! Putting them on games is part of a note's change (notes.rs).

use std::collections::HashMap;

use serde::Serialize;

use super::App;
use super::data::now_secs;
use super::undo::What;
use crate::model::cmp_tag_names;
use crate::my_tags::key;
use crate::t;

/// One of the user's own tags in the filter menu.
#[derive(Debug, PartialEq, Serialize)]
pub struct MyTag {
    name: String,
    /// How many games of the account have it; 0 when only the filter names it.
    games: usize,
    included: bool,
    excluded: bool,
}

impl App {
    /// The tags of the current account, and those of the filter that it does not have (so they can
    /// be unselected), by name.
    pub(super) fn my_tag_list(&self) -> Vec<MyTag> {
        let filter = &self.settings.filter;
        let has = |list: &[String], k: &str| list.iter().any(|name| key(name) == k);
        let mut tags: HashMap<String, MyTag> = HashMap::new();
        let mut add = |name: &str, games| {
            let k = key(name);
            let tag = MyTag {
                name: name.to_string(),
                games: 0,
                included: has(&filter.my_tags, &k),
                excluded: has(&filter.my_tags_excluded, &k),
            };
            tags.entry(k).or_insert(tag).games += games;
        };
        // First, so their spelling is the one shown.
        self.my_tags.values().flatten().for_each(|n| add(n, 1));
        let chosen = filter.my_tags.iter().chain(&filter.my_tags_excluded);
        chosen.for_each(|n| add(n, 0));
        let mut list: Vec<MyTag> = tags.into_values().collect();
        list.sort_by(|a, b| cmp_tag_names(&a.name, &b.name));
        list
    }

    /// Renames a tag on every game of the account. The filter and all views follow; they belong to
    /// no account, so one that was meant for another account's tag of that name follows too.
    /// Returns false when nothing was changed.
    pub(super) fn rename_my_tag(&mut self, account: u32, from: &str, to: &str) -> bool {
        let renamed = self.store_for(account).and_then(|store| {
            store
                .rename_tag(account, from, to, now_secs())
                .map_err(|e| t!("my_tags.rename_failed", error = e))
        });
        let replaced = match renamed {
            Ok(replaced) => replaced,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        let filters = self.filter_tags();
        let views = self.settings.views.iter_mut().map(|v| &mut v.filter);
        let mut followed = false;
        for filter in std::iter::once(&mut self.settings.filter).chain(views) {
            followed |= filter.rename_my_tag(from, to);
        }
        if followed {
            // At once: a crash before the next save would leave views with the old name.
            self.mark_dirty();
            self.save_now();
        }
        self.load_notes();
        self.rebuild_all(false);
        let what = What::Renamed {
            from: from.trim().to_string(),
            to: to.trim().to_string(),
            before: filters,
            after: self.filter_tags(),
            chosen: None,
        };
        self.record(replaced, what);
        true
    }

    /// Takes a tag off every game of the account. A filter that names it stays as it is and can be
    /// changed in the menu: without the condition it would suddenly show other games.
    pub(super) fn delete_my_tag(&mut self, account: u32, name: &str) -> bool {
        let deleted = self.store_for(account).and_then(|store| {
            store
                .delete_tag(account, name)
                .map_err(|e| t!("my_tags.delete_failed", error = e))
        });
        let replaced = match deleted {
            Ok(replaced) => replaced,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        self.load_notes();
        self.rebuild_all(false);
        let name = name.trim().to_string();
        self.record(replaced, What::Deleted { name });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::app;
    use super::*;
    use crate::app::action::Action;
    use crate::settings::{ViewAction, load_settings};
    use crate::steam::paths::Account;
    use serde_json::{Value, json};

    fn send(app: &mut App, action: Value) -> bool {
        app.act(serde_json::from_value::<Action>(action).unwrap())
            .ok
    }

    fn tag(app: &mut App, account: u32, ids: &[u32], names: &[&str]) {
        let action = json!({"type": "bulk_note", "account": account, "ids": ids,
            "change": {"add_tags": names}});
        assert!(send(app, action), "{:?}", app.errors.lines());
    }

    fn pick(app: &mut App, item: Value, on: bool) {
        send(app, json!({"type": "filter_item", "item": item, "on": on}));
    }

    fn shown(app: &App) -> Vec<u32> {
        let mut ids: Vec<u32> = app.visible().iter().map(|r| r.appid).collect();
        ids.sort_unstable();
        ids
    }

    fn ready() -> App {
        let (mut app, _jobs, _ev) = app();
        app.accounts.push(Account {
            account_id: 2,
            steamid64: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.load_notes();
        app.rebuild_all(false);
        app
    }

    #[test]
    fn tags_reach_the_rows_the_window_and_the_filter() {
        let mut app = ready();
        assert_eq!(shown(&app), [1, 2]);
        tag(&mut app, 1, &[1, 2], &["short"]);
        tag(&mut app, 1, &[2], &["Deck"]);
        assert_eq!(
            app.rows.iter().find(|r| r.appid == 2).unwrap().my_tags,
            ["Deck", "short"]
        );
        assert_eq!(app.note_edit(2).unwrap().tags, ["Deck", "short"]);
        let ui = |app: &App| {
            let ui = serde_json::to_value(app.ui()).unwrap();
            (ui["my_tag_text"].clone(), ui["my_tags"].clone())
        };
        let item = |name: &str, games: u32, included: bool, excluded: bool| json!({"name": name, "games": games, "included": included, "excluded": excluded});
        assert_eq!(
            ui(&app),
            (
                json!("My tags: any"),
                json!([
                    item("Deck", 1, false, false),
                    item("short", 2, false, false)
                ])
            )
        );
        pick(&mut app, json!({"my_tags": "DECK"}), true);
        assert_eq!(shown(&app), [2]);
        assert!(app.settings_dirty.is_some());
        // On the other side instead, and a tag that no game has.
        pick(&mut app, json!({"my_tags_excluded": "deck"}), true);
        pick(&mut app, json!({"my_tags_excluded": "gone"}), true);
        assert_eq!(shown(&app), [1]);
        assert_eq!(
            ui(&app),
            (
                json!("My tags: not deck, gone"),
                json!([
                    item("Deck", 1, false, true),
                    item("gone", 0, false, true),
                    item("short", 2, false, false)
                ])
            )
        );
        pick(&mut app, json!({"my_tags": "Deck"}), false);
        pick(&mut app, json!({"my_tags_excluded": "Gone"}), false);
        assert_eq!(shown(&app), [1, 2]);
    }

    /// The view goes on showing the same games, also after a restart.
    #[test]
    fn a_view_keeps_working_after_its_tag_is_renamed() {
        let mut app = ready();
        let file = format!("bnh-tag-view-{}.json", std::process::id());
        app.paths.settings = std::env::temp_dir().join(file);
        tag(&mut app, 1, &[2], &["Short"]);
        tag(&mut app, 2, &[2], &["Short"]);
        pick(&mut app, json!({"my_tags": "short"}), true);
        send(
            &mut app,
            json!({"type": "view", "action": {"SaveAs": "evening"}}),
        );
        pick(&mut app, json!({"my_tags_excluded": "short"}), true);
        assert_eq!(shown(&app), [1]);
        let rename =
            json!({"type": "rename_my_tag", "account": 1, "from": "SHORT", "to": " Brief "});
        assert!(send(&mut app, rename));
        assert_eq!(app.my_tags_of(2), ["Brief"]);
        assert_eq!(shown(&app), [1]);
        assert_eq!(app.settings.filter.my_tags_excluded, ["Brief"]);
        assert!(app.settings_dirty.is_none(), "saved");
        app.act(Action::View {
            action: ViewAction::Switch("evening".into()),
        });
        assert_eq!(shown(&app), [2]);
        let saved = load_settings(&app.paths.settings);
        std::fs::remove_file(&app.paths.settings).unwrap();
        let view = saved.views.iter().find(|v| v.name == "evening").unwrap();
        assert_eq!(view.filter.my_tags, ["Brief"]);
        let other = app.note_store.as_ref().unwrap().tags(2).unwrap();
        assert_eq!(other[&2], ["Short"], "the other account's");
    }

    /// The filter still names a deleted tag, and another one gets its name.
    #[test]
    fn a_tag_renamed_to_a_deleted_one_keeps_its_games() {
        let mut app = ready();
        let file = format!("bnh-tag-crossed-{}.json", std::process::id());
        app.paths.settings = std::env::temp_dir().join(file);
        tag(&mut app, 1, &[1], &["a"]);
        tag(&mut app, 1, &[2], &["b"]);
        pick(&mut app, json!({"my_tags": "a"}), true);
        pick(&mut app, json!({"my_tags_excluded": "b"}), true);
        send(
            &mut app,
            json!({"type": "view", "action": {"SaveAs": "evening"}}),
        );
        let delete = json!({"type": "delete_my_tag", "account": 1, "name": "b"});
        assert!(send(&mut app, delete));
        assert_eq!(shown(&app), [1]);
        let rename = json!({"type": "rename_my_tag", "account": 1, "from": "a", "to": "b"});
        assert!(send(&mut app, rename));
        let _ = std::fs::remove_file(&app.paths.settings);
        assert_eq!(shown(&app), [1]);
        let view = app.settings.views.iter().find(|v| v.name == "evening");
        for filter in [&app.settings.filter, &view.unwrap().filter] {
            assert_eq!(filter.my_tags, ["b"]);
            assert!(filter.my_tags_excluded.is_empty());
        }
    }

    #[test]
    fn a_refused_rename_leaves_the_views_too() {
        let mut app = ready();
        tag(&mut app, 1, &[1], &["a", "b"]);
        pick(&mut app, json!({"my_tags": "a"}), true);
        app.settings_dirty = None;
        let rename = |to| json!({"type": "rename_my_tag", "account": 1, "from": "a", "to": to});
        assert!(!send(&mut app, rename("B")));
        assert_eq!(app.settings.filter.my_tags, ["a"]);
        assert!(app.settings_dirty.is_none());
        assert_eq!(
            app.errors.lines(),
            ["Could not rename the tag; nothing was changed: you already have a tag named “B”"]
        );
        let unknown = json!({"type": "rename_my_tag", "account": 9, "from": "a", "to": "c"});
        assert!(!send(&mut app, unknown));
        // A tag that no filter names needs no save.
        let b = json!({"type": "rename_my_tag", "account": 1, "from": "b", "to": "c"});
        assert!(send(&mut app, b));
        assert!(app.settings_dirty.is_none());
        assert!(!app.paths.settings.exists());
        assert_eq!(app.my_tags_of(1), ["a", "c"]);
    }

    #[test]
    fn a_deleted_tag_leaves_the_games_but_not_the_filter() {
        let mut app = ready();
        tag(&mut app, 1, &[1, 2], &["a", "b"]);
        pick(&mut app, json!({"my_tags": "a"}), true);
        assert!(send(
            &mut app,
            json!({"type": "delete_my_tag", "account": 1, "name": "A"})
        ));
        assert_eq!(app.my_tags_of(1), ["b"]);
        assert_eq!(app.rows[0].my_tags, ["b"]);
        assert!(shown(&app).is_empty());
        assert_eq!(app.settings.filter.my_tags, ["a"]);
        assert!(!send(
            &mut app,
            json!({"type": "delete_my_tag", "account": 9, "name": "b"})
        ));
        assert_eq!(app.errors.lines().len(), 1);
    }

    #[test]
    fn switching_the_account_shows_its_own_tags() {
        let mut app = ready();
        tag(&mut app, 1, &[1], &["mine"]);
        tag(&mut app, 2, &[1], &["theirs"]);
        assert_eq!(
            app.my_tags_of(1),
            ["mine"],
            "the other account is not shown"
        );
        send(&mut app, json!({"type": "account", "id": 2}));
        assert_eq!(app.my_tags_of(1), ["theirs"]);
    }

    /// Without the notes read, the tags could be incomplete: none are shown and none are changed.
    #[test]
    fn tags_that_cannot_be_read_are_not_changed() {
        let mut app = ready();
        tag(&mut app, 1, &[1], &["a"]);
        let store = app.note_store.take();
        app.load_notes();
        assert!(app.my_tags.is_empty());
        app.note_store = store;
        assert!(!send(
            &mut app,
            json!({"type": "delete_my_tag", "account": 1, "name": "a"})
        ));
        app.load_notes();
        assert_eq!(app.my_tags_of(1), ["a"]);
    }
}
