//! 用 Web API 補成就：玩過、但本機沒有統計檔的遊戲，一次查一款。

use std::collections::VecDeque;
use std::time::Instant;

use super::report::{ErrorKind, FetchKind, scrub_key};
use super::source::known_empty;
use super::{Event, ListError, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::parse_player_achievements;
use crate::i18n::Lang;
use crate::steam::achievements::{Achievement, Achievements};
use crate::t;

/// 連續幾款都回「不公開」就不再查其餘的。單獨設為私人的遊戲也可能這樣回，所以不只看一款。
const DENIED_LIMIT: u32 = 3;
/// 帳號因不公開而停止查詢的紀錄，存在 AchievementsPrivate 的這個 appid（不是真的遊戲）。
const ACCOUNT_DENIED: u32 = 0;

/// 等著查成就的遊戲。刻意不 derive Debug，以免 key 被印出。
pub(super) struct AchievementQueue {
    key: String,
    accountid: u32,
    /// The language of the names and descriptions.
    lang: Lang,
    pending: VecDeque<u32>,
    /// 連續幾款回「不公開」。
    denied: u32,
    /// 這個帳號與 key 已經提示過查不到的原因。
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
        };
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

impl Worker {
    /// 換成新的一組。1 天內因個人檔案不公開而停止過的帳號不查；使用者主動要求（retry）時，
    /// 清掉這個帳號回「不公開」的紀錄再查，改成公開後才能馬上恢復；其他原因的失敗照舊等 1 天。
    pub(super) fn queue_achievements(
        &mut self,
        key: String,
        accountid: u32,
        lang: Lang,
        mut appids: Vec<u32>,
        retry: bool,
    ) {
        let private = Source::AchievementsPrivate(accountid);
        if retry && let Err(e) = self.cache.clear_failures(private) {
            self.report_cache_write(&e);
        }
        match self.cache.get(ACCOUNT_DENIED, private, now_secs()) {
            Ok(Cached::FailedRecently) => appids.clear(),
            Ok(_) => {}
            Err(e) => self.report_cache_read(&e),
        }
        self.achievements.replace(key, accountid, lang, appids);
    }

    /// 還有要查的，而且主機連得上；連不上時等它恢復，或等主迴圈定期試探。
    pub(super) fn achievements_waiting(&self) -> bool {
        let host = host_of(&http::achievements_url("", 0, 0, self.achievements.lang));
        !self.achievements.is_empty() && !self.down_hosts.contains(&host)
    }

    /// 現在就可以查：主機也沒有因限流暫停。
    pub(super) fn achievements_ready(&self) -> bool {
        let url = http::achievements_url("", 0, 0, self.achievements.lang);
        self.achievements_waiting() && !self.http.is_paused(&url)
    }

    /// 查佇列最前面的一款並存進快取；快取沒過期或 1 天內失敗過的不查。
    pub(super) fn next_achievement(&mut self) {
        let Some(appid) = self.achievements.pending.pop_front() else {
            return;
        };
        let accountid = self.achievements.accountid;
        let lang = self.achievements.lang;
        let src = Source::Achievements(accountid, lang);
        let private = Source::AchievementsPrivate(accountid);
        // 讀取失敗時，下面讀成就也會失敗並回報。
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
        let stored = match fetched.and_then(|(status, body)| read_reply(status, body)) {
            Ok((body, Some(list))) => {
                self.achievements.denied = 0;
                let done = Achievements::of(&list);
                // Store first, then tell the UI: it reads the names and descriptions from the cache.
                let stored = self.cache.put_ok(appid, src, &body, now_secs());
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
                // 不記進 net_failed：那會把這一款排回商店資料的佇列。
                self.down_hosts.insert(host_of(&url));
                self.net_tried = Instant::now();
                let msg = scrub_key(&self.achievements.key, &e.to_string());
                self.report(ErrorKind::Network, &msg);
                return;
            }
            // key 的問題：不記失敗，換了 key 就能重試。
            Err(FetchError::Http(401 | 403)) => {
                self.achievements.pending.clear();
                self.tell_once(&ListError::InvalidKey.to_string());
                return;
            }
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

    /// 同一個帳號與 key 只提示一次。
    fn tell_once(&mut self, reason: &str) {
        if !std::mem::replace(&mut self.achievements.told, true) {
            self.send(Event::Error(FetchKind::Achievements.failed(reason)));
        }
    }
}

/// 依狀態碼與內容判斷回應，回傳內容與成就清單（不公開時為 None）。
/// 沒有成就與不公開也以 4xx 回應，所以先看內容，看不懂才用狀態碼。
fn read_reply(status: u16, body: String) -> Result<(String, Option<Vec<Achievement>>), FetchError> {
    match parse_player_achievements(&body) {
        Ok(list) if matches!(status, 200 | 400 | 403) => Ok((body, list)),
        // key 無效的 403 內容不是 JSON；是 JSON 卻看不懂的，不能當成 key 無效。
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

    /// 自編的帳號（不是真實帳號）。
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
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
    }

    fn found(accountid: u32, appid: u32, unlocked: u32, total: u32) -> Event {
        Event::Achievements {
            accountid,
            appid,
            done: (total > 0).then_some(Achievements { unlocked, total }),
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
        assert_eq!(r.net.calls_to(API), 2, "沒過期不重查，沒有成就的也是");
        assert_eq!(r.events(), []);
        assert_eq!(cached(&r, OTHER, 10), Cached::Missing);
        ask(&mut r, OTHER, &[10]);
        assert_eq!(r.events(), [found(OTHER, 10, 1, 2)]);
        assert_eq!(r.net.calls_to("steamid=76561197960265730&"), 1);
    }

    /// 連不上之後要隔一段時間才再試探，不能馬上又試。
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
                (500, ""),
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
                assert_eq!(Rig::errors_containing(&evs, "抓取成就失敗"), 1);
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

    #[test]
    fn private_profile_stops_after_three_and_tells_once() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route(API, reply(403, PRIVATE));
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
            assert_eq!(r.net.calls_to(API), 3);
            ask(&mut r, ME, &[1, 2, 3, 4, 5]);
            assert_eq!(r.net.calls_to(API), 3, "1 天內不再問，其餘的款也是");
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "個人檔案不公開"), 1);
            assert_eq!(evs.len(), 1);
            ask(&mut r, OTHER, &[1]);
            assert_eq!(Rig::errors_containing(&r.events(), "個人檔案不公開"), 1);
        });
    }

    /// 兩個共用同一份快取的 worker，代表程式關掉再開。
    fn restarted(location: &CacheLocation) -> Rig {
        let r = Rig::with_cache(location.open().unwrap());
        r.net.route(API, reply(403, PRIVATE));
        r
    }

    /// 停止查詢記在快取，重新啟動也不再送請求、不再提示；1 天後再試。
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
        assert_eq!(r.net.calls_to(API), 3, "別的帳號分開記");

        let src = Source::AchievementsPrivate(ME);
        for id in 0..=3 {
            let day_ago = now_secs() - FAILURE_TTL_SECS;
            r.w.cache.put_failed(id, src, day_ago).unwrap();
        }
        r.net.route(API, reply(200, HALF));
        ask(&mut r, ME, &ids);
        assert_eq!(r.net.calls_to(API), 3 + ids.len(), "過期後全部再查");
    }

    /// 使用者主動要求時馬上再試，回「不公開」的那幾款也是。
    #[test]
    fn user_request_ignores_remembered_private_profile() {
        let location = CacheLocation::new_shared_memory();
        let mut before = restarted(&location);
        ask(&mut before, ME, &[1, 2, 3, 4]);

        let mut r = restarted(&location);
        ask_with(&mut r, ME, &[1, 2, 3, 4], true);
        assert_eq!(r.net.calls_to(API), 3, "仍然不公開：再記一次");
        ask(&mut r, ME, &[1, 2, 3, 4]);
        assert_eq!(r.net.calls_to(API), 3);
        r.net.route(API, reply(200, HALF));
        // 擁有清單還沒到時是空的工作，之後一般的工作也能繼續查。
        ask_with(&mut r, ME, &[], true);
        ask(&mut r, ME, &[1, 2, 3, 4]);
        assert_eq!(r.net.calls_to(API), 7);
    }

    /// 換 key 時 App 先送 retry 的工作（這時可能還沒有擁有清單），收到擁有清單後再送一般的。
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

    /// 要查的不到三款、沒有停止查詢時，改成公開後也能馬上恢復。
    #[test]
    fn going_public_works_for_any_number_of_games() {
        let all = [1, 2, 3];
        for count in 1..=all.len() {
            let ids = &all[..count];
            // 按「重新抓取」，以及換 key（這時可能還沒有擁有清單，之後才送一般的工作）。
            for (key, first) in [("SECRETKEY", ids), ("KEYB", &[])] {
                let mut r = Rig::new();
                r.net.route(API, reply(403, PRIVATE));
                ask(&mut r, ME, ids);
                ask(&mut r, ME, ids);
                assert_eq!(r.net.calls_to(API), count, "沒有主動要求時 1 天內不再問");
                r.net.route(API, reply(200, HALF));
                r.events();
                ask_key(&mut r, key, ME, first, true);
                ask_key(&mut r, key, ME, ids, false);
                let want: Vec<Event> = ids.iter().map(|&id| found(ME, id, 1, 2)).collect();
                assert_eq!(r.events(), want, "{count} 款，{key}");
            }
        }
    }

    /// 其他原因失敗的款 1 天內不重試，使用者主動要求也一樣，不論帳號是否因不公開而停止查詢。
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

    #[test]
    fn invalid_key_stops_without_recording_failures() {
        for status in [401, 403] {
            let mut r = Rig::new();
            r.net.route(API, reply(status, "<html>Forbidden</html>"));
            ask(&mut r, ME, &[1, 2]);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.net.calls_to(API), 2, "每次只問一款就停");
            let evs = r.events();
            assert_eq!(
                Rig::errors_containing(&evs, &ListError::InvalidKey.to_string()),
                1
            );
            assert_eq!(evs.len(), 1);
            assert_eq!(cached(&r, ME, 1), Cached::Missing, "換了 key 就能重試");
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
        assert!(r.w.achievements_waiting(), "等暫停結束");
        assert_eq!(r.events(), []);
        r.net.route(API, reply(200, HALF));
        r.clock.advance(Duration::from_secs(60));
        while r.w.achievements_ready() {
            r.w.next_achievement();
        }
        assert_eq!(r.events(), [found(ME, 1, 1, 2), found(ME, 2, 1, 2)]);
    }

    #[test]
    fn network_error_is_retried_and_hides_key() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net.route(API, Reply::Network);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.net.calls_to(API), 1, "連不上就先停");
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "網路錯誤"), 1);
            assert_eq!(Rig::errors_containing(&evs, "SECRETKEY"), 0);
            assert_eq!(cached(&r, ME, 1), Cached::Missing);
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.net.calls_to(API), 1, "新的工作也不重複送");
            r.w.probe_network();
            ask(&mut r, ME, &[1, 2]);
            assert_eq!(r.net.calls_to(API), 2, "每次試探只送一個");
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

    /// 商店資料已經發現 API 主機連不上：成就不送請求，主機有回應後才繼續。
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
