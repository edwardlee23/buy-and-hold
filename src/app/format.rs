//! 表格各欄的文字格式。

use chrono::{Local, Offset, TimeZone};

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

/// 遊玩時數：0 顯示「沒玩過」，其餘以小時、一位小數顯示。
pub fn format_playtime(min: u32) -> String {
    if min == 0 {
        t!("playtime.never")
    } else {
        let t = playtime_tenths(min);
        let (_, point) = number_marks();
        t!(
            "playtime.hours",
            hours = format!("{}{point}{}", t / 10, t % 10)
        )
    }
}

/// 近 30 天的遊玩時數：0 顯示「沒玩」，不到 0.1 小時顯示分鐘；earlier 為 true 時
/// 標明可能含更早的時數。
pub fn format_recent(min: u32, earlier: bool) -> String {
    let time = match min {
        0 => t!("recent.none"),
        1..6 => t!("recent.minutes", count = min),
        _ => format_playtime(min),
    };
    if earlier {
        t!("recent.with_earlier", time = time)
    } else {
        time
    }
}

/// With a mark between thousands.
fn group_thousands(n: u32) -> String {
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

/// 評價：`desc（92%，1,234 則）`；評論少於 10 則不顯示百分比。
pub fn format_review(r: &Review) -> String {
    let text = if r.total >= 10 {
        let total = group_thousands(r.total);
        t!(
            "review.summary",
            desc = r.desc,
            percent = r.percent,
            total = total
        )
    } else {
        t!("review.few", desc = r.desc, count = r.total)
    };
    // Without a description, the text would start with the space after it.
    text.trim_start().to_string()
}

/// 成就：`12/40（30%）`；百分比無條件捨去。
pub fn format_achievements(a: &Achievements) -> String {
    t!(
        "achievements.progress",
        unlocked = a.unlocked,
        total = a.total,
        percent = a.percent()
    )
}

/// A price without a discount, in the currency of region; 0 is free.
pub fn format_cents(region: Region, cents: u64) -> String {
    match cents {
        0 => t!("price.free"),
        _ => region.format(cents),
    }
}

/// 價格：免費顯示「免費」；特價時附原價。In the currency of its store region.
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

/// 價格的標示：記錄以來最低、比上次便宜；都不是時為空字串。
pub fn price_mark(t: &PriceTrend) -> String {
    if t.at_low {
        t!("price.at_low")
    } else if t.dropped {
        t!("price.dropped")
    } else {
        String::new()
    }
}

/// 價格欄的滑鼠提示：記錄以來的最低價與開始記錄的日期。
pub fn price_record_hint(t: &PriceTrend) -> String {
    t!(
        "price.record",
        price = format_cents(t.region, t.low_cents),
        date = format_date(t.low_at),
        since = format_date(t.since)
    )
}

/// 折扣：`-60%`；沒有特價是 `0%`。
pub fn format_discount(p: &Price) -> String {
    if p.on_sale() {
        format!("-{}%", p.discount_pct)
    } else {
        "0%".to_string()
    }
}

/// Unix 秒轉本地時區的 YYYY-MM-DD。
pub fn format_date(ts: i64) -> String {
    let offset = Local
        .timestamp_opt(ts, 0)
        .single()
        .map_or(0, |dt| dt.offset().fix().local_minus_utc());
    format_date_with_offset(ts, offset)
}

/// Unix 秒加上時區偏移（秒）後轉 YYYY-MM-DD。
pub fn format_date_with_offset(ts: i64, offset_secs: i32) -> String {
    // Howard Hinnant 的 civil_from_days。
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

/// 各來源是否尚未抓到（快取裡完全沒有紀錄）；尚未抓到顯示「…」，否則顯示「無資料」。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Pending {
    pub details: bool,
    pub reviews: bool,
    pub tags: bool,
    /// 價格（只有 price_wanted 的列）。
    pub price: bool,
}

fn or_status(value: Option<String>, pending: bool) -> String {
    value.unwrap_or_else(|| {
        if pending {
            PENDING.to_string()
        } else {
            t!("value.no_data")
        }
    })
}

/// 註記的狀態欄：狀態名稱，有備註時加「＊」（備註在滑鼠提示）；都沒有時空白。
pub fn format_status(n: &Note) -> String {
    let mut s = n.status.map(|s| s.label()).unwrap_or_default();
    if !n.text.trim().is_empty() {
        s.push_str(&t!("note.text_mark"));
    }
    s
}

/// 各欄顯示文字：縮圖以外的 14 欄。
pub fn cell_texts(r: &GameRow, p: Pending) -> [String; 14] {
    // 已擁有（沒有要價格）的列：價格與折扣欄空白。
    let price = |f: fn(&Price) -> String| {
        if r.price_wanted {
            or_status(r.price.as_ref().map(f), p.price)
        } else {
            String::new()
        }
    };
    // 只顯示權重最高的幾個；篩選仍看全部標籤。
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
        or_status(r.score.map(|s| format!("{s:.0}")), false),
        or_status(tags, p.tags),
        or_status(r.review.as_ref().map(format_review), p.reviews),
        // 最近更新來自本機 appinfo，不必等網路。
        or_status(r.last_update.map(format_date), false),
        // 商店有自訂文字（例如預定的季度）就用它，否則顯示發行日。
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
        // 成就來自本機統計檔，沒有就是無資料。
        or_status(r.achievements.as_ref().map(format_achievements), false),
        // 註記是使用者自己填的，沒填就空白，不顯示「無資料」。
        format_status(&r.note),
        r.note.rating.map(stars).unwrap_or_default(),
        price(format_price),
        price(format_discount),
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
            assert_eq!(format_playtime(0), "沒玩過");
            assert_eq!(format_playtime(750), "12.5 小時");
            assert_eq!(format_playtime(60), "1.0 小時");
            assert_eq!(format_playtime(63), "1.1 小時", "0.05 進位");
            assert_eq!(format_playtime(62), "1.0 小時");
            assert_eq!(format_playtime(u32::MAX), "71582788.3 小時");
        });
    }

    #[test]
    fn review_format() {
        with_lang(Lang::ZhTw, || {
            let r = Review::from_counts("極度好評", 1135, 1234);
            assert_eq!(format_review(&r), "極度好評（92%，1,234 則）");
        });
    }

    #[test]
    fn review_with_few_reviews_has_no_percentage() {
        with_lang(Lang::ZhTw, || {
            let r = Review::from_counts("評論不足", 3, 4);
            assert_eq!(format_review(&r), "評論不足（4 則）");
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
        // 2011-04-18 00:00 UTC 的前一秒
        assert_eq!(format_date_with_offset(1_303_084_799, 0), "2011-04-17");
        assert_eq!(format_date_with_offset(0, 0), "1970-01-01");
        // 2024-02-29 12:00 UTC（閏日）
        assert_eq!(format_date_with_offset(1_709_208_000, 0), "2024-02-29");
    }

    #[test]
    fn local_date_is_well_formed() {
        // 正午 UTC：UTC-11 到 UTC+11 之間都是同一天。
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
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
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
            };
            let t = cell_texts(&r, all_pending);
            // 最近更新來自本機 appinfo，沒有就是無資料，不顯示「…」。
            assert_eq!(t[2..6], ["…", "…", "無資料", "…"]);
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2..6], ["無資料", "無資料", "無資料", "無資料"]);
            assert_eq!(t[1], "無資料", "沒有分數");
            assert_eq!(t[6], "沒玩過");
            assert_eq!((t[7].as_str(), t[8].as_str()), ("無資料", ""));
        });
    }

    #[test]
    fn cells_join_tags_and_format_dates() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            r.tags = tags(&[(1716, "類 Rogue"), (492, "獨立")]);
            r.last_update = Some(1_303_128_000);
            r.last_played = Some(1_303_128_000);
            r.release_date = Some("2011 年 4 月 18 日".into());
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2], "類 Rogue、獨立");
            assert_eq!(t[4], "2011-04-18");
            assert_eq!(t[5], "2011 年 4 月 18 日");
            assert_eq!(t[8], "2011-04-18");
        });
    }

    #[test]
    fn release_cell_uses_timestamp_unless_store_text_given() {
        let mut r = blank_row();
        r.release_ts = Some(1_303_128_000);
        let t = cell_texts(&r, Pending::default());
        assert_eq!(t[5], format_date(1_303_128_000), "沒有文字時顯示發行日");
        r.release_date = Some("2028 年第 1 季".into());
        let t = cell_texts(&r, Pending::default());
        assert_eq!(t[5], "2028 年第 1 季", "商店的自訂文字優先");
    }

    #[test]
    fn note_cells() {
        with_lang(Lang::ZhTw, || {
            use crate::notes::NoteStatus;
            let mut r = blank_row();
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[10].as_str(), t[11].as_str()), ("", ""), "沒設定的欄空白");
            r.note.status = Some(NoteStatus::Playing);
            r.note.rating = Some(4);
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[10].as_str(), t[11].as_str()), ("玩到一半", "★★★★☆"));
            r.note.text = "第二章".into();
            assert_eq!(cell_texts(&r, Pending::default())[10], "玩到一半＊");
            r.note.status = None;
            assert_eq!(cell_texts(&r, Pending::default())[10], "＊", "只有備註");
        });
    }

    #[test]
    fn price_cells() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[12].as_str(), t[13].as_str()), ("", ""), "已擁有：空白");
            r.price_wanted = true;
            let pending = Pending {
                price: true,
                ..Pending::default()
            };
            assert_eq!(cell_texts(&r, pending)[12], "…");
            assert_eq!(cell_texts(&r, Pending::default())[13], "無資料");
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
            assert_eq!(t[12], "NT$ 479（原價 NT$ 1,599）");
            assert_eq!(t[13], "-70%");
            r.price = price(39_800, 39_800, 0);
            let t = cell_texts(&r, Pending::default());
            assert_eq!((t[12].as_str(), t[13].as_str()), ("NT$ 398", "0%"));
            r.price = price(0, 0, 0);
            assert_eq!(cell_texts(&r, Pending::default())[12], "免費");
            assert_eq!(format_cents(Region::Tw, 12_345), "NT$ 123.45");
            // In the currency of the price's region.
            r.price = Some(Price {
                region: Region::De,
                ..price(1_999, 999, 50).unwrap()
            });
            let t = cell_texts(&r, Pending::default());
            assert_eq!(
                (t[12].as_str(), t[13].as_str()),
                ("9,99 €（原價 19,99 €）", "-50%")
            );
            r.price = Some(Price {
                region: Region::Us,
                ..price(0, 0, 0).unwrap()
            });
            assert_eq!(cell_texts(&r, Pending::default())[12], "免費");
        });
    }

    #[test]
    fn achievements_cell() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            assert_eq!(cell_texts(&r, Pending::default())[9], "無資料");
            r.achievements = Some(Achievements {
                unlocked: 12,
                total: 40,
            });
            assert_eq!(cell_texts(&r, Pending::default())[9], "12/40（30%）");
            r.achievements = Some(Achievements {
                unlocked: 199,
                total: 200,
            });
            assert_eq!(cell_texts(&r, Pending::default())[9], "199/200（99%）");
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
            assert_eq!(price_mark(&t(true, true)), "史低（記錄以來）");
            assert_eq!(price_mark(&t(false, true)), "降價");
            assert_eq!(price_mark(&t(false, false)), "");
            let hint = price_record_hint(&t(false, false));
            assert!(hint.starts_with("記錄以來最低：NT$ 80（2011-04-18）\n從 2011-04-17 開始記錄"));
            let jp = PriceTrend {
                region: Region::Jp,
                ..t(false, false)
            };
            assert!(price_record_hint(&jp).starts_with("記錄以來最低：¥ 80（"));
        });
    }

    #[test]
    fn recent_cell() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            for (min, want) in [
                (0, "沒玩"),
                (2, "2 分鐘"),
                (6, "0.1 小時"),
                (90, "1.5 小時"),
            ] {
                r.recent_min = Some(min);
                assert_eq!(cell_texts(&r, Pending::default())[7], want);
            }
        });
    }

    #[test]
    fn score_cell_is_rounded() {
        let mut r = blank_row();
        r.score = Some(86.6);
        assert_eq!(cell_texts(&r, Pending::default())[1], "87");
    }

    #[test]
    fn cells_show_only_first_tags() {
        with_lang(Lang::ZhTw, || {
            let mut r = blank_row();
            r.tags = tags(&[
                (1, "一"),
                (2, "二"),
                (3, "三"),
                (4, "四"),
                (5, "五"),
                (6, "六"),
            ]);
            let t = cell_texts(&r, Pending::default());
            assert_eq!(t[2], "一、二、三、四、五");
        });
    }

    #[test]
    fn times_in_english() {
        for (min, want) in [(0, "Never played"), (60, "1.0 hours"), (750, "12.5 hours")] {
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
        assert_eq!(t[9], "12/40 (30%)");
        assert_eq!(t[10], "Playing*");
        for (positive, total, want) in [
            (0, 0, "Mixed (0 reviews)"),
            (1, 1, "Mixed (1 review)"),
            (1, 2, "Mixed (2 reviews)"),
            (1135, 1234, "Mixed (92%, 1,234 reviews)"),
        ] {
            let review = Review::from_counts("Mixed", positive, total);
            assert_eq!(format_review(&review), want);
        }
        assert_eq!(format_review(&Review::from_counts("", 1, 1)), "(1 review)");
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
