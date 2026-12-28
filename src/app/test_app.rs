//! An App for tests: it touches no Steam, no window and no Windows Credential Manager.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use super::errors::ErrorLog;
use super::thumbs::{ThumbDirs, Thumbs};
use super::{App, DataPaths};
use crate::cache::Cache;
use crate::secrets::{KeyStore, SystemKeyStore};
use crate::settings::Settings;
use crate::state::Source;
use crate::steam::collections::{Collection, DynamicFilter, FriendLibraries, parse_filter_spec};
use crate::steam::paths::Account;
use crate::tag_names::TagNames;
use crate::worker::{Event, Job};

/// An invented collection; with dynamic true it is a dynamic collection with no conditions.
pub(super) fn col(id: &str, apps: &[u32], dynamic: bool) -> Collection {
    Collection {
        id: id.into(),
        name: id.into(),
        apps: apps.to_vec(),
        removed: Vec::new(),
        filter: dynamic.then(DynamicFilter::default),
    }
}

/// An invented dynamic collection: its condition is "owned by friend 111" (an invented accountid, not a real account).
pub(super) fn friend_col(id: &str) -> Collection {
    let spec = serde_json::json!({
        "nFormatVersion": 2,
        "filterGroups": [
            {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []},
            {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": [111], "bAcceptUnion": true}
        ]
    });
    Collection {
        filter: Some(parse_filter_spec(&spec)),
        ..col(id, &[], false)
    }
}

/// Adds one after the current collections.
pub(super) fn add_collection(app: &mut App, c: Collection) {
    let mut cols = app.cols().to_vec();
    cols.push(c);
    app.collections = Source::Ready(cols);
}

/// One account (an invented SteamID), an in-memory cache, a fake key, collection uc-a = [1, 2] and an empty dynamic collection uc-d.
/// No Steam reading thread and no worker: returns the jobs sent to the worker and a channel that sends events to App.
/// The settings path points to a temporary place that does not exist; tests do not call save_now, so nothing is written.
pub(super) fn app() -> (App, Receiver<Job>, Sender<Event>) {
    let (jobs, job_rx) = channel();
    let (ev_tx, events) = channel();
    let dir = std::env::temp_dir().join("buy-and-hold-test-unused");
    let app = App {
        paths: DataPaths {
            settings: dir.join("settings.json"),
            cache: dir.join("cache.sqlite"),
            thumbs: dir.join("thumbs"),
            notes: dir.join("notes.sqlite"),
            history: dir.join("history.sqlite"),
            backups: dir.join("backups"),
        },
        read_only: false,
        settings: Settings {
            account_id: Some(1),
            ..Settings::default()
        },
        settings_dirty: None,
        settings_need_backup: false,
        settings_loss: None,
        save_error: None,
        loader: None,
        load_gen: 1,
        loading: false,
        accounts: vec![Account {
            steamid64: 1,
            account_id: 1,
            persona_name: String::new(),
            most_recent: true,
        }],
        collections: Source::Ready(vec![col("uc-a", &[1, 2], false), col("uc-d", &[], true)]),
        local: Source::Ready(HashMap::new()),
        app_meta: Source::NotLoaded,
        installed: Source::Ready(HashSet::new()),
        achievements: Source::Ready(crate::steam::achievements::AchievementMap::new()),
        api_achievements: Default::default(),
        owned: Source::NotLoaded,
        wishlist: Source::NotLoaded,
        friends: FriendLibraries::new(),
        friend_list: Source::NotLoaded,
        // Only create the object; nothing reads or writes the system's store.
        key_store: Arc::new(SystemKeyStore::for_user("test-unused")),
        key_answer: None,
        notify: Arc::new(|| {}),
        key_store_missing: false,
        key: Source::Ready("test-key".into()),
        cache: Some(Cache::open_in_memory().expect("in-memory cache")),
        cache_unread: false,
        read_in_part: Default::default(),
        jobs: Some(jobs),
        key_version: Default::default(),
        events,
        rows: Vec::new(),
        pending: HashMap::new(),
        thumbs: Thumbs::default(),
        thumb_dirs: ThumbDirs {
            steam_root: None,
            own_dir: dir.join("thumbs"),
        },
        all_tags: Vec::new(),
        tag_names: TagNames::default(),
        progress: None,
        errors: ErrorLog::default(),
        notice: None,
        handoff: None,
        notes: Source::NotLoaded,
        my_tags: Default::default(),
        targets: Default::default(),
        queue: Default::default(),
        reached: HashSet::new(),
        targets_checked: 0,
        undo: Default::default(),
        note_store: Some(crate::notes::NotesStore::open_in_memory().expect("in-memory notes")),
        history: crate::history::History::default(),
        notes_closed_for_update: false,
        backup_attempts: Default::default(),
        pending_restore: None,
        restored_choice: None,
        replaced_choice: None,
        players_asked: false,
        updates_asked: false,
        announced: Default::default(),
        dlc_changes: 0,
        players_checked: 0,
        players_changed: false,
        window_shown: true,
        worker_gone: false,
        players_forced: Vec::new(),
        today: crate::days::local_day(super::data::now_secs()),
        changes: None,
        version: 0,
    };
    (app, job_rx, ev_tx)
}

/// A fake key store in memory; copies share the same content. After fail, writing and deleting fail.
#[derive(Clone, Default)]
pub(super) struct FakeKeyStore(Arc<Mutex<(Option<String>, bool)>>);

impl FakeKeyStore {
    pub(super) fn install(app: &mut App) -> Self {
        let store = Self::default();
        app.key_store = Arc::new(store.clone());
        store
    }

    pub(super) fn saved(&self) -> Option<String> {
        self.0.lock().unwrap().0.clone()
    }

    pub(super) fn fail(&self) {
        self.0.lock().unwrap().1 = true;
    }

    fn put(&self, key: Option<String>) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        if state.1 {
            return Err("Credential Manager error".into());
        }
        state.0 = key;
        Ok(())
    }
}

impl KeyStore for FakeKeyStore {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(self.saved())
    }
    fn set(&self, key: &str) -> Result<(), String> {
        self.put(Some(key.to_string()))
    }
    fn delete(&self) -> Result<(), String> {
        self.put(None)
    }
}

/// Takes the Job::Refresh sent so far (the appids of each batch).
pub(super) fn refreshed(rx: &Receiver<Job>) -> Vec<Vec<u32>> {
    rx.try_iter()
        .filter_map(|j| match j {
            Job::Refresh(_, ids) => Some(ids),
            _ => None,
        })
        .collect()
}

/// Cases where a data source failed to read or is still waiting: reproduced with Source state changes, so they stay right with explicit states.
#[cfg(test)]
mod regressions {
    use std::collections::{HashMap, HashSet};

    use super::{add_collection, app, col, friend_col, refreshed};
    use crate::fetch::parse::OwnedGame;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::CollectionChoice;
    use crate::state::Source;
    use crate::steam::SteamError;
    use crate::steam::collections::{Collection, FriendLibrary, parse_filter_spec};
    use crate::steam::loader::{LoadKind, LocalLoad};
    use crate::worker::{Event, FriendResult};

    fn shown(app: &super::App) -> Vec<u32> {
        app.rows.iter().map(|r| r.appid).collect()
    }

    fn io_err() -> SteamError {
        SteamError::Io("x.json".into(), std::io::Error::other("locked"))
    }

    fn load(g: u64, kind: LoadKind, cols: Result<Vec<Collection>, SteamError>) -> LocalLoad {
        LocalLoad {
            generation: g,
            kind,
            collections: cols,
            local: Ok(HashMap::new()),
            installed: Ok(HashSet::new()),
            app_meta: None,
            achievements: None,
            unread_manifests: Default::default(),
            repeated: [false; 3],
        }
    }

    fn owned(ids: &[u32]) -> HashMap<u32, OwnedGame> {
        ids.iter()
            .map(|&appid| {
                (
                    appid,
                    OwnedGame {
                        appid,
                        name: format!("G{appid}"),
                        playtime_min: 0,
                        last_played: None,
                    },
                )
            })
            .collect()
    }

    /// Failing to fetch the owned games (with no earlier list) must not count as "still waiting": fetch jobs are sent for the rows shown instead.
    #[test]
    fn owned_failure_is_not_waiting() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::One("uc-d".into());
        app.request_owned();
        assert_eq!(app.owned, Source::Loading { last: None });
        app.rebuild_all(true);
        assert!(
            app.loading && refreshed(&jobs).is_empty(),
            "waits for the owned games"
        );
        ev_tx
            .send(Event::Owned {
                steamid64: 1,
                key_version: 0,
                result: Err("HTTP error: 500".into()),
            })
            .unwrap();
        app.handle_events();
        assert!(matches!(app.owned, Source::Failed { last: None, .. }));
        assert!(!app.loading);
        assert_eq!(refreshed(&jobs), [vec![1, 2]], "sends the rows shown");
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-d".into())
        );
    }

    /// When the collections or the key cannot be read at startup for now (Failed, no old data), the selected collection is not rewritten.
    #[test]
    fn temporary_read_failure_keeps_choice() {
        let (mut app, _jobs, _ev_tx) = app();
        let g = app.load_gen;
        app.settings.collection = CollectionChoice::One("uc-a".into());
        app.collections = Source::Loading { last: None };
        app.apply_load(load(g, LoadKind::Initial, Err(io_err())));
        assert!(matches!(app.collections, Source::Failed { last: None, .. }));
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-a".into())
        );
        assert!(app.settings_dirty.is_none(), "not saved");

        app.settings.collection = CollectionChoice::Library;
        app.key = Source::failed("Credential Manager read failed");
        assert!(!app.fix_choice(), "unknown whether there is a key");
        assert_eq!(app.settings.collection, CollectionChoice::Library);
    }

    /// When fetching a friend's library again fails once, the last result stays and good data is not dropped, but it is still reported.
    #[test]
    fn friend_failure_keeps_last_library() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, ev_tx) = app();
            add_collection(&mut app, friend_col("uc-f"));
            app.settings.collection = CollectionChoice::One("uc-f".into());
            app.owned = Source::Ready(owned(&[5, 6]));
            let send = |r| {
                ev_tx
                    .send(Event::FriendGames {
                        key_version: 0,
                        accountid: 111,
                        result: r,
                    })
                    .unwrap();
            };
            send(FriendResult::Owned(vec![6]));
            app.handle_events();
            assert_eq!(shown(&app), [6]);
            send(FriendResult::Failed("HTTP error: 500".into()));
            app.handle_events();
            assert_eq!(shown(&app), [6], "keeps the last result");
            assert_eq!(
                app.friends[&111].value(),
                Some(&FriendLibrary::Owned(HashSet::from([6])))
            );
            assert_eq!(
                app.friends[&111].error().as_deref(),
                Some("HTTP error: 500")
            );
            assert!(
                app.errors
                    .lines()
                    .iter()
                    .any(|l| l.contains("抓取好友的遊戲庫失敗")) // cjk-ok: zh-TW wording
            );
        });
    }

    /// When Steam files keep failing to read, a failed reload keeps the last data, rebuilds nothing, sends no fetch, and leaves only one error.
    #[test]
    fn repeated_reload_failure_keeps_data_quietly() {
        with_lang(Lang::ZhTw, || {
            let (mut app, jobs, _ev_tx) = app();
            let g = app.load_gen;
            app.rebuild_all(false);
            for _ in 0..3 {
                let mut l = load(g, LoadKind::Reload, Err(io_err()));
                l.local = Err(io_err());
                app.apply_load(l);
            }
            assert_eq!(shown(&app), [1, 2], "keeps the last collections");
            assert!(app.collections.error().is_some() && app.collections.value().is_some());
            assert!(
                refreshed(&jobs).is_empty(),
                "unchanged data is not fetched again"
            );
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("沿用上次的資料")); // cjk-ok: zh-TW wording
        });
    }

    /// The collections file can be gone for a moment, while Steam replaces it: the list stays.
    #[test]
    fn a_missing_file_keeps_the_last_collections() {
        let (mut app, _jobs, _ev_tx) = app();
        let g = app.load_gen;
        app.rebuild_all(false);
        let gone = SteamError::Io("x.json".into(), std::io::ErrorKind::NotFound.into());
        app.apply_load(load(g, LoadKind::Reload, Err(gone)));
        app.rebuild_all(false);
        assert_eq!(shown(&app), [1, 2], "keeps the last collections");
    }

    /// A dynamic collection whose members cannot be computed (the owned games failed, unsupported conditions) still shows games added by hand.
    #[test]
    fn uncomputable_dynamic_keeps_added_apps() {
        let (mut app, _jobs, _ev_tx) = app();
        let spec = serde_json::json!({
            "nFormatVersion": 2,
            "filterGroups": [{"rgOptions": []}, {"rgOptions": []}, {"rgOptions": [3]}]
        });
        let mut dynamic = col("uc-v", &[77], false);
        dynamic.filter = Some(parse_filter_spec(&spec));
        assert!(!dynamic.filter.as_ref().unwrap().is_supported());
        add_collection(&mut app, dynamic);
        app.settings.collection = CollectionChoice::AllCollections;
        app.owned = Source::failed("HTTP error: 500");
        app.rebuild_all(false);
        assert_eq!(shown(&app), [1, 2, 77], "the owned games failed");
        app.owned = Source::Ready(owned(&[77, 78]));
        app.rebuild_all(false);
        assert_eq!(
            shown(&app),
            [1, 2, 77],
            "owned games but unsupported conditions"
        );
    }
}

/// Performance: 5,000 games, a full cache (GetItems, appdetails, reviews), appinfo for all,
/// plus a wishlist of 5,000 unowned games whose prices are in the cache.
/// Budget: the work of one frame within 8 ms (no dropped frame at 120 Hz), a whole rebuild within 200 ms; the shortest of several runs, failing when over.
/// The budget means something only in a release build.
/// Run: cargo test --release --lib -- --ignored perf_large_library --nocapture
#[cfg(test)]
mod perf {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use chrono::NaiveDate;

    use super::{App, app, col};
    use crate::app::action::Action;
    use crate::cache::{Cache, Source as CacheSource};
    use crate::fetch::parse::WishlistItem;
    use crate::filter::FilterContext;
    use crate::history::{Period, PlaySource, Total};
    use crate::i18n::Lang;
    use crate::model::{Achievements, Filter, GameRow, SortField, SortKey, filter_rows, sort_rows};
    use crate::notes::{NoteChange, NoteStatus, NotesStore};
    use crate::settings::CollectionChoice;
    use crate::state::Source;
    use crate::steam::achievements::Progress;
    use crate::steam::appinfo::{AppMeta, AppMetaMap};
    use crate::steam::localconfig::LocalPlay;
    use crate::tag_names::TagNames;

    const N: u32 = 5000;
    const FIRST: u32 = 10;

    /// Invented GetItems content of one game (name, rating, release date, 5 tags).
    fn store_item(appid: u32) -> String {
        serde_json::json!({
            "item_type": 0, "id": appid, "success": 1, "visible": true,
            "name": format!("Sample Game {appid}"), "appid": appid, "type": 0,
            "reviews": {"summary_filtered": {
                "review_count": 10 + appid % 5000, "percent_positive": appid % 101,
                "review_score": 8, "review_score_label": "Very Positive"}},
            "release": {"steam_release_date": 1_000_000_000 + i64::from(appid) * 1000},
            "tagids": (0..5).map(|k| (appid + k) % 400).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// An invented price of one game (best_purchase_option of GetItems).
    fn price_item(appid: u32) -> String {
        serde_json::json!({
            "item_type": 0, "id": appid, "success": 1, "visible": true,
            "name": format!("Wished Game {appid}"), "appid": appid, "type": 0,
            "best_purchase_option": {
                "packageid": appid, "final_price_in_cents": "8000",
                "original_price_in_cents": "26800", "formatted_final_price": "NT$ 80.00",
                "formatted_original_price": "NT$ 268.00", "discount_pct": 70},
        })
        .to_string()
    }

    /// An App with 5,000 games: the cache is a file in a temporary folder (WAL as in production); returns the temporary folder so it can be removed.
    fn big_app() -> (App, std::path::PathBuf) {
        let (mut app, _jobs, _events) = app();
        let dir = std::env::temp_dir().join(format!("scs-perf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::open(&dir.join("cache.sqlite")).unwrap();
        let ids: Vec<u32> = (FIRST..FIRST + N).collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let details = include_str!("../../tests/fixtures/api/appdetails_ok.json");
        let reviews = include_str!("../../tests/fixtures/api/reviews_ok.json");
        // Wishlist: another 5,000 unowned games, with their prices in the cache too.
        let wished: Vec<u32> = (FIRST + N..FIRST + 2 * N).collect();
        cache.batch_for_test(|| {
            for &id in &wished {
                cache
                    .put_ok(
                        id,
                        CacheSource::StoreItems(Lang::ZhTw),
                        &store_item(id),
                        now,
                    )
                    .unwrap();
                cache
                    .put_ok(
                        id,
                        CacheSource::Price(crate::region::Region::Tw),
                        &price_item(id),
                        now,
                    )
                    .unwrap();
            }
            for &id in &ids {
                cache
                    .put_ok(
                        id,
                        CacheSource::StoreItems(Lang::ZhTw),
                        &store_item(id),
                        now,
                    )
                    .unwrap();
                cache
                    .put_ok(id, CacheSource::AppDetails(Lang::ZhTw), details, now)
                    .unwrap();
                cache
                    .put_ok(id, CacheSource::Reviews(Lang::ZhTw), reviews, now)
                    .unwrap();
            }
        });
        app.cache = Some(cache);
        app.wishlist = Source::Ready(
            wished
                .iter()
                .map(|&appid| WishlistItem {
                    appid,
                    priority: Some(appid - FIRST - N),
                    date_added: Some(1_700_000_000 + i64::from(appid)),
                })
                .collect(),
        );
        app.collections = Source::Ready(vec![col("uc-a", &ids, false)]);
        app.local = Source::Ready(
            ids.iter()
                .map(|&id| {
                    let play = LocalPlay {
                        playtime_min: id % 600,
                        last_played: (id % 3 == 0).then_some(1_700_000_000 + i64::from(id)),
                    };
                    (id, play)
                })
                .collect(),
        );
        let metas: AppMetaMap = ids
            .iter()
            .map(|&id| {
                let meta = AppMeta {
                    store_tags: (0..20).map(|k| (id + k * 7) % 400).collect(),
                    updated: Some(1_700_000_000 + i64::from(id)),
                    ..AppMeta::EMPTY
                };
                (id, meta)
            })
            .collect();
        app.app_meta = Source::Ready(metas);
        app.installed = Source::Ready(ids.iter().copied().filter(|id| id % 2 == 0).collect());
        app.achievements = Source::Ready(
            ids.iter()
                .map(|&id| {
                    (
                        id,
                        Achievements {
                            unlocked: id % 30,
                            total: 30,
                        }
                        .into(),
                    )
                })
                .collect(),
        );
        let zh: Vec<(u32, String)> = (0..400).map(|i| (i, format!("Tag {i}"))).collect();
        app.tag_names = TagNames::new(&zh, &[]);
        app.settings.sort = vec![
            SortKey {
                field: SortField::Rating,
                descending: true,
            },
            SortKey {
                field: SortField::Name,
                descending: false,
            },
            SortKey {
                field: SortField::Release,
                descending: true,
            },
        ];
        (app, dir)
    }

    /// Runs n times and returns the shortest run (when the machine has other work, the average goes up several times).
    fn best(n: u32, mut f: impl FnMut()) -> Duration {
        (0..n)
            .map(|_| {
                let start = Instant::now();
                f();
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    /// Sorts the shuffled rows by keys n times and returns the shortest run (timing the sort only).
    fn best_sort(n: u32, shuffled: &[GameRow], keys: &[SortKey]) -> Duration {
        (0..n)
            .map(|_| {
                let mut rows = shuffled.to_vec();
                let start = Instant::now();
                sort_rows(&mut rows, keys);
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    /// 5,000 games, each with play records on all 365 days.
    /// Run: cargo test --release --lib -- --ignored perf_history --nocapture
    #[test]
    #[ignore]
    fn perf_history() {
        let (mut app, _jobs, _ev) = app();
        // Fixed dates: records do not take dates before 2026.
        let first: NaiveDate = "2026-01-01".parse().unwrap();
        let days: Vec<NaiveDate> = first.iter_days().take(365).collect();
        for source in [PlaySource::Local, PlaySource::Owned] {
            for (minutes, &day) in (0..).step_by(10).zip(&days) {
                let totals = (FIRST..FIRST + N).map(|appid| Total {
                    appid,
                    minutes,
                    last_played: None,
                });
                app.history.record_play(1, source, totals, day);
            }
        }
        let log = app.history.play(1).unwrap();
        let stats = best(5, || {
            let stats = log.stats(Period::All, days[364]);
            assert_eq!((stats.games.len(), stats.bars.len()), (N as usize, 12));
        });
        app.rebuild_all(false);
        let details = best(20, || {
            std::hint::black_box(app.game_history(FIRST));
        });
        println!("stats ({N} games, since recording started): {stats:?}");
        println!("game_history: {details:?}");
        assert!(
            stats < Duration::from_millis(200),
            "stats over budget: {stats:?}"
        );
        assert!(
            details < Duration::from_millis(8),
            "game_history over the one-frame budget: {details:?}"
        );
    }

    /// 3,000 games with 50 dated achievements each, over ten years.
    /// Run: cargo test --release --lib -- --ignored perf_achievement_stats --nocapture
    #[test]
    #[ignore]
    fn perf_achievement_stats() {
        let (mut app, _jobs, _ev) = app();
        let now = u32::try_from(chrono::Utc::now().timestamp()).unwrap();
        let ten_years = 3650 * 86_400;
        let games = (0..3000).map(|game: u32| {
            let times = (0..50).map(|i| now - (game * 50 + i) * (ten_years / 150_000));
            let done = Achievements {
                unlocked: 50,
                total: 50,
            };
            let times = times.collect();
            (FIRST + game, Progress { done, times })
        });
        app.achievements = Source::Ready(games.collect());
        for period in [Period::All, Period::Days30] {
            let spent = best(5, || {
                std::hint::black_box(app.stats(period));
            });
            println!("stats with 150,000 achievements, {period:?}: {spent:?}");
            assert!(
                spent < Duration::from_millis(100),
                "stats over budget: {spent:?}"
            );
        }
    }

    /// 5,000 games whose last update comes from the news, with replies as long as Steam's.
    /// Run: cargo test --release --lib -- --ignored perf_news_dates --nocapture
    #[test]
    #[ignore]
    fn perf_news_dates() {
        let (mut app, _dir) = big_app();
        let dated = best(7, || app.rebuild_all(false));
        app.app_meta = Source::Ready(AppMetaMap::default());
        let missing = best(7, || app.rebuild_all(false));
        let items: Vec<_> = (0..5)
            .map(|i| {
                serde_json::json!({"gid": i.to_string(), "title": "T".repeat(60),
                    "url": format!("https://news.example/{}", "a".repeat(80)),
                    "is_external_url": true, "author": "sample", "contents": "C".repeat(60),
                    "feedlabel": "Community Announcements", "date": 1_780_000_000 - i,
                    "feedname": "steam_community_announcements", "feed_type": 1, "appid": 10})
            })
            .collect();
        let body = serde_json::json!({"appnews": {"appid": 10, "newsitems": items}}).to_string();
        let cache = app.cache.as_ref().unwrap();
        cache.batch_for_test(|| {
            for id in FIRST..FIRST + N {
                let now = super::super::data::now_secs();
                cache.put_ok(id, CacheSource::News, &body, now).unwrap();
            }
        });
        let first = best(1, || app.rebuild_all(false));
        let again = best(7, || app.rebuild_all(false));
        let known = |r: &GameRow| r.last_update == Some(1_780_000_000);
        assert!(app.rows.iter().all(known));
        println!(
            "rebuild_all ({N} games, {} bytes of news each):",
            body.len()
        );
        println!("dates from appinfo {dated:?}, none known {missing:?}");
        println!("dates from the news: first {first:?}, then {again:?}");
        app.settings.filter.min_players = Some(100);
        app.settings.filter.updated_within = Some(3);
        let asking = best(7, || app.request_players());
        println!("what to ask for, with both conditions: {asking:?}");
        assert!(
            again < missing * 11 / 10,
            "the replies are read again at each rebuild: {again:?}"
        );
    }

    #[test]
    #[ignore]
    fn perf_large_library() {
        let (mut app, dir) = big_app();
        let rebuild = best(5, || app.rebuild_all(false));
        assert_eq!(app.rows.len(), N as usize);
        assert!(
            app.rows
                .iter()
                .all(|r| r.review.is_some() && r.tags.len() == 20)
        );
        let batch: HashSet<u32> = (FIRST..FIRST + N).step_by(100).collect();
        assert_eq!(batch.len(), 50);
        let update = best(20, || app.update_rows(&batch));
        // Shuffle the order (a fixed permutation) and sort again; time only the sort.
        let mut shuffled = app.rows.clone();
        shuffled.sort_by_key(|r| r.appid.wrapping_mul(2_654_435_761));
        let sort = best_sort(20, &shuffled, &app.settings.sort);
        // Name as the first level: every comparison lowercases.
        let by_name = [SortKey {
            field: SortField::Name,
            descending: false,
        }];
        let sort_name = best_sort(20, &shuffled, &by_name);
        let ctx = FilterContext {
            region: crate::region::Region::Tw,
            meta: app.app_meta.value(),
            installed: app.installed.value(),
            friends: None,
        };
        let plain = Filter::default();
        let search = Filter {
            name_query: "Game 12".into(),
            ..Filter::default()
        };
        let filter = best(50, || {
            std::hint::black_box(filter_rows(&app.rows, &plain, &ctx));
        });
        let filter_search = best(50, || {
            std::hint::black_box(filter_rows(&app.rows, &search, &ctx));
        });
        // A search every game matches: every row is lowercased and compared.
        let search_all = Filter {
            name_query: "sample".into(),
            ..Filter::default()
        };
        let filter_search_all = best(50, || {
            assert_eq!(filter_rows(&app.rows, &search_all, &ctx).len(), N as usize);
        });
        let tags = best(20, || app.update_tags());
        // Which games are due for their number of players: first all of them, then none.
        let players_missing = best(20, || app.request_players());
        let cache = app.cache.as_ref().unwrap();
        cache.batch_for_test(|| {
            let count = r#"{"response":{"player_count":4321,"result":1}}"#;
            for id in FIRST..FIRST + N {
                let now = super::super::data::now_secs();
                (cache.put_ok(id, CacheSource::Players, count, now)).unwrap();
            }
        });
        let players_fresh = best(20, || app.request_players());
        // Select "wishlist": each row also looks up a price.
        app.settings.collection = CollectionChoice::Wishlist;
        let rebuild_wish = best(5, || app.rebuild_all(false));
        assert_eq!(app.rows.len(), N as usize);
        assert!(app.rows.iter().all(|r| r.price_wanted && r.price.is_some()));
        // Sent to the front end: the state and the whole table as JSON.
        let snapshot = best(5, || {
            std::hint::black_box(serde_json::to_vec(&app.ui()).unwrap());
            std::hint::black_box(serde_json::to_vec(&app.table()).unwrap());
        });
        // Change all notes at once: first an insert, then each time another status; includes saving, building rows and sorting.
        app.settings.collection = CollectionChoice::AllCollections;
        app.rebuild_all(false);
        app.note_store = Some(NotesStore::open(&dir.join("notes.sqlite")).unwrap());
        app.load_notes();
        let ids: Vec<u32> = (FIRST..FIRST + N).collect();
        let mut statuses = NoteStatus::ALL.into_iter().cycle();
        let mut bulk_note = || {
            app.act(Action::BulkNote {
                account: 1,
                ids: ids.clone(),
                change: NoteChange {
                    status: Some(statuses.next()),
                    ..NoteChange::default()
                },
            });
        };
        let bulk_insert = best(1, &mut bulk_note);
        let bulk_update = best(5, &mut bulk_note);
        assert!(app.rows.iter().all(|r| r.note.status.is_some()));
        let undo = best(5, || {
            assert!(app.act(Action::Undo).ok);
        });
        assert!(app.undo_text().is_some_and(|t| t.contains("5000")));
        println!("Undo ({N} games): {undo:?}");
        println!("ui and table ({N} games): {snapshot:?}");
        println!("BulkNote ({N} games, insert): {bulk_insert:?}");
        println!("BulkNote ({N} games, update): {bulk_update:?}");
        println!("rebuild_all ({N} games): {rebuild:?}");
        println!("rebuild_all (wishlist of {N} games, with prices): {rebuild_wish:?}");
        println!("update_rows (50 games, with sorting and tags): {update:?}");
        println!("sort_rows (3 levels): {sort:?}");
        println!("sort_rows (name): {sort_name:?}");
        println!("filter_rows (no conditions): {filter:?}");
        println!("filter_rows (name search, some match): {filter_search:?}");
        println!("filter_rows (name search, all match): {filter_search_all:?}");
        println!("update_tags: {tags:?}");
        println!("request_players ({N} games, all due): {players_missing:?}");
        println!("request_players ({N} games, none due): {players_fresh:?}");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // Budget: the work of one frame within 8 ms, a whole rebuild within 200 ms.
        let frame = Duration::from_millis(8);
        let batch_budget = Duration::from_millis(200);
        assert!(
            rebuild < batch_budget,
            "rebuild_all over budget: {rebuild:?}"
        );
        assert!(
            rebuild_wish < batch_budget,
            "rebuild_all (wishlist) over budget: {rebuild_wish:?}"
        );
        for (name, d) in [
            ("insert", bulk_insert),
            ("update", bulk_update),
            ("undo", undo),
        ] {
            assert!(d < batch_budget, "BulkNote ({name}) over budget: {d:?}");
        }
        // Every action sends it again; the front end needs time too, so the whole action must take less than 200 ms.
        assert!(
            snapshot < Duration::from_millis(50),
            "ui and table over budget: {snapshot:?}"
        );
        for (name, d) in [
            ("update_rows", update),
            ("sort_rows", sort),
            ("sort_rows (name)", sort_name),
            ("filter_rows", filter),
            ("filter_rows (name search)", filter_search_all),
            ("update_tags", tags),
        ] {
            assert!(d < frame, "{name} over the one-frame budget: {d:?}");
        }
    }
}
