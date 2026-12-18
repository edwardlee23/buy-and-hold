//! 「下一款玩什麼」的分數：使用者自訂權重的透明公式，0–100 分。
//!
//! 每個因子正規化到 0–1，分數 = 100 × Σ(權重 × 值) / Σ(權重)，只算有資料、權重大於 0 的因子。

use serde::{Deserialize, Serialize};

use crate::model::GameRow;
use crate::t;

const DAY: f64 = 86_400.0;
const YEAR: f64 = 365.25 * DAY;
/// Wilson 下界的 z 值（95%）。
const Z: f64 = 1.96;
/// 標籤偏好的上下限。
pub const TAG_PREF_MAX: i8 = 3;
/// 權重上限。
pub const WEIGHT_MAX: u8 = 10;

/// 各因子的權重（0–10）。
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
    /// 成就完成度；舊設定沒有這個欄位，讀進來是 0（分數不變）。
    pub completion: u8,
    /// 註記的自評；舊設定讀進來是 0。
    pub my_rating: u8,
    /// 註記的狀態；舊設定讀進來是 0。
    pub status: u8,
    /// 折扣（願望清單的價格）；舊設定沒有這個欄位，讀進來是 0（分數不變）。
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

/// 分數設定：權重與標籤偏好（標籤 ID, −3 到 +3）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoreSettings {
    pub weights: Weights,
    pub tag_prefs: Vec<(u32, i8)>,
}

/// 因子。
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

    /// 這一款在這個因子的值（0–1）；沒資料時為 None。
    pub fn value(self, r: &GameRow, s: &ScoreSettings, now: i64) -> Option<f64> {
        let age = |ts: i64| (now - ts) as f64;
        match self {
            Factor::Rating => r
                .review
                .as_ref()
                .and_then(|v| wilson_lower(v.positive, v.total)),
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
            // 解鎖比例：玩到一半的遊戲高於沒動過的；本機沒有統計檔時不計入。
            Factor::Completion => r.achievements.map(|a| a.ratio()),
            // 自評 1–5 換成 0–1；沒自評不計入。
            Factor::MyRating => r.note.rating.map(|v| f64::from(v.clamp(1, 5) - 1) / 4.0),
            // 想玩、玩到一半加分，放棄扣分；沒設狀態不計入。
            Factor::Status => r.note.status.map(|s| s.score_value()),
            // 折扣百分比；沒有價格資料（已擁有、還沒抓到、不能買）時不計入。
            Factor::Discount => r.price.map(|p| f64::from(p.discount_pct) / 100.0),
        }
    }
}

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

/// 好評率的 Wilson 下界（95%）；沒有評論時為 None。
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

/// 每個有資料、權重大於 0 的因子：(因子, 值, 權重)。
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

/// 分數（0–100）；沒有任何可算的因子時為 None。
pub fn score(r: &GameRow, s: &ScoreSettings, now: i64) -> Option<f64> {
    let parts = contributions(r, s, now);
    let total: f64 = parts.iter().map(|(_, _, w)| f64::from(*w)).sum();
    (total > 0.0)
        .then(|| 100.0 * parts.iter().map(|(_, v, w)| v * f64::from(*w)).sum::<f64>() / total)
}

/// 滑鼠提示：各因子的值與權重。
pub fn explain(r: &GameRow, s: &ScoreSettings, now: i64) -> String {
    let parts = contributions(r, s, now);
    if parts.is_empty() {
        return t!("score.nothing");
    }
    parts
        .iter()
        .map(|(f, v, w)| {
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
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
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
        assert_eq!(score(&reviewed(0, 0), &s, NOW), None, "0 則不是資料");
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
        // 一年是 365.25 天。
        let ten_years = GameRow {
            release_ts: Some(NOW - 315_576_000),
            ..row()
        };
        assert!(close(score(&ten_years, &s, NOW).unwrap(), 50.0));
        assert!(
            close(score(&at(-1.0), &s, NOW).unwrap(), 100.0),
            "未來的日期"
        );
        assert_eq!(score(&row(), &s, NOW), None);
        let s = only(Factor::Update);
        for (days_ago, want) in [(365, 50.0), (5000, 0.0), (-30, 100.0)] {
            let up = GameRow {
                last_update: Some(NOW - days_ago * 86_400),
                ..row()
            };
            let got = score(&up, &s, NOW).unwrap();
            assert!(close(got, want), "{days_ago} 天前更新：{got}");
        }
    }

    #[test]
    fn unplayed_and_idle() {
        let s = only(Factor::Unplayed);
        assert_eq!(score(&row(), &s, NOW), Some(100.0));
        assert_eq!(score(&reviewed(1, 1), &s, NOW), Some(0.0));
        let s = only(Factor::Idle);
        assert_eq!(score(&row(), &s, NOW), Some(100.0), "從沒玩過");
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
        assert_eq!(score(&tagged(&[19]), &s, NOW), None, "沒設偏好");
        s.tag_prefs = vec![(19, 3), (21, -1), (22, 2)];
        assert_eq!(score(&row(), &s, NOW), None, "這一款沒有標籤");
        assert_eq!(score(&tagged(&[19]), &s, NOW), Some(100.0));
        assert_eq!(score(&tagged(&[5]), &s, NOW), Some(50.0), "沒對到偏好");
        assert!(close(score(&tagged(&[21]), &s, NOW).unwrap(), 100.0 / 3.0));
        assert_eq!(
            score(&tagged(&[19, 22]), &s, NOW),
            Some(100.0),
            "總和限制在 +3"
        );
        s.tag_prefs = vec![(19, -3), (22, -2)];
        assert_eq!(
            score(&tagged(&[19, 22]), &s, NOW),
            Some(0.0),
            "總和限制在 -3"
        );
    }

    #[test]
    fn discount_uses_price_discount_and_free_counts() {
        use crate::model::Price;
        let s = only(Factor::Discount);
        assert_eq!(score(&row(), &s, NOW), None, "沒有價格不計入");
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
            "沒特價是 0 分，不是無資料"
        );
        assert!(PRESETS.iter().all(|(_, w)| w.discount == 0), "預設組都不計");
    }

    #[test]
    fn completion_uses_unlock_ratio() {
        use crate::model::Achievements;
        let s = only(Factor::Completion);
        assert_eq!(score(&row(), &s, NOW), None, "沒有統計檔不計入");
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
            "預設組都不計"
        );
    }

    #[test]
    fn note_factors() {
        use crate::notes::{Note, NoteStatus};
        let s = only(Factor::MyRating);
        assert_eq!(score(&row(), &s, NOW), None, "沒自評不計入");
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
        assert_eq!(score(&row(), &s, NOW), None, "沒設狀態不計入");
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
            "預設組都不計"
        );
    }

    /// 舊版 settings.json 沒有完成度的權重：讀進來是 0，有沒有成就資料分數都一樣。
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
            },
            ..plain.clone()
        };
        assert_eq!(score(&plain, &s, NOW), score(&with, &s, NOW));
        assert!(score(&plain, &s, NOW).is_some());
    }

    #[test]
    fn missing_factors_shrink_denominator() {
        let s = ScoreSettings::default();
        // 沒評論、沒日期、沒標籤：只剩沒玩過（2）與多久沒玩（1），都是 1。
        assert_eq!(score(&row(), &s, NOW), Some(100.0));
        let parts = contributions(&row(), &s, NOW);
        assert_eq!(
            parts.iter().map(|p| p.0).collect::<Vec<_>>(),
            [Factor::Unplayed, Factor::Idle]
        );
        // 玩過、剛玩：沒玩過 0 × 2、多久沒玩 0 × 1、好評 x × 4、評論數 y × 1。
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
            assert!(explain(&reviewed(9, 10), &s, NOW).contains("沒有可計算"));
        });
    }

    #[test]
    fn explain_lists_each_factor() {
        with_lang(Lang::ZhTw, || {
            let text = explain(&row(), &ScoreSettings::default(), NOW);
            assert_eq!(text, "沒玩過：100 分 × 權重 2\n多久沒玩：100 分 × 權重 1");
        });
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
                "好評（信賴修正）",
                "評論數",
                "發行日新近",
                "最近更新",
                "沒玩過",
                "多久沒玩",
                "標籤偏好",
                "成就完成度",
                "自評",
                "註記狀態",
                "折扣",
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
