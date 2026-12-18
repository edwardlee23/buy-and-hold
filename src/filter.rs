//! 自訂篩選的額外條件：已安裝、功能與硬體、語言、數值門檻。
//!
//! 已安裝、功能、語言的判斷共用動態收藏的 `Cond`，語意和 Steam 一致。

use std::collections::HashSet;
use std::ops::Range;

use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone};

use crate::model::{Filter, GameRow};
use crate::region::Region;
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{Cond, GameFacts};
use crate::t;

/// Gives a label in the current language.
pub type Label = fn() -> String;

/// The choices of the feature filter: option numbers of group 3 of dynamic collections.
pub const FEATURE_OPTIONS: [(u32, Label); 14] = [
    (12, || t!("feature.deck_verified")),
    (13, || t!("feature.deck_playable")),
    (14, || t!("feature.deck_not_unsupported")),
    (1, || t!("feature.controller_full")),
    (2, || t!("feature.controller_partial")),
    (7, || t!("feature.single_player")),
    (8, || t!("feature.multi_player")),
    (9, || t!("feature.co_op")),
    (27, || t!("feature.shared_screen")),
    // A product name, the same in every language.
    (11, || "Remote Play Together".into()),
    (6, || t!("feature.achievements")),
    (4, || t!("feature.trading_cards")),
    (5, || t!("feature.workshop")),
    (10, || t!("feature.cloud")),
];

/// The choices of the language filter: Steam's language numbers (indexes of appinfo::LANGUAGES).
pub const LANGUAGE_OPTIONS: [(u32, Label); 31] = [
    (7, || t!("language.tchinese")),
    (6, || t!("language.schinese")),
    (0, || t!("language.english")),
    (10, || t!("language.japanese")),
    (4, || t!("language.koreana")),
    (1, || t!("language.german")),
    (2, || t!("language.french")),
    (3, || t!("language.italian")),
    (5, || t!("language.spanish")),
    (27, || t!("language.latam")),
    (11, || t!("language.portuguese")),
    (22, || t!("language.brazilian")),
    (8, || t!("language.russian")),
    (9, || t!("language.thai")),
    (12, || t!("language.polish")),
    (13, || t!("language.danish")),
    (14, || t!("language.dutch")),
    (15, || t!("language.finnish")),
    (16, || t!("language.norwegian")),
    (17, || t!("language.swedish")),
    (18, || t!("language.hungarian")),
    (19, || t!("language.czech")),
    (20, || t!("language.romanian")),
    (21, || t!("language.turkish")),
    (23, || t!("language.bulgarian")),
    (24, || t!("language.greek")),
    (25, || t!("language.arabic")),
    (26, || t!("language.ukrainian")),
    (28, || t!("language.vietnamese")),
    (30, || t!("language.indonesian")),
    (31, || t!("language.malay")),
];

/// 篩選需要的本機資料；None 表示讀不到，相關條件不套用。
#[derive(Clone, Copy, Debug, Default)]
pub struct FilterContext<'a> {
    pub meta: Option<&'a AppMetaMap>,
    pub installed: Option<&'a HashSet<u32>>,
    /// The store region whose prices the rows have.
    pub region: Region,
}

impl Filter {
    /// 「更多篩選」裡生效的條件數（不含原有的沒玩過、非遊戲、標籤）。
    pub fn extra_count(&self) -> usize {
        usize::from(self.installed_only)
            + self.hidden_statuses.len()
            + self.features.len()
            + self.languages.len()
            + [
                self.min_rating.is_some(),
                self.min_reviews.is_some(),
                self.year_from.is_some(),
                self.year_to.is_some(),
                self.hours_min.is_some(),
                self.hours_max.is_some(),
                self.achievements_min.is_some(),
                self.achievements_max.is_some(),
                self.on_sale_only,
                self.at_low_only,
                self.price_max.is_some(),
            ]
            .iter()
            .filter(|b| **b)
            .count()
    }

    /// 清掉「更多篩選」的條件。
    pub fn clear_extra(&mut self) {
        *self = Filter {
            unplayed_only: self.unplayed_only,
            show_non_games: self.show_non_games,
            tag_ids: std::mem::take(&mut self.tag_ids),
            tags_all: self.tags_all,
            tag_excluded: std::mem::take(&mut self.tag_excluded),
            legacy_tags: std::mem::take(&mut self.legacy_tags),
            name_query: std::mem::take(&mut self.name_query),
            ..Filter::default()
        };
    }
}

/// 因為讀不到資料而暫不套用的條件說明；都能套用時為 None。
/// Also the price limit of another store region, which is kept as it is until that region
/// comes back.
pub fn unavailable_note(f: &Filter, ctx: &FilterContext) -> Option<String> {
    let no_appinfo = ctx.meta.is_none() && !(f.features.is_empty() && f.languages.is_empty());
    let no_install_data = ctx.installed.is_none() && f.installed_only;
    let data = match (no_appinfo, no_install_data) {
        (true, true) => Some(t!("filter.no_appinfo_or_install_data")),
        (true, false) => Some(t!("filter.no_appinfo")),
        (false, true) => Some(t!("filter.no_install_data")),
        (false, false) => None,
    };
    let price = (f.price_max_region())
        .filter(|r| *r != ctx.region)
        .map(|r| t!("filter.price_other_region", currency = r.currency_name()));
    match (data, price) {
        (Some(data), Some(price)) => Some(format!("{data} {price}")),
        (data, price) => data.or(price),
    }
}

/// 發行日在本機時區的年份。
fn release_year(ts: i64) -> Option<i32> {
    Local.timestamp_opt(ts, 0).single().map(|d| d.year())
}

/// chrono 能表示的時間範圍（Unix 秒，含端點）；範圍外的時間換算不出年份。
const MIN_TS: i64 = chrono::DateTime::<chrono::Utc>::MIN_UTC.timestamp();
const MAX_TS: i64 = chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp();

/// 年份到了 year 的第一個時間（Unix 秒）；可表示的範圍內都不到時為 MAX_TS + 1。
/// 用 year_of 二分搜尋，不直接建構當地的 1/1 00:00：有些時區那一刻不存在或出現兩次。
fn year_start(year: i32, year_of: impl Fn(i64) -> Option<i32>) -> i64 {
    // 時差不到一天，所以界線在 UTC 1/1 前後一天內；超出曆法範圍的年份搜整個範圍。
    let (mut lo, mut hi) = match NaiveDate::from_ymd_opt(year, 1, 1) {
        Some(d) => {
            let utc = d.and_time(NaiveTime::MIN).and_utc().timestamp();
            ((utc - 86_400).max(MIN_TS), (utc + 86_400).min(MAX_TS + 1))
        }
        None => (MIN_TS, MAX_TS + 1),
    };
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if year_of(mid).is_some_and(|y| y >= year) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// 起訖填反時當成 [小, 大]，不讓表格全空；年份、時數與成就共用。
fn ordered<T: PartialOrd>(from: Option<T>, to: Option<T>) -> (Option<T>, Option<T>) {
    match (from, to) {
        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
        range => range,
    }
}

/// 年份條件換成時間範圍，每列只要比整數；沒有年份條件時為 None。
fn release_range(
    from: Option<i32>,
    to: Option<i32>,
    year_of: impl Fn(i64) -> Option<i32>,
) -> Option<Range<i64>> {
    if from.is_none() && to.is_none() {
        return None;
    }
    let (from, to) = ordered(from, to);
    let start = from.map_or(MIN_TS, |y| year_start(y, &year_of));
    // 到 to 那年的最後一刻，也就是隔年開始之前。
    let end = to
        .and_then(|y| y.checked_add(1))
        .map_or(MAX_TS + 1, |y| year_start(y, &year_of));
    Some(start..end)
}

/// 「更多篩選」裡發行年份條件的時間範圍；篩選開始時算一次，交給每列的 extra_matches。
pub(crate) fn release_bounds(f: &Filter) -> Option<Range<i64>> {
    release_range(f.year_from, f.year_to, release_year)
}

/// 有設定的門檻：值沒有資料時不符合。
fn at_least<T: PartialOrd>(value: Option<T>, min: Option<T>) -> bool {
    min.is_none_or(|m| value.is_some_and(|v| v >= m))
}

fn at_most<T: PartialOrd>(value: Option<T>, max: Option<T>) -> bool {
    max.is_none_or(|m| value.is_some_and(|v| v <= m))
}

/// 「更多篩選」的條件是否都符合。released 是 release_bounds 算好的發行時間範圍。
pub(crate) fn extra_matches(
    r: &GameRow,
    f: &Filter,
    ctx: &FilterContext,
    released: Option<&Range<i64>>,
) -> bool {
    let facts = GameFacts {
        appid: r.appid,
        name: &r.name,
        played: r.last_played.is_some(),
        installed: ctx.installed.is_some_and(|s| s.contains(&r.appid)),
        meta: ctx.meta.and_then(|m| m.get(&r.appid)),
    };
    let installed_ok =
        !f.installed_only || ctx.installed.is_none() || Cond::Installed.matches_game(&facts);
    let meta_ok = ctx.meta.is_none()
        || (f
            .features
            .iter()
            .all(|&o| Cond::Feature(o).matches_game(&facts))
            && (f.languages.is_empty()
                || f.languages
                    .iter()
                    .any(|&i| Cond::Language(i).matches_game(&facts))));
    let rating = r.rating_percent();
    let achieved = r.achievements.map(|a| a.percent());
    let (achievements_min, achievements_max) = ordered(f.achievements_min, f.achievements_max);
    // 比表格顯示的小時數（0.1 小時為單位），不比精確分鐘。
    let tenths = u64::from(r.playtime_tenths());
    let (hours_min, hours_max) = ordered(f.hours_min, f.hours_max);
    let hours_min_ok = hours_min.is_none_or(|h| tenths >= u64::from(h) * 10);
    let hours_max_ok = hours_max.is_none_or(|h| tenths <= u64::from(h) * 10);
    // 沒有評價（含 GetItems 回 0 則）算 0 則，「至少 0 則」不排除任何遊戲。
    let reviews = r.review.as_ref().map_or(0, |v| v.total);
    let status_ok = r
        .note
        .status
        .is_none_or(|s| !f.hidden_statuses.contains(&s));
    installed_ok
        && status_ok
        && meta_ok
        && at_least(rating, f.min_rating.map(u32::from))
        && f.min_reviews.is_none_or(|m| reviews >= m)
        && released.is_none_or(|range| r.release_ts.is_some_and(|ts| range.contains(&ts)))
        && hours_min_ok
        && hours_max_ok
        && at_least(achieved, achievements_min.map(u32::from))
        && at_most(achieved, achievements_max.map(u32::from))
        && (!f.on_sale_only || r.price.is_some_and(|p| p.on_sale()))
        && (!f.at_low_only || r.price_trend.is_some_and(|t| t.at_low))
        // 比售價（元換成分），含端點；免費是 0 元。Only in the region that the limit was set in.
        && (f.price_max_region() != Some(ctx.region)
            || at_most(
                r.price.map(|p| p.final_cents),
                f.price_max.map(|m| u64::from(m) * 100),
            ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::PriceTrend;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{Review, filter_rows};
    use crate::steam::appinfo::LANGUAGES;
    use crate::steam::appinfo::{AppMeta, ControllerSupport};
    use std::collections::HashMap;

    fn row(appid: u32) -> GameRow {
        GameRow {
            appid,
            name: format!("G{appid}"),
            kind: Some("game".into()),
            tags: Vec::new(),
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

    fn meta(deck: u8, languages: &[u32], categories: &[u32]) -> AppMeta {
        AppMeta {
            deck,
            languages: languages.iter().fold(0, |m, i| m | (1u64 << i)),
            categories: categories.to_vec(),
            controller: ControllerSupport::None,
            ..AppMeta::EMPTY
        }
    }

    fn ids(rows: &[GameRow], f: &Filter, ctx: &FilterContext) -> Vec<u32> {
        filter_rows(rows, f, ctx).iter().map(|r| r.appid).collect()
    }

    /// 1：Deck 已驗證、繁中、單人；2：Deck 可遊玩、英文；3：appinfo 沒有。
    fn sample() -> (Vec<GameRow>, AppMetaMap, HashSet<u32>) {
        let rows = vec![row(1), row(2), row(3)];
        let metas: AppMetaMap =
            HashMap::from([(1, meta(3, &[7, 0], &[2])), (2, meta(2, &[0], &[]))]);
        (rows, metas, HashSet::from([2, 3]))
    }

    #[test]
    fn features_must_all_match() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
        };
        let mut f = Filter {
            features: vec![13],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2], "Deck 可遊玩以上");
        f.features = vec![13, 12];
        assert_eq!(ids(&rows, &f, &ctx), [1], "可遊玩以上且已驗證");
        f.features = vec![7];
        assert_eq!(ids(&rows, &f, &ctx), [1], "單人（分類 2）");
    }

    #[test]
    fn languages_match_any() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
        };
        let mut f = Filter {
            languages: vec![7],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1]);
        f.languages = vec![7, 0];
        assert_eq!(ids(&rows, &f, &ctx), [1, 2]);
    }

    #[test]
    fn installed_only() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
        };
        let f = Filter {
            installed_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2, 3]);
    }

    #[test]
    fn groups_combine_with_and() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
        };
        let f = Filter {
            installed_only: true,
            languages: vec![0],
            features: vec![13],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2]);
    }

    #[test]
    fn missing_appinfo_skips_its_conditions_and_says_so() {
        with_lang(Lang::ZhTw, || {
            let (rows, _, inst) = sample();
            let ctx = FilterContext {
                region: Region::Tw,
                meta: None,
                installed: Some(&inst),
            };
            let f = Filter {
                features: vec![12],
                languages: vec![7],
                ..Filter::default()
            };
            assert_eq!(
                ids(&rows, &f, &ctx),
                [1, 2, 3],
                "讀不到 appinfo：不當成沒有遊戲符合"
            );
            assert!(unavailable_note(&f, &ctx).unwrap().contains("appinfo"));
            for f in [
                Filter {
                    features: vec![12],
                    ..Filter::default()
                },
                Filter {
                    languages: vec![7],
                    ..Filter::default()
                },
            ] {
                assert!(unavailable_note(&f, &ctx).is_some(), "只設一種也要說明");
            }
            let ok = FilterContext {
                region: Region::Tw,
                meta: Some(&HashMap::new()),
                installed: Some(&inst),
            };
            assert_eq!(unavailable_note(&f, &ok), None);
            assert_eq!(
                unavailable_note(&Filter::default(), &ctx),
                None,
                "沒設這些條件就不提示"
            );
        });
    }

    #[test]
    fn missing_install_data_skips_installed_and_says_so() {
        with_lang(Lang::ZhTw, || {
            let (rows, metas, _) = sample();
            let ctx = FilterContext {
                region: Region::Tw,
                meta: Some(&metas),
                installed: None,
            };
            let f = Filter {
                installed_only: true,
                ..Filter::default()
            };
            assert_eq!(ids(&rows, &f, &ctx), [1, 2, 3]);
            assert!(unavailable_note(&f, &ctx).unwrap().contains("安裝"));
        });
    }

    fn reviewed(appid: u32, positive: u32, total: u32) -> GameRow {
        GameRow {
            review: Some(Review::from_counts("", positive, total)),
            ..row(appid)
        }
    }

    #[test]
    fn rating_and_review_thresholds_exclude_rows_without_data() {
        let rows = vec![
            reviewed(1, 90, 100),
            reviewed(2, 70, 100),
            reviewed(3, 9, 9), // 少於 10 則：好評率無資料
            row(4),
        ];
        let ctx = FilterContext::default();
        let f = Filter {
            min_rating: Some(80),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1]);
        let f = Filter {
            min_rating: Some(70),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2], "含端點");
        let f = Filter {
            min_reviews: Some(9),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2, 3]);
    }

    #[test]
    fn year_and_hours_ranges_are_inclusive() {
        // 年中的時間，任何時區都是同一年。
        let mid = |y: i32| {
            Local
                .with_ymd_and_hms(y, 6, 15, 12, 0, 0)
                .unwrap()
                .timestamp()
        };
        let rows = vec![
            GameRow {
                release_ts: Some(mid(2019)),
                playtime_min: 0,
                ..row(1)
            },
            GameRow {
                release_ts: Some(mid(2020)),
                playtime_min: 60,
                ..row(2)
            },
            GameRow {
                release_ts: Some(mid(2024)),
                playtime_min: 63, // 顯示 1.1 小時
                ..row(3)
            },
            GameRow {
                release_ts: None,
                playtime_min: 600,
                ..row(4)
            },
        ];
        let ctx = FilterContext::default();
        let f = Filter {
            year_from: Some(2020),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2, 3], "沒有發行日不符合");
        let f = Filter {
            year_from: Some(2019),
            year_to: Some(2020),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2]);
        let f = Filter {
            hours_max: Some(1),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &ctx),
            [1, 2],
            "1 小時含 60 分鐘，不含顯示 1.1 小時的 63 分鐘"
        );
        let f = Filter {
            hours_min: Some(1),
            hours_max: Some(10),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2, 3, 4]);
    }

    /// 門檻和表格顯示的四捨五入值比較，表格上正好顯示 N 的遊戲不被「至少／至多 N」排除。
    #[test]
    fn thresholds_match_displayed_values() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::{format_playtime, format_review};
            use crate::fetch::parse::parse_store_item;
            let ctx = FilterContext::default();
            let rating = |n: u8| Filter {
                min_rating: Some(n),
                ..Filter::default()
            };

            let a = reviewed(1, 57, 100);
            assert_eq!(format_review(a.review.as_ref().unwrap()), "（57%，100 則）");
            assert_eq!(ids(std::slice::from_ref(&a), &rating(57), &ctx), [1]);
            assert_eq!(
                ids(std::slice::from_ref(&a), &rating(58), &ctx),
                [] as [u32; 0]
            );

            let b = reviewed(2, 795, 1000);
            assert_eq!(
                format_review(b.review.as_ref().unwrap()),
                "（80%，1,000 則）"
            );
            assert_eq!(ids(std::slice::from_ref(&b), &rating(80), &ctx), [2]);
            assert_eq!(
                ids(std::slice::from_ref(&b), &rating(81), &ctx),
                [] as [u32; 0]
            );

            let s = parse_store_item(
            r#"{"id":5,"success":1,"reviews":{"summary_filtered":{"review_count":1290,"percent_positive":96,"review_score_label":"x"}}}"#,
        )
        .unwrap()
        .unwrap();
            let c = GameRow {
                review: s.review,
                ..row(5)
            };
            assert!(format_review(c.review.as_ref().unwrap()).contains("96%"));
            assert_eq!(ids(std::slice::from_ref(&c), &rating(96), &ctx), [5]);

            let d = GameRow {
                playtime_min: 62,
                ..row(1)
            };
            assert_eq!(format_playtime(62), "1.0 小時");
            let hours = |min: Option<u32>, max: Option<u32>| Filter {
                hours_min: min,
                hours_max: max,
                ..Filter::default()
            };
            assert_eq!(
                ids(std::slice::from_ref(&d), &hours(None, Some(1)), &ctx),
                [1]
            );
            let e = GameRow {
                playtime_min: 57,
                ..row(2)
            };
            assert_eq!(format_playtime(57), "1.0 小時");
            assert_eq!(
                ids(std::slice::from_ref(&e), &hours(Some(1), None), &ctx),
                [2]
            );
        });
    }

    /// GetItems 給的百分比原樣顯示，篩選門檻也比同一個值。
    #[test]
    fn store_percent_is_shown_and_filtered_as_given() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::format_review;
            use crate::fetch::parse::parse_store_item;
            let ctx = FilterContext::default();
            for total in [10, 25, 32, 99, 1290] {
                for pct in 0..=100u8 {
                    let json = format!(
                        r#"{{"id":1,"success":1,"reviews":{{"summary_filtered":{{"review_count":{total},"percent_positive":{pct}}}}}}}"#
                    );
                    let review = parse_store_item(&json).unwrap().unwrap().review;
                    let text = format_review(review.as_ref().unwrap());
                    assert!(
                        text.starts_with(&format!("（{pct}%，")),
                        "{total} 則、{pct}%：{text}"
                    );
                    let r = GameRow { review, ..row(1) };
                    for (min, want) in [(pct, 1), (pct + 1, 0)] {
                        let f = Filter {
                            min_rating: Some(min),
                            ..Filter::default()
                        };
                        let shown = ids(std::slice::from_ref(&r), &f, &ctx).len();
                        assert_eq!(shown, want, "{total} 則、{pct}%，門檻 {min}");
                    }
                }
            }
        });
    }

    /// 掃過由評論數換算百分比的資料：每一列都符合以自己顯示的百分比為門檻的篩選。
    #[test]
    fn rating_threshold_never_excludes_its_own_displayed_percent() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::format_review;
            let ctx = FilterContext::default();
            for total in 10..=600u32 {
                for pct in 0..=100u64 {
                    let positive = ((u64::from(total) * pct + 50) / 100) as u32;
                    let r = reviewed(1, positive, total);
                    let text = format_review(r.review.as_ref().unwrap());
                    let shown: u8 = text["（".len()..text.find('%').unwrap()].parse().unwrap();
                    let f = Filter {
                        min_rating: Some(shown),
                        ..Filter::default()
                    };
                    assert_eq!(
                        ids(std::slice::from_ref(&r), &f, &ctx),
                        [1],
                        "{positive}/{total}"
                    );
                }
            }
        });
    }

    /// 「評論數至少 0 則」不排除任何遊戲，包括 GetItems 回 0 則（解析成沒有評價）與還沒抓到的。
    #[test]
    fn min_reviews_zero_keeps_every_row() {
        use crate::fetch::parse::parse_store_item;
        let s = parse_store_item(
            r#"{"id":5,"success":1,"reviews":{"summary_filtered":{"review_count":0,"percent_positive":0}}}"#,
        )
        .unwrap()
        .unwrap();
        let rows = [
            GameRow {
                review: s.review,
                ..row(5)
            },
            reviewed(6, 3, 4),
            row(7),
        ];
        let f = Filter {
            min_reviews: Some(0),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [5, 6, 7]);
        let f = Filter {
            min_reviews: Some(1),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [6],
            "1 則以上仍排除 0 則"
        );
    }

    /// 發行年份「從」大於「到」時當成 [小, 大]，不讓表格全空。
    #[test]
    fn reversed_year_range_is_swapped() {
        let mid = |y: i32| {
            Local
                .with_ymd_and_hms(y, 6, 15, 12, 0, 0)
                .unwrap()
                .timestamp()
        };
        let rows = [
            GameRow {
                release_ts: Some(mid(2010)),
                ..row(1)
            },
            GameRow {
                release_ts: Some(mid(2020)),
                ..row(2)
            },
            GameRow {
                release_ts: Some(mid(2030)),
                ..row(3)
            },
        ];
        let f = Filter {
            year_from: Some(2025),
            year_to: Some(2015),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [2]);
        let f = Filter {
            year_from: Some(2015),
            year_to: Some(2025),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [2],
            "順序正確時結果相同"
        );
    }

    /// 遊玩時數與成就完成度的起訖填反時，也當成 [小, 大]。
    #[test]
    fn reversed_hours_and_achievement_ranges_are_swapped() {
        let with = |appid, hours: u32, unlocked| GameRow {
            playtime_min: hours * 60,
            achievements: Some(crate::model::Achievements {
                unlocked,
                total: 100,
            }),
            ..row(appid)
        };
        let rows = [with(1, 5, 30), with(2, 15, 50), with(3, 25, 70)];
        let ctx = FilterContext::default();
        for (hours_min, hours_max) in [(20, 10), (10, 20)] {
            let f = Filter {
                hours_min: Some(hours_min),
                hours_max: Some(hours_max),
                ..Filter::default()
            };
            assert_eq!(ids(&rows, &f, &ctx), [2], "{hours_min} 到 {hours_max} 小時");
        }
        for (achievements_min, achievements_max) in [(60, 40), (40, 60)] {
            let f = Filter {
                achievements_min: Some(achievements_min),
                achievements_max: Some(achievements_max),
                ..Filter::default()
            };
            assert_eq!(
                ids(&rows, &f, &ctx),
                [2],
                "{achievements_min}% 到 {achievements_max}%"
            );
        }
    }

    /// 固定在某一刻換時差的假時區：`at`（UTC 秒）之前是 before，之後是 after（秒）。
    fn zone_year(at: i64, before: i32, after: i32) -> impl Fn(i64) -> Option<i32> {
        move |ts| {
            let offset = if ts < at { before } else { after };
            chrono::FixedOffset::east_opt(offset)
                .unwrap()
                .timestamp_opt(ts, 0)
                .single()
                .map(|d| d.year())
        }
    }

    fn utc(y: i32, m: u32, d: u32) -> i64 {
        chrono::Utc
            .with_ymd_and_hms(y, m, d, 0, 0, 0)
            .unwrap()
            .timestamp()
    }

    /// 換成時間界線後，逐列結果和「先換算年份再比」相同；含跨年時撥鐘、年份填反與極端年份。
    #[test]
    fn release_range_matches_year_comparison() {
        type YearOf = Box<dyn Fn(i64) -> Option<i32>>;
        const H: i32 = 3_600;
        let new_year = utc(2020, 1, 1);
        let zones: Vec<(&str, YearOf)> = vec![
            ("本機", Box::new(release_year)),
            ("UTC", Box::new(zone_year(0, 0, 0))),
            ("+14", Box::new(zone_year(0, 14 * H, 14 * H))),
            ("-12", Box::new(zone_year(0, -12 * H, -12 * H))),
            ("1/1 00:00 不存在", Box::new(zone_year(new_year, 0, H))),
            ("1/1 00:00 撥回 23:00", Box::new(zone_year(new_year, 0, -H))),
            (
                "+8 的 1/1 00:00 不存在",
                Box::new(zone_year(new_year - 8 * 3_600, 8 * H, 9 * H)),
            ),
        ];
        let mut stamps = vec![i64::MIN, i64::MAX, MIN_TS - 1, MIN_TS, MAX_TS, MAX_TS + 1];
        for y in [1969, 1970, 2015, 2019, 2020, 2021, 2100, 2101] {
            let start = utc(y, 1, 1);
            for minutes in (-30 * 60..=30 * 60).step_by(15) {
                stamps.extend([-1, 0, 1].map(|s| start + minutes * 60 + s));
            }
            stamps.push(utc(y, 7, 1));
        }
        let years = [
            None,
            Some(i32::MIN),
            Some(-262_143),
            Some(1970),
            Some(2015),
            Some(2020),
            Some(2100),
            Some(262_142),
            Some(262_143),
            Some(i32::MAX),
        ];
        for (zone, year_of) in &zones {
            for from in years {
                for to in years {
                    let range = release_range(from, to, year_of);
                    let (lo, hi) = match (from, to) {
                        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
                        both => both,
                    };
                    for &ts in &stamps {
                        let year = year_of(ts);
                        assert_eq!(
                            range.as_ref().is_none_or(|r| r.contains(&ts)),
                            at_least(year, lo) && at_most(year, hi),
                            "{zone}：{from:?} 到 {to:?}，時間 {ts}"
                        );
                    }
                }
            }
        }
    }

    /// 沒設年份條件時不換算任何時間。
    #[test]
    fn release_range_without_years_converts_nothing() {
        let range = release_range(None, None, |_| panic!("不該換算年份"));
        assert_eq!(range, None);
    }

    #[test]
    fn achievement_range_uses_displayed_percent() {
        use crate::model::Achievements;
        let with = |appid, unlocked, total| GameRow {
            achievements: Some(Achievements { unlocked, total }),
            ..row(appid)
        };
        let rows = vec![
            with(1, 0, 10),
            with(2, 199, 200), // 顯示 99%
            with(3, 10, 10),
            with(4, 1, 3), // 顯示 33%
            row(5),        // 無資料
        ];
        let ctx = FilterContext::default();
        let range = |min: Option<u8>, max: Option<u8>| Filter {
            achievements_min: min,
            achievements_max: max,
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &range(Some(33), None), &ctx),
            [2, 3, 4],
            "含端點"
        );
        assert_eq!(
            ids(&rows, &range(None, Some(99)), &ctx),
            [1, 2, 4],
            "無資料不符合"
        );
        assert_eq!(ids(&rows, &range(Some(1), Some(99)), &ctx), [2, 4]);
        assert_eq!(ids(&rows, &range(Some(0), None), &ctx), [1, 2, 3, 4]);
        assert_eq!(range(Some(1), Some(99)).extra_count(), 2);
    }

    #[test]
    fn hidden_statuses_hide_any_match_but_keep_unset() {
        use crate::notes::NoteStatus::{Abandoned, Finished, Playing, Want};
        let with = |appid, s| {
            let mut r = row(appid);
            r.note.status = s;
            r
        };
        let rows = vec![
            with(1, Some(Want)),
            with(2, Some(Playing)),
            with(3, Some(Finished)),
            with(4, Some(Abandoned)),
            with(5, None),
        ];
        let f = Filter {
            hidden_statuses: vec![Finished, Abandoned],
            ..Filter::default()
        };
        let ctx = FilterContext::default();
        assert_eq!(ids(&rows, &f, &ctx), [1, 2, 5], "未設定不隱藏");
        assert_eq!(f.extra_count(), 2);
        let mut cleared = f.clone();
        cleared.clear_extra();
        assert!(cleared.hidden_statuses.is_empty());
        let saved = serde_json::to_string(&f).unwrap();
        assert!(
            saved.contains(r#""hidden_statuses":["finished","abandoned"]"#),
            "{saved}"
        );
        let old: Filter = serde_json::from_str(r#"{"unplayed_only":false}"#).unwrap();
        assert!(old.hidden_statuses.is_empty(), "舊設定沒有這個欄位");
    }

    #[test]
    fn sale_and_price_limit_need_price_data() {
        use crate::model::Price;
        let priced = |appid, final_cents, discount_pct| GameRow {
            price_wanted: true,
            price: Some(Price {
                region: Region::Tw,
                original_cents: 50_000,
                final_cents,
                discount_pct,
                updated: None,
            }),
            ..row(appid)
        };
        let rows = vec![
            priced(1, 39_900, 60),
            priced(2, 40_000, 0),
            priced(3, 0, 0), // 免費
            priced(4, 40_100, 10),
            row(5), // 沒有價格（已擁有或還沒抓到）
        ];
        let ctx = FilterContext::default();
        let sale = Filter {
            on_sale_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &sale, &ctx), [1, 4]);
        let cheap = Filter {
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &cheap, &ctx), [1, 2, 3], "含端點，免費算 0 元");
        let both = Filter {
            on_sale_only: true,
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &both, &ctx), [1]);
        assert_eq!(both.extra_count(), 2);
        assert_eq!(ids(&rows, &Filter::default(), &ctx), [1, 2, 3, 4, 5]);
    }

    /// A price limit applies only in the store region it was set in, and is not converted; in
    /// another region the note says why it is not applied.
    #[test]
    fn price_limit_applies_only_in_its_region() {
        use crate::model::Price;
        let priced = |appid, final_cents| GameRow {
            price_wanted: true,
            price: Some(Price {
                region: Region::Us,
                original_cents: final_cents,
                final_cents,
                discount_pct: 0,
                updated: None,
            }),
            ..row(appid)
        };
        let rows = vec![priced(1, 30_000), priced(2, 50_000), row(3)];
        let tw = FilterContext::default();
        let us = FilterContext {
            region: Region::Us,
            ..FilterContext::default()
        };
        // From before there were regions: set in Taiwan.
        let old = Filter {
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(old.price_max_region(), Some(Region::Tw));
        assert_eq!(ids(&rows, &old, &tw), [1]);
        assert_eq!(ids(&rows, &old, &us), [1, 2, 3], "not applied");
        assert_eq!(unavailable_note(&old, &tw), None);
        let in_us = Filter {
            price_region: Some(Region::Us),
            ..old.clone()
        };
        assert_eq!(ids(&rows, &in_us, &us), [1]);
        assert_eq!(unavailable_note(&in_us, &us), None);
        assert_eq!(ids(&rows, &in_us, &tw), [1, 2, 3]);
        with_lang(Lang::En, || {
            assert_eq!(
                unavailable_note(&old, &us).unwrap(),
                "(The price limit was set in New Taiwan dollars, so it is not applied in another \
                 store region)"
            );
            assert!(
                unavailable_note(&in_us, &tw)
                    .unwrap()
                    .contains("US dollars")
            );
            // With another condition that cannot be applied: both are explained.
            let both = Filter {
                installed_only: true,
                ..old.clone()
            };
            assert_eq!(
                unavailable_note(&both, &us).unwrap(),
                format!(
                    "{} {}",
                    t!("filter.no_install_data"),
                    unavailable_note(&old, &us).unwrap()
                )
            );
            assert_eq!(
                unavailable_note(&both, &tw).unwrap(),
                t!("filter.no_install_data")
            );
        });
        // A region without a limit changes nothing.
        let no_limit = Filter {
            price_region: Some(Region::Us),
            ..Filter::default()
        };
        assert_eq!(no_limit.price_max_region(), None);
        assert_eq!(ids(&rows, &no_limit, &tw), [1, 2, 3]);
        assert_eq!(unavailable_note(&no_limit, &tw), None);
    }

    #[test]
    fn at_low_filter_needs_a_recorded_low() {
        let trend = |at_low| {
            Some(PriceTrend {
                region: Region::Tw,
                low_cents: 100,
                low_at: 1,
                since: 1,
                at_low,
                dropped: true,
            })
        };
        let rows =
            [(1, trend(true)), (2, trend(false)), (3, None)].map(|(id, price_trend)| GameRow {
                price_trend,
                ..row(id)
            });
        let f = Filter {
            at_low_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [1]);
    }

    #[test]
    fn extra_count_and_clear() {
        let mut f = Filter {
            unplayed_only: true,
            tag_ids: vec![19],
            installed_only: true,
            features: vec![12, 13],
            languages: vec![7],
            min_rating: Some(80),
            year_to: Some(2020),
            achievements_min: Some(50),
            ..Filter::default()
        };
        assert_eq!(f.extra_count(), 7);
        f.clear_extra();
        assert_eq!(f.extra_count(), 0);
        assert!(f.unplayed_only && f.tag_ids == [19], "原有的條件不動");
        let mut f = Filter {
            name_query: "魔".into(),
            min_rating: Some(80),
            ..Filter::default()
        };
        f.clear_extra();
        assert_eq!(f.name_query, "魔", "名稱搜尋不屬於更多篩選");
    }

    /// 「更多篩選」的每個條件各算 1 個；清除時只清它們，其他篩選原樣保留。
    #[test]
    fn every_extra_condition_is_counted_and_cleared() {
        let base = Filter {
            unplayed_only: true,
            show_non_games: true,
            tag_ids: vec![19],
            tags_all: true,
            tag_excluded: vec![492],
            legacy_tags: vec!["Indie".into()],
            name_query: "魔".into(),
            ..Filter::default()
        };
        assert_eq!(base.extra_count(), 0);
        let conditions: [fn(&mut Filter); 15] = [
            |f| f.installed_only = true,
            |f| f.hidden_statuses = vec![crate::notes::NoteStatus::Finished],
            |f| f.features = vec![12],
            |f| f.languages = vec![7],
            |f| f.min_rating = Some(80),
            |f| f.min_reviews = Some(100),
            |f| f.year_from = Some(2019),
            |f| f.year_to = Some(2020),
            |f| f.hours_min = Some(1),
            |f| f.hours_max = Some(2),
            |f| f.achievements_min = Some(10),
            |f| f.achievements_max = Some(90),
            |f| f.on_sale_only = true,
            |f| f.at_low_only = true,
            |f| f.price_max = Some(500),
        ];
        for (i, set) in conditions.iter().enumerate() {
            let mut f = base.clone();
            set(&mut f);
            assert_eq!(f.extra_count(), 1, "第 {i} 個條件：{f:?}");
            f.clear_extra();
            assert_eq!(f, base, "第 {i} 個條件");
        }
    }

    #[test]
    fn old_settings_keep_same_results() {
        let old = r#"{"unplayed_only":true,"show_non_games":false,"tag_ids":[19]}"#;
        let f: Filter = serde_json::from_str(old).unwrap();
        assert_eq!(f.extra_count(), 0);
        assert!(!f.tags_all && f.tag_excluded.is_empty());
        let mut a = row(1);
        a.tags = vec![crate::model::Tag {
            id: 19,
            name: "動作".into(),
        }];
        let b = GameRow {
            playtime_min: 5,
            ..a.clone()
        };
        let mut c = row(4);
        c.tags = a.tags.clone();
        c.achievements = Some(crate::model::Achievements {
            unlocked: 1,
            total: 2,
        });
        let rows = vec![a, b, row(3), c];
        assert_eq!(f.achievements_min, None);
        assert_eq!(f.achievements_max, None);
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [1, 4],
            "有沒有成就資料都不影響舊設定"
        );
    }

    #[test]
    fn option_ids_match_steam_conditions() {
        with_lang(Lang::ZhTw, || {
            // 清單沒有排序，用 HashSet 查重才抓得到不相鄰的重複。
            let mut features = HashSet::new();
            for (n, label) in FEATURE_OPTIONS {
                assert!(features.insert(n), "功能選項編號重複：{n}（{}）", label());
            }
            let mut seen = HashSet::new();
            for (i, _) in LANGUAGE_OPTIONS {
                assert!((i as usize) < LANGUAGES.len());
                assert!(seen.insert(i));
            }
            assert_eq!(
                LANGUAGE_OPTIONS
                    .iter()
                    .find(|(i, _)| LANGUAGES[*i as usize] == "tchinese")
                    .unwrap()
                    .1(),
                "繁體中文"
            );
            // 每個功能選項都是 Cond 認得的（不是一律不符合的未知選項）。
            let all = AppMeta {
                deck: 3,
                steam_os: 3,
                machine: 3,
                frame: 3,
                controller: ControllerSupport::Full,
                categories: (1..=70).collect(),
                ..AppMeta::EMPTY
            };
            let metas: AppMetaMap = HashMap::from([(1, all)]);
            let ctx = FilterContext {
                region: Region::Tw,
                meta: Some(&metas),
                installed: None,
            };
            for (n, label) in FEATURE_OPTIONS {
                let f = Filter {
                    features: vec![n],
                    ..Filter::default()
                };
                assert_eq!(ids(&[row(1)], &f, &ctx), [1], "{}", label());
            }
        });
    }

    /// 量測：2,000 款、全部條件都開時篩選一次的耗時。執行：cargo test --release -- --ignored filter_speed --nocapture
    #[test]
    #[ignore]
    fn filter_speed() {
        let mut metas = AppMetaMap::new();
        let rows: Vec<GameRow> = (0..2000)
            .map(|i| {
                metas.insert(i, meta(3, &[7, 0], &[2, 22]));
                GameRow {
                    review: Some(Review::from_counts("", 90, 100)),
                    release_ts: Some(1_600_000_000),
                    playtime_min: 30,
                    ..row(i)
                }
            })
            .collect();
        let inst: HashSet<u32> = (0..2000).collect();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
        };
        let f = Filter {
            installed_only: true,
            features: vec![12, 7, 6],
            languages: vec![7, 0],
            min_rating: Some(80),
            min_reviews: Some(10),
            year_from: Some(2000),
            year_to: Some(2030),
            hours_min: Some(0),
            hours_max: Some(100),
            ..Filter::default()
        };
        let start = std::time::Instant::now();
        let n = 100;
        for _ in 0..n {
            assert_eq!(filter_rows(&rows, &f, &ctx).len(), 2000);
        }
        println!("每次篩選 {:?}", start.elapsed() / n);
    }

    #[test]
    fn option_labels() {
        let features = || FEATURE_OPTIONS.map(|(_, label)| label());
        assert_eq!(
            with_lang(Lang::ZhTw, features),
            [
                "Steam Deck 已驗證",
                "Steam Deck 可遊玩以上",
                "Steam Deck 未標示不支援",
                "完整控制器支援",
                "部分控制器支援以上",
                "單人",
                "多人",
                "合作",
                "同畫面／分割畫面",
                "Remote Play Together",
                "Steam 成就",
                "Steam 交換卡片",
                "Steam 工作坊",
                "Steam 雲端",
            ]
        );
        assert_eq!(
            features(),
            [
                "Steam Deck Verified",
                "Steam Deck Playable or better",
                "Steam Deck not marked Unsupported",
                "Full controller support",
                "Partial controller support or better",
                "Single-player",
                "Multi-player",
                "Co-op",
                "Shared/split screen",
                "Remote Play Together",
                "Steam Achievements",
                "Steam Trading Cards",
                "Steam Workshop",
                "Steam Cloud",
            ]
        );
        let languages = || LANGUAGE_OPTIONS.map(|(_, label)| label());
        assert_eq!(
            with_lang(Lang::ZhTw, languages),
            [
                "繁體中文",
                "簡體中文",
                "英文",
                "日文",
                "韓文",
                "德文",
                "法文",
                "義大利文",
                "西班牙文（西班牙）",
                "西班牙文（拉丁美洲）",
                "葡萄牙文（葡萄牙）",
                "葡萄牙文（巴西）",
                "俄文",
                "泰文",
                "波蘭文",
                "丹麥文",
                "荷蘭文",
                "芬蘭文",
                "挪威文",
                "瑞典文",
                "匈牙利文",
                "捷克文",
                "羅馬尼亞文",
                "土耳其文",
                "保加利亞文",
                "希臘文",
                "阿拉伯文",
                "烏克蘭文",
                "越南文",
                "印尼文",
                "馬來文",
            ]
        );
        assert_eq!(
            languages(),
            [
                "Traditional Chinese",
                "Simplified Chinese",
                "English",
                "Japanese",
                "Korean",
                "German",
                "French",
                "Italian",
                "Spanish (Spain)",
                "Spanish (Latin America)",
                "Portuguese (Portugal)",
                "Portuguese (Brazil)",
                "Russian",
                "Thai",
                "Polish",
                "Danish",
                "Dutch",
                "Finnish",
                "Norwegian",
                "Swedish",
                "Hungarian",
                "Czech",
                "Romanian",
                "Turkish",
                "Bulgarian",
                "Greek",
                "Arabic",
                "Ukrainian",
                "Vietnamese",
                "Indonesian",
                "Malay",
            ]
        );
    }

    #[test]
    fn skipped_conditions_are_named() {
        let note = |installed_only, features: &[u32], languages: &[u32]| {
            let f = Filter {
                installed_only,
                features: features.to_vec(),
                languages: languages.to_vec(),
                ..Filter::default()
            };
            unavailable_note(&f, &FilterContext::default()).unwrap_or_default()
        };
        let notes = || {
            [
                note(false, &[], &[]),
                note(false, &[12], &[]),
                note(false, &[], &[7]),
                note(true, &[], &[]),
                note(true, &[12], &[]),
            ]
        };
        let zh = "（appinfo 讀不到，功能與硬體、語言條件暫不套用）";
        assert_eq!(
            with_lang(Lang::ZhTw, notes),
            [
                "",
                zh,
                zh,
                "（安裝資料讀不到，「已安裝」條件暫不套用）",
                "（appinfo 讀不到，功能與硬體、語言條件暫不套用；安裝資料讀不到，「已安裝」條件暫不套用）",
            ]
        );
        let en = "(appinfo cannot be read, so the feature, hardware and language filters \
                  are not applied)";
        assert_eq!(
            notes(),
            [
                "",
                en,
                en,
                "(The install data cannot be read, so the “Installed” filter is not applied)",
                "(appinfo and the install data cannot be read, so the feature, hardware, \
                 language and “Installed” filters are not applied)",
            ]
        );
    }
}
