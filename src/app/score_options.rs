//! 「分數設定」的選項：目前的預設組與還能加入的標籤偏好。

use crate::model::Tag;
use crate::score::{PRESETS, ScoreSettings, Weights};

/// 目前的權重等於哪一個預設組；都不是時為 None。
pub fn preset_name(w: &Weights) -> Option<&'static str> {
    PRESETS.iter().find(|(_, p)| p == w).map(|(n, _)| *n)
}

/// 還沒設偏好的標籤（給「加入標籤」選單）；只過濾，順序沿用 all_tags（呼叫端已依名稱排序）。
pub fn addable_tags<'a>(all_tags: &'a [Tag], s: &ScoreSettings) -> Vec<&'a Tag> {
    all_tags
        .iter()
        .filter(|t| !s.tag_prefs.iter().any(|(id, _)| *id == t.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_name_matches_exact_weights() {
        assert_eq!(preset_name(&Weights::default()), Some("均衡"));
        assert_eq!(preset_name(&PRESETS[3].1), Some("清庫存"));
        let mut w = Weights::default();
        w.rating += 1;
        assert_eq!(preset_name(&w), None);
    }

    #[test]
    fn addable_tags_skip_existing_prefs() {
        let all = [
            Tag {
                id: 19,
                name: "動作".into(),
            },
            Tag {
                id: 21,
                name: "冒險".into(),
            },
        ];
        let s = ScoreSettings {
            tag_prefs: vec![(19, 2)],
            ..ScoreSettings::default()
        };
        let ids: Vec<u32> = addable_tags(&all, &s).iter().map(|t| t.id).collect();
        assert_eq!(ids, [21]);
    }
}
