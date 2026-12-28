//! Contents of the details panel: everything known about a game, in the same text format as the table.

use serde::Serialize;

use super::App;
use super::columns::{COLUMNS, column_label};
use super::dlc::DlcState;
use super::format::{cell_texts, format_date, or_status, price_record_hint};
use super::game_actions::GameActionItem;
use super::game_history::GameHistory;
use super::news::News;
use super::notes::NoteEdit;
use super::snapshot::Item;
use super::targets::TargetEdit;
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

/// Matches Details in web/src/types.ts.
#[derive(Serialize)]
pub struct Details {
    id: u32,
    name: String,
    /// Thumbnail version and whether it is known to be missing, as in a table row.
    t: u32,
    x: bool,
    /// All tags (the table shows only the first few).
    tags: Vec<Item>,
    fields: Vec<Field>,
    /// The language of the achievement names that came from the API; the list is read again when
    /// it changes.
    achievement_lang: Option<Lang>,
    /// When the achievements' rates were fetched (Unix seconds); the list is read again when it
    /// changes.
    achievement_rates_at: Option<i64>,
    news: News,
    dlc: DlcState,
    /// The value and weight of each score factor, one per line.
    score: String,
    pub(super) history: GameHistory,
    /// The note; None when it was not read, with the reason in note_problem.
    note: Option<NoteEdit>,
    note_problem: Option<String>,
    /// Whether the game is in the play queue.
    queued: bool,
    /// To set the target price with; None when the game has no price here.
    target: Option<TargetEdit>,
    /// Steam's own actions for the game, in menu groups (App::game_actions).
    actions: Vec<Vec<GameActionItem>>,
    /// Same as Ui.
    version: u64,
}

/// Display text of the Steam Deck compatibility level; 0 (unknown) and other values count as no data.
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
    /// Details of a game in the list; None when it is not in the current list (the collection or account changed).
    pub fn details(&self, appid: u32) -> Option<Details> {
        let r = self.rows.iter().find(|r| r.appid == appid)?;
        let cells = cell_texts(r, self.pending_for(appid));
        let news = self.news(appid);
        let mut fields = Vec::new();
        for (column, text) in COLUMNS.into_iter().skip(1).zip(cells) {
            match column.field {
                // Shown separately in the panel, or edited in the note section.
                Some(
                    SortField::Name
                    | SortField::Tag
                    | SortField::Status
                    | SortField::FinishedOn
                    | SortField::MyRating
                    | SortField::MyTag,
                ) => {
                    continue;
                }
                // An owned game has no price to show.
                Some(SortField::Price | SortField::Discount) if !r.price_wanted => continue,
                Some(SortField::Queue) if r.queue.is_none() => continue,
                _ => {}
            }
            fields.push(Field {
                id: column.id,
                label: column_label(column.id),
                value: match column.field {
                    Some(SortField::Players) => self.players_text(r),
                    // The panel asks for the news whatever the table shows.
                    Some(SortField::LastUpdate) => {
                        or_status(r.last_update.map(format_date), news.not_here_yet())
                    }
                    _ if text.is_empty() => t!("value.no_data"),
                    _ => text,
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
        if let Some(friends) = self.friends_with(appid) {
            fields.push(Field {
                id: "friends",
                label: t!("details.friends"),
                value: friends,
            });
        }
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
            achievement_rates_at: self.achievement_rates_at(appid),
            news,
            dlc: self.dlc_state(appid),
            score: self.explain(appid),
            history: self.game_history(appid),
            note,
            note_problem,
            queued: r.queue.is_some(),
            target: self.target_edit(r),
            actions: self.game_actions(appid),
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
    fn the_details_carry_the_game_actions() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let d = serde_json::to_value(app.details(1).unwrap()).unwrap();
        assert_eq!(
            d["actions"],
            serde_json::to_value(app.game_actions(1)).unwrap()
        );
        assert!(!d["actions"].as_array().unwrap().is_empty());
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
                assert_eq!(value(&d, id), Some("無資料"), "{id}"); // cjk-ok: zh-TW wording
            }
            assert_eq!(value(&d, "playtime"), Some("沒玩過")); // cjk-ok: zh-TW wording
            assert_eq!(value(&d, "price"), None, "an owned game lists no price");
            assert!(
                d.note.is_none() && d.note_problem.is_some(),
                "the notes are not read yet"
            );
            assert!(app.details(99).is_none(), "not in the list");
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
                text: "Chapter two".into(),
                ..Note::default()
            };
            app.notes = Source::Ready([(1, note.clone())].into());
            let r = app.rows.iter_mut().find(|r| r.appid == 1).unwrap();
            r.tags = (1..=20)
                .map(|id| Tag {
                    id,
                    name: format!("Tag {id}"),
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
            assert_eq!(d.tags.len(), 20, "all tags");
            assert_eq!(value(&d, "languages"), Some("繁體中文、日文")); // cjk-ok: zh-TW wording
            assert_eq!(value(&d, "steam_deck"), Some("已驗證")); // cjk-ok: zh-TW wording
            assert_eq!(value(&d, "price"), Some("NT$ 80（原價 NT$ 100）")); // cjk-ok: zh-TW wording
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
                    ("score", "分數"),             // cjk-ok: zh-TW wording
                    ("rating", "評價"),            // cjk-ok: zh-TW wording
                    ("players", "線上人數"),       // cjk-ok: zh-TW wording
                    ("updated", "最近更新"),       // cjk-ok: zh-TW wording
                    ("released", "發行日"),        // cjk-ok: zh-TW wording
                    ("playtime", "時數"),          // cjk-ok: zh-TW wording
                    ("recent", "近 30 天"),        // cjk-ok: zh-TW wording
                    ("last_played", "最後玩"),     // cjk-ok: zh-TW wording
                    ("achievements", "成就"),      // cjk-ok: zh-TW wording
                    ("price", "價格"),             // cjk-ok: zh-TW wording
                    ("discount", "折扣"),          // cjk-ok: zh-TW wording
                    ("price_history", "價格紀錄"), // cjk-ok: zh-TW wording
                    ("languages", "語言"),         // cjk-ok: zh-TW wording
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
                [None, Some("不支援"), Some("可遊玩"), Some("已驗證"), None] // cjk-ok: zh-TW wording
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
