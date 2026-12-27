//! The "what to play next" score: a transparent formula with weights the user sets, 0–100 points.
//!
//! Each factor is normalized to 0–1, score = 100 × Σ(weight × value) / Σ(weight), counting only
//! factors that have data and a weight above 0. Only positive reviews count without data too: left
//! out, they would put a game nobody reviewed above the best reviewed ones.

use serde::{Deserialize, Serialize};

use crate::model::GameRow;
use crate::t;

const DAY: f64 = 86_400.0;
const YEAR: f64 = 365.25 * DAY;
/// z value of the Wilson lower bound (95%).
const Z: f64 = 1.96;
/// Upper and lower limit of a tag preference.
pub const TAG_PREF_MAX: i8 = 3;
/// Highest weight.
pub const WEIGHT_MAX: u8 = 10;

/// The weight of each factor (0–10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Weights {
    pub rating: u8,
    pub reviews: u8,
    pub release: u8,
    pub update: u8,
    pub unplayed: u8,
    pub idle: u8,
    pub tags: u8,
    /// Achievement completion; older settings lack this field, so it reads as 0 (the score does not
    /// change).
    pub completion: u8,
    /// The rating of the note; older settings read it as 0.
    pub my_rating: u8,
    /// The status of the note; older settings read it as 0.
    pub status: u8,
    /// Discount (the wishlist price); older settings lack this field, so it reads as 0 (the score
    /// does not change).
    pub discount: u8,
}

impl Default for Weights {
    fn default() -> Self {
        PRESETS[0].1
    }
}

/// The presets: stable id and weights. The first one is the default.
pub const PRESETS: [(&str, Weights); 4] = [
    (
        "balanced",
        Weights {
            rating: 4,
            reviews: 1,
            release: 1,
            update: 0,
            unplayed: 2,
            idle: 1,
            tags: 2,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        },
    ),
    (
        "acclaimed",
        Weights {
            rating: 5,
            reviews: 3,
            release: 0,
            update: 0,
            unplayed: 0,
            idle: 0,
            tags: 1,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        },
    ),
    (
        "newest",
        Weights {
            rating: 2,
            reviews: 0,
            release: 5,
            update: 2,
            unplayed: 0,
            idle: 0,
            tags: 1,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        },
    ),
    (
        "backlog",
        Weights {
            rating: 2,
            reviews: 0,
            release: 0,
            update: 0,
            unplayed: 5,
            idle: 2,
            tags: 1,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        },
    ),
];

/// Score settings: weights and tag preferences (tag ID, −3 to +3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoreSettings {
    pub weights: Weights,
    pub tag_prefs: Vec<(u32, i8)>,
}

/// A factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    Rating,
    Reviews,
    Release,
    Update,
    Unplayed,
    Idle,
    Tags,
    Completion,
    MyRating,
    Status,
    Discount,
}

pub const FACTORS: [Factor; 11] = [
    Factor::Rating,
    Factor::Reviews,
    Factor::Release,
    Factor::Update,
    Factor::Unplayed,
    Factor::Idle,
    Factor::Tags,
    Factor::Completion,
    Factor::MyRating,
    Factor::Status,
    Factor::Discount,
];

impl Factor {
    pub fn label(self) -> String {
        match self {
            Factor::Rating => t!("factor.rating"),
            Factor::Reviews => t!("factor.reviews"),
            Factor::Release => t!("factor.release"),
            Factor::Update => t!("factor.update"),
            Factor::Unplayed => t!("factor.unplayed"),
            Factor::Idle => t!("factor.idle"),
            Factor::Tags => t!("factor.tags"),
            Factor::Completion => t!("factor.completion"),
            Factor::MyRating => t!("factor.my_rating"),
            Factor::Status => t!("factor.status"),
            Factor::Discount => t!("factor.discount"),
        }
    }

    pub fn weight(self, w: &Weights) -> u8 {
        match self {
            Factor::Rating => w.rating,
            Factor::Reviews => w.reviews,
            Factor::Release => w.release,
            Factor::Update => w.update,
            Factor::Unplayed => w.unplayed,
            Factor::Idle => w.idle,
            Factor::Tags => w.tags,
            Factor::Completion => w.completion,
            Factor::MyRating => w.my_rating,
            Factor::Status => w.status,
            Factor::Discount => w.discount,
        }
    }

    pub fn weight_mut(self, w: &mut Weights) -> &mut u8 {
        match self {
            Factor::Rating => &mut w.rating,
            Factor::Reviews => &mut w.reviews,
            Factor::Release => &mut w.release,
            Factor::Update => &mut w.update,
            Factor::Unplayed => &mut w.unplayed,
            Factor::Idle => &mut w.idle,
            Factor::Tags => &mut w.tags,
            Factor::Completion => &mut w.completion,
            Factor::MyRating => &mut w.my_rating,
            Factor::Status => &mut w.status,
            Factor::Discount => &mut w.discount,
        }
    }

    /// This game's value for this factor (0–1); None without data.
    pub fn value(self, r: &GameRow, s: &ScoreSettings, now: i64) -> Option<f64> {
        let age = |ts: i64| (now - ts) as f64;
        match self {
            // The lower bound falls to 0 as the number of reviews does, whatever their share: 0 is
            // what no evidence deserves.
            Factor::Rating => Some(
                (r.review.as_ref())
                    .and_then(|v| wilson_lower(v.positive, v.total))
                    .unwrap_or(0.0),
            ),
            Factor::Reviews => r
                .review
                .as_ref()
                .filter(|v| v.total > 0)
                .map(|v| (f64::from(v.total) + 1.0).log10() / 6.0)
                .map(|x| x.min(1.0)),
            Factor::Release => r.release_ts.map(|t| clamp01(1.0 - age(t) / YEAR / 20.0)),
            Factor::Update => r.last_update.map(|t| clamp01(1.0 - age(t) / DAY / 730.0)),
            Factor::Unplayed => Some(if r.playtime_min == 0 { 1.0 } else { 0.0 }),
            Factor::Idle => Some(r.last_played.map_or(1.0, |t| clamp01(age(t) / DAY / 730.0))),
            Factor::Tags => {
                if r.tags.is_empty() || s.tag_prefs.is_empty() {
                    return None;
                }
                let max = i32::from(TAG_PREF_MAX);
                let sum: i32 = r
                    .tags
                    .iter()
                    .filter_map(|t| s.tag_prefs.iter().find(|(id, _)| *id == t.id))
                    .map(|(_, p)| i32::from(*p))
                    .sum();
                Some(f64::from(sum.clamp(-max, max) + max) / f64::from(2 * max))
            }
            // Share unlocked: a game played halfway ranks above one not touched; not counted when
            // there is no local stats file.
            Factor::Completion => r.achievements.map(|a| a.ratio()),
            // Rating 1–5 turned into 0–1; not counted without a rating.
            Factor::MyRating => r.note.rating.map(|v| f64::from(v.clamp(1, 5) - 1) / 4.0),
            // Want to play and playing add points, abandoned takes points away; not counted without
            // a status.
            Factor::Status => r.note.status.map(|s| s.score_value()),
            // Discount percentage; not counted without price data (owned, not fetched yet, cannot
            // be bought).
            Factor::Discount => r.price.map(|p| f64::from(p.discount_pct) / 100.0),
        }
    }
}

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

/// Wilson lower bound (95%) of the positive share; None without reviews.
pub fn wilson_lower(positive: u32, total: u32) -> Option<f64> {
    if total == 0 {
        return None;
    }
    let n = f64::from(total);
    let p = f64::from(positive.min(total)) / n;
    let z2 = Z * Z;
    let center = p + z2 / (2.0 * n);
    let margin = Z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt();
    Some(clamp01((center - margin) / (1.0 + z2 / n)))
}

/// Each factor with data and a weight above 0: (factor, value, weight).
pub fn contributions(r: &GameRow, s: &ScoreSettings, now: i64) -> Vec<(Factor, f64, u8)> {
    FACTORS
        .iter()
        .filter_map(|&f| {
            let w = f.weight(&s.weights);
            if w == 0 {
                return None;
            }
            f.value(r, s, now).map(|v| (f, v, w))
        })
        .collect()
}

/// Score (0–100); None when there is no factor to count.
pub fn score(r: &GameRow, s: &ScoreSettings, now: i64) -> Option<f64> {
    let parts = contributions(r, s, now);
    let total: f64 = parts.iter().map(|(_, _, w)| f64::from(*w)).sum();
    (total > 0.0)
        .then(|| 100.0 * parts.iter().map(|(_, v, w)| v * f64::from(*w)).sum::<f64>() / total)
}

/// Whether a game has no score yet: its reviews are still being fetched and they count. With the
/// value of missing reviews its row would jump when they arrive.
pub fn awaits_reviews(s: &ScoreSettings, reviews_pending: bool) -> bool {
    reviews_pending && s.weights.rating > 0
}

/// Tooltip: the value and weight of each factor.
pub fn explain(r: &GameRow, s: &ScoreSettings, now: i64) -> String {
    let parts = contributions(r, s, now);
    if parts.is_empty() {
        return t!("score.nothing");
    }
    parts
        .iter()
        .map(|(f, v, w)| {
            if *f == Factor::Rating && r.review.as_ref().is_none_or(|v| v.total == 0) {
                return t!("score.part_no_reviews", factor = f.label(), weight = w);
            }
            t!(
                "score.part",
                factor = f.label(),
                count = format!("{:.0}", v * 100.0),
                weight = w
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{Review, Tag};
    use crate::region::Region;

    const NOW: i64 = 1_800_000_000;

    fn row() -> GameRow {
        GameRow {
            appid: 1,
            name: "G".into(),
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

    fn reviewed(positive: u32, total: u32) -> GameRow {
        GameRow {
            review: Some(Review::from_counts("", positive, total)),
            playtime_min: 10,
            last_played: Some(NOW),
            ..row()
        }
    }

    fn only(f: Factor) -> ScoreSettings {
        let mut w = Weights {
            rating: 0,
            reviews: 0,
            release: 0,
            update: 0,
            unplayed: 0,
            idle: 0,
            tags: 0,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        };
        *f.weight_mut(&mut w) = 1;
        ScoreSettings {
            weights: w,
            tag_prefs: Vec::new(),
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn wilson_corrects_small_samples() {
        assert_eq!(wilson_lower(0, 0), None);
        let small = wilson_lower(48, 50).unwrap();
        let big = wilson_lower(190_000, 200_000).unwrap();
        assert!(close(small, 0.865), "{small}");
        assert!(big > 0.94 && big < 0.95, "{big}");
        let s = only(Factor::Rating);
        assert!(score(&reviewed(190_000, 200_000), &s, NOW) > score(&reviewed(48, 50), &s, NOW));
        assert!(close(wilson_lower(10, 10).unwrap(), 0.7225));
        assert!(close(wilson_lower(0, 10).unwrap(), 0.0));
    }

    #[test]
    fn reviews_use_log_scale_capped() {
        let s = only(Factor::Reviews);
        assert!(close(score(&reviewed(9, 9), &s, NOW).unwrap(), 100.0 / 6.0));
        assert!(close(score(&reviewed(5, 999_999), &s, NOW).unwrap(), 100.0));
        assert!(close(
            score(&reviewed(5, 50_000_000), &s, NOW).unwrap(),
            100.0
        ));
        assert_eq!(score(&row(), &s, NOW), None);
        assert_eq!(
            score(&reviewed(0, 0), &s, NOW),
            None,
            "0 reviews is not data"
        );
    }

    #[test]
    fn release_and_update_age() {
        let s = only(Factor::Release);
        let at = |years: f64| GameRow {
            release_ts: Some(NOW - (years * YEAR) as i64),
            ..row()
        };
        assert!(close(score(&at(0.0), &s, NOW).unwrap(), 100.0));
        assert!(close(score(&at(10.0), &s, NOW).unwrap(), 50.0));
        assert!(close(score(&at(30.0), &s, NOW).unwrap(), 0.0));
        // A year is 365.25 days.
        let ten_years = GameRow {
            release_ts: Some(NOW - 315_576_000),
            ..row()
        };
        assert!(close(score(&ten_years, &s, NOW).unwrap(), 50.0));
        assert!(
            close(score(&at(-1.0), &s, NOW).unwrap(), 100.0),
            "a date in the future"
        );
        assert_eq!(score(&row(), &s, NOW), None);
        let s = only(Factor::Update);
        for (days_ago, want) in [(365, 50.0), (5000, 0.0), (-30, 100.0)] {
            let up = GameRow {
                last_update: Some(NOW - days_ago * 86_400),
                ..row()
            };
            let got = score(&up, &s, NOW).unwrap();
            assert!(close(got, want), "updated {days_ago} days ago: {got}");
        }
    }

    #[test]
    fn unplayed_and_idle() {
        let s = only(Factor::Unplayed);
        assert_eq!(score(&row(), &s, NOW), Some(100.0));
        assert_eq!(score(&reviewed(1, 1), &s, NOW), Some(0.0));
        let s = only(Factor::Idle);
        assert_eq!(score(&row(), &s, NOW), Some(100.0), "never played");
        let r = GameRow {
            last_played: Some(NOW - 365 * 86_400),
            ..row()
        };
        assert!(close(score(&r, &s, NOW).unwrap(), 50.0));
        let r = GameRow {
            last_played: Some(NOW - 5000 * 86_400),
            ..row()
        };
        assert_eq!(score(&r, &s, NOW), Some(100.0));
    }

    #[test]
    fn tag_preferences() {
        let mut s = only(Factor::Tags);
        let tagged = |ids: &[u32]| GameRow {
            tags: ids
                .iter()
                .map(|&id| Tag {
                    id,
                    name: String::new(),
                })
                .collect(),
            ..row()
        };
        assert_eq!(score(&tagged(&[19]), &s, NOW), None, "no preference set");
        s.tag_prefs = vec![(19, 3), (21, -1), (22, 2)];
        assert_eq!(score(&row(), &s, NOW), None, "this game has no tags");
        assert_eq!(score(&tagged(&[19]), &s, NOW), Some(100.0));
        assert_eq!(
            score(&tagged(&[5]), &s, NOW),
            Some(50.0),
            "no preference matched"
        );
        assert!(close(score(&tagged(&[21]), &s, NOW).unwrap(), 100.0 / 3.0));
        assert_eq!(
            score(&tagged(&[19, 22]), &s, NOW),
            Some(100.0),
            "the sum is limited to +3"
        );
        s.tag_prefs = vec![(19, -3), (22, -2)];
        assert_eq!(
            score(&tagged(&[19, 22]), &s, NOW),
            Some(0.0),
            "the sum is limited to -3"
        );
    }

    #[test]
    fn discount_uses_price_discount_and_free_counts() {
        use crate::model::Price;
        let s = only(Factor::Discount);
        assert_eq!(score(&row(), &s, NOW), None, "no price is not counted");
        let priced = |discount_pct| GameRow {
            price: Some(Price {
                region: Region::Tw,
                original_cents: 100,
                final_cents: 40,
                discount_pct,
                updated: None,
            }),
            ..row()
        };
        assert!(close(score(&priced(60), &s, NOW).unwrap(), 60.0));
        assert!(
            close(score(&priced(0), &s, NOW).unwrap(), 0.0),
            "no sale is 0 points, not missing data"
        );
        assert!(
            PRESETS.iter().all(|(_, w)| w.discount == 0),
            "no preset counts it"
        );
    }

    #[test]
    fn completion_uses_unlock_ratio() {
        use crate::model::Achievements;
        let s = only(Factor::Completion);
        assert_eq!(score(&row(), &s, NOW), None, "no stats file is not counted");
        let r = GameRow {
            achievements: Some(Achievements {
                unlocked: 10,
                total: 40,
            }),
            ..row()
        };
        assert!(close(score(&r, &s, NOW).unwrap(), 25.0));
        assert!(
            PRESETS.iter().all(|(_, w)| w.completion == 0),
            "no preset counts it"
        );
    }

    #[test]
    fn note_factors() {
        use crate::notes::{Note, NoteStatus};
        let s = only(Factor::MyRating);
        assert_eq!(score(&row(), &s, NOW), None, "no rating is not counted");
        let rated = |r| GameRow {
            note: Note {
                rating: Some(r),
                ..Note::default()
            },
            ..row()
        };
        assert_eq!(score(&rated(5), &s, NOW), Some(100.0));
        assert_eq!(score(&rated(3), &s, NOW), Some(50.0));
        assert_eq!(score(&rated(1), &s, NOW), Some(0.0));
        let s = only(Factor::Status);
        assert_eq!(score(&row(), &s, NOW), None, "no status is not counted");
        let with = |st| GameRow {
            note: Note {
                status: Some(st),
                ..Note::default()
            },
            ..row()
        };
        assert_eq!(score(&with(NoteStatus::Want), &s, NOW), Some(100.0));
        assert_eq!(score(&with(NoteStatus::Playing), &s, NOW), Some(100.0));
        assert_eq!(score(&with(NoteStatus::Finished), &s, NOW), Some(50.0));
        assert_eq!(score(&with(NoteStatus::Abandoned), &s, NOW), Some(0.0));
        assert!(
            PRESETS
                .iter()
                .all(|(_, w)| w.my_rating == 0 && w.status == 0),
            "no preset counts it"
        );
    }

    /// An older settings.json has no completion weight: it reads as 0, and the score is the same
    /// with or without achievement data.
    #[test]
    fn old_settings_score_unchanged() {
        use crate::model::Achievements;
        let old = r#"{"weights":{"rating":3,"reviews":1,"release":0,"update":2,"unplayed":1,"idle":0,"tags":0},"tag_prefs":[]}"#;
        let s: ScoreSettings = serde_json::from_str(old).unwrap();
        assert_eq!(s.weights.completion, 0);
        assert_eq!((s.weights.my_rating, s.weights.status), (0, 0));
        let plain = reviewed(48, 50);
        let with = GameRow {
            achievements: Some(Achievements {
                unlocked: 1,
                total: 4,
            }),
            note: crate::notes::Note {
                status: Some(crate::notes::NoteStatus::Abandoned),
                rating: Some(1),
                text: "x".into(),
                ..Default::default()
            },
            ..plain.clone()
        };
        assert_eq!(score(&plain, &s, NOW), score(&with, &s, NOW));
        assert!(score(&plain, &s, NOW).is_some());
    }

    /// A game nobody reviewed must not lead the view that says what to play next.
    #[test]
    fn a_missing_rating_ranks_below_any_good_one_in_the_backlog_view() {
        let backlog = ScoreSettings {
            weights: PRESETS[3].1,
            tag_prefs: Vec::new(),
        };
        let never_played = |review| {
            let r = GameRow { review, ..row() };
            score(&r, &backlog, NOW).unwrap()
        };
        let counts = |positive, total| Some(Review::from_counts("", positive, total));
        let none = never_played(None);
        assert!(close(none, 100.0 * 7.0 / 9.0), "{none}");
        assert_eq!(never_played(counts(0, 0)), none, "0 reviews are none");
        assert_eq!(never_played(counts(0, 1)), none, "as one negative review");
        assert!(none < never_played(counts(1, 1)));
        assert!(never_played(counts(1, 1)) < never_played(counts(9_500, 10_000)));
    }

    #[test]
    fn missing_factors_shrink_denominator() {
        let s = ScoreSettings::default();
        // No date and no tags: left out. No reviews: positive reviews (4) count as 0, their number
        // is left out. Never played (2) and time since last played (1) are both 1.
        assert!(close(score(&row(), &s, NOW).unwrap(), 100.0 * 3.0 / 7.0));
        let parts = contributions(&row(), &s, NOW);
        assert_eq!(
            parts.iter().map(|p| p.0).collect::<Vec<_>>(),
            [Factor::Rating, Factor::Unplayed, Factor::Idle]
        );
        // Played, just now: never played 0 × 2, time since last played 0 × 1, positive x × 4,
        // review count y × 1.
        let r = reviewed(48, 50);
        let want = 100.0 * (4.0 * wilson_lower(48, 50).unwrap() + (51f64).log10() / 6.0) / 8.0;
        assert!(close(score(&r, &s, NOW).unwrap(), want));
    }

    #[test]
    fn zero_weights_give_no_score() {
        with_lang(Lang::ZhTw, || {
            let s = ScoreSettings {
                weights: Weights {
                    rating: 0,
                    reviews: 0,
                    release: 0,
                    update: 0,
                    unplayed: 0,
                    idle: 0,
                    tags: 0,
                    completion: 0,
                    my_rating: 0,
                    status: 0,
                    discount: 0,
                },
                tag_prefs: Vec::new(),
            };
            assert_eq!(score(&reviewed(9, 10), &s, NOW), None);
            assert!(explain(&reviewed(9, 10), &s, NOW).contains("沒有可計算")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn explain_lists_each_factor() {
        with_lang(Lang::ZhTw, || {
            let text = explain(&row(), &ScoreSettings::default(), NOW);
            assert_eq!(
                text.lines().collect::<Vec<_>>(),
                [
                    "好評（信賴修正）：0 分 × 權重 4（沒有評論資料）", // cjk-ok: zh-TW wording
                    "沒玩過：100 分 × 權重 2",                         // cjk-ok: zh-TW wording
                    "多久沒玩：100 分 × 權重 1",                       // cjk-ok: zh-TW wording
                ]
            );
        });
        // Reviews that earn nothing are not missing ones.
        let bad = explain(&reviewed(0, 10), &only(Factor::Rating), NOW);
        assert_eq!(bad, "Positive reviews (adjusted): 0 points × weight 1");
    }

    #[test]
    fn settings_default_and_roundtrip() {
        let s: ScoreSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.weights, PRESETS[0].1);
        let custom = ScoreSettings {
            weights: PRESETS[3].1,
            tag_prefs: vec![(19, -2)],
        };
        let back: ScoreSettings =
            serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn labels() {
        let labels = || FACTORS.map(Factor::label);
        assert_eq!(
            with_lang(Lang::ZhTw, labels),
            [
                "好評（信賴修正）", // cjk-ok: zh-TW wording
                "評論數",           // cjk-ok: zh-TW wording
                "發行日新近",       // cjk-ok: zh-TW wording
                "最近更新",         // cjk-ok: zh-TW wording
                "沒玩過",           // cjk-ok: zh-TW wording
                "多久沒玩",         // cjk-ok: zh-TW wording
                "標籤偏好",         // cjk-ok: zh-TW wording
                "成就完成度",       // cjk-ok: zh-TW wording
                "自評",             // cjk-ok: zh-TW wording
                "註記狀態",         // cjk-ok: zh-TW wording
                "折扣",             // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            labels(),
            [
                "Positive reviews (adjusted)",
                "Number of reviews",
                "Newly released",
                "Recently updated",
                "Never played",
                "Time since last played",
                "Tag preferences",
                "Achievement progress",
                "My rating",
                "Note status",
                "Discount",
            ]
        );
    }

    #[test]
    fn explanation_in_english() {
        let s = only(Factor::Discount);
        let nothing = "Nothing to calculate (no data, or all weights are 0)";
        assert_eq!(explain(&row(), &s, NOW), nothing);
        for (discount_pct, want) in [
            (0, "Discount: 0 points × weight 1"),
            (1, "Discount: 1 point × weight 1"),
            (2, "Discount: 2 points × weight 1"),
        ] {
            let r = GameRow {
                price: Some(crate::model::Price {
                    region: Region::Tw,
                    original_cents: 100,
                    final_cents: 100,
                    discount_pct,
                    updated: None,
                }),
                ..row()
            };
            assert_eq!(explain(&r, &s, NOW), want);
        }
    }
}
