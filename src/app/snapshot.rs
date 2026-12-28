//! Screen state for the front end (matches Ui and Row in web/src/types.ts; change both together).

use serde::Serialize;

use super::App;
use super::columns::{
    ALL_FIELDS, can_hide, can_move, cell_index, column_label, direction_label, field_label,
    header_hint, in_order,
};
use super::data::now_secs;
use super::format::{ReviewClass, cell_texts, price_hint, review_class, row_mark, score_share};
use super::friends::FriendMenu;
use super::menus::{
    CollectionEntry, CollectionView, account_label, choice_label, collection_entries, count_text,
    my_tag_filter_text, shown_choice, tag_filter_text, tag_options, view_title,
};
use super::my_tags::MyTag;
use super::score_options::{addable_tags, preset_id, preset_label};
use crate::days::local_day;
use crate::filter::{
    FEATURE_OPTIONS, FilterContext, KeyNotRead, LANGUAGE_OPTIONS, Label, unavailable_note,
};
use crate::i18n::{self, Lang, LangChoice};
use crate::model::{Filter, GameRow, NoteStatus, SortField, Tag, filter_rows};
use crate::region::Region;
use crate::score::{FACTORS, PRESETS, TAG_PREF_MAX, WEIGHT_MAX, awaits_reviews, explain};
use crate::settings::{CollectionChoice, Layout};
use crate::steam::collections::Known;
use crate::t;

/// One option of a menu.
#[derive(Serialize)]
pub struct Item {
    id: u32,
    name: String,
}

impl Item {
    pub(super) fn of(tag: &Tag) -> Self {
        Item {
            id: tag.id,
            name: tag.name.clone(),
        }
    }

    fn all(options: &[(u32, Label)]) -> Vec<Self> {
        options
            .iter()
            .map(|(id, name)| Item {
                id: *id,
                name: name(),
            })
            .collect()
    }
}

#[derive(Serialize)]
struct Views<'a> {
    title: String,
    active: Option<&'a str>,
    modified: bool,
    names: Vec<&'a str>,
}

#[derive(Serialize)]
struct Shown {
    choice: CollectionChoice,
    label: String,
}

#[derive(Serialize)]
struct SortLayer {
    field: SortField,
    label: String,
    descending: bool,
    /// The direction in words, such as "High to low".
    direction: String,
}

#[derive(Serialize)]
struct FieldItem {
    field: SortField,
    label: String,
}

#[derive(Serialize)]
struct Column {
    id: &'static str,
    title: String,
    field: Option<SortField>,
    hint: String,
    /// Column widths the user adjusted.
    width: Option<u16>,
    /// The place of its text in Row.c, which does not follow the order here; None for the thumbnail.
    cell: Option<usize>,
    shown: bool,
    can_hide: bool,
    can_move_up: bool,
    can_move_down: bool,
}

#[derive(Serialize)]
struct Status {
    value: NoteStatus,
    label: String,
}

#[derive(Serialize)]
struct Weight {
    label: String,
    value: u8,
}

#[derive(Serialize)]
struct TagPref {
    id: u32,
    name: String,
    pref: i8,
}

#[derive(Serialize)]
struct Preset {
    id: &'static str,
    label: String,
}

#[derive(Serialize)]
struct Score {
    presets: Vec<Preset>,
    /// The id of the preset equal to the current weights.
    preset: Option<&'static str>,
    weights: Vec<Weight>,
    weight_max: u8,
    tags: Vec<TagPref>,
    pref_max: i8,
    addable: Vec<Item>,
}

/// What the settings window shows.
#[derive(Serialize)]
struct Choices {
    language: LangChoice,
    region: Region,
    /// The store regions in the menu, with their names.
    regions: Vec<RegionItem>,
    /// Look for a new version in the background after the start.
    auto_check: bool,
    /// Make a backup once a day.
    automatic_backup: bool,
}

#[derive(Serialize)]
struct RegionItem {
    code: Region,
    name: String,
}

/// The text before and after an amount in the currency of a region.
#[derive(Serialize)]
struct Currency {
    before: String,
    after: String,
}

/// All screen state other than the table. It holds no API key, only whether one is set.
#[derive(Serialize)]
pub struct Ui<'a> {
    /// The language of all texts in here; the front end uses the same one.
    lang: Lang,
    settings: Choices,
    loading: bool,
    /// Table or cards.
    layout: Layout,
    accounts: Vec<Item>,
    account: Option<u32>,
    view: Views<'a>,
    collections: Vec<CollectionEntry>,
    /// The selection actually shown; differs from the saved one while falling back to "all collections" for now.
    shown: Shown,
    sort: Vec<SortLayer>,
    sort_addable: Vec<FieldItem>,
    /// All columns in the user's order, the hidden ones too.
    columns: Vec<Column>,
    filter: &'a Filter,
    /// Number of active conditions in "more filters".
    extra_count: usize,
    /// Around the price limit: in the currency of the region it was set in, which is not the
    /// current one when it was set in another (it is never converted); without a limit, in the
    /// currency of the current region.
    currency: Currency,
    /// What a new price limit starts at. It will be one in the current region, so this is too.
    price_start: u32,
    tag_text: String,
    tag_options: Vec<Item>,
    /// The filter by the user's own tags, and those tags.
    my_tag_text: String,
    my_tags: Vec<MyTag>,
    /// The filter by friends who own the game too.
    friends: FriendMenu,
    features: Vec<Item>,
    languages: Vec<Item>,
    statuses: Vec<Status>,
    this_year: i32,
    /// YYYY-MM-DD, in the local time zone; no game can be finished after it.
    today: String,
    score: Score,
    progress: Option<String>,
    errors: Vec<String>,
    dropped: Option<String>,
    /// A message that is not an error.
    notice: Option<&'a str>,
    /// What an undo would take back, in words; None with nothing to undo.
    undo: Option<String>,
    count: String,
    /// How many games on the wishlist reached the user's target price since the last start; None
    /// when none did.
    reached: Option<String>,
    /// Conditions not applied for now because their data cannot be read.
    note: Option<String>,
    has_key: bool,
    /// Whether there is a key, in lines for the key window.
    key_status: Vec<String>,
    /// Number of actions handled (see App::act).
    version: u64,
}

/// Where a game in the queue can go; the front end offers nothing else.
#[derive(Serialize)]
pub struct QueueMoves {
    up: bool,
    down: bool,
}

/// A table row; field names are short to send less data.
#[derive(Serialize)]
pub struct Row<'a> {
    id: u32,
    /// The text of the 18 columns other than the thumbnail, always in the order of COLUMNS.
    c: [String; 18],
    /// Thumbnail version; goes up by one after a new download.
    t: u32,
    /// No thumbnail is expected for now; one can still come.
    x: bool,
    /// The full note text.
    m: &'a str,
    /// The price mark (target reached, historical low, price drop).
    #[serde(skip_serializing_if = "String::is_empty")]
    s: String,
    /// Tooltip of the price column.
    #[serde(skip_serializing_if = "Option::is_none")]
    h: Option<String>,
    /// The score in whole points (0 to 100), for its bar; left out when the game has no score.
    #[serde(skip_serializing_if = "Option::is_none")]
    p: Option<u8>,
    /// The reviews' rating class, for their colour; left out when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    r: Option<ReviewClass>,
    /// The thumbnail opens the store page, not the library page: the game is not owned (see
    /// App::has_library_page); left out when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    w: bool,
    /// Left out when the game is not in the queue.
    #[serde(skip_serializing_if = "Option::is_none")]
    q: Option<QueueMoves>,
}

impl App {
    pub(super) fn filter_context(&self) -> FilterContext<'_> {
        FilterContext {
            meta: self.app_meta.value(),
            installed: self.installed.value(),
            region: self.settings.region,
            // While the key store has not answered yet, they wait for it.
            friends: match self.key_problem() {
                Some(_) => Some(Err(KeyNotRead)),
                None if self.key.value().is_some() || self.key.is_loading() => {
                    Some(Ok(&self.friends))
                }
                None => None,
            },
        }
    }

    /// The filtered rows in the current sort order; no rows while still loading.
    pub(super) fn visible(&self) -> Vec<&GameRow> {
        filter_rows(&self.rows, &self.settings.filter, &self.filter_context())
    }

    pub(super) fn collection_view(&self) -> CollectionView<'_> {
        CollectionView {
            collections: self.cols(),
            // "Whole library" can be selected while still waiting for the owned games; the table shows "loading".
            library_available: self.owned.value().is_some() || self.owned.is_loading(),
            wishlist: self.wishlist_menu(),
            // While reading, assume it is there; that is known only once reading is done.
            known: Known {
                appinfo: self.app_meta.value().is_some() || self.local_loading(),
                installed: self.installed.value().is_some() || self.local_loading(),
                friends: &self.friends,
            },
        }
    }

    fn score_view(&self) -> Score {
        let s = &self.settings.score;
        Score {
            presets: PRESETS
                .iter()
                .map(|(id, _)| Preset {
                    id,
                    label: preset_label(id),
                })
                .collect(),
            preset: preset_id(&s.weights),
            weights: FACTORS
                .iter()
                .map(|f| Weight {
                    label: f.label(),
                    value: f.weight(&s.weights),
                })
                .collect(),
            weight_max: WEIGHT_MAX,
            tags: s
                .tag_prefs
                .iter()
                .map(|&(id, pref)| TagPref {
                    id,
                    name: self.tag_names.name(id),
                    pref,
                })
                .collect(),
            pref_max: TAG_PREF_MAX,
            addable: addable_tags(&self.all_tags, s)
                .into_iter()
                .map(Item::of)
                .collect(),
        }
    }

    pub fn ui(&self) -> Ui<'_> {
        let s = &self.settings;
        let visible = self.visible();
        let menu = self.collection_view();
        let since = self.play_log().and_then(|log| log.since());
        let shown = shown_choice(&s.collection, &menu);
        Ui {
            lang: i18n::lang(),
            settings: Choices {
                language: s.language,
                region: s.region,
                regions: Region::ALL
                    .into_iter()
                    .map(|code| RegionItem {
                        code,
                        name: code.label(),
                    })
                    .collect(),
                auto_check: s.update.auto_check,
                automatic_backup: s.backup.automatic,
            },
            loading: self.loading,
            accounts: self
                .accounts
                .iter()
                .map(|a| Item {
                    id: a.account_id,
                    name: account_label(a),
                })
                .collect(),
            account: self.current_account().map(|a| a.account_id),
            view: Views {
                title: view_title(s),
                active: s.active().map(|v| v.name.as_str()),
                modified: s.view_modified(),
                names: s.views.iter().map(|v| v.name.as_str()).collect(),
            },
            collections: collection_entries(&menu),
            shown: Shown {
                label: choice_label(&shown, menu.collections, self.collections.is_loading()),
                choice: shown,
            },
            sort: s
                .sort
                .iter()
                .map(|k| SortLayer {
                    field: k.field,
                    label: field_label(k.field),
                    descending: k.descending,
                    direction: direction_label(*k),
                })
                .collect(),
            sort_addable: ALL_FIELDS
                .into_iter()
                .filter(|f| !s.sort.iter().any(|k| k.field == *f))
                .map(|field| FieldItem {
                    field,
                    label: field_label(field),
                })
                .collect(),
            columns: in_order(&s.column_order)
                .into_iter()
                .enumerate()
                .map(|(i, c)| Column {
                    id: c.id,
                    title: column_label(c.id),
                    field: c.field,
                    hint: (c.field)
                        .map_or_else(String::new, |f| header_hint(f, &visible, since, s.region)),
                    width: s.column_widths.get(c.id).copied(),
                    cell: cell_index(c.id),
                    shown: s.column_shown(c.id),
                    can_hide: can_hide(c.id),
                    can_move_up: can_move(i, true),
                    can_move_down: can_move(i, false),
                })
                .collect(),
            layout: s.layout,
            filter: &s.filter,
            extra_count: s.filter.extra_count(),
            currency: {
                let region = s.filter.price_max_region().unwrap_or(s.region);
                let (before, after) = region.around();
                Currency { before, after }
            },
            price_start: s.region.price_start(),
            tag_text: tag_filter_text(&s.filter, &self.tag_names),
            tag_options: tag_options(
                &self.all_tags,
                &[&s.filter.tag_ids[..], &s.filter.tag_excluded].concat(),
                &self.tag_names,
            )
            .iter()
            .map(Item::of)
            .collect(),
            my_tag_text: my_tag_filter_text(&s.filter),
            my_tags: self.my_tag_list(),
            friends: self.friend_menu(),
            features: Item::all(&FEATURE_OPTIONS),
            languages: Item::all(&LANGUAGE_OPTIONS),
            statuses: NoteStatus::ALL
                .into_iter()
                .map(|value| Status {
                    value,
                    label: value.label(),
                })
                .collect(),
            this_year: chrono::Datelike::year(&chrono::Local::now()),
            today: local_day(now_secs()).to_string(),
            score: self.score_view(),
            progress: self
                .progress
                .map(|(done, total)| t!("fetch.progress", done = done, total = total)),
            errors: self.errors.lines(),
            dropped: self.errors.dropped_note(),
            notice: self.notice.as_deref(),
            undo: self.undo_text(),
            count: count_text(visible.len(), self.rows.len()),
            reached: self.reached_text(),
            note: unavailable_note(&s.filter, &self.filter_context()),
            has_key: self.key.value().is_some(),
            key_status: self.key_status(),
            version: self.version,
        }
    }

    /// Table rows (filtered and sorted).
    pub fn table(&self) -> Vec<Row<'_>> {
        self.visible()
            .into_iter()
            .map(|r| Row {
                id: r.appid,
                c: cell_texts(r, self.pending_for(r.appid)),
                t: self.thumbs.version(r.appid),
                x: self.no_thumb_coming(r.appid),
                m: r.note.text.trim(),
                s: row_mark(r),
                h: price_hint(r),
                p: r.score.map(score_share),
                r: r.review.as_ref().and_then(review_class),
                w: !self.has_library_page(r.appid),
                q: r.queue.map(|place| QueueMoves {
                    up: place > 1,
                    down: (place as usize) < self.queue.len(),
                }),
            })
            .collect()
    }

    /// Tooltip of the score column: the value and weight of each factor, or that the score waits for the reviews; empty when the game is not in the list.
    pub fn explain(&self, appid: u32) -> String {
        let pending = self.pending_for(appid).reviews;
        self.rows
            .iter()
            .find(|r| r.appid == appid)
            .map(|r| {
                if awaits_reviews(&self.settings.score, pending) {
                    return t!("score.pending");
                }
                explain(r, &self.settings.score, super::data::now_secs())
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::super::test_app::{add_collection, app, col};
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{Note, Review};
    use crate::state::{Reason, Source};
    use crate::steam::collections::parse_filter_spec;

    fn ui(app: &App) -> serde_json::Value {
        serde_json::to_value(app.ui()).unwrap()
    }

    #[test]
    fn ui_never_contains_key() {
        let (mut app, _jobs, _ev) = app();
        let json = ui(&app);
        assert_eq!(json["has_key"], true);
        assert!(!json.to_string().contains("test-key"));
        app.key = Source::Unavailable(Reason::NoKey);
        assert_eq!(ui(&app)["has_key"], false);
    }

    /// Until the collections are read, or when they cannot be, the name of the selected one is not
    /// known: the button says so and never shows Steam's id.
    #[test]
    fn the_id_of_a_collection_is_never_its_label() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            let mut named = col("uc-AbC123xyz", &[1, 2], false);
            named.name = "My favourites".into();
            app.settings.collection = CollectionChoice::One(named.id.clone());
            let mut label = |collections| {
                app.collections = collections;
                app.rebuild_all(false);
                ui(&app)["shown"]["label"].as_str().unwrap().to_string()
            };
            let not_read = "Selected collection (not read)";
            assert_eq!(
                label(Source::Loading { last: None }),
                "Selected collection (loading…)"
            );
            assert_eq!(label(Source::failed("locked")), not_read);
            assert_eq!(label(Source::Unavailable(Reason::NoSteam)), not_read);
            assert_eq!(label(Source::Ready(vec![named.clone()])), "My favourites");
            let last = Some(vec![named.clone()]);
            assert_eq!(label(Source::Loading { last }), "My favourites");
        });
    }

    #[test]
    fn a_new_price_limit_starts_at_an_amount_for_the_store_region() {
        let (mut app, _jobs, _ev) = app();
        let want = [
            (Region::Tw, 300),
            (Region::Us, 15),
            (Region::Jp, 2_000),
            (Region::Gb, 15),
            (Region::De, 15),
            (Region::Hk, 120),
            (Region::Kr, 20_000),
            (Region::Ca, 20),
            (Region::Au, 25),
        ];
        assert_eq!(want.map(|(region, _)| region), Region::ALL);
        // A new limit is one in the current region, whatever the old one was set in.
        app.settings.filter.price_max = Some(400);
        app.settings.filter.price_region = Some(Region::Tw);
        for (region, amount) in want {
            app.settings.region = region;
            assert_eq!(ui(&app)["price_start"], amount, "{region:?}");
        }
    }

    #[test]
    fn ui_shows_fallback_while_library_is_unavailable() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.collection = CollectionChoice::Library;
            app.owned = Source::failed("HTTP error: 500");
            app.rebuild_all(false);
            let json = ui(&app);
            assert_eq!(json["shown"]["choice"], "AllCollections");
            assert_eq!(json["count"], "共 2 款"); // cjk-ok: zh-TW wording
            assert_eq!(
                json["columns"].as_array().unwrap().len(),
                1 + app.table()[0].c.len(),
                "the thumbnail plus the text of each column"
            );
            app.owned = Source::Loading { last: None };
            app.rebuild_all(false);
            let json = ui(&app);
            assert_eq!(
                (&json["loading"], &json["shown"]["choice"]),
                (&true.into(), &"Library".into())
            );
        });
    }

    /// While Steam's files are read, a collection that needs them is not called unavailable.
    #[test]
    fn collections_get_a_reason_only_once_the_local_data_is_read() {
        let (mut app, _jobs, _ev) = app();
        // Conditions on what is installed (group 1) and on store tags (group 4, from appinfo).
        for (id, spec) in [
            ("uc-i", json!([{}, {"rgOptions": [1]}])),
            ("uc-t", json!([{}, {}, {}, {}, {"rgOptions": [19]}])),
        ] {
            let mut c = col(id, &[], false);
            let spec = json!({"nFormatVersion": 2, "filterGroups": spec});
            c.filter = Some(parse_filter_spec(&spec));
            add_collection(&mut app, c);
        }
        app.owned = Source::Ready(HashMap::new());
        app.installed = Source::NotLoaded;
        app.app_meta = Source::NotLoaded;
        let reasons = |app: &App| {
            let json = ui(app);
            let entries = json["collections"].as_array().unwrap().clone();
            ["uc-i", "uc-t"].map(|id| {
                let entry = entries.iter().find(|e| e["choice"]["One"] == id);
                entry.unwrap()["reason"].is_string()
            })
        };
        assert_eq!(reasons(&app), [true, true], "read, and not there");
        app.collections.start_loading();
        assert_eq!(reasons(&app), [false, false], "still being read");
    }

    #[test]
    fn columns_have_stable_ids_and_keep_their_titles() {
        with_lang(Lang::ZhTw, || {
            let (app, _jobs, _ev) = app();
            let json = ui(&app);
            let columns: Vec<_> = json["columns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| (c["id"].as_str().unwrap(), c["title"].as_str().unwrap()))
                .collect();
            assert_eq!(
                columns,
                [
                    ("thumbnail", "縮圖"),       // cjk-ok: zh-TW wording
                    ("name", "名稱"),            // cjk-ok: zh-TW wording
                    ("score", "分數"),           // cjk-ok: zh-TW wording
                    ("tags", "標籤"),            // cjk-ok: zh-TW wording
                    ("rating", "評價"),          // cjk-ok: zh-TW wording
                    ("players", "線上人數"),     // cjk-ok: zh-TW wording
                    ("updated", "最近更新"),     // cjk-ok: zh-TW wording
                    ("released", "發行日"),      // cjk-ok: zh-TW wording
                    ("playtime", "時數"),        // cjk-ok: zh-TW wording
                    ("recent", "近 30 天"),      // cjk-ok: zh-TW wording
                    ("last_played", "最後玩"),   // cjk-ok: zh-TW wording
                    ("achievements", "成就"),    // cjk-ok: zh-TW wording
                    ("status", "狀態"),          // cjk-ok: zh-TW wording
                    ("finished_on", "玩完日期"), // cjk-ok: zh-TW wording
                    ("my_rating", "自評"),       // cjk-ok: zh-TW wording
                    ("my_tags", "自訂標籤"),     // cjk-ok: zh-TW wording
                    ("price", "價格"),           // cjk-ok: zh-TW wording
                    ("discount", "折扣"),        // cjk-ok: zh-TW wording
                    ("queue", "佇列"),           // cjk-ok: zh-TW wording
                ]
            );
        });
    }

    /// The rows do not follow the order of the columns: each column says where its text is.
    #[test]
    fn columns_say_where_their_cells_are_and_what_can_be_done() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let rows = |app: &App| serde_json::to_value(app.table()).unwrap()[0]["c"].clone();
        let before = rows(&app);
        let order = ["thumbnail", "name", "discount", "score"];
        app.settings.column_order = order.map(str::to_string).to_vec();
        app.settings.hidden_columns = vec!["score".into()];
        assert_eq!(rows(&app), before);
        let json = ui(&app);
        let columns = json["columns"].as_array().unwrap();
        assert_eq!(columns.len(), 19);
        let about = |i: usize| {
            let c = &columns[i];
            let can = ["can_hide", "can_move_up", "can_move_down"].map(|k| c[k] == true);
            (
                c["id"].as_str().unwrap(),
                &c["cell"],
                c["shown"] == true,
                can,
            )
        };
        let cell = |i: usize| serde_json::json!(i);
        let null = serde_json::Value::Null;
        assert_eq!(about(0), ("thumbnail", &null, true, [false; 3]));
        assert_eq!(about(1), ("name", &cell(0), true, [false; 3]));
        assert_eq!(about(2), ("discount", &cell(16), true, [true, false, true]));
        assert_eq!(about(3), ("queue", &cell(17), false, [true; 3]));
        assert_eq!(about(4), ("score", &cell(1), false, [true; 3]));
        assert_eq!(about(15), ("finished_on", &cell(12), false, [true; 3]));
        assert_eq!(about(18), ("price", &cell(15), true, [true, true, false]));
    }

    #[test]
    fn widths_saved_under_old_titles_reach_the_columns() {
        let (mut app, _jobs, _ev) = app();
        let file = format!("bah-old-widths-{}.json", std::process::id());
        let path = std::env::temp_dir().join(file);
        std::fs::write(&path, r#"{"column_widths": {"名稱": 300}}"#).unwrap(); // cjk-ok: an old column title
        app.settings = crate::settings::load_settings(&path);
        std::fs::remove_file(&path).unwrap();
        let json = ui(&app);
        for c in json["columns"].as_array().unwrap() {
            let want = (c["id"] == "name").then_some(300);
            assert_eq!(c["width"], serde_json::json!(want), "{c}");
        }
    }

    #[test]
    fn presets_have_stable_ids_and_keep_their_labels() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            assert_eq!(
                ui(&app)["score"]["presets"],
                serde_json::json!([
                    {"id": "balanced", "label": "均衡"}, // cjk-ok: zh-TW wording
                    {"id": "acclaimed", "label": "口碑優先"}, // cjk-ok: zh-TW wording
                    {"id": "newest", "label": "新作優先"}, // cjk-ok: zh-TW wording
                    {"id": "backlog", "label": "清庫存"}, // cjk-ok: zh-TW wording
                ])
            );
            for (id, weights) in PRESETS {
                app.settings.score.weights = weights;
                assert_eq!(ui(&app)["score"]["preset"], id);
            }
            app.settings.score.weights.rating = 9;
            assert!(ui(&app)["score"]["preset"].is_null());
        });
    }

    /// A tag that is excluded must be listed even when the current list lacks it, so it can be unselected.
    #[test]
    fn excluded_tag_stays_in_the_options() {
        let (mut app, _jobs, _ev) = app();
        app.settings.filter.tag_excluded = vec![7];
        let options = &ui(&app)["tag_options"];
        assert_eq!(options[0]["id"], 7, "{options}");
    }

    #[test]
    fn ui_notes_conditions_that_cannot_be_applied() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.filter.installed_only = true;
            assert!(ui(&app)["note"].is_null(), "installed data is there");
            app.installed = Source::Unavailable(Reason::NotFound);
            let json = ui(&app);
            assert!(
                json["note"].as_str().unwrap().contains("暫不套用"), // cjk-ok: zh-TW wording
                "{json}"
            );
        });
    }

    #[test]
    fn table_has_filtered_rows_with_note_and_thumb_state() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.notes = Source::Ready(
                [(
                    2,
                    Note {
                        text: " Recommended by a friend\n".into(),
                        ..Note::default()
                    },
                )]
                .into(),
            );
            app.thumbs.ready(2);
            app.thumbs.failed(1);
            app.rebuild_all(false);
            let rows = serde_json::to_value(app.table()).unwrap();
            assert_eq!(
                (&rows[0]["id"], &rows[0]["t"], &rows[0]["x"]),
                (&1.into(), &0.into(), &true.into())
            );
            assert_eq!(
                (&rows[1]["id"], &rows[1]["t"], &rows[1]["m"]),
                (&2.into(), &1.into(), &"Recommended by a friend".into())
            );
            app.settings.filter.name_query = "App 1".into();
            assert_eq!(app.table().len(), 1);
            assert_eq!(ui(&app)["count"], "顯示 1 款／共 2 款"); // cjk-ok: zh-TW wording
            assert_eq!(app.explain(1), "還沒有分數：評論還在抓取中"); // cjk-ok: zh-TW wording
            app.pending.clear();
            assert!(app.explain(1).contains("分 × 權重")); // cjk-ok: zh-TW wording
            assert_eq!(app.explain(999), "");
        });
    }

    /// Only a game not owned, which only the wishlist shows, has no library page for its thumbnail.
    #[test]
    fn table_rows_mark_the_thumbnail_of_a_game_not_owned() {
        use crate::fetch::parse::WishlistItem;
        let (mut app, _jobs, _ev) = app();
        // Collection uc-a = [1, 2]: 2 is owned, 7 is only on the wishlist.
        app.wishlist = Source::Ready(
            [2, 7]
                .map(|appid| WishlistItem {
                    appid,
                    priority: None,
                    date_added: None,
                })
                .to_vec(),
        );
        let marked = |app: &mut App, choice: CollectionChoice| {
            app.settings.collection = choice;
            app.rebuild_all(false);
            let rows = serde_json::to_value(app.table()).unwrap();
            let mut ids: Vec<(u64, Option<bool>)> = (rows.as_array().unwrap().iter())
                .map(|r| {
                    (
                        r["id"].as_u64().unwrap(),
                        r.get("w").map(|w| w.as_bool().unwrap()),
                    )
                })
                .collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(
            marked(&mut app, CollectionChoice::Wishlist),
            [(2, None), (7, Some(true))]
        );
        assert!(
            marked(&mut app, CollectionChoice::AllCollections)
                .iter()
                .all(|(_, w)| w.is_none())
        );
    }

    #[test]
    fn table_rows_carry_the_score_share_only_when_there_is_a_score() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let scored = app.rows[0].appid;
        app.rows[0].score = Some(86.6);
        app.rows[1].score = None;
        let rows = serde_json::to_value(app.table()).unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for r in rows {
            if r["id"] == scored {
                assert_eq!(r["p"], 87);
            } else {
                assert!(r.get("p").is_none(), "{r}");
            }
        }
    }

    #[test]
    fn table_rows_carry_the_rating_class_only_when_there_is_one() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let rated = app.rows[0].appid;
        app.rows[0].review = Some(Review::from_counts("", 30, 100));
        app.rows[1].review = None;
        let rows = serde_json::to_value(app.table()).unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for r in rows {
            if r["id"] == rated {
                assert_eq!(r["r"], "negative");
            } else {
                assert!(r.get("r").is_none(), "{r}");
            }
        }
    }

    /// Step by step what the user sees, without anything being rebuilt in between.
    #[test]
    fn a_new_language_shows_at_once() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        app.pending.clear();
        app.progress = Some((1, 3));
        app.settings.sort = vec![super::super::columns::default_key(SortField::Score)];
        app.settings.collection = CollectionChoice::Wishlist;
        app.wishlist_loaded(1, Ok(None));
        app.pending.clear();
        app.save_note(1, 1, Note::default());
        let old = app.errors.lines();
        assert_eq!(
            old,
            ["The notes could not be read, so nothing can be saved"]
        );
        let texts = |app: &App| {
            let ui = ui(app);
            let rows = serde_json::to_value(app.table()).unwrap();
            assert_eq!(ui["errors"], serde_json::json!(old), "messages stay");
            [
                &ui["view"]["title"],
                &ui["shown"]["label"],
                &ui["collections"][3]["label"],
                &ui["collections"][3]["reason"],
                &ui["sort"][0]["label"],
                &ui["columns"][1]["title"],
                &ui["tag_text"],
                &ui["features"][5]["name"],
                &ui["languages"][0]["name"],
                &ui["statuses"][0]["label"],
                &ui["score"]["presets"][0]["label"],
                &ui["score"]["weights"][4]["label"],
                &ui["progress"],
                &ui["count"],
                &rows[0]["c"][3],
                &rows[0]["c"][7],
            ]
            .map(|text| text.as_str().unwrap().to_string())
        };
        assert_eq!(
            texts(&app),
            [
                "View: (not saved)",
                "All collections",
                "Wishlist (unavailable)",
                "The wishlist is empty, or “Game details” in the Steam profile is not public",
                "Score",
                "Name",
                "Tags: any",
                "Single-player",
                "Traditional Chinese",
                "Want to play",
                "Balanced",
                "Never played",
                "Fetching 1/3",
                "2 games",
                "No data",
                "Never played",
            ]
        );
        with_lang(Lang::De, || {
            assert_eq!(
                texts(&app),
                [
                    "Ansicht: (nicht gespeichert)",
                    "Alle Kollektionen",
                    "Wunschliste (nicht verfügbar)",
                    "Die Wunschliste ist leer oder die „Spieldetails“ im Steam-Profil sind \
                     nicht öffentlich",
                    "Punkte",
                    "Name",
                    "Tags: beliebig",
                    "Einzelspieler",
                    "Chinesisch (traditionell)",
                    "Vorgemerkt",
                    "Ausgewogen",
                    "Nie gespielt",
                    "Abruf 1/3",
                    "2 Spiele",
                    "Keine Daten",
                    "Nie gespielt",
                ]
            );
        });
    }
}
