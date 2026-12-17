//! 錯誤列：保留最近幾則錯誤，重複的合併計數，超過上限的舊錯誤計入「已省略」。

/// 錯誤列最多保留幾則。
pub const MAX_ERRORS: usize = 5;

/// 錯誤訊息與出現次數；另記因超過上限而省略的則數。
#[derive(Default)]
pub struct ErrorLog {
    items: Vec<(String, usize)>,
    dropped: usize,
}

impl ErrorLog {
    /// 已有相同訊息就計數加一並移到最後；超過上限時省略最舊的一則並記下。
    pub fn push(&mut self, msg: String) {
        if let Some(i) = self.items.iter().position(|(m, _)| *m == msg) {
            let (m, n) = self.items.remove(i);
            self.items.push((m, n + 1));
            return;
        }
        self.items.push((msg, 1));
        if self.items.len() > MAX_ERRORS {
            self.items.remove(0);
            self.dropped += 1;
        }
    }

    /// 要顯示的各行；重複出現的註明次數。
    pub fn lines(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|(m, n)| {
                if *n > 1 {
                    format!("{m}（×{n}）")
                } else {
                    m.clone()
                }
            })
            .collect()
    }

    /// 關閉畫面上顯示成 line 的那一則；已經不在（例如次數剛好變了）就不動。
    pub fn dismiss(&mut self, line: &str) {
        if let Some(i) = self.lines().iter().position(|l| l == line) {
            self.items.remove(i);
        }
    }

    /// 有省略時的提示。
    pub fn dropped_note(&self) -> Option<String> {
        (self.dropped > 0).then(|| format!("另有 {} 則較早的錯誤已省略", self.dropped))
    }

    pub fn clear_dropped(&mut self) {
        self.dropped = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn duplicate_anywhere_is_counted_not_added() {
        with_lang(Lang::ZhTw, || {
            let mut log = ErrorLog::default();
            log.push("a".into());
            log.push("b".into());
            log.push("a".into());
            assert_eq!(log.lines(), ["b", "a（×2）"]);
        });
    }

    #[test]
    fn overflow_is_reported_not_silent() {
        with_lang(Lang::ZhTw, || {
            let mut log = ErrorLog::default();
            for i in 0..MAX_ERRORS + 2 {
                log.push(i.to_string());
            }
            assert_eq!(log.lines(), ["2", "3", "4", "5", "6"]);
            assert_eq!(
                log.dropped_note().as_deref(),
                Some("另有 2 則較早的錯誤已省略")
            );
            log.clear_dropped();
            assert_eq!(log.dropped_note(), None);
        });
    }

    #[test]
    fn dismiss_removes_one() {
        with_lang(Lang::ZhTw, || {
            let mut log = ErrorLog::default();
            log.push("a".into());
            log.push("b".into());
            log.push("b".into());
            log.dismiss("a");
            assert_eq!(log.lines(), ["b（×2）"]);
            // 畫面上還是舊的次數：不關錯別則。
            log.dismiss("b");
            assert_eq!(log.lines(), ["b（×2）"]);
            log.dismiss("b（×2）");
            assert!(log.lines().is_empty());
        });
    }
}
