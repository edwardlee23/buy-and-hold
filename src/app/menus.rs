//! Contents of the toolbar menus: the view title, the collection menu, the tag options and the counts.

use serde::Serialize;

use crate::i18n::join;
use crate::model::{Filter, Tag, cmp_tags};
use crate::settings::{CollectionChoice, Settings};
use crate::steam::collections::{Collection, Known, MissingData};
use crate::steam::paths::Account;
use crate::t;
use crate::tag_names::TagNames;

/// Text of the "views" drop-down: the current view's name, with "(modified)" when the state differs from the saved one.
pub fn view_title(s: &Settings) -> String {
    match s.active() {
        None => t!("view.title_unsaved"),
        Some(v) if s.view_modified() => t!("view.title_modified", name = v.name),
        Some(v) => t!("view.title", name = v.name),
    }
}

/// Data the collection menu needs.
pub struct CollectionView<'a> {
    pub collections: &'a [Collection],
    /// The owned games were fetched, or there is a key and they are still being fetched, so "whole library" can be selected; false when fetching failed or there is no key.
    pub library_available: bool,
    /// "Wishlist" in the collection menu: None means no account (not shown); Err is the reason it cannot be selected (tooltip).
    pub wishlist: Option<Result<(), String>>,
    /// The local data the dynamic collection conditions need was read (or is still being read).
    pub known: Known<'a>,
}

/// One item of the collection menu; reason is why it cannot be selected, None when it can.
#[derive(Debug, PartialEq, Serialize)]
pub struct CollectionEntry {
    pub choice: CollectionChoice,
    pub label: String,
    pub reason: Option<String>,
}

/// The collection menu: all collections, each collection (dynamic ones too), the whole library, the wishlist.
pub fn collection_entries(view: &CollectionView) -> Vec<CollectionEntry> {
    let entry = |choice, label: String, reason| CollectionEntry {
        choice,
        label,
        reason,
    };
    let mut out = vec![entry(
        CollectionChoice::AllCollections,
        t!("collection.all"),
        None,
    )];
    for c in view.collections {
        let (label, reason) = if c.is_dynamic() {
            dynamic_entry(c, view.library_available, view.known)
        } else {
            (c.name.clone(), None)
        };
        out.push(entry(CollectionChoice::One(c.id.clone()), label, reason));
    }
    if view.library_available {
        out.push(entry(
            CollectionChoice::Library,
            t!("collection.library"),
            None,
        ));
    }
    match &view.wishlist {
        Some(Ok(())) => out.push(entry(
            CollectionChoice::Wishlist,
            t!("collection.wishlist"),
            None,
        )),
        Some(Err(why)) => out.push(entry(
            CollectionChoice::Wishlist,
            t!("collection.wishlist_unavailable"),
            Some(why.clone()),
        )),
        None => {}
    }
    out
}

/// Text of the tag filter drop-down: "all" without conditions, else the names of the selected and excluded tags.
pub fn tag_filter_text(f: &Filter, names: &TagNames) -> String {
    let list = |ids: &[u32]| {
        let names: Vec<String> = ids.iter().map(|&id| names.name(id)).collect();
        join(&names)
    };
    let (tags, excluded) = (list(&f.tag_ids), list(&f.tag_excluded));
    let all = f.tags_all && f.tag_ids.len() > 1;
    match (f.tag_ids.is_empty(), f.tag_excluded.is_empty()) {
        (true, true) => t!("tag_filter.none"),
        (true, false) => t!("tag_filter.excluded", excluded = excluded),
        (false, true) if all => t!("tag_filter.all", tags = tags),
        (false, true) => t!("tag_filter.any", tags = tags),
        (false, false) if all => {
            t!("tag_filter.all_excluded", tags = tags, excluded = excluded)
        }
        (false, false) => t!("tag_filter.any_excluded", tags = tags, excluded = excluded),
    }
}

/// The same for the filter by the user's own tags.
pub fn my_tag_filter_text(f: &Filter) -> String {
    let (tags, excluded) = (join(&f.my_tags), join(&f.my_tags_excluded));
    let all = f.my_tags_all && f.my_tags.len() > 1;
    match (f.my_tags.is_empty(), f.my_tags_excluded.is_empty()) {
        (true, true) => t!("my_tag_filter.none"),
        (true, false) => t!("my_tag_filter.excluded", excluded = excluded),
        (false, true) if all => t!("my_tag_filter.all", tags = tags),
        (false, true) => t!("my_tag_filter.any", tags = tags),
        (false, false) if all => {
            t!(
                "my_tag_filter.all_excluded",
                tags = tags,
                excluded = excluded
            )
        }
        (false, false) => t!(
            "my_tag_filter.any_excluded",
            tags = tags,
            excluded = excluded
        ),
    }
}

/// Options of the tag drop-down: the tags of the current list, plus selected or excluded ones the current list lacks (so they can be unselected),
/// sorted by name, then by ID for equal names.
pub fn tag_options(all_tags: &[Tag], selected: &[u32], names: &TagNames) -> Vec<Tag> {
    let mut tags: Vec<Tag> = all_tags.to_vec();
    let missing: Vec<u32> = selected
        .iter()
        .copied()
        .filter(|id| !all_tags.iter().any(|t| t.id == *id))
        .collect();
    tags.extend(names.tags(&missing));
    tags.sort_by(cmp_tags);
    tags.dedup_by_key(|t| t.id);
    tags
}

pub fn account_label(a: &Account) -> String {
    if a.persona_name.is_empty() {
        a.account_id.to_string()
    } else {
        a.persona_name.clone()
    }
}

/// The set actually shown: "whole library" and dynamic collections need the owned games, and dynamic conditions may also need
/// appinfo or install data; until it is fetched (or when fetching failed) all collections show, but the setting stays and the next start tries again.
pub fn effective_choice(
    choice: &CollectionChoice,
    library_available: bool,
    known: Known,
    collections: &[Collection],
) -> CollectionChoice {
    let (needs_library, missing) = match choice {
        CollectionChoice::Library => (true, false),
        CollectionChoice::One(id) => collections
            .iter()
            .find(|c| &c.id == id)
            .and_then(|c| c.filter.as_ref())
            // While still waiting for a friend's library, do not fall back; the table shows "loading".
            .map_or((false, false), |f| {
                let m = f.missing_data(known);
                (true, m.is_some() && m != Some(MissingData::FriendsLoading))
            }),
        CollectionChoice::AllCollections => (false, false),
        // Whether the wishlist can show is decided by the caller (see wishlist_shown); reaching here means not yet, so show all collections.
        CollectionChoice::Wishlist => (false, true),
    };
    if (needs_library && !library_available) || missing {
        CollectionChoice::AllCollections
    } else {
        choice.clone()
    }
}

/// The selection the drop-down shows: the wishlist when it is selected and selectable, else the same as effective_choice.
pub fn shown_choice(choice: &CollectionChoice, view: &CollectionView) -> CollectionChoice {
    match (choice, &view.wishlist) {
        (CollectionChoice::Wishlist, Some(Ok(()))) => CollectionChoice::Wishlist,
        _ => effective_choice(choice, view.library_available, view.known, view.collections),
    }
}

/// Label of a dynamic collection in the drop-down, and why it cannot be selected (tooltip); the reason is None when it can.
pub fn dynamic_entry(
    c: &Collection,
    library_available: bool,
    known: Known,
) -> (String, Option<String>) {
    let unsupported = c.filter.as_ref().filter(|f| !f.is_supported());
    let missing = c.filter.as_ref().and_then(|f| f.missing_data(known));
    // Friends' libraries are fetched only with the owned games (a key): without the owned games, say that they are missing.
    let loading = missing == Some(MissingData::FriendsLoading);
    if let Some(f) = unsupported {
        (
            t!("collection.dynamic_unsupported", name = c.name),
            Some(t!(
                "collection.unsupported_conditions",
                conditions = f.unsupported_text()
            )),
        )
    } else if let Some(m) = missing.filter(|_| library_available || !loading) {
        (
            t!(
                "collection.dynamic_missing",
                name = c.name,
                missing = m.label()
            ),
            Some(m.reason()),
        )
    } else if !library_available {
        (
            t!("collection.dynamic_needs_owned", name = c.name),
            Some(t!("collection.owned_needed")),
        )
    } else {
        (t!("collection.dynamic", name = c.name), None)
    }
}

/// Count of the current list: how many games show after the toolbar filters, and how many the list has (comparable with the number next to the Steam collection title).
pub fn count_text(shown: usize, total: usize) -> String {
    if shown == total {
        t!("games.all", count = total)
    } else {
        t!("games.shown", shown = shown, count = total)
    }
}

/// Label of the selection. `loading`: the collections are being read; until then, and when they
/// could not be read, the name of a single one is not known.
pub fn choice_label(
    choice: &CollectionChoice,
    collections: &[Collection],
    loading: bool,
) -> String {
    match choice {
        CollectionChoice::AllCollections => t!("collection.all"),
        CollectionChoice::Library => t!("collection.library"),
        CollectionChoice::Wishlist => t!("collection.wishlist"),
        CollectionChoice::One(id) => match collections.iter().find(|c| &c.id == id) {
            Some(c) => c.name.clone(),
            None if loading => t!("collection.selected_loading"),
            None => t!("collection.selected_not_read"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::ViewAction;
    use crate::steam::collections::parse_filter_spec;

    fn names() -> TagNames {
        TagNames::new(
            &[
                (19, "動作".into()),   // cjk-ok: zh-TW sample tag
                (21, "冒險".into()),   // cjk-ok: zh-TW sample tag
                (1664, "解謎".into()), // cjk-ok: zh-TW sample tag
            ],
            &[(1755, "Space".into())],
        )
    }

    #[test]
    fn wishlist_shown_only_when_available() {
        with_lang(Lang::ZhTw, || {
            let view = |wishlist| CollectionView {
                collections: &[],
                library_available: false,
                wishlist,
                known: Known::ALL,
            };
            let w = CollectionChoice::Wishlist;
            assert_eq!(shown_choice(&w, &view(Some(Ok(())))), w);
            assert_eq!(
                shown_choice(&w, &view(Some(Err("不公開".into())))), // cjk-ok: zh-TW wording
                CollectionChoice::AllCollections,
                "shows all collections for now when it cannot be fetched"
            );
            assert_eq!(
                shown_choice(&w, &view(None)),
                CollectionChoice::AllCollections
            );
            assert_eq!(choice_label(&w, &[], false), "願望清單"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn view_title_shows_name_and_modified() {
        with_lang(Lang::ZhTw, || {
            let mut s = Settings::default();
            assert_eq!(view_title(&s), "檢視：（未儲存）"); // cjk-ok: zh-TW wording
            s.view_action(ViewAction::SaveAs("短的單人".into())) // cjk-ok: zh-TW wording
                .unwrap();
            assert_eq!(view_title(&s), "檢視：短的單人"); // cjk-ok: zh-TW wording
            s.filter.unplayed_only = true;
            assert_eq!(view_title(&s), "檢視：短的單人（已修改）"); // cjk-ok: zh-TW wording
            s.view_action(ViewAction::Delete).unwrap();
            assert_eq!(view_title(&s), "檢視：（未儲存）"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn tag_filter_text_shows_names() {
        with_lang(Lang::ZhTw, || {
            let text = |tag_ids: &[u32], tags_all, tag_excluded: &[u32]| {
                let f = Filter {
                    tag_ids: tag_ids.to_vec(),
                    tags_all,
                    tag_excluded: tag_excluded.to_vec(),
                    ..Filter::default()
                };
                tag_filter_text(&f, &names())
            };
            assert_eq!(text(&[], false, &[]), "標籤：全部"); // cjk-ok: zh-TW wording
            assert_eq!(text(&[], true, &[]), "標籤：全部"); // cjk-ok: zh-TW wording
            assert_eq!(
                text(&[1664, 1755, 7], false, &[]),
                "標籤：解謎、Space、標籤 #7" // cjk-ok: zh-TW wording
            );
            assert_eq!(text(&[1664, 1755], true, &[]), "標籤：同時有解謎、Space"); // cjk-ok: zh-TW wording
            assert_eq!(
                text(&[1664], true, &[]),
                "標籤：解謎", // cjk-ok: zh-TW wording
                "no difference with only one"
            );
            assert_eq!(text(&[], false, &[1664, 7]), "標籤：排除解謎、標籤 #7"); // cjk-ok: zh-TW wording
            assert_eq!(
                text(&[1664, 1755], true, &[7]),
                "標籤：同時有解謎、Space；排除標籤 #7" // cjk-ok: zh-TW wording
            );
        });
    }

    #[test]
    fn tag_options_sorted_by_name_and_keep_selected() {
        let n = names();
        let all = n.tags(&[1664, 19]);
        // Selected 21 (Adventure) that the current list lacks must be listed too; 19, already in the list, is not repeated.
        let got = tag_options(&all, &[21, 19], &n);
        let ids: Vec<u32> = got.iter().map(|t| t.id).collect();
        let mut sorted = got.clone();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(got, sorted, "sorted by name");
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&21));
    }

    #[test]
    fn tag_options_ignore_case() {
        let named = [(1, "Zombies"), (2, "eSports"), (3, "Action")];
        let names = TagNames::new(&[], &named.map(|(id, name)| (id, name.into())));
        let got = tag_options(&names.tags(&[1, 2]), &[3], &names);
        assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), [3, 2, 1]);
    }

    fn collection(id: &str, filter: Option<serde_json::Value>) -> Collection {
        Collection {
            id: id.into(),
            name: format!("Name {id}"),
            apps: Vec::new(),
            removed: Vec::new(),
            filter: filter.as_ref().map(parse_filter_spec),
        }
    }

    fn spec(groups: serde_json::Value) -> Option<serde_json::Value> {
        Some(serde_json::json!({"nFormatVersion": 2, "strSearchText": "", "filterGroups": groups}))
    }

    #[test]
    fn library_without_data_shows_all_collections() {
        let one = CollectionChoice::One("uc-a".into());
        let cols = [collection("uc-a", None)];
        assert_eq!(
            effective_choice(&CollectionChoice::Library, false, Known::ALL, &cols),
            CollectionChoice::AllCollections
        );
        assert_eq!(
            effective_choice(&CollectionChoice::Library, true, Known::ALL, &cols),
            CollectionChoice::Library
        );
        assert_eq!(effective_choice(&one, false, Known::ALL, &cols), one);
        assert_eq!(
            effective_choice(&CollectionChoice::AllCollections, true, Known::ALL, &cols),
            CollectionChoice::AllCollections
        );
    }

    #[test]
    fn collection_menu_lists_available_choices_and_reasons() {
        with_lang(Lang::ZhTw, || {
            let cols = [
                collection("uc-a", None),
                collection("uc-d", spec(serde_json::json!([]))),
            ];
            let view = |library_available, wishlist| CollectionView {
                collections: &cols,
                library_available,
                wishlist,
                known: Known::ALL,
            };
            let list = |v: CollectionView| -> Vec<(String, bool)> {
                collection_entries(&v)
                    .into_iter()
                    .map(|e| (e.label, e.reason.is_none()))
                    .collect()
            };
            let own = |items: &[(&str, bool)]| -> Vec<(String, bool)> {
                items.iter().map(|(l, ok)| (l.to_string(), *ok)).collect()
            };
            assert_eq!(
                list(view(true, Some(Ok(())))),
                own(&[
                    ("所有收藏", true), // cjk-ok: zh-TW wording
                    ("Name uc-a", true),
                    ("Name uc-d（動態）", true), // cjk-ok: zh-TW wording
                    ("整個收藏庫", true),        // cjk-ok: zh-TW wording
                    ("願望清單", true),          // cjk-ok: zh-TW wording
                ])
            );
            assert_eq!(
                list(view(false, Some(Err("不公開".into())))), // cjk-ok: zh-TW wording
                own(&[
                    ("所有收藏", true), // cjk-ok: zh-TW wording
                    ("Name uc-a", true),
                    ("Name uc-d（動態，需要擁有清單）", false), // cjk-ok: zh-TW wording
                    ("願望清單（無法取得）", false),            // cjk-ok: zh-TW wording
                ])
            );
            assert_eq!(
                list(view(false, None)).len(),
                3,
                "no wishlist without an account"
            );
        });
    }

    #[test]
    fn dynamic_without_owned_list_shows_all_collections() {
        let cols = [collection(
            "uc-d",
            spec(
                serde_json::json!([{"rgOptions": [], "bAcceptUnion": true}, {"rgOptions": [4], "bAcceptUnion": false}]),
            ),
        )];
        let d = CollectionChoice::One("uc-d".into());
        assert_eq!(
            effective_choice(&d, false, Known::ALL, &cols),
            CollectionChoice::AllCollections
        );
        assert_eq!(effective_choice(&d, true, Known::ALL, &cols), d);
    }

    #[test]
    fn dynamic_entry_labels_support_and_reason() {
        with_lang(Lang::ZhTw, || {
            let ok = collection(
                "uc-d",
                spec(
                    serde_json::json!([{"rgOptions": [], "bAcceptUnion": true}, {"rgOptions": [4], "bAcceptUnion": false}]),
                ),
            );
            let (label, why) = dynamic_entry(&ok, true, Known::ALL);
            assert_eq!(label, "Name uc-d（動態）"); // cjk-ok: zh-TW wording
            assert_eq!(why, None);
            let (label, why) = dynamic_entry(&ok, false, Known::ALL);
            assert_eq!(label, "Name uc-d（動態，需要擁有清單）"); // cjk-ok: zh-TW wording
            assert!(why.unwrap().contains("API key"));

            let tags = collection(
                "uc-t",
                spec(
                    serde_json::json!([{"rgOptions": [], "bAcceptUnion": true}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [7], "bAcceptUnion": false}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [19], "bAcceptUnion": true}, {"rgOptions": [4000], "bAcceptUnion": false}]),
                ),
            );
            let (label, why) = dynamic_entry(&tags, true, Known::ALL);
            assert_eq!(label, "Name uc-t（動態，含不支援的條件）"); // cjk-ok: zh-TW wording
            assert_eq!(why.as_deref(), Some("不支援的條件：訂閱服務")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn friend_dynamic_entry_shows_wait_or_reason() {
        with_lang(Lang::ZhTw, || {
            use crate::state::Source;
            use crate::steam::collections::{FriendLibraries, FriendLibrary};
            // An invented friend accountid (not a real account).
            let c = collection(
                "uc-f",
                spec(
                    serde_json::json!([{"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": [111, 222], "bAcceptUnion": true}]),
                ),
            );
            let known = |friends| Known {
                friends,
                ..Known::ALL
            };
            let none = FriendLibraries::new();
            let (label, why) = dynamic_entry(&c, true, known(&none));
            assert_eq!(label, "Name uc-f（動態，等待好友的遊戲庫…）"); // cjk-ok: zh-TW wording
            assert!(why.unwrap().contains("抓取中")); // cjk-ok: zh-TW wording
            // Without the owned games (no key) nothing is fetched: say the owned games are missing instead of waiting forever.
            let (label, _) = dynamic_entry(&c, false, known(&none));
            assert_eq!(label, "Name uc-f（動態，需要擁有清單）"); // cjk-ok: zh-TW wording
            let private: FriendLibraries = [
                (111, Source::Ready(FriendLibrary::Owned([1].into()))),
                (222, Source::Ready(FriendLibrary::Private)),
            ]
            .into();
            let (label, why) = dynamic_entry(&c, true, known(&private));
            assert_eq!(label, "Name uc-f（動態，好友的遊戲庫未公開）"); // cjk-ok: zh-TW wording
            assert!(why.unwrap().contains("不是公開的")); // cjk-ok: zh-TW wording
            let failed: FriendLibraries = [(111, Source::failed("timed out"))].into();
            let (label, _) = dynamic_entry(&c, true, known(&failed));
            assert_eq!(label, "Name uc-f（動態，好友的遊戲庫抓取失敗）"); // cjk-ok: zh-TW wording
            let both: FriendLibraries = [
                (111, Source::Ready(FriendLibrary::Owned([1].into()))),
                (222, Source::Ready(FriendLibrary::Owned([].into()))),
            ]
            .into();
            assert_eq!(
                dynamic_entry(&c, true, known(&both)),
                ("Name uc-f（動態）".to_string(), None) // cjk-ok: zh-TW wording
            );
            // Selected while fetching: do not fall back to all collections (the table shows loading); fall back only when private.
            let cols = [c];
            let f = CollectionChoice::One("uc-f".into());
            assert_eq!(effective_choice(&f, true, known(&none), &cols), f);
            assert_eq!(
                effective_choice(&f, true, known(&private), &cols),
                CollectionChoice::AllCollections
            );
        });
    }

    #[test]
    fn count_text_shows_filtered_and_total() {
        with_lang(Lang::ZhTw, || {
            assert_eq!(count_text(12, 12), "共 12 款"); // cjk-ok: zh-TW wording
            assert_eq!(count_text(3, 12), "顯示 3 款／共 12 款"); // cjk-ok: zh-TW wording
            assert_eq!(count_text(0, 0), "共 0 款"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn installed_dynamic_needs_install_data() {
        with_lang(Lang::ZhTw, || {
            let c = collection(
                "uc-i",
                spec(serde_json::json!([{"rgOptions": []}, {"rgOptions": [1]}])),
            );
            let no_install = Known {
                installed: false,
                ..Known::ALL
            };
            let (label, why) = dynamic_entry(&c, true, no_install);
            assert_eq!(label, "Name uc-i（動態，需要 Steam 的安裝資料）"); // cjk-ok: zh-TW wording
            assert!(why.unwrap().contains("libraryfolders.vdf"));
        });
    }

    fn tag_collection() -> Collection {
        collection(
            "uc-g",
            spec(
                serde_json::json!([{"rgOptions": [], "bAcceptUnion": true}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [19], "bAcceptUnion": true}]),
            ),
        )
    }

    #[test]
    fn tag_dynamic_needs_appinfo() {
        with_lang(Lang::ZhTw, || {
            let c = tag_collection();
            let (label, why) = dynamic_entry(&c, true, Known::ALL);
            assert_eq!(label, "Name uc-g（動態）"); // cjk-ok: zh-TW wording
            assert_eq!(why, None);
            let (label, why) = dynamic_entry(&c, true, Known::default());
            assert_eq!(label, "Name uc-g（動態，需要 Steam 的 appinfo 資料）"); // cjk-ok: zh-TW wording
            assert!(why.unwrap().contains("appinfo.vdf"));
            // Selected but no tag data yet: show all collections for now, keep the setting.
            let cols = [c];
            let g = CollectionChoice::One("uc-g".into());
            assert_eq!(effective_choice(&g, true, Known::ALL, &cols), g);
            assert_eq!(
                effective_choice(&g, true, Known::default(), &cols),
                CollectionChoice::AllCollections
            );
        });
    }

    #[test]
    fn titles_and_counts_in_english() {
        let mut s = Settings::default();
        assert_eq!(view_title(&s), "View: (not saved)");
        s.view_action(ViewAction::SaveAs("Short".into())).unwrap();
        assert_eq!(view_title(&s), "View: Short");
        s.filter.unplayed_only = true;
        assert_eq!(view_title(&s), "View: Short (modified)");
        assert_eq!(
            [0, 1, 2].map(|n| count_text(n, n)),
            ["0 games", "1 game", "2 games"]
        );
        assert_eq!(count_text(0, 1), "0 of 1 game");
        assert_eq!(count_text(1, 2), "1 of 2 games");
    }

    #[test]
    fn tag_filter_in_english() {
        let text = |tag_ids: &[u32], tags_all, tag_excluded: &[u32]| {
            let f = Filter {
                tag_ids: tag_ids.to_vec(),
                tags_all,
                tag_excluded: tag_excluded.to_vec(),
                ..Filter::default()
            };
            tag_filter_text(&f, &TagNames::new(&[], &[(1, "A".into()), (2, "B".into())]))
        };
        for (shown, want) in [
            (text(&[], true, &[]), "Tags: any"),
            (text(&[1, 2], false, &[]), "Tags: A, B"),
            (text(&[1, 2], true, &[]), "Tags: all of A, B"),
            (text(&[], false, &[1, 7]), "Tags: not A, Tag #7"),
            (text(&[1], true, &[2]), "Tags: A; not B"),
            (text(&[1, 2], true, &[7]), "Tags: all of A, B; not Tag #7"),
        ] {
            assert_eq!(shown, want);
        }
    }

    #[test]
    fn own_tag_filter_in_english() {
        let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        let text = |my_tags: &[&str], my_tags_all, excluded: &[&str]| {
            my_tag_filter_text(&Filter {
                my_tags: owned(my_tags),
                my_tags_all,
                my_tags_excluded: owned(excluded),
                ..Filter::default()
            })
        };
        for (shown, want) in [
            (text(&[], true, &[]), "My tags: any"),
            (text(&["A", "B"], false, &[]), "My tags: A, B"),
            (text(&["A", "B"], true, &[]), "My tags: all of A, B"),
            (text(&["A"], true, &[]), "My tags: A"),
            (text(&[], false, &["A", "C"]), "My tags: not A, C"),
            (text(&["A"], true, &["B"]), "My tags: A; not B"),
            (
                text(&["A", "B"], true, &["C"]),
                "My tags: all of A, B; not C",
            ),
        ] {
            assert_eq!(shown, want);
        }
    }

    #[test]
    fn collections_in_english() {
        let cols = [
            collection("a", None),
            collection("d", spec(serde_json::json!([]))),
            collection(
                "t",
                spec(serde_json::json!([{}, {}, {}, {}, {}, {"rgOptions": [1]}])),
            ),
        ];
        let list = |library_available, wishlist| -> Vec<(String, Option<String>)> {
            collection_entries(&CollectionView {
                collections: &cols,
                library_available,
                wishlist,
                known: Known::ALL,
            })
            .into_iter()
            .map(|e| (e.label, e.reason))
            .collect()
        };
        let all = list(true, Some(Ok(())));
        let labels: Vec<&str> = all.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "All collections",
                "Name a",
                "Name d (dynamic)",
                "Name t (dynamic, has unsupported conditions)",
                "Entire library",
                "Wishlist",
            ]
        );
        let why = all[3].1.as_deref().unwrap();
        assert!(why.starts_with("Unsupported conditions: "), "{why}");
        let some = list(false, Some(Err("why".into())));
        assert_eq!(some[2].0, "Name d (dynamic, needs the list of owned games)");
        assert!(some[2].1.as_ref().unwrap().contains("needs an API key"));
        let wishlist = ("Wishlist (unavailable)".to_string(), Some("why".into()));
        assert_eq!(some[4], wishlist);
        for (choice, label) in [
            (CollectionChoice::AllCollections, "All collections"),
            (CollectionChoice::Library, "Entire library"),
            (CollectionChoice::Wishlist, "Wishlist"),
            (CollectionChoice::One("a".into()), "Name a"),
            (
                CollectionChoice::One("gone".into()),
                "Selected collection (not read)",
            ),
        ] {
            assert_eq!(choice_label(&choice, &cols, false), label);
        }
    }
}
