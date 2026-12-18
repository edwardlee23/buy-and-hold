//! 詳細面板的成就清單（開啟面板時才讀那一款的兩個檔案），以及用 API 補的完成度。

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::Serialize;

use super::App;
use super::format::format_date;
use crate::cache::{Source as CacheSource, Stored};
use crate::fetch::parse::{achievements_with_texts, parse_player_achievements};
use crate::i18n::{Lang, lang};
use crate::steam::SteamError;
use crate::steam::achievements::{Achievement, Achievements, load_achievement_list};
use crate::t;
use crate::worker::{Job, newest_play};

/// 對應 web/src/types.ts 的 Achievement。
#[derive(Debug, PartialEq, Serialize)]
pub struct AchievementItem {
    /// 在定義檔裡的順序；排序後前端仍認得是同一個。
    id: usize,
    name: String,
    desc: String,
    /// 隱藏且未解鎖：前端先不顯示內容，避免劇透。
    secret: bool,
    status: String,
}

impl AchievementItem {
    fn new(id: usize, a: Achievement) -> Self {
        Self {
            id,
            name: a.name,
            desc: a.desc,
            secret: a.hidden && !a.unlocked,
            status: match a.time {
                Some(t) => t!("achievements.unlocked_on", date = format_date(t)),
                None if a.unlocked => t!("achievements.unlocked"),
                None => t!("achievements.locked"),
            },
        }
    }
}

/// 讀成就清單需要的位置與帳號；讀檔不必鎖住 App。
pub struct AchievementSource {
    root: PathBuf,
    account_id: u32,
    appid: u32,
    /// The language of the names and descriptions.
    lang: Lang,
    /// 快取裡 API 查到的清單；本機沒有清單時才用。
    api: Option<Vec<Achievement>>,
}

impl AchievementSource {
    /// 未解鎖在前，已解鎖依時間由新到舊；沒有清單可顯示時回傳原因。
    pub fn read(&self) -> Result<Vec<AchievementItem>, String> {
        let local = load_achievement_list(&self.root, self.account_id, self.appid, self.lang);
        let list = match local {
            Ok(list) if !list.is_empty() => list,
            local => match &self.api {
                Some(list) => list.clone(),
                None => local.map_err(|e| match e {
                    SteamError::Io(_, e) if e.kind() == ErrorKind::NotFound => {
                        t!("achievements.not_here")
                    }
                    e => e.to_string(),
                })?,
            },
        };
        if list.is_empty() {
            return Err(t!("achievements.none"));
        }
        let mut list: Vec<_> = list.into_iter().enumerate().collect();
        list.sort_by_key(|(_, a)| (a.unlocked, Reverse(a.time)));
        Ok(list
            .into_iter()
            .map(|(id, a)| AchievementItem::new(id, a))
            .collect())
    }
}

/// One list from the replies in several languages, the preferred one first: what is unlocked is
/// the same in all, so the newest reply says that, whatever language it is in.
fn merged(replies: &[Stored]) -> Option<Vec<Achievement>> {
    let newest = replies.iter().min_by_key(|s| Reverse(s.fetched_at))?;
    let texts: Vec<&str> = replies.iter().map(|s| s.body.as_str()).collect();
    achievements_with_texts(&newest.body, &texts)
}

impl App {
    pub fn achievement_source(&self, appid: u32) -> Result<AchievementSource, String> {
        let root = self.thumb_dirs.steam_root.clone();
        Ok(AchievementSource {
            root: root.ok_or_else(|| SteamError::NotInstalled.to_string())?,
            account_id: self
                .current_account()
                .ok_or_else(|| t!("notes.no_account"))?
                .account_id,
            appid,
            lang: lang(),
            api: merged(&self.api_replies(appid)),
        })
    }

    /// 快取裡目前帳號這一款的 API 回應，各語言都算，目前的語言在前；沒有 key 時不用。
    fn api_replies(&self, appid: u32) -> Vec<Stored> {
        let (Some(_), Some(account), Some(cache)) =
            (self.key.value(), self.current_account(), &self.cache)
        else {
            return Vec::new();
        };
        let of = |l| CacheSource::Achievements(account.account_id, l);
        cache.in_langs(appid, of, lang()).unwrap_or_default()
    }

    /// The language that the names in the API's list are in. It changes when the list arrives
    /// in the language asked for, which the completion does not show.
    pub(super) fn api_list_lang(&self, appid: u32) -> Option<Lang> {
        self.api_replies(appid).first().map(|s| s.lang)
    }

    /// 要用 API 查成就的遊戲：有 key、擁有、玩過，而且本機沒有完成度。
    /// 不查沒擁有的：Steam 可能回「不公開」，會和真正的不公開混在一起。
    pub(super) fn wanted_achievements(&self) -> Vec<u32> {
        let (Some(_), Some(owned), Some(local)) = (
            self.key.value(),
            self.owned.value(),
            self.achievements.value(),
        ) else {
            return Vec::new();
        };
        let mut ids: Vec<u32> = owned
            .values()
            .filter(|g| {
                let play = self.local.value().and_then(|m| m.get(&g.appid));
                let (minutes, last_played) = newest_play(Some(g), play);
                (minutes > 0 || last_played.is_some()) && !local.contains_key(&g.appid)
            })
            .map(|g| g.appid)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// 請 worker 查成就，取代上一次的；沒有要查的也送，讓它停止舊帳號或舊 key 的查詢。
    /// retry 表示使用者主動要求。
    pub(super) fn request_achievements(&mut self, retry: bool) {
        let Some(accountid) = self.current_account().map(|a| a.account_id) else {
            return;
        };
        let appids = self.wanted_achievements();
        self.send(Job::Achievements {
            key: self.key.value().cloned().unwrap_or_default(),
            accountid,
            lang: lang(),
            appids,
            retry,
        });
    }

    /// 從快取讀出目前帳號查過的完成度，不論查的時候是什麼語言，用最新的；沒有 key 時清空。
    pub(super) fn load_api_achievements(&mut self) {
        self.api_achievements.clear();
        let (Some(_), Some(account), Some(cache)) =
            (self.key.value(), self.current_account(), &self.cache)
        else {
            return;
        };
        match cache.bodies(|l| CacheSource::Achievements(account.account_id, l)) {
            Ok(mut bodies) => {
                // The newer answer for a game is handled last and replaces the older one.
                bodies.sort_by_key(|(.., fetched_at)| *fetched_at);
                let newest: HashMap<u32, _> = bodies
                    .into_iter()
                    .filter_map(|(appid, body, _)| {
                        Some((appid, parse_player_achievements(&body).ok()??))
                    })
                    .collect();
                self.api_achievements = newest
                    .into_iter()
                    .filter_map(|(appid, list)| Some((appid, Achievements::of(&list)?)))
                    .collect();
            }
            Err(e) => self.push_error(t!("cache.not_read", error = e)),
        }
    }

    /// 套用一款查到的完成度；切換帳號前送出的，或 key 已刪除時丟掉，回傳 false。
    pub(super) fn achievements_fetched(
        &mut self,
        accountid: u32,
        appid: u32,
        done: Option<Achievements>,
    ) -> bool {
        let current = self.current_account().map(|a| a.account_id);
        if current != Some(accountid) || self.key.value().is_none() {
            return false;
        }
        match done {
            Some(done) => self.api_achievements.insert(appid, done),
            None => self.api_achievements.remove(&appid),
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use super::super::action::Action;
    use super::super::test_app::{FakeKeyStore, app};
    use super::*;
    use crate::fetch::parse::OwnedGame;
    use crate::i18n::{Lang, with_lang};
    use crate::state::{Reason, Source};
    use crate::steam::achievements::stats_dir;
    use crate::steam::achievements::tests::{Kv, TempRoot, encode, list_schema, list_user};
    use crate::worker::Event;

    #[test]
    fn locked_first_then_newest_unlocked() {
        with_lang(Lang::ZhTw, || {
            let root = TempRoot::new("app-list");
            root.write("UserGameStatsSchema_10.bin", &list_schema());
            root.write("UserGameStats_1_10.bin", &list_user());
            let (mut app, _jobs, _ev) = app();
            app.thumb_dirs.steam_root = Some(root.0.clone());
            let list = app.achievement_source(10).unwrap().read().unwrap();
            assert_eq!(list.len(), 35);
            assert_eq!(
                list[0],
                AchievementItem {
                    id: 0,
                    name: "第一步".into(),
                    desc: "開始遊戲".into(),
                    secret: false,
                    status: "未解鎖".into(),
                }
            );
            assert!(list[..32].iter().all(|a| a.status == "未解鎖"));
            let unlocked: Vec<_> = list[32..]
                .iter()
                .map(|a| (a.id, a.status.clone(), a.secret))
                .collect();
            assert_eq!(
                unlocked,
                [
                    (34, format!("{} 解鎖", format_date(1_710_000_000)), false),
                    (2, format!("{} 解鎖", format_date(1_700_000_000)), false),
                    (1, "已解鎖，沒有日期紀錄".into(), false),
                ],
                "沒有時間的排最後；已解鎖的隱藏成就照常顯示"
            );
        });
    }

    #[test]
    fn only_locked_hidden_achievements_are_secret() {
        let root = TempRoot::new("app-secret");
        root.write("UserGameStatsSchema_10.bin", &list_schema());
        root.write("UserGameStats_1_10.bin", &encode(&Kv::Obj("cache", vec![])));
        let source = AchievementSource {
            root: root.0.clone(),
            account_id: 1,
            appid: 10,
            lang: Lang::En,
            api: None,
        };
        let list = source.read().unwrap();
        let secret: Vec<_> = list.iter().filter(|a| a.secret).map(|a| a.id).collect();
        assert_eq!(secret, [1, 2]);
    }

    const API_LIST: &str = r#"{"playerstats":{"success":true,"achievements":[
        {"apiname":"A","achieved":1,"unlocktime":1700000000,"name":"遠方","description":"說明"}]}}"#;

    #[test]
    fn list_falls_back_to_cached_api_reply() {
        with_lang(Lang::ZhTw, || {
            let root = TempRoot::new("app-api");
            let (mut app, _jobs, _ev) = app();
            app.thumb_dirs.steam_root = Some(root.0.clone());
            let put = |app: &App, account, body| {
                let src = CacheSource::Achievements(account, Lang::ZhTw);
                app.cache
                    .as_ref()
                    .unwrap()
                    .put_ok(10, src, body, 1)
                    .unwrap();
            };
            let read = |app: &App| app.achievement_source(10).unwrap().read();
            put(&app, 2, API_LIST);
            assert!(read(&app).is_err(), "別的帳號的資料不用");
            put(&app, 1, API_LIST);
            assert_eq!(read(&app).unwrap()[0].name, "遠方");
            put(&app, 1, r#"{"playerstats":{"success":true}}"#);
            assert_eq!(read(&app).unwrap_err(), "這款遊戲沒有成就");
            put(&app, 1, API_LIST);
            let empty = encode(&Kv::Obj("cache", vec![]));
            root.write("UserGameStatsSchema_10.bin", &empty);
            root.write("UserGameStats_1_10.bin", &empty);
            assert_eq!(read(&app).unwrap()[0].name, "遠方", "an empty local list");
            root.write("UserGameStatsSchema_10.bin", &list_schema());
            root.write("UserGameStats_1_10.bin", &list_user());
            assert_eq!(read(&app).unwrap().len(), 35, "本機優先");
        });
    }

    fn owned(appid: u32, playtime_min: u32, last_played: Option<i64>) -> (u32, OwnedGame) {
        let game = OwnedGame {
            appid,
            name: String::new(),
            playtime_min,
            last_played,
        };
        (appid, game)
    }

    const DONE: Achievements = Achievements {
        unlocked: 1,
        total: 2,
    };

    /// 送給 worker 的成就工作：(key, 帳號, appid)。
    fn asked(jobs: &Receiver<Job>) -> Vec<(String, u32, Vec<u32>)> {
        jobs.try_iter()
            .filter_map(|j| match j {
                Job::Achievements {
                    key,
                    accountid,
                    appids,
                    ..
                } => Some((key, accountid, appids)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn asks_only_for_played_games_without_local_data() {
        let (mut app, jobs, ev) = app();
        app.achievements = Source::Ready([(1, DONE)].into());
        let games = [
            owned(1, 60, None),
            owned(2, 60, None),
            owned(3, 0, None),
            owned(4, 0, Some(5)),
        ];
        ev.send(Event::Owned {
            steamid64: 1,
            result: Ok(games.into_iter().map(|(_, g)| g).collect()),
        })
        .unwrap();
        app.handle_events();
        assert_eq!(asked(&jobs), [("test-key".into(), 1, vec![2, 4])]);

        app.achievements = Source::Loading { last: None };
        assert!(app.wanted_achievements().is_empty(), "還不知道本機缺哪些");
        app.achievements = Source::Ready(Default::default());
        app.key = Source::Unavailable(Reason::NoKey);
        assert!(app.wanted_achievements().is_empty(), "沒有 key");
    }

    #[test]
    fn force_update_asks_again_only_when_api_is_used() {
        let (mut app, jobs, _ev) = app();
        app.owned = Source::Ready([owned(1, 60, None), owned(2, 60, None)].into());
        app.achievements = Source::Ready([(1, DONE)].into());
        app.act(Action::Force { id: 1 });
        assert_eq!(asked(&jobs), []);
        app.act(Action::Force { id: 2 });
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            matches!(&sent[..], [Job::ForceOne(_, 2), Job::Achievements { appids, .. }] if appids == &[2])
        );
    }

    /// 只有使用者主動要求的才帶 retry。
    #[test]
    fn refresh_and_force_ask_to_retry() {
        let (mut app, jobs, _ev) = app();
        app.owned = Source::Ready([owned(2, 60, None)].into());
        let sent = |app: &mut App, action: Action| -> Vec<(Vec<u32>, bool)> {
            app.act(action);
            jobs.try_iter()
                .filter_map(|j| match j {
                    Job::Achievements { appids, retry, .. } => Some((appids, retry)),
                    _ => None,
                })
                .collect()
        };
        let want = [(vec![2], true)];
        assert_eq!(sent(&mut app, Action::Refresh), want);
        assert_eq!(sent(&mut app, Action::Force { id: 2 }), want);
        app.load_account();
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j, Job::Achievements { retry: false, .. }))
        );
    }

    #[test]
    fn api_results_fill_rows_but_local_wins() {
        let (mut app, _jobs, ev) = app();
        let local = Achievements {
            unlocked: 2,
            total: 2,
        };
        app.achievements = Source::Ready([(1, local)].into());
        app.rebuild_all(false);
        let send = |accountid, appid, done| {
            ev.send(Event::Achievements {
                accountid,
                appid,
                done,
            })
            .unwrap();
        };
        let shown = |app: &App, id| {
            app.rows
                .iter()
                .find(|r| r.appid == id)
                .unwrap()
                .achievements
        };
        send(1, 1, Some(DONE));
        send(1, 2, Some(DONE));
        app.handle_events();
        assert_eq!(shown(&app, 1), Some(local));
        assert_eq!(shown(&app, 2), Some(DONE));
        send(2, 2, None);
        app.handle_events();
        assert_eq!(shown(&app, 2), Some(DONE), "別的帳號的結果");
    }

    #[test]
    fn cached_results_follow_account_and_key() {
        let (mut app, jobs, _ev) = app();
        FakeKeyStore::install(&mut app);
        let cache = app.cache.as_ref().unwrap();
        for (appid, account) in [(1, 1), (2, 2)] {
            let src = CacheSource::Achievements(account, Lang::ZhTw);
            cache.put_ok(appid, src, API_LIST, 1).unwrap();
        }
        let ids = |app: &App| app.api_achievements.keys().copied().collect::<Vec<_>>();
        app.load_account();
        assert_eq!(ids(&app), [1]);
        assert_eq!(asked(&jobs), [("test-key".into(), 1, vec![])]);
        app.accounts[0].account_id = 2;
        app.settings.account_id = Some(2);
        app.load_account();
        assert_eq!(ids(&app), [2]);
        asked(&jobs);
        app.delete_key().unwrap();
        assert!(ids(&app).is_empty());
        assert!(
            jobs.try_iter().any(|j| matches!(j, Job::ForgetKey)),
            "停止查詢"
        );
        app.set_key("0123456789ABCDEF0123456789ABCDEF").unwrap();
        assert_eq!(ids(&app), [2]);
    }

    #[test]
    fn says_why_there_is_no_list() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let reason = |app: &App| app.achievement_source(10).err();
            assert_eq!(reason(&app).as_deref(), Some("找不到 Steam 安裝"));
            let root = TempRoot::new("app-reason");
            app.thumb_dirs.steam_root = Some(root.0.clone());
            let source = app.achievement_source(10).unwrap();
            app.settings.account_id = None;
            assert_eq!(reason(&app).as_deref(), Some("沒有選帳號"));

            let read = || source.read().unwrap_err();
            assert!(read().contains("這台電腦沒有"), "{}", read());
            root.write("UserGameStatsSchema_10.bin", b"garbage");
            root.write("UserGameStats_1_10.bin", &list_user());
            assert!(read().contains("損壞"), "{}", read());
            root.write(
                "UserGameStatsSchema_10.bin",
                &encode(&Kv::Obj("10", vec![])),
            );
            assert_eq!(read(), "這款遊戲沒有成就");
            // 檔案存在卻讀不到：用資料夾代替。
            let schema = stats_dir(&root.0).join("UserGameStatsSchema_10.bin");
            std::fs::remove_file(&schema).unwrap();
            std::fs::create_dir(&schema).unwrap();
            assert!(read().starts_with("讀取 "), "{}", read());
        });
    }

    #[test]
    fn texts_in_both_languages() {
        let root = TempRoot::new("app-texts");
        let status = |unlocked, time| {
            let achievement = Achievement {
                name: String::new(),
                desc: String::new(),
                hidden: false,
                unlocked,
                time,
            };
            AchievementItem::new(0, achievement).status
        };
        let time = 1_700_000_000;
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Unlocked <date>",
                    "Unlocked, date not recorded",
                    "Locked",
                    "This computer has no achievement data for this game (it appears after playing \
                     here, or once it has been fetched with an API key)",
                    "This game has no achievements",
                    "No account is selected",
                    "Could not read the cache: no such table: entries",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "<date> 解鎖",
                    "已解鎖，沒有日期紀錄",
                    "未解鎖",
                    "這台電腦沒有這一款的成就資料（在這台電腦玩過，或設定 API key 查到後才會有）",
                    "這款遊戲沒有成就",
                    "沒有選帳號",
                    "讀取快取失敗：no such table: entries",
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev) = app();
                app.thumb_dirs.steam_root = Some(root.0.clone());
                let read = |app: &App| app.achievement_source(10)?.read();
                let not_here = read(&app).unwrap_err();
                let none = r#"{"playerstats":{"success":true,"achievements":[]}}"#;
                let src = CacheSource::Achievements(1, Lang::ZhTw);
                let cache = app.cache.as_ref().unwrap();
                cache.put_ok(10, src, none, 1).unwrap();
                let empty = read(&app).unwrap_err();
                cache.fail_reads_for_test();
                app.load_api_achievements();
                let unreadable = app.errors.lines().pop().unwrap();
                app.settings.account_id = None;
                let shown = [
                    status(true, Some(time)),
                    status(true, None),
                    status(false, None),
                    not_here,
                    empty,
                    read(&app).unwrap_err(),
                    unreadable,
                ];
                let want = want.map(|text| text.replace("<date>", &format_date(time)));
                assert_eq!(shown, want);
            });
        }
    }

    fn store(app: &App, lang: Lang, body: &str, at: i64) {
        let src = CacheSource::Achievements(1, lang);
        let cache = app.cache.as_ref().unwrap();
        cache.put_ok(10, src, body, at).unwrap();
    }

    fn one(name: &str, achieved: u8) -> String {
        format!(
            r#"{{"playerstats":{{"success":true,"achievements":[
            {{"apiname":"A","achieved":{achieved},"name":"{name}","description":"d"}}]}}}}"#
        )
    }

    /// What is unlocked is known from any language, the names only from their own.
    #[test]
    fn completion_is_the_newest_and_names_are_in_the_language() {
        let (mut app, _jobs, _ev) = app();
        app.thumb_dirs.steam_root = Some(std::env::temp_dir().join("scs-no-steam-here"));
        store(&app, Lang::ZhTw, &one("遠方", 1), 2);
        store(&app, Lang::Ko, &one("먼 곳", 0), 1);
        let shown = |app: &App, lang| {
            with_lang(lang, || {
                let list = app.achievement_source(10).unwrap().read().unwrap();
                (list[0].name.clone(), app.api_list_lang(10))
            })
        };
        assert_eq!(shown(&app, Lang::Ja), ("遠方".into(), Some(Lang::ZhTw)));
        assert_eq!(shown(&app, Lang::Ko), ("먼 곳".into(), Some(Lang::Ko)));
        let unlocked = |app: &App| {
            let api = app.achievement_source(10).unwrap().api.unwrap();
            (api[0].unlocked, app.api_achievements[&10].unlocked)
        };
        app.load_api_achievements();
        assert_eq!(unlocked(&app), (true, 1));
        store(&app, Lang::Ko, &one("먼 곳", 0), 3);
        app.load_api_achievements();
        assert_eq!(unlocked(&app), (false, 0));
        app.rebuild_all(false);
        assert_eq!(app.api_list_lang(99), None);
        app.key = Source::Unavailable(Reason::NoKey);
        assert_eq!(app.api_list_lang(10), None);
    }
}
