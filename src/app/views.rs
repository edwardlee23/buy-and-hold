//! 檢視的切換與管理：把「檢視」選單的動作套用到 App。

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
    /// 執行檢視動作；狀態有變時重建清單（只補沒有或過期的快取）。
    /// 檢視選的收藏已不存在、含不支援的條件，或沒有它需要的 API key 時，退回「所有收藏」
    /// 並說明原因，但不改寫檢視本身。動作被拒絕（例如名稱重複）時回傳 false。
    pub(super) fn apply_view(&mut self, action: ViewAction) -> bool {
        let before = self.settings.collection.clone();
        match self.settings.view_action(action) {
            Err(msg) => {
                self.push_error(msg);
                false
            }
            Ok(changed) => {
                self.mark_dirty();
                if !changed {
                    return true;
                }
                let reason = self.unusable_reason(&self.settings.collection);
                // fix_choice 只改目前狀態；收藏暫時讀不到時它不動選擇。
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
                // 收藏變了才請 worker 補新的 appid（只抓沒有或過期的快取）。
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
        app.settings.views = vec![view("甲", "uc-b")];
        app.act(Action::View {
            action: ViewAction::Switch("甲".into()),
        });
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-b".into())
        );
        assert_eq!(app.settings.active_view.as_deref(), Some("甲"));
        assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [3]);
        assert_eq!(refreshed(&jobs), [vec![3]]);
        assert!(app.settings_dirty.is_some(), "要存檔");
    }

    #[test]
    fn view_with_deleted_collection_falls_back_without_rewriting_view() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.views = vec![view("甲", "uc-gone")];
            app.act(Action::View {
                action: ViewAction::Switch("甲".into()),
            });
            assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
            assert_eq!(app.settings.views[0], view("甲", "uc-gone"), "檢視不改寫");
            assert!(
                errors(&app)
                    .iter()
                    .any(|l| l.contains("檢視「甲」") && l.contains("所有收藏")),
                "{:?}",
                errors(&app)
            );
            assert_eq!(app.rows.iter().map(|r| r.appid).collect::<Vec<_>>(), [1, 2]);
        });
    }

    #[test]
    fn view_needing_missing_key_says_so() {
        with_lang(Lang::ZhTw, || {
            // 整個收藏庫與動態收藏都要有 API key 才拿得到擁有清單。
            for collection in [
                CollectionChoice::Library,
                CollectionChoice::One("uc-d".into()),
            ] {
                let (mut app, _jobs, _ev) = app();
                app.key = Source::Unavailable(Reason::NoKey);
                app.settings.views = vec![View {
                    collection: collection.clone(),
                    ..view("甲", "")
                }];
                app.settings.collection = CollectionChoice::One("uc-a".into());
                app.act(Action::View {
                    action: ViewAction::Switch("甲".into()),
                });
                assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
                assert_eq!(app.settings.views[0].collection, collection, "檢視不改寫");
                let lines = errors(&app);
                assert_eq!(lines.len(), 1, "{lines:?}");
                assert!(
                    lines[0].contains("檢視「甲」") && lines[0].contains("需要 API key"),
                    "{lines:?}"
                );
                assert!(!lines[0].contains("不存在"), "{lines:?}");
            }
        });
    }

    /// 收藏還在，只是含有算不出來的條件，不能說成「已不存在」。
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
            app.settings.views = vec![view("甲", "uc-v")];
            app.act(Action::View {
                action: ViewAction::Switch("甲".into()),
            });
            assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
            assert_eq!(
                errors(&app),
                [format!(
                    "檢視「甲」選的收藏含不支援的條件（{what}）；改顯示所有收藏（檢視本身不變）"
                )]
            );
        });
    }

    #[test]
    fn unread_collections_keep_view_choice() {
        let (mut app, _jobs, _ev) = app();
        // 收藏暫時讀不到：不知道收藏在不在，不改寫選擇，也不改寫檢視。
        app.collections = Source::failed("被鎖住");
        app.settings.views = vec![view("甲", "uc-gone")];
        app.act(Action::View {
            action: ViewAction::Switch("甲".into()),
        });
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-gone".into())
        );
        assert_eq!(app.settings.views[0], view("甲", "uc-gone"));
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
            assert!(errors(&app).iter().any(|l| l.contains("檢視名稱不能空白")));
        });
    }

    #[test]
    fn saving_view_marks_dirty_without_rebuild() {
        let (mut app, jobs, _ev) = app();
        let mut save = || {
            let action = ViewAction::SaveAs("甲".into());
            app.act(Action::View { action }).ok
        };
        assert!(save());
        assert!(!save(), "名稱重複");
        assert_eq!(app.settings.views.len(), 1);
        assert!(app.settings_dirty.is_some());
        assert!(refreshed(&jobs).is_empty(), "狀態沒變，不重建");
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
                    "檢視「A」選的收藏需要 API key，請先設定；改顯示所有收藏（檢視本身不變）",
                    "檢視「A」選的收藏含不支援的條件（filterSpec 沒有格式版本、filterSpec 沒有 filterGroups）；改顯示所有收藏（檢視本身不變）",
                    "檢視「A」選的收藏已不存在；改顯示所有收藏（檢視本身不變）",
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
