//! 工具列選單的內容：檢視標題、收藏選單、標籤選項與筆數。

use serde::Serialize;

use crate::i18n::join;
use crate::model::{Filter, Tag};
use crate::settings::{CollectionChoice, Settings};
use crate::steam::collections::{Collection, Known, MissingData};
use crate::steam::paths::Account;
use crate::t;
use crate::tag_names::TagNames;

/// 「檢視」下拉框的文字：目前檢視的名稱，狀態和存檔不同時加「（已修改）」。
pub fn view_title(s: &Settings) -> String {
    match s.active() {
        None => t!("view.title_unsaved"),
        Some(v) if s.view_modified() => t!("view.title_modified", name = v.name),
        Some(v) => t!("view.title", name = v.name),
    }
}

/// 收藏選單需要的資料。
pub struct CollectionView<'a> {
    pub collections: &'a [Collection],
    /// 已取得擁有的遊戲，或有 key 且還在取得中，可選「整個收藏庫」；取得失敗或沒有 key 時為 false。
    pub library_available: bool,
    /// 收藏選單的「願望清單」：None 表示沒有帳號（不顯示）；Err 是不能選的原因（滑鼠提示）。
    pub wishlist: Option<Result<(), String>>,
    /// 已讀到（或還在讀）動態收藏條件需要的本機資料。
    pub known: Known<'a>,
}

/// 收藏選單的一項；reason 是不能選的原因，能選時為 None。
#[derive(Debug, PartialEq, Serialize)]
pub struct CollectionEntry {
    pub choice: CollectionChoice,
    pub label: String,
    pub reason: Option<String>,
}

/// 收藏選單：所有收藏、各收藏（含動態）、整個收藏庫、願望清單。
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

/// 標籤篩選下拉框的文字：沒有條件為「全部」，否則列出所選與排除的標籤名稱。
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

/// 標籤下拉選單的選項：目前清單的標籤，加上已選或已排除但目前清單沒有的（才能取消），
/// 依名稱排序，同名再依 ID。
pub fn tag_options(all_tags: &[Tag], selected: &[u32], names: &TagNames) -> Vec<Tag> {
    let mut tags: Vec<Tag> = all_tags.to_vec();
    let missing: Vec<u32> = selected
        .iter()
        .copied()
        .filter(|id| !all_tags.iter().any(|t| t.id == *id))
        .collect();
    tags.extend(names.tags(&missing));
    tags.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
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

/// 畫面上實際顯示的集合：「整個收藏庫」或動態收藏需要擁有清單，動態收藏的條件可能還需要
/// appinfo 或安裝資料；還沒取得（或取得失敗）時先顯示所有收藏，但不改設定，下次啟動仍會再試。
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
            // 還在等好友的遊戲庫時不退回，表格顯示「載入中」。
            .map_or((false, false), |f| {
                let m = f.missing_data(known);
                (true, m.is_some() && m != Some(MissingData::FriendsLoading))
            }),
        CollectionChoice::AllCollections => (false, false),
        // 願望清單能不能顯示由呼叫端判斷（見 wishlist_shown）；到這裡表示還沒有，先顯示所有收藏。
        CollectionChoice::Wishlist => (false, true),
    };
    if (needs_library && !library_available) || missing {
        CollectionChoice::AllCollections
    } else {
        choice.clone()
    }
}

/// 下拉框顯示的選擇：選了願望清單且可選時就是它，否則同 effective_choice。
pub fn shown_choice(choice: &CollectionChoice, view: &CollectionView) -> CollectionChoice {
    match (choice, &view.wishlist) {
        (CollectionChoice::Wishlist, Some(Ok(()))) => CollectionChoice::Wishlist,
        _ => effective_choice(choice, view.library_available, view.known, view.collections),
    }
}

/// 動態收藏在下拉選單的標籤，以及不能選時的原因（滑鼠提示）；能選時原因為 None。
pub fn dynamic_entry(
    c: &Collection,
    library_available: bool,
    known: Known,
) -> (String, Option<String>) {
    let unsupported = c
        .filter
        .as_ref()
        .map(|f| f.unsupported.as_slice())
        .unwrap_or_default();
    let missing = c.filter.as_ref().and_then(|f| f.missing_data(known));
    // 好友的遊戲庫要有擁有清單（有 key）才會去抓：沒有擁有清單時先說明缺擁有清單。
    let loading = missing == Some(MissingData::FriendsLoading);
    if !unsupported.is_empty() {
        (
            t!("collection.dynamic_unsupported", name = c.name),
            Some(t!(
                "collection.unsupported_conditions",
                conditions = join(unsupported)
            )),
        )
    } else if let Some(m) = missing.filter(|_| library_available || !loading) {
        (
            t!(
                "collection.dynamic_missing",
                name = c.name,
                missing = m.label()
            ),
            Some(m.reason().to_string()),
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

/// 目前清單的筆數：經工具列篩選後顯示幾款、清單共幾款（可和 Steam 收藏標題旁的數字比對）。
pub fn count_text(shown: usize, total: usize) -> String {
    if shown == total {
        t!("games.all", count = total)
    } else {
        t!("games.shown", shown = shown, count = total)
    }
}

pub fn choice_label(choice: &CollectionChoice, collections: &[Collection]) -> String {
    match choice {
        CollectionChoice::AllCollections => t!("collection.all"),
        CollectionChoice::Library => t!("collection.library"),
        CollectionChoice::Wishlist => t!("collection.wishlist"),
        CollectionChoice::One(id) => collections
            .iter()
            .find(|c| &c.id == id)
            .map_or_else(|| id.clone(), |c| c.name.clone()),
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
                (19, "動作".into()),
                (21, "冒險".into()),
                (1664, "解謎".into()),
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
                shown_choice(&w, &view(Some(Err("不公開".into())))),
                CollectionChoice::AllCollections,
                "取不到時暫時顯示所有收藏"
            );
            assert_eq!(
                shown_choice(&w, &view(None)),
                CollectionChoice::AllCollections
            );
            assert_eq!(choice_label(&w, &[]), "願望清單");
        });
    }

    #[test]
    fn view_title_shows_name_and_modified() {
        with_lang(Lang::ZhTw, || {
            let mut s = Settings::default();
            assert_eq!(view_title(&s), "檢視：（未儲存）");
            s.view_action(ViewAction::SaveAs("短的單人".into()))
                .unwrap();
            assert_eq!(view_title(&s), "檢視：短的單人");
            s.filter.unplayed_only = true;
            assert_eq!(view_title(&s), "檢視：短的單人（已修改）");
            s.view_action(ViewAction::Delete).unwrap();
            assert_eq!(view_title(&s), "檢視：（未儲存）");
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
            assert_eq!(text(&[], false, &[]), "標籤：全部");
            assert_eq!(text(&[], true, &[]), "標籤：全部");
            assert_eq!(
                text(&[1664, 1755, 7], false, &[]),
                "標籤：解謎、Space、標籤 #7"
            );
            assert_eq!(text(&[1664, 1755], true, &[]), "標籤：同時有解謎、Space");
            assert_eq!(text(&[1664], true, &[]), "標籤：解謎", "只有一個時沒有差別");
            assert_eq!(text(&[], false, &[1664, 7]), "標籤：排除解謎、標籤 #7");
            assert_eq!(
                text(&[1664, 1755], true, &[7]),
                "標籤：同時有解謎、Space；排除標籤 #7"
            );
        });
    }

    #[test]
    fn tag_options_sorted_by_name_and_keep_selected() {
        let n = names();
        let all = n.tags(&[1664, 19]);
        // 選了目前清單沒有的 21（冒險），也要列出；已在清單的 19 不重複。
        let got = tag_options(&all, &[21, 19], &n);
        let ids: Vec<u32> = got.iter().map(|t| t.id).collect();
        let mut sorted = got.clone();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(got, sorted, "應依名稱排序");
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&21));
    }

    fn collection(id: &str, filter: Option<serde_json::Value>) -> Collection {
        Collection {
            id: id.into(),
            name: format!("名稱{id}"),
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
                    ("所有收藏", true),
                    ("名稱uc-a", true),
                    ("名稱uc-d（動態）", true),
                    ("整個收藏庫", true),
                    ("願望清單", true),
                ])
            );
            assert_eq!(
                list(view(false, Some(Err("不公開".into())))),
                own(&[
                    ("所有收藏", true),
                    ("名稱uc-a", true),
                    ("名稱uc-d（動態，需要擁有清單）", false),
                    ("願望清單（無法取得）", false),
                ])
            );
            assert_eq!(list(view(false, None)).len(), 3, "沒有帳號時不列願望清單");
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
            assert_eq!(label, "名稱uc-d（動態）");
            assert_eq!(why, None);
            let (label, why) = dynamic_entry(&ok, false, Known::ALL);
            assert_eq!(label, "名稱uc-d（動態，需要擁有清單）");
            assert!(why.unwrap().contains("API key"));

            let tags = collection(
                "uc-t",
                spec(
                    serde_json::json!([{"rgOptions": [], "bAcceptUnion": true}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [7], "bAcceptUnion": false}, {"rgOptions": [], "bAcceptUnion": false}, {"rgOptions": [19], "bAcceptUnion": true}, {"rgOptions": [4000], "bAcceptUnion": false}]),
                ),
            );
            let (label, why) = dynamic_entry(&tags, true, Known::ALL);
            assert_eq!(label, "名稱uc-t（動態，含不支援的條件）");
            assert_eq!(why.as_deref(), Some("不支援的條件：訂閱服務"));
        });
    }

    #[test]
    fn friend_dynamic_entry_shows_wait_or_reason() {
        with_lang(Lang::ZhTw, || {
            use crate::state::Source;
            use crate::steam::collections::{FriendLibraries, FriendLibrary};
            // 自編的好友 accountid（不是真實帳號）。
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
            assert_eq!(label, "名稱uc-f（動態，等待好友的遊戲庫…）");
            assert!(why.unwrap().contains("抓取中"));
            // 沒有擁有清單（沒有 key）就不會去抓：說明缺擁有清單，而不是一直等。
            let (label, _) = dynamic_entry(&c, false, known(&none));
            assert_eq!(label, "名稱uc-f（動態，需要擁有清單）");
            let private: FriendLibraries = [
                (111, Source::Ready(FriendLibrary::Owned([1].into()))),
                (222, Source::Ready(FriendLibrary::Private)),
            ]
            .into();
            let (label, why) = dynamic_entry(&c, true, known(&private));
            assert_eq!(label, "名稱uc-f（動態，好友的遊戲庫未公開）");
            assert!(why.unwrap().contains("不是公開的"));
            let failed: FriendLibraries = [(111, Source::failed("逾時"))].into();
            let (label, _) = dynamic_entry(&c, true, known(&failed));
            assert_eq!(label, "名稱uc-f（動態，好友的遊戲庫抓取失敗）");
            let both: FriendLibraries = [
                (111, Source::Ready(FriendLibrary::Owned([1].into()))),
                (222, Source::Ready(FriendLibrary::Owned([].into()))),
            ]
            .into();
            assert_eq!(
                dynamic_entry(&c, true, known(&both)),
                ("名稱uc-f（動態）".to_string(), None)
            );
            // 抓取中選了它：不退回所有收藏（表格顯示載入中）；未公開才退回。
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
            assert_eq!(count_text(12, 12), "共 12 款");
            assert_eq!(count_text(3, 12), "顯示 3 款／共 12 款");
            assert_eq!(count_text(0, 0), "共 0 款");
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
            assert_eq!(label, "名稱uc-i（動態，需要 Steam 的安裝資料）");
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
            assert_eq!(label, "名稱uc-g（動態）");
            assert_eq!(why, None);
            let (label, why) = dynamic_entry(&c, true, Known::default());
            assert_eq!(label, "名稱uc-g（動態，需要 Steam 的 appinfo 資料）");
            assert!(why.unwrap().contains("appinfo.vdf"));
            // 選了但目前沒有標籤資料：先顯示所有收藏，不改設定。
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
                "名稱a",
                "名稱d (dynamic)",
                "名稱t (dynamic, has unsupported conditions)",
                "Entire library",
                "Wishlist",
            ]
        );
        let why = all[3].1.as_deref().unwrap();
        assert!(why.starts_with("Unsupported conditions: "), "{why}");
        let some = list(false, Some(Err("why".into())));
        assert_eq!(some[2].0, "名稱d (dynamic, needs the list of owned games)");
        assert!(some[2].1.as_ref().unwrap().contains("needs an API key"));
        let wishlist = ("Wishlist (unavailable)".to_string(), Some("why".into()));
        assert_eq!(some[4], wishlist);
        for (choice, label) in [
            (CollectionChoice::AllCollections, "All collections"),
            (CollectionChoice::Library, "Entire library"),
            (CollectionChoice::Wishlist, "Wishlist"),
            (CollectionChoice::One("a".into()), "名稱a"),
            (CollectionChoice::One("gone".into()), "gone"),
        ] {
            assert_eq!(choice_label(&choice, &cols), label);
        }
    }
}
