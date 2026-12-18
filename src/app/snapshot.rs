//! 給前端的畫面狀態（對應 web/src/types.ts 的 Ui 與 Row，兩邊要一起改）。

use serde::Serialize;

use super::App;
use super::columns::{ALL_FIELDS, COLUMNS, column_label, field_label, header_hint};
use super::format::{cell_texts, price_mark, price_record_hint};
use super::menus::{
    CollectionEntry, CollectionView, account_label, choice_label, collection_entries, count_text,
    shown_choice, tag_filter_text, tag_options, view_title,
};
use super::score_options::{addable_tags, preset_id, preset_label};
use crate::filter::{FEATURE_OPTIONS, FilterContext, LANGUAGE_OPTIONS, Label, unavailable_note};
use crate::i18n::{self, Lang, LangChoice};
use crate::model::{Filter, GameRow, NoteStatus, SortField, Tag, filter_rows};
use crate::region::Region;
use crate::score::{FACTORS, PRESETS, TAG_PREF_MAX, WEIGHT_MAX, explain};
use crate::settings::{CollectionChoice, Layout};
use crate::steam::collections::Known;
use crate::t;

/// 選單的一個選項。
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
    /// 使用者調整過的欄寬。
    width: Option<u16>,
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
}

#[derive(Serialize)]
struct RegionItem {
    code: Region,
    name: String,
}

/// The text before and after an amount in the currency of the store region.
#[derive(Serialize)]
struct Currency {
    before: String,
    after: String,
}

/// 表格以外的全部畫面狀態。不含 API key，只有「有沒有設定」。
#[derive(Serialize)]
pub struct Ui<'a> {
    /// The language of all texts in here; the front end uses the same one.
    lang: Lang,
    settings: Choices,
    loading: bool,
    /// 表格或卡片。
    layout: Layout,
    accounts: Vec<Item>,
    account: Option<u32>,
    view: Views<'a>,
    collections: Vec<CollectionEntry>,
    /// 畫面上實際顯示的選擇；暫時退回「所有收藏」時和存檔的不同。
    shown: Shown,
    sort: Vec<SortLayer>,
    sort_addable: Vec<FieldItem>,
    columns: Vec<Column>,
    filter: &'a Filter,
    /// 「更多篩選」裡生效的條件數。
    extra_count: usize,
    /// Around the price limit: in the currency of the region it was set in, which is not the
    /// current one when it was set in another (it is never converted); without a limit, in the
    /// currency of the current region.
    currency: Currency,
    tag_text: String,
    tag_options: Vec<Item>,
    features: Vec<Item>,
    languages: Vec<Item>,
    statuses: Vec<Status>,
    this_year: i32,
    score: Score,
    progress: Option<String>,
    errors: Vec<String>,
    dropped: Option<String>,
    count: String,
    /// 因為讀不到資料而暫不套用的條件。
    note: Option<String>,
    has_key: bool,
    /// 已處理的動作數（見 App::act）。
    version: u64,
}

/// 表格的一列；欄位名稱縮短以減少傳輸量。
#[derive(Serialize)]
pub struct Row<'a> {
    id: u32,
    /// 縮圖以外的 14 欄文字。
    c: [String; 14],
    /// 縮圖版本；重新下載後加一。
    t: u32,
    /// 縮圖下載失敗。
    x: bool,
    /// 備註全文。
    m: &'a str,
    /// 價格的標示（史低、降價）。
    #[serde(skip_serializing_if = "String::is_empty")]
    s: String,
    /// 價格欄的滑鼠提示。
    #[serde(skip_serializing_if = "Option::is_none")]
    h: Option<String>,
}

impl App {
    pub(super) fn filter_context(&self) -> FilterContext<'_> {
        FilterContext {
            meta: self.app_meta.value(),
            installed: self.installed.value(),
            region: self.settings.region,
        }
    }

    /// 篩選後的列，依目前的排序；還在載入時沒有列。
    pub(super) fn visible(&self) -> Vec<&GameRow> {
        filter_rows(&self.rows, &self.settings.filter, &self.filter_context())
    }

    fn collection_view(&self) -> CollectionView<'_> {
        CollectionView {
            collections: self.cols(),
            // 還在等擁有清單時也能選「整個收藏庫」，表格顯示「載入中」。
            library_available: self.owned.value().is_some() || self.owned.is_loading(),
            wishlist: self.wishlist_menu(),
            // 讀取中先當成有，讀完才知道。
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
                label: choice_label(&shown, menu.collections),
                choice: shown,
            },
            sort: s
                .sort
                .iter()
                .map(|k| SortLayer {
                    field: k.field,
                    label: field_label(k.field),
                    descending: k.descending,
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
            columns: COLUMNS
                .into_iter()
                .map(|c| Column {
                    id: c.id,
                    title: column_label(c.id),
                    field: c.field,
                    hint: (c.field)
                        .map_or_else(String::new, |f| header_hint(f, &visible, since, s.region)),
                    width: s.column_widths.get(c.id).copied(),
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
            tag_text: tag_filter_text(&s.filter, &self.tag_names),
            tag_options: tag_options(
                &self.all_tags,
                &[&s.filter.tag_ids[..], &s.filter.tag_excluded].concat(),
                &self.tag_names,
            )
            .iter()
            .map(Item::of)
            .collect(),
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
            score: self.score_view(),
            progress: self
                .progress
                .map(|(done, total)| t!("fetch.progress", done = done, total = total)),
            errors: self.errors.lines(),
            dropped: self.errors.dropped_note(),
            count: count_text(visible.len(), self.rows.len()),
            note: unavailable_note(&s.filter, &self.filter_context()),
            has_key: self.key.value().is_some(),
            version: self.version,
        }
    }

    /// 表格的列（篩選、排序後）。
    pub fn table(&self) -> Vec<Row<'_>> {
        self.visible()
            .into_iter()
            .map(|r| Row {
                id: r.appid,
                c: cell_texts(r, self.pending.get(&r.appid).copied().unwrap_or_default()),
                t: self.thumbs.version(r.appid),
                x: self.no_thumb_coming(r.appid),
                m: r.note.text.trim(),
                s: r.price_trend.as_ref().map(price_mark).unwrap_or_default(),
                h: r.price_trend.as_ref().map(price_record_hint),
            })
            .collect()
    }

    /// 分數欄的滑鼠提示：各因子的值與權重；清單裡沒有這一款時是空的。
    pub fn explain(&self, appid: u32) -> String {
        self.rows
            .iter()
            .find(|r| r.appid == appid)
            .map(|r| explain(r, &self.settings.score, super::data::now_secs()))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::app;
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::model::Note;
    use crate::state::{Reason, Source};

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

    #[test]
    fn ui_shows_fallback_while_library_is_unavailable() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.settings.collection = CollectionChoice::Library;
            app.owned = Source::failed("HTTP 錯誤：500");
            app.rebuild_all(false);
            let json = ui(&app);
            assert_eq!(json["shown"]["choice"], "AllCollections");
            assert_eq!(json["count"], "共 2 款");
            assert_eq!(
                json["columns"].as_array().unwrap().len(),
                1 + app.table()[0].c.len(),
                "縮圖加上每一欄文字"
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
                    ("thumbnail", "縮圖"),
                    ("name", "名稱"),
                    ("score", "分數"),
                    ("tags", "標籤"),
                    ("rating", "評價"),
                    ("updated", "最近更新"),
                    ("released", "發行日"),
                    ("playtime", "時數"),
                    ("recent", "近 30 天"),
                    ("last_played", "最後玩"),
                    ("achievements", "成就"),
                    ("status", "狀態"),
                    ("my_rating", "自評"),
                    ("price", "價格"),
                    ("discount", "折扣"),
                ]
            );
        });
    }

    #[test]
    fn widths_saved_under_old_titles_reach_the_columns() {
        let (mut app, _jobs, _ev) = app();
        let file = format!("bah-old-widths-{}.json", std::process::id());
        let path = std::env::temp_dir().join(file);
        std::fs::write(&path, r#"{"column_widths": {"名稱": 300}}"#).unwrap();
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
                    {"id": "balanced", "label": "均衡"},
                    {"id": "acclaimed", "label": "口碑優先"},
                    {"id": "newest", "label": "新作優先"},
                    {"id": "backlog", "label": "清庫存"},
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

    /// 排除了目前清單沒有的標籤也要列出，才能取消。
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
            assert!(ui(&app)["note"].is_null(), "有安裝資料");
            app.installed = Source::Unavailable(Reason::NotFound);
            let json = ui(&app);
            assert!(
                json["note"].as_str().unwrap().contains("暫不套用"),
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
                        text: " 朋友推薦\n".into(),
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
                (&2.into(), &1.into(), &"朋友推薦".into())
            );
            app.settings.filter.name_query = "App 1".into();
            assert_eq!(app.table().len(), 1);
            assert_eq!(ui(&app)["count"], "顯示 1 款／共 2 款");
            assert!(app.explain(1).contains("分 × 權重"));
            assert_eq!(app.explain(999), "");
        });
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
                &rows[0]["c"][6],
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
