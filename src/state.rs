//! State of a data source: not read, loading, read, failed (perhaps keeping the last data),
//! unavailable.
//!
//! Replaces "`Option` plus extra flags": when `None` means not read, loading, failed and no key all
//! at once, it is easy to take "this read failed, but the last data is still there" for no data and
//! throw it away.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

/// Why a source is unavailable; it does not get better by itself, only after the user acts or a
/// file appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No API key (or the key cannot be read).
    NoKey,
    /// Steam was not found, or the Steam files cannot be read.
    NoSteam,
    /// No usable Steam account.
    NoAccount,
    /// The file does not exist (not installed or not created yet).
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

/// The state of one data source.
#[derive(Debug, Clone, Default)]
pub enum Source<T> {
    /// Not read yet.
    #[default]
    NotLoaded,
    /// Loading; last is the data read last time.
    Loading { last: Option<T> },
    /// Read.
    Ready(T),
    /// Reading failed; last is the data read last time, still in use.
    Failed {
        last: Option<T>,
        error: Problem,
        at: Instant,
    },
    /// This source is unavailable by nature (no key, Steam not found and so on) and does not get
    /// better by itself.
    Unavailable(Reason),
}

impl<T> Source<T> {
    /// Failed, with no old data.
    pub fn failed(error: impl fmt::Display + Send + Sync + 'static) -> Self {
        Self::Failed {
            last: None,
            error: Problem::new(error),
            at: Instant::now(),
        }
    }

    /// The usable data: what was read, or the last data kept while loading or after a failure.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            Self::Loading { last } | Self::Failed { last, .. } => last.as_ref(),
            Self::NotLoaded | Self::Unavailable(_) => None,
        }
    }

    /// Loading (with or without old data).
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// Loading with no data at all to use: the screen should show "loading".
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

    /// When it failed; None when it is not in the failed state.
    pub fn failed_at(&self) -> Option<Instant> {
        match self {
            Self::Failed { at, .. } => Some(*at),
            _ => None,
        }
    }

    /// Starts a read: the state becomes loading, keeping the data that is usable now.
    pub fn start_loading(&mut self) {
        let last = self.take_value();
        *self = Self::Loading { last };
    }

    /// Applies the result of a read: on success the new data replaces the old; on failure the
    /// usable old data is kept and the error noted.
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

    /// Takes out the usable data, and the state goes back to not read.
    fn take_value(&mut self) -> Option<T> {
        match std::mem::take(self) {
            Self::Ready(v) => Some(v),
            Self::Loading { last } | Self::Failed { last, .. } => last,
            Self::NotLoaded | Self::Unavailable(_) => None,
        }
    }

    /// The same kind of state and the same usable data (the error message and time are not
    /// compared): decides whether the list is rebuilt.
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

/// The failure time is only a record and takes no part in the comparison.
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
        assert!(
            s.is_loading() && !s.is_waiting(),
            "with old data there is no need to wait"
        );
    }

    #[test]
    fn failure_keeps_last_data_and_records_error() {
        let mut s = Source::Ready(vec![1, 2]);
        s.apply(Err("timed out"));
        assert_eq!(s.value(), Some(&vec![1, 2]), "the last data is still used");
        assert_eq!(s.error().as_deref(), Some("timed out"));
        assert!(s.failed_at().is_some());
        // Still kept after another failure.
        s.start_loading();
        s.apply(Err("timed out again"));
        assert_eq!(s.value(), Some(&vec![1, 2]));
        assert_eq!(s.error().as_deref(), Some("timed out again"));
        // Success clears the error.
        s.apply(Ok::<_, &str>(vec![3]));
        assert_eq!(s, Source::Ready(vec![3]));
        assert_eq!(s.error(), None);
        assert_eq!(s.failed_at(), None);
    }

    #[test]
    fn failure_without_last_data_has_no_value() {
        let mut s = Source::<u32>::NotLoaded;
        s.start_loading();
        s.apply(Err("broken"));
        assert_eq!(s.value(), None);
        assert_eq!(s.error().as_deref(), Some("broken"));
        assert!(!s.is_loading());
        let mut u = Source::<u32>::Unavailable(Reason::NoKey);
        u.apply(Err("x"));
        assert_eq!(u.value(), None, "an unavailable source has no old data");
    }

    #[test]
    fn equality_ignores_failure_time_and_same_data_ignores_message() {
        let a = Source::<u32>::failed("x");
        let b = Source::<u32>::failed("x");
        assert_eq!(a, b, "time is not compared");
        assert_ne!(a, Source::failed("y"));
        assert!(a.same_data(&Source::failed("y")), "message is not compared");
        assert!(!a.same_data(&Source::Loading { last: None }));
        assert!(!Source::Ready(1).same_data(&Source::Ready(2)));
        let kept = Source::Failed {
            last: Some(1),
            error: "x".into(),
            at: Instant::now(),
        };
        assert!(!kept.same_data(&Source::Ready(1)), "different states");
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
            assert_eq!(s.error().as_deref(), Some("找不到 Steam 安裝")); // cjk-ok: zh-TW wording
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
