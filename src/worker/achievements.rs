//! Fills in achievements with the Web API: games that were played but have no local stats file, one game per request.

use std::collections::VecDeque;
use std::time::Instant;

use super::report::{ErrorKind, FetchKind, ServerErrors, is_answer, scrub_key};
use super::source::known_empty;
use super::{Event, ListError, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_player_achievements;
use crate::i18n::Lang;
use crate::steam::achievements::{Achievement, Progress};
use crate::t;

/// After this many games in a row answer "not public", the rest are not asked. A game set private on its own may answer that way too, so one game is not enough.
const DENIED_LIMIT: u32 = 3;
/// The name of this source in down_hosts after server errors for games in a row: as GetItems (see batch.rs), it can fail alone.
const PLAYER_ACHIEVEMENTS: &str = "GetPlayerAchievements";
/// Record that an account's queries stopped because it is not public, stored in AchievementsPrivate under this appid (not a real game).
const ACCOUNT_DENIED: u32 = 0;

/// Games waiting for their achievements to be asked. Deliberately no derive Debug, so the key is never printed.
pub(super) struct AchievementQueue {
    key: String,
    accountid: u32,
    /// The language of the names and descriptions.
    lang: Lang,
    pending: VecDeque<u32>,
    /// How many games in a row answered "not public".
    denied: u32,
    /// The games in a row that answered with a server error.
    server_errors: ServerErrors,
    /// The reason nothing could be fetched has already been shown for this account and key.
    told: bool,
}

impl Default for AchievementQueue {
    fn default() -> Self {
        Self {
            key: String::new(),
            accountid: 0,
            lang: Lang::En,
            pending: VecDeque::new(),
            denied: 0,
            server_errors: ServerErrors::default(),
            told: false,
        }
    }
}

impl AchievementQueue {
    pub(super) fn replace(&mut self, key: String, accountid: u32, lang: Lang, appids: Vec<u32>) {
        *self = Self {
            told: self.told && self.key == key && self.accountid == accountid,
            key,
            accountid,
            lang,
            pending: appids.into(),
            denied: 0,
            server_errors: ServerErrors::default(),
        };
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

impl Worker {
    /// Switches to a new set. An account stopped within 1 day because its profile is not public is not asked; when the user asks (retry),
    /// this account's "not public" records expire and it is asked again, so it recovers at once after going public; failures for other reasons still wait 1 day.
    /// Games denied before come last, the one asked longest ago first: some may be private on their own, and at the front they would stop every run before the others get their turn.
    pub(super) fn queue_achievements(
        &mut self,
        key: String,
        accountid: u32,
        lang: Lang,
        mut appids: Vec<u32>,
        retry: bool,
    ) {
        let private = Source::AchievementsPrivate(accountid);
        if retry && let Err(e) = self.cache.expire_failures(private) {
            self.report_cache_write(&e);
        }
        match self.cache.get(ACCOUNT_DENIED, private, now_secs()) {
            Ok(Cached::FailedRecently) => appids.clear(),
            Ok(_) => {}
            Err(e) => self.report_cache_read(&e),
        }
        match self.cache.failures(private) {
            // None, never denied, sorts first; the sort keeps the order of equal ones.
            Ok(denied) => appids.sort_by_key(|id| denied.get(id).copied()),
            Err(e) => self.report_cache_read(&e),
        }
        self.achievements.replace(key, accountid, lang, appids);
    }

    /// There is still something to ask, and the host can be reached and has no outage; otherwise wait for it to recover, or for the main loop to probe it regularly.
    pub(super) fn achievements_waiting(&self) -> bool {
        let host = host_of(&http::achievements_url("", 0, 0, self.achievements.lang));
        let down = [host.as_str(), PLAYER_ACHIEVEMENTS]
            .iter()
            .any(|h| self.down_hosts.contains(*h));
        !self.achievements.is_empty() && !down
    }

    /// Can ask now: the host is not paused for rate limiting either.
    pub(super) fn achievements_ready(&self) -> bool {
        let url = http::achievements_url("", 0, 0, self.achievements.lang);
        self.achievements_waiting() && !self.http.is_paused(&url)
    }

    /// Asks for the first game in the queue and stores it in the cache; skipped when the cache has not expired or it failed within 1 day.
    /// A server error counts as such a failure, but not when games in a row have one: then none of them is noted, and all wait for a probe.
    pub(super) fn next_achievement(&mut self) {
        let Some(appid) = self.achievements.pending.pop_front() else {
            return;
        };
        let accountid = self.achievements.accountid;
        let lang = self.achievements.lang;
        let src = Source::Achievements(accountid, lang);
        let private = Source::AchievementsPrivate(accountid);
        // When the read fails, reading the achievements below fails too and reports it.
        if let Ok(Cached::FailedRecently) = self.cache.get(appid, private, now_secs()) {
            return;
        }
        match self.cache.get(appid, src, now_secs()) {
            Ok(Cached::Fresh(_) | Cached::FailedRecently) => return,
            Ok(Cached::Stale(_) | Cached::Missing) => {}
            Err(e) => {
                self.report_cache_read(&e);
                return;
            }
        }
        if known_empty(
            &self.cache,
            appid,
            |l| Source::Achievements(accountid, l),
            lang,
        ) {
            return;
        }
        let url = http::achievements_url(&self.achievements.key, accountid, appid, lang);
        let fetched = self.http.get_any_status(&url);
        self.note_response(&url, &fetched);
        let reply = fetched.and_then(|(status, body)| read_reply(status, body));
        if is_answer(&reply) {
            // Those that an outage kept from their answer are still in the queue.
            self.achievements.server_errors.end();
        }
        let stored = match reply {
            Ok((body, Some(list))) => {
                self.achievements.denied = 0;
                let done = Progress::of(&list);
                // Store first, then tell the UI: it reads the names and descriptions from the cache.
                let stored = (self.cache.put_ok(appid, src, &body, now_secs()))
                    .and_then(|()| self.cache.remove(appid, private));
                self.send(Event::Achievements {
                    accountid,
                    appid,
                    done,
                });
                stored
            }
            Ok((_, None)) => {
                self.achievements.denied += 1;
                if self.achievements.denied >= DENIED_LIMIT {
                    self.achievements.pending.clear();
                }
                self.tell_once(&t!("achievements.private_profile"));
                let now = now_secs();
                let stopped = self.achievements.denied >= DENIED_LIMIT;
                self.cache.put_failed(appid, private, now).and_then(|()| {
                    if stopped {
                        self.cache.put_failed(ACCOUNT_DENIED, private, now)?;
                    }
                    Ok(())
                })
            }
            Err(FetchError::RateLimited) => {
                self.achievements.pending.push_front(appid);
                return;
            }
            Err(e @ FetchError::Network(_)) => {
                self.achievements.pending.push_back(appid);
                // Not recorded in net_failed: that would put this game back in the store data queue.
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                let msg = scrub_key(&self.achievements.key, &e.to_string());
                self.report(ErrorKind::Network, &msg);
                return;
            }
            // A key problem: no failure is recorded, so it can be retried with another key.
            Err(FetchError::Http(401 | 403)) => {
                self.achievements.pending.clear();
                self.tell_once(&ListError::InvalidKey.to_string());
                return;
            }
            Err(e @ FetchError::Http(500..)) => match self.achievements.server_errors.add(appid) {
                // The user can do nothing about a single game, and is not told.
                None => self.cache.put_failed(appid, src, now_secs()),
                Some(again) => {
                    self.wait_for_probe(PLAYER_ACHIEVEMENTS, &[]);
                    let msg = scrub_key(&self.achievements.key, &e.to_string());
                    self.report_fetch(FetchKind::Achievements, msg);
                    let noted = again.iter().map(|&id| self.cache.clear_failure(id, src));
                    let cleared = noted.collect();
                    if again.is_empty() {
                        // Given up. It is this one's turn again, so all the others had theirs too.
                        self.achievements.pending.clear();
                    }
                    self.achievements.pending.extend(again);
                    cleared
                }
            },
            Err(e) => {
                let msg = scrub_key(&self.achievements.key, &e.to_string());
                self.report_fetch(FetchKind::Achievements, msg);
                self.cache.put_failed(appid, src, now_secs())
            }
        };
        if let Err(e) = stored {
            self.report_cache_write(&e);
        }
    }

    /// Shown only once for the same account and key.
    fn tell_once(&mut self, reason: &str) {
        if !std::mem::replace(&mut self.achievements.told, true) {
            self.send(Event::Error(FetchKind::Achievements.failed(reason)));
        }
    }
}

/// Judges a reply by status code and content; returns the content and the achievement list (None when not public).
/// No achievements and not public also answer with 4xx, so the content is looked at first, and the status code only when it is not understood.
fn read_reply(status: u16, body: String) -> Result<(String, Option<Vec<Achievement>>), FetchError> {
    match parse_player_achievements(&body) {
        Ok(list) if matches!(status, 200 | 400 | 403) => Ok((body, list)),
        // The 403 content for an invalid key is not JSON; JSON that is not understood must not be taken as an invalid key.
        Err(e) if status == 200 || (status == 403 && body.trim_start().starts_with('{')) => Err(e),
        _ => Err(FetchError::Http(status)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::Job;
    use super::super::test_rig::{Rig, TempDir, drain_queue, put};
    use super::*;
    use crate::cache::{Cache, CacheLocation, FAILURE_TTL_SECS};
    use crate::fetch::http::testing::Reply;
    use crate::i18n::with_lang;
    use crate::steam::achievements::Achievements;

    /// Invented accounts (not real accounts).
    const ME: u32 = 1;
    const OTHER: u32 = 2;
    const API: &str = "GetPlayerAchievements";
    const HALF: &str = r#"{"playerstats":{"success":true,"achievements":[
        {"apiname":"A","achieved":1,"unlocktime":5},{"apiname":"B","achieved":0}]}}"#;
    const NO_STATS: &str =
        r#"{"playerstats":{"error":"Requested app has no stats","success":false}}"#;
    const PRIVATE: &str = r#"{"playerstats":{"error":"Profile is not public","success":false}}"#;

    fn reply(status: u16, body: &str) -> Reply {
        Reply::Status(status, body.as_bytes().to_vec())
    }

    fn ask(r: &mut Rig, accountid: u32, appids: &[u32]) {
        ask_with(r, accountid, appids, false);
    }

    fn ask_with(r: &mut Rig, accountid: u32, appids: &[u32], retry: bool) {
        ask_key(r, "SECRETKEY", accountid, appids, retry);
    }

    fn ask_key(r: &mut Rig, key: &str, accountid: u32, appids: &[u32], retry: bool) {
        r.w.handle(Job::Achievements {
            key: key.into(),
            accountid,
            lang: Lang::ZhTw,
            appids: appids.to_vec(),
            retry,
        });
        ask_rest(r);
    }

    fn ask_rest(r: &mut Rig) {
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
    }

    fn found(accountid: u32, appid: u32, unlocked: u32, total: u32) -> Event {
        Event::Achievements {
            accountid,
            appid,
            done: (total > 0).then(|| Achievements { unlocked, total }.into()),
        }
    }

    fn cached(r: &Rig, accountid: u32, appid: u32) -> Cached {
        let src = Source::Achievements(accountid, Lang::ZhTw);
        r.w.cache.get(appid, src, now_secs()).unwrap()
    }

    #[test]
    fn fetched_once_and_kept_per_account() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, HALF));
        r.net.route("appid=20&", reply(400, NO_STATS));
        ask(&mut r, ME, &[10, 20]);
        assert_eq!(r.events(), [found(ME, 10, 1, 2), found(ME, 20, 0, 0)]);
        assert!(r.net.calls.borrow()[0].contains("steamid=76561197960265729&appid=10&l=tchinese"));
        ask(&mut r, ME, &[10, 20]);
        assert_eq!(
            r.net.calls_to(API),
            2,
            "not asked again before expiry, games without achievements too"
        );
        assert_eq!(r.events(), []);
        assert_eq!(cached(&r, OTHER, 10), Cached::Missing);
        ask(&mut r, OTHER, &[10]);
        assert_eq!(r.events(), [found(OTHER, 10, 1, 2)]);
        assert_eq!(r.net.calls_to("steamid=76561197960265730&"), 1);
    }

    /// A reply that parses is still an HTTP error when its status code is not one the API uses
    /// for it.
    #[test]
    fn a_reply_that_parses_still_fails_on_other_status_codes() {
        for status in [200, 400, 403] {
            assert!(read_reply(status, HALF.into()).is_ok(), "{status}");
        }
        for status in [404, 500] {
            assert!(
                matches!(read_reply(status, HALF.into()), Err(FetchError::Http(s)) if s == status),
                "{status}"
            );
        }
    }

    /// After the host cannot be reached, wait a while before probing again, not at once.
    #[test]
    fn network_error_restarts_the_probe_wait() {
        let mut r = Rig::new();
        r.net.route(API, Reply::Network);
        let before = r.w.net_tried;
        ask(&mut r, ME, &[10]);
        assert!(r.w.net_tried > before);
    }

    #[test]
    fn failure_keeps_old_data_and_waits_a_day() {
        with_lang(Lang::ZhTw, || {
            for (status, body) in [
                (404, ""),
                (400, "{}"),
                (200, "<html>"),
                (
                    403,
                    r#"{"playerstats":{"error":"Unknown","success":false}}"#,
                ),
            ] {
                let mut r = Rig::new();
                put(
                    &r.w.cache,
                    10,
                    Source::Achievements(ME, Lang::ZhTw),
                    HALF,
                    0,
                );
                r.net.route(API, reply(status, body));
                ask(&mut r, ME, &[10]);
                let evs = r.events();
                assert_eq!(evs.len(), 1, "{status} {body}");
                assert_eq!(Rig::errors_containing(&evs, "抓取成就失敗"), 1); // cjk-ok: zh-TW wording
                assert_eq!(cached(&r, ME, 10), Cached::FailedRecently);
                let old =
                    r.w.cache
                        .body(10, Source::Achievements(ME, Lang::ZhTw))
                        .unwrap();
                assert_eq!(old.as_deref(), Some(HALF));
                ask(&mut r, ME, &[10]);
                assert_eq!(r.net.calls_to(API), 1);
            }
        });
    }

    /// Steam can answer 500 for one game while it answers for the others: the user is not told, and
    /// the game waits a day.
    #[test]
    fn server_error_for_single_games_is_not_reported() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, HALF));
        for id in [1, 2, 4, 5] {
            r.net.route(&format!("appid={id}&"), reply(500, ""));
        }
        for _ in 0..2 {
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
        }
        assert_eq!(r.events(), [found(ME, 3, 1, 2)]);
        assert_eq!(cached(&r, ME, 1), Cached::FailedRecently);
        assert_eq!(r.net.calls_to(API), 5, "not asked again within 1 day");
    }

    #[test]
    fn server_errors_for_games_in_a_row_are_reported() {
        for status in [500, 503, 599] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, ""));
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.events(), [], "{status}");
            ask(&mut r, OTHER, &[1, 2, 3, 4]);
            let evs = r.events();
            assert_eq!(evs.len(), 1, "{status}");
            assert_eq!(Rig::errors_containing(&evs, &status.to_string()), 1);
            assert_eq!(r.net.calls_to(API), 5, "the rest waits for a probe");
        }
    }

    /// An outage says nothing about the games: only a few are asked during it, and all of them once
    /// it is over, after a probe or when the user asks.
    #[test]
    fn an_outage_leaves_no_game_empty() {
        let ids: Vec<u32> = (1..=100).collect();
        for by_user in [false, true] {
            let mut r = Rig::new();
            r.net.route(API, reply(503, ""));
            ask(&mut r, ME, &ids);
            assert_eq!(asked(&r), [1, 2, 3]);
            assert_eq!(cached(&r, ME, 1), Cached::Missing, "no failure is noted");
            assert!(r.w.needs_probe());
            let before = r.w.net_tried;
            r.w.probe_network();
            ask_rest(&mut r);
            assert_eq!(asked(&r), [4], "one for each probe");
            assert!(r.w.net_tried > before);
            r.net.route(API, reply(200, HALF));
            if by_user {
                r.w.handle(Job::Refresh(Lang::ZhTw, vec![]));
                ask_with(&mut r, ME, &ids, true);
            } else {
                r.w.probe_network();
                ask_rest(&mut r);
            }
            let mut after = asked(&r);
            after.sort_unstable();
            assert_eq!(after, ids);
            assert!(!r.w.needs_probe());
        }
    }

    /// Also when every game was tried in vain by a probe meanwhile.
    #[test]
    fn a_long_outage_leaves_no_game_empty() {
        for count in [3, 10] {
            let ids: Vec<u32> = (1..=count).collect();
            let mut r = Rig::new();
            r.net.route(API, reply(503, ""));
            ask(&mut r, ME, &ids);
            asked(&r);
            for _ in 0..30 {
                r.w.probe_network();
                ask_rest(&mut r);
            }
            assert_eq!(asked(&r).len(), 30, "{count}: one for each probe");
            assert!(r.w.needs_probe());
            r.net.route(API, reply(200, HALF));
            r.w.probe_network();
            ask_rest(&mut r);
            let mut after = asked(&r);
            after.sort_unstable();
            assert_eq!(after, ids);
            assert!(!r.w.needs_probe());
        }
    }

    /// Games that Steam never has a proper answer for look like an outage when they come one after
    /// another. The others are asked all the same, and these are given up after a while.
    #[test]
    fn a_few_games_with_server_errors_end_the_probing() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, HALF));
        for id in 1..=3 {
            r.net.route(&format!("appid={id}&"), reply(500, ""));
        }
        ask(&mut r, ME, &[1, 2, 3, 4, 5]);
        assert_eq!(asked(&r), [1, 2, 3]);
        r.w.probe_network();
        ask_rest(&mut r);
        assert_eq!(asked(&r), [4, 5, 1, 2, 3]);
        assert!(r.w.needs_probe());
        for _ in 0..200 {
            r.w.probe_network();
            ask_rest(&mut r);
        }
        assert_eq!(asked(&r).len(), 120 - 3, "with those before");
        assert!(!r.w.needs_probe());
        assert!(r.w.achievements.is_empty());
    }

    #[test]
    fn private_profile_stops_after_three_and_tells_once() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route(API, reply(403, PRIVATE));
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
            assert_eq!(r.net.calls_to(API), 3);
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
            assert_eq!(
                r.net.calls_to(API),
                3,
                "not asked again within 1 day, the other games either"
            );
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "個人檔案不公開"), 1); // cjk-ok: zh-TW wording
            assert_eq!(evs.len(), 1);
            ask(&mut r, OTHER, &[1]);
            assert_eq!(Rig::errors_containing(&r.events(), "個人檔案不公開"), 1); // cjk-ok: zh-TW wording
        });
    }

    /// Two workers sharing one cache, standing for the program closed and opened again.
    fn restarted(location: &CacheLocation) -> Rig {
        let r = Rig::with_cache(location.open().unwrap());
        r.net.route(API, reply(403, PRIVATE));
        r
    }

    /// The stop is recorded in the cache, so after a restart no request is sent and nothing is shown again; tried again after 1 day.
    #[test]
    fn private_profile_is_remembered_after_restart() {
        let location = CacheLocation::new_shared_memory();
        let ids = [1, 2, 3, 4, 5, 6, 7];
        let mut before = restarted(&location);
        ask(&mut before, ME, &ids);
        assert_eq!(before.net.calls_to(API), 3);

        let mut r = restarted(&location);
        ask(&mut r, ME, &ids);
        assert_eq!(r.net.calls_to(API), 0);
        assert_eq!(r.events(), []);
        ask(&mut r, OTHER, &ids);
        assert_eq!(r.net.calls_to(API), 3, "other accounts are recorded apart");

        let src = Source::AchievementsPrivate(ME);
        for id in 0..=3 {
            let day_ago = now_secs() - FAILURE_TTL_SECS;
            r.w.cache.put_failed(id, src, day_ago).unwrap();
        }
        r.net.route(API, reply(200, HALF));
        ask(&mut r, ME, &ids);
        assert_eq!(
            r.net.calls_to(API),
            3 + ids.len(),
            "all asked again after expiry"
        );
    }

    /// When the user asks, try again at once, the games that answered "not public" too.
    #[test]
    fn user_request_ignores_remembered_private_profile() {
        let location = CacheLocation::new_shared_memory();
        let mut before = restarted(&location);
        ask(&mut before, ME, &[1, 2, 3, 4]);

        let mut r = restarted(&location);
        ask_with(&mut r, ME, &[1, 2, 3, 4], true);
        assert_eq!(r.net.calls_to(API), 3, "still not public: recorded again");
        ask(&mut r, ME, &[1, 2, 3, 4]);
        assert_eq!(r.net.calls_to(API), 3);
        r.net.route(API, reply(200, HALF));
        // Before the owned list arrives the job is empty, and later ordinary jobs can still ask.
        ask_with(&mut r, ME, &[], true);
        ask(&mut r, ME, &[1, 2, 3, 4]);
        assert_eq!(r.net.calls_to(API), 7);
    }

    /// On a key change the App first sends the retry job (when there may be no owned list yet), then the ordinary one once the owned list arrives.
    #[test]
    fn new_key_is_not_blocked_by_remembered_private_profile() {
        let mut r = Rig::new();
        r.net.route(API, reply(403, PRIVATE));
        ask_key(&mut r, "KEYA", ME, &[1, 2, 3, 4], false);
        r.net.route(API, reply(200, HALF));
        ask_key(&mut r, "KEYB", ME, &[], true);
        ask_key(&mut r, "KEYB", ME, &[1, 2, 3, 4], false);
        assert_eq!(r.net.calls_to("key=KEYB"), 4);
    }

    /// With fewer than three games to ask and no stop, going public also recovers at once.
    #[test]
    fn going_public_works_for_any_number_of_games() {
        let all = [1, 2, 3];
        for count in 1..=all.len() {
            let ids = &all[..count];
            // Pressing "fetch again", and a key change (when there may be no owned list yet; the ordinary job comes later).
            for (key, first) in [("SECRETKEY", ids), ("KEYB", &[])] {
                let mut r = Rig::new();
                r.net.route(API, reply(403, PRIVATE));
                ask(&mut r, ME, ids);
                ask(&mut r, ME, ids);
                assert_eq!(
                    r.net.calls_to(API),
                    count,
                    "without the user asking, not asked again within 1 day"
                );
                r.net.route(API, reply(200, HALF));
                r.events();
                ask_key(&mut r, key, ME, first, true);
                ask_key(&mut r, key, ME, ids, false);
                let want: Vec<Event> = ids.iter().map(|&id| found(ME, id, 1, 2)).collect();
                assert_eq!(r.events(), want, "{count} games, {key}");
            }
        }
    }

    /// Games that failed for other reasons are not retried within 1 day, even when the user asks, whether or not the account stopped because it is not public.
    #[test]
    fn user_request_keeps_other_failures() {
        for ids in [&[1][..], &[1, 2], &[1, 2, 3, 4]] {
            let mut r = Rig::new();
            r.net.route(API, reply(403, PRIVATE));
            r.net.route("appid=1&", reply(500, ""));
            ask(&mut r, ME, ids);
            r.net.route(API, reply(200, HALF));
            ask_with(&mut r, ME, ids, true);
            assert_eq!(r.net.calls_to("appid=1&"), 1, "{ids:?}");
            assert_eq!(r.net.calls_to(API), 2 * ids.len() - 1, "{ids:?}");
        }
    }

    #[test]
    fn one_private_game_does_not_stop_the_rest() {
        let mut r = Rig::new();
        r.net.route(API, reply(403, PRIVATE));
        r.net.route("appid=3&", reply(200, HALF));
        ask(&mut r, ME, &[1, 2, 3, 4, 5]);
        assert_eq!(r.net.calls_to(API), 5);
        assert!(r.events().contains(&found(ME, 3, 1, 2)));
    }

    /// The appids asked for since the last call, in order.
    fn asked(r: &Rig) -> Vec<u32> {
        let calls = std::mem::take(&mut *r.net.calls.borrow_mut());
        let appid = |url: &String| {
            let (_, rest) = url.split_once("appid=").unwrap();
            rest.split('&').next().unwrap().parse().unwrap()
        };
        calls.iter().map(appid).collect()
    }

    /// Games that are private on their own come first in the list and stop it: the others get their
    /// turn before them once a day has gone by, or when the user asks.
    #[test]
    fn games_denied_before_are_asked_last() {
        let ids: Vec<u32> = (1..=10).collect();
        for by_user in [false, true] {
            let mut r = Rig::new();
            r.net.route(API, reply(200, HALF));
            for id in 1..=3 {
                r.net.route(&format!("appid={id}&"), reply(403, PRIVATE));
            }
            ask(&mut r, ME, &ids);
            assert_eq!(asked(&r), [1, 2, 3]);
            if !by_user {
                let private = Source::AchievementsPrivate(ME);
                r.w.cache.age_for_test(private, FAILURE_TTL_SECS);
            }
            ask_with(&mut r, ME, &ids, by_user);
            assert_eq!(asked(&r), [4, 5, 6, 7, 8, 9, 10, 1, 2, 3], "{by_user}");
        }
    }

    /// Of those denied before, the one asked longest ago comes first, so each is asked again in time.
    #[test]
    fn denied_games_take_turns() {
        let mut r = Rig::new();
        r.net.route(API, reply(403, PRIVATE));
        for want in [[1, 2, 3], [4, 5, 1], [2, 3, 1]] {
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
            assert_eq!(asked(&r), want);
            let private = Source::AchievementsPrivate(ME);
            r.w.cache.age_for_test(private, FAILURE_TTL_SECS);
        }
        // An answer ends it: 5 is no longer one of them.
        r.net.route("appid=5&", reply(200, HALF));
        ask(&mut r, ME, &[5]);
        assert_eq!(asked(&r), [5]);
        let old = Source::Achievements(ME, Lang::ZhTw);
        r.w.cache.age_for_test(old, old.ttl_secs());
        ask(&mut r, ME, &[4, 5]);
        assert_eq!(asked(&r), [5, 4]);
    }

    #[test]
    fn invalid_key_stops_without_recording_failures() {
        for status in [401, 403] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, "<html>Forbidden</html>"));
            ask(&mut r, ME, &[1, 2]);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(
                r.net.calls_to(API),
                2,
                "asks only one game each time and stops"
            );
            let evs = r.events();
            assert_eq!(
                Rig::errors_containing(&evs, &ListError::InvalidKey.to_string()),
                1
            );
            assert_eq!(evs.len(), 1);
            assert_eq!(
                cached(&r, ME, 1),
                Cached::Missing,
                "can be retried with another key"
            );
        }
    }

    #[test]
    fn each_invalid_key_is_told_once() {
        let mut r = Rig::new();
        r.net.route(API, reply(401, ""));
        for key in ["KEYA", "KEYA", "KEYB"] {
            ask_key(&mut r, key, ME, &[1], false);
        }
        assert_eq!(
            Rig::errors_containing(&r.events(), &ListError::InvalidKey.to_string()),
            2
        );
    }

    #[test]
    fn force_update_asks_again() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(API, reply(200, HALF));
        ask(&mut r, ME, &[620]);
        r.w.handle(Job::ForceOne(Lang::ZhTw, 620));
        drain_queue(&mut r);
        ask(&mut r, ME, &[620]);
        assert_eq!(r.net.calls_to(API), 2);
    }

    #[test]
    fn rate_limit_waits_then_continues() {
        let mut r = Rig::new();
        r.net.route(API, reply(429, ""));
        ask(&mut r, ME, &[1, 2]);
        assert_eq!(r.net.calls_to(API), 1);
        assert!(r.w.achievements_waiting(), "waits for the pause to end");
        assert_eq!(r.events(), []);
        r.net.route(API, reply(200, HALF));
        r.clock.advance(Duration::from_secs(60));
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
        assert_eq!(r.events(), [found(ME, 1, 1, 2), found(ME, 2, 1, 2)]);
    }

    /// A pause between two server errors does not hide that Steam has a problem.
    #[test]
    fn rate_limit_keeps_the_count_of_server_errors() {
        let mut r = Rig::new();
        r.net.route(API, reply(500, ""));
        r.net.route("appid=3&", reply(429, ""));
        ask(&mut r, ME, &[1, 2, 3]);
        assert_eq!(r.events(), []);
        r.net.route("appid=3&", reply(500, ""));
        r.clock.advance(Duration::from_secs(60));
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
        assert_eq!(Rig::errors_containing(&r.events(), "500"), 1);
    }

    #[test]
    fn network_error_is_retried_and_hides_key() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route(API, Reply::Network);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(
                r.net.calls_to(API),
                1,
                "stops first when the host cannot be reached"
            );
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "網路錯誤"), 1); // cjk-ok: zh-TW wording
            assert_eq!(Rig::errors_containing(&evs, "SECRETKEY"), 0);
            assert_eq!(cached(&r, ME, 1), Cached::Missing);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(
                r.net.calls_to(API),
                1,
                "new jobs do not send it again either"
            );
            r.w.probe_network();
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.net.calls_to(API), 2, "each probe sends only one");
            r.events();
            r.net.route(API, reply(200, HALF));
            r.w.probe_network();
            while r.w.achievements_ready() {
                r.w.next_achievement();
            }
            assert_eq!(r.events(), [found(ME, 2, 1, 2), found(ME, 1, 1, 2)]);
            assert_eq!(r.net.calls_to(API), 4);
        });
    }

    /// The store data already found the API host unreachable: achievements send no requests, and go on once the host answers.
    #[test]
    fn down_api_host_is_not_asked_until_it_responds() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(API, reply(200, HALF));
        r.net.route("GetItems", Reply::Network);
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![620]));
        drain_queue(&mut r);
        ask(&mut r, ME, &[1, 2]);
        assert_eq!(r.net.calls_to(API), 0);
        r.serve_all_ok();
        r.w.probe_network();
        drain_queue(&mut r);
        r.events();
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
        assert_eq!(r.events(), [found(ME, 1, 1, 2), found(ME, 2, 1, 2)]);
        assert_eq!(r.net.calls_to(API), 2);
    }

    #[test]
    fn empty_job_stops_the_rest() {
        let mut r = Rig::new();
        r.net.route(API, reply(429, ""));
        ask(&mut r, ME, &[1, 2]);
        ask(&mut r, ME, &[]);
        assert!(r.w.achievements.is_empty());
    }

    fn ask_in(r: &mut Rig, lang: Lang, appids: &[u32]) {
        r.w.handle(Job::Achievements {
            key: "SECRETKEY".into(),
            accountid: ME,
            lang,
            appids: appids.to_vec(),
            retry: false,
        });
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
    }

    /// The names need a request in each language; that a game has none does not.
    #[test]
    fn each_language_is_fetched_once_and_kept_apart() {
        let mut r = Rig::new();
        r.net.route(API, reply(200, HALF));
        r.net.route("appid=20&", reply(400, NO_STATS));
        for _ in 0..2 {
            for lang in [Lang::ZhTw, Lang::Ja] {
                ask_in(&mut r, lang, &[10, 20]);
            }
        }
        assert_eq!(r.net.calls_to("appid=10&l=tchinese"), 1);
        assert_eq!(r.net.calls_to("appid=10&l=japanese"), 1);
        assert_eq!(r.net.calls_to("appid=20&"), 1);
        let src = Source::Achievements(ME, Lang::Ja);
        let stored = r.w.cache.body(10, src).unwrap();
        assert_eq!(stored.as_deref(), Some(HALF));
    }

    /// The details panel reads the names from the cache as soon as it is told.
    #[test]
    fn the_reply_is_stored_before_it_is_told() {
        let root =
            TempDir(std::env::temp_dir().join(format!("scs-ach-order-{}", std::process::id())));
        std::fs::create_dir_all(&root.0).unwrap();
        let path = root.0.join("cache.sqlite");
        let mut r = Rig::with_cache(Cache::open(&path).unwrap());
        r.net.route(API, reply(200, HALF));
        let stored = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = stored.clone();
        r.w.notify = std::sync::Arc::new(move || {
            let cache = Cache::open(&path).unwrap();
            let body = cache.body(10, Source::Achievements(ME, Lang::Ja)).unwrap();
            seen.lock().unwrap().push(body.is_some());
        });
        ask_in(&mut r, Lang::Ja, &[10]);
        assert_eq!(r.events(), [found(ME, 10, 1, 2)]);
        assert_eq!(*stored.lock().unwrap(), [true]);
        drop(r);
    }
}
