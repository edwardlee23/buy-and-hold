//! Achievement list of the details panel (the game's two files are read only when the panel opens), and completion filled in through the API.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::App;
use super::data::now_secs;
use super::format::{format_date, format_rate};
use crate::cache::{Cached, Source as CacheSource, Stored};
use crate::fetch::parse::{
    achievements_with_texts, parse_achievement_rates, parse_player_achievements,
};
use crate::i18n::{Lang, lang};
use crate::steam::SteamError;
use crate::steam::achievements::{Achievement, Achievements, load_achievement_list};
use crate::t;
use crate::worker::{Job, newest_play};

/// An achievement is rare when fewer players than this have it, in percent of all players.
const RARE_BELOW_PERCENT: f64 = 5.0;

/// The order of the list that the user chose in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AchievementOrder {
    /// Locked first, then unlocked from newest to oldest.
    LockedFirst,
    /// The lowest rate first; the ones without a rate last.
    RarestFirst,
}

/// Matches Achievement in web/src/types.ts.
#[derive(Debug, PartialEq, Serialize)]
pub struct AchievementItem {
    /// The order in the schema file; the front end still recognizes the item after sorting.
    id: usize,
    name: String,
    desc: String,
    /// Hidden and locked: the front end hides the content at first, to avoid spoilers.
    secret: bool,
    status: String,
    /// How many of all players have it; None when Steam has no rate for it.
    rate: Option<String>,
    /// The player has it and few others do.
    rare: bool,
}

impl AchievementItem {
    fn new(id: usize, a: Achievement, rate: Option<f64>) -> Self {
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
            rate: rate.map(format_rate),
            rare: a.unlocked && rate.is_some_and(|r| r < RARE_BELOW_PERCENT),
        }
    }
}

/// The places and account needed to read the achievement list; reading files needs no lock on App.
pub struct AchievementSource {
    root: PathBuf,
    account_id: u32,
    appid: u32,
    /// The language of the names and descriptions.
    lang: Lang,
    /// The list the API returned, from the cache; used only when there is no local list.
    api: Option<Vec<Achievement>>,
    /// How many of all players have each achievement, in percent, by its API name; from the cache.
    rates: HashMap<String, f64>,
}

impl AchievementSource {
    /// Returns the reason when there is no list to show.
    pub fn read(&self, order: AchievementOrder) -> Result<Vec<AchievementItem>, String> {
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
        let mut list: Vec<_> = (list.into_iter().enumerate())
            .map(|(id, a)| {
                let rate = self.rates.get(&a.api_name).copied();
                (id, a, rate)
            })
            .collect();
        list.sort_by_key(|(_, a, _)| (a.unlocked, Reverse(a.time)));
        if order == AchievementOrder::RarestFirst {
            // Equal rates stay in the order above.
            let last = |rate: Option<f64>| rate.unwrap_or(f64::INFINITY);
            list.sort_by(|(.., a), (.., b)| last(*a).total_cmp(&last(*b)));
        }
        Ok(list
            .into_iter()
            .map(|(id, a, rate)| AchievementItem::new(id, a, rate))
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
            rates: self.achievement_rates(appid),
        })
    }

    /// The rates in the cache, whatever their age: they change slowly. Empty when there are none.
    fn achievement_rates(&self, appid: u32) -> HashMap<String, f64> {
        let cached = (self.cache.as_ref())
            .and_then(|c| c.body(appid, CacheSource::AchievementRates).ok()?)
            .and_then(|body| parse_achievement_rates(&body).ok());
        cached.unwrap_or_default()
    }

    /// When the rates in the cache were fetched (Unix seconds); it changes when new ones arrive.
    pub(super) fn achievement_rates_at(&self, appid: u32) -> Option<i64> {
        let cache = self.cache.as_ref()?;
        cache
            .fetched_at(appid, CacheSource::AchievementRates)
            .ok()?
    }

    /// The panel shows the achievements of this game: asks the worker for their rates when the
    /// cache has none, or old ones, and the last request did not fail lately.
    pub fn request_achievement_rates(&mut self, appid: u32) {
        let state = self.achievement_rates_state(appid);
        // That the worker is gone was said when a job could not be sent.
        if matches!(state, Some(Cached::Missing | Cached::Stale(_))) && !self.worker_gone {
            self.send(Job::AchievementRates(appid));
        }
    }

    /// Whether the rates of this game were asked for before, so "update" asks for them again.
    pub(super) fn achievement_rates_asked(&self, appid: u32) -> bool {
        let state = self.achievement_rates_state(appid);
        state.is_some_and(|s| s != Cached::Missing)
    }

    /// None when the cache cannot be read.
    fn achievement_rates_state(&self, appid: u32) -> Option<Cached> {
        let cache = self.cache.as_ref()?;
        cache
            .get(appid, CacheSource::AchievementRates, now_secs())
            .ok()
    }

    /// The API replies for this game and the current account in the cache, in every language, the current language first; not used without a key.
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

    /// Games whose achievements are asked through the API: there is a key, the game is owned and played, and there is no local completion.
    /// Unowned games are not asked: Steam may answer "private", which would mix with the real private case.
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

    /// Asks the worker for achievements, replacing the last request; it is sent even when there is nothing to ask, so the worker stops asking for an old account or key.
    /// retry means the user asked for it.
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

    /// Reads from the cache the completion asked for the current account, the newest whatever language it was asked in; cleared without a key.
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

    /// Applies the completion fetched for a game; one sent before switching accounts, or after the key was deleted, is dropped and returns false.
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
    use super::AchievementOrder::{LockedFirst, RarestFirst};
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
            let list = app.achievement_source(10).unwrap();
            let list = list.read(LockedFirst).unwrap();
            assert_eq!(list.len(), 35);
            assert_eq!(
                list[0],
                AchievementItem {
                    id: 0,
                    name: "第一步".into(),   // cjk-ok: zh-TW sample achievement
                    desc: "開始遊戲".into(), // cjk-ok: zh-TW sample achievement
                    secret: false,
                    status: "未解鎖".into(), // cjk-ok: zh-TW wording
                    rate: None,
                    rare: false,
                }
            );
            assert!(list[..32].iter().all(|a| a.status == "未解鎖")); // cjk-ok: zh-TW wording
            let unlocked: Vec<_> = list[32..]
                .iter()
                .map(|a| (a.id, a.status.clone(), a.secret))
                .collect();
            assert_eq!(
                unlocked,
                [
                    (34, format!("{} 解鎖", format_date(1_710_000_000)), false), // cjk-ok: zh-TW wording
                    (2, format!("{} 解鎖", format_date(1_700_000_000)), false), // cjk-ok: zh-TW wording
                    (1, "已解鎖，沒有日期紀錄".into(), false), // cjk-ok: zh-TW wording
                ],
                "without a time sorts last; unlocked hidden achievements show as usual"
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
            rates: HashMap::new(),
        };
        let list = source.read(LockedFirst).unwrap();
        let secret: Vec<_> = list.iter().filter(|a| a.secret).map(|a| a.id).collect();
        assert_eq!(secret, [1, 2]);
    }

    /// Achievements a to e; c to e are unlocked, e last.
    const FIVE: &str = r#"{"playerstats":{"success":true,"achievements":[
        {"apiname":"a","achieved":0,"description":"d"},
        {"apiname":"b","achieved":0},
        {"apiname":"c","achieved":1,"unlocktime":1},
        {"apiname":"d","achieved":1,"unlocktime":2},
        {"apiname":"e","achieved":1,"unlocktime":3}]}}"#;

    /// An app whose cache has FIVE for game 10.
    fn app_with_five() -> (App, Receiver<Job>) {
        let (mut app, jobs, _ev) = app();
        app.thumb_dirs.steam_root = Some(std::env::temp_dir().join("scs-no-steam-here"));
        store(&app, Lang::En, FIVE, 1);
        (app, jobs)
    }

    fn put_rates(app: &App, rates: &[(&str, &str)], at: i64) {
        let list: Vec<_> = (rates.iter())
            .map(|(name, percent)| serde_json::json!({"name": name, "percent": percent}))
            .collect();
        let body = serde_json::json!({"achievementpercentages": {"achievements": list}});
        let cache = app.cache.as_ref().unwrap();
        let src = CacheSource::AchievementRates;
        cache.put_ok(10, src, &body.to_string(), at).unwrap();
    }

    fn read(app: &App, order: AchievementOrder) -> Vec<AchievementItem> {
        app.achievement_source(10).unwrap().read(order).unwrap()
    }

    /// The rate shows on every achievement, and the mark only on those the player has.
    #[test]
    fn unlocked_below_five_percent_is_rare() {
        let (app, _jobs) = app_with_five();
        let rates = [("a", "1.0"), ("c", "5.0"), ("d", "4.9"), ("e", "62.4")];
        put_rates(&app, &rates, 1);
        let shown: Vec<_> = read(&app, LockedFirst)
            .into_iter()
            .map(|i| (i.name, i.rate, i.rare, i.secret))
            .collect();
        let want = |name: &str, rate: Option<&str>, rare, secret| {
            let rate = rate.map(|r| format!("{r}% of players"));
            (name.to_owned(), rate, rare, secret)
        };
        assert_eq!(
            shown,
            [
                want("a", Some("1.0"), false, false),
                want("b", None, false, true),
                want("e", Some("62.4"), false, false),
                want("d", Some("4.9"), true, false),
                want("c", Some("5.0"), false, false),
            ]
        );
    }

    #[test]
    fn rarest_first_has_missing_rates_last() {
        let (app, _jobs) = app_with_five();
        let names = |order| -> String { read(&app, order).into_iter().map(|i| i.name).collect() };
        assert_eq!(names(RarestFirst), "abedc", "no rates: as before");
        // Equal rates keep the usual order.
        let rates = [("b", "10.0"), ("c", "9.9"), ("d", "0.0"), ("e", "10.0")];
        put_rates(&app, &rates, 1);
        assert_eq!(names(RarestFirst), "dcbea");
        assert_eq!(names(LockedFirst), "abedc");
    }

    /// The local files have the API names too, not only the texts.
    #[test]
    fn the_local_list_has_rates() {
        let root = TempRoot::new("app-rates");
        root.write("UserGameStatsSchema_10.bin", &list_schema());
        root.write("UserGameStats_1_10.bin", &list_user());
        let (mut app, _jobs, _ev) = app();
        app.thumb_dirs.steam_root = Some(root.0.clone());
        put_rates(&app, &[("ACH_B", "2.5"), ("131", "50.0")], 1);
        let first: Vec<_> = read(&app, RarestFirst)
            .into_iter()
            .take(3)
            .map(|i| (i.name, i.rate, i.rare))
            .collect();
        let want =
            |name: &str, rate: Option<&str>, rare| (name.to_owned(), rate.map(str::to_owned), rare);
        assert_eq!(
            first,
            [
                want("Second", Some("2.5% of players"), true),
                want("131", Some("50.0% of players"), false),
                want("First", None, false),
            ]
        );
    }

    fn rates_asked(jobs: &Receiver<Job>) -> Vec<u32> {
        jobs.try_iter()
            .filter_map(|j| match j {
                Job::AchievementRates(appid) => Some(appid),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rates_are_asked_when_missing_or_a_day_old() {
        let (mut app, jobs) = app_with_five();
        let asked = |app: &mut App| {
            app.request_achievement_rates(10);
            rates_asked(&jobs)
        };
        assert_eq!(asked(&mut app), [10]);
        put_rates(&app, &[], now_secs());
        assert!(asked(&mut app).is_empty(), "no data is an answer");
        let src = CacheSource::AchievementRates;
        app.cache.as_ref().unwrap().age_for_test(src, 86_400);
        assert_eq!(asked(&mut app), [10]);
        let cache = app.cache.as_ref().unwrap();
        cache.put_failed(10, src, now_secs()).unwrap();
        assert!(asked(&mut app).is_empty(), "failed lately");
        app.cache.as_ref().unwrap().fail_reads_for_test();
        assert!(asked(&mut app).is_empty(), "the cache cannot be read");
    }

    /// "Update" asks for the rates of a game that has been looked at, not of any other.
    #[test]
    fn force_update_asks_for_rates_that_were_asked_before() {
        let (mut app, jobs) = app_with_five();
        app.act(Action::Force { id: 10 });
        assert!(rates_asked(&jobs).is_empty());
        let cache = app.cache.as_ref().unwrap();
        let src = CacheSource::AchievementRates;
        cache.put_failed(10, src, now_secs()).unwrap();
        app.act(Action::Force { id: 10 });
        assert_eq!(rates_asked(&jobs), [10]);
        put_rates(&app, &[], now_secs());
        app.act(Action::Force { id: 10 });
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            matches!(
                sent[..],
                [Job::ForceOne(_, 10), Job::AchievementRates(10), ..]
            ),
            "asked once the cache entry is marked as old"
        );
    }

    /// A worker that has ended is said once, not at every game opened.
    #[test]
    fn a_gone_worker_is_not_asked_again() {
        let (mut app, jobs) = app_with_five();
        drop(jobs);
        app.request_achievement_rates(10);
        assert_eq!(app.errors.lines().len(), 1);
        app.errors.dismiss(&app.errors.lines()[0].clone());
        app.request_achievement_rates(10);
        assert_eq!(app.errors.lines().len(), 0);
    }

    /// New rates change what the details say, so the panel reads the list again.
    #[test]
    fn new_rates_are_told_to_the_panel() {
        let (mut app, _jobs, ev) = app();
        app.rebuild_all(false);
        let at = |app: &App| {
            let details = serde_json::to_value(app.details(1).unwrap()).unwrap();
            details["achievement_rates_at"].clone()
        };
        assert_eq!(at(&app), serde_json::Value::Null);
        let cache = app.cache.as_ref().unwrap();
        let src = CacheSource::AchievementRates;
        cache.put_ok(1, src, "{}", 7).unwrap();
        app.take_changes();
        ev.send(Event::AchievementRates(1)).unwrap();
        app.handle_events();
        assert_eq!(app.take_changes(), Some(true));
        assert_eq!(at(&app), 7);
    }

    const API_LIST: &str = r#"{"playerstats":{"success":true,"achievements":[
        {"apiname":"A","achieved":1,"unlocktime":1700000000,"name":"Far away","description":"A description"}]}}"#;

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
            let read = |app: &App| app.achievement_source(10).unwrap().read(LockedFirst);
            put(&app, 2, API_LIST);
            assert!(read(&app).is_err(), "data of another account is not used");
            put(&app, 1, API_LIST);
            assert_eq!(read(&app).unwrap()[0].name, "Far away");
            put(&app, 1, r#"{"playerstats":{"success":true}}"#);
            assert_eq!(read(&app).unwrap_err(), "這款遊戲沒有成就"); // cjk-ok: zh-TW wording
            put(&app, 1, API_LIST);
            let empty = encode(&Kv::Obj("cache", vec![]));
            root.write("UserGameStatsSchema_10.bin", &empty);
            root.write("UserGameStats_1_10.bin", &empty);
            assert_eq!(
                read(&app).unwrap()[0].name,
                "Far away",
                "an empty local list"
            );
            root.write("UserGameStatsSchema_10.bin", &list_schema());
            root.write("UserGameStats_1_10.bin", &list_user());
            assert_eq!(read(&app).unwrap().len(), 35, "the local list wins");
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

    /// Achievement jobs sent to the worker: (key, account, appid).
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
        assert!(
            app.wanted_achievements().is_empty(),
            "which games lack local data is not known yet"
        );
        app.achievements = Source::Ready(Default::default());
        app.key = Source::Unavailable(Reason::NoKey);
        assert!(app.wanted_achievements().is_empty(), "no key");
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
            matches!(&sent[..], [Job::ForceOne(_, 2), Job::Achievements { appids, .. }, Job::Players(_)] if appids == &[2])
        );
    }

    /// Only what the user asked for carries retry.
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
        assert_eq!(shown(&app, 2), Some(DONE), "a result of another account");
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
            "stops asking"
        );
        app.set_key("0123456789ABCDEF0123456789ABCDEF").unwrap();
        assert_eq!(ids(&app), [2]);
    }

    #[test]
    fn says_why_there_is_no_list() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let reason = |app: &App| app.achievement_source(10).err();
            assert_eq!(reason(&app).as_deref(), Some("找不到 Steam 安裝")); // cjk-ok: zh-TW wording
            let root = TempRoot::new("app-reason");
            app.thumb_dirs.steam_root = Some(root.0.clone());
            let source = app.achievement_source(10).unwrap();
            app.settings.account_id = None;
            assert_eq!(reason(&app).as_deref(), Some("沒有選帳號")); // cjk-ok: zh-TW wording

            let read = || source.read(LockedFirst).unwrap_err();
            assert!(read().contains("這台電腦沒有"), "{}", read()); // cjk-ok: zh-TW wording
            root.write("UserGameStatsSchema_10.bin", b"garbage");
            root.write("UserGameStats_1_10.bin", &list_user());
            assert!(read().contains("損壞"), "{}", read()); // cjk-ok: zh-TW wording
            root.write(
                "UserGameStatsSchema_10.bin",
                &encode(&Kv::Obj("10", vec![])),
            );
            assert_eq!(read(), "這款遊戲沒有成就"); // cjk-ok: zh-TW wording
            // The file exists but cannot be read: use a folder instead.
            let schema = stats_dir(&root.0).join("UserGameStatsSchema_10.bin");
            std::fs::remove_file(&schema).unwrap();
            std::fs::create_dir(&schema).unwrap();
            assert!(read().starts_with("讀取 "), "{}", read()); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn texts_in_both_languages() {
        let root = TempRoot::new("app-texts");
        let status = |unlocked, time| {
            let achievement = Achievement {
                api_name: String::new(),
                name: String::new(),
                desc: String::new(),
                hidden: false,
                unlocked,
                time,
            };
            AchievementItem::new(0, achievement, None).status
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
                    "<date> 解鎖",          // cjk-ok: zh-TW wording
                    "已解鎖，沒有日期紀錄", // cjk-ok: zh-TW wording
                    "未解鎖",               // cjk-ok: zh-TW wording
                    "這台電腦沒有這一款的成就資料（在這台電腦玩過，或設定 API key 查到後才會有）", // cjk-ok: zh-TW wording
                    "這款遊戲沒有成就", // cjk-ok: zh-TW wording
                    "沒有選帳號",       // cjk-ok: zh-TW wording
                    "讀取快取失敗：no such table: entries", // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev) = app();
                app.thumb_dirs.steam_root = Some(root.0.clone());
                let read = |app: &App| app.achievement_source(10)?.read(LockedFirst);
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
        store(&app, Lang::ZhTw, &one("遠方", 1), 2); // cjk-ok: a name in the stored language
        store(&app, Lang::Ko, &one("먼 곳", 0), 1); // cjk-ok: a name in the stored language
        let shown = |app: &App, lang| {
            with_lang(lang, || {
                let list = app.achievement_source(10).unwrap();
                let list = list.read(LockedFirst).unwrap();
                (list[0].name.clone(), app.api_list_lang(10))
            })
        };
        assert_eq!(shown(&app, Lang::Ja), ("遠方".into(), Some(Lang::ZhTw))); // cjk-ok: a name in the stored language
        assert_eq!(shown(&app, Lang::Ko), ("먼 곳".into(), Some(Lang::Ko))); // cjk-ok: a name in the stored language
        let unlocked = |app: &App| {
            let api = app.achievement_source(10).unwrap().api.unwrap();
            (api[0].unlocked, app.api_achievements[&10].unlocked)
        };
        app.load_api_achievements();
        assert_eq!(unlocked(&app), (true, 1));
        store(&app, Lang::Ko, &one("먼 곳", 0), 3); // cjk-ok: a name in the stored language
        app.load_api_achievements();
        assert_eq!(unlocked(&app), (false, 0));
        app.rebuild_all(false);
        assert_eq!(app.api_list_lang(99), None);
        app.key = Source::Unavailable(Reason::NoKey);
        assert_eq!(app.api_list_lang(10), None);
    }
}
