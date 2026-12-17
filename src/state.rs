//! 資料來源的狀態：還沒讀、讀取中、讀到、失敗（可能留著上次的資料）、不可用。
//!
//! 用來取代「`Option` 加上補充旗標」：`None` 同時代表還沒讀、讀取中、讀失敗與沒有 key 時，
//! 很容易把「這次失敗了，但上次的資料還在」誤當成沒有資料而丟掉。

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

/// 來源為什麼不可用；不會自己變好，要使用者處理或檔案出現後才會改變。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// 沒有 API key（或 key 讀不到）。
    NoKey,
    /// 找不到 Steam，或無法讀取 Steam 檔案。
    NoSteam,
    /// 沒有可用的 Steam 帳號。
    NoAccount,
    /// 檔案不存在（沒裝或還沒產生）。
    NotFound,
    /// The wishlist is empty, or the profile is private: Steam's answer is the same.
    EmptyOrPrivate,
}

/// An error that is kept as it is and worded when shown, so that it follows the language.
#[derive(Clone)]
pub struct Problem(Arc<dyn fmt::Display + Send + Sync>);

impl Problem {
    fn new(error: impl fmt::Display + Send + Sync + 'static) -> Self {
        Self(Arc::new(error))
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Debug for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

/// Equal when the user reads the same.
impl PartialEq for Problem {
    fn eq(&self, other: &Self) -> bool {
        self.to_string() == other.to_string()
    }
}

#[cfg(test)]
impl From<&'static str> for Problem {
    fn from(text: &'static str) -> Self {
        Self::new(text)
    }
}

/// 一個資料來源的狀態。
#[derive(Debug, Clone, Default)]
pub enum Source<T> {
    /// 還沒讀。
    #[default]
    NotLoaded,
    /// 讀取中；last 是上次讀到的資料。
    Loading { last: Option<T> },
    /// 讀到了。
    Ready(T),
    /// 讀取失敗；last 是上次讀到、仍沿用的資料。
    Failed {
        last: Option<T>,
        error: Problem,
        at: Instant,
    },
    /// 這個來源本來就不可用（沒 key、找不到 Steam 等），不會自己變好。
    Unavailable(Reason),
}

impl<T> Source<T> {
    /// 失敗、且沒有舊資料。
    pub fn failed(error: impl fmt::Display + Send + Sync + 'static) -> Self {
        Self::Failed {
            last: None,
            error: Problem::new(error),
            at: Instant::now(),
        }
    }

    /// 可用的資料：讀到的，或讀取中、失敗時留著的上次資料。
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            Self::Loading { last } | Self::Failed { last, .. } => last.as_ref(),
            Self::NotLoaded | Self::Unavailable(_) => None,
        }
    }

    /// 正在讀取（不論有沒有舊資料）。
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// 正在讀取，而且沒有任何資料可用：畫面該顯示「載入中」。
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::Loading { last: None })
    }

    /// The error in the current language; None unless the state is a failure.
    pub fn error(&self) -> Option<String> {
        match self {
            Self::Failed { error, .. } => Some(error.to_string()),
            _ => None,
        }
    }

    /// 失敗的時間；不是失敗狀態時為 None。
    pub fn failed_at(&self) -> Option<Instant> {
        match self {
            Self::Failed { at, .. } => Some(*at),
            _ => None,
        }
    }

    /// 送出讀取：改成讀取中，留著目前可用的資料。
    pub fn start_loading(&mut self) {
        let last = self.take_value();
        *self = Self::Loading { last };
    }

    /// 套用一次讀取結果：成功就換成新資料；失敗時保留可用的舊資料並記下錯誤。
    pub fn apply<E: fmt::Display + Send + Sync + 'static>(&mut self, result: Result<T, E>) {
        *self = match result {
            Ok(v) => Self::Ready(v),
            Err(e) => Self::Failed {
                last: self.take_value(),
                error: Problem::new(e),
                at: Instant::now(),
            },
        };
    }

    /// 取出可用的資料，狀態改回還沒讀。
    fn take_value(&mut self) -> Option<T> {
        match std::mem::take(self) {
            Self::Ready(v) => Some(v),
            Self::Loading { last } | Self::Failed { last, .. } => last,
            Self::NotLoaded | Self::Unavailable(_) => None,
        }
    }

    /// 狀態種類與可用的資料都相同（不比錯誤訊息與時間）：用來判斷要不要重建清單。
    pub fn same_data(&self, other: &Self) -> bool
    where
        T: PartialEq,
    {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.value() == other.value()
            && match (self, other) {
                (Self::Unavailable(a), Self::Unavailable(b)) => a == b,
                _ => true,
            }
    }
}

/// 失敗時間只是紀錄，不參與比較。
impl<T: PartialEq> PartialEq for Source<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NotLoaded, Self::NotLoaded) => true,
            (Self::Loading { last: a }, Self::Loading { last: b }) => a == b,
            (Self::Ready(a), Self::Ready(b)) => a == b,
            (
                Self::Failed {
                    last: a, error: ea, ..
                },
                Self::Failed {
                    last: b, error: eb, ..
                },
            ) => a == b && ea == eb,
            (Self::Unavailable(a), Self::Unavailable(b)) => a == b,
            _ => false,
        }
    }
}

impl<T: Eq> Eq for Source<T> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::steam::SteamError;

    #[test]
    fn value_keeps_last_data_while_loading_or_failed() {
        assert_eq!(Source::<u32>::NotLoaded.value(), None);
        assert_eq!(Source::Loading { last: Some(1) }.value(), Some(&1));
        assert_eq!(Source::<u32>::Loading { last: None }.value(), None);
        assert_eq!(Source::Ready(2).value(), Some(&2));
        let failed = Source::Failed {
            last: Some(3),
            error: "x".into(),
            at: Instant::now(),
        };
        assert_eq!(failed.value(), Some(&3));
        assert_eq!(Source::<u32>::failed("x").value(), None);
        assert_eq!(Source::<u32>::Unavailable(Reason::NoKey).value(), None);
    }

    #[test]
    fn loading_and_waiting() {
        let mut s = Source::<u32>::NotLoaded;
        assert!(!s.is_loading() && !s.is_waiting());
        s.start_loading();
        assert_eq!(s, Source::Loading { last: None });
        assert!(s.is_loading() && s.is_waiting());
        s.apply(Ok::<_, String>(5));
        assert_eq!(s, Source::Ready(5));
        s.start_loading();
        assert_eq!(s, Source::Loading { last: Some(5) });
        assert!(s.is_loading() && !s.is_waiting(), "有舊資料就不必等");
    }

    #[test]
    fn failure_keeps_last_data_and_records_error() {
        let mut s = Source::Ready(vec![1, 2]);
        s.apply(Err("逾時"));
        assert_eq!(s.value(), Some(&vec![1, 2]), "沿用上次的資料");
        assert_eq!(s.error().as_deref(), Some("逾時"));
        assert!(s.failed_at().is_some());
        // 再失敗一次仍留著。
        s.start_loading();
        s.apply(Err("又逾時"));
        assert_eq!(s.value(), Some(&vec![1, 2]));
        assert_eq!(s.error().as_deref(), Some("又逾時"));
        // 成功後清掉錯誤。
        s.apply(Ok::<_, &str>(vec![3]));
        assert_eq!(s, Source::Ready(vec![3]));
        assert_eq!(s.error(), None);
        assert_eq!(s.failed_at(), None);
    }

    #[test]
    fn failure_without_last_data_has_no_value() {
        let mut s = Source::<u32>::NotLoaded;
        s.start_loading();
        s.apply(Err("壞了"));
        assert_eq!(s.value(), None);
        assert_eq!(s.error().as_deref(), Some("壞了"));
        assert!(!s.is_loading());
        let mut u = Source::<u32>::Unavailable(Reason::NoKey);
        u.apply(Err("x"));
        assert_eq!(u.value(), None, "不可用的來源沒有舊資料");
    }

    #[test]
    fn equality_ignores_failure_time_and_same_data_ignores_message() {
        let a = Source::<u32>::failed("x");
        let b = Source::<u32>::failed("x");
        assert_eq!(a, b, "不比時間");
        assert_ne!(a, Source::failed("y"));
        assert!(a.same_data(&Source::failed("y")), "不比訊息");
        assert!(!a.same_data(&Source::Loading { last: None }));
        assert!(!Source::Ready(1).same_data(&Source::Ready(2)));
        let kept = Source::Failed {
            last: Some(1),
            error: "x".into(),
            at: Instant::now(),
        };
        assert!(!kept.same_data(&Source::Ready(1)), "狀態不同");
        assert!(Source::Ready(1).same_data(&Source::Ready(1)));
    }

    #[test]
    fn error_follows_the_language() {
        let mut s = Source::<u32>::NotLoaded;
        s.apply(Err(SteamError::NotInstalled));
        assert_eq!(
            s.error().as_deref(),
            Some("Steam was not found on this computer")
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(s.error().as_deref(), Some("找不到 Steam 安裝"));
        });
    }

    #[test]
    fn problems_are_compared_by_what_the_user_reads() {
        let problem = Problem::from;
        assert_eq!(problem("x"), problem("x"));
        assert_ne!(problem("x"), problem("y"));
        assert_eq!(format!("{:?}", problem("x")), "\"x\"");
    }
}
