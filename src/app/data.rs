//! Builds the list to show from the Steam files and the cache.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use super::App;
use super::format::Pending;
use super::menus::effective_choice;
use super::players::players_of;
use crate::cache::{Cache, Cached, Source as CacheSource};
use crate::days::local_day;
use crate::fetch::parse::OwnedGame;
use crate::history::{PlayLog, PlaySource, Total};
use crate::i18n::{Lang, lang};
use crate::model::{GameRow, Tag, cmp_tags, placeholder_name, sort_rows};
use crate::score::{ScoreSettings, awaits_reviews, score};
use crate::settings::CollectionChoice;
use crate::state::{Reason, Source};
use crate::steam::achievements::{AchievementLoad, AchievementMap};
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{
    Collection, GameFacts, Known, MissingData, remove_hidden, union_apps,
};
use crate::steam::loader::{LoadKind, LocalLoad, UnreadManifests};
use crate::t;
use crate::tag_names::TagNames;
use crate::worker::{
    Job, fallback_reviews_pending, last_played_date, newest_play, region_item_pending,
    row_from_cache,
};

pub(super) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A source with no record at all in the cache counts as "not fetched yet". Store data and reviews do not, once there is any record of GetItems
/// or of a fallback source (appdetails, GetAppReviews); build_row_data adds what the user's region or GetAppReviews is still to be asked for.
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
        // Tags may also come from appinfo; build_row decides.
        tags: false,
        // Only wishlist rows need a price; build_row decides.
        price: false,
        // build_row_data looks them up.
        players: false,
        updated: false,
    }
}

/// The score of a row; None while the reviews it counts are still being fetched.
pub(super) fn row_score(r: &GameRow, p: Pending, s: &ScoreSettings, now: i64) -> Option<f64> {
    if awaits_reviews(s, p.reviews) {
        return None;
    }
    score(r, s, now)
}

/// Tags: the appinfo tags of this game when there are any (the same data as dynamic collections), else those of GetItems;
/// names are looked up in the tag list.
fn row_tags(meta_tags: Option<&[u32]>, store: &[Tag], names: &TagNames) -> Vec<Tag> {
    match meta_tags.filter(|t| !t.is_empty()) {
        Some(ids) => names.tags(ids),
        None => {
            let ids: Vec<u32> = store.iter().map(|t| t.id).collect();
            names.tags(&ids)
        }
    }
}

/// Tags that appear in the list: sorted by name, one per ID (the smallest name when names differ).
/// IDs are deduplicated first and only unique tags copied; with 5,000 games of 20 tags each, copying all and then sorting takes over ten ms.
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
    tags.sort_by(cmp_tags);
    tags
}

/// Last update: when appinfo's public branch was last released; None when appinfo was not read or lacks the game.
/// Then the game's news may have one (see news.rs).
pub(super) fn app_updated(meta: Option<&AppMetaMap>, appid: u32) -> Option<i64> {
    meta?.get(&appid)?.updated
}

/// What to switch to when the selection no longer exists (a deleted collection, a removed key); None while it is still valid.
/// has_key None means the key store cannot be read, so whether there is a key is unknown; collections None means the collections were not read.
/// Anything unknown counts as still valid: a read that fails for now changes only what is shown (effective_choice), never the settings.
fn fallback_choice(
    choice: &CollectionChoice,
    has_key: Option<bool>,
    collections: Option<&[Collection]>,
) -> Option<CollectionChoice> {
    let Some(has_key) = has_key else {
        // Unknown whether there is a key: only check that the collection is still there.
        return fallback_choice(choice, Some(true), collections);
    };
    let valid = match (choice, collections) {
        (CollectionChoice::AllCollections, _) => true,
        // A wishlist that cannot be fetched is only temporary (empty, private, network), so the selection stays.
        (CollectionChoice::Wishlist, _) => true,
        (CollectionChoice::Library, _) => has_key,
        (CollectionChoice::One(_), None) => true,
        // A dynamic collection needs all its conditions supported, and a key to get the owned games.
        (CollectionChoice::One(id), Some(collections)) => collections.iter().any(|c| {
            &c.id == id
                && c.filter
                    .as_ref()
                    .is_none_or(|f| f.is_supported() && has_key)
        }),
    };
    (!valid).then_some(CollectionChoice::AllCollections)
}

/// Whether the selection needs the owned games: "whole library" and dynamic collections.
pub(super) fn needs_owned(choice: &CollectionChoice, collections: &[Collection]) -> bool {
    match choice {
        CollectionChoice::Library => true,
        CollectionChoice::One(id) => collections.iter().any(|c| &c.id == id && c.is_dynamic()),
        CollectionChoice::AllCollections | CollectionChoice::Wishlist => false,
    }
}

/// Puts one read result into slot; returns (whether the usable data changed, the error to show).
/// On failure the last data stays when there is some (Failed carries it) and the error says so; after switching accounts there is no data until a read succeeds.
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

/// Appids of the current selection (ascending, deduplicated); None means still loading (local files being read, or "whole library"
/// and dynamic collections waiting for the owned games), and the table shows "loading". When fetching the owned games failed, all collections show for now.
/// facts is the data of the owned games for dynamic conditions, present only with the owned games;
/// known tells whether the appinfo and install data facts uses were read (conditions on unread data cannot be evaluated).
/// Like Steam, games in the "hidden" collection are not shown (except when "hidden" itself is selected).
fn choose_ids(
    choice: &CollectionChoice,
    collections: &[Collection],
    owned: &Source<HashMap<u32, OwnedGame>>,
    facts: Option<&[GameFacts]>,
    known: Known,
    local_loading: bool,
) -> Option<Vec<u32>> {
    // Waiting for the owned games: show "loading" only when there is no list yet (no last data).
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
    // The selected dynamic collection still waits for friends' libraries (fetched only with the owned games): also show "loading".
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

/// Puts a read result that is not per account into slot; returns (whether the usable data changed, the error to show).
/// Once read, the last data stays and the error says so; never read means no data (conditions on it cannot be evaluated).
/// A missing file (not installed or not created yet) without old data is Unavailable, with no message.
fn take_global<T: PartialEq>(
    slot: &mut Source<T>,
    result: Result<T, crate::steam::SteamError>,
) -> (bool, Option<String>) {
    let missing = result.as_ref().is_err_and(|e| e.is_missing_file());
    if missing && slot.value().is_none() {
        *slot = Source::Unavailable(Reason::NotFound);
        return (false, None);
    }
    let (changed, err) = take_result(slot, result);
    (changed, err.filter(|_| !missing))
}

impl App {
    /// Clears the current account's data and asks the background to read the collections and play data (read-only); with a key it also asks for the owned games.
    /// When reading is done apply_load rebuilds the list; while reading, the table shows "loading".
    pub(super) fn load_account(&mut self) {
        self.collections = Source::NotLoaded;
        self.local = Source::NotLoaded;
        self.achievements = Source::NotLoaded;
        self.owned = Source::NotLoaded;
        self.wishlist = Source::NotLoaded;
        // Those of this account's collections are asked for once they are read (apply_load).
        self.friends.clear();
        self.load_friend_list();
        self.undo.clear();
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
        self.request_friends(false);
        self.load_notes();
        self.rebuild_all(true);
    }

    /// Applies the collections and play data read in the background; an old result sent before switching accounts is dropped.
    /// A reload with unchanged data does not rebuild the list.
    pub(super) fn apply_load(&mut self, load: LocalLoad) {
        // appinfo and install data are not per account; the background sends appinfo only once when the file changes, so a result for the old account is taken too.
        let (meta_changed, meta_err) = match load.app_meta {
            Some(r) => {
                if let Ok(l) = &r {
                    self.read_in_part.appinfo.clone_from(&l.unread);
                    if l.skipped > 0 {
                        self.push_error(t!("steam_files.appinfo_skipped", count = l.skipped));
                    }
                    if l.unread_shards > 0 {
                        let count = l.unread_shards;
                        self.push_error(t!("steam_files.appinfo_shards_unread", count = count));
                    }
                    if l.kept_shards > 0 {
                        let count = l.kept_shards;
                        self.push_error(t!("steam_files.appinfo_shards_kept", count = count));
                    }
                }
                // Unlike other files, no appinfo data at all is worth saying: without it the
                // tags, the last update and many dynamic collections are silently empty. The
                // loader sends this result again only when the files change.
                let missing = r.as_ref().is_err_and(|e| e.is_missing_file())
                    && self.app_meta.value().is_none();
                let (changed, err) = take_global(&mut self.app_meta, r.map(|l| l.map));
                (
                    changed,
                    err.or_else(|| missing.then(|| t!("steam_files.appinfo_missing"))),
                )
            }
            None => (false, None),
        };
        // Same file unchanged with the same error: the user may have closed the message already, so do not show it again.
        let [cols_repeated, local_repeated, inst_repeated] = load.repeated;
        let (inst_changed, inst_err) = take_global(&mut self.installed, load.installed);
        let UnreadManifests { appids, repeated } = load.unread_manifests;
        let count = appids.len();
        let unread_manifests =
            (count > 0 && !repeated).then(|| t!("steam_files.manifests_unread", count = count));
        self.read_in_part.installed = appids;
        for e in [
            meta_err,
            inst_err.filter(|_| !inst_repeated),
            unread_manifests,
        ]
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
        // A failed reload keeps the last data (Failed carries it).
        let cols_missing = (load.collections.as_ref()).is_err_and(|e| e.is_missing_file());
        let (cols_changed, cols_err) = take_result(&mut self.collections, load.collections);
        // Reported like a file that cannot be read, but it may be an account without collections.
        if cols_missing && self.collections.value().is_none() {
            self.collections = Source::Unavailable(Reason::NotFound);
        }
        let local_read = load.local.is_ok();
        let local_missing = (load.local.as_ref()).is_err_and(|e| e.is_missing_file());
        let (local_changed, local_err) = take_result(&mut self.local, load.local);
        // The same: it may be an account that never played.
        if local_missing && self.local.value().is_none() {
            self.local = Source::Unavailable(Reason::NotFound);
        }
        // When reading failed, the data in hand is older and must not be recorded as read today.
        if local_read {
            self.record_play(PlaySource::Local);
        }
        // Achievements: None means the stats files did not change; keep them.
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
            // The collections may have new friend conditions.
            self.request_friends(false);
            self.rebuild_all(true);
            self.request_achievements(false);
        }
    }

    /// For games whose stats file cannot be read, fills in old values (if any) and reports it; returns the achievement data to use.
    fn keep_unreadable(&mut self, load: AchievementLoad) -> AchievementMap {
        let AchievementLoad {
            mut map,
            unreadable,
            repeated,
        } = load;
        self.read_in_part.achievements.clone_from(&unreadable);
        if unreadable.is_empty() {
            return map;
        }
        let mut kept = false;
        for appid in &unreadable {
            if let Some(old) = self.achievements.value().and_then(|m| m.get(appid)) {
                map.insert(*appid, old.clone());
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

    /// Whether there is an API key; None when the key store cannot be read (or has not answered yet), so it is unknown.
    fn has_key(&self) -> Option<bool> {
        match &self.key {
            Source::Ready(_) => Some(true),
            Source::Unavailable(_) => Some(false),
            Source::NotLoaded | Source::Loading { .. } | Source::Failed { .. } => None,
        }
    }

    /// This selection is invalid only because there is no API key (it is valid with a key).
    pub(super) fn only_lacks_key(&self, choice: &CollectionChoice) -> bool {
        let fallback =
            |has_key| fallback_choice(choice, has_key, self.collections.value().map(Vec::as_slice));
        fallback(self.has_key()).is_some() && fallback(Some(true)).is_none()
    }

    /// This selection surely cannot be used.
    pub(super) fn is_unusable(&self, choice: &CollectionChoice) -> bool {
        let collections = self.collections.value().map(Vec::as_slice);
        fallback_choice(choice, self.has_key(), collections).is_some()
    }

    /// Falls back to "all collections" when the selection no longer exists (a deleted collection, a removed key); returns whether the selection changed.
    /// When the collections or the key cannot be read for now, nothing is rewritten; it is decided at the next successful read.
    pub(super) fn fix_choice(&mut self) -> bool {
        let fallback = fallback_choice(
            &self.settings.collection,
            self.has_key(),
            self.collections.value().map(Vec::as_slice),
        );
        let changed = fallback.is_some();
        if let Some(choice) = fallback {
            let old = std::mem::replace(&mut self.settings.collection, choice);
            self.replaced_choice = Some(old);
            self.mark_dirty();
        }
        changed
    }

    /// Data of each owned game for dynamic conditions; None while the owned games are not fetched yet.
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
                        // With 0 hours Steam treats the last played time as missing too (installed but never played).
                        played: playtime_min > 0 && last_played.is_some(),
                        installed: self.installed.value().is_some_and(|s| s.contains(&o.appid)),
                        meta: self.app_meta.value().and_then(|m| m.get(&o.appid)),
                    }
                })
                .collect(),
        )
    }

    /// Whether the data dynamic conditions need has been fetched.
    pub(super) fn known(&self) -> Known<'_> {
        Known {
            appinfo: self.app_meta.value().is_some(),
            installed: self.installed.value().is_some(),
            friends: &self.friends,
        }
    }

    /// Appids of the current selection; None means still loading.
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

    /// Called after sending fetches: when the selected list now waits for new data, show "loading" instead of keeping the fallback list,
    /// so the menu and the table never disagree.
    pub(super) fn show_loading_if_waiting(&mut self) {
        if self.visible_appids().is_none() {
            self.rebuild_all(false);
        }
    }

    /// A row's data and score (the score uses the current weights, computed when the row is built).
    pub(super) fn build_row(&self, appid: u32, now: i64) -> (GameRow, Pending) {
        let (mut row, mut pending) = self.build_row_data(appid, now);
        self.fill_wishlist(&mut row, &mut pending, now);
        row.queue = self.queue.get(&appid).copied();
        if !self.worker_runs() {
            // Without a worker nothing more arrives: what is missing is "no data", not pending.
            pending = Pending::default();
        }
        let recent = self
            .play_log()
            .and_then(|log| log.recent(appid, local_day(now)));
        row.recent_min = recent.map(|r| r.minutes);
        row.recent_earlier = recent.is_some_and(|r| r.earlier);
        row.score = row_score(&row, pending, &self.settings.score, now);
        (row, pending)
    }

    /// Play records of the current account.
    pub(super) fn play_log(&self) -> Option<&PlayLog> {
        self.history.play(self.current_account()?.account_id)
    }

    /// Records the total play time just read from source (writing only changes).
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

    /// The weights changed: recompute every row's score, then sort again.
    pub(super) fn rescore(&mut self) {
        let now = now_secs();
        for r in &mut self.rows {
            let pending = self.pending.get(&r.appid).copied().unwrap_or_default();
            r.score = row_score(r, pending, &self.settings.score, now);
        }
        self.resort();
    }

    /// Sorts again by the current sort settings.
    pub(super) fn resort(&mut self) {
        sort_rows(&mut self.rows, &self.settings.sort);
        self.touch(true);
    }

    fn build_row_data(&self, appid: u32, now: i64) -> (GameRow, Pending) {
        let play = self.local.value().and_then(|m| m.get(&appid));
        let owned = self.owned.value().and_then(|m| m.get(&appid));
        let (playtime_min, last_played) = newest_play(owned, play);
        let last_update = app_updated(self.app_meta.value(), appid);
        let achievements = self.progress_of(appid).map(|p| p.done);
        let note = self.note_of(appid);
        let my_tags = self.my_tags_of(appid);
        let meta_tags = self
            .app_meta
            .value()
            .and_then(|m| m.get(&appid))
            .map(|m| m.store_tags.as_slice());
        match &self.cache {
            Some(c) => {
                let region = self.settings.region;
                let row = row_from_cache(c, appid, lang(), region, play, owned);
                let tags = row_tags(meta_tags, &row.tags, &self.tag_names);
                let mut pending = pending_of(c, appid, lang(), now);
                // Looked up only without data: they read the store data again.
                if row.kind.is_none() && region_item_pending(c, appid, region, lang(), now) {
                    pending.details = true;
                    pending.reviews = true;
                }
                pending.reviews |=
                    row.review.is_none() && fallback_reviews_pending(c, appid, region, lang(), now);
                // No tags yet, and the store data (GetItems, which also carries tags) is not fetched yet: they may come later.
                pending.tags = tags.is_empty() && pending.details;
                let (players, players_pending) = players_of(c, appid, now);
                pending.players = players_pending;
                let (last_update, awaited) = match last_update {
                    Some(at) => (Some(at), false),
                    None => self.announced(c, appid, now),
                };
                // Only asked for when it is known that appinfo has none.
                pending.updated = awaited && !self.without_update(&[appid]).is_empty();
                (
                    GameRow {
                        last_update,
                        tags,
                        achievements,
                        note,
                        my_tags,
                        players,
                        ..row
                    },
                    pending,
                )
            }
            // Not even a temporary cache can be opened: show only local data and play records.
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
                    last_played: last_played_date(last_played),
                    achievements,
                    note,
                    my_tags,
                    price_wanted: false,
                    price: None,
                    wishlist_added: None,
                    recent_min: None,
                    recent_earlier: false,
                    players: None,
                    price_trend: None,
                    target: None,
                    queue: None,
                    score: None,
                },
                Pending::default(),
            ),
        }
    }

    /// Rebuilds the whole list; with refresh true, asks the worker to fill in these appids.
    /// The number of players is asked for either way, where it is due (see players_change).
    pub(super) fn rebuild_all(&mut self, refresh: bool) {
        // The owned games or Steam's local data may be others now.
        self.dlc_changes += 1;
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
        self.follow_targets();
        sort_rows(&mut self.rows, &self.settings.sort);
        self.update_tags();
        self.touch(true);
        if refresh {
            // Send the price appids first: the worker knows which to price only when it handles this batch.
            self.send_prices();
        }
        if refresh && !ids.is_empty() {
            self.send(Job::Refresh(lang(), ids));
        }
        self.players_change();
    }

    /// Rebuilds only the updated rows, then sorts once (handle_events already merged one frame's events into one batch).
    /// The tag list is recomputed only when a row's tags changed: on the first load tags mostly come from appinfo and do not change,
    /// and recomputing for every batch would add a few ms per frame for a list of 5,000 games.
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
            self.follow_targets();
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
    use crate::app::format::cell_texts;
    use crate::i18n::{Lang, with_lang};
    use crate::model::SortField;
    use crate::region::Region;
    use crate::steam::SteamError;
    use crate::steam::appinfo::AppMeta;

    #[test]
    fn tags_prefer_appinfo_then_store_items() {
        let names = TagNames::new(&[(19, "動作".into()), (492, "獨立".into())], &[]); // cjk-ok: zh-TW sample tags
        let store = [Tag {
            id: 492,
            name: String::new(),
        }];
        let ids = |t: Vec<Tag>| t.into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(row_tags(Some(&[19, 492]), &store, &names)), [19, 492]);
        assert_eq!(
            ids(row_tags(Some(&[]), &store, &names)),
            [492],
            "appinfo has no tags"
        );
        assert_eq!(
            ids(row_tags(None, &store, &names)),
            [492],
            "appinfo lacks the game"
        );
        assert!(row_tags(None, &[], &names).is_empty());
        assert_eq!(row_tags(Some(&[19]), &[], &names)[0].name, "動作"); // cjk-ok: zh-TW sample tags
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
            my_tags: Vec::new(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            players: None,
            price_trend: None,
            target: None,
            queue: None,
        };
        let rows = [
            row(1, vec![tag(19, "動作"), tag(492, "獨立")]), // cjk-ok: zh-TW sample tags
            row(2, vec![tag(492, "獨立"), tag(7, "冒險")]),  // cjk-ok: zh-TW sample tags
            row(3, Vec::new()),
        ];
        assert_eq!(
            unique_tags(&rows),
            [tag(7, "冒險"), tag(19, "動作"), tag(492, "獨立")] // cjk-ok: zh-TW sample tags
        );
        assert!(unique_tags(&[]).is_empty());
        let rows = [row(
            1,
            vec![tag(1, "Zombies"), tag(2, "eSports"), tag(3, "Action")],
        )];
        assert_eq!(
            unique_tags(&rows),
            [tag(3, "Action"), tag(2, "eSports"), tag(1, "Zombies")]
        );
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
        assert_eq!(
            tag_ids(&app),
            [19, 492],
            "all names are fallback texts, so sorted by ID"
        );
        app.update_rows(&HashSet::from([2]));
        assert_eq!(tag_ids(&app), [19, 492], "the tags did not change");
        app.app_meta = Source::Ready([(1, meta(&[]))].into());
        app.update_rows(&HashSet::from([1]));
        assert!(tag_ids(&app).is_empty(), "the tags are gone");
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
        assert_eq!(
            app_updated(Some(&meta), 2),
            None,
            "appinfo has no update time"
        );
        assert_eq!(app_updated(Some(&meta), 3), None, "appinfo lacks the game");
        assert_eq!(app_updated(None, 1), None, "appinfo is not read yet");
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
        crate::steam::SteamError::Io("x.json".into(), std::io::Error::other("locked"))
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
                "keeps the last data"
            );
            assert!(cols.error().is_some(), "the failure is still recorded");
            assert!(msg.unwrap().ends_with("（沿用上次的資料）")); // cjk-ok: zh-TW wording

            // Not read since switching accounts: a failed read means no data.
            let mut fresh = Source::<Vec<Collection>>::Loading { last: None };
            let (changed, msg) = take_result(&mut fresh, Err(io_err()));
            assert!(!changed && fresh.value().is_none());
            assert!(!msg.unwrap().contains("沿用")); // cjk-ok: zh-TW wording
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
            "waits for the owned games"
        );
        // Fetching failed (no more waiting): show all collections for now.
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
            "shows loading while waiting for the owned games"
        );
        // Fetching failed (no more waiting): show all collections for now.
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
        // No appinfo tag data: it does not count (not as no matching games); show all collections for now.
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

    /// Played only when the hours of both sources together are above 0 and there is a last played time.
    #[test]
    fn played_needs_playtime_and_last_played_from_either_source() {
        use crate::steam::localconfig::LocalPlay;
        let (mut app, _jobs, _events) = app();
        let time = Some(1_700_000_000);
        // (hours, last played) of (owned games, local); local None means no record.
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

    /// Steam gives 86400 for some games that were played before it kept the date: they have no date, but were played.
    #[test]
    fn a_last_played_time_before_steam_is_no_date() {
        use crate::fetch::parse::parse_owned_games;
        use crate::steam::localconfig::parse_localconfig;
        let steam = 1_041_379_200; // 2003-01-01
        for (time, date) in [
            (86_400, None),
            (steam - 1, None),
            (steam, Some(steam)),
            (1_700_000_000, Some(1_700_000_000)),
        ] {
            let owned = |time: i64| {
                let json = format!(
                    r#"{{"response":{{"game_count":1,"games":[{{"appid":10,"name":"G","playtime_forever":600,"rtime_last_played":{time}}}]}}}}"#
                );
                let games = parse_owned_games(&json).unwrap().unwrap();
                Source::Ready(games.into_iter().map(|g| (g.appid, g)).collect())
            };
            let local = |time: i64| {
                let vdf = format!(
                    r#""UserLocalConfigStore" {{ "Software" {{ "Valve" {{ "Steam" {{ "apps" {{ "10" {{ "LastPlayed" "{time}" "Playtime" "600" }} }} }} }} }} }}"#
                );
                Source::Ready(parse_localconfig(&vdf).unwrap())
            };
            // Each source has it alone, or both do; also without a cache, which builds the row in another way.
            for (in_owned, in_local) in [(time, 0), (0, time), (time, time)] {
                for with_cache in [true, false] {
                    let (mut app, _jobs, _events) = app();
                    if !with_cache {
                        app.cache = None;
                    }
                    app.owned = owned(in_owned);
                    app.local = local(in_local);
                    let row = app.build_row(10, 1_800_000_000).0;
                    let case = format!("{in_owned} {in_local} {with_cache}");
                    assert_eq!(row.last_played, date, "{case}");
                    assert_eq!(row.playtime_min, 600);
                    assert!(app.game_facts().unwrap()[0].played, "{case}");
                }
            }
        }
    }

    #[test]
    fn friend_dynamic_collection_waits_for_friend_libraries() {
        use crate::steam::collections::{FriendLibraries, FriendLibrary};
        // An invented friend accountid (not a real account).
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
        assert_eq!(
            pick(&FriendLibraries::new()),
            None,
            "shows loading while fetching"
        );
        let owns: FriendLibraries =
            [(111, Source::Ready(FriendLibrary::Owned([6, 9].into())))].into();
        assert_eq!(pick(&owns), Some(vec![6]));
        // A friend's library is private: not computed; show all collections for now (not as no matching games).
        let private: FriendLibraries = [(111, Source::Ready(FriendLibrary::Private))].into();
        assert_eq!(pick(&private), Some(vec![1]));
    }

    /// When fetching the owned games failed, friends' libraries are never fetched, so "loading" must not show forever.
    #[test]
    fn friend_collection_is_not_loading_when_owned_list_failed() {
        let (mut app, _jobs, _events) = app();
        add_collection(&mut app, friend_col("uc-f"));
        app.settings.collection = CollectionChoice::One("uc-f".into());
        app.owned = Source::failed("HTTP error: 500");
        app.rebuild_all(true);
        assert!(!app.loading);
        assert_eq!(shown(&app), [1, 2], "shows all collections for now");
    }

    /// Which games lack achievements is known only after reading the local files; then ask the worker to look them up.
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
                "a missing file gives no message"
            );
            assert_eq!(slot, Source::Unavailable(Reason::NotFound));
            let (changed, _) = take_global(&mut slot, Ok(HashSet::from([1])));
            assert!(changed);
            let (changed, msg) = take_global(&mut slot, Err(io_err()));
            assert!(!changed && msg.unwrap().ends_with("（沿用上次的資料）")); // cjk-ok: zh-TW wording
            assert_eq!(slot.value(), Some(&HashSet::from([1])));
            // The file disappears after it was read once: keep the data, no message.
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
            "unchanged, so no new fetch"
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
        assert_eq!(
            fallback_choice(&lib, None, Some(&cols)),
            None,
            "the key cannot be read"
        );
        assert_eq!(
            fallback_choice(&gone, Some(true), None),
            None,
            "the collections cannot be read"
        );
        assert_eq!(
            fallback_choice(&gone, None, Some(&cols)),
            Some(CollectionChoice::AllCollections),
            "the key cannot be read, but the collection is surely gone"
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
            unread_manifests: Default::default(),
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
        assert!(app.settings_dirty.is_none(), "not saved");
        assert!(
            !app.loading && shown(&app).is_empty(),
            "shows all collections for now (empty)"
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
        assert_eq!(
            shown(&app),
            [1, 2],
            "shows the selected collection once read"
        );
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
        assert_eq!(
            app.collections, before,
            "a result from before switching accounts is not taken"
        );
        assert!(refreshed(&jobs).is_empty());

        // Install data is not per account, so it is taken and the list rebuilt.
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
        assert!(
            refreshed(&jobs).is_empty(),
            "unchanged data is not fetched again"
        );
        app.apply_load(load(
            g,
            LoadKind::Reload,
            Ok(vec![test_col("uc-a", &[1, 2, 3], false)]),
        ));
        assert_eq!(shown(&app), [1, 2, 3]);
        assert_eq!(refreshed(&jobs), [vec![1, 2, 3]]);
    }

    /// A closed error does not come back because another file changed; only a new one is shown again.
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
            assert_eq!([false, true, false].map(&mut read), [1, 0, 1], "file {i}");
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
        put(Lang::ZhTw, "甲"); // cjk-ok: a name in the stored language
        cache
            .put_failed(2, CacheSource::StoreItems(Lang::ZhTw), now_secs())
            .unwrap();
        let name = |app: &App| app.rows.iter().find(|r| r.appid == 1).unwrap().name.clone();
        app.rebuild_all(true);
        assert_eq!(name(&app), "甲"); // cjk-ok: a name in the stored language
        assert_eq!(app.pending[&1], ONLY_PLAYERS);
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
        assert_eq!(name(&app), "甲"); // cjk-ok: a name in the stored language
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
            assert_eq!(app.pending[&1], ONLY_PLAYERS);
            assert!(
                jobs.try_iter()
                    .any(|j| matches!(j, Job::Refresh(Lang::ZhTw, ids) if ids.contains(&1)))
            );
            put(&app, Lang::ZhTw, "甲"); // cjk-ok: a name in the stored language
            app.update_rows(&HashSet::from([1]));
            assert_eq!(name(&app), "甲"); // cjk-ok: a name in the stored language
        });
    }

    /// Everything of a row is there but the number of players.
    const ONLY_PLAYERS: Pending = Pending {
        details: false,
        reviews: false,
        tags: false,
        price: false,
        players: true,
        updated: false,
    };

    #[test]
    fn update_rows_clears_pending() {
        let (mut app, _jobs, _events) = app();
        app.rebuild_all(false);
        assert!(app.pending[&1].details && app.pending[&1].reviews);
        // Fetched but without data: show "no data" instead of "…".
        let cache = app.cache.as_ref().unwrap();
        cache
            .put_failed(1, CacheSource::StoreItems(Lang::En), now_secs())
            .unwrap();
        app.update_rows(&HashSet::from([1]));
        assert_eq!(app.pending[&1], ONLY_PLAYERS);
        assert!(app.pending[&2].details, "rows not updated stay the same");
    }

    /// A game has no score while its reviews may still come, also from the fallback source, so
    /// that rows do not jump; one whose reviews are known not to come gets a score.
    #[test]
    fn a_score_waits_for_the_reviews() {
        let (mut app, _jobs, _events) = app();
        app.settings.sort = vec![crate::app::columns::default_key(SortField::Score)];
        let refresh = |app: &mut App| app.update_rows(&HashSet::from([1]));
        let row = |app: &App| app.rows.iter().find(|r| r.appid == 1).unwrap().clone();
        let cell = |app: &App| cell_texts(&row(app), app.pending[&1])[1].clone();
        app.rebuild_all(false);
        assert_eq!((row(&app).score, cell(&app).as_str()), (None, "…"));
        assert_eq!(
            app.explain(1),
            "No score yet: the reviews are still being fetched"
        );
        // The weights change meanwhile: a score needs the reviews only when they count.
        let weights = app.settings.score.weights;
        app.settings.score.weights.rating = 0;
        app.rescore();
        assert_eq!(row(&app).score, Some(100.0));
        assert!(app.explain(1).starts_with("Never played"));
        app.settings.score.weights = weights;
        app.rescore();
        assert_eq!(row(&app).score, None);
        // GetItems does not have the game: GetAppReviews is asked next.
        let store = |app: &App, src, body: &str| {
            let cache = app.cache.as_ref().unwrap();
            cache.put_ok(1, src, body, now_secs()).unwrap();
        };
        store(
            &app,
            CacheSource::StoreItems(Lang::En),
            r#"{"id":1,"success":42}"#,
        );
        refresh(&mut app);
        assert!(app.pending[&1].reviews);
        assert_eq!(row(&app).score, None);
        // It has none either, or cannot be fetched: that is an answer.
        let fallback = CacheSource::Reviews(Lang::En);
        (app.cache.as_ref().unwrap())
            .put_failed(1, fallback, now_secs())
            .unwrap();
        refresh(&mut app);
        assert!(!app.pending[&1].reviews);
        let failed = row(&app).score.unwrap();
        store(
            &app,
            fallback,
            r#"{"response":{"query_summary":{"total_reviews":0}}}"#,
        );
        refresh(&mut app);
        assert_eq!(row(&app).score, Some(failed));
        assert!(failed < 50.0, "{failed}");
        assert_eq!(app.rows[0].appid, 1, "the one still waiting is last");
    }

    /// What Taiwan's store does not have may still come from the store of the user's region.
    #[test]
    fn a_game_locked_out_of_taiwan_waits_for_the_users_region() {
        let (mut app, _jobs, _events) = app();
        let store = |app: &App, src, body: &str| {
            let cache = app.cache.as_ref().unwrap();
            cache.put_ok(1, src, body, now_secs()).unwrap();
        };
        let locked = r#"{"id":1,"success":15,"name":"A"}"#;
        store(&app, CacheSource::StoreItems(Lang::En), locked);
        store(
            &app,
            CacheSource::Reviews(Lang::En),
            r#"{"response":{"query_summary":{"total_reviews":0}}}"#,
        );
        let waits = |app: &mut App, region| {
            app.settings.region = region;
            app.rebuild_all(false);
            let p = app.pending[&1];
            assert_eq!(p.details, p.reviews, "{region:?}");
            p.details
        };
        assert!(!waits(&mut app, Region::Tw), "it has answered");
        assert!(waits(&mut app, Region::Us));
        assert_eq!(app.rows.iter().find(|r| r.appid == 1).unwrap().score, None);
        store(
            &app,
            CacheSource::RegionItems(Region::Us, Lang::En),
            r#"{"id":1,"success":1,"name":"A"}"#,
        );
        assert!(!waits(&mut app, Region::Us));
        assert_eq!(app.rows.iter().find(|r| r.appid == 1).unwrap().name, "A");
        assert!(waits(&mut app, Region::Jp), "another region's answer");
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
            map: HashMap::from([(1, a.into())]),
            ..AchievementLoad::default()
        }));
        app.apply_load(l);
        let row = |app: &App, id| app.rows.iter().find(|r| r.appid == id).unwrap().clone();
        assert_eq!(row(&app, 1).achievements, Some(a));
        assert_eq!(row(&app, 2).achievements, None, "no stats file: no data");
        assert_eq!(refreshed(&jobs).len(), 1, "changed achievements rebuild");
        // The stats files did not change (None): keep, no rebuild.
        app.apply_load(load(g, LoadKind::Reload, Ok(cols.clone())));
        assert_eq!(row(&app, 1).achievements, Some(a));
        assert!(refreshed(&jobs).is_empty());
        // A failed reload: keep the last data.
        let mut l = load(g, LoadKind::Reload, Ok(cols));
        l.achievements = Some(Err(io_err()));
        app.apply_load(l);
        assert_eq!(row(&app, 1).achievements, Some(a));
        // Switching accounts: cleared.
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
                "Steam’s appinfo data was not found (neither appcache/appinfo.vdf nor the files \
                 in appcache/appinfo), so there are no tags, last update, features or languages, \
                 and dynamic collections that need them cannot be worked out",
            ),
            (
                Lang::ZhTw,
                "找不到 Steam 的 appinfo 資料（appcache/appinfo.vdf 與 appcache/appinfo 裡的檔案都沒有）：沒有標籤、最近更新、功能與語言資料，要用到它們的動態收藏也算不出來", // cjk-ok: zh-TW wording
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

    /// When only unreadable appinfo files are left, the last data stays; without any, the data
    /// does not count as known.
    #[test]
    fn unreadable_appinfo_is_not_known_data() {
        use crate::steam::appinfo::tests::{ShardRoot, tagged_shard};
        use crate::steam::appinfo::{AppInfoReader, appinfo_stamp};
        for good in [true, false] {
            let root = ShardRoot::new(&format!("app-{good}"));
            let first = tagged_shard(1, 100, 1);
            root.shard(1, if good { &first } else { b"garbage" }, 0);
            root.shard(2, b"garbage", 0);
            let (mut app, _jobs, _events) = app();
            let mut reader = AppInfoReader::default();
            let mut read = || {
                let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                l.app_meta = Some(reader.load(&root.0, &appinfo_stamp(&root.0), false));
                app.apply_load(l);
                (app.app_meta.value().map(HashMap::len), app.app_meta.error())
            };
            let kept = good.then_some(1);
            assert_eq!(read().0, kept);
            let shards = root.0.join("appcache/appinfo");
            std::fs::remove_file(shards.join("appinfo_01.vdf")).unwrap();
            read();
            let (data, error) = read();
            assert_eq!(data, kept);
            assert!(error.is_some_and(|e| e.contains("appinfo_02.vdf")));
        }
    }

    /// When appinfo has a few unreadable games, the others are still used, and the count is reported.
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
                    ..AppMetaLoad::default()
                }));
                app.apply_load(l);
                assert_eq!(app.app_meta.value().unwrap().len(), 1);
                app.errors.lines()
            };
            assert!(send(0).is_empty());
            let errors = send(3);
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("3 款"), "{errors:?}"); // cjk-ok: zh-TW wording
        });
    }

    /// Games whose stats file cannot be read keep their old values with a message; other games use the new result.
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
                    map: map.iter().map(|&(id, done)| (id, done.into())).collect(),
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
            // 1 cannot be read: keeps the old value with a message; 2 uses the new value.
            let (one, two, errors) = send(&[(2, a(3))], &[1]);
            assert_eq!((one, two), (Some(a(1)), Some(a(3))));
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("1 款") && errors[0].contains("沿用上次的資料")); // cjk-ok: zh-TW wording
            // The file is really gone (not listed as unreadable): it becomes no data.
            let (one, _, _) = send(&[(2, a(3))], &[]);
            assert_eq!(one, None);
            // No old value to keep: no data, but still a message.
            let (one, _, errors) = send(&[(2, a(3))], &[1]);
            assert_eq!(one, None);
            let last = errors.last().unwrap();
            assert!(
                last.contains("重新抓取") && !last.contains("沿用"), // cjk-ok: zh-TW wording
                "{last}"
            );
        });
    }

    /// For a reader, an entry that was not understood is unread for its own game, and a shard that
    /// failed for every game that was not read. The rows are games 1 and 2; appinfo has neither.
    #[test]
    fn unread_appinfo_counts_for_the_games_it_may_be_about() {
        use crate::steam::appinfo::tests::{ShardRoot, half_understood_shard, tagged_shard};
        use crate::steam::appinfo::{AppInfoReader, appinfo_stamp};
        let mut cut = tagged_shard(2, 200, 1);
        cut.pop();
        for (tag, shard, being_written, unread) in [
            ("other", half_understood_shard(2, 200, 1, 300), false, false),
            ("listed", half_understood_shard(2, 200, 1, 2), false, true),
            ("damaged", b"garbage".to_vec(), false, true),
            // Its header tells how many games it has, but not which.
            ("cut", cut.clone(), false, true),
            ("written", b"garbage".to_vec(), true, true),
            ("written-cut", cut, true, true),
        ] {
            let root = ShardRoot::new(&format!("unread-{tag}"));
            root.shard(1, &tagged_shard(1, 100, 1), 0);
            root.shard(2, &tagged_shard(2, 200, 1), 0);
            let (mut app, _jobs, _events) = app();
            app.settings.filter.features = vec![14];
            let mut reader = AppInfoReader::default();
            let mut read = |before| {
                let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                l.app_meta = Some(reader.load(&root.0, &before, false));
                app.apply_load(l);
                let messages = app.errors.lines().len();
                app.errors = Default::default();
                (app.filter_problem().is_some(), messages)
            };
            let listed = appinfo_stamp(&root.0);
            root.shard(2, &shard, 10);
            let before = if being_written {
                listed
            } else {
                appinfo_stamp(&root.0)
            };
            // The app reads one that is being written again, so it says nothing yet.
            assert_eq!(read(before), (unread, usize::from(!being_written)), "{tag}");
            if !being_written {
                // Another shard changes: what is unread of this one stays so.
                root.shard(1, &tagged_shard(1, 100, 2), 10);
                assert_eq!(read(appinfo_stamp(&root.0)), (unread, 0), "{tag}");
            }
            root.shard(2, &tagged_shard(2, 200, 1), 20);
            assert_eq!(read(appinfo_stamp(&root.0)), (false, 0), "{tag}");
        }
    }

    /// An appmanifest that cannot be read is said, also at the start; one that still cannot be read is not said again.
    #[test]
    fn unread_manifests_are_reported_once() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _events) = app();
            let mut send = |appids: &[u32], repeated| {
                let mut l = load(app.load_gen, LoadKind::Reload, Ok(app.cols().to_vec()));
                l.unread_manifests = UnreadManifests {
                    appids: appids.to_vec(),
                    repeated,
                };
                app.apply_load(l);
                let lines = app.errors.lines();
                for line in &lines {
                    app.errors.dismiss(line);
                }
                lines
            };
            let retry = "Click “Refresh” to try again";
            assert_eq!(
                send(&[1], false),
                [format!(
                    "The install data of 1 game could not be read, so it may be wrongly shown as \
                     installed or not installed. {retry}"
                )]
            );
            assert_eq!(
                send(&[1, 2], false),
                [format!(
                    "The install data of 2 games could not be read, so they may be wrongly shown \
                     as installed or not installed. {retry}"
                )]
            );
            assert!(send(&[1, 2], true).is_empty());
            assert!(send(&[], false).is_empty());
        });
    }

    /// A closed message does not come back because another game's stats file changed, but the old values are still kept.
    #[test]
    fn repeated_unreadable_achievements_are_shown_once() {
        use crate::model::Achievements;
        use crate::steam::achievements::Progress;
        let (mut app, _jobs, _events) = app();
        let g = app.load_gen;
        let cols = app.cols().to_vec();
        let old = Achievements {
            unlocked: 1,
            total: 4,
        };
        let old = Progress {
            times: vec![1_700_000_000],
            ..old.into()
        };
        app.achievements = Source::Ready([(1, old.clone())].into());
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
        app.key = Source::failed("Credential Manager read failed");
        app.collections = Source::Loading { last: None };
        app.apply_load(load(
            g,
            LoadKind::Initial,
            Ok(vec![test_col("uc-a", &[1, 2], false)]),
        ));
        assert_eq!(app.settings.collection, CollectionChoice::Library);
        assert!(app.settings_dirty.is_none(), "not saved");
        assert_eq!(shown(&app), [1, 2], "shows all collections for now");
        // Rewritten only after the user really deletes the key.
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
                    "The entry of 1 game in Steam’s appinfo data (appcache/appinfo.vdf or the files in \
                     appcache/appinfo) could not be understood and was skipped; this game has no tags, \
                     last update, features or languages",
                    "The entries of 2 games in Steam’s appinfo data (appcache/appinfo.vdf or the files in \
                     appcache/appinfo) could not be understood and were skipped; these games have no \
                     tags, last update, features or languages",
                    "1 of Steam’s appinfo files in appcache/appinfo could not be read; the games \
                     in it have no tags, last update, features or languages. Click “Refresh” to try again",
                    "2 of Steam’s appinfo files in appcache/appinfo could not be read; the games \
                     in them have no tags, last update, features or languages. Click “Refresh” to try again",
                    "1 of Steam’s appinfo files in appcache/appinfo could not be read (still using \
                     the earlier data). Click “Refresh” to try again",
                    "2 of Steam’s appinfo files in appcache/appinfo could not be read (still using \
                     the earlier data). Click “Refresh” to try again",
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
                    "Steam 的 appinfo 資料（appcache/appinfo.vdf 或 appcache/appinfo 裡的檔案）有 1 款的內容看不懂，已略過；這幾款沒有標籤、最近更新、功能與語言資料", // cjk-ok: zh-TW wording
                    "Steam 的 appinfo 資料（appcache/appinfo.vdf 或 appcache/appinfo 裡的檔案）有 2 款的內容看不懂，已略過；這幾款沒有標籤、最近更新、功能與語言資料", // cjk-ok: zh-TW wording
                    "appcache/appinfo 有 1 個 Steam 的 appinfo 檔案讀不到；裡面的遊戲沒有標籤、最近更新、功能與語言資料，可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "appcache/appinfo 有 2 個 Steam 的 appinfo 檔案讀不到；裡面的遊戲沒有標籤、最近更新、功能與語言資料，可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "appcache/appinfo 有 1 個 Steam 的 appinfo 檔案讀不到（沿用上次的資料），可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "appcache/appinfo 有 2 個 Steam 的 appinfo 檔案讀不到（沿用上次的資料），可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "有 1 款遊戲的成就統計檔讀不到，可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "有 2 款遊戲的成就統計檔讀不到，可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "有 1 款遊戲的成就統計檔讀不到（沿用上次的資料），可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "有 2 款遊戲的成就統計檔讀不到（沿用上次的資料），可按「重新抓取」再試", // cjk-ok: zh-TW wording
                    "<error>（沿用上次的資料）", // cjk-ok: zh-TW wording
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
                        l.app_meta = Some(Ok(AppMetaLoad {
                            skipped,
                            ..AppMetaLoad::default()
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
                for kept_shards in [1, 2] {
                    send(&mut app, &|l| {
                        l.app_meta = Some(Ok(AppMetaLoad {
                            kept_shards,
                            ..AppMetaLoad::default()
                        }));
                    });
                }
                for old in [false, true] {
                    for unreadable in [vec![1], vec![1, 2]] {
                        app.achievements = Source::Ready(match old {
                            true => [(1, achievements.into())].into(),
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
