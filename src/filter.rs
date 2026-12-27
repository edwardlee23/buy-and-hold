//! Extra conditions of the custom filter: installed, features and hardware, languages, value
//! thresholds.
//!
//! Installed, features and languages share the `Cond` of dynamic collections, with the same meaning
//! as in Steam.

use std::collections::HashSet;
use std::ops::Range;

use chrono::{Datelike, Local, Months, NaiveDate, NaiveTime, TimeZone};

use crate::model::{Filter, GameRow};
use crate::my_tags::key;
use crate::region::Region;
use crate::state::Source;
use crate::steam::appinfo::AppMetaMap;
use crate::steam::collections::{Cond, FriendLibraries, FriendLibrary, GameFacts};
use crate::t;

/// Gives a label in the current language.
pub type Label = fn() -> String;

/// The choices of the feature filter: option numbers of group 3 of dynamic collections.
pub const FEATURE_OPTIONS: [(u32, Label); 14] = [
    (12, || t!("feature.deck_verified")),
    (13, || t!("feature.deck_playable")),
    (14, || t!("feature.deck_not_unsupported")),
    (1, || t!("feature.controller_full")),
    (2, || t!("feature.controller_partial")),
    (7, || t!("feature.single_player")),
    (8, || t!("feature.multi_player")),
    (9, || t!("feature.co_op")),
    (27, || t!("feature.shared_screen")),
    // A product name, the same in every language.
    (11, || "Remote Play Together".into()),
    (6, || t!("feature.achievements")),
    (4, || t!("feature.trading_cards")),
    (5, || t!("feature.workshop")),
    (10, || t!("feature.cloud")),
];

/// The choices of the language filter: Steam's language numbers (indexes of appinfo::LANGUAGES).
pub const LANGUAGE_OPTIONS: [(u32, Label); 31] = [
    (7, || t!("language.tchinese")),
    (6, || t!("language.schinese")),
    (0, || t!("language.english")),
    (10, || t!("language.japanese")),
    (4, || t!("language.koreana")),
    (1, || t!("language.german")),
    (2, || t!("language.french")),
    (3, || t!("language.italian")),
    (5, || t!("language.spanish")),
    (27, || t!("language.latam")),
    (11, || t!("language.portuguese")),
    (22, || t!("language.brazilian")),
    (8, || t!("language.russian")),
    (9, || t!("language.thai")),
    (12, || t!("language.polish")),
    (13, || t!("language.danish")),
    (14, || t!("language.dutch")),
    (15, || t!("language.finnish")),
    (16, || t!("language.norwegian")),
    (17, || t!("language.swedish")),
    (18, || t!("language.hungarian")),
    (19, || t!("language.czech")),
    (20, || t!("language.romanian")),
    (21, || t!("language.turkish")),
    (23, || t!("language.bulgarian")),
    (24, || t!("language.greek")),
    (25, || t!("language.arabic")),
    (26, || t!("language.ukrainian")),
    (28, || t!("language.vietnamese")),
    (30, || t!("language.indonesian")),
    (31, || t!("language.malay")),
];

/// Local data the filter needs; None means it cannot be read, and the conditions that need it are
/// not applied.
#[derive(Clone, Copy, Debug, Default)]
pub struct FilterContext<'a> {
    pub meta: Option<&'a AppMetaMap>,
    pub installed: Option<&'a HashSet<u32>>,
    /// The store region whose prices the rows have.
    pub region: Region,
    /// Friends' libraries; one that was asked for and is not in it is on its way. None without an
    /// API key.
    pub friends: Option<Result<&'a FriendLibraries, KeyNotRead>>,
}

/// The API key could not be read, so there may be one.
#[derive(Clone, Copy, Debug)]
pub struct KeyNotRead;

impl Filter {
    /// The number of active conditions in "more filters" (not counting the original unplayed,
    /// non-games and tags).
    pub fn extra_count(&self) -> usize {
        usize::from(self.installed_only)
            + self.hidden_statuses.len()
            + self.features.len()
            + self.languages.len()
            + [
                self.min_rating.is_some(),
                self.min_reviews.is_some(),
                self.min_players.is_some(),
                self.updated_within.is_some(),
                self.not_updated_for.is_some(),
                self.year_from.is_some(),
                self.year_to.is_some(),
                self.hours_min.is_some(),
                self.hours_max.is_some(),
                self.achievements_min.is_some(),
                self.achievements_max.is_some(),
                self.finished_from.is_some(),
                self.finished_to.is_some(),
                self.on_sale_only,
                self.at_low_only,
                self.at_target_only,
                self.queued_only,
                self.price_max.is_some(),
            ]
            .iter()
            .filter(|b| **b)
            .count()
    }

    /// Clears the conditions of "more filters".
    pub fn clear_extra(&mut self) {
        *self = Filter {
            unplayed_only: self.unplayed_only,
            show_non_games: self.show_non_games,
            tag_ids: std::mem::take(&mut self.tag_ids),
            tags_all: self.tags_all,
            tag_excluded: std::mem::take(&mut self.tag_excluded),
            my_tags: std::mem::take(&mut self.my_tags),
            my_tags_all: self.my_tags_all,
            my_tags_excluded: std::mem::take(&mut self.my_tags_excluded),
            friends: std::mem::take(&mut self.friends),
            legacy_tags: std::mem::take(&mut self.legacy_tags),
            name_query: std::mem::take(&mut self.name_query),
            ..Filter::default()
        };
    }

    /// Puts one of the user's own tags on one side of the filter, or on none.
    pub fn set_my_tag(&mut self, name: &str, included: bool, excluded: bool) {
        let wanted = key(name);
        for (list, on) in [
            (&mut self.my_tags, included),
            (&mut self.my_tags_excluded, excluded),
        ] {
            list.retain(|name| key(name) != wanted);
            if on {
                list.push(name.to_string());
            }
        }
    }

    /// Follows the new name of one of the user's own tags; returns whether the old one was in the
    /// filter. If the filter had the new name too, no game had that tag: it is taken only once.
    pub fn rename_my_tag(&mut self, from: &str, to: &str) -> bool {
        let (from, new) = (key(from), key(to));
        let lists = [&mut self.my_tags, &mut self.my_tags_excluded];
        if !lists.iter().any(|l| l.iter().any(|name| key(name) == from)) {
            return false;
        }
        for list in lists {
            list.retain(|name| key(name) == from || key(name) != new);
            if let Some(name) = list.iter_mut().find(|name| key(name) == from) {
                *name = to.trim().to_string();
            }
        }
        true
    }
}

/// A note on conditions not applied for now because data cannot be read; None when all can be
/// applied.
/// Also the price limit of another store region, which is kept as it is until that region
/// comes back.
pub fn unavailable_note(f: &Filter, ctx: &FilterContext) -> Option<String> {
    let no_appinfo = ctx.meta.is_none() && !(f.features.is_empty() && f.languages.is_empty());
    let no_install_data = ctx.installed.is_none() && f.installed_only;
    let data = match (no_appinfo, no_install_data) {
        (true, true) => Some(t!("filter.no_appinfo_or_install_data")),
        (true, false) => Some(t!("filter.no_appinfo")),
        (false, true) => Some(t!("filter.no_install_data")),
        (false, false) => None,
    };
    let price = (f.price_max_region())
        .filter(|r| *r != ctx.region)
        .map(|r| t!("filter.price_other_region", currency = r.currency_name()));
    let mut notes: Vec<String> = data.into_iter().chain(price).collect();
    notes.extend(friends_notes(f, ctx));
    (!notes.is_empty()).then(|| notes.join(" "))
}

/// The libraries of the picked friends, as far as they are known: a game has to be in all of them.
/// One that is not known is not applied, as it does not say that the friend has no games;
/// friends_notes says so.
pub(crate) fn friends_libraries<'a>(f: &Filter, ctx: &FilterContext<'a>) -> Vec<&'a HashSet<u32>> {
    let Some(Ok(known)) = ctx.friends else {
        return Vec::new();
    };
    let library = |id| match known.get(id).and_then(Source::value) {
        Some(FriendLibrary::Owned(games)) => Some(games),
        Some(FriendLibrary::Private) | None => None,
    };
    f.friends.iter().filter_map(library).collect()
}

/// What the libraries of picked friends that are not applied wait for or lack. How many, not who:
/// bnh prints it, and an output may be kept.
fn friends_notes(f: &Filter, ctx: &FilterContext) -> Vec<String> {
    if f.friends.is_empty() {
        return Vec::new();
    }
    let known = match ctx.friends {
        Some(Ok(known)) => known,
        Some(Err(KeyNotRead)) => return vec![t!("filter.friends_key_not_read")],
        None => return vec![t!("filter.friends_no_key")],
    };
    let [mut loading, mut private, mut failed, mut not_kept] = [0; 4];
    for id in &f.friends {
        match known.get(id) {
            Some(library) => match (library.value(), library) {
                (Some(FriendLibrary::Owned(_)), _) => {}
                (Some(FriendLibrary::Private), _) => private += 1,
                (None, Source::Failed { .. }) => failed += 1,
                (None, Source::Unavailable(_)) => not_kept += 1,
                (None, _) => loading += 1,
            },
            None => loading += 1,
        }
    }
    let mut notes = Vec::new();
    if loading > 0 {
        notes.push(t!("filter.friends_loading", count = loading));
    }
    if private > 0 {
        notes.push(t!("filter.friends_private", count = private));
    }
    if failed > 0 {
        notes.push(t!("filter.friends_failed", count = failed));
    }
    if not_kept > 0 {
        notes.push(t!("filter.friends_not_kept", count = not_kept));
    }
    notes
}

/// The year of the release date in the local time zone.
fn release_year(ts: i64) -> Option<i32> {
    Local.timestamp_opt(ts, 0).single().map(|d| d.year())
}

/// The time range chrono can represent (Unix seconds, ends included); a time outside it has no
/// year.
const MIN_TS: i64 = chrono::DateTime::<chrono::Utc>::MIN_UTC.timestamp();
const MAX_TS: i64 = chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp();

/// The first time (Unix seconds) at which the year reaches year; MAX_TS + 1 when that never happens
/// within the representable range.
/// Uses a binary search with year_of instead of building the local 1/1 00:00 directly: in some time
/// zones that moment does not exist or happens twice.
fn year_start(year: i32, year_of: impl Fn(i64) -> Option<i32>) -> i64 {
    // Time offsets are under a day, so the boundary is within a day of 1/1 UTC; a year outside the
    // calendar range searches the whole range.
    let (mut lo, mut hi) = match NaiveDate::from_ymd_opt(year, 1, 1) {
        Some(d) => {
            let utc = d.and_time(NaiveTime::MIN).and_utc().timestamp();
            ((utc - 86_400).max(MIN_TS), (utc + 86_400).min(MAX_TS + 1))
        }
        None => (MIN_TS, MAX_TS + 1),
    };
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if year_of(mid).is_some_and(|y| y >= year) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// From and to given the wrong way round count as [small, large], so the table is not empty; shared
/// by years, hours, achievements and finish days.
fn ordered<T: PartialOrd>(from: Option<T>, to: Option<T>) -> (Option<T>, Option<T>) {
    match (from, to) {
        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
        range => range,
    }
}

/// The year condition as a time range, so each row only compares integers; None without a year
/// condition.
fn release_range(
    from: Option<i32>,
    to: Option<i32>,
    year_of: impl Fn(i64) -> Option<i32>,
) -> Option<Range<i64>> {
    if from.is_none() && to.is_none() {
        return None;
    }
    let (from, to) = ordered(from, to);
    let start = from.map_or(MIN_TS, |y| year_start(y, &year_of));
    // Up to the last moment of the year to, that is, before the next year starts.
    let end = to
        .and_then(|y| y.checked_add(1))
        .map_or(MAX_TS + 1, |y| year_start(y, &year_of));
    Some(start..end)
}

/// What the conditions on dates in "more filters" compare with; worked out once when filtering
/// starts, and passed to extra_matches for each row.
pub(crate) struct Bounds {
    /// The time range of the release years.
    released: Option<Range<i64>>,
    /// The day the months of updated_within go back to: an update on it is that many months old.
    updated_after: Option<NaiveDate>,
    /// The same for not_updated_for.
    updated_until: Option<NaiveDate>,
}

impl Bounds {
    pub(crate) fn of(f: &Filter, today: NaiveDate) -> Self {
        // A day that the shorter month does not have becomes its last one.
        let months_ago = |n: u32| {
            let day = today.checked_sub_months(Months::new(n));
            day.unwrap_or(NaiveDate::MIN)
        };
        Self {
            released: release_range(f.year_from, f.year_to, release_year),
            updated_after: f.updated_within.map(months_ago),
            updated_until: f.not_updated_for.map(months_ago),
        }
    }

    /// The two conditions on the last update. For the same number of months every game with a date
    /// matches exactly one of them; one without a date matches neither.
    pub(crate) fn update_matches(&self, last_update: Option<i64>) -> bool {
        if self.updated_after.is_none() && self.updated_until.is_none() {
            return true;
        }
        let day = last_update
            .and_then(|ts| Local.timestamp_opt(ts, 0).single())
            .map(|time| time.date_naive());
        self.updated_after.is_none_or(|limit| day > Some(limit)) && at_most(day, self.updated_until)
    }
}

/// A threshold that is set: a value without data does not match.
fn at_least<T: PartialOrd>(value: Option<T>, min: Option<T>) -> bool {
    min.is_none_or(|m| value.is_some_and(|v| v >= m))
}

fn at_most<T: PartialOrd>(value: Option<T>, max: Option<T>) -> bool {
    max.is_none_or(|m| value.is_some_and(|v| v <= m))
}

/// Whether all conditions of "more filters" match.
pub(crate) fn extra_matches(r: &GameRow, f: &Filter, ctx: &FilterContext, bounds: &Bounds) -> bool {
    let facts = GameFacts {
        appid: r.appid,
        name: &r.name,
        played: r.last_played.is_some(),
        installed: ctx.installed.is_some_and(|s| s.contains(&r.appid)),
        meta: ctx.meta.and_then(|m| m.get(&r.appid)),
    };
    let installed_ok =
        !f.installed_only || ctx.installed.is_none() || Cond::Installed.matches_game(&facts);
    let meta_ok = ctx.meta.is_none()
        || (f
            .features
            .iter()
            .all(|&o| Cond::Feature(o).matches_game(&facts))
            && (f.languages.is_empty()
                || f.languages
                    .iter()
                    .any(|&i| Cond::Language(i).matches_game(&facts))));
    let rating = r.rating_percent();
    let achieved = r.achievements.map(|a| a.percent());
    let (achievements_min, achievements_max) = ordered(f.achievements_min, f.achievements_max);
    let finished = r.note.finished_day();
    let (finished_from, finished_to) = ordered(f.finished_from, f.finished_to);
    // Compares the hours shown in the table (in tenths of an hour), not the exact minutes.
    let tenths = u64::from(r.playtime_tenths());
    let (hours_min, hours_max) = ordered(f.hours_min, f.hours_max);
    let hours_min_ok = hours_min.is_none_or(|h| tenths >= u64::from(h) * 10);
    let hours_max_ok = hours_max.is_none_or(|h| tenths <= u64::from(h) * 10);
    // No reviews (including GetItems answering 0) counts as 0, so "at least 0" excludes no game.
    let reviews = r.review.as_ref().map_or(0, |v| v.total);
    let status_ok = r
        .note
        .status
        .is_none_or(|s| !f.hidden_statuses.contains(&s));
    installed_ok
        && status_ok
        && meta_ok
        && at_least(rating, f.min_rating.map(u32::from))
        && f.min_reviews.is_none_or(|m| reviews >= m)
        && at_least(r.players, f.min_players)
        && bounds.update_matches(r.last_update)
        && (bounds.released.as_ref())
            .is_none_or(|range| r.release_ts.is_some_and(|ts| range.contains(&ts)))
        && hours_min_ok
        && hours_max_ok
        && at_least(achieved, achievements_min.map(u32::from))
        && at_most(achieved, achievements_max.map(u32::from))
        && at_least(finished, finished_from)
        && at_most(finished, finished_to)
        && (!f.on_sale_only || r.price.is_some_and(|p| p.on_sale()))
        && (!f.at_low_only || r.price_trend.is_some_and(|t| t.at_low))
        && (!f.at_target_only || r.at_target())
        && (!f.queued_only || r.queue.is_some())
        // Compares the price (main unit turned into cents), ends included; free is 0. Only in the
        // region that the limit was set in.
        && (f.price_max_region() != Some(ctx.region)
            || at_most(
                r.price.map(|p| p.final_cents),
                f.price_max.map(|m| u64::from(m) * 100),
            ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::PriceTrend;
    use crate::i18n::{Lang, with_lang};
    use crate::model::{Review, filter_rows};
    use crate::steam::appinfo::LANGUAGES;
    use crate::steam::appinfo::{AppMeta, ControllerSupport};
    use std::collections::HashMap;

    fn row(appid: u32) -> GameRow {
        GameRow {
            appid,
            name: format!("G{appid}"),
            kind: Some("game".into()),
            tags: Vec::new(),
            review: None,
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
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
            score: None,
        }
    }

    fn meta(deck: u8, languages: &[u32], categories: &[u32]) -> AppMeta {
        AppMeta {
            deck,
            languages: languages.iter().fold(0, |m, i| m | (1u64 << i)),
            categories: categories.to_vec(),
            controller: ControllerSupport::None,
            ..AppMeta::EMPTY
        }
    }

    fn ids(rows: &[GameRow], f: &Filter, ctx: &FilterContext) -> Vec<u32> {
        filter_rows(rows, f, ctx).iter().map(|r| r.appid).collect()
    }

    /// 1: Deck verified, Traditional Chinese, single-player; 2: Deck playable, English; 3: not in
    /// appinfo.
    fn sample() -> (Vec<GameRow>, AppMetaMap, HashSet<u32>) {
        let rows = vec![row(1), row(2), row(3)];
        let metas: AppMetaMap =
            HashMap::from([(1, meta(3, &[7, 0], &[2])), (2, meta(2, &[0], &[]))]);
        (rows, metas, HashSet::from([2, 3]))
    }

    #[test]
    fn features_must_all_match() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
            friends: None,
        };
        let mut f = Filter {
            features: vec![13],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2], "Deck playable or better");
        f.features = vec![13, 12];
        assert_eq!(ids(&rows, &f, &ctx), [1], "playable or better and verified");
        f.features = vec![7];
        assert_eq!(ids(&rows, &f, &ctx), [1], "single-player (category 2)");
    }

    #[test]
    fn languages_match_any() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
            friends: None,
        };
        let mut f = Filter {
            languages: vec![7],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1]);
        f.languages = vec![7, 0];
        assert_eq!(ids(&rows, &f, &ctx), [1, 2]);
    }

    #[test]
    fn installed_only() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
            friends: None,
        };
        let f = Filter {
            installed_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2, 3]);
    }

    #[test]
    fn groups_combine_with_and() {
        let (rows, metas, inst) = sample();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
            friends: None,
        };
        let f = Filter {
            installed_only: true,
            languages: vec![0],
            features: vec![13],
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2]);
    }

    #[test]
    fn missing_appinfo_skips_its_conditions_and_says_so() {
        with_lang(Lang::ZhTw, || {
            let (rows, _, inst) = sample();
            let ctx = FilterContext {
                region: Region::Tw,
                meta: None,
                installed: Some(&inst),
                friends: None,
            };
            let f = Filter {
                features: vec![12],
                languages: vec![7],
                ..Filter::default()
            };
            assert_eq!(
                ids(&rows, &f, &ctx),
                [1, 2, 3],
                "appinfo cannot be read: not taken as no game matching"
            );
            assert!(unavailable_note(&f, &ctx).unwrap().contains("appinfo"));
            for f in [
                Filter {
                    features: vec![12],
                    ..Filter::default()
                },
                Filter {
                    languages: vec![7],
                    ..Filter::default()
                },
            ] {
                assert!(
                    unavailable_note(&f, &ctx).is_some(),
                    "a note even when only one is set"
                );
            }
            let ok = FilterContext {
                region: Region::Tw,
                meta: Some(&HashMap::new()),
                installed: Some(&inst),
                friends: None,
            };
            assert_eq!(unavailable_note(&f, &ok), None);
            assert_eq!(
                unavailable_note(&Filter::default(), &ctx),
                None,
                "no note without these conditions"
            );
        });
    }

    #[test]
    fn missing_install_data_skips_installed_and_says_so() {
        with_lang(Lang::ZhTw, || {
            let (rows, metas, _) = sample();
            let ctx = FilterContext {
                region: Region::Tw,
                meta: Some(&metas),
                installed: None,
                friends: None,
            };
            let f = Filter {
                installed_only: true,
                ..Filter::default()
            };
            assert_eq!(ids(&rows, &f, &ctx), [1, 2, 3]);
            assert!(unavailable_note(&f, &ctx).unwrap().contains("安裝")); // cjk-ok: zh-TW wording
        });
    }

    /// The library of a friend whose games these are.
    fn owned(games: &[u32]) -> Source<FriendLibrary> {
        Source::Ready(FriendLibrary::Owned(games.iter().copied().collect()))
    }

    /// The games of the filter by these friends, and what the note says, in English.
    fn with_friends(picked: &[u32], known: Option<&FriendLibraries>) -> (Vec<u32>, String) {
        let (rows, _, _) = sample();
        let ctx = FilterContext {
            friends: known.map(Ok),
            ..Default::default()
        };
        let f = Filter {
            friends: picked.to_vec(),
            ..Filter::default()
        };
        let note = with_lang(Lang::En, || unavailable_note(&f, &ctx));
        (ids(&rows, &f, &ctx), note.unwrap_or_default())
    }

    #[test]
    fn every_picked_friend_must_own_the_game() {
        let known = FriendLibraries::from([(111, owned(&[1, 2])), (222, owned(&[2, 3]))]);
        let shown = |picked: &[u32]| with_friends(picked, Some(&known));
        assert_eq!(shown(&[]), (vec![1, 2, 3], String::new()));
        assert_eq!(shown(&[111]), (vec![1, 2], String::new()));
        assert_eq!(shown(&[222, 111]), (vec![2], String::new()));
        let none = FriendLibraries::from([(111, owned(&[]))]);
        assert_eq!(with_friends(&[111], Some(&none)), (vec![], String::new()));
    }

    /// A library that is not known never counts as one without games. The other friends still
    /// count, and the note says what is missing, without an id.
    #[test]
    fn unknown_libraries_are_left_out_and_said() {
        for (library, said) in [
            (None, "Waiting for the library of 1 chosen friend"),
            (Some(Source::NotLoaded), "Waiting for the library"),
            (Some(Source::Loading { last: None }), "Waiting for the"),
            (
                Some(Source::Ready(FriendLibrary::Private)),
                "The library of 1 chosen friend is not public",
            ),
            (Some(Source::failed("x")), "could not be fetched"),
            (
                Some(Source::Unavailable(crate::state::Reason::NotFound)),
                "has not kept the library of 1 chosen friend",
            ),
        ] {
            let mut known = FriendLibraries::from([(111, owned(&[1, 2]))]);
            known.extend(library.map(|l| (222, l)));
            let (games, note) = with_friends(&[222], Some(&known));
            assert_eq!(games, [1, 2, 3], "{note}");
            assert!(note.contains(said), "{note}");
            assert!(!note.contains("222"), "{note}");
            assert_eq!(with_friends(&[222, 111], Some(&known)), (vec![1, 2], note));
        }
    }

    /// Loading again and a failure keep the older copy: it counts, and there is nothing to say.
    #[test]
    fn an_older_library_counts() {
        let mut loading = owned(&[3]);
        loading.start_loading();
        let mut failed = loading.clone();
        failed.apply(Err("x"));
        assert!(failed.error().is_some());
        for library in [loading, failed] {
            let known = FriendLibraries::from([(111, library)]);
            assert_eq!(with_friends(&[111], Some(&known)), (vec![3], String::new()));
        }
    }

    #[test]
    fn friends_need_a_key_and_the_note_counts_them() {
        let (games, note) = with_friends(&[111], None);
        assert_eq!(games, [1, 2, 3]);
        assert!(note.contains("Without an API key"), "{note}");
        assert_eq!(with_friends(&[], None).1, "");
        let private = || Source::Ready(FriendLibrary::Private);
        let known = FriendLibraries::from([(1, private()), (2, private())]);
        let (_, note) = with_friends(&[1, 2, 3], Some(&known));
        assert!(note.contains("the library of 1 chosen"), "{note}");
        assert!(note.contains("The libraries of 2 chosen"), "{note}");
    }

    /// They have a menu of their own, so clearing "more filters" leaves them.
    #[test]
    fn clearing_more_filters_keeps_the_friends() {
        let mut f = Filter {
            friends: vec![111],
            installed_only: true,
            ..Filter::default()
        };
        f.clear_extra();
        assert_eq!((f.friends, f.installed_only), (vec![111], false));
    }

    fn reviewed(appid: u32, positive: u32, total: u32) -> GameRow {
        GameRow {
            review: Some(Review::from_counts("", positive, total)),
            ..row(appid)
        }
    }

    #[test]
    fn rating_and_review_thresholds_exclude_rows_without_data() {
        let rows = vec![
            reviewed(1, 90, 100),
            reviewed(2, 70, 100),
            reviewed(3, 9, 9), // fewer than 10 reviews: no positive share
            row(4),
        ];
        let ctx = FilterContext::default();
        let f = Filter {
            min_rating: Some(80),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1]);
        let f = Filter {
            min_rating: Some(70),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2], "ends included");
        let f = Filter {
            min_reviews: Some(9),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2, 3]);
    }

    #[test]
    fn year_and_hours_ranges_are_inclusive() {
        // A time in the middle of the year is in the same year in every time zone.
        let mid = |y: i32| {
            Local
                .with_ymd_and_hms(y, 6, 15, 12, 0, 0)
                .unwrap()
                .timestamp()
        };
        let rows = vec![
            GameRow {
                release_ts: Some(mid(2019)),
                playtime_min: 0,
                ..row(1)
            },
            GameRow {
                release_ts: Some(mid(2020)),
                playtime_min: 60,
                ..row(2)
            },
            GameRow {
                release_ts: Some(mid(2024)),
                playtime_min: 63, // shows 1.1 hours
                ..row(3)
            },
            GameRow {
                release_ts: None,
                playtime_min: 600,
                ..row(4)
            },
        ];
        let ctx = FilterContext::default();
        let f = Filter {
            year_from: Some(2020),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &ctx),
            [2, 3],
            "no release date does not match"
        );
        let f = Filter {
            year_from: Some(2019),
            year_to: Some(2020),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [1, 2]);
        let f = Filter {
            hours_max: Some(1),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &ctx),
            [1, 2],
            "1 hour includes 60 minutes, not the 63 minutes shown as 1.1 hours"
        );
        let f = Filter {
            hours_min: Some(1),
            hours_max: Some(10),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &ctx), [2, 3, 4]);
    }

    /// Thresholds are compared with the rounded value shown in the table, so a game showing exactly
    /// N in the table is not excluded by "at least / at most N".
    #[test]
    fn thresholds_match_displayed_values() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::{format_playtime, format_review};
            use crate::fetch::parse::parse_store_item;
            let ctx = FilterContext::default();
            let rating = |n: u8| Filter {
                min_rating: Some(n),
                ..Filter::default()
            };

            let a = reviewed(1, 57, 100);
            assert_eq!(format_review(a.review.as_ref().unwrap()), "57%（100 則）"); // cjk-ok: zh-TW wording
            assert_eq!(ids(std::slice::from_ref(&a), &rating(57), &ctx), [1]);
            assert_eq!(
                ids(std::slice::from_ref(&a), &rating(58), &ctx),
                [] as [u32; 0]
            );

            let b = reviewed(2, 795, 1000);
            assert_eq!(
                format_review(b.review.as_ref().unwrap()),
                "80%（1,000 則）" // cjk-ok: zh-TW wording
            );
            assert_eq!(ids(std::slice::from_ref(&b), &rating(80), &ctx), [2]);
            assert_eq!(
                ids(std::slice::from_ref(&b), &rating(81), &ctx),
                [] as [u32; 0]
            );

            let s = parse_store_item(
            r#"{"id":5,"success":1,"reviews":{"summary_filtered":{"review_count":1290,"percent_positive":96,"review_score_label":"x"}}}"#,
        )
        .unwrap()
        .unwrap();
            let c = GameRow {
                review: s.review,
                ..row(5)
            };
            assert!(format_review(c.review.as_ref().unwrap()).contains("96%"));
            assert_eq!(ids(std::slice::from_ref(&c), &rating(96), &ctx), [5]);

            let d = GameRow {
                playtime_min: 62,
                ..row(1)
            };
            assert_eq!(format_playtime(62), "1.0 小時"); // cjk-ok: zh-TW wording
            let hours = |min: Option<u32>, max: Option<u32>| Filter {
                hours_min: min,
                hours_max: max,
                ..Filter::default()
            };
            assert_eq!(
                ids(std::slice::from_ref(&d), &hours(None, Some(1)), &ctx),
                [1]
            );
            let e = GameRow {
                playtime_min: 57,
                ..row(2)
            };
            assert_eq!(format_playtime(57), "1.0 小時"); // cjk-ok: zh-TW wording
            assert_eq!(
                ids(std::slice::from_ref(&e), &hours(Some(1), None), &ctx),
                [2]
            );
        });
    }

    /// The percentage GetItems gives is shown as it is, and the filter threshold compares the same
    /// value.
    #[test]
    fn store_percent_is_shown_and_filtered_as_given() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::format_review;
            use crate::fetch::parse::parse_store_item;
            let ctx = FilterContext::default();
            for total in [10, 25, 32, 99, 1290] {
                for pct in 0..=100u8 {
                    let json = format!(
                        r#"{{"id":1,"success":1,"reviews":{{"summary_filtered":{{"review_count":{total},"percent_positive":{pct}}}}}}}"#
                    );
                    let review = parse_store_item(&json).unwrap().unwrap().review;
                    let text = format_review(review.as_ref().unwrap());
                    assert!(
                        text.starts_with(&format!("{pct}%")),
                        "{total} reviews, {pct}%: {text}"
                    );
                    let r = GameRow { review, ..row(1) };
                    for (min, want) in [(pct, 1), (pct + 1, 0)] {
                        let f = Filter {
                            min_rating: Some(min),
                            ..Filter::default()
                        };
                        let shown = ids(std::slice::from_ref(&r), &f, &ctx).len();
                        assert_eq!(shown, want, "{total} reviews, {pct}%, threshold {min}");
                    }
                }
            }
        });
    }

    /// Goes through data whose percentage is worked out from review counts: every row matches a
    /// filter with its own shown percentage as the threshold.
    #[test]
    fn rating_threshold_never_excludes_its_own_displayed_percent() {
        with_lang(Lang::ZhTw, || {
            use crate::app::format::format_review;
            let ctx = FilterContext::default();
            for total in 10..=600u32 {
                for pct in 0..=100u64 {
                    let positive = ((u64::from(total) * pct + 50) / 100) as u32;
                    let r = reviewed(1, positive, total);
                    let text = format_review(r.review.as_ref().unwrap());
                    let shown: u8 = text[..text.find('%').unwrap()].parse().unwrap();
                    let f = Filter {
                        min_rating: Some(shown),
                        ..Filter::default()
                    };
                    assert_eq!(
                        ids(std::slice::from_ref(&r), &f, &ctx),
                        [1],
                        "{positive}/{total}"
                    );
                }
            }
        });
    }

    /// "At least 0 reviews" excludes no game, including GetItems answering 0 (parsed as no reviews)
    /// and games not fetched yet.
    #[test]
    fn min_reviews_zero_keeps_every_row() {
        use crate::fetch::parse::parse_store_item;
        let s = parse_store_item(
            r#"{"id":5,"success":1,"reviews":{"summary_filtered":{"review_count":0,"percent_positive":0}}}"#,
        )
        .unwrap()
        .unwrap();
        let rows = [
            GameRow {
                review: s.review,
                ..row(5)
            },
            reviewed(6, 3, 4),
            row(7),
        ];
        let f = Filter {
            min_reviews: Some(0),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [5, 6, 7]);
        let f = Filter {
            min_reviews: Some(1),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [6],
            "1 or more still excludes 0"
        );
    }

    /// When the release year "from" is above "to", it counts as [small, large], so the table is not
    /// empty.
    #[test]
    fn reversed_year_range_is_swapped() {
        let mid = |y: i32| {
            Local
                .with_ymd_and_hms(y, 6, 15, 12, 0, 0)
                .unwrap()
                .timestamp()
        };
        let rows = [
            GameRow {
                release_ts: Some(mid(2010)),
                ..row(1)
            },
            GameRow {
                release_ts: Some(mid(2020)),
                ..row(2)
            },
            GameRow {
                release_ts: Some(mid(2030)),
                ..row(3)
            },
        ];
        let f = Filter {
            year_from: Some(2025),
            year_to: Some(2015),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [2]);
        let f = Filter {
            year_from: Some(2015),
            year_to: Some(2025),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [2],
            "the same result in the right order"
        );
    }

    /// Both ends count, and a day that a game keeps after its status changed does not.
    #[test]
    fn only_games_in_the_queue() {
        let mut rows = [row(1), row(2), row(3)];
        rows[1].queue = Some(1);
        let mut f = Filter::default();
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [1, 2, 3]);
        f.queued_only = true;
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [2]);
    }

    #[test]
    fn finish_days_are_filtered_by_a_range() {
        use crate::notes::NoteStatus;
        let day = |text: &str| Some(text.parse::<NaiveDate>().unwrap());
        let with = |appid, status, finished_on| {
            let mut r = row(appid);
            r.note.status = Some(status);
            r.note.finished_on = finished_on;
            r
        };
        let rows = [
            with(1, NoteStatus::Finished, day("2025-12-31")),
            with(2, NoteStatus::Finished, day("2026-01-01")),
            with(3, NoteStatus::Finished, day("2026-12-31")),
            with(4, NoteStatus::Finished, None),
            with(5, NoteStatus::Playing, day("2026-06-01")),
            row(6),
        ];
        for (from, to, want) in [
            (None, None, &[1, 2, 3, 4, 5, 6][..]),
            (day("2026-01-01"), None, &[2, 3]),
            (None, day("2026-01-01"), &[1, 2]),
            (day("2026-01-01"), day("2026-12-31"), &[2, 3]),
            // The wrong way round.
            (day("2026-12-31"), day("2026-01-01"), &[2, 3]),
        ] {
            let f = Filter {
                finished_from: from,
                finished_to: to,
                ..Filter::default()
            };
            assert_eq!(ids(&rows, &f, &FilterContext::default()), want, "{f:?}");
        }
        let f: Filter = serde_json::from_str(r#"{"finished_to": "2026-02-01"}"#).unwrap();
        assert_eq!((f.finished_from, f.finished_to), (None, day("2026-02-01")));
        let json = serde_json::to_value(&f).unwrap();
        assert_eq!(json["finished_to"], "2026-02-01");
        assert!(json["finished_from"].is_null());
    }

    /// From and to of playtime and achievement completion given the wrong way round also count as
    /// [small, large].
    #[test]
    fn reversed_hours_and_achievement_ranges_are_swapped() {
        let with = |appid, hours: u32, unlocked| GameRow {
            playtime_min: hours * 60,
            achievements: Some(crate::model::Achievements {
                unlocked,
                total: 100,
            }),
            ..row(appid)
        };
        let rows = [with(1, 5, 30), with(2, 15, 50), with(3, 25, 70)];
        let ctx = FilterContext::default();
        for (hours_min, hours_max) in [(20, 10), (10, 20)] {
            let f = Filter {
                hours_min: Some(hours_min),
                hours_max: Some(hours_max),
                ..Filter::default()
            };
            assert_eq!(
                ids(&rows, &f, &ctx),
                [2],
                "{hours_min} to {hours_max} hours"
            );
        }
        for (achievements_min, achievements_max) in [(60, 40), (40, 60)] {
            let f = Filter {
                achievements_min: Some(achievements_min),
                achievements_max: Some(achievements_max),
                ..Filter::default()
            };
            assert_eq!(
                ids(&rows, &f, &ctx),
                [2],
                "{achievements_min}% to {achievements_max}%"
            );
        }
    }

    /// A made-up time zone that changes its offset at one moment: before `at` (UTC seconds) it is
    /// before, after it after (seconds).
    fn zone_year(at: i64, before: i32, after: i32) -> impl Fn(i64) -> Option<i32> {
        move |ts| {
            let offset = if ts < at { before } else { after };
            chrono::FixedOffset::east_opt(offset)
                .unwrap()
                .timestamp_opt(ts, 0)
                .single()
                .map(|d| d.year())
        }
    }

    fn utc(y: i32, m: u32, d: u32) -> i64 {
        chrono::Utc
            .with_ymd_and_hms(y, m, d, 0, 0, 0)
            .unwrap()
            .timestamp()
    }

    /// With time boundaries, the result for each row is the same as "work out the year first, then
    /// compare"; including clock changes over the new year, years given the wrong way round and
    /// extreme years.
    #[test]
    fn release_range_matches_year_comparison() {
        type YearOf = Box<dyn Fn(i64) -> Option<i32>>;
        const H: i32 = 3_600;
        let new_year = utc(2020, 1, 1);
        let zones: Vec<(&str, YearOf)> = vec![
            ("local", Box::new(release_year)),
            ("UTC", Box::new(zone_year(0, 0, 0))),
            ("+14", Box::new(zone_year(0, 14 * H, 14 * H))),
            ("-12", Box::new(zone_year(0, -12 * H, -12 * H))),
            (
                "1/1 00:00 does not exist",
                Box::new(zone_year(new_year, 0, H)),
            ),
            (
                "1/1 00:00 set back to 23:00",
                Box::new(zone_year(new_year, 0, -H)),
            ),
            (
                "1/1 00:00 of +8 does not exist",
                Box::new(zone_year(new_year - 8 * 3_600, 8 * H, 9 * H)),
            ),
        ];
        let mut stamps = vec![i64::MIN, i64::MAX, MIN_TS - 1, MIN_TS, MAX_TS, MAX_TS + 1];
        for y in [1969, 1970, 2015, 2019, 2020, 2021, 2100, 2101] {
            let start = utc(y, 1, 1);
            for minutes in (-30 * 60..=30 * 60).step_by(15) {
                stamps.extend([-1, 0, 1].map(|s| start + minutes * 60 + s));
            }
            stamps.push(utc(y, 7, 1));
        }
        let years = [
            None,
            Some(i32::MIN),
            Some(-262_143),
            Some(1970),
            Some(2015),
            Some(2020),
            Some(2100),
            Some(262_142),
            Some(262_143),
            Some(i32::MAX),
        ];
        for (zone, year_of) in &zones {
            for from in years {
                for to in years {
                    let range = release_range(from, to, year_of);
                    let (lo, hi) = match (from, to) {
                        (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
                        both => both,
                    };
                    for &ts in &stamps {
                        let year = year_of(ts);
                        assert_eq!(
                            range.as_ref().is_none_or(|r| r.contains(&ts)),
                            at_least(year, lo) && at_most(year, hi),
                            "{zone}: {from:?} to {to:?}, time {ts}"
                        );
                    }
                }
            }
        }
    }

    /// Without a year condition no time is converted.
    #[test]
    fn release_range_without_years_converts_nothing() {
        let range = release_range(None, None, |_| panic!("no year should be converted"));
        assert_eq!(range, None);
    }

    #[test]
    fn achievement_range_uses_displayed_percent() {
        use crate::model::Achievements;
        let with = |appid, unlocked, total| GameRow {
            achievements: Some(Achievements { unlocked, total }),
            ..row(appid)
        };
        let rows = vec![
            with(1, 0, 10),
            with(2, 199, 200), // shows 99%
            with(3, 10, 10),
            with(4, 1, 3), // shows 33%
            row(5),        // no data
        ];
        let ctx = FilterContext::default();
        let range = |min: Option<u8>, max: Option<u8>| Filter {
            achievements_min: min,
            achievements_max: max,
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &range(Some(33), None), &ctx),
            [2, 3, 4],
            "ends included"
        );
        assert_eq!(
            ids(&rows, &range(None, Some(99)), &ctx),
            [1, 2, 4],
            "no data does not match"
        );
        assert_eq!(ids(&rows, &range(Some(1), Some(99)), &ctx), [2, 4]);
        assert_eq!(ids(&rows, &range(Some(0), None), &ctx), [1, 2, 3, 4]);
        assert_eq!(range(Some(1), Some(99)).extra_count(), 2);
    }

    #[test]
    fn hidden_statuses_hide_any_match_but_keep_unset() {
        use crate::notes::NoteStatus::{Abandoned, Finished, Playing, Want};
        let with = |appid, s| {
            let mut r = row(appid);
            r.note.status = s;
            r
        };
        let rows = vec![
            with(1, Some(Want)),
            with(2, Some(Playing)),
            with(3, Some(Finished)),
            with(4, Some(Abandoned)),
            with(5, None),
        ];
        let f = Filter {
            hidden_statuses: vec![Finished, Abandoned],
            ..Filter::default()
        };
        let ctx = FilterContext::default();
        assert_eq!(ids(&rows, &f, &ctx), [1, 2, 5], "not set is not hidden");
        assert_eq!(f.extra_count(), 2);
        let mut cleared = f.clone();
        cleared.clear_extra();
        assert!(cleared.hidden_statuses.is_empty());
        let saved = serde_json::to_string(&f).unwrap();
        assert!(
            saved.contains(r#""hidden_statuses":["finished","abandoned"]"#),
            "{saved}"
        );
        let old: Filter = serde_json::from_str(r#"{"unplayed_only":false}"#).unwrap();
        assert!(
            old.hidden_statuses.is_empty(),
            "older settings lack this field"
        );
    }

    #[test]
    fn sale_and_price_limit_need_price_data() {
        use crate::model::Price;
        let priced = |appid, final_cents, discount_pct| GameRow {
            price_wanted: true,
            price: Some(Price {
                region: Region::Tw,
                original_cents: 50_000,
                final_cents,
                discount_pct,
                updated: None,
            }),
            ..row(appid)
        };
        let rows = vec![
            priced(1, 39_900, 60),
            priced(2, 40_000, 0),
            priced(3, 0, 0), // free
            priced(4, 40_100, 10),
            row(5), // no price (owned or not fetched yet)
        ];
        let ctx = FilterContext::default();
        let sale = Filter {
            on_sale_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &sale, &ctx), [1, 4]);
        let cheap = Filter {
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(
            ids(&rows, &cheap, &ctx),
            [1, 2, 3],
            "ends included, free counts as 0"
        );
        let both = Filter {
            on_sale_only: true,
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &both, &ctx), [1]);
        assert_eq!(both.extra_count(), 2);
        assert_eq!(ids(&rows, &Filter::default(), &ctx), [1, 2, 3, 4, 5]);
    }

    /// A price limit applies only in the store region it was set in, and is not converted; in
    /// another region the note says why it is not applied.
    #[test]
    fn price_limit_applies_only_in_its_region() {
        use crate::model::Price;
        let priced = |appid, final_cents| GameRow {
            price_wanted: true,
            price: Some(Price {
                region: Region::Us,
                original_cents: final_cents,
                final_cents,
                discount_pct: 0,
                updated: None,
            }),
            ..row(appid)
        };
        let rows = vec![priced(1, 30_000), priced(2, 50_000), row(3)];
        let tw = FilterContext::default();
        let us = FilterContext {
            region: Region::Us,
            ..FilterContext::default()
        };
        // From before there were regions: set in Taiwan.
        let old = Filter {
            price_max: Some(400),
            ..Filter::default()
        };
        assert_eq!(old.price_max_region(), Some(Region::Tw));
        assert_eq!(ids(&rows, &old, &tw), [1]);
        assert_eq!(ids(&rows, &old, &us), [1, 2, 3], "not applied");
        assert_eq!(unavailable_note(&old, &tw), None);
        let in_us = Filter {
            price_region: Some(Region::Us),
            ..old.clone()
        };
        assert_eq!(ids(&rows, &in_us, &us), [1]);
        assert_eq!(unavailable_note(&in_us, &us), None);
        assert_eq!(ids(&rows, &in_us, &tw), [1, 2, 3]);
        with_lang(Lang::En, || {
            assert_eq!(
                unavailable_note(&old, &us).unwrap(),
                "(The price limit was set in New Taiwan dollars, so it is not applied in another \
                 store region)"
            );
            assert!(
                unavailable_note(&in_us, &tw)
                    .unwrap()
                    .contains("US dollars")
            );
            // With another condition that cannot be applied: both are explained.
            let both = Filter {
                installed_only: true,
                ..old.clone()
            };
            assert_eq!(
                unavailable_note(&both, &us).unwrap(),
                format!(
                    "{} {}",
                    t!("filter.no_install_data"),
                    unavailable_note(&old, &us).unwrap()
                )
            );
            assert_eq!(
                unavailable_note(&both, &tw).unwrap(),
                t!("filter.no_install_data")
            );
        });
        // A region without a limit changes nothing.
        let no_limit = Filter {
            price_region: Some(Region::Us),
            ..Filter::default()
        };
        assert_eq!(no_limit.price_max_region(), None);
        assert_eq!(ids(&rows, &no_limit, &tw), [1, 2, 3]);
        assert_eq!(unavailable_note(&no_limit, &tw), None);
    }

    #[test]
    fn at_low_filter_needs_a_recorded_low() {
        let trend = |at_low| {
            Some(PriceTrend {
                region: Region::Tw,
                low_cents: 100,
                low_at: 1,
                since: 1,
                at_low,
                dropped: true,
            })
        };
        let rows =
            [(1, trend(true)), (2, trend(false)), (3, None)].map(|(id, price_trend)| GameRow {
                price_trend,
                ..row(id)
            });
        let f = Filter {
            at_low_only: true,
            ..Filter::default()
        };
        assert_eq!(ids(&rows, &f, &FilterContext::default()), [1]);
    }

    #[test]
    fn extra_count_and_clear() {
        let mut f = Filter {
            unplayed_only: true,
            tag_ids: vec![19],
            installed_only: true,
            features: vec![12, 13],
            languages: vec![7],
            min_rating: Some(80),
            year_to: Some(2020),
            achievements_min: Some(50),
            ..Filter::default()
        };
        assert_eq!(f.extra_count(), 7);
        f.clear_extra();
        assert_eq!(f.extra_count(), 0);
        assert!(
            f.unplayed_only && f.tag_ids == [19],
            "the original conditions are untouched"
        );
        let mut f = Filter {
            name_query: "mag".into(),
            min_rating: Some(80),
            ..Filter::default()
        };
        f.clear_extra();
        assert_eq!(
            f.name_query, "mag",
            "the name search is not part of more filters"
        );
    }

    /// A game without a count never matches, not even "at least 0"; 0 players is a count.
    #[test]
    fn players_filter_needs_a_count() {
        let with = |appid, players| GameRow {
            players,
            ..row(appid)
        };
        let rows = [
            with(1, None),
            with(2, Some(0)),
            with(3, Some(99)),
            with(4, Some(100)),
        ];
        let matching = |min_players| {
            let f = Filter {
                min_players,
                ..Filter::default()
            };
            ids(&rows, &f, &FilterContext::default())
        };
        assert_eq!(matching(None), [1, 2, 3, 4]);
        assert_eq!(matching(Some(0)), [2, 3, 4]);
        assert_eq!(matching(Some(100)), [4]);
    }

    /// The local days on which the update conditions change over, with the first and last second of
    /// each; a game without a date matches neither.
    #[test]
    fn update_conditions_split_the_games_at_the_day_n_months_ago() {
        let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let at = |day: NaiveDate, h, m, s| {
            let time = day.and_hms_opt(h, m, s).unwrap();
            Some(Local.from_local_datetime(&time).unwrap().timestamp())
        };
        for (today, months, limit) in [
            (date(2026, 12, 22), 1, date(2026, 11, 22)),
            (date(2026, 12, 22), 12, date(2025, 12, 22)),
            (date(2026, 1, 15), 3, date(2025, 10, 15)),
            // The shorter month has no such day.
            (date(2026, 3, 31), 1, date(2026, 2, 28)),
            (date(2028, 3, 30), 1, date(2028, 2, 29)),
            (date(2026, 12, 22), 0, date(2026, 12, 22)),
        ] {
            let bounds = |within, not_for| {
                let f = Filter {
                    updated_within: within,
                    not_updated_for: not_for,
                    ..Filter::default()
                };
                Bounds::of(&f, today)
            };
            let within = bounds(Some(months), None);
            let not_for = bounds(None, Some(months));
            let next = limit.succ_opt().unwrap();
            for (time, recent) in [
                (at(limit.pred_opt().unwrap(), 12, 0, 0), false),
                (at(limit, 0, 0, 0), false),
                (at(limit, 23, 59, 59), false),
                (at(next, 0, 0, 0), true),
                (at(today.succ_opt().unwrap(), 12, 0, 0), true),
            ] {
                assert_eq!(within.update_matches(time), recent, "{today} {time:?}");
                assert_eq!(not_for.update_matches(time), !recent, "{today} {time:?}");
            }
            for none in [None, Some(i64::MAX)] {
                assert!(!within.update_matches(none) && !not_for.update_matches(none));
                assert!(bounds(None, None).update_matches(none), "no condition");
            }
        }
        // Longer ago than there are dates.
        let f = Filter {
            updated_within: Some(u32::MAX),
            ..Filter::default()
        };
        let all = Bounds::of(&f, date(2026, 12, 22));
        assert!(all.update_matches(Some(0)) && !all.update_matches(None));
    }

    /// The conditions count from today, and both together are a range.
    #[test]
    fn update_conditions_filter_the_rows() {
        let days_ago = |days: i64| Some(Local::now().timestamp() - days * 86_400);
        let rows = [
            (1, days_ago(5)),
            (2, days_ago(100)),
            (3, days_ago(800)),
            (4, None),
        ]
        .map(|(appid, last_update)| GameRow {
            last_update,
            ..row(appid)
        });
        let matching = |updated_within, not_updated_for| {
            let f = Filter {
                updated_within,
                not_updated_for,
                ..Filter::default()
            };
            ids(&rows, &f, &FilterContext::default())
        };
        assert_eq!(matching(None, None), [1, 2, 3, 4]);
        assert_eq!(matching(Some(1), None), [1]);
        assert_eq!(matching(Some(12), None), [1, 2]);
        assert_eq!(matching(None, Some(1)), [2, 3]);
        assert_eq!(matching(None, Some(12)), [3]);
        assert_eq!(matching(Some(12), Some(1)), [2]);
    }

    /// Each condition of "more filters" counts as 1; clearing only clears them, and the other
    /// filters are kept as they are.
    #[test]
    fn every_extra_condition_is_counted_and_cleared() {
        let base = Filter {
            unplayed_only: true,
            show_non_games: true,
            tag_ids: vec![19],
            tags_all: true,
            tag_excluded: vec![492],
            my_tags: vec!["short".into()],
            my_tags_all: true,
            my_tags_excluded: vec!["Deck".into()],
            legacy_tags: vec!["Indie".into()],
            name_query: "mag".into(),
            ..Filter::default()
        };
        assert_eq!(base.extra_count(), 0);
        let conditions: [fn(&mut Filter); 22] = [
            |f| f.installed_only = true,
            |f| f.hidden_statuses = vec![crate::notes::NoteStatus::Finished],
            |f| f.features = vec![12],
            |f| f.languages = vec![7],
            |f| f.min_rating = Some(80),
            |f| f.min_reviews = Some(100),
            |f| f.min_players = Some(100),
            |f| f.updated_within = Some(3),
            |f| f.not_updated_for = Some(12),
            |f| f.year_from = Some(2019),
            |f| f.year_to = Some(2020),
            |f| f.hours_min = Some(1),
            |f| f.hours_max = Some(2),
            |f| f.achievements_min = Some(10),
            |f| f.achievements_max = Some(90),
            |f| f.finished_from = Some(crate::days::FIRST_DAY),
            |f| f.finished_to = Some(crate::days::FIRST_DAY),
            |f| f.on_sale_only = true,
            |f| f.at_low_only = true,
            |f| f.at_target_only = true,
            |f| f.queued_only = true,
            |f| f.price_max = Some(500),
        ];
        for (i, set) in conditions.iter().enumerate() {
            let mut f = base.clone();
            set(&mut f);
            assert_eq!(f.extra_count(), 1, "condition {i}: {f:?}");
            f.clear_extra();
            assert_eq!(f, base, "condition {i}");
        }
    }

    #[test]
    fn a_renamed_tag_keeps_its_place_and_is_there_once() {
        let owned =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        for (list, from, to, want) in [
            (&["a", "B", "c"][..], "b", " D ", Some(&["a", "D", "c"][..])),
            (&["d", "B", "c"], "b", "D", Some(&["D", "c"])),
            (&["B", "x", "d"], "b", "D", Some(&["D", "x"])),
            (&["b"], "B", "B", Some(&["B"])),
            (&["a"], "b", "D", None),
        ] {
            for excluded in [false, true] {
                let mut f = Filter::default();
                let side = if excluded {
                    &mut f.my_tags_excluded
                } else {
                    &mut f.my_tags
                };
                *side = owned(list);
                assert_eq!(f.rename_my_tag(from, to), want.is_some(), "{list:?}");
                let (this, other) = if excluded {
                    (f.my_tags_excluded, f.my_tags)
                } else {
                    (f.my_tags, f.my_tags_excluded)
                };
                assert_eq!(this, owned(want.unwrap_or(list)));
                assert!(other.is_empty());
            }
        }
    }

    /// The new name can be left in the filter from a tag that was deleted, on the other side.
    #[test]
    fn a_renamed_tag_is_on_one_side_only() {
        let owned =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        for (from, to, renamed, other) in [
            ("a", "b", &["x", "b"][..], &["y"][..]),
            // Not in the filter: the leftover stays where it is.
            ("z", "b", &["x", "A"], &["B", "y"]),
        ] {
            let mut f = Filter {
                my_tags: owned(&["x", "A"]),
                my_tags_excluded: owned(&["B", "y"]),
                ..Filter::default()
            };
            f.rename_my_tag(from, to);
            assert_eq!(f.my_tags, owned(renamed));
            assert_eq!(f.my_tags_excluded, owned(other));
            let mut f = Filter {
                my_tags: owned(&["B", "y"]),
                my_tags_excluded: owned(&["x", "A"]),
                ..Filter::default()
            };
            f.rename_my_tag(from, to);
            assert_eq!(f.my_tags, owned(other));
            assert_eq!(f.my_tags_excluded, owned(renamed));
        }
    }

    #[test]
    fn old_settings_keep_same_results() {
        let old = r#"{"unplayed_only":true,"show_non_games":false,"tag_ids":[19]}"#;
        let f: Filter = serde_json::from_str(old).unwrap();
        assert_eq!(f.extra_count(), 0);
        assert!(!f.tags_all && f.tag_excluded.is_empty());
        let mut a = row(1);
        a.tags = vec![crate::model::Tag {
            id: 19,
            name: "動作".into(), // cjk-ok: zh-TW sample tag name
        }];
        let b = GameRow {
            playtime_min: 5,
            ..a.clone()
        };
        let mut c = row(4);
        c.tags = a.tags.clone();
        c.achievements = Some(crate::model::Achievements {
            unlocked: 1,
            total: 2,
        });
        let rows = vec![a, b, row(3), c];
        assert_eq!(f.achievements_min, None);
        assert_eq!(f.achievements_max, None);
        assert_eq!(
            ids(&rows, &f, &FilterContext::default()),
            [1, 4],
            "with or without achievement data, older settings are not affected"
        );
    }

    #[test]
    fn option_ids_match_steam_conditions() {
        with_lang(Lang::ZhTw, || {
            // The list is not sorted, so a HashSet is needed to catch repeats that are not next to
            // each other.
            let mut features = HashSet::new();
            for (n, label) in FEATURE_OPTIONS {
                assert!(
                    features.insert(n),
                    "repeated feature option number: {n} ({})",
                    label()
                );
            }
            let mut seen = HashSet::new();
            for (i, _) in LANGUAGE_OPTIONS {
                assert!((i as usize) < LANGUAGES.len());
                assert!(seen.insert(i));
            }
            assert_eq!(
                LANGUAGE_OPTIONS
                    .iter()
                    .find(|(i, _)| LANGUAGES[*i as usize] == "tchinese")
                    .unwrap()
                    .1(),
                "繁體中文" // cjk-ok: zh-TW wording
            );
            // Every feature option is known to Cond (not an unknown option that never matches).
            let all = AppMeta {
                deck: 3,
                steam_os: 3,
                machine: 3,
                frame: 3,
                controller: ControllerSupport::Full,
                categories: (1..=70).collect(),
                ..AppMeta::EMPTY
            };
            let metas: AppMetaMap = HashMap::from([(1, all)]);
            let ctx = FilterContext {
                region: Region::Tw,
                meta: Some(&metas),
                installed: None,
                friends: None,
            };
            for (n, label) in FEATURE_OPTIONS {
                let f = Filter {
                    features: vec![n],
                    ..Filter::default()
                };
                assert_eq!(ids(&[row(1)], &f, &ctx), [1], "{}", label());
            }
        });
    }

    /// Measurement: the time of one filter pass over 2,000 games with all conditions on. Run: cargo
    /// test --release -- --ignored filter_speed --nocapture
    #[test]
    #[ignore]
    fn filter_speed() {
        let mut metas = AppMetaMap::new();
        let rows: Vec<GameRow> = (0..2000)
            .map(|i| {
                metas.insert(i, meta(3, &[7, 0], &[2, 22]));
                GameRow {
                    review: Some(Review::from_counts("", 90, 100)),
                    release_ts: Some(1_600_000_000),
                    playtime_min: 30,
                    ..row(i)
                }
            })
            .collect();
        let inst: HashSet<u32> = (0..2000).collect();
        let ctx = FilterContext {
            region: Region::Tw,
            meta: Some(&metas),
            installed: Some(&inst),
            friends: None,
        };
        let f = Filter {
            installed_only: true,
            features: vec![12, 7, 6],
            languages: vec![7, 0],
            min_rating: Some(80),
            min_reviews: Some(10),
            year_from: Some(2000),
            year_to: Some(2030),
            hours_min: Some(0),
            hours_max: Some(100),
            ..Filter::default()
        };
        let start = std::time::Instant::now();
        let n = 100;
        for _ in 0..n {
            assert_eq!(filter_rows(&rows, &f, &ctx).len(), 2000);
        }
        println!("per filter pass {:?}", start.elapsed() / n);
    }

    #[test]
    fn option_labels() {
        let features = || FEATURE_OPTIONS.map(|(_, label)| label());
        assert_eq!(
            with_lang(Lang::ZhTw, features),
            [
                "Steam Deck 已驗證",       // cjk-ok: zh-TW wording
                "Steam Deck 可遊玩以上",   // cjk-ok: zh-TW wording
                "Steam Deck 未標示不支援", // cjk-ok: zh-TW wording
                "完整控制器支援",          // cjk-ok: zh-TW wording
                "部分控制器支援以上",      // cjk-ok: zh-TW wording
                "單人",                    // cjk-ok: zh-TW wording
                "多人",                    // cjk-ok: zh-TW wording
                "合作",                    // cjk-ok: zh-TW wording
                "同畫面／分割畫面",        // cjk-ok: zh-TW wording
                "Remote Play Together",
                "Steam 成就",     // cjk-ok: zh-TW wording
                "Steam 交換卡片", // cjk-ok: zh-TW wording
                "Steam 工作坊",   // cjk-ok: zh-TW wording
                "Steam 雲端",     // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            features(),
            [
                "Steam Deck Verified",
                "Steam Deck Playable or better",
                "Steam Deck not marked Unsupported",
                "Full controller support",
                "Partial controller support or better",
                "Single-player",
                "Multi-player",
                "Co-op",
                "Shared/split screen",
                "Remote Play Together",
                "Steam Achievements",
                "Steam Trading Cards",
                "Steam Workshop",
                "Steam Cloud",
            ]
        );
        let languages = || LANGUAGE_OPTIONS.map(|(_, label)| label());
        assert_eq!(
            with_lang(Lang::ZhTw, languages),
            [
                "繁體中文",             // cjk-ok: zh-TW wording
                "簡體中文",             // cjk-ok: zh-TW wording
                "英文",                 // cjk-ok: zh-TW wording
                "日文",                 // cjk-ok: zh-TW wording
                "韓文",                 // cjk-ok: zh-TW wording
                "德文",                 // cjk-ok: zh-TW wording
                "法文",                 // cjk-ok: zh-TW wording
                "義大利文",             // cjk-ok: zh-TW wording
                "西班牙文（西班牙）",   // cjk-ok: zh-TW wording
                "西班牙文（拉丁美洲）", // cjk-ok: zh-TW wording
                "葡萄牙文（葡萄牙）",   // cjk-ok: zh-TW wording
                "葡萄牙文（巴西）",     // cjk-ok: zh-TW wording
                "俄文",                 // cjk-ok: zh-TW wording
                "泰文",                 // cjk-ok: zh-TW wording
                "波蘭文",               // cjk-ok: zh-TW wording
                "丹麥文",               // cjk-ok: zh-TW wording
                "荷蘭文",               // cjk-ok: zh-TW wording
                "芬蘭文",               // cjk-ok: zh-TW wording
                "挪威文",               // cjk-ok: zh-TW wording
                "瑞典文",               // cjk-ok: zh-TW wording
                "匈牙利文",             // cjk-ok: zh-TW wording
                "捷克文",               // cjk-ok: zh-TW wording
                "羅馬尼亞文",           // cjk-ok: zh-TW wording
                "土耳其文",             // cjk-ok: zh-TW wording
                "保加利亞文",           // cjk-ok: zh-TW wording
                "希臘文",               // cjk-ok: zh-TW wording
                "阿拉伯文",             // cjk-ok: zh-TW wording
                "烏克蘭文",             // cjk-ok: zh-TW wording
                "越南文",               // cjk-ok: zh-TW wording
                "印尼文",               // cjk-ok: zh-TW wording
                "馬來文",               // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            languages(),
            [
                "Traditional Chinese",
                "Simplified Chinese",
                "English",
                "Japanese",
                "Korean",
                "German",
                "French",
                "Italian",
                "Spanish (Spain)",
                "Spanish (Latin America)",
                "Portuguese (Portugal)",
                "Portuguese (Brazil)",
                "Russian",
                "Thai",
                "Polish",
                "Danish",
                "Dutch",
                "Finnish",
                "Norwegian",
                "Swedish",
                "Hungarian",
                "Czech",
                "Romanian",
                "Turkish",
                "Bulgarian",
                "Greek",
                "Arabic",
                "Ukrainian",
                "Vietnamese",
                "Indonesian",
                "Malay",
            ]
        );
    }

    #[test]
    fn skipped_conditions_are_named() {
        let note = |installed_only, features: &[u32], languages: &[u32]| {
            let f = Filter {
                installed_only,
                features: features.to_vec(),
                languages: languages.to_vec(),
                ..Filter::default()
            };
            unavailable_note(&f, &FilterContext::default()).unwrap_or_default()
        };
        let notes = || {
            [
                note(false, &[], &[]),
                note(false, &[12], &[]),
                note(false, &[], &[7]),
                note(true, &[], &[]),
                note(true, &[12], &[]),
            ]
        };
        let zh = "（appinfo 讀不到，功能與硬體、語言條件暫不套用）"; // cjk-ok: zh-TW wording
        assert_eq!(
            with_lang(Lang::ZhTw, notes),
            [
                "",
                zh,
                zh,
                "（安裝資料讀不到，「已安裝」條件暫不套用）", // cjk-ok: zh-TW wording
                "（appinfo 讀不到，功能與硬體、語言條件暫不套用；安裝資料讀不到，「已安裝」條件暫不套用）", // cjk-ok: zh-TW wording
            ]
        );
        let en = "(appinfo cannot be read, so the feature, hardware and language filters \
                  are not applied)";
        assert_eq!(
            notes(),
            [
                "",
                en,
                en,
                "(The install data cannot be read, so the “Installed” filter is not applied)",
                "(appinfo and the install data cannot be read, so the feature, hardware, \
                 language and “Installed” filters are not applied)",
            ]
        );
    }
}
