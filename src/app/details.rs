//! 詳細面板的內容：一款遊戲目前手上的全部資料，文字格式和表格相同。

use serde::Serialize;

use super::App;
use super::columns::{COLUMNS, column_label};
use super::format::{cell_texts, price_record_hint};
use super::game_history::GameHistory;
use super::notes::NoteEdit;
use super::snapshot::Item;
use crate::filter::LANGUAGE_OPTIONS;
use crate::i18n::{Lang, join};
use crate::model::SortField;
use crate::steam::appinfo::AppMeta;
use crate::t;

#[derive(Debug, PartialEq, Serialize)]
pub struct Field {
    /// Stable id: the column's, or its own for fields the table does not have.
    id: &'static str,
    label: String,
    value: String,
}

/// 對應 web/src/types.ts 的 Details。
#[derive(Serialize)]
pub struct Details {
    id: u32,
    name: String,
    /// 縮圖版本與是否確定沒有，同表格的列。
    t: u32,
    x: bool,
    /// 全部標籤（表格只顯示前幾個）。
    tags: Vec<Item>,
    fields: Vec<Field>,
    /// The language of the achievement names that came from the API; the list is read again when
    /// it changes.
    achievement_lang: Option<Lang>,
    /// 分數各因子的值與權重，一行一個。
    score: String,
    pub(super) history: GameHistory,
    /// 註記；沒讀到時為 None，原因在 note_problem。
    note: Option<NoteEdit>,
    note_problem: Option<String>,
    /// 同 Ui。
    version: u64,
}

/// Steam Deck 相容等級的顯示文字；0（未知）與其他值算沒有資料。
fn deck_text(meta: &AppMeta) -> Option<String> {
    match meta.deck {
        1 => Some(t!("deck.unsupported")),
        2 => Some(t!("deck.playable")),
        3 => Some(t!("deck.verified")),
        _ => None,
    }
}

fn languages_text(meta: &AppMeta) -> Option<String> {
    let names: Vec<String> = LANGUAGE_OPTIONS
        .iter()
        .filter(|(i, _)| meta.languages >> i & 1 == 1)
        .map(|(_, name)| name())
        .collect();
    (!names.is_empty()).then(|| join(&names))
}

impl App {
    /// 清單裡一款遊戲的詳細資料；不在目前的清單裡（換了收藏或帳號）時為 None。
    pub fn details(&self, appid: u32) -> Option<Details> {
        let r = self.rows.iter().find(|r| r.appid == appid)?;
        let cells = cell_texts(r, self.pending.get(&appid).copied().unwrap_or_default());
        let mut fields = Vec::new();
        for (column, text) in COLUMNS.into_iter().skip(1).zip(cells) {
            match column.field {
                // 面板裡另外顯示，或在註記區編輯。
                Some(
                    SortField::Name | SortField::Tag | SortField::Status | SortField::MyRating,
                ) => {
                    continue;
                }
                // 已擁有的遊戲沒有價格可看。
                Some(SortField::Price | SortField::Discount) if !r.price_wanted => continue,
                _ => {}
            }
            fields.push(Field {
                id: column.id,
                label: column_label(column.id),
                value: if text.is_empty() {
                    t!("value.no_data")
                } else {
                    text
                },
            });
        }
        if let Some(t) = &r.price_trend {
            fields.push(Field {
                id: "price_history",
                label: t!("details.price_history"),
                value: price_record_hint(t),
            });
        }
        let meta = self.filter_context().meta.and_then(|m| m.get(&appid));
        fields.push(Field {
            id: "languages",
            label: t!("details.languages"),
            value: meta
                .and_then(languages_text)
                .unwrap_or_else(|| t!("value.no_data")),
        });
        fields.push(Field {
            id: "steam_deck",
            // A product name, the same in every language.
            label: "Steam Deck".into(),
            value: meta
                .and_then(deck_text)
                .unwrap_or_else(|| t!("value.no_data")),
        });
        let (note, note_problem) = match self.note_edit(appid) {
            Ok(note) => (Some(note), None),
            Err(e) => (None, Some(e)),
        };
        Some(Details {
            id: appid,
            name: r.name.clone(),
            t: self.thumbs.version(appid),
            x: self.no_thumb_coming(appid),
            tags: r.tags.iter().map(Item::of).collect(),
            fields,
            achievement_lang: self.api_list_lang(appid),
            score: self.explain(appid),
            history: self.game_history(appid),
            note,
            note_problem,
            version: self.version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::app;
    use super::*;
    use crate::history::PriceTrend;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{Price, Tag};
    use crate::notes::Note;
    use crate::region::Region;
    use crate::state::Source;

    fn value<'a>(d: &'a Details, id: &str) -> Option<&'a str> {
        let field = d.fields.iter().find(|f| f.id == id)?;
        Some(&field.value)
    }

    #[test]
    fn missing_data_is_never_blank() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.rebuild_all(false);
            app.pending.clear();
            let d = app.details(1).unwrap();
            for id in [
                "rating",
                "released",
                "last_played",
                "achievements",
                "recent",
                "languages",
                "steam_deck",
            ] {
                assert_eq!(value(&d, id), Some("無資料"), "{id}");
            }
            assert_eq!(value(&d, "playtime"), Some("沒玩過"));
            assert_eq!(value(&d, "price"), None, "已擁有的不列價格");
            assert!(d.note.is_none() && d.note_problem.is_some(), "註記還沒讀到");
            assert!(app.details(99).is_none(), "不在清單裡");
        });
    }

    #[test]
    fn shows_everything_known() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.rebuild_all(false);
            app.app_meta = Source::Ready(
                [(
                    1,
                    AppMeta {
                        deck: 3,
                        languages: 1 << 7 | 1 << 10,
                        ..AppMeta::EMPTY
                    },
                )]
                .into(),
            );
            let note = Note {
                text: "第二章".into(),
                ..Note::default()
            };
            app.notes = Source::Ready([(1, note.clone())].into());
            let r = app.rows.iter_mut().find(|r| r.appid == 1).unwrap();
            r.tags = (1..=20)
                .map(|id| Tag {
                    id,
                    name: format!("標籤 {id}"),
                })
                .collect();
            r.price_wanted = true;
            r.price = Some(Price {
                region: Region::Tw,
                original_cents: 10_000,
                final_cents: 8_000,
                discount_pct: 20,
                updated: None,
            });
            let d = app.details(1).unwrap();
            assert_eq!(d.tags.len(), 20, "全部標籤");
            assert_eq!(value(&d, "languages"), Some("繁體中文、日文"));
            assert_eq!(value(&d, "steam_deck"), Some("已驗證"));
            assert_eq!(value(&d, "price"), Some("NT$ 80（原價 NT$ 100）"));
            assert_eq!(value(&d, "discount"), Some("-20%"));
            assert_eq!(d.note.unwrap().note, note);
            assert_eq!(d.score, app.explain(1));
        });
    }

    /// A wishlist game with a price record shows every field.
    #[test]
    fn fields_have_unique_ids_and_keep_their_labels() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            app.rebuild_all(false);
            let r = app.rows.iter_mut().find(|r| r.appid == 1).unwrap();
            r.price_wanted = true;
            r.price_trend = Some(PriceTrend {
                region: Region::Tw,
                low_cents: 8_000,
                low_at: 1_700_000_000,
                since: 1_700_000_000,
                at_low: false,
                dropped: false,
            });
            let d = app.details(1).unwrap();
            let fields: Vec<_> = d.fields.iter().map(|f| (f.id, f.label.as_str())).collect();
            assert_eq!(
                fields,
                [
                    ("score", "分數"),
                    ("rating", "評價"),
                    ("updated", "最近更新"),
                    ("released", "發行日"),
                    ("playtime", "時數"),
                    ("recent", "近 30 天"),
                    ("last_played", "最後玩"),
                    ("achievements", "成就"),
                    ("price", "價格"),
                    ("discount", "折扣"),
                    ("price_history", "價格紀錄"),
                    ("languages", "語言"),
                    ("steam_deck", "Steam Deck"),
                ]
            );
        });
    }

    #[test]
    fn deck_levels() {
        with_lang(Lang::ZhTw, || {
            let text = |deck| {
                deck_text(&AppMeta {
                    deck,
                    ..AppMeta::EMPTY
                })
            };
            assert_eq!(
                [0, 1, 2, 3, 9].map(text).each_ref().map(Option::as_deref),
                [None, Some("不支援"), Some("可遊玩"), Some("已驗證"), None]
            );
        });
    }

    #[test]
    fn texts_in_english() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        app.pending.clear();
        let d = app.details(1).unwrap();
        for id in ["rating", "languages", "steam_deck"] {
            assert_eq!(value(&d, id), Some("No data"), "{id}");
        }
        assert_eq!(value(&d, "playtime"), Some("Never played"));
        let meta = |deck| AppMeta {
            deck,
            languages: 1 << 7 | 1 << 10,
            ..AppMeta::EMPTY
        };
        app.app_meta = Source::Ready([(1, meta(3))].into());
        let r = app.rows.iter_mut().find(|r| r.appid == 1).unwrap();
        r.price_trend = Some(PriceTrend {
            region: Region::Tw,
            low_cents: 8_000,
            low_at: 1_700_000_000,
            since: 1_700_000_000,
            at_low: false,
            dropped: false,
        });
        let d = app.details(1).unwrap();
        let last: Vec<_> = d.fields[d.fields.len() - 3..]
            .iter()
            .map(|f| (f.id, f.label.as_str()))
            .collect();
        assert_eq!(
            last,
            [
                ("price_history", "Price history"),
                ("languages", "Languages"),
                ("steam_deck", "Steam Deck"),
            ]
        );
        let languages = "Traditional Chinese, Japanese";
        assert_eq!(value(&d, "languages"), Some(languages));
        let deck = [1, 2, 3].map(|deck| deck_text(&meta(deck)).unwrap());
        assert_eq!(deck, ["Unsupported", "Playable", "Verified"]);
    }
}
