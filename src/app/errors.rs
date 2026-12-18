//! The error list: keeps the latest errors, counts repeated ones, and counts those it had to leave
//! out.

use crate::t;

/// How many errors the list keeps.
pub const MAX_ERRORS: usize = 5;

struct Item {
    message: String,
    times: usize,
    /// The line on the screen. Made once, when the message comes: like the message it keeps its
    /// language, so a line that the user dismisses is always found.
    line: String,
}

#[derive(Default)]
pub struct ErrorLog {
    items: Vec<Item>,
    /// How many were left out because the list was full.
    dropped: usize,
}

impl ErrorLog {
    /// A message that is already there is counted and moves to the end. When the list is full,
    /// the oldest one is left out.
    pub fn push(&mut self, message: String) {
        if let Some(i) = self.items.iter().position(|item| item.message == message) {
            let times = self.items.remove(i).times + 1;
            let line = t!("errors.repeated", message = message, times = times);
            self.items.push(Item {
                message,
                times,
                line,
            });
            return;
        }
        self.items.push(Item {
            line: message.clone(),
            message,
            times: 1,
        });
        if self.items.len() > MAX_ERRORS {
            self.items.remove(0);
            self.dropped += 1;
        }
    }

    /// The lines to show; a repeated message says how often it came.
    pub fn lines(&self) -> Vec<String> {
        self.items.iter().map(|item| item.line.clone()).collect()
    }

    /// Removes the message that is shown as line. Does nothing when it is gone, for example
    /// because it was just counted again.
    pub fn dismiss(&mut self, line: &str) {
        if let Some(i) = self.items.iter().position(|item| item.line == line) {
            self.items.remove(i);
        }
    }

    /// Says how many errors were left out, if any.
    pub fn dropped_note(&self) -> Option<String> {
        (self.dropped > 0).then(|| t!("errors.dropped", count = self.dropped))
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
            assert_eq!(log.lines(), ["b", "a（×2）"]); // cjk-ok: zh-TW wording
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
                Some("另有 2 則較早的錯誤已省略") // cjk-ok: zh-TW wording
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
            assert_eq!(log.lines(), ["b（×2）"]); // cjk-ok: zh-TW wording
            // The screen still shows the old count: do not close the wrong line.
            log.dismiss("b");
            assert_eq!(log.lines(), ["b（×2）"]); // cjk-ok: zh-TW wording
            log.dismiss("b（×2）"); // cjk-ok: zh-TW wording
            assert!(log.lines().is_empty());
        });
    }

    #[test]
    fn shown_lines_keep_their_language_and_can_still_be_dismissed() {
        let mut log = ErrorLog::default();
        for message in ["a", "b", "b", "b"] {
            log.push(message.into());
        }
        let shown = ["a", "b (×3)"];
        assert_eq!(log.lines(), shown);
        with_lang(Lang::ZhTw, || {
            assert_eq!(log.lines(), shown);
            log.dismiss("b (×3)");
            assert_eq!(log.lines(), ["a"]);
        });
    }

    #[test]
    fn left_out_errors_are_counted_in_the_current_language() {
        let mut log = ErrorLog::default();
        for i in 0..MAX_ERRORS {
            log.push(i.to_string());
        }
        assert_eq!(log.dropped_note(), None);
        for want in [
            "1 earlier error is not shown",
            "2 earlier errors are not shown",
        ] {
            log.push(want.into());
            assert_eq!(log.dropped_note().as_deref(), Some(want));
        }
        let german = with_lang(Lang::De, || log.dropped_note());
        assert_eq!(
            german.as_deref(),
            Some("2 frühere Fehler werden nicht angezeigt")
        );
    }
}
