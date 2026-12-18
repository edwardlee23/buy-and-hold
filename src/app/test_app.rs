//! 測試用的 App：不碰 Steam、視窗與 Windows 認證管理員。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use super::errors::ErrorLog;
use super::thumbs::{ThumbDirs, Thumbs};
use super::{App, DataPaths};
use crate::cache::Cache;
use crate::secrets::{KeyStore, WindowsKeyStore};
use crate::settings::Settings;
use crate::state::Source;
use crate::steam::collections::{Collection, DynamicFilter, FriendLibraries, parse_filter_spec};
use crate::steam::paths::Account;
use crate::tag_names::TagNames;
use crate::worker::{Event, Job};

/// 自編的收藏；dynamic 為 true 時是條件全空的動態收藏。
pub(super) fn col(id: &str, apps: &[u32], dynamic: bool) -> Collection {
    Collection {
        id: id.into(),
        name: id.into(),
        apps: apps.to_vec(),
        removed: Vec::new(),
        filter: dynamic.then(DynamicFilter::default),
    }
}

/// 自編的動態收藏：條件是「好友 111 擁有」（自編的 accountid，不是真實帳號）。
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

/// 在目前的收藏後面加一個。
pub(super) fn add_collection(app: &mut App, c: Collection) {
    let mut cols = app.cols().to_vec();
    cols.push(c);
    app.collections = Source::Ready(cols);
}

/// 一個帳號（自編的 SteamID）、in-memory 快取、假的 key，收藏 uc-a = [1, 2] 與空的動態收藏 uc-d。
/// 沒有 Steam 讀取執行緒與 worker：回傳送給 worker 的工作，以及可送事件給 App 的通道。
/// 設定檔路徑指向不存在的暫存位置；測試不呼叫 save_now，不會寫檔。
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
        },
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
        // 只建立物件，不讀寫認證管理員。
        key_store: Box::new(WindowsKeyStore::for_user("test-unused")),
        key: Source::Ready("test-key".into()),
        cache: Some(Cache::open_in_memory().expect("in-memory 快取")),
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
        notes: Source::NotLoaded,
        note_store: Some(crate::notes::NotesStore::open_in_memory().expect("in-memory 註記")),
        history: crate::history::History::default(),
        pending_restore: None,
        restored_choice: None,
        today: super::data::local_day(super::data::now_secs()),
        changes: None,
        version: 0,
    };
    (app, job_rx, ev_tx)
}

/// 記憶體中的假金鑰保存處；複本共用同一份內容。fail 之後寫入與刪除都失敗。
#[derive(Clone, Default)]
pub(super) struct FakeKeyStore(Arc<Mutex<(Option<String>, bool)>>);

impl FakeKeyStore {
    pub(super) fn install(app: &mut App) -> Self {
        let store = Self::default();
        app.key_store = Box::new(store.clone());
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
            return Err("認證管理員發生錯誤".into());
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

/// 取出目前為止送出的 Job::Refresh（每批的 appid）。
pub(super) fn refreshed(rx: &Receiver<Job>) -> Vec<Vec<u32>> {
    rx.try_iter()
        .filter_map(|j| match j {
            Job::Refresh(_, ids) => Some(ids),
            _ => None,
        })
        .collect()
}

/// 資料來源讀取失敗或還在等的情境：用 Source 的狀態轉換重現，確保換成明確的狀態後仍然正確。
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
        SteamError::Io("x.json".into(), std::io::Error::other("被鎖住"))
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

    /// 擁有清單取得失敗（沒有上次的清單）不能當成「還在等」：要為改顯示的列送抓取工作。
    #[test]
    fn owned_failure_is_not_waiting() {
        let (mut app, jobs, ev_tx) = app();
        app.settings.collection = CollectionChoice::One("uc-d".into());
        app.request_owned();
        assert_eq!(app.owned, Source::Loading { last: None });
        app.rebuild_all(true);
        assert!(app.loading && refreshed(&jobs).is_empty(), "等擁有清單");
        ev_tx
            .send(Event::Owned {
                steamid64: 1,
                result: Err("HTTP 錯誤：500".into()),
            })
            .unwrap();
        app.handle_events();
        assert!(matches!(app.owned, Source::Failed { last: None, .. }));
        assert!(!app.loading);
        assert_eq!(refreshed(&jobs), [vec![1, 2]], "補送顯示的列");
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-d".into())
        );
    }

    /// 啟動時收藏或 key 暫時讀不到（Failed、沒有舊資料），不改寫所選的收藏。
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
        assert!(app.settings_dirty.is_none(), "不存檔");

        app.settings.collection = CollectionChoice::Library;
        app.key = Source::failed("認證管理員讀取失敗");
        assert!(!app.fix_choice(), "不知道有沒有 key");
        assert_eq!(app.settings.collection, CollectionChoice::Library);
    }

    /// 好友的遊戲庫重抓一次失敗，沿用上次的結果，不丟掉好資料，但仍提示。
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
                        accountid: 111,
                        result: r,
                    })
                    .unwrap();
            };
            send(FriendResult::Owned(vec![6]));
            app.handle_events();
            assert_eq!(shown(&app), [6]);
            send(FriendResult::Failed("HTTP 錯誤：500".into()));
            app.handle_events();
            assert_eq!(shown(&app), [6], "沿用上次的結果");
            assert_eq!(
                app.friends[&111].value(),
                Some(&FriendLibrary::Owned(HashSet::from([6])))
            );
            assert_eq!(app.friends[&111].error().as_deref(), Some("HTTP 錯誤：500"));
            assert!(
                app.errors
                    .lines()
                    .iter()
                    .any(|l| l.contains("抓取好友的遊戲庫失敗"))
            );
        });
    }

    /// Steam 檔案一直讀不到時，重讀失敗沿用上次的資料，不重建、不重送抓取，錯誤只留一則。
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
            assert_eq!(shown(&app), [1, 2], "沿用上次的收藏");
            assert!(app.collections.error().is_some() && app.collections.value().is_some());
            assert!(refreshed(&jobs).is_empty(), "資料沒變不重抓");
            let lines = app.errors.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains("沿用上次的資料"));
        });
    }

    /// 算不出成員的動態收藏（擁有清單失敗、含不支援的條件），手動加入的遊戲仍要顯示。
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
        app.owned = Source::failed("HTTP 錯誤：500");
        app.rebuild_all(false);
        assert_eq!(shown(&app), [1, 2, 77], "擁有清單失敗");
        app.owned = Source::Ready(owned(&[77, 78]));
        app.rebuild_all(false);
        assert_eq!(shown(&app), [1, 2, 77], "有擁有清單但條件不支援");
    }
}

/// 效能量測：5,000 款、快取全滿（GetItems、appdetails、評價）、appinfo 全有，
/// 另有 5,000 款沒擁有、價格已在快取的願望清單。
/// 預算：單幀的工作 8 ms 內（120 Hz 不掉幀），整批重建 200 ms 內；取多次中最短的一次，超出就失敗。
/// 預算只在 release 建置下有意義。
/// 執行：cargo test --release --lib -- --ignored perf_large_library --nocapture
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
    use crate::steam::appinfo::{AppMeta, AppMetaMap};
    use crate::steam::localconfig::LocalPlay;
    use crate::tag_names::TagNames;

    const N: u32 = 5000;
    const FIRST: u32 = 10;

    /// 自編的一款 GetItems 內容（名稱、評價、發行日、5 個標籤）。
    fn store_item(appid: u32) -> String {
        serde_json::json!({
            "item_type": 0, "id": appid, "success": 1, "visible": true,
            "name": format!("Sample Game {appid}"), "appid": appid, "type": 0,
            "reviews": {"summary_filtered": {
                "review_count": 10 + appid % 5000, "percent_positive": appid % 101,
                "review_score": 8, "review_score_label": "極度好評"}},
            "release": {"steam_release_date": 1_000_000_000 + i64::from(appid) * 1000},
            "tagids": (0..5).map(|k| (appid + k) % 400).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// 自編的一款價格（GetItems 的 best_purchase_option）。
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

    /// 5,000 款的 App：快取放在暫存資料夾的檔案（同正式環境用 WAL），回傳暫存資料夾以便清掉。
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
        // 願望清單：另外 5,000 款沒擁有的遊戲，價格也在快取裡。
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
                        },
                    )
                })
                .collect(),
        );
        let zh: Vec<(u32, String)> = (0..400).map(|i| (i, format!("標籤{i}"))).collect();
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

    /// 跑 n 次，回傳最短的一次（機器同時有其他工作時，平均值會被拉高好幾倍）。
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

    /// 打亂後的列依 keys 排序 n 次，回傳最短的一次（只計排序本身）。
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

    /// 5,000 款、各 365 天都有玩的紀錄。
    /// 執行：cargo test --release --lib -- --ignored perf_history --nocapture
    #[test]
    #[ignore]
    fn perf_history() {
        let (mut app, _jobs, _ev) = app();
        // 日期寫死：紀錄不收 2026 年以前的日期。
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
        println!("stats（{N} 款，開始記錄以來）：{stats:?}");
        println!("game_history：{details:?}");
        assert!(
            stats < Duration::from_millis(200),
            "stats 超出預算：{stats:?}"
        );
        assert!(
            details < Duration::from_millis(8),
            "game_history 超出單幀預算：{details:?}"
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
        // 打亂順序（固定的排列）再排序；只計排序本身。
        let mut shuffled = app.rows.clone();
        shuffled.sort_by_key(|r| r.appid.wrapping_mul(2_654_435_761));
        let sort = best_sort(20, &shuffled, &app.settings.sort);
        // 名稱放第一層：每次比較都要轉小寫。
        let by_name = [SortKey {
            field: SortField::Name,
            descending: false,
        }];
        let sort_name = best_sort(20, &shuffled, &by_name);
        let ctx = FilterContext {
            region: crate::region::Region::Tw,
            meta: app.app_meta.value(),
            installed: app.installed.value(),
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
        // 每一款都符合的搜尋：每列都要轉小寫比對。
        let search_all = Filter {
            name_query: "sample".into(),
            ..Filter::default()
        };
        let filter_search_all = best(50, || {
            assert_eq!(filter_rows(&app.rows, &search_all, &ctx).len(), N as usize);
        });
        let tags = best(20, || app.update_tags());
        // 選「願望清單」：每列另外查價格。
        app.settings.collection = CollectionChoice::Wishlist;
        let rebuild_wish = best(5, || app.rebuild_all(false));
        assert_eq!(app.rows.len(), N as usize);
        assert!(app.rows.iter().all(|r| r.price_wanted && r.price.is_some()));
        // 傳給前端：狀態與整張表格轉成 JSON。
        let snapshot = best(5, || {
            std::hint::black_box(serde_json::to_vec(&app.ui()).unwrap());
            std::hint::black_box(serde_json::to_vec(&app.table()).unwrap());
        });
        // 一次改全部的註記：第一次是新增，之後每次都換成另一個狀態；含存檔、建列與排序。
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
        println!("ui 與 table（{N} 款）：{snapshot:?}");
        println!("BulkNote（{N} 款，新增）：{bulk_insert:?}");
        println!("BulkNote（{N} 款，修改）：{bulk_update:?}");
        println!("rebuild_all（{N} 款）：{rebuild:?}");
        println!("rebuild_all（願望清單 {N} 款，含價格）：{rebuild_wish:?}");
        println!("update_rows（50 款，含排序與標籤）：{update:?}");
        println!("sort_rows（3 層）：{sort:?}");
        println!("sort_rows（名稱）：{sort_name:?}");
        println!("filter_rows（無條件）：{filter:?}");
        println!("filter_rows（名稱搜尋，部分符合）：{filter_search:?}");
        println!("filter_rows（名稱搜尋，全部符合）：{filter_search_all:?}");
        println!("update_tags：{tags:?}");
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        // 預算：單幀的工作 8 ms 內，整批重建 200 ms 內。
        let frame = Duration::from_millis(8);
        let batch_budget = Duration::from_millis(200);
        assert!(rebuild < batch_budget, "rebuild_all 超出預算：{rebuild:?}");
        assert!(
            rebuild_wish < batch_budget,
            "rebuild_all（願望清單）超出預算：{rebuild_wish:?}"
        );
        for (name, d) in [("新增", bulk_insert), ("修改", bulk_update)] {
            assert!(d < batch_budget, "BulkNote（{name}）超出預算：{d:?}");
        }
        // 每次動作都會重傳；前端還要時間處理，整個動作要在 200 ms 內。
        assert!(
            snapshot < Duration::from_millis(50),
            "ui 與 table 超出預算：{snapshot:?}"
        );
        for (name, d) in [
            ("update_rows", update),
            ("sort_rows", sort),
            ("sort_rows（名稱）", sort_name),
            ("filter_rows", filter),
            ("filter_rows（名稱搜尋）", filter_search_all),
            ("update_tags", tags),
        ] {
            assert!(d < frame, "{name} 超出單幀預算：{d:?}");
        }
    }
}
