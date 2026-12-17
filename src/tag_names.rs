//! 商店標籤名稱：以 Steam 的標籤 ID 查名稱。名稱來自 IStoreService/GetTagList，
//! 優先用繁中，沒有才用英文；兩份都還沒拿到時顯示替代文字。

use std::collections::HashMap;

use crate::model::Tag;
use crate::t;

/// 表格一列最多顯示幾個標籤（篩選仍看全部標籤）。
pub const SHOWN_TAGS: usize = 5;

/// 標籤 ID 對名稱。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagNames {
    zh: HashMap<u32, String>,
    en: HashMap<u32, String>,
}

impl TagNames {
    pub fn new(zh: &[(u32, String)], en: &[(u32, String)]) -> Self {
        Self {
            zh: zh.iter().cloned().collect(),
            en: en.iter().cloned().collect(),
        }
    }

    /// 沒有任何名稱（標籤清單還沒拿到或抓取失敗）。
    pub fn is_empty(&self) -> bool {
        self.zh.is_empty() && self.en.is_empty()
    }

    /// The Chinese name, else the English one, else a placeholder in the current language. The
    /// table's rows keep these names, so a change of language has to rebuild them.
    pub fn name(&self, id: u32) -> String {
        self.zh
            .get(&id)
            .or_else(|| self.en.get(&id))
            .cloned()
            .unwrap_or_else(|| t!("tag.unknown", id = id))
    }

    /// 依序把標籤 ID 換成帶名稱的標籤。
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
                &[(19, "動作".into())],
                &[(19, "Action".into()), (492, "Indie".into())],
            );
            assert_eq!(names.name(19), "動作");
            assert_eq!(names.name(492), "Indie");
            assert_eq!(names.name(7), "標籤 #7");
            assert!(!names.is_empty());
            assert!(TagNames::default().is_empty());
            assert_eq!(
                names.tags(&[492, 19]),
                [
                    Tag {
                        id: 492,
                        name: "Indie".into()
                    },
                    Tag {
                        id: 19,
                        name: "動作".into()
                    }
                ]
            );
        });
    }

    #[test]
    fn placeholder_is_translated() {
        assert_eq!(TagNames::default().name(7), "Tag #7");
    }
}
