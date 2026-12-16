//! 詳細面板的內容：一款遊戲目前手上的全部資料，文字格式和表格相同。

use serde::Serialize;

use super::App;
use super::columns::COLUMNS;
use super::format::{cell_texts, price_record_hint};
use super::game_history::GameHistory;
use super::notes::NoteEdit;
use super::snapshot::Item;
use crate::filter::LANGUAGE_OPTIONS;
use crate::model::SortField;
use crate::steam::appinfo::AppMeta;

const NO_DATA: &str = "無資料";

#[derive(Debug, PartialEq, Serialize)]
pub struct Field {
    label: &'static str,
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
fn deck_text(meta: &AppMeta) -> Option<&'static str> {
    match meta.deck {
        1 => Some("不支援"),
        2 => Some("可遊玩"),
        3 => Some("已驗證"),
        _ => None,
    }
}

fn languages_text(meta: &AppMeta) -> Option<String> {
    let names: Vec<&str> = LANGUAGE_OPTIONS
        .iter()
        .filter(|(i, _)| meta.languages >> i & 1 == 1)
        .map(|(_, name)| *name)
        .collect();
    (!names.is_empty()).then(|| names.join("、"))
}

impl App {
    /// 清單裡一款遊戲的詳細資料；不在目前的清單裡（換了收藏或帳號）時為 None。
    pub fn details(&self, appid: u32) -> Option<Details> {
        let r = self.rows.iter().find(|r| r.appid == appid)?;
        let cells = cell_texts(r, self.pending.get(&appid).copied().unwrap_or_default());
        let mut fields = Vec::new();
        for ((title, field), text) in COLUMNS.into_iter().skip(1).zip(cells) {
            match field {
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
                label: title,
                value: if text.is_empty() {
                    NO_DATA.into()
                } else {
                    text
                },
            });
        }
        if let Some(t) = &r.price_trend {
            fields.push(Field {
                label: "價格紀錄",
                value: price_record_hint(t),
            });
        }
        let meta = self.filter_context().meta.and_then(|m| m.get(&appid));
        fields.push(Field {
            label: "語言",
            value: meta.and_then(languages_text).unwrap_or(NO_DATA.into()),
        });
        fields.push(Field {
            label: "Steam Deck",
            value: meta.and_then(deck_text).unwrap_or(NO_DATA).into(),
        });
        let (note, note_problem) = match self.note_edit(appid) {
            Ok(note) => (Some(note), None),
            Err(e) => (None, Some(e)),
        };
        Some(Details {
            id: appid,
            name: r.name.clone(),
            t: self.thumbs.version(appid),
            x: self.thumbs.is_failed(appid),
            tags: r.tags.iter().map(Item::of).collect(),
            fields,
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
    use crate::model::{Price, Tag};
    use crate::notes::Note;
    use crate::state::Source;

    fn value<'a>(d: &'a Details, label: &str) -> Option<&'a str> {
        let field = d.fields.iter().find(|f| f.label == label)?;
        Some(&field.value)
    }

    #[test]
    fn missing_data_is_never_blank() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        app.pending.clear();
        let d = app.details(1).unwrap();
        for label in [
            "評價",
            "發行日",
            "最後玩",
            "成就",
            "近 30 天",
            "語言",
            "Steam Deck",
        ] {
            assert_eq!(value(&d, label), Some(NO_DATA), "{label}");
        }
        assert_eq!(value(&d, "時數"), Some("沒玩過"));
        assert_eq!(value(&d, "價格"), None, "已擁有的不列價格");
        assert!(d.note.is_none() && d.note_problem.is_some(), "註記還沒讀到");
        assert!(app.details(99).is_none(), "不在清單裡");
    }

    #[test]
    fn shows_everything_known() {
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
            original_cents: 10_000,
            final_cents: 8_000,
            discount_pct: 20,
            updated: None,
        });
        let d = app.details(1).unwrap();
        assert_eq!(d.tags.len(), 20, "全部標籤");
        assert_eq!(value(&d, "語言"), Some("繁體中文、日文"));
        assert_eq!(value(&d, "Steam Deck"), Some("已驗證"));
        assert_eq!(value(&d, "價格"), Some("NT$ 80（原價 NT$ 100）"));
        assert_eq!(value(&d, "折扣"), Some("-20%"));
        assert_eq!(d.note.unwrap().note, note);
        assert_eq!(d.score, app.explain(1));
    }

    #[test]
    fn deck_levels() {
        let text = |deck| {
            deck_text(&AppMeta {
                deck,
                ..AppMeta::EMPTY
            })
        };
        assert_eq!(
            [0, 1, 2, 3, 9].map(text),
            [None, Some("不支援"), Some("可遊玩"), Some("已驗證"), None]
        );
    }
}
