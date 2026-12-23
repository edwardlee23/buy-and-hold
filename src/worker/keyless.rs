//! Asks the Web API, without a key, for one source of one game per request: the number of players,
//! how many players have each achievement, the news, and which DLC there is. players.rs asks for the table, panel.rs
//! for the game shown in the details panel.

use std::time::{Duration, Instant};

use super::report::ErrorKind;
use super::source::{source_kind, source_url, validate};
use super::{Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};

/// How long a source whose request got no answer (network error, rate limit) comes after all other
/// work; then it has its usual turn again. While only its requests fail, they would otherwise keep
/// the host they share from the others most of the time, and a long list of other requests does not
/// hold it up for good.
const RETRY: Duration = Duration::from_secs(5 * 60);

/// Who asks. Each waits only for its own failures: one of a long list in the background does not
/// put the game that the user opens behind other work.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Asker {
    Panel,
    List,
}

/// How it went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    /// Not asked: the cache has not expired, or it failed recently.
    Known,
    /// Steam says that it has nothing, for a game with known data, which is kept.
    Refused,
    /// The reply is in the cache.
    Kept,
    /// The reply is of no use: noted in the cache, which holds for an hour.
    Failed,
    /// The cache cannot be read or written.
    NotKept,
    /// The host is paused for rate limiting.
    Limited,
    /// The host cannot be reached; it is asked again after a probe.
    Unreachable,
}

impl Worker {
    /// The host of these sources can be reached (as achievements_waiting).
    pub(super) fn keyless_reachable(&self) -> bool {
        !self.down_hosts.contains(&host_of(&http::players_url(0)))
    }

    /// It can be asked now: it is not paused for rate limiting either.
    pub(super) fn keyless_ready(&self) -> bool {
        self.keyless_reachable() && !self.http.is_paused(&http::players_url(0))
    }

    /// The source has its usual turn. Not for RETRY after a request of the same asker without an
    /// answer, whatever game is asked for meanwhile.
    pub(super) fn has_its_turn(&self, asker: Asker, src: Source) -> bool {
        (self.keyless_later.get(&(asker, src))).is_none_or(|until| self.http.now() >= *until)
    }

    /// Asks for one game and stores the reply in the cache, or notes there that it failed.
    pub(super) fn ask_keyless(&mut self, asker: Asker, src: Source, appid: u32) -> Answer {
        let known = match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return Answer::Known,
            Ok(Cached::Stale(old)) => validate(src, appid, &old) == Ok(true),
            Ok(Cached::Missing) => false,
            Err(e) => {
                if self.new_failure(src, ErrorKind::CacheRead) {
                    self.report_cache_read(&e);
                }
                return Answer::NotKept;
            }
        };
        let url = source_url(src, appid);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        self.note_turn(asker, src, &fetched);
        let refused = matches!(fetched, Ok((403, _)));
        let reply = fetched.and_then(|(status, body)| read_reply(src, appid, status, body));
        let (stored, answer) = match reply {
            // The game had data: it is kept, as this may be for a while only.
            Ok(_) if refused && known => {
                let noted = self.cache.put_failed(appid, src, now_secs());
                (noted, Answer::Refused)
            }
            Ok(body) => {
                let kept = self.cache.put_ok(appid, src, &body, now_secs());
                (kept, Answer::Kept)
            }
            Err(FetchError::RateLimited) => return Answer::Limited,
            Err(e @ FetchError::Network(_)) => {
                self.keyless_unreachable(src, &url, &e);
                return Answer::Unreachable;
            }
            Err(e) => {
                let kind = source_kind(src);
                if self.new_failure(src, ErrorKind::Fetch(kind)) {
                    self.report_fetch(kind, e);
                }
                let noted = self.cache.put_failed(appid, src, now_secs());
                (noted, Answer::Failed)
            }
        };
        if let Err(e) = stored {
            if self.new_failure(src, ErrorKind::CacheWrite) {
                self.report_cache_write(&e);
            }
            return Answer::NotKept;
        }
        if answer == Answer::Kept {
            self.keyless_reported.remove(&src);
        }
        answer
    }

    /// Without an answer, the asker's next request for the source comes after other work for RETRY;
    /// any answer ends that, whoever asked.
    pub(super) fn note_turn<T>(
        &mut self,
        asker: Asker,
        src: Source,
        fetched: &Result<T, FetchError>,
    ) {
        if let Err(FetchError::RateLimited | FetchError::Network(_)) = fetched {
            let until = self.http.now() + RETRY;
            self.keyless_later.insert((asker, src), until);
        } else {
            self.keyless_later.retain(|(_, s), _| *s != src);
        }
    }

    /// Its host is left alone until a probe. Not recorded in net_failed: that would put the game in
    /// the store data queue.
    pub(super) fn keyless_unreachable(&mut self, src: Source, url: &str, e: &FetchError) {
        self.down_hosts.insert(host_of(url));
        self.net_tried = Instant::now();
        if self.new_failure(src, ErrorKind::Network) {
            self.report(ErrorKind::Network, &e.to_string());
        }
    }

    /// Whether this kind of failure is not the one last reported since a reply of this source
    /// could be kept: an outage is said once, not again for every game and at every probe.
    pub(super) fn new_failure(&mut self, src: Source, kind: ErrorKind) -> bool {
        self.keyless_reported.insert(src, kind) != Some(kind)
    }
}

/// The content of a reply that can be read. For a game that Steam has nothing for it answers 404
/// (players) or 403 (the others) with a content that says so: an answer and not a failure.
fn read_reply(src: Source, appid: u32, status: u16, body: String) -> Result<String, FetchError> {
    let nothing = if src == Source::Players { 404 } else { 403 };
    match validate(src, appid, &body) {
        Ok(_) if status == 200 => Ok(body),
        Ok(false) if status == nothing => Ok(body),
        Err(e) if status == 200 => Err(e),
        _ => Err(FetchError::Http(status)),
    }
}
