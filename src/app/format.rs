//! Text format of each table column.

use chrono::{Local, Offset, TimeZone};
use serde::Serialize;

use crate::history::PriceTrend;
use crate::i18n::{Lang, join, lang};
use crate::model::{Achievements, GameRow, Note, Price, Review, playtime_tenths};
use crate::notes::stars;
use crate::region::Region;
use crate::t;
use crate::tag_names::SHOWN_TAGS;

const PENDING: &str = "…";

/// The marks between thousands and before decimals.
fn number_marks() -> (char, char) {
    match lang() {
        Lang::De => ('.', ','),
        _ => (',', '.'),
    }
}

/// Play time: 0 shows "never played", less than 0.1 hours shows minutes ("0.0 hours" would read as
/// never played), anything else is in hours with one decimal.
pub fn format_playtime(min: u32) -> String {
    match min {
        0 => t!("playtime.never"),
        1..6 => t!("recent.minutes", count = min),
        _ => {
            let t = playtime_tenths(min);
            let (_, point) = number_marks();
            t!(
                "playtime.hours",
                hours = format!("{}{point}{}", t / 10, t % 10)
            )
        }
    }
}

/// Play time over the last 30 days: as format_playtime, but 0 shows "not played"; when earlier is true
/// it says the hours may include earlier ones.
pub fn format_recent(min: u32, earlier: bool) -> String {
    let time = match min {
        0 => t!("recent.none"),
        _ => format_playtime(min),
    };
    if earlier {
        t!("recent.with_earlier", time = time)
    } else {
        time
    }
}

/// With a mark between thousands.
pub(super) fn group_thousands(n: u32) -> String {
    let (mark, _) = number_marks();
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(mark);
        }
        out.push(c);
    }
    out
}

/// Rating: `92% · desc (1,234 reviews)`, the percentage first so a narrow column or a card cuts
/// off the end and not the number; with fewer than 10 reviews there is no percentage.
pub fn format_review(r: &Review) -> String {
    let text = if r.total >= MIN_RATED_REVIEWS {
        let total = group_thousands(r.total);
        if r.desc.is_empty() {
            t!("review.percent", percent = r.percent, total = total)
        } else {
            t!(
                "review.summary",
                desc = r.desc,
                percent = r.percent,
                total = total
            )
        }
    } else {
        t!("review.few", desc = r.desc, count = r.total)
    };
    // Without a description, the text would start with the space after it.
    text.trim_start().to_string()
}

/// Below this many reviews there is no percentage and no rating class, as on Steam.
const MIN_RATED_REVIEWS: u32 = 10;

/// Steam's rating class of a review summary, which the front end colours as Steam does; the text
/// stays the source of meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewClass {
    Positive,
    Mixed,
    Negative,
}

/// Steam's bands: 70% and up is positive, 40% to 69% mixed, below 40% negative; none with too
/// few reviews to have a percentage.
pub fn review_class(r: &Review) -> Option<ReviewClass> {
    if r.total < MIN_RATED_REVIEWS {
        None
    } else if r.percent >= 70 {
        Some(ReviewClass::Positive)
    } else if r.percent >= 40 {
        Some(ReviewClass::Mixed)
    } else {
        Some(ReviewClass::Negative)
    }
}

/// Achievements: `12/40 (30%)`; the percentage is rounded down.
pub fn format_achievements(a: &Achievements) -> String {
    t!(
        "achievements.progress",
        unlocked = a.unlocked,
        total = a.total,
        percent = a.percent()
    )
}

/// How many of all players have an achievement, from its percentage: `4.9% of players`.
pub(super) fn format_rate(percent: f64) -> String {
    let (_, point) = number_marks();
    t!(
        "achievements.rate",
        percent = format!("{percent:.1}").replace('.', &point.to_string())
    )
}

/// A price without a discount, in the currency of region; 0 is free.
pub fn format_cents(region: Region, cents: u64) -> String {
    match cents {
        0 => t!("price.free"),
        _ => region.format(cents),
    }
}

/// Price: free shows "free"; on sale the original price is added. In the currency of its store region.
pub fn format_price(p: &Price) -> String {
    if p.final_cents > 0 && p.on_sale() {
        t!(
            "price.sale",
            price = p.region.format(p.final_cents),
            original = p.region.format(p.original_cents)
        )
    } else {
        format_cents(p.region, p.final_cents)
    }
}

/// The mark of a row's price: at the user's target, else what price_mark says.
pub fn row_mark(r: &GameRow) -> String {
    if r.at_target() {
        t!("price.at_target")
    } else {
        r.price_trend.as_ref().map(price_mark).unwrap_or_default()
    }
}

/// Tooltip of the price column: the price records and the user's target, as far as there are any.
pub fn price_hint(r: &GameRow) -> Option<String> {
    let record = r.price_trend.as_ref().map(price_record_hint);
    let target = (r.target).map(|t| {
        t!(
            "target.hint",
            price = format_cents(t.region, t.cents.into())
        )
    });
    let lines: Vec<String> = record.into_iter().chain(target).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Price mark: the lowest since recording started, or cheaper than last time; an empty string when neither.
fn price_mark(t: &PriceTrend) -> String {
    if t.at_low {
        t!("price.at_low")
    } else if t.dropped {
        t!("price.dropped")
    } else {
        String::new()
    }
}

/// The lowest price since recording started and the date recording started.
pub fn price_record_hint(t: &PriceTrend) -> String {
    t!(
        "price.record",
        price = format_cents(t.region, t.low_cents),
        date = format_date(t.low_at),
        since = format_date(t.since)
    )
}

/// Discount: `-60%`; `0%` when not on sale.
pub fn format_discount(p: &Price) -> String {
    if p.on_sale() {
        format!("-{}%", p.discount_pct)
    } else {
        "0%".to_string()
    }
}

/// Unix seconds to YYYY-MM-DD in the local time zone.
pub fn format_date(ts: i64) -> String {
    let offset = Local
        .timestamp_opt(ts, 0)
        .single()
        .map_or(0, |dt| dt.offset().fix().local_minus_utc());
    format_date_with_offset(ts, offset)
}

/// Unix seconds plus a time zone offset (seconds) to YYYY-MM-DD.
pub fn format_date_with_offset(ts: i64, offset_secs: i32) -> String {
    // Howard Hinnant's civil_from_days.
    let local = ts.saturating_add(i64::from(offset_secs));
    let z = local.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whether each source is not fetched yet (no record at all in the cache); not fetched yet shows "…", else "no data".
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Pending {
    pub details: bool,
    pub reviews: bool,
    pub tags: bool,
    /// Price (only for rows with price_wanted).
    pub price: bool,
    /// Number of players now (none less than a day old).
    pub players: bool,
    /// The news that the last update comes from when appinfo has none.
    pub updated: bool,
}

pub(super) fn or_status(value: Option<String>, pending: bool) -> String {
    value.unwrap_or_else(|| {
        if pending {
            PENDING.to_string()
        } else {
            t!("value.no_data")
        }
    })
}

/// The note status column: the status name, with a full-width asterisk when there is a comment (the comment is in the tooltip);
/// blank when neither.
pub fn format_status(n: &Note) -> String {
    let mut s = n.status.map(|s| s.label()).unwrap_or_default();
    if !n.text.trim().is_empty() {
        s.push_str(&t!("note.text_mark"));
    }
    s
}

/// The score in whole points, kept within 0 to 100: how full its bar is.
pub fn score_share(score: f64) -> u8 {
    score.round().clamp(0.0, 100.0) as u8
}

/// Text of each column: the 18 columns other than the thumbnail.
pub fn cell_texts(r: &GameRow, p: Pending) -> [String; 18] {
    // Owned rows (no price wanted): the price and discount columns are blank.
    let price = |f: fn(&Price) -> String| {
        if r.price_wanted {
            or_status(r.price.as_ref().map(f), p.price)
        } else {
            String::new()
        }
    };
    // Show only the tags with the highest weight; the filter still checks all tags.
    let tags = (!r.tags.is_empty()).then(|| {
        let shown: Vec<_> = r
            .tags
            .iter()
            .take(SHOWN_TAGS)
            .map(|t| t.name.clone())
            .collect();
        join(&shown)
    });
    [
        r.name.clone(),
        // From score_share, so the number and its bar always agree.
        // It waits for the reviews when they count.
        or_status(r.score.map(|s| score_share(s).to_string()), p.reviews),
        or_status(tags, p.tags),
        or_status(r.review.as_ref().map(format_review), p.reviews),
        // 0 is a count too.
        or_status(r.players.map(group_thousands), p.players),
        or_status(r.last_update.map(format_date), p.updated),
        // Use the store's own text when it has one (a planned quarter, say), else the release date.
        or_status(
            r.release_date
                .clone()
                .or_else(|| r.release_ts.map(format_date)),
            p.details,
        ),
        format_playtime(r.playtime_min),
        or_status(
            r.recent_min.map(|m| format_recent(m, r.recent_earlier)),
            false,
        ),
        r.last_played.map(format_date).unwrap_or_default(),
        // Achievements come from the local stats file; without it there is no data.
        or_status(r.achievements.as_ref().map(format_achievements), false),
        // The note is what the user typed; without one it is blank, not "no data".
        format_status(&r.note),
        (r.note.finished_day()).map_or_else(String::new, |d| d.to_string()),
        r.note.rating.map(stars).unwrap_or_default(),
        join(&r.my_tags),
        price(format_price),
        price(format_discount),
        r.queue.map_or_else(String::new, |place| place.to_string()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::model::Tag;

    #[test]
    fn playtime_format() {
        with_lang(Lang::ZhTw, || {
            assert_eq!(format_playtime(0), "沒玩過"); // cjk-ok: zh-TW wording
            assert_eq!(format_playtime(750), "12.5 小時"); // cjk-ok: zh-TW wording
            assert_eq!(format_playtime(60), "1.0 小時"); // cjk-ok: zh-TW wording
            assert_eq!(format_playtime(63), "1.1 小時", "0.05 進位"); // cjk-ok: zh-TW wording
            assert_eq!(format_playtime(62), "1.0 小時"); // cjk-ok: zh-TW wording
            assert_eq!(format_playtime(u32::MAX), "71582788.3 小時"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn review_format() {
        with_lang(Lang::ZhTw, || {
            let r = Review::from_counts("極度好評", 1135, 1234); // cjk-ok: zh-TW sample review
            assert_eq!(format_review(&r), "92% · 極度好評（1,234 則）"); // cjk-ok: zh-TW wording
            let r = Review::from_counts("", 1135, 1234);
            assert_eq!(format_review(&r), "92%（1,234 則）"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn review_class_follows_steams_bands() {
        let class = |positive, total| review_class(&Review::from_counts("", positive, total));
        // Fewer than 10 reviews have no class, whatever the share.
        assert_eq!(class(0, 0), None);
        assert_eq!(class(9, 9), None);
        assert_eq!(class(0, 9), None);
        for (percent, want) in [
            (100, ReviewClass::Positive),
            (70, ReviewClass::Positive),
            (69, ReviewClass::Mixed),
            (40, ReviewClass::Mixed),
            (39, ReviewClass::Negative),
            (0, ReviewClass::Negative),
        ] {
            let r = Review {
                desc: String::new(),
                percent,
                positive: 0,
                total: 10,
            };
            assert_eq!(review_class(&r), Some(want), "{percent}%");
        }
        assert_eq!(serde_json::to_value(ReviewClass::Mixed).unwrap(), "mixed");
    }

    #[test]
    fn review_with_few_reviews_has_no_percentage() {
        with_lang(Lang::ZhTw, || {
            let r = Review::from_counts("評論不足", 3, 4); // cjk-ok: zh-TW sample review
            assert_eq!(format_review(&r), "評論不足（4 則）"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn thousands_grouping() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn date_format_applies_offset() {
        assert_eq!(
            format_date_with_offset(1_700_000_000, 8 * 3600),
            "2023-11-15"
        );
        assert_eq!(format_date_with_offset(1_700_000_000, 0), "2023-11-14");
        assert_eq!(
            format_date_with_offset(1_700_000_000, -10 * 3600),
            "2023-11-14"
        );
        // One second before 2011-04-18 00:00 UTC
        assert_eq!(format_date_with_offset(1_303_084_799, 0), "2011-04-17");
        assert_eq!(format_date_with_offset(0, 0), "1970-01-01");
        // 2024-02-29 12:00 UTC (a leap day)
        assert_eq!(format_date_with_offset(1_709_208_000, 0), "2024-02-29");
    }

    #[test]
    fn local_date_is_well_formed() {
        // Noon UTC: the same day from UTC-11 to UTC+11.
        let s = format_date(1_303_128_000);
        assert_eq!(s.len(), 10);
        assert!(s.starts_with("2011-04-1"));
    }

    fn tags(v: &[(u32, &str)]) -> Vec<Tag> {
        v.iter()
            .map(|(id, name)| Tag {
                id: *id,
                name: name.to_string(),
            })
            .collect()
    }

    fn blank_row() -> GameRow {
        GameRow {
            appid: 1,
            name: "G".into(),
            kind: None,
            tags: vec![],
            review: None,
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            note: Default::default(),
            my_tags: Vec::new(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            players: None,
            price_trend: None,
            target: None,
            queue: None,
            score: None,
        }
    }

    #[test]
    fn cells_distinguish_pending_from_no_data() {
        with_lang(Lang::ZhTw, || {
            let r = blank_row();
            let all_pending = Pending {
                details: true,
                reviews: true,
                tags: true,
                price: true,
                players: true,
                updated: true,
            };
            let t = cell_texts(&r, all_pending);
            assert_eq!(t[1..7], ["…"; 6]);
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2..7], ["無資料"; 5]); // cjk-ok: zh-TW wording
            assert_eq!(t[1], "無資料", "沒有分數"); // cjk-ok: zh-TW wording
            assert_eq!(t[7], "沒玩過"); // cjk-ok: zh-TW wording
            assert_eq!((t[8].as_str(), t[9].as_str()), ("無資料", "")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn players_cell_has_thousands_and_shows_zero() {
        let cell = |players| {
            let r = GameRow {
                players,
                ..blank_row()
            };
            cell_texts(&r, Pending::default())[4].clone()
        };
        assert_eq!(cell(Some(1_234_567)), "1,234,567");
        assert_eq!(cell(Some(0)), "0");
        assert_eq!(cell(None), "No data");
        with_lang(Lang::De, || {
            assert_eq!(cell(Some(1_234_567)), "1.234.567");
        });
    }

    #[test]
    fn cells_join_tags_and_format_dates() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            r.tags = tags(&[(1716, "類 Rogue"), (492, "獨立")]); // cjk-ok: zh-TW sample tags
            r.last_update = Some(1_303_128_000);
            r.last_played = Some(1_303_128_000);
            r.release_date = Some("2011 年 4 月 18 日".into()); // cjk-ok: zh-TW store sample
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2], "類 Rogue、獨立"); // cjk-ok: zh-TW wording
            assert_eq!(t[5], "2011-04-18");
            assert_eq!(t[6], "2011 年 4 月 18 日"); // cjk-ok: zh-TW wording
            assert_eq!(t[9], "2011-04-18");
        });
    }

    #[test]
    fn release_cell_uses_timestamp_unless_store_text_given() {
        let mut r = blank_row();
        r.release_ts = Some(1_303_128_000);
        let t = cell_texts(&r, Pending::default());
        assert_eq!(
            t[6],
            format_date(1_303_128_000),
            "the release date without a text"
        );
        r.release_date = Some("Q1 2028".into());
        let t = cell_texts(&r, Pending::default());
        assert_eq!(t[6], "Q1 2028", "the store's own text wins");
    }

    #[test]
    fn note_cells() {
        with_lang(Lang::ZhTw, || {
            use crate::notes::NoteStatus;
            let mut r = blank_row();
            let t = cell_texts(&r, Pending::default());
            assert_eq!(
                (t[11].as_str(), t[12].as_str(), t[13].as_str()),
                ("", "", ""),
                "unset columns are blank"
            );
            r.note.status = Some(NoteStatus::Playing);
            r.note.rating = Some(4);
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[11].as_str(), t[13].as_str()), ("玩到一半", "★★★★☆")); // cjk-ok: zh-TW wording
            r.note.text = "Chapter two".into();
            assert_eq!(cell_texts(&r, Pending::default())[11], "玩到一半＊"); // cjk-ok: zh-TW wording
            r.note.status = None;
            assert_eq!(cell_texts(&r, Pending::default())[11], "＊", "只有備註"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn the_finish_day_is_shown_while_the_game_is_finished() {
        use crate::notes::NoteStatus;
        let mut r = blank_row();
        r.note.finished_on = chrono::NaiveDate::from_ymd_opt(2026, 3, 4);
        for (status, want) in [
            (Some(NoteStatus::Finished), "2026-03-04"),
            (Some(NoteStatus::Playing), ""),
            (None, ""),
        ] {
            r.note.status = status;
            assert_eq!(cell_texts(&r, Pending::default())[12], want);
        }
    }

    #[test]
    fn own_tags_cell() {
        let mut r = blank_row();
        assert_eq!(cell_texts(&r, Pending::default())[14], "");
        r.my_tags = vec!["Deck".into(), "short".into()];
        assert_eq!(cell_texts(&r, Pending::default())[14], "Deck, short");
    }

    #[test]
    fn price_cells() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[15].as_str(), t[16].as_str()), ("", ""), "owned: blank");
            r.price_wanted = true;
            let pending = Pending {
                price: true,
                ..Pending::default()
            };
            assert_eq!(cell_texts(&r, pending)[15], "…");
            assert_eq!(cell_texts(&r, Pending::default())[16], "無資料"); // cjk-ok: zh-TW wording
            let price = |original_cents, final_cents, discount_pct| {
                Some(Price {
                    region: Region::Tw,
                    original_cents,
                    final_cents,
                    discount_pct,
                    updated: None,
                })
            };
            r.price = price(159_900, 47_900, 70);
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[15], "NT$ 479（原價 NT$ 1,599）"); // cjk-ok: zh-TW wording
            assert_eq!(t[16], "-70%");
            r.price = price(39_800, 39_800, 0);
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[15].as_str(), t[16].as_str()), ("NT$ 398", "0%"));
            r.price = price(0, 0, 0);
            assert_eq!(cell_texts(&r, Pending::default())[15], "免費"); // cjk-ok: zh-TW wording
            assert_eq!(format_cents(Region::Tw, 12_345), "NT$ 123.45");
            // In the currency of the price's region.
            r.price = Some(Price {
                region: Region::De,
                ..price(1_999, 999, 50).unwrap()
            });
            let t = cell_texts(&r, Pending::default());
            assert_eq!(
                (t[15].as_str(), t[16].as_str()),
                ("9,99 €（原價 19,99 €）", "-50%") // cjk-ok: zh-TW wording
            );
            r.price = Some(Price {
                region: Region::Us,
                ..price(0, 0, 0).unwrap()
            });
            assert_eq!(cell_texts(&r, Pending::default())[15], "免費"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn achievements_cell() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            assert_eq!(cell_texts(&r, Pending::default())[10], "無資料"); // cjk-ok: zh-TW wording
            r.achievements = Some(Achievements {
                unlocked: 12,
                total: 40,
            });
            assert_eq!(cell_texts(&r, Pending::default())[10], "12/40（30%）"); // cjk-ok: zh-TW wording
            r.achievements = Some(Achievements {
                unlocked: 199,
                total: 200,
            });
            assert_eq!(cell_texts(&r, Pending::default())[10], "199/200（99%）"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn rates_have_one_decimal() {
        let shown = [0.0, 4.900_000_095, 62.0, 100.0].map(format_rate);
        assert_eq!(
            shown,
            [
                "0.0% of players",
                "4.9% of players",
                "62.0% of players",
                "100.0% of players"
            ]
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(format_rate(4.9), "4.9% 的玩家解鎖"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn price_marks_and_hint() {
        with_lang(Lang::ZhTw, || {
            let t = |at_low, dropped| PriceTrend {
                region: Region::Tw,
                low_cents: 8_000,
                low_at: 1_303_128_000,
                since: 1_303_041_600,
                at_low,
                dropped,
            };
            assert_eq!(price_mark(&t(true, true)), "史低（記錄以來）"); // cjk-ok: zh-TW wording
            assert_eq!(price_mark(&t(false, true)), "降價"); // cjk-ok: zh-TW wording
            assert_eq!(price_mark(&t(false, false)), "");
            let hint = price_record_hint(&t(false, false));
            assert!(hint.starts_with("記錄以來最低：NT$ 80（2011-04-18）\n從 2011-04-17 開始記錄")); // cjk-ok: zh-TW wording
            let jp = PriceTrend {
                region: Region::Jp,
                ..t(false, false)
            };
            assert!(price_record_hint(&jp).starts_with("記錄以來最低：¥ 80（")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn recent_cell() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            for (min, want) in [
                (0, "沒玩"),      // cjk-ok: zh-TW wording
                (2, "2 分鐘"),    // cjk-ok: zh-TW wording
                (6, "0.1 小時"),  // cjk-ok: zh-TW wording
                (90, "1.5 小時"), // cjk-ok: zh-TW wording
            ] {
                r.recent_min = Some(min);
                assert_eq!(cell_texts(&r, Pending::default())[8], want);
            }
        });
    }

    #[test]
    fn score_cell_is_rounded() {
        let mut r = blank_row();
        r.score = Some(86.6);
        assert_eq!(cell_texts(&r, Pending::default())[1], "87");
        // At an exact half the text and the bar agree.
        r.score = Some(86.5);
        assert_eq!(cell_texts(&r, Pending::default())[1], "87");
        assert_eq!(score_share(86.5), 87);
    }

    #[test]
    fn score_share_is_whole_points_within_the_bar() {
        assert_eq!(score_share(86.6), 87);
        assert_eq!(score_share(86.4), 86);
        assert_eq!(score_share(0.0), 0);
        assert_eq!(score_share(100.0), 100);
        assert_eq!(score_share(-3.0), 0);
        assert_eq!(score_share(130.0), 100);
    }

    #[test]
    fn cells_show_only_first_tags() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            r.tags = tags(&[
                (1, "Puzzle"),
                (2, "Action"),
                (3, "Strategy"),
                (4, "Indie"),
                (5, "Casual"),
                (6, "RPG"),
            ]);
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2], "Puzzle、Action、Strategy、Indie、Casual"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn times_in_english() {
        for (min, want) in [
            (0, "Never played"),
            (1, "1 minute"),
            (2, "2 minutes"),
            (3, "3 minutes"),
            (5, "5 minutes"),
            (6, "0.1 hours"),
            (60, "1.0 hours"),
            (750, "12.5 hours"),
        ] {
            assert_eq!(format_playtime(min), want);
        }
        for (min, want) in [
            (0, "Not played"),
            (1, "1 minute"),
            (2, "2 minutes"),
            (6, "0.1 hours"),
        ] {
            assert_eq!(format_recent(min, false), want);
        }
        assert_eq!(format_recent(90, true), "1.5 hours (incl. earlier)");
    }

    #[test]
    fn cells_in_english() {
        let mut r = blank_row();
        assert_eq!(cell_texts(&r, Pending::default())[2], "No data");
        r.tags = tags(&[(1716, "Roguelike"), (492, "Indie")]);
        r.achievements = Some(Achievements {
            unlocked: 12,
            total: 40,
        });
        r.note.status = Some(crate::notes::NoteStatus::Playing);
        r.note.text = "Chapter 2".into();
        let t = cell_texts(&r, Pending::default());
        assert_eq!(t[2], "Roguelike, Indie");
        assert_eq!(t[10], "12/40 (30%)");
        assert_eq!(t[11], "Playing*");
        for (positive, total, want) in [
            (0, 0, "Mixed (0 reviews)"),
            (1, 1, "Mixed (1 review)"),
            (1, 2, "Mixed (2 reviews)"),
            (1135, 1234, "92% · Mixed (1,234 reviews)"),
            (9, 10, "90% · Mixed (10 reviews)"),
        ] {
            let review = Review::from_counts("Mixed", positive, total);
            assert_eq!(format_review(&review), want);
        }
        assert_eq!(format_review(&Review::from_counts("", 1, 1)), "(1 review)");
        assert_eq!(
            format_review(&Review::from_counts("", 9, 10)),
            "90% (10 reviews)"
        );
    }

    #[test]
    fn prices_in_english() {
        let price = |original_cents, final_cents, discount_pct| {
            format_price(&Price {
                region: Region::Tw,
                original_cents,
                final_cents,
                discount_pct,
                updated: None,
            })
        };
        assert_eq!(price(159_900, 47_900, 70), "NT$ 479 (was NT$ 1,599)");
        assert_eq!(price(47_900, 47_900, 0), "NT$ 479");
        assert_eq!(price(0, 0, 0), "Free");
        assert_eq!(price(47_900, 0, 100), "Free");
        let trend = |low_cents, at_low, dropped| PriceTrend {
            region: Region::Tw,
            low_cents,
            low_at: 1_303_128_000,
            since: 1_303_041_600,
            at_low,
            dropped,
        };
        assert_eq!(price_mark(&trend(0, true, true)), "Lowest recorded");
        assert_eq!(price_mark(&trend(0, false, true)), "Price drop");
        assert_eq!(price_mark(&trend(0, false, false)), "");
        let (low_at, since) = (format_date(1_303_128_000), format_date(1_303_041_600));
        for (cents, low) in [(8_000, "NT$ 80"), (0, "Free")] {
            assert_eq!(
                price_record_hint(&trend(cents, false, false)),
                format!(
                    "Lowest recorded price: {low} ({low_at})\n\
                     Recorded since {since}; earlier prices are unknown"
                )
            );
        }
    }

    #[test]
    fn german_numbers_swap_point_and_comma() {
        with_lang(Lang::De, || {
            assert_eq!(format_playtime(750), "12,5 Std.");
            assert_eq!(group_thousands(1_234_567), "1.234.567");
            assert_eq!(format_rate(4.9), "4,9 % der Spieler");
        });
        // A price is written by its store region alone, whatever the language.
        for lang in Lang::ALL {
            with_lang(lang, || {
                assert_eq!(format_cents(Region::Tw, 123_456), "NT$ 1,234.56");
                assert_eq!(format_cents(Region::De, 123_456), "1.234,56 €");
            });
        }
    }
}
