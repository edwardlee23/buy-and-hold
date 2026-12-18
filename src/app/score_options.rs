//! Options of the score settings: the preset the weights match and the tags that can still get a preference.

use crate::model::Tag;
use crate::score::{PRESETS, ScoreSettings, Weights};
use crate::t;

/// Which preset (id) the current weights equal; None when they equal none.
pub fn preset_id(w: &Weights) -> Option<&'static str> {
    PRESETS.iter().find(|(_, p)| p == w).map(|(id, _)| *id)
}

/// The preset name shown to the user; an unknown id is shown as it is.
pub fn preset_label(id: &'static str) -> String {
    match id {
        "balanced" => t!("score.preset.balanced"),
        "acclaimed" => t!("score.preset.acclaimed"),
        "newest" => t!("score.preset.newest"),
        "backlog" => t!("score.preset.backlog"),
        other => other.to_string(),
    }
}

/// Tags without a preference yet (for the "add tag" menu); this only filters and keeps the order of all_tags
/// (the caller sorted it by name).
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
    fn preset_id_matches_exact_weights() {
        assert_eq!(preset_id(&Weights::default()), Some("balanced"));
        assert_eq!(preset_id(&PRESETS[3].1), Some("backlog"));
        let mut w = Weights::default();
        w.rating += 1;
        assert_eq!(preset_id(&w), None);
    }

    #[test]
    fn addable_tags_skip_existing_prefs() {
        let all = [
            Tag {
                id: 19,
                name: "Action".into(),
            },
            Tag {
                id: 21,
                name: "Adventure".into(),
            },
        ];
        let s = ScoreSettings {
            tag_prefs: vec![(19, 2)],
            ..ScoreSettings::default()
        };
        let ids: Vec<u32> = addable_tags(&all, &s).iter().map(|t| t.id).collect();
        assert_eq!(ids, [21]);
    }

    #[test]
    fn preset_labels_in_english() {
        assert_eq!(
            PRESETS.map(|(id, _)| preset_label(id)),
            ["Balanced", "Acclaimed", "Newest", "Backlog"]
        );
        assert_eq!(preset_label("something_else"), "something_else");
    }
}
