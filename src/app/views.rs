//! Switching and managing views: applies the actions of the "views" menu to App.

use super::App;
use crate::settings::{CollectionChoice, ViewAction};
use crate::t;

/// Why a chosen collection cannot be used.
pub(super) enum Unusable {
    NeedsKey,
    /// The conditions that are not supported, as a list to show.
    Unsupported(String),
    Gone,
}

impl App {
    /// Runs a view action; rebuilds the list when the state changed (filling only missing or expired cache entries).
    /// When the view's collection no longer exists, has unsupported conditions, or needs an API key that is missing, falls back to "all collections"
    /// and says why, but does not rewrite the view itself. Returns false when the action is refused (a duplicate name, say).
    pub(super) fn apply_view(&mut self, action: ViewAction) -> bool {
        let before = self.settings.collection.clone();
        let loads_filter = matches!(action, ViewAction::Switch(_) | ViewAction::Revert);
        match self.settings.view_action(action) {
            Err(msg) => {
                self.push_error(msg);
                false
            }
            Ok(changed) => {
                self.mark_dirty();
                if loads_filter {
                    self.filter_from_view();
                }
                if !changed {
                    return true;
                }
                self.request_friends(false);
                let reason = self.unusable_reason(&self.settings.collection);
                // fix_choice changes only the current state; it keeps the selection when the collections cannot be read for now.
                if self.fix_choice() {
                    let name = self.settings.active_view.clone().unwrap_or_default();
                    self.push_error(match reason {
                        Unusable::NeedsKey => t!("view.needs_key", name = name),
                        Unusable::Unsupported(conditions) => t!(
                            "view.collection_unsupported",
                            name = name,
                            conditions = conditions
                        ),
                        Unusable::Gone => t!("view.collection_gone", name = name),
                    });
                }
                // Ask the worker for new appids only when the collection changed (fetching only missing or expired cache entries).
                let refresh = self.settings.collection != before;
                self.rebuild_all(refresh);
                true
            }
        }
    }

    /// Why the chosen collection cannot be used; only means something when it cannot.
    pub(super) fn unusable_reason(&self, choice: &CollectionChoice) -> Unusable {
        if self.only_lacks_key(choice) {
            return Unusable::NeedsKey;
        }
        let filter = self
            .cols()
            .iter()
            .find(|c| matches!(choice, CollectionChoice::One(id) if &c.id == id))
            .and_then(|c| c.filter.as_ref());
        match filter {
            Some(f) => Unusable::Unsupported(f.unsupported_text()),
            None => Unusable::Gone,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::{add_collection, app, col, refreshed};
    use crate::app::action::Action;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::{CollectionChoice, View, ViewAction};
    use crate::state::{Reason, Source};
    use crate::steam::collections::{Unsupported, parse_filter_spec};

    fn view(name: &str, collection: &str) -> View {
        View {
            name: name.into(),
            collection: CollectionChoice::One(collection.into()),
            ..View::default()
        }
    }

    fn errors(app: &super::App) -> Vec<String> {
        app.errors.lines()
    }

    #[test]
    fn switching_view_rebuilds_rows_and_saves() {
        let (mut app, jobs, _ev) = app();
        let mut cols = app.cols().to_vec();
        cols.push(col("uc-b", &[3], false));
        app.collections = Source::Ready(cols);
        app.settings.views = vec![view("A", "uc-b")];
        app.act(Action::View {
            action: ViewAction::Switch("A".into()),
        });
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-b".into())
        );
        assert_eq!(app.settings.active_view.as_deref(), Some("A"));
        assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [3]);
        assert_eq!(refreshed(&jobs), [vec![3]]);
        assert!(app.settings_dirty.is_some(), "saves");
    }

    /// The games shown can only become fewer: there is nothing new to fetch.
    #[test]
    fn switching_between_views_of_one_collection_fetches_nothing() {
        let (mut app, jobs, _ev) = app();
        let mut filtered = view("B", "uc-a");
        filtered.filter.unplayed_only = true;
        app.settings.views = vec![view("A", "uc-a"), filtered];
        for (name, asked) in [("A", vec![vec![1, 2]]), ("B", vec![]), ("A", vec![])] {
            app.act(Action::View {
                action: ViewAction::Switch(name.into()),
            });
            assert_eq!(app.settings.active_view.as_deref(), Some(name));
            assert_eq!(refreshed(&jobs), asked, "{name}");
        }
    }

    #[test]
    fn view_with_deleted_collection_falls_back_without_rewriting_view() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.views = vec![view("A", "uc-gone")];
            app.act(Action::View {
                action: ViewAction::Switch("A".into()),
            });
            assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
            assert_eq!(
                app.settings.views[0],
                view("A", "uc-gone"),
                "the view is not rewritten"
            );
            assert!(
                errors(&app)
                    .iter()
                    .any(|l| l.contains("檢視「A」") && l.contains("所有收藏")), // cjk-ok: zh-TW wording
                "{:?}",
                errors(&app)
            );
            assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [1, 2]);
        });
    }

    #[test]
    fn view_needing_missing_key_says_so() {
        with_lang(Lang::ZhTw, || {
            // The whole library and dynamic collections need an API key to get the owned games.
            for collection in [
                CollectionChoice::Library,
                CollectionChoice::One("uc-d".into()),
            ] {
                let (mut app, _jobs, _ev) = app();
                app.key = Source::Unavailable(Reason::NoKey);
                app.settings.views = vec![View {
                    collection: collection.clone(),
                    ..view("A", "")
                }];
                app.settings.collection = CollectionChoice::One("uc-a".into());
                app.act(Action::View {
                    action: ViewAction::Switch("A".into()),
                });
                assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
                assert_eq!(
                    app.settings.views[0].collection, collection,
                    "the view is not rewritten"
                );
                let lines = errors(&app);
                assert_eq!(lines.len(), 1, "{lines:?}");
                assert!(
                    lines[0].contains("檢視「A」") && lines[0].contains("需要 API key"), // cjk-ok: zh-TW wording
                    "{lines:?}"
                );
                assert!(!lines[0].contains("不存在"), "{lines:?}"); // cjk-ok: zh-TW wording
            }
        });
    }

    /// The collection is still there, only with conditions that cannot be evaluated; it must not be called "no longer exists".
    #[test]
    fn view_with_unsupported_collection_says_which_condition() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let spec = serde_json::json!({
                "nFormatVersion": 2,
                "filterGroups": [{"rgOptions": []}, {"rgOptions": []}, {"rgOptions": [3]}]
            });
            let mut vr = col("uc-v", &[], false);
            vr.filter = Some(parse_filter_spec(&spec));
            let what = vr.filter.as_ref().unwrap().unsupported_text();
            add_collection(&mut app, vr);
            app.settings.views = vec![view("A", "uc-v")];
            app.act(Action::View {
                action: ViewAction::Switch("A".into()),
            });
            assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
            assert_eq!(
                errors(&app),
                [format!(
                    "檢視「A」選的收藏含不支援的條件（{what}）；改顯示所有收藏（檢視本身不變）" // cjk-ok: zh-TW wording
                )]
            );
        });
    }

    #[test]
    fn unread_collections_keep_view_choice() {
        let (mut app, _jobs, _ev) = app();
        // The collections cannot be read for now: whether the collection exists is unknown, so neither the selection nor the view is rewritten.
        app.collections = Source::failed("locked");
        app.settings.views = vec![view("A", "uc-gone")];
        app.act(Action::View {
            action: ViewAction::Switch("A".into()),
        });
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-gone".into())
        );
        assert_eq!(app.settings.views[0], view("A", "uc-gone"));
        assert!(errors(&app).is_empty(), "{:?}", errors(&app));
    }

    #[test]
    fn bad_view_action_shows_error_and_changes_nothing() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let result = app.act(Action::View {
                action: ViewAction::SaveAs("  ".into()),
            });
            assert!(!result.ok);
            assert!(app.settings.views.is_empty());
            assert!(app.settings_dirty.is_none());
            assert!(errors(&app).iter().any(|l| l.contains("檢視名稱不能空白"))); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn saving_view_marks_dirty_without_rebuild() {
        let (mut app, jobs, _ev) = app();
        let mut save = || {
            let action = ViewAction::SaveAs("A".into());
            app.act(Action::View { action }).ok
        };
        assert!(save());
        assert!(!save(), "duplicate name");
        assert_eq!(app.settings.views.len(), 1);
        assert!(app.settings_dirty.is_some());
        assert!(
            refreshed(&jobs).is_empty(),
            "the state did not change, so no rebuild"
        );
    }

    #[test]
    fn unusable_collections_are_explained_in_both_languages() {
        let mut unsupported = col("uc-v", &[], false);
        unsupported.filter = Some(crate::steam::collections::DynamicFilter {
            unsupported: vec![Unsupported::NoVersion, Unsupported::NoGroups],
            ..Default::default()
        });
        for (lang, want) in [
            (
                Lang::En,
                [
                    "The collection in the view “A” needs an API key, which is not set yet. \
                     Showing all collections instead (the view itself is unchanged)",
                    "The collection in the view “A” has unsupported conditions \
                     (filterSpec without a format version, filterSpec without filterGroups). \
                     Showing all collections instead (the view itself is unchanged)",
                    "The collection in the view “A” no longer exists. \
                     Showing all collections instead (the view itself is unchanged)",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "檢視「A」選的收藏需要 API key，請先設定；改顯示所有收藏（檢視本身不變）", // cjk-ok: zh-TW wording
                    "檢視「A」選的收藏含不支援的條件（filterSpec 沒有格式版本、filterSpec 沒有 filterGroups）；改顯示所有收藏（檢視本身不變）", // cjk-ok: zh-TW wording
                    "檢視「A」選的收藏已不存在；改顯示所有收藏（檢視本身不變）", // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            with_lang(lang, || {
                for (id, want) in ["uc-d", "uc-v", "uc-gone"].into_iter().zip(want) {
                    let (mut app, _jobs, _ev) = app();
                    add_collection(&mut app, unsupported.clone());
                    if id == "uc-d" {
                        app.key = Source::Unavailable(Reason::NoKey);
                    }
                    app.settings.views = vec![view("A", id)];
                    app.act(Action::View {
                        action: ViewAction::Switch("A".into()),
                    });
                    assert_eq!(errors(&app), [want]);
                }
            });
        }
    }
}
