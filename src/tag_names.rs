//! Store tag names: looks up a name by Steam's tag ID. The names come from
//! IStoreService/GetTagList, one list per language; when the current language has none, other
//! languages are used in fallback order, and a placeholder is shown until any has arrived.

use std::collections::HashMap;

use crate::i18n::{Lang, lang};
use crate::model::Tag;
use crate::t;

/// The most tags shown in a table row (the filter still looks at all tags).
pub const SHOWN_TAGS: usize = 5;

/// Tag ID to name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagNames {
    /// In the order of Lang::ALL; empty for a language whose list has not arrived.
    by_lang: [HashMap<u32, String>; 5],
}

impl TagNames {
    #[cfg(test)]
    pub fn new(zh: &[(u32, String)], en: &[(u32, String)]) -> Self {
        let mut names = Self::default();
        names.set(Lang::ZhTw, zh.to_vec());
        names.set(Lang::En, en.to_vec());
        names
    }

    /// Takes the list of one language; the others stay.
    pub fn set(&mut self, lang: Lang, names: Vec<(u32, String)>) {
        self.by_lang[lang as usize] = names.into_iter().collect();
    }

    /// Whether the list of this language has arrived.
    pub fn has(&self, lang: Lang) -> bool {
        !self.by_lang[lang as usize].is_empty()
    }

    /// The name in the current language, else in another one, else a placeholder. The table's
    /// rows keep these names, so a change of language has to rebuild them.
    pub fn name(&self, id: u32) -> String {
        lang()
            .fallbacks()
            .into_iter()
            .find_map(|l| self.by_lang[l as usize].get(&id))
            .cloned()
            .unwrap_or_else(|| t!("tag.unknown", id = id))
    }

    /// The ID of a tag by its name in any language, ignoring case; the current language and its
    /// fallbacks are looked at first. None when no list has that name.
    pub fn find(&self, name: &str) -> Option<u32> {
        let wanted = name.trim().to_lowercase();
        lang().fallbacks().into_iter().find_map(|l| {
            (self.by_lang[l as usize].iter())
                .filter(|(_, n)| n.to_lowercase() == wanted)
                .map(|(id, _)| *id)
                .min()
        })
    }

    /// Turns tag IDs into tags with names, in order.
    pub fn tags(&self, ids: &[u32]) -> Vec<Tag> {
        ids.iter()
            .map(|&id| Tag {
                id,
                name: self.name(id),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn name_prefers_chinese_then_english_then_placeholder() {
        with_lang(Lang::ZhTw, || {
            let names = TagNames::new(
                &[(19, "動作".into())], // cjk-ok: zh-TW sample tag name
                &[(19, "Action".into()), (492, "Indie".into())],
            );
            assert_eq!(names.name(19), "動作"); // cjk-ok: zh-TW sample tag name
            assert_eq!(names.name(492), "Indie");
            assert_eq!(names.name(7), "標籤 #7"); // cjk-ok: zh-TW wording
            assert!(names.has(Lang::ZhTw) && names.has(Lang::En));
            assert!(!names.has(Lang::Ja));
            assert_eq!(
                names.tags(&[492, 19]),
                [
                    Tag {
                        id: 492,
                        name: "Indie".into()
                    },
                    Tag {
                        id: 19,
                        name: "動作".into() // cjk-ok: zh-TW sample tag name
                    }
                ]
            );
        });
    }

    #[test]
    fn missing_names_come_from_english_then_chinese_then_the_rest() {
        let list = |ids: &[u32], lang: Lang| -> Vec<_> {
            ids.iter().map(|&id| (id, lang.code().to_owned())).collect()
        };
        let mut names = TagNames::default();
        names.set(Lang::Ja, list(&[1], Lang::Ja));
        names.set(Lang::En, list(&[1, 2], Lang::En));
        names.set(Lang::ZhTw, list(&[1, 2, 3], Lang::ZhTw));
        names.set(Lang::Ko, list(&[1, 2, 3, 4], Lang::Ko));
        let shown =
            |names: &TagNames, lang| with_lang(lang, || [1, 2, 3, 4].map(|id| names.name(id)));
        assert_eq!(shown(&names, Lang::Ja), ["ja", "en", "zh-TW", "ko"]);
        assert_eq!(shown(&names, Lang::De), ["en", "en", "zh-TW", "ko"]);
        names.set(Lang::Ja, list(&[4], Lang::Ja));
        assert_eq!(
            shown(&names, Lang::Ja),
            ["en", "en", "zh-TW", "ja"],
            "replaced as a whole"
        );
    }

    #[test]
    fn tags_are_found_by_name_in_any_language() {
        let list = |names: &[(u32, &str)]| -> Vec<_> {
            names.iter().map(|&(id, n)| (id, n.to_owned())).collect()
        };
        let mut names = TagNames::default();
        names.set(
            Lang::En,
            list(&[(19, "Action"), (492, "Indie"), (7, "Same")]),
        );
        names.set(Lang::De, list(&[(19, "Aktion"), (8, "Same"), (6, "Same")]));
        with_lang(Lang::En, || {
            assert_eq!(names.find(" aCTION "), Some(19));
            assert_eq!(names.find("aktion"), Some(19), "another language");
            assert_eq!(names.find("Same"), Some(7), "the current language first");
            assert_eq!(names.find("Nope"), None);
        });
        assert_eq!(
            with_lang(Lang::De, || names.find("same")),
            Some(6),
            "the smallest ID of one list, whatever the order"
        );
    }

    #[test]
    fn placeholder_is_translated() {
        assert_eq!(TagNames::default().name(7), "Tag #7");
    }
}
