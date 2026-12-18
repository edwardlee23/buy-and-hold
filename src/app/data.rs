//! 從 Steam 檔案與快取組出目前要顯示的清單。

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;

use super::App;
use super::format::Pending;
use super::menus::effective_choice;
use crate::cache::{Cache, Cached, Source as CacheSource};
use crate::fetch::parse::OwnedGame;
use crate::history::{PlayLog, PlaySource, Total};
use crate::i18n::{Lang, lang};
use crate::model::{GameRow, Tag, placeholder_name, sort_rows};
use crate::score::score;
use crate::settings::CollectionChoice;
use crate::state::{Reason, Source};
use crate::steam::achievements::{AchievementLoad, AchievementMap};
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{
    Collection, GameFacts, Known, MissingData, remove_hidden, union_apps,
};
use crate::steam::loader::{LoadKind, LocalLoad};
use crate::t;
use crate::tag_names::TagNames;
use crate::worker::{Job, newest_play, row_from_cache};

pub(super) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Unix 秒在本機時區的日期。
pub(super) fn local_day(ts: i64) -> NaiveDate {
    chrono::DateTime::from_timestamp(ts, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
        .date_naive()
}

/// 快取中完全沒有紀錄的來源算「尚未抓到」。商店資料與評價有 GetItems 或備援來源
/// （appdetails、GetAppReviews）任一份紀錄就不算。
/// An answer in another language counts, as it is shown until the one in lang is there. A
/// failure in another language does not: lang is still going to be asked for.
fn pending_of(cache: &Cache, appid: u32, lang: Lang, now: i64) -> Pending {
    let missing = |of: fn(Lang) -> CacheSource| {
        matches!(cache.get(appid, of(lang), now), Ok(Cached::Missing))
            && (cache.in_langs(appid, of, lang)).is_ok_and(|stored| stored.is_empty())
    };
    let store_missing = missing(CacheSource::StoreItems);
    Pending {
        details: store_missing && missing(CacheSource::AppDetails),
        reviews: store_missing && missing(CacheSource::Reviews),
        // 標籤也可能來自 appinfo，由 build_row 決定。
        tags: false,
        // 價格只有願望清單的列才要，由 build_row 決定。
        price: false,
    }
}

/// 標籤：appinfo 有這一款的標籤就用它（和動態收藏同一份資料），否則用 GetItems 的；
/// 名稱由標籤清單查。
fn row_tags(meta_tags: Option<&[u32]>, store: &[Tag], names: &TagNames) -> Vec<Tag> {
    match meta_tags.filter(|t| !t.is_empty()) {
        Some(ids) => names.tags(ids),
        None => {
            let ids: Vec<u32> = store.iter().map(|t| t.id).collect();
            names.tags(&ids)
        }
    }
}

/// 清單中出現過的標籤：依名稱排序，同一個 ID 只留一個（名稱不同時取最小的）。
/// 先以 ID 去重、只複製不重複的標籤；5,000 款各 20 個標籤時，複製全部再排序要十幾 ms。
fn unique_tags(rows: &[GameRow]) -> Vec<Tag> {
    let mut by_id: HashMap<u32, &Tag> = HashMap::new();
    for t in rows.iter().flat_map(|r| &r.tags) {
        by_id
            .entry(t.id)
            .and_modify(|cur| {
                if t.name < cur.name {
                    *cur = t;
                }
            })
            .or_insert(t);
    }
    let mut tags: Vec<Tag> = by_id.into_values().cloned().collect();
    tags.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    tags
}

/// 最近更新：appinfo 裡公開分支最後一次發佈的時間；appinfo 沒讀到或沒有這一款時為 None。
fn app_updated(meta: Option<&AppMetaMap>, appid: u32) -> Option<i64> {
    meta?.get(&appid)?.updated
}

/// 選擇已不存在（收藏被刪、key 被移除）時該換成什麼；仍有效則為 None。
/// has_key 為 None 表示認證管理員讀不到、不知道有沒有 key；collections 為 None 表示收藏沒讀到。
/// 不知道的情況一律當成仍有效：暫時讀不到只改變顯示（effective_choice），不改寫設定。
fn fallback_choice(
    choice: &CollectionChoice,
    has_key: Option<bool>,
    collections: Option<&[Collection]>,
) -> Option<CollectionChoice> {
    let Some(has_key) = has_key else {
        // 不知道有沒有 key：只能檢查收藏是否還在。
        return fallback_choice(choice, Some(true), collections);
    };
    let valid = match (choice, collections) {
        (CollectionChoice::AllCollections, _) => true,
        // 願望清單取不到只是暫時（空的、不公開、網路），不改寫選擇。
        (CollectionChoice::Wishlist, _) => true,
        (CollectionChoice::Library, _) => has_key,
        (CollectionChoice::One(_), None) => true,
        // 動態收藏要條件都支援，且有 key 才拿得到擁有清單。
        (CollectionChoice::One(id), Some(collections)) => collections.iter().any(|c| {
            &c.id == id
                && c.filter
                    .as_ref()
                    .is_none_or(|f| f.is_supported() && has_key)
        }),
    };
    (!valid).then_some(CollectionChoice::AllCollections)
}

/// 選擇是否需要擁有清單：「整個收藏庫」與動態收藏。
pub(super) fn needs_owned(choice: &CollectionChoice, collections: &[Collection]) -> bool {
    match choice {
        CollectionChoice::Library => true,
        CollectionChoice::One(id) => collections.iter().any(|c| &c.id == id && c.is_dynamic()),
        CollectionChoice::AllCollections | CollectionChoice::Wishlist => false,
    }
}

/// 把一份讀取結果放進 slot；回傳（可用的資料是否有變, 要顯示的錯誤）。
/// 失敗時有上次的資料就沿用（Failed 帶著它）並在錯誤後註明；切換帳號後還沒讀到過就沒有資料。
fn take_result<T: PartialEq>(
    slot: &mut Source<T>,
    result: Result<T, crate::steam::SteamError>,
) -> (bool, Option<String>) {
    match result {
        Ok(v) => {
            let changed = slot.value() != Some(&v);
            slot.apply(Ok::<_, String>(v));
            (changed, None)
        }
        Err(e) => {
            let msg = match slot.value() {
                Some(_) => t!("steam_files.kept_previous", error = e),
                None => e.to_string(),
            };
            slot.apply(Err(e));
            (false, Some(msg))
        }
    }
}

/// 目前選擇的 appid（遞增、去重）；None 表示還在載入（本機檔案讀取中，或「整個收藏庫」、
/// 動態收藏還在等擁有清單），表格顯示「載入中」。擁有清單取得失敗時先顯示所有收藏。
/// facts 是擁有清單上給動態收藏條件看的資料，有擁有清單時才有；
/// known 表示 facts 用到的 appinfo、安裝資料是否已讀到（沒讀到的條件算不出來）。
/// 跟 Steam 一樣不顯示「隱藏」收藏裡的遊戲（選的就是「隱藏」時除外）。
fn choose_ids(
    choice: &CollectionChoice,
    collections: &[Collection],
    owned: &Source<HashMap<u32, OwnedGame>>,
    facts: Option<&[GameFacts]>,
    known: Known,
    local_loading: bool,
) -> Option<Vec<u32>> {
    // 等擁有清單：只有還沒有任何清單（沒有上次的資料）時才顯示「載入中」。
    let waiting_owned = match owned {
        Source::Loading { last: None } => true,
        Source::NotLoaded
        | Source::Loading { last: Some(_) }
        | Source::Ready(_)
        | Source::Failed { .. }
        | Source::Unavailable(_) => false,
    };
    if local_loading || (needs_owned(choice, collections) && waiting_owned) {
        return None;
    }
    // 選的動態收藏還在等好友的遊戲庫（有擁有清單才會去抓）：也顯示「載入中」。
    let friends_loading = matches!(choice, CollectionChoice::One(id)
        if collections.iter().any(|c| &c.id == id
            && c.filter.as_ref().and_then(|f| f.missing_data(known))
                == Some(MissingData::FriendsLoading)));
    if friends_loading && (owned.value().is_some() || owned.is_loading()) {
        return None;
    }
    let owned = owned.value();
    let choice = effective_choice(choice, owned.is_some(), known, collections);
    let mut ids = match (&choice, owned) {
        (CollectionChoice::Library, Some(owned)) => owned.keys().copied().collect(),
        (CollectionChoice::One(id), _) => collections
            .iter()
            .find(|c| &c.id == id)
            .map(|c| match (&c.filter, facts) {
                (None, _) => c.apps.clone(),
                (Some(_), Some(g)) => c.dynamic_members(g, known).unwrap_or_default(),
                (Some(_), None) => Vec::new(),
            })
            .unwrap_or_default(),
        _ => return Some(union_apps(collections, facts, known)),
    };
    if !matches!(&choice, CollectionChoice::One(id) if id == "hidden") {
        remove_hidden(&mut ids, collections);
    }
    ids.sort_unstable();
    ids.dedup();
    Some(ids)
}

/// 把不分帳號的讀取結果放進 slot；回傳（可用的資料是否有變, 要顯示的錯誤）。
/// 讀到過就沿用上次的資料並註明；從沒讀到過則沒有資料（相關條件無法計算）。
/// 檔案不存在（沒裝或還沒產生）且沒有舊資料時是 Unavailable，不另外提示。
fn take_global<T: PartialEq>(
    slot: &mut Source<T>,
    result: Result<T, crate::steam::SteamError>,
) -> (bool, Option<String>) {
    let missing = matches!(&result, Err(crate::steam::SteamError::Io(_, e))
        if e.kind() == std::io::ErrorKind::NotFound);
    if missing && slot.value().is_none() {
        *slot = Source::Unavailable(Reason::NotFound);
        return (false, None);
    }
    let (changed, err) = take_result(slot, result);
    (changed, err.filter(|_| !missing))
}

impl App {
    /// 清掉目前帳號的資料，請背景讀收藏與遊玩資料（唯讀）；有 key 就要擁有的遊戲。
    /// 讀完由 apply_load 重建清單，讀取期間表格顯示「載入中」。
    pub(super) fn load_account(&mut self) {
        self.collections = Source::NotLoaded;
        self.local = Source::NotLoaded;
        self.achievements = Source::NotLoaded;
        self.owned = Source::NotLoaded;
        self.wishlist = Source::NotLoaded;
        self.load_gen += 1;
        let target = self
            .loader
            .as_ref()
            .zip(self.current_account().map(|a| a.account_id));
        if let Some((loader, account_id)) = target {
            loader.load(self.load_gen, account_id, LoadKind::Initial);
            self.collections.start_loading();
            self.local.start_loading();
            self.achievements.start_loading();
            self.request_owned();
            self.request_wishlist();
        } else {
            let reason = match self.loader {
                Some(_) => Reason::NoAccount,
                None => Reason::NoSteam,
            };
            self.collections = Source::Unavailable(reason);
            self.local = Source::Unavailable(reason);
            self.achievements = Source::Unavailable(reason);
            self.wishlist = Source::Unavailable(reason);
            self.fix_choice();
        }
        self.load_api_achievements();
        self.request_achievements(false);
        self.load_notes();
        self.rebuild_all(true);
    }

    /// 套用背景讀完的收藏與遊玩資料；切換帳號前送出的舊結果直接丟掉。
    /// 重讀時資料沒變就不重建清單。
    pub(super) fn apply_load(&mut self, load: LocalLoad) {
        // appinfo 與安裝資料不分帳號；appinfo 背景只在檔案有變時送一次，舊帳號的結果也要收下。
        let (meta_changed, meta_err) = match load.app_meta {
            Some(r) => {
                if let Ok(l) = &r {
                    if l.skipped > 0 {
                        self.push_error(t!("steam_files.appinfo_skipped", count = l.skipped));
                    }
                    if l.unread_shards > 0 {
                        let count = l.unread_shards;
                        self.push_error(t!("steam_files.appinfo_shards_unread", count = count));
                    }
                }
                // Unlike other files, no appinfo data at all is worth saying: without it the
                // tags, the last update and many dynamic collections are silently empty. The
                // loader sends this result again only when the files change.
                let missing = matches!(&r, Err(crate::steam::SteamError::Io(_, e))
                    if e.kind() == std::io::ErrorKind::NotFound)
                    && self.app_meta.value().is_none();
                let (changed, err) = take_global(&mut self.app_meta, r.map(|l| l.map));
                (
                    changed,
                    err.or_else(|| missing.then(|| t!("steam_files.appinfo_missing"))),
                )
            }
            None => (false, None),
        };
        // 同一個檔案沒變、又是同樣的錯誤：使用者可能已經關掉提示，不再提示一次。
        let [cols_repeated, local_repeated, inst_repeated] = load.repeated;
        let (inst_changed, inst_err) = take_global(&mut self.installed, load.installed);
        for e in [meta_err, inst_err.filter(|_| !inst_repeated)]
            .into_iter()
            .flatten()
        {
            self.push_error(e);
        }
        let global_changed = meta_changed || inst_changed;
        if load.generation != self.load_gen {
            if global_changed {
                self.rebuild_all(true);
            }
            return;
        }
        // 重讀失敗沿用上次的資料（Failed 帶著它）。
        let (cols_changed, cols_err) = take_result(&mut self.collections, load.collections);
        let local_read = load.local.is_ok();
        let (local_changed, local_err) = take_result(&mut self.local, load.local);
        // 讀取失敗時手上是以前的資料，不能記成今天讀到的。
        if local_read {
            self.record_play(PlaySource::Local);
        }
        // 成就：None 表示統計檔沒變，沿用。
        let (ach_changed, ach_err) = match load.achievements {
            Some(r) => {
                let result = r.map(|l| self.keep_unreadable(l));
                take_result(&mut self.achievements, result)
            }
            None => (false, None),
        };
        for e in [
            cols_err.filter(|_| !cols_repeated),
            local_err.filter(|_| !local_repeated),
            ach_err,
        ]
        .into_iter()
        .flatten()
        {
            self.push_error(e);
        }
        if load.kind == LoadKind::Initial
            || cols_changed
            || local_changed
            || ach_changed
            || global_changed
        {
            self.fix_choice();
            // 收藏可能多了新的好友條件。
            self.request_friends(false);
            self.rebuild_all(true);
            self.request_achievements(false);
        }
    }

    /// 統計檔讀不到的遊戲補上舊值（有的話）並提示；回傳要採用的成就資料。
    fn keep_unreadable(&mut self, load: AchievementLoad) -> AchievementMap {
        let AchievementLoad {
            mut map,
            unreadable,
            repeated,
        } = load;
        if unreadable.is_empty() {
            return map;
        }
        let mut kept = false;
        for appid in &unreadable {
            if let Some(old) = self.achievements.value().and_then(|m| m.get(appid)) {
                map.insert(*appid, *old);
                kept = true;
            }
        }
        if repeated {
            return map;
        }
        let count = unreadable.len();
        self.push_error(if kept {
            t!("achievements.unreadable_kept", count = count)
        } else {
            t!("achievements.unreadable", count = count)
        });
        map
    }

    /// 有沒有 API key；認證管理員讀不到（或還沒讀）時為 None，不知道。
    fn has_key(&self) -> Option<bool> {
        match &self.key {
            Source::Ready(_) => Some(true),
            Source::Unavailable(_) => Some(false),
            Source::NotLoaded | Source::Loading { .. } | Source::Failed { .. } => None,
        }
    }

    /// 這個選擇只是因為沒有 API key 才無效（有 key 就有效）。
    pub(super) fn only_lacks_key(&self, choice: &CollectionChoice) -> bool {
        let fallback =
            |has_key| fallback_choice(choice, has_key, self.collections.value().map(Vec::as_slice));
        fallback(self.has_key()).is_some() && fallback(Some(true)).is_none()
    }

    /// 這個選擇確定不能用。
    pub(super) fn is_unusable(&self, choice: &CollectionChoice) -> bool {
        let collections = self.collections.value().map(Vec::as_slice);
        fallback_choice(choice, self.has_key(), collections).is_some()
    }

    /// 選擇已不存在（收藏被刪、key 被移除）時退回「所有收藏」；回傳選擇是否有變。
    /// 收藏或 key 暫時讀不到時不改寫，下次讀到再判斷。
    pub(super) fn fix_choice(&mut self) -> bool {
        let fallback = fallback_choice(
            &self.settings.collection,
            self.has_key(),
            self.collections.value().map(Vec::as_slice),
        );
        let changed = fallback.is_some();
        if let Some(choice) = fallback {
            self.settings.collection = choice;
            self.mark_dirty();
        }
        changed
    }

    /// 擁有清單上每個遊戲給動態收藏條件看的資料；還沒取得擁有清單時為 None。
    fn game_facts(&self) -> Option<Vec<GameFacts<'_>>> {
        let owned = self.owned.value()?;
        Some(
            owned
                .values()
                .map(|o| {
                    let local = self.local.value().and_then(|m| m.get(&o.appid));
                    let (playtime_min, last_played) = newest_play(Some(o), local);
                    GameFacts {
                        appid: o.appid,
                        name: &o.name,
                        // 時數為 0 時，Steam 把最後遊玩時間也當成沒有（裝過但沒玩過的遊戲）。
                        played: playtime_min > 0 && last_played.is_some(),
                        installed: self.installed.value().is_some_and(|s| s.contains(&o.appid)),
                        meta: self.app_meta.value().and_then(|m| m.get(&o.appid)),
                    }
                })
                .collect(),
        )
    }

    /// 動態收藏條件需要的資料是否已取得。
    pub(super) fn known(&self) -> Known<'_> {
        Known {
            appinfo: self.app_meta.value().is_some(),
            installed: self.installed.value().is_some(),
            friends: &self.friends,
        }
    }

    /// 目前選擇的 appid；None 表示還在載入。
    pub(super) fn visible_appids(&self) -> Option<Vec<u32>> {
        if let Some(ids) = self.wishlist_ids() {
            return ids;
        }
        let facts = self.game_facts();
        choose_ids(
            &self.settings.collection,
            self.cols(),
            &self.owned,
            facts.as_deref(),
            self.known(),
            self.local_loading(),
        )
    }

    /// 送出抓取後呼叫：所選的清單變成要等新資料時改顯示「載入中」，不留著退回時顯示的清單，
    /// 免得選單寫的和表格不是同一份。
    pub(super) fn show_loading_if_waiting(&mut self) {
        if self.visible_appids().is_none() {
            self.rebuild_all(false);
        }
    }

    /// 一列的資料與分數（分數依目前的權重，在建列當下算好）。
    pub(super) fn build_row(&self, appid: u32, now: i64) -> (GameRow, Pending) {
        let (mut row, mut pending) = self.build_row_data(appid, now);
        self.fill_wishlist(&mut row, &mut pending, now);
        if self.jobs.is_none() {
            // Without a worker nothing more arrives: what is missing is "no data", not pending.
            pending = Pending::default();
        }
        let recent = self
            .play_log()
            .and_then(|log| log.recent(appid, local_day(now)));
        row.recent_min = recent.map(|r| r.minutes);
        row.recent_earlier = recent.is_some_and(|r| r.earlier);
        row.score = score(&row, &self.settings.score, now);
        (row, pending)
    }

    /// 目前帳號的遊玩紀錄。
    pub(super) fn play_log(&self) -> Option<&PlayLog> {
        self.history.play(self.current_account()?.account_id)
    }

    /// 記下剛從 source 讀到的累計遊玩時數（有變的才寫入）。
    pub(super) fn record_play(&mut self, source: PlaySource) {
        let Some(account) = self.current_account().map(|a| a.account_id) else {
            return;
        };
        let today = local_day(now_secs());
        let total = |appid, minutes, last_played: Option<i64>| Total {
            appid,
            minutes,
            last_played: last_played.map(local_day),
        };
        let totals: Vec<Total> = match source {
            PlaySource::Local => self.local.value().map_or_else(Vec::new, |m| {
                m.iter()
                    .map(|(id, p)| total(*id, p.playtime_min, p.last_played))
                    .collect()
            }),
            PlaySource::Owned => self.owned.value().map_or_else(Vec::new, |m| {
                m.values()
                    .map(|g| total(g.appid, g.playtime_min, g.last_played))
                    .collect()
            }),
        };
        self.history.record_play(account, source, totals, today);
    }

    /// 權重改了：重算所有列的分數，再重新排序。
    pub(super) fn rescore(&mut self) {
        let now = now_secs();
        for r in &mut self.rows {
            r.score = score(r, &self.settings.score, now);
        }
        self.resort();
    }

    /// 依目前的排序設定重排。
    pub(super) fn resort(&mut self) {
        sort_rows(&mut self.rows, &self.settings.sort);
        self.touch(true);
    }

    fn build_row_data(&self, appid: u32, now: i64) -> (GameRow, Pending) {
        let play = self.local.value().and_then(|m| m.get(&appid));
        let owned = self.owned.value().and_then(|m| m.get(&appid));
        let (playtime_min, last_played) = newest_play(owned, play);
        let last_update = app_updated(self.app_meta.value(), appid);
        let achievements = self
            .achievements
            .value()
            .and_then(|m| m.get(&appid))
            .or_else(|| self.api_achievements.get(&appid))
            .copied();
        let note = self.note_of(appid);
        let meta_tags = self
            .app_meta
            .value()
            .and_then(|m| m.get(&appid))
            .map(|m| m.store_tags.as_slice());
        match &self.cache {
            Some(c) => {
                let row = row_from_cache(c, appid, lang(), play, owned);
                let tags = row_tags(meta_tags, &row.tags, &self.tag_names);
                let mut pending = pending_of(c, appid, lang(), now);
                // 標籤還沒有，而商店資料（GetItems，也帶標籤）還沒抓到：之後可能會有。
                pending.tags = tags.is_empty() && pending.details;
                (
                    GameRow {
                        last_update,
                        tags,
                        achievements,
                        note,
                        ..row
                    },
                    pending,
                )
            }
            // 連暫時快取都開不了：只顯示本機資料與遊玩紀錄。
            None => (
                GameRow {
                    appid,
                    name: placeholder_name(appid),
                    kind: None,
                    tags: row_tags(meta_tags, &[], &self.tag_names),
                    review: None,
                    last_update,
                    release_date: None,
                    release_ts: None,
                    playtime_min,
                    last_played,
                    achievements,
                    note,
                    price_wanted: false,
                    price: None,
                    wishlist_added: None,
                    recent_min: None,
                    recent_earlier: false,
                    price_trend: None,
                    score: None,
                },
                Pending::default(),
            ),
        }
    }

    /// 重建整份清單；refresh 為 true 時請 worker 補齊這些 appid。
    pub(super) fn rebuild_all(&mut self, refresh: bool) {
        let ids = self.visible_appids();
        self.loading = ids.is_none();
        let ids = ids.unwrap_or_default();
        let now = now_secs();
        let (rows, pending): (Vec<_>, HashMap<_, _>) = ids
            .iter()
            .map(|&id| {
                let (row, p) = self.build_row(id, now);
                (row, (id, p))
            })
            .unzip();
        self.rows = rows;
        self.pending = pending;
        self.record_prices();
        sort_rows(&mut self.rows, &self.settings.sort);
        self.update_tags();
        self.touch(true);
        if refresh {
            // 價格的 appid 先送：worker 處理這批時才知道哪些要抓價格。
            self.send_prices();
        }
        if refresh && !ids.is_empty() {
            self.send(Job::Refresh(lang(), ids));
        }
    }

    /// 只重建有更新的列，再重新排序一次（handle_events 已把同一幀的事件合併成一批）。
    /// 標籤清單只在有列的標籤變了才重算：第一次載入時標籤多半來自 appinfo、不會變，
    /// 每批都重算會讓 5,000 款的清單每幀多花幾 ms。
    pub(super) fn update_rows(&mut self, ids: &HashSet<u32>) {
        let now = now_secs();
        let mut changed = false;
        let mut tags_changed = false;
        for i in 0..self.rows.len() {
            let appid = self.rows[i].appid;
            if ids.contains(&appid) {
                let (row, p) = self.build_row(appid, now);
                tags_changed |= row.tags != self.rows[i].tags;
                self.rows[i] = row;
                self.pending.insert(appid, p);
                changed = true;
            }
        }
        if changed {
            self.record_prices();
            self.resort();
        }
        if tags_changed {
            self.update_tags();
        }
    }

    pub(super) fn update_tags(&mut self) {
        self.all_tags = unique_tags(&self.rows);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::{add_collection, app, col as test_col, friend_col, refreshed};
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::steam::SteamError;
    use crate::steam::appinfo::AppMeta;

    #[test]
    fn tags_prefer_appinfo_then_store_items() {
        let names = TagNames::new(&[(19, "動作".into()), (492, "獨立".into())], &[]);
        let store = [Tag {
            id: 492,
            name: String::new(),
        }];
        let ids = |t: Vec<Tag>| t.into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(row_tags(Some(&[19, 492]), &store, &names)), [19, 492]);
        assert_eq!(
            ids(row_tags(Some(&[]), &store, &names)),
            [492],
            "appinfo 沒標籤"
        );
        assert_eq!(
            ids(row_tags(None, &store, &names)),
            [492],
            "appinfo 沒這一款"
        );
        assert!(row_tags(None, &[], &names).is_empty());
        assert_eq!(row_tags(Some(&[19]), &[], &names)[0].name, "動作");
    }

    #[test]
    fn unique_tags_sorted_by_name_once_per_id() {
        let tag = |id, name: &str| Tag {
            id,
            name: name.into(),
        };
        let row = |appid, tags: Vec<Tag>| GameRow {
            appid,
            name: placeholder_name(appid),
            kind: None,
            tags,
            review: None,
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            score: None,
            note: Default::default(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            price_trend: None,
        };
        let rows = [
            row(1, vec![tag(19, "動作"), tag(492, "獨立")]),
            row(2, vec![tag(492, "獨立"), tag(7, "冒險")]),
            row(3, Vec::new()),
        ];
        assert_eq!(
            unique_tags(&rows),
            [tag(7, "冒險"), tag(19, "動作"), tag(492, "獨立")]
        );
        assert!(unique_tags(&[]).is_empty());
    }

    #[test]
    fn update_rows_keeps_tag_list_in_sync() {
        let (mut app, _jobs, _events) = app();
        app.rebuild_all(false);
        let tag_ids = |app: &App| app.all_tags.iter().map(|t| t.id).collect::<Vec<_>>();
        assert!(tag_ids(&app).is_empty());
        let meta = |tags: &[u32]| AppMeta {
            store_tags: tags.to_vec(),
            ..AppMeta::default()
        };
        app.app_meta = Source::Ready([(1, meta(&[19, 492]))].into());
        app.update_rows(&HashSet::from([1]));
        assert_eq!(tag_ids(&app), [19, 492], "名稱都是替代文字，依 ID 排");
        app.update_rows(&HashSet::from([2]));
        assert_eq!(tag_ids(&app), [19, 492], "標籤沒變");
        app.app_meta = Source::Ready([(1, meta(&[]))].into());
        app.update_rows(&HashSet::from([1]));
        assert!(tag_ids(&app).is_empty(), "標籤沒了");
    }

    #[test]
    fn last_update_comes_from_appinfo() {
        let meta: AppMetaMap = [
            (
                1,
                AppMeta {
                    updated: Some(1_700_000_000),
                    ..AppMeta::default()
                },
            ),
            (2, AppMeta::default()),
        ]
        .into();
        assert_eq!(app_updated(Some(&meta), 1), Some(1_700_000_000));
        assert_eq!(app_updated(Some(&meta), 2), None, "appinfo 沒有更新時間");
        assert_eq!(app_updated(Some(&meta), 3), None, "appinfo 沒有這一款");
        assert_eq!(app_updated(None, 1), None, "appinfo 還沒讀到");
    }

    fn col(id: &str, apps: &[u32]) -> Collection {
        Collection {
            id: id.into(),
            name: id.into(),
            apps: apps.to_vec(),
            removed: Vec::new(),
            filter: None,
        }
    }

    fn io_err() -> crate::steam::SteamError {
        crate::steam::SteamError::Io("x.json".into(), std::io::Error::other("被鎖住"))
    }

    #[test]
    fn reload_failure_keeps_previous_data_and_says_so() {
        with_lang(Lang::ZhTw, || {
            let mut cols = Source::Ready(vec![col("uc-a", &[1])]);
            let (changed, msg) = take_result(&mut cols, Err(io_err()));
            assert!(!changed);
            assert_eq!(
                cols.value(),
                Some(&vec![col("uc-a", &[1])]),
                "沿用上次的資料"
            );
            assert!(cols.error().is_some(), "仍記下失敗");
            assert!(msg.unwrap().ends_with("（沿用上次的資料）"));

            // 切換帳號後還沒讀到過：讀不到就沒有資料。
            let mut fresh = Source::<Vec<Collection>>::Loading { last: None };
            let (changed, msg) = take_result(&mut fresh, Err(io_err()));
            assert!(!changed && fresh.value().is_none());
            assert!(!msg.unwrap().contains("沿用"));
        });
    }

    #[test]
    fn reload_reports_whether_data_changed() {
        let mut cols = Source::Ready(vec![col("uc-a", &[1])]);
        let same = Ok(vec![col("uc-a", &[1])]);
        assert_eq!(take_result(&mut cols, same), (false, None));
        let new = Ok(vec![col("uc-a", &[1, 2])]);
        assert_eq!(take_result(&mut cols, new), (true, None));
        assert_eq!(cols, Source::Ready(vec![col("uc-a", &[1, 2])]));
    }

    #[test]
    fn nothing_shown_while_local_files_load() {
        let cols = [col("uc-a", &[2, 1]), col("uc-b", &[2, 3])];
        let all = CollectionChoice::AllCollections;
        assert_eq!(
            choose_ids(&all, &cols, &Source::NotLoaded, None, Known::ALL, true),
            None
        );
        assert_eq!(
            choose_ids(&all, &cols, &Source::NotLoaded, None, Known::ALL, false),
            Some(vec![1, 2, 3])
        );
        let one = CollectionChoice::One("uc-b".into());
        assert_eq!(
            choose_ids(&one, &cols, &Source::NotLoaded, None, Known::ALL, true),
            None
        );
        assert_eq!(
            choose_ids(&one, &cols, &Source::NotLoaded, None, Known::ALL, false),
            Some(vec![2, 3])
        );
    }

    #[test]
    fn library_waiting_for_owned_list_shows_loading() {
        let cols = [col("uc-a", &[1])];
        let lib = CollectionChoice::Library;
        assert_eq!(
            choose_ids(
                &lib,
                &cols,
                &Source::Loading { last: None },
                None,
                Known::ALL,
                false
            ),
            None,
            "等擁有清單"
        );
        // 取得失敗（不再等待）：先顯示所有收藏。
        assert_eq!(
            choose_ids(&lib, &cols, &Source::failed("x"), None, Known::ALL, false),
            Some(vec![1])
        );
        let owned: HashMap<u32, OwnedGame> = [(
            5,
            OwnedGame {
                appid: 5,
                name: "G".into(),
                playtime_min: 0,
                last_played: None,
            },
        )]
        .into();
        assert_eq!(
            choose_ids(
                &lib,
                &cols,
                &Source::Loading {
                    last: Some(owned.clone())
                },
                None,
                Known::ALL,
                false
            ),
            Some(vec![5])
        );
    }

    #[test]
    fn dynamic_collection_waits_for_owned_list() {
        let mut dynamic = col("uc-d", &[]);
        dynamic.filter = Some(crate::steam::collections::DynamicFilter::default());
        let cols = [col("uc-a", &[1]), dynamic];
        let d = CollectionChoice::One("uc-d".into());
        assert_eq!(
            choose_ids(
                &d,
                &cols,
                &Source::Loading { last: None },
                None,
                Known::ALL,
                false
            ),
            None,
            "等擁有清單時顯示載入中"
        );
        // 取得失敗（不再等待）：先顯示所有收藏。
        assert_eq!(
            choose_ids(&d, &cols, &Source::failed("x"), None, Known::ALL, false),
            Some(vec![1])
        );
    }

    #[test]
    fn tag_dynamic_collection_needs_app_tags() {
        let spec = serde_json::json!({
            "nFormatVersion": 2,
            "filterGroups": [
                {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []},
                {"rgOptions": [19], "bAcceptUnion": true}
            ]
        });
        let mut dynamic = col("uc-g", &[]);
        dynamic.filter = Some(crate::steam::collections::parse_filter_spec(&spec));
        let cols = [col("uc-a", &[1]), dynamic];
        let g = CollectionChoice::One("uc-g".into());
        let owned: HashMap<u32, OwnedGame> = [5, 6]
            .map(|appid| {
                (
                    appid,
                    OwnedGame {
                        appid,
                        name: "G".into(),
                        playtime_min: 0,
                        last_played: None,
                    },
                )
            })
            .into();
        let tagged = AppMeta {
            store_tags: vec![19],
            ..AppMeta::default()
        };
        let facts = [
            GameFacts {
                appid: 5,
                name: "G",
                played: false,
                installed: false,
                meta: Some(&tagged),
            },
            GameFacts {
                appid: 6,
                name: "G",
                played: false,
                installed: false,
                meta: None,
            },
        ];
        assert_eq!(
            choose_ids(
                &g,
                &cols,
                &Source::Ready(owned.clone()),
                Some(&facts),
                Known::ALL,
                false
            ),
            Some(vec![5])
        );
        // 沒有 appinfo 的標籤資料：不算（不當成沒有遊戲符合），先顯示所有收藏。
        assert_eq!(
            choose_ids(
                &g,
                &cols,
                &Source::Ready(owned.clone()),
                Some(&facts),
                Known::default(),
                false
            ),
            Some(vec![1])
        );
    }

    /// 兩個來源合併後時數大於 0、而且有最後遊玩時間，才算玩過。
    #[test]
    fn played_needs_playtime_and_last_played_from_either_source() {
        use crate::steam::localconfig::LocalPlay;
        let (mut app, _jobs, _events) = app();
        let time = Some(1_700_000_000);
        // （擁有清單, 本機）的（時數, 最後遊玩時間）；本機為 None 表示沒有紀錄。
        for (owned, local, want) in [
            ((0, time), None, false),
            ((60, None), None, false),
            ((60, time), None, true),
            ((0, None), Some((0, time)), false),
            ((0, None), Some((5, time)), true),
            ((0, time), Some((5, None)), true),
        ] {
            let game = OwnedGame {
                appid: 10,
                name: "G".into(),
                playtime_min: owned.0,
                last_played: owned.1,
            };
            app.owned = Source::Ready([(10, game)].into());
            let play = local.map(|(playtime_min, last_played)| LocalPlay {
                playtime_min,
                last_played,
            });
            app.local = Source::Ready(play.map(|p| (10, p)).into_iter().collect());
            let facts = app.game_facts().unwrap();
            assert_eq!(facts[0].played, want, "{owned:?} {local:?}");
        }
    }

    #[test]
    fn friend_dynamic_collection_waits_for_friend_libraries() {
        use crate::steam::collections::{FriendLibraries, FriendLibrary};
        // 自編的好友 accountid（不是真實帳號）。
        let spec = serde_json::json!({
            "nFormatVersion": 2,
            "filterGroups": [
                {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": []},
                {"rgOptions": []}, {"rgOptions": []}, {"rgOptions": [111], "bAcceptUnion": true}
            ]
        });
        let mut dynamic = col("uc-f", &[]);
        dynamic.filter = Some(crate::steam::collections::parse_filter_spec(&spec));
        let cols = [col("uc-a", &[1]), dynamic];
        let f = CollectionChoice::One("uc-f".into());
        let owned: HashMap<u32, OwnedGame> = [5, 6]
            .map(|appid| {
                (
                    appid,
                    OwnedGame {
                        appid,
                        name: "G".into(),
                        playtime_min: 0,
                        last_played: None,
                    },
                )
            })
            .into();
        let facts = [5, 6].map(|appid| GameFacts {
            appid,
            name: "G",
            played: false,
            installed: false,
            meta: None,
        });
        let pick = |friends: &FriendLibraries| {
            let known = Known {
                friends,
                ..Known::ALL
            };
            choose_ids(
                &f,
                &cols,
                &Source::Ready(owned.clone()),
                Some(&facts),
                known,
                false,
            )
        };
        assert_eq!(pick(&FriendLibraries::new()), None, "抓取中顯示載入中");
        let owns: FriendLibraries =
            [(111, Source::Ready(FriendLibrary::Owned([6, 9].into())))].into();
        assert_eq!(pick(&owns), Some(vec![6]));
        // 好友的遊戲庫未公開：不計算，先顯示所有收藏（不當成沒有遊戲符合）。
        let private: FriendLibraries = [(111, Source::Ready(FriendLibrary::Private))].into();
        assert_eq!(pick(&private), Some(vec![1]));
    }

    /// 擁有清單取得失敗時不會去抓好友的遊戲庫，不能一直顯示「載入中」。
    #[test]
    fn friend_collection_is_not_loading_when_owned_list_failed() {
        let (mut app, _jobs, _events) = app();
        add_collection(&mut app, friend_col("uc-f"));
        app.settings.collection = CollectionChoice::One("uc-f".into());
        app.owned = Source::failed("HTTP 錯誤：500");
        app.rebuild_all(true);
        assert!(!app.loading);
        assert_eq!(shown(&app), [1, 2], "先顯示所有收藏");
    }

    /// 讀完本機檔案才知道哪些遊戲缺成就，這時要請 worker 去查。
    #[test]
    fn local_load_requests_missing_achievements() {
        let (mut app, jobs, _events) = app();
        let game = OwnedGame {
            appid: 1,
            name: String::new(),
            playtime_min: 60,
            last_played: None,
        };
        app.owned = Source::Ready([(1, game)].into());
        let mut l = load(app.load_gen, LoadKind::Initial, Ok(Vec::new()));
        l.achievements = Some(Ok(AchievementLoad::default()));
        app.apply_load(l);
        let asked: Vec<_> = jobs
            .try_iter()
            .filter_map(|j| match j {
                Job::Achievements { appids, .. } => Some(appids),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [vec![1]]);
    }

    #[test]
    fn hidden_apps_are_shown_only_in_hidden() {
        let cols = [col("hidden", &[2]), col("uc-a", &[1, 2, 3])];
        let game = |appid| OwnedGame {
            appid,
            name: "G".into(),
            playtime_min: 0,
            last_played: None,
        };
        let owned = Source::Ready([1, 2, 3, 4].map(|id| (id, game(id))).into());
        let pick = |choice| choose_ids(&choice, &cols, &owned, None, Known::ALL, false).unwrap();
        assert_eq!(pick(CollectionChoice::One("uc-a".into())), [1, 3]);
        assert_eq!(pick(CollectionChoice::AllCollections), [1, 3]);
        assert_eq!(pick(CollectionChoice::Library), [1, 3, 4]);
        assert_eq!(pick(CollectionChoice::One("hidden".into())), [2]);
    }

    #[test]
    fn global_data_keeps_previous_on_failure() {
        with_lang(Lang::ZhTw, || {
            let mut slot: Source<HashSet<u32>> = Source::Loading { last: None };
            let missing = || {
                crate::steam::SteamError::Io(
                    "x".into(),
                    std::io::Error::from(std::io::ErrorKind::NotFound),
                )
            };
            assert_eq!(
                take_global(&mut slot, Err(missing())),
                (false, None),
                "檔案不存在不提示"
            );
            assert_eq!(slot, Source::Unavailable(Reason::NotFound));
            let (changed, _) = take_global(&mut slot, Ok(HashSet::from([1])));
            assert!(changed);
            let (changed, msg) = take_global(&mut slot, Err(io_err()));
            assert!(!changed && msg.unwrap().ends_with("（沿用上次的資料）"));
            assert_eq!(slot.value(), Some(&HashSet::from([1])));
            // 讀到過之後檔案不見：沿用，不提示。
            assert_eq!(take_global(&mut slot, Err(missing())), (false, None));
            assert_eq!(slot.value(), Some(&HashSet::from([1])));
        });
    }

    #[test]
    fn fallback_only_when_choice_became_invalid() {
        let cols = [col("uc-a", &[1])];
        let cols = Some(&cols[..]);
        let lib = CollectionChoice::Library;
        let all = CollectionChoice::AllCollections;
        assert_eq!(fallback_choice(&lib, Some(false), cols), Some(all.clone()));
        assert_eq!(fallback_choice(&lib, Some(true), cols), None);
        assert_eq!(
            fallback_choice(&all, Some(false), cols),
            None,
            "沒變就不必重抓"
        );
        let gone = CollectionChoice::One("uc-x".into());
        assert_eq!(fallback_choice(&gone, Some(true), cols), Some(all.clone()));
        let ok = CollectionChoice::One("uc-a".into());
        assert_eq!(fallback_choice(&ok, Some(false), cols), None);
    }

    #[test]
    fn fallback_keeps_choice_while_data_is_unknown() {
        let lib = CollectionChoice::Library;
        let gone = CollectionChoice::One("uc-x".into());
        let cols = [col("uc-a", &[1])];
        assert_eq!(fallback_choice(&lib, None, Some(&cols)), None, "key 讀不到");
        assert_eq!(fallback_choice(&gone, Some(true), None), None, "收藏讀不到");
        assert_eq!(
            fallback_choice(&gone, None, Some(&cols)),
            Some(CollectionChoice::AllCollections),
            "key 讀不到，但收藏確實不存在"
        );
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

    fn shown(app: &App) -> Vec<u32> {
        app.rows.iter().map(|r| r.appid).collect()
    }

    #[test]
    fn initial_read_failure_keeps_chosen_collection() {
        let (mut app, jobs, _events) = app();
        let g = app.load_gen;
        app.settings.collection = CollectionChoice::One("uc-a".into());
        app.collections = Source::Loading { last: None };
        app.apply_load(load(g, LoadKind::Initial, Err(io_err())));
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-a".into())
        );
        assert!(app.settings_dirty.is_none(), "不存檔");
        assert!(
            !app.loading && shown(&app).is_empty(),
            "暫時顯示所有收藏（空的）"
        );
        app.apply_load(load(
            g,
            LoadKind::Reload,
            Ok(vec![
                test_col("uc-a", &[1, 2], false),
                test_col("uc-b", &[3], false),
            ]),
        ));
        assert_eq!(
            app.settings.collection,
            CollectionChoice::One("uc-a".into())
        );
        assert_eq!(shown(&app), [1, 2], "讀到後顯示所選的收藏");
        assert_eq!(refreshed(&jobs).last(), Some(&vec![1, 2]));
    }

    #[test]
    fn collection_really_gone_after_successful_read_is_replaced() {
        let (mut app, _jobs, _events) = app();
        let g = app.load_gen;
        app.settings.collection = CollectionChoice::One("uc-x".into());
        app.apply_load(load(
            g,
            LoadKind::Reload,
            Ok(vec![test_col("uc-a", &[1], false)]),
        ));
        assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
    }

    #[test]
    fn stale_generation_is_dropped() {
        let (mut app, jobs, _events) = app();
        let before = app.collections.clone();
        let mut old = load(
            app.load_gen - 1,
            LoadKind::Initial,
            Ok(vec![test_col("uc-z", &[9], false)]),
        );
        app.apply_load(old);
        assert_eq!(app.collections, before, "切換帳號前的結果不收");
        assert!(refreshed(&jobs).is_empty());

        // 不分帳號的安裝資料照收，並重建清單。
        old = load(app.load_gen - 1, LoadKind::Initial, Err(io_err()));
        old.installed = Ok(HashSet::from([1]));
        app.apply_load(old);
        assert_eq!(app.installed.value(), Some(&HashSet::from([1])));
        assert_eq!(app.collections, before);
        assert_eq!(refreshed(&jobs), [vec![1, 2]]);
    }

    #[test]
    fn unchanged_reload_does_not_rebuild() {
        let (mut app, jobs, _events) = app();
        let g = app.load_gen;
        let same = app.cols().to_vec();
        app.apply_load(load(g, LoadKind::Reload, Ok(same)));
        assert!(refreshed(&jobs).is_empty(), "資料沒變不重抓");
        app.apply_load(load(
            g,
            LoadKind::Reload,
            Ok(vec![test_col("uc-a", &[1, 2, 3], false)]),
        ));
        assert_eq!(shown(&app), [1, 2, 3]);
        assert_eq!(refreshed(&jobs), [vec![1, 2, 3]]);
    }

    /// 關掉的錯誤不因別的檔案變動而再次出現；不是重複的才再提示。
    #[test]
    fn repeated_read_errors_are_shown_once() {
        let (mut app, _jobs, _events) = app();
        let g = app.load_gen;
        for i in 0..3 {
            let mut read = |repeated: bool| {
                let failed = |n: usize| if n == i { Err(io_err()) } else { Ok(()) };
                let mut l = load(g, LoadKind::Reload, failed(0).map(|()| Vec::new()));
                l.local = failed(1).map(|()| HashMap::new());
                l.installed = failed(2).map(|()| HashSet::new());
                l.repeated[i] = repeated;
                app.apply_load(l);
                let lines = app.errors.lines();
                for line in &lines {
                    app.errors.dismiss(line);
                }
                lines.len()
            };
            assert_eq!(
                [false, true, false].map(&mut read),
                [1, 0, 1],
                "第 {i} 個檔案"
            );
        }
    }

    #[test]
    fn new_friend_condition_requests_the_library_once() {
        let (mut app, jobs, _events) = app();
        let g = app.load_gen;
        let mut cols = vec![friend_col("uc-f")];
        for want in [1, 0] {
            app.apply_load(load(g, LoadKind::Reload, Ok(cols.clone())));
            let asked = jobs
                .try_iter()
                .filter(
                    |j| matches!(j, Job::FriendGames { accountids, .. } if accountids == &[111]),
                )
                .count();
            assert_eq!(asked, want);
            cols.push(test_col("uc-a", &[1], false));
        }
    }

    /// A name in another language is shown while the one of this language is on its way, and a
    /// failure in another language does not stop the waiting.
    #[test]
    fn rows_show_another_language_until_the_current_one_arrives() {
        let (mut app, jobs, _events) = app();
        let item = |name: &str| format!(r#"{{"id":1,"success":1,"name":"{name}"}}"#);
        let cache = app.cache.as_ref().unwrap();
        let put = |lang, name: &str| {
            let src = CacheSource::StoreItems(lang);
            cache.put_ok(1, src, &item(name), now_secs()).unwrap();
        };
        put(Lang::ZhTw, "甲");
        cache
            .put_failed(2, CacheSource::StoreItems(Lang::ZhTw), now_secs())
            .unwrap();
        let name = |app: &App| app.rows.iter().find(|r| r.appid == 1).unwrap().name.clone();
        app.rebuild_all(true);
        assert_eq!(name(&app), "甲");
        assert_eq!(app.pending[&1], Pending::default());
        assert!(app.pending[&2].details && app.pending[&2].reviews);
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j, Job::Refresh(Lang::En, ids) if ids == [1, 2]))
        );
        let cache = app.cache.as_ref().unwrap();
        cache
            .put_ok(1, CacheSource::StoreItems(Lang::En), &item("A"), now_secs())
            .unwrap();
        app.update_rows(&HashSet::from([1]));
        assert_eq!(name(&app), "A");
        crate::i18n::with_lang(Lang::ZhTw, || app.rebuild_all(false));
        assert_eq!(name(&app), "甲");
    }

    /// The reverse: Traditional Chinese has no data yet, so English is shown until it arrives.
    #[test]
    fn rows_show_english_until_chinese_arrives() {
        crate::i18n::with_lang(Lang::ZhTw, || {
            let (mut app, jobs, _events) = app();
            let item = |name: &str| format!(r#"{{"id":1,"success":1,"name":"{name}"}}"#);
            let put = |app: &App, lang, name: &str| {
                let src = CacheSource::StoreItems(lang);
                let cache = app.cache.as_ref().unwrap();
                cache.put_ok(1, src, &item(name), now_secs()).unwrap();
            };
            put(&app, Lang::En, "A");
            let name = |app: &App| app.rows.iter().find(|r| r.appid == 1).unwrap().name.clone();
            app.rebuild_all(true);
            assert_eq!(name(&app), "A");
            assert_eq!(app.pending[&1], Pending::default());
            assert!(
                jobs.try_iter()
                    .any(|j| matches!(j, Job::Refresh(Lang::ZhTw, ids) if ids.contains(&1)))
            );
            put(&app, Lang::ZhTw, "甲");
            app.update_rows(&HashSet::from([1]));
            assert_eq!(name(&app), "甲");
        });
    }

    #[test]
    fn update_rows_clears_pending() {
        let (mut app, _jobs, _events) = app();
        app.rebuild_all(false);
        assert!(app.pending[&1].details && app.pending[&1].reviews);
        // 抓過但沒有資料：改顯示「無資料」，不再是「…」。
        let cache = app.cache.as_ref().unwrap();
        cache
            .put_failed(1, CacheSource::StoreItems(Lang::En), now_secs())
            .unwrap();
        app.update_rows(&HashSet::from([1]));
        assert_eq!(app.pending[&1], Pending::default());
        assert!(app.pending[&2].details, "沒更新的列不變");
    }

    #[test]
    fn achievements_fill_rows_and_unchanged_stats_are_kept() {
        use crate::model::Achievements;
        let (mut app, jobs, _events) = app();
        let g = app.load_gen;
        let cols = app.cols().to_vec();
        let a = Achievements {
            unlocked: 3,
            total: 4,
        };
        let mut l = load(g, LoadKind::Reload, Ok(cols.clone()));
        l.achievements = Some(Ok(AchievementLoad {
            map: HashMap::from([(1, a)]),
            ..AchievementLoad::default()
        }));
        app.apply_load(l);
        let row = |app: &App, id| app.rows.iter().find(|r| r.appid == id).unwrap().clone();
        assert_eq!(row(&app, 1).achievements, Some(a));
        assert_eq!(row(&app, 2).achievements, None, "沒有統計檔：無資料");
        assert_eq!(refreshed(&jobs).len(), 1, "成就變了就重建");
        // 統計檔沒變（None）：沿用，不重建。
        app.apply_load(load(g, LoadKind::Reload, Ok(cols.clone())));
        assert_eq!(row(&app, 1).achievements, Some(a));
        assert!(refreshed(&jobs).is_empty());
        // 重讀失敗：沿用上次的資料。
        let mut l = load(g, LoadKind::Reload, Ok(cols));
        l.achievements = Some(Err(io_err()));
        app.apply_load(l);
        assert_eq!(row(&app, 1).achievements, Some(a));
        // 切換帳號：清空。
        app.load_account();
        assert!(app.achievements.value().is_none());
    }

    /// No appinfo data at all (neither the single file nor a shard) is said once; after data
    /// was read, a missing file keeps that data without a word, as for the other Steam files.
    #[test]
    fn missing_appinfo_is_said_until_there_is_data() {
        use crate::steam::SteamError;
        use crate::steam::appinfo::AppMetaLoad;
        for (lang, text) in [
            (
                Lang::En,
                "Steam’s appinfo data was not found (neither appcache\\appinfo.vdf nor the files \
                 in appcache\\appinfo), so there are no tags, last update, features or languages, \
                 and dynamic collections that need them cannot be worked out",
            ),
            (
                Lang::ZhTw,
                "找不到 Steam 的 appinfo 資料（appcache\\appinfo.vdf 與 appcache\\appinfo 裡的檔案都沒有）：\
                 沒有標籤、最近更新、功能與語言資料，要用到它們的動態收藏也算不出來",
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _events) = app();
                let send = |app: &mut App, result: Result<AppMetaLoad, SteamError>| {
                    let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                    l.app_meta = Some(result);
                    app.apply_load(l);
                    let lines = app.errors.lines();
                    app.errors = Default::default();
                    lines
                };
                let missing = || {
                    let e = std::io::Error::from(std::io::ErrorKind::NotFound);
                    Err(SteamError::Io("appinfo.vdf".into(), e))
                };
                assert_eq!(send(&mut app, missing()), [text]);
                assert_eq!(app.app_meta, Source::Unavailable(Reason::NotFound));
                let map = HashMap::from([(1, AppMeta::default())]);
                let found = AppMetaLoad {
                    map,
                    ..AppMetaLoad::default()
                };
                assert!(send(&mut app, Ok(found)).is_empty());
                assert!(
                    send(&mut app, missing()).is_empty(),
                    "the data from before is kept"
                );
                assert_eq!(app.app_meta.value().map(HashMap::len), Some(1));
            });
        }
    }

    /// appinfo 有幾款看不懂時照用其他款，並提示款數。
    #[test]
    fn skipped_appinfo_entries_are_reported() {
        with_lang(Lang::ZhTw, || {
            use crate::steam::appinfo::AppMetaLoad;
            let (mut app, _jobs, _events) = app();
            let mut send = |skipped| {
                let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                l.app_meta = Some(Ok(AppMetaLoad {
                    map: HashMap::from([(1, AppMeta::default())]),
                    skipped,
                    unread_shards: 0,
                }));
                app.apply_load(l);
                assert_eq!(app.app_meta.value().unwrap().len(), 1);
                app.errors.lines()
            };
            assert!(send(0).is_empty());
            let errors = send(3);
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("3 款"), "{errors:?}");
        });
    }

    /// 統計檔讀不到的遊戲沿用舊值並提示；其他遊戲照用新結果。
    #[test]
    fn unreadable_achievements_keep_old_values() {
        with_lang(Lang::ZhTw, || {
            use crate::model::Achievements;
            let (mut app, _jobs, _events) = app();
            let g = app.load_gen;
            let cols = app.cols().to_vec();
            let a = |unlocked| Achievements { unlocked, total: 4 };
            let mut send = |map: &[(u32, Achievements)], unreadable: &[u32]| {
                let mut l = load(g, LoadKind::Reload, Ok(cols.clone()));
                l.achievements = Some(Ok(AchievementLoad {
                    map: map.iter().copied().collect(),
                    unreadable: unreadable.to_vec(),
                    repeated: false,
                }));
                app.apply_load(l);
                let cell = |id| {
                    let row = app.rows.iter().find(|r| r.appid == id).unwrap();
                    row.achievements
                };
                (cell(1), cell(2), app.errors.lines())
            };
            send(&[(1, a(1)), (2, a(1))], &[]);
            // 1 讀不到：沿用舊值並提示；2 用新值。
            let (one, two, errors) = send(&[(2, a(3))], &[1]);
            assert_eq!((one, two), (Some(a(1)), Some(a(3))));
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("1 款") && errors[0].contains("沿用上次的資料"));
            // 檔案真的不在了（沒有列為讀不到）：變成無資料。
            let (one, _, _) = send(&[(2, a(3))], &[]);
            assert_eq!(one, None);
            // 沒有舊值可沿用：無資料，但仍要提示。
            let (one, _, errors) = send(&[(2, a(3))], &[1]);
            assert_eq!(one, None);
            let last = errors.last().unwrap();
            assert!(
                last.contains("重新抓取") && !last.contains("沿用"),
                "{last}"
            );
        });
    }

    /// 關掉的提示不因別款的統計檔有變而再次出現，但仍沿用舊值。
    #[test]
    fn repeated_unreadable_achievements_are_shown_once() {
        use crate::model::Achievements;
        let (mut app, _jobs, _events) = app();
        let g = app.load_gen;
        let cols = app.cols().to_vec();
        let old = Achievements {
            unlocked: 1,
            total: 4,
        };
        app.achievements = Source::Ready([(1, old)].into());
        let shown = [false, true, false].map(|repeated| {
            let mut l = load(g, LoadKind::Reload, Ok(cols.clone()));
            l.achievements = Some(Ok(AchievementLoad {
                unreadable: vec![1],
                repeated,
                ..AchievementLoad::default()
            }));
            app.apply_load(l);
            assert_eq!(app.achievements.value().unwrap().get(&1), Some(&old));
            let lines = app.errors.lines();
            for line in &lines {
                app.errors.dismiss(line);
            }
            lines.len()
        });
        assert_eq!(shown, [1, 0, 1]);
    }

    #[test]
    fn keyring_read_failure_keeps_library_choice() {
        let (mut app, _jobs, _events) = app();
        let g = app.load_gen;
        app.settings.collection = CollectionChoice::Library;
        app.key = Source::failed("認證管理員讀取失敗");
        app.collections = Source::Loading { last: None };
        app.apply_load(load(
            g,
            LoadKind::Initial,
            Ok(vec![test_col("uc-a", &[1, 2], false)]),
        ));
        assert_eq!(app.settings.collection, CollectionChoice::Library);
        assert!(app.settings_dirty.is_none(), "不存檔");
        assert_eq!(shown(&app), [1, 2], "暫時顯示所有收藏");
        // 使用者確實刪除 key 後才改寫。
        app.key = Source::Unavailable(crate::state::Reason::NoKey);
        assert!(app.fix_choice());
        assert_eq!(app.settings.collection, CollectionChoice::AllCollections);
    }

    #[test]
    fn unreadable_steam_files_in_both_languages() {
        use crate::model::Achievements;
        use crate::steam::appinfo::AppMetaLoad;
        let achievements = Achievements {
            unlocked: 1,
            total: 4,
        };
        for (lang, want) in [
            (
                Lang::En,
                [
                    "The entry of 1 game in Steam’s appinfo data (appcache\\appinfo.vdf or the files in \
                     appcache\\appinfo) could not be understood and was skipped; this game has no tags, \
                     last update, features or languages",
                    "The entries of 2 games in Steam’s appinfo data (appcache\\appinfo.vdf or the files in \
                     appcache\\appinfo) could not be understood and were skipped; these games have no \
                     tags, last update, features or languages",
                    "1 of Steam’s appinfo files in appcache\\appinfo could not be read; the games \
                     in it have no tags, last update, features or languages. Click “Refresh” to try again",
                    "2 of Steam’s appinfo files in appcache\\appinfo could not be read; the games \
                     in them have no tags, last update, features or languages. Click “Refresh” to try again",
                    "The achievement file of 1 game could not be read. \
                     Click “Refresh” to try again",
                    "The achievement files of 2 games could not be read. \
                     Click “Refresh” to try again",
                    "The achievement file of 1 game could not be read (still using the earlier \
                     data). Click “Refresh” to try again",
                    "The achievement files of 2 games could not be read (still using the earlier \
                     data). Click “Refresh” to try again",
                    "<error> (still using the earlier data)",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "Steam 的 appinfo 資料（appcache\\appinfo.vdf 或 appcache\\appinfo 裡的檔案）有 1 款的內容看不懂，已略過；這幾款沒有標籤、最近更新、功能與語言資料",
                    "Steam 的 appinfo 資料（appcache\\appinfo.vdf 或 appcache\\appinfo 裡的檔案）有 2 款的內容看不懂，已略過；這幾款沒有標籤、最近更新、功能與語言資料",
                    "appcache\\appinfo 有 1 個 Steam 的 appinfo 檔案讀不到；裡面的遊戲沒有標籤、最近更新、功能與語言資料，可按「重新抓取」再試",
                    "appcache\\appinfo 有 2 個 Steam 的 appinfo 檔案讀不到；裡面的遊戲沒有標籤、最近更新、功能與語言資料，可按「重新抓取」再試",
                    "有 1 款遊戲的成就統計檔讀不到，可按「重新抓取」再試",
                    "有 2 款遊戲的成就統計檔讀不到，可按「重新抓取」再試",
                    "有 1 款遊戲的成就統計檔讀不到（沿用上次的資料），可按「重新抓取」再試",
                    "有 2 款遊戲的成就統計檔讀不到（沿用上次的資料），可按「重新抓取」再試",
                    "<error>（沿用上次的資料）",
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _events) = app();
                let mut shown = Vec::new();
                let mut send = |app: &mut App, change: &dyn Fn(&mut LocalLoad)| {
                    let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                    change(&mut l);
                    app.apply_load(l);
                    shown.extend(app.errors.lines().pop());
                };
                for skipped in [1, 2] {
                    send(&mut app, &|l| {
                        let map = HashMap::new();
                        l.app_meta = Some(Ok(AppMetaLoad {
                            map,
                            skipped,
                            unread_shards: 0,
                        }));
                    });
                }
                for unread_shards in [1, 2] {
                    send(&mut app, &|l| {
                        l.app_meta = Some(Ok(AppMetaLoad {
                            unread_shards,
                            ..AppMetaLoad::default()
                        }));
                    });
                }
                for old in [false, true] {
                    for unreadable in [vec![1], vec![1, 2]] {
                        app.achievements = Source::Ready(match old {
                            true => [(1, achievements)].into(),
                            false => AchievementMap::new(),
                        });
                        send(&mut app, &|l| {
                            l.achievements = Some(Ok(AchievementLoad {
                                unreadable: unreadable.clone(),
                                ..AchievementLoad::default()
                            }));
                        });
                    }
                }
                send(&mut app, &|l| l.collections = Err(io_err()));
                let want = want.map(|text| text.replace("<error>", &io_err().to_string()));
                assert_eq!(shown, want);
            });
        }
    }
}
