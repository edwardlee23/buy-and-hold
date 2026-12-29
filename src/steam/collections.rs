//! Parses Steam's cloud-storage-namespace-1.json (the user's collections, read-only).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer};

use super::appinfo::{AppMeta, ControllerSupport};
use super::paths::read_text_with_retry;
use super::{ParseProblem, SteamError};
use crate::i18n::join;
use crate::state::Source;
use crate::t;

const FILE_NAME: &str = "cloud-storage-namespace-1.json";
const KEY_PREFIX: &str = "user-collections.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: String,
    /// A user collection with an empty name (or only spaces, or null) is skipped entirely and not shown, as in Steam;
    /// the built-in favorite and hidden use their id when the name is empty.
    pub name: String,
    /// Appids added by hand (minus those removed by hand).
    pub apps: Vec<u32>,
    /// Appids removed by hand; not listed in a dynamic collection even when they match its conditions.
    pub removed: Vec<u32>,
    /// Conditions of a dynamic collection (filterSpec in value); None for a regular collection.
    pub filter: Option<DynamicFilter>,
}

impl Collection {
    pub fn is_dynamic(&self) -> bool {
        self.filter.is_some()
    }

    /// Works out the members of a dynamic collection from the owned list (ascending, without duplicates), by the same rules as Steam:
    /// with any condition, the matching games are added, plus those added by hand, minus those removed by hand; with all conditions empty, only those added by hand.
    /// Returns None, without guessing, for a regular collection, or a dynamic collection with unsupported conditions or missing the local data its conditions need (known).
    pub fn dynamic_members(&self, games: &[GameFacts], known: Known) -> Option<Vec<u32>> {
        let f = self.filter.as_ref().filter(|f| f.computable(known))?;
        let mut ids: Vec<u32> = self.apps.clone();
        if f.has_conditions() {
            ids.extend(
                games
                    .iter()
                    .filter(|g| f.matches_in(g, known))
                    .map(|g| g.appid),
            );
        }
        ids.retain(|a| !self.removed.contains(a));
        ids.sort_unstable();
        ids.dedup();
        Some(ids)
    }
}

/// Data of one game that dynamic collection conditions look at (from the owned list, local play records, appinfo and install data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFacts<'a> {
    pub appid: u32,
    pub name: &'a str,
    /// Played: play time above 0, and a last played time (as in Steam; it ignores the last played time when play time is 0).
    pub played: bool,
    /// Installed locally (appmanifest StateFlags include "fully installed").
    pub installed: bool,
    /// Data from appinfo.vdf; None when appinfo has no such app, which counts as no tags, categories and so on.
    pub meta: Option<&'a AppMeta>,
}

/// One friend's game library (for the "friends" condition); states such as fetching or failed are held by Source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendLibrary {
    /// Appids the friend owns.
    Owned(HashSet<u32>),
    /// The friend's game library is not public.
    Private,
}

/// Friend game libraries by accountid; a friend without a record counts as being fetched.
/// When a fetch failed but there is a last result, the last result is used.
pub type FriendLibraries = BTreeMap<u32, Source<FriendLibrary>>;

/// Empty table used when there are no friend game libraries.
const NO_FRIENDS: &FriendLibraries = &BTreeMap::new();

/// Whether the data the conditions need is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known<'a> {
    /// appinfo.vdf has been read.
    pub appinfo: bool,
    /// Install data (libraryfolders.vdf and appmanifest) has been read.
    pub installed: bool,
    /// Friend game libraries fetched so far.
    pub friends: &'a FriendLibraries,
}

impl Known<'static> {
    /// All local data is there, but no friend game libraries.
    pub const ALL: Known<'static> = Known {
        appinfo: true,
        installed: true,
        friends: NO_FRIENDS,
    };
}

impl Default for Known<'_> {
    fn default() -> Self {
        Known {
            appinfo: false,
            installed: false,
            friends: NO_FRIENDS,
        }
    }
}

/// Empty data for apps that appinfo does not have.
static EMPTY_META: AppMeta = AppMeta::EMPTY;

/// Data a condition is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingData {
    AppInfo,
    Installed,
    /// A friend's game library is not public.
    FriendsPrivate,
    /// Fetching a friend's game library failed.
    FriendsFailed,
    /// Friend game libraries are still being fetched.
    FriendsLoading,
}

impl MissingData {
    /// What the collection menu shows behind the name, inside collection.dynamic_missing.
    pub fn label(self) -> String {
        match self {
            MissingData::AppInfo => t!("missing.appinfo"),
            MissingData::Installed => t!("missing.installed"),
            MissingData::FriendsPrivate => t!("missing.friends_private"),
            MissingData::FriendsFailed => t!("missing.friends_failed"),
            MissingData::FriendsLoading => t!("missing.friends_loading"),
        }
    }

    /// The whole reason, for the tooltip.
    pub fn reason(self) -> String {
        match self {
            MissingData::AppInfo => t!("missing.appinfo.reason"),
            MissingData::Installed => t!("missing.installed.reason"),
            MissingData::FriendsPrivate => t!("missing.friends_private.reason"),
            MissingData::FriendsFailed => t!("missing.friends_failed.reason"),
            MissingData::FriendsLoading => t!("missing.friends_loading.reason"),
        }
    }
}

/// A part of a filterSpec that this app cannot work out. Kept as it is and worded when shown:
/// the collections are not read again when the language changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// The format version.
    Version(u64),
    NoVersion,
    NoGroups,
    /// The search text.
    UnreadableSearch,
    /// A group (its position) that cannot be read, or whose options cannot.
    Unreadable(usize),
    /// The subscription services. The app has no data about them, so the options do not matter.
    Subscriptions,
    /// An option of another group.
    Option {
        group: usize,
        option: u64,
    },
}

impl Unsupported {
    /// What the user reads, as an item in a list.
    fn label(self) -> String {
        match self {
            Self::Version(version) => t!("condition.bad_version", version = version),
            Self::NoVersion => t!("condition.no_version"),
            Self::NoGroups => t!("condition.no_groups"),
            Self::UnreadableSearch => {
                t!("condition.unreadable", group = t!("condition.search_text"))
            }
            Self::Unreadable(group) => t!("condition.unreadable", group = group_name(group)),
            Self::Subscriptions => group_name(SUBSCRIPTION_GROUP),
            Self::Option {
                group: PLAY_STATE_GROUP,
                option,
            } => t!("condition.play_state", state = play_state_name(option)),
            Self::Option {
                group: FEATURE_GROUP,
                option,
            } => t!("condition.feature", feature = feature_name(option)),
            Self::Option { group, option } => t!(
                "condition.group_option",
                group = group_name(group),
                option = option
            ),
        }
    }
}

/// A single condition this program can work out. Matching follows the dynamic collection code of the Steam client (steamui).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    /// Play state: installed (video apps do not count).
    Installed,
    /// Play state: played (has play time and a last played time, see GameFacts::played).
    Played,
    /// Play state: never played.
    Unplayed,
    /// Option number in the features and hardware group (see feature_matches).
    Feature(u32),
    /// Store tag ID.
    StoreTag(u32),
    /// Steam language number (see appinfo::LANGUAGES).
    Language(u32),
    /// Accessibility group: store category ID.
    Category(u32),
    /// Friends group: the friend's accountid (32-bit); matches when the friend owns the game.
    Friend(u32),
}

impl Cond {
    fn needs_appinfo(self) -> bool {
        matches!(
            self,
            Cond::Feature(_) | Cond::StoreTag(_) | Cond::Language(_) | Cond::Category(_)
        )
    }

    /// Matching without friend data (friend conditions never match); for custom filters.
    pub fn matches_game(self, g: &GameFacts) -> bool {
        self.matches(g, NO_FRIENDS)
    }

    fn matches(self, g: &GameFacts, friends: &FriendLibraries) -> bool {
        let m = g.meta.unwrap_or(&EMPTY_META);
        match self {
            Cond::Installed => g.installed && m.kind.as_deref() != Some("video"),
            Cond::Played => g.played,
            Cond::Unplayed => !g.played,
            Cond::Feature(o) => feature_matches(o, m),
            Cond::StoreTag(t) => m.store_tags.contains(&t),
            Cond::Language(i) => i < 64 && (m.languages >> i) & 1 == 1,
            Cond::Category(c) => m.categories.contains(&c),
            // Steam also excludes apps "shared with you by this friend through family sharing"; this program's list holds only games you own,
            // so that never happens.
            Cond::Friend(a) => {
                matches!(friends.get(&a).and_then(Source::value),
                    Some(FriendLibrary::Owned(apps)) if apps.contains(&g.appid))
            }
        }
    }
}

/// Checks for each option in the features and hardware group (group 3); the numbers are store category IDs and compatibility categories (0 unknown, 1 unsupported,
/// 2 playable, 3 verified).
fn feature_matches(option: u32, m: &AppMeta) -> bool {
    let cat = |c: u32| m.categories.contains(&c);
    let any = |cs: &[u32]| cs.iter().any(|c| m.categories.contains(c));
    match option {
        1 => m.controller == ControllerSupport::Full || cat(28),
        2 => m.controller != ControllerSupport::None || any(&[28, 18]),
        4 => cat(29),
        5 => cat(30),
        6 => cat(22),
        7 => cat(2),
        8 => any(&[1, 36, 37, 27, 20, 24]),
        9 => any(&[9, 38, 39]),
        10 => cat(23),
        11 => cat(44),
        12 => m.deck >= 3,
        13 => m.deck >= 2,
        14 => m.deck != 1,
        16 => any(&[55, 56]),
        17 => cat(56),
        18 => any(&[57, 58]),
        19 => cat(58),
        20 => cat(59),
        21 => cat(60),
        22 => cat(61),
        23 => cat(62),
        24 => m.steam_os >= 2,
        25 => m.steam_os != 1,
        27 => any(&[39, 37, 24]),
        29 => m.machine >= 3,
        30 => m.machine >= 2,
        31 => m.machine != 1,
        32 => m.frame >= 3,
        33 => m.frame >= 2,
        34 => m.frame != 1,
        // 28 (any controller): Steam's matching does not handle this option, so it never matches.
        _ => false,
    }
}

/// The name of an unsupported option of the features and hardware group.
fn feature_name(option: u64) -> String {
    match option {
        3 => t!("condition.vr"),
        26 => t!("condition.non_vr"),
        o => t!("condition.option", option = o),
    }
}

/// The name of an unsupported option of the play state group.
fn play_state_name(option: u64) -> String {
    match option {
        2 => t!("condition.ready_to_play"),
        5 => t!("condition.runs_here"),
        6 => t!("condition.private"),
        7 => t!("condition.streamable"),
        o => t!("condition.option", option = o),
    }
}

/// A group of conditions: any matches (any) or all match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CondGroup {
    pub any: bool,
    pub conds: Vec<Cond>,
}

/// The groups are told apart by their position in filterGroups; version 2 of the format has 9.
const GROUPS: usize = 9;
const TYPE_GROUP: usize = 0;
const PLAY_STATE_GROUP: usize = 1;
const FEATURE_GROUP: usize = 2;
const GENRE_GROUP: usize = 3;
const STORE_TAG_GROUP: usize = 4;
const SUBSCRIPTION_GROUP: usize = 5;
const FRIEND_GROUP: usize = 6;
const LANGUAGE_GROUP: usize = 7;
const ACCESSIBILITY_GROUP: usize = 8;
/// "Steam Deck unsupported" in the features group: Steam removes it when it reads filterSpec.
const FEATURE_DECK_UNSUPPORTED: u64 = 15;
/// Largest option number in the features group.
const FEATURE_MAX: u64 = 34;

/// Conditions of a dynamic collection (filterSpec). Every group must pass; an empty group passes,
/// and within a group bAcceptUnion decides between any match and all match.
///
/// Steam ignores the "type" and "game type" groups when it works out dynamic collection members (they only affect "has conditions"),
/// and so does this.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DynamicFilter {
    /// Name search text (strSearchText), kept as it is, as in Steam.
    pub search: String,
    /// Condition groups to match (without empty groups and groups Steam ignores).
    pub groups: Vec<CondGroup>,
    /// There is search text or any group has options (groups Steam does not match included); with all empty, Steam lists only games added by hand.
    pub nonempty: bool,
    /// What this app cannot work out; unless it is empty, the members are not worked out.
    pub unsupported: Vec<Unsupported>,
}

impl DynamicFilter {
    pub fn is_supported(&self) -> bool {
        self.unsupported.is_empty()
    }

    /// The unsupported conditions as a list in the current language.
    pub fn unsupported_text(&self) -> String {
        let labels: Vec<String> = self.unsupported.iter().map(|u| u.label()).collect();
        join(&labels)
    }

    fn conds(&self) -> impl Iterator<Item = Cond> + '_ {
        self.groups.iter().flat_map(|g| g.conds.iter().copied())
    }

    /// Has conditions that look at appinfo.vdf (features, tags, languages, accessibility), or a search text, which
    /// is looked for in the sort name too. "Installed" does not count, though it leaves out videos by appinfo:
    /// a video too many is better than no collection.
    pub fn needs_appinfo(&self) -> bool {
        !self.search.is_empty() || self.conds().any(Cond::needs_appinfo)
    }

    /// Has an "installed" condition.
    pub fn needs_installed(&self) -> bool {
        self.conds().any(|c| c == Cond::Installed)
    }

    /// Has a "played" or "never played" condition.
    pub fn needs_playtime(&self) -> bool {
        (self.conds()).any(|c| matches!(c, Cond::Played | Cond::Unplayed))
    }

    /// Friend accountids in the "friends" conditions (ascending, without duplicates).
    pub fn friend_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .conds()
            .filter_map(|c| match c {
                Cond::Friend(a) => Some(a),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// The missing data; None when all is there. Friend game libraries are reported in the order not public, failed, being fetched.
    pub fn missing_data(&self, known: Known) -> Option<MissingData> {
        if self.needs_appinfo() && !known.appinfo {
            return Some(MissingData::AppInfo);
        }
        if self.needs_installed() && !known.installed {
            return Some(MissingData::Installed);
        }
        let states: Vec<Option<&Source<FriendLibrary>>> = self
            .friend_ids()
            .iter()
            .map(|a| known.friends.get(a))
            .collect();
        let values: Vec<Option<&FriendLibrary>> =
            states.iter().map(|s| s.and_then(Source::value)).collect();
        // No usable result, and none that will come by itself: failed (without a last result) or unavailable.
        let failed = |s: &Option<&Source<FriendLibrary>>| match s {
            Some(Source::Failed { last: None, .. } | Source::Unavailable(_)) => true,
            Some(
                Source::NotLoaded
                | Source::Loading { .. }
                | Source::Ready(_)
                | Source::Failed { last: Some(_), .. },
            )
            | None => false,
        };
        if values.contains(&Some(&FriendLibrary::Private)) {
            Some(MissingData::FriendsPrivate)
        } else if states.iter().any(failed) {
            Some(MissingData::FriendsFailed)
        } else if values
            .iter()
            .any(|v| !matches!(v, Some(FriendLibrary::Owned(_))))
        {
            Some(MissingData::FriendsLoading)
        } else {
            None
        }
    }

    /// All conditions are supported and the local data they need is there.
    pub fn computable(&self, known: Known) -> bool {
        self.is_supported() && self.missing_data(known).is_none()
    }

    /// Has search text or any condition; with all empty, Steam lists only games added by hand.
    pub fn has_conditions(&self) -> bool {
        self.nonempty
    }

    /// For tests: matching without friend conditions.
    #[cfg(test)]
    fn matches(&self, g: &GameFacts) -> bool {
        self.matches_in(g, Known::ALL)
    }

    /// Whether a game matches the conditions (not counting adds and removals by hand); friend conditions look at the friend game libraries in known.
    pub fn matches_in(&self, g: &GameFacts, known: Known) -> bool {
        let groups_ok = self.groups.iter().all(|gr| {
            if gr.any {
                gr.conds.iter().any(|c| c.matches(g, known.friends))
            } else {
                gr.conds.iter().all(|c| c.matches(g, known.friends))
            }
        });
        groups_ok && self.search_matches(g)
    }

    /// Search text: the appid is exactly the same, or the name (or the sort name) contains the search text, ignoring case.
    /// Steam also includes apps from the store's search suggestions, which this program cannot get.
    fn search_matches(&self, g: &GameFacts) -> bool {
        if self.search.is_empty() || g.appid.to_string() == self.search {
            return true;
        }
        let needle = self.search.to_lowercase();
        g.name.to_lowercase().contains(&needle)
            || g.meta
                .and_then(|m| m.sort_as.as_deref())
                .is_some_and(|s| s.contains(&needle))
    }
}

/// The name of the group at a position below GROUPS.
fn group_name(i: usize) -> String {
    match i {
        TYPE_GROUP => t!("condition.group.type"),
        PLAY_STATE_GROUP => t!("condition.group.play_state"),
        FEATURE_GROUP => t!("condition.group.features"),
        GENRE_GROUP => t!("condition.group.genre"),
        STORE_TAG_GROUP => t!("condition.group.store_tags"),
        SUBSCRIPTION_GROUP => t!("condition.group.subscriptions"),
        FRIEND_GROUP => t!("condition.group.friends"),
        LANGUAGE_GROUP => t!("condition.group.language"),
        _ => t!("condition.group.accessibility"),
    }
}

/// Parses filterSpec; parts not understood are recorded in unsupported, not taken as "no conditions".
/// A missing or null part has its default: no text, no options.
pub fn parse_filter_spec(spec: &serde_json::Value) -> DynamicFilter {
    use serde_json::Value as J;
    let mut f = DynamicFilter::default();
    match spec.get("nFormatVersion").and_then(J::as_u64) {
        Some(2) => {}
        Some(v) => {
            f.unsupported.push(Unsupported::Version(v));
            return f;
        }
        None => {
            f.unsupported.push(Unsupported::NoVersion);
            return f;
        }
    }
    let Some(groups) = spec.get("filterGroups").and_then(J::as_array) else {
        f.unsupported.push(Unsupported::NoGroups);
        return f;
    };
    f.search = match spec.get("strSearchText") {
        None | Some(J::Null) => String::new(),
        Some(J::String(text)) => text.clone(),
        Some(_) => {
            f.unsupported.push(Unsupported::UnreadableSearch);
            String::new()
        }
    };
    f.nonempty = !f.search.is_empty();
    // Steam reads only the first 9 groups.
    for (i, g) in groups.iter().enumerate().take(GROUPS) {
        let options: Option<Vec<u64>> = match g.get("rgOptions") {
            None | Some(J::Null) => Some(Vec::new()),
            Some(J::Array(a)) => a.iter().map(J::as_u64).collect(),
            Some(_) => None,
        };
        let any = match g.get("bAcceptUnion") {
            None | Some(J::Null) => Some(i == TYPE_GROUP),
            Some(any) => any.as_bool(),
        };
        // A group of another type has no fields, which must not look like an empty group.
        let (true, Some(mut options), Some(any)) = (g.is_object() || g.is_null(), options, any)
        else {
            f.unsupported.push(Unsupported::Unreadable(i));
            continue;
        };
        if i == FEATURE_GROUP {
            options.retain(|&o| o != FEATURE_DECK_UNSUPPORTED);
        }
        if options.is_empty() {
            continue;
        }
        f.nonempty = true;
        let mut conds = Vec::new();
        let as_u32 = |o: u64| u32::try_from(o).ok();
        for o in options {
            let cond = match i {
                TYPE_GROUP | GENRE_GROUP => continue,
                PLAY_STATE_GROUP => match o {
                    1 => Some(Cond::Installed),
                    3 => Some(Cond::Played),
                    4 => Some(Cond::Unplayed),
                    _ => None,
                },
                FEATURE_GROUP => match o {
                    3 | 26 => None,
                    1..=FEATURE_MAX => as_u32(o).map(Cond::Feature),
                    _ => None,
                },
                STORE_TAG_GROUP => as_u32(o).map(Cond::StoreTag),
                LANGUAGE_GROUP => as_u32(o)
                    .filter(|&l| (l as usize) < crate::steam::appinfo::LANGUAGES.len())
                    .map(Cond::Language),
                ACCESSIBILITY_GROUP => as_u32(o).map(Cond::Category),
                // Steam stores the friend's 32-bit accountid (not the SteamID64).
                FRIEND_GROUP => as_u32(o).map(Cond::Friend),
                _ => None,
            };
            match cond {
                Some(c) if !conds.contains(&c) => conds.push(c),
                Some(_) => {}
                None => f.unsupported.push(match i {
                    SUBSCRIPTION_GROUP => Unsupported::Subscriptions,
                    _ => Unsupported::Option {
                        group: i,
                        option: o,
                    },
                }),
            }
        }
        if !conds.is_empty() {
            f.groups.push(CondGroup { any, conds });
        }
    }
    f.unsupported.dedup();
    f
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    is_deleted: bool,
    value: Option<String>,
}

#[derive(Deserialize)]
struct Value {
    id: Option<String>,
    name: Option<String>,
    #[serde(default, deserialize_with = "app_ids")]
    added: Vec<u32>,
    #[serde(default, deserialize_with = "app_ids")]
    removed: Vec<u32>,
    #[serde(rename = "filterSpec")]
    filter_spec: Option<serde_json::Value>,
}

/// Appid array: elements not understood are skipped one by one, null counts as empty.
fn app_ids<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u32>, D::Error> {
    let items = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    Ok(items
        .iter()
        .filter_map(|v| u32::try_from(v.as_u64()?).ok())
        .collect())
}

/// Steam's built-in collections: kept even when the name is empty.
const BUILTIN_IDS: [&str; 2] = ["favorite", "hidden"];

/// Parses the file text; this function does not know the path: errors carry only the file name, and load_collections adds the full path.
/// Returns Err only when the outer layer of the whole file is broken; a single collection in the wrong format is skipped alone, and items that are not collections are not checked.
pub fn parse_collections(json: &str) -> Result<Vec<Collection>, SteamError> {
    let pairs: Vec<(String, serde_json::Value)> = serde_json::from_str(json).map_err(|e| {
        SteamError::Parse(PathBuf::from(FILE_NAME), ParseProblem::Text(e.to_string()))
    })?;
    let mut out = Vec::new();
    for (key, raw_entry) in pairs {
        let Some(suffix) = key.strip_prefix(KEY_PREFIX) else {
            continue;
        };
        let Ok(entry) = serde_json::from_value::<Entry>(raw_entry) else {
            continue;
        };
        if entry.is_deleted {
            continue;
        }
        let Some(raw) = entry.value else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let id = v.id.unwrap_or_else(|| suffix.to_string());
        let name = match v.name.filter(|n| !n.trim().is_empty()) {
            Some(n) => n,
            // Steam does not show collections with an empty name; they are skipped here too (not listed, not in the union).
            None if !BUILTIN_IDS.contains(&id.as_str()) => continue,
            None => id.clone(),
        };
        let apps = v
            .added
            .iter()
            .copied()
            .filter(|a| !v.removed.contains(a))
            .collect();
        out.push(Collection {
            id,
            name,
            apps,
            removed: v.removed,
            filter: v.filter_spec.as_ref().map(parse_filter_spec),
        });
    }
    Ok(out)
}

/// Path of the given account's collections file.
pub fn collections_path(root: &Path, account_id: u32) -> PathBuf {
    root.join("userdata")
        .join(account_id.to_string())
        .join("config")
        .join("cloudstorage")
        .join(FILE_NAME)
}

/// Reads the given account's collections.
pub fn load_collections(root: &Path, account_id: u32) -> Result<Vec<Collection>, SteamError> {
    let path = collections_path(root, account_id);
    let text = read_text_with_retry(&path)?;
    parse_collections(&text).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

/// Removes the appids put in the "hidden" collection: Steam moves them out of the library, and they show only when "hidden" is chosen.
pub fn remove_hidden(ids: &mut Vec<u32>, cols: &[Collection]) {
    if let Some(hidden) = cols.iter().find(|c| c.id == "hidden") {
        let hidden: HashSet<u32> = hidden.apps.iter().copied().collect();
        ids.retain(|a| !hidden.contains(a));
    }
}

/// Union of the appids of all collections: hidden games removed, without duplicates, in ascending order.
/// A dynamic collection adds its matching games only when there is an owned list (games) and all its conditions can be worked out (see dynamic_members);
/// when they cannot, it still includes those added by hand (minus those removed by hand), which are always members.
pub fn union_apps(cols: &[Collection], games: Option<&[GameFacts]>, known: Known) -> Vec<u32> {
    let mut apps: Vec<u32> = cols
        .iter()
        .flat_map(|c| {
            if c.is_dynamic() {
                games
                    .and_then(|g| c.dynamic_members(g, known))
                    .unwrap_or_else(|| c.apps.clone())
            } else {
                c.apps.clone()
            }
        })
        .collect();
    remove_hidden(&mut apps, cols);
    apps.sort_unstable();
    apps.dedup();
    apps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    const SAMPLE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cloud-storage-namespace-1.json"
    ));

    fn find<'a>(cols: &'a [Collection], id: &str) -> &'a Collection {
        cols.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn parse_collections_skips_deleted_and_non_collections() {
        let cols = parse_collections(SAMPLE).unwrap();
        let ids: Vec<&str> = cols.iter().map(|c| c.id.as_str()).collect();
        // uc-abc has an empty name: Steam does not show it, so it is skipped here too.
        assert_eq!(
            ids,
            [
                "favorite",
                "hidden",
                "uc-act",
                "uc-dyn",
                "uc-unplayed",
                "uc-tagged"
            ]
        );
        assert!(find(&cols, "uc-dyn").is_dynamic());
        assert!(!find(&cols, "uc-act").is_dynamic());
    }

    #[test]
    fn removed_apps_are_excluded() {
        let cols = parse_collections(SAMPLE).unwrap();
        let c = find(&cols, "uc-act");
        assert_eq!(c.name, "動作"); // cjk-ok: collection name in the fixture
        assert_eq!(c.apps, vec![10, 30]);
    }

    #[test]
    fn union_excludes_hidden_and_dedups() {
        let mut cols = parse_collections(SAMPLE).unwrap();
        // Put 70, which is only in the hidden collection, there: it would show up if the hidden collection were not excluded.
        cols.iter_mut()
            .find(|c| c.id == "hidden")
            .unwrap()
            .apps
            .push(70);
        // Without an owned list a dynamic collection's members cannot be worked out, so only 50 added by hand is included (60 removed by hand is not).
        // 10 is in both uc-act and the hidden collection: not listed either.
        assert_eq!(union_apps(&cols, None, Known::ALL), vec![30, 50]);
    }

    #[test]
    fn truncated_json_is_err_not_panic() {
        let half = &SAMPLE[..SAMPLE.floor_char_boundary(SAMPLE.len() / 2)];
        assert!(matches!(
            parse_collections(half),
            Err(SteamError::Parse(..))
        ));
    }

    #[test]
    fn unnamed_collections_are_omitted() {
        let json = r#"[
            ["user-collections.uc-a", {"value": "{\"id\":\"uc-a\",\"name\":null,\"added\":[1]}"}],
            ["user-collections.uc-n", {"value": "{\"id\":\"uc-n\",\"name\":\"Named\",\"added\":[3]}"}],
            ["user-collections.uc-b", {"value": "{\"id\":\"uc-b\",\"added\":[2]}"}],
            ["user-collections.uc-c", {"value": "{\"id\":\"uc-c\",\"name\":\"\",\"added\":[4]}"}],
            ["user-collections.uc-s", {"value": "{\"id\":\"uc-s\",\"name\":\"  \",\"added\":[5]}"}],
            ["user-collections.uc-m", {"value": "{\"id\":\"uc-m\",\"name\":\"Second\",\"added\":[6]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        let pairs: Vec<(&str, &str)> = cols
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(pairs, [("uc-n", "Named"), ("uc-m", "Second")]);
        assert_eq!(union_apps(&cols, None, Known::ALL), vec![3, 6]);
    }

    #[test]
    fn builtins_with_empty_name_are_kept() {
        let json = r#"[
            ["user-collections.favorite", {"value": "{\"id\":\"favorite\",\"name\":\"\",\"added\":[1]}"}],
            ["user-collections.hidden", {"value": "{\"id\":\"hidden\",\"added\":[2]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        let pairs: Vec<(&str, &str)> = cols
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(pairs, [("favorite", "favorite"), ("hidden", "hidden")]);
    }

    #[test]
    fn odd_non_collection_entry_is_ignored() {
        let json = r#"[
            ["showcases.9", {"is_deleted": "maybe", "value": 42}],
            ["user-collections.uc-a", {"value": "{\"id\":\"uc-a\",\"name\":\"A\",\"added\":[1]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].id, "uc-a");
    }

    /// Steam may keep the content after a collection is deleted, so only is_deleted counts.
    #[test]
    fn deleted_collection_with_value_is_skipped() {
        let json = r#"[
            ["user-collections.uc-a", {"is_deleted": true, "value": "{\"id\":\"uc-a\",\"name\":\"A\",\"added\":[1]}"}],
            ["user-collections.uc-b", {"is_deleted": false, "value": "{\"id\":\"uc-b\",\"name\":\"B\",\"added\":[2]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        let ids: Vec<&str> = cols.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["uc-b"]);
    }

    /// Appids not understood are skipped one by one, null counts as empty, so the whole collection does not vanish.
    #[test]
    fn odd_appids_are_skipped_one_by_one() {
        let apps = |added: &str, removed: &str| {
            let value =
                format!(r#"{{"id":"uc-a","name":"A","added":{added},"removed":{removed}}}"#);
            let json = serde_json::json!([["user-collections.uc-a", { "value": value }]]);
            let mut cols = parse_collections(&json.to_string()).unwrap();
            let col = cols.pop().expect("the collection should stay");
            (col.apps, col.removed)
        };
        for odd in ["-1", "4294967296", "\"30\"", "30.0", "null"] {
            let list = format!("[10,{odd},20]");
            assert_eq!(apps(&list, "[]"), (vec![10, 20], vec![]), "added has {odd}");
            assert_eq!(
                apps("[10,40]", &list),
                (vec![40], vec![10, 20]),
                "removed has {odd}"
            );
        }
        assert_eq!(apps("null", "[5]"), (vec![], vec![5]));
        assert_eq!(apps("[10]", "null"), (vec![10], vec![]));
    }

    #[test]
    fn broken_collection_skips_only_itself() {
        let json = r#"[
            ["user-collections.uc-bad", {"value": "{not json"}],
            ["user-collections.uc-odd", {"value": 7}],
            ["user-collections.uc-types", {"value": "{\"id\":\"uc-types\",\"added\":\"x\"}"}],
            ["user-collections.uc-a", {"value": "{\"id\":\"uc-a\",\"name\":\"A\",\"added\":[1]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        let ids: Vec<&str> = cols.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["uc-a"]);
    }

    fn game(appid: u32, name: &'static str, played: bool) -> GameFacts<'static> {
        GameFacts {
            appid,
            name,
            played,
            installed: false,
            meta: None,
        }
    }

    /// Appinfo data for tests (leaked as 'static, used only in tests).
    fn leak(m: AppMeta) -> &'static AppMeta {
        Box::leak(Box::new(m))
    }

    fn tagged(
        appid: u32,
        name: &'static str,
        played: bool,
        store_tags: &'static [u32],
    ) -> GameFacts<'static> {
        GameFacts {
            meta: Some(leak(AppMeta {
                store_tags: store_tags.to_vec(),
                ..AppMeta::default()
            })),
            ..game(appid, name, played)
        }
    }

    fn ids(games: &[GameFacts], f: &DynamicFilter) -> Vec<u32> {
        games
            .iter()
            .filter(|g| f.matches(g))
            .map(|g| g.appid)
            .collect()
    }

    /// Invented owned list: 50 is added by hand, 60 removed by hand; the tag IDs are invented too.
    fn owned() -> Vec<GameFacts<'static>> {
        vec![
            tagged(40, "Alpha Quest", false, &[19, 492]),
            tagged(50, "Beta Racer", true, &[699]),
            tagged(60, "Gamma Story", false, &[19]),
            tagged(70, "Delta Alpha", true, &[492]),
        ]
    }

    /// Builds a filterSpec of format version 2 with 9 condition groups.
    fn spec(search: &str, groups: &[(usize, &[u64], bool)]) -> serde_json::Value {
        let mut g: Vec<serde_json::Value> = (0..9)
            .map(|i| serde_json::json!({"rgOptions": [], "bAcceptUnion": i == 0}))
            .collect();
        for &(i, opts, any) in groups {
            g[i] = serde_json::json!({"rgOptions": opts, "bAcceptUnion": any});
        }
        serde_json::json!({
            "nFormatVersion": 2,
            "strSearchText": search,
            "filterGroups": g,
            "setSuggestions": {}
        })
    }

    #[test]
    fn fixture_dynamic_filters_are_parsed() {
        let cols = parse_collections(SAMPLE).unwrap();
        let unplayed = find(&cols, "uc-unplayed").filter.as_ref().unwrap();
        assert!(unplayed.is_supported(), "{:?}", unplayed.unsupported);
        let tags = find(&cols, "uc-tagged").filter.as_ref().unwrap();
        assert!(tags.is_supported(), "{:?}", tags.unsupported);
        assert_eq!(
            tags.groups,
            [CondGroup {
                any: false,
                conds: vec![Cond::StoreTag(19)]
            }]
        );
        // Conditions without filterGroups are not understood and cannot be taken as "no conditions".
        let odd = find(&cols, "uc-dyn").filter.as_ref().unwrap();
        assert!(!odd.is_supported());
    }

    #[test]
    fn unplayed_dynamic_members_follow_added_and_removed() {
        let cols = parse_collections(SAMPLE).unwrap();
        let c = find(&cols, "uc-unplayed");
        // 40 never played; 50 played but added by hand; 60 never played but removed by hand.
        assert_eq!(c.dynamic_members(&owned(), Known::ALL), Some(vec![40, 50]));
    }

    #[test]
    fn unsupported_dynamic_has_no_members() {
        let cols = parse_collections(SAMPLE).unwrap();
        assert_eq!(
            find(&cols, "uc-dyn").dynamic_members(&owned(), Known::ALL),
            None
        );
        assert_eq!(
            find(&cols, "uc-act").dynamic_members(&owned(), Known::ALL),
            None
        );
    }

    #[test]
    fn tag_dynamic_members_need_tag_data() {
        let cols = parse_collections(SAMPLE).unwrap();
        let c = find(&cols, "uc-tagged");
        // No appinfo tag data: cannot be worked out, and must not be taken as no game matching.
        assert_eq!(c.dynamic_members(&owned(), Known::default()), None);
        assert_eq!(c.dynamic_members(&owned(), Known::ALL), Some(vec![40, 60]));
    }

    #[test]
    fn play_state_union_and_intersection() {
        let any = parse_filter_spec(&spec("", &[(1, &[3, 4], true)]));
        let all = parse_filter_spec(&spec("", &[(1, &[3, 4], false)]));
        let played = parse_filter_spec(&spec("", &[(1, &[3], false)]));
        let ids = |f: &DynamicFilter| -> Vec<u32> {
            owned()
                .iter()
                .filter(|g| f.matches(g))
                .map(|g| g.appid)
                .collect()
        };
        assert_eq!(ids(&any), [40, 50, 60, 70]);
        assert!(ids(&all).is_empty());
        assert_eq!(ids(&played), [50, 70]);
    }

    #[test]
    fn search_text_matches_name_case_insensitive_or_appid() {
        let f = parse_filter_spec(&spec("alpha", &[]));
        assert!(f.is_supported());
        let hit: Vec<u32> = owned()
            .iter()
            .filter(|g| f.matches(g))
            .map(|g| g.appid)
            .collect();
        assert_eq!(hit, [40, 70]);
        let by_id = parse_filter_spec(&spec("60", &[]));
        assert!(by_id.matches(&game(60, "Gamma Story", false)));
        assert!(!by_id.matches(&game(40, "Alpha Quest", false)));
    }

    #[test]
    fn empty_filter_keeps_only_added_apps() {
        let c = Collection {
            id: "uc-x".into(),
            name: "X".into(),
            apps: vec![50],
            removed: Vec::new(),
            filter: Some(parse_filter_spec(&spec("", &[]))),
        };
        assert_eq!(c.dynamic_members(&owned(), Known::ALL), Some(vec![50]));
    }

    fn labels(f: &DynamicFilter) -> Vec<String> {
        f.unsupported.iter().map(|u| u.label()).collect()
    }

    #[test]
    fn unsupported_conditions_are_listed() {
        with_lang(Lang::ZhTw, || {
            let f = parse_filter_spec(&spec(
                "",
                &[(1, &[1, 3], true), (2, &[7], false), (4, &[19], true)],
            ));
            assert!(f.is_supported(), "{:?}", f.unsupported);
            let f = parse_filter_spec(&spec(
                "",
                &[
                    (1, &[2, 5, 6, 7], true),
                    (2, &[3, 26, 35], false),
                    (4, &[u64::MAX], true),
                    (5, &[4000], true),
                    (7, &[40], true),
                ],
            ));
            assert_eq!(
                labels(&f),
                [
                    "遊玩狀態：可立即遊玩".to_string(),       // cjk-ok: zh-TW wording
                    "遊玩狀態：可在此平台執行".to_string(),   // cjk-ok: zh-TW wording
                    "遊玩狀態：私人".to_string(),             // cjk-ok: zh-TW wording
                    "遊玩狀態：可串流".to_string(),           // cjk-ok: zh-TW wording
                    "功能與硬體：VR".to_string(),             // cjk-ok: zh-TW wording
                    "功能與硬體：非 VR 遊戲".to_string(),     // cjk-ok: zh-TW wording
                    "功能與硬體：選項 35".to_string(),        // cjk-ok: zh-TW wording
                    format!("商店標籤（選項 {}）", u64::MAX), // cjk-ok: zh-TW wording
                    "訂閱服務".to_string(),                   // cjk-ok: zh-TW wording
                    "語言（選項 40）".to_string(),            // cjk-ok: zh-TW wording
                ]
            );
            let v1 =
                parse_filter_spec(&serde_json::json!({"nFormatVersion": 1, "filterGroups": []}));
            assert!(!v1.is_supported());
            let no_groups = parse_filter_spec(&serde_json::json!({"nFormatVersion": 2}));
            assert!(!no_groups.is_supported());
            let bad = parse_filter_spec(&serde_json::json!({
                "nFormatVersion": 2,
                "filterGroups": [{"rgOptions": ["x"], "bAcceptUnion": true}]
            }));
            assert!(!bad.is_supported());
        });
    }

    #[test]
    fn other_groups_are_supported() {
        let f = parse_filter_spec(&spec(
            "",
            &[
                (1, &[1], false),
                (2, &[7], false),
                (7, &[0], false),
                (8, &[25], false),
            ],
        ));
        assert!(f.is_supported(), "{:?}", f.unsupported);
    }

    /// Invented appinfo data: categories, controllers, compatibility and languages.
    fn featured() -> Vec<GameFacts<'static>> {
        vec![
            GameFacts {
                installed: true,
                meta: Some(leak(AppMeta {
                    categories: vec![2, 22, 28],
                    controller: ControllerSupport::Full,
                    deck: 3,
                    steam_os: 2,
                    languages: 1 << 7,
                    ..AppMeta::default()
                })),
                ..game(1, "A", false)
            },
            GameFacts {
                meta: Some(leak(AppMeta {
                    categories: vec![1, 18, 25],
                    controller: ControllerSupport::Partial,
                    deck: 1,
                    steam_os: 1,
                    languages: 1,
                    ..AppMeta::default()
                })),
                ..game(2, "B", true)
            },
            GameFacts {
                installed: true,
                meta: Some(leak(AppMeta {
                    kind: Some("video".into()),
                    ..AppMeta::default()
                })),
                ..game(3, "C", false)
            },
            // appinfo does not have this app: no categories, compatibility unknown.
            game(4, "D", false),
        ]
    }

    #[test]
    fn feature_options_follow_steam_semantics() {
        let g = featured();
        let one = |o: u64| ids(&g, &parse_filter_spec(&spec("", &[(2, &[o], false)])));
        assert_eq!(one(1), [1], "full controller support");
        assert_eq!(
            one(2),
            [1, 2],
            "partial controller support includes full support"
        );
        assert_eq!(one(6), [1], "achievements");
        assert_eq!(one(7), [1], "single-player");
        assert_eq!(one(8), [2], "multi-player");
        assert_eq!(one(12), [1], "Deck verified");
        assert_eq!(one(13), [1], "Deck playable or better");
        assert_eq!(one(14), [1, 3, 4], "Deck unknown: anything but unsupported");
        assert_eq!(one(24), [1], "SteamOS compatible");
        assert_eq!(
            one(25),
            [1, 3, 4],
            "SteamOS unknown: anything but unsupported"
        );
        assert!(
            one(28).is_empty(),
            "any controller: Steam does not match it, so it never matches"
        );
        let both = parse_filter_spec(&spec("", &[(2, &[6, 7], false)]));
        assert_eq!(ids(&g, &both), [1]);
        let either = parse_filter_spec(&spec("", &[(2, &[6, 8], true)]));
        assert_eq!(ids(&g, &either), [1, 2]);
    }

    /// Which category IDs each feature option that looks at store categories maps to.
    #[test]
    fn feature_options_map_to_store_categories() {
        let cases: [(u32, &[u32]); 17] = [
            (4, &[29]),
            (5, &[30]),
            (6, &[22]),
            (7, &[2]),
            (8, &[1, 20, 24, 27, 36, 37]),
            (9, &[9, 38, 39]),
            (10, &[23]),
            (11, &[44]),
            (16, &[55, 56]),
            (17, &[56]),
            (18, &[57, 58]),
            (19, &[58]),
            (20, &[59]),
            (21, &[60]),
            (22, &[61]),
            (23, &[62]),
            (27, &[24, 37, 39]),
        ];
        for (option, want) in cases {
            let got: Vec<u32> = (0..100)
                .filter(|&c| {
                    let m = AppMeta {
                        categories: vec![c],
                        ..AppMeta::EMPTY
                    };
                    feature_matches(option, &m)
                })
                .collect();
            assert_eq!(got, want, "option {option}");
        }
    }

    /// Which categories each compatibility option accepts (0 unknown, 1 unsupported, 2 playable, 3 verified).
    #[test]
    fn feature_options_map_to_compatibility() {
        let deck = |v| AppMeta {
            deck: v,
            ..AppMeta::EMPTY
        };
        let steam_os = |v| AppMeta {
            steam_os: v,
            ..AppMeta::EMPTY
        };
        let machine = |v| AppMeta {
            machine: v,
            ..AppMeta::EMPTY
        };
        let frame = |v| AppMeta {
            frame: v,
            ..AppMeta::EMPTY
        };
        type Build<'a> = &'a dyn Fn(u8) -> AppMeta;
        let cases: [(u32, Build, &[u8]); 11] = [
            (12, &deck, &[3]),
            (13, &deck, &[2, 3]),
            (14, &deck, &[0, 2, 3]),
            (24, &steam_os, &[2, 3]),
            (25, &steam_os, &[0, 2, 3]),
            (29, &machine, &[3]),
            (30, &machine, &[2, 3]),
            (31, &machine, &[0, 2, 3]),
            (32, &frame, &[3]),
            (33, &frame, &[2, 3]),
            (34, &frame, &[0, 2, 3]),
        ];
        for (option, meta, want) in cases {
            let got: Vec<u8> = (0..=3)
                .filter(|&v| feature_matches(option, &meta(v)))
                .collect();
            assert_eq!(got, want, "option {option}");
        }
    }

    #[test]
    fn missing_accept_union_means_all_must_match() {
        let mut s = spec("", &[(4, &[19, 492], true)]);
        assert_eq!(ids(&owned(), &parse_filter_spec(&s)), [40, 60, 70]);
        s["filterGroups"][4]
            .as_object_mut()
            .unwrap()
            .remove("bAcceptUnion");
        assert_eq!(ids(&owned(), &parse_filter_spec(&s)), [40]);
    }

    #[test]
    fn language_accessibility_and_installed() {
        let g = featured();
        let lang = parse_filter_spec(&spec("", &[(7, &[7], false)]));
        assert_eq!(ids(&g, &lang), [1], "Traditional Chinese (number 7)");
        let access = parse_filter_spec(&spec("", &[(8, &[25], false)]));
        assert_eq!(ids(&g, &access), [2]);
        let installed = parse_filter_spec(&spec("", &[(1, &[1], false)]));
        assert_eq!(
            ids(&g, &installed),
            [1],
            "video apps do not count as installed"
        );
        assert!(installed.needs_installed() && !installed.needs_appinfo());
        let only_appinfo = Known {
            installed: false,
            ..Known::ALL
        };
        assert_eq!(
            installed.missing_data(only_appinfo),
            Some(MissingData::Installed)
        );
        assert!(!installed.computable(only_appinfo));
    }

    #[test]
    fn type_and_genre_groups_only_count_as_conditions() {
        // Steam ignores these two groups when working out dynamic collection members, but with options it is not "all conditions empty".
        let f = parse_filter_spec(&spec("", &[(0, &[1], true), (3, &[19], false)]));
        assert!(f.is_supported() && f.has_conditions());
        assert!(f.groups.is_empty());
        assert_eq!(ids(&owned(), &f), [40, 50, 60, 70]);
        // Steam removes "Steam Deck unsupported" when it reads it; with only that, there are no conditions.
        let deck = parse_filter_spec(&spec("", &[(2, &[15], false)]));
        assert!(deck.is_supported() && !deck.has_conditions());
    }

    #[test]
    fn search_is_not_trimmed_and_uses_sort_name() {
        let f = parse_filter_spec(&spec(" alpha", &[]));
        assert_eq!(ids(&owned(), &f), [70], "leading spaces are matched too");
        let sorted = GameFacts {
            meta: Some(leak(AppMeta {
                sort_as: Some("quest, the".into()),
                ..AppMeta::default()
            })),
            ..game(90, "The Quest", false)
        };
        assert!(parse_filter_spec(&spec("quest, t", &[])).matches(&sorted));
    }

    /// The sort name comes from appinfo: without it a game could be missing without a word.
    #[test]
    fn a_search_needs_appinfo() {
        let f = parse_filter_spec(&spec("quest, t", &[]));
        let no_appinfo = Known {
            appinfo: false,
            ..Known::ALL
        };
        assert!(f.needs_appinfo() && !f.needs_installed());
        assert_eq!(f.missing_data(no_appinfo), Some(MissingData::AppInfo));
        assert!(f.computable(Known::ALL) && !f.computable(no_appinfo));
        let unplayed = parse_filter_spec(&spec("", &[(1, &[4], false)]));
        assert_eq!(unplayed.missing_data(no_appinfo), None, "without a search");
    }

    #[test]
    fn store_tag_group_is_supported() {
        let f = parse_filter_spec(&spec("", &[(4, &[19, 12095], true)]));
        assert!(f.is_supported(), "{:?}", f.unsupported);
        assert!(f.needs_appinfo() && !f.needs_installed());
        assert!(f.computable(Known::ALL) && !f.computable(Known::default()));
        assert_eq!(f.missing_data(Known::default()), Some(MissingData::AppInfo));
    }

    #[test]
    fn store_tags_union_and_intersection() {
        let ids = |f: &DynamicFilter| -> Vec<u32> {
            owned()
                .iter()
                .filter(|g| f.matches(g))
                .map(|g| g.appid)
                .collect()
        };
        let any = parse_filter_spec(&spec("", &[(4, &[19, 699], true)]));
        assert_eq!(ids(&any), [40, 50, 60]);
        let all = parse_filter_spec(&spec("", &[(4, &[19, 492], false)]));
        assert_eq!(ids(&all), [40]);
        // Games without tags (appinfo does not have the app) match no tag condition.
        assert!(!any.matches(&game(80, "No Tags", false)));
        // With other groups: every group must pass.
        let unplayed_19 = parse_filter_spec(&spec("", &[(1, &[4], false), (4, &[19, 492], true)]));
        assert_eq!(ids(&unplayed_19), [40, 60]);
    }

    #[test]
    fn union_adds_supported_dynamic_members_when_owned_known() {
        let cols = parse_collections(SAMPLE).unwrap();
        // Static collection 30 (10 is hidden), plus 40 and 50 "never played"; without tag data the tag collection is not counted.
        assert_eq!(
            union_apps(&cols, Some(&owned()), Known::default()),
            vec![30, 40, 50]
        );
        // With tag data: plus 40 and 60 with tag 19.
        assert_eq!(
            union_apps(&cols, Some(&owned()), Known::ALL),
            vec![30, 40, 50, 60]
        );
    }

    #[test]
    fn union_keeps_added_of_uncomputable_dynamic() {
        // A dynamic collection with an unsupported condition (VR) cannot have its members worked out, but still includes those added by hand, minus those removed by hand.
        let json = r#"[["user-collections.uc-vr", {"value": "{\"id\":\"uc-vr\",\"name\":\"VR\",\"added\":[77,78],\"removed\":[78],\"filterSpec\":{\"nFormatVersion\":2,\"strSearchText\":\"\",\"filterGroups\":[{\"rgOptions\":[]},{\"rgOptions\":[]},{\"rgOptions\":[3]}]}}"}]]"#;
        let cols = parse_collections(json).unwrap();
        let games = [GameFacts {
            appid: 77,
            name: "X",
            played: false,
            installed: false,
            meta: None,
        }];
        assert_eq!(union_apps(&cols, Some(&games), Known::ALL), vec![77]);
        // The same without an owned list.
        assert_eq!(union_apps(&cols, None, Known::ALL), vec![77]);
    }

    /// Invented friend accountids (not real accounts).
    const FRIEND_A: u32 = 111;
    const FRIEND_B: u32 = 222;

    fn libs(entries: &[(u32, Source<FriendLibrary>)]) -> FriendLibraries {
        entries.iter().cloned().collect()
    }

    fn owns(apps: &[u32]) -> Source<FriendLibrary> {
        Source::Ready(FriendLibrary::Owned(apps.iter().copied().collect()))
    }

    #[test]
    fn friend_group_is_supported_and_lists_friends() {
        with_lang(Lang::ZhTw, || {
            let f = parse_filter_spec(&spec(
                "",
                &[(
                    6,
                    &[FRIEND_B.into(), FRIEND_A.into(), FRIEND_B.into()],
                    true,
                )],
            ));
            assert!(f.is_supported(), "{:?}", f.unsupported);
            assert!(f.has_conditions());
            assert_eq!(f.friend_ids(), vec![FRIEND_A, FRIEND_B]);
            // An option outside the accountid range: not understood, and must not be taken as no conditions.
            let odd = parse_filter_spec(&spec("", &[(6, &[u64::MAX], true)]));
            assert_eq!(labels(&odd), [format!("好友（選項 {}）", u64::MAX)]); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn friend_conditions_follow_any_or_all() {
        let friends = libs(&[(FRIEND_A, owns(&[40, 50])), (FRIEND_B, owns(&[50, 60]))]);
        let known = Known {
            friends: &friends,
            ..Known::ALL
        };
        let any = parse_filter_spec(&spec("", &[(6, &[FRIEND_A.into(), FRIEND_B.into()], true)]));
        let all = parse_filter_spec(&spec(
            "",
            &[(6, &[FRIEND_A.into(), FRIEND_B.into()], false)],
        ));
        let pick = |f: &DynamicFilter| -> Vec<u32> {
            owned()
                .iter()
                .filter(|g| f.matches_in(g, known))
                .map(|g| g.appid)
                .collect()
        };
        assert_eq!(pick(&any), [40, 50, 60], "any friend owns it");
        assert_eq!(pick(&all), [50], "all friends own it");
        // With other groups: every group must pass (never played and any friend owns it).
        let unplayed = parse_filter_spec(&spec(
            "",
            &[
                (1, &[4], false),
                (6, &[FRIEND_A.into(), FRIEND_B.into()], true),
            ],
        ));
        assert_eq!(pick(&unplayed), [40, 60]);
    }

    #[test]
    fn friend_dynamic_members_wait_for_every_friend_library() {
        let c = Collection {
            id: "uc-f".into(),
            name: "F".into(),
            apps: vec![70],
            removed: vec![60],
            filter: Some(parse_filter_spec(&spec(
                "",
                &[(6, &[FRIEND_A.into(), FRIEND_B.into()], true)],
            ))),
        };
        let f = c.filter.as_ref().unwrap();
        // Not fetched yet: cannot be worked out, waiting.
        assert_eq!(c.dynamic_members(&owned(), Known::ALL), None);
        assert_eq!(
            f.missing_data(Known::ALL),
            Some(MissingData::FriendsLoading)
        );
        let half = libs(&[(FRIEND_A, owns(&[40]))]);
        let known = Known {
            friends: &half,
            ..Known::ALL
        };
        assert_eq!(
            c.dynamic_members(&owned(), known),
            None,
            "the other one is not fetched yet"
        );
        // Any friend's game library not public or failed to fetch: members are not worked out, and must not be taken as no game matching.
        let private = libs(&[
            (FRIEND_A, owns(&[40])),
            (FRIEND_B, Source::Ready(FriendLibrary::Private)),
        ]);
        let known = Known {
            friends: &private,
            ..Known::ALL
        };
        assert_eq!(c.dynamic_members(&owned(), known), None);
        assert_eq!(f.missing_data(known), Some(MissingData::FriendsPrivate));
        let failed = libs(&[
            (FRIEND_A, Source::failed("timeout")),
            (FRIEND_B, Source::Loading { last: None }),
        ]);
        let known = Known {
            friends: &failed,
            ..Known::ALL
        };
        assert_eq!(f.missing_data(known), Some(MissingData::FriendsFailed));
        // A refetch failed but there is a last result: work it out with the last result.
        let stale = libs(&[
            (
                FRIEND_A,
                Source::Failed {
                    last: Some(FriendLibrary::Owned([40].into())),
                    error: "HTTP error: 500".into(),
                    at: std::time::Instant::now(),
                },
            ),
            (FRIEND_B, owns(&[60])),
        ]);
        let known = Known {
            friends: &stale,
            ..Known::ALL
        };
        assert_eq!(f.missing_data(known), None);
        assert_eq!(c.dynamic_members(&owned(), known), Some(vec![40, 70]));
        // All fetched: the matches, plus 70 added by hand, minus 60 removed by hand.
        let both = libs(&[(FRIEND_A, owns(&[40])), (FRIEND_B, owns(&[60]))]);
        let known = Known {
            friends: &both,
            ..Known::ALL
        };
        assert_eq!(c.dynamic_members(&owned(), known), Some(vec![40, 70]));
        assert_eq!(f.missing_data(known), None);
    }

    #[test]
    fn missing_friend_data_reasons_are_specific() {
        with_lang(Lang::ZhTw, || {
            assert_eq!(MissingData::FriendsPrivate.label(), "好友的遊戲庫未公開"); // cjk-ok: zh-TW wording
            assert!(MissingData::FriendsLoading.label().contains("等待")); // cjk-ok: zh-TW wording
            assert!(MissingData::FriendsFailed.label().contains("失敗")); // cjk-ok: zh-TW wording
            assert_eq!(MissingData::AppInfo.label(), "需要 Steam 的 appinfo 資料"); // cjk-ok: zh-TW wording
        });
        // "Refresh" also asks again after a server error, as none is recorded (fetch_friend).
        for (lang, solved, later) in [
            (
                Lang::En,
                "network, the server or the API key is solved, “Refresh”",
                "after other failures it is only tried again a day later",
            ),
            (
                Lang::ZhTw,
                "網路、伺服器或 API key 的問題排除後，按「重新抓取」", // cjk-ok: zh-TW wording
                "其他失敗 1 天後才重試",                               // cjk-ok: zh-TW wording
            ),
            (
                Lang::Ja,
                "ネットワーク、サーバー、API キーの問題が解決してから「再取得」", // cjk-ok: ja wording
                "それ以外の失敗は 1 日後に再試行します", // cjk-ok: ja wording
            ),
            (
                Lang::De,
                "Netzwerk, dem Server oder dem API-Schlüssel behoben, startet „Neu abrufen“",
                "nach anderen Fehlern folgt er erst nach einem Tag",
            ),
            (
                Lang::Ko,
                "네트워크, 서버 또는 API 키 문제가 해결된 뒤 “다시 가져오기”", // cjk-ok: ko wording
                "그 밖의 실패는 1일 후에 다시 시도합니다",                     // cjk-ok: ko wording
            ),
        ] {
            let reason = with_lang(lang, || MissingData::FriendsFailed.reason());
            assert!(reason.contains(solved), "{lang:?}: {reason}");
            assert!(reason.contains(later), "{lang:?}: {reason}");
        }
    }

    #[test]
    fn load_collections_reports_full_path_on_parse_error() {
        let root = std::env::temp_dir().join(format!("scs-test-{}", std::process::id()));
        let dir = root.join("userdata/7/config/cloudstorage");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "[[\"user-collections.x\"").unwrap();
        let err = load_collections(&root, 7).unwrap_err();
        std::fs::remove_dir_all(&root).unwrap();
        match err {
            SteamError::Parse(p, _) => assert!(p.starts_with(&root) && p.ends_with(FILE_NAME)),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn unsupported_conditions_in_both_languages() {
        use Unsupported::*;
        let option = |group, option| Option { group, option };
        let mut f = DynamicFilter {
            unsupported: vec![
                Version(3),
                NoVersion,
                NoGroups,
                UnreadableSearch,
                Unreadable(0),
                option(1, 2),
                option(2, 26),
                option(2, 35),
                option(8, 1),
                Subscriptions,
            ],
            ..DynamicFilter::default()
        };
        assert_eq!(
            f.unsupported_text(),
            "filterSpec format version 3, filterSpec without a format version, \
             filterSpec without filterGroups, Search text: unreadable, Type: unreadable, Play state: Ready to play, \
             Features and hardware: Non-VR games, Features and hardware: option 35, \
             Accessibility: option 1, Subscription services"
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                f.unsupported_text(),
                concat!(
                    "filterSpec 格式第 3 版、filterSpec 沒有格式版本、filterSpec 沒有 filterGroups、", // cjk-ok: zh-TW wording
                    "搜尋文字（無法解析）、類型（無法解析）、遊玩狀態：可立即遊玩、功能與硬體：非 VR 遊戲、", // cjk-ok: zh-TW wording
                    "功能與硬體：選項 35、輔助功能（選項 1）、訂閱服務" // cjk-ok: zh-TW wording
                )
            );
        });
        f.unsupported = (0..GROUPS).map(Unreadable).collect();
        with_lang(Lang::ZhTw, || {
            let groups = [
                "類型",       // cjk-ok: zh-TW wording
                "遊玩狀態",   // cjk-ok: zh-TW wording
                "功能與硬體", // cjk-ok: zh-TW wording
                "遊戲類型",   // cjk-ok: zh-TW wording
                "商店標籤",   // cjk-ok: zh-TW wording
                "訂閱服務",   // cjk-ok: zh-TW wording
                "好友",       // cjk-ok: zh-TW wording
                "語言",       // cjk-ok: zh-TW wording
                "輔助功能",   // cjk-ok: zh-TW wording
            ];
            assert_eq!(labels(&f), groups.map(|name| format!("{name}（無法解析）"))); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn parsed_problems_keep_their_kind() {
        let unsupported = |spec| parse_filter_spec(&spec).unsupported;
        assert_eq!(
            unsupported(serde_json::json!({"nFormatVersion": 1, "filterGroups": []})),
            [Unsupported::Version(1)]
        );
        assert_eq!(
            unsupported(serde_json::json!({"filterGroups": []})),
            [Unsupported::NoVersion]
        );
        assert_eq!(
            unsupported(serde_json::json!({"nFormatVersion": 2})),
            [Unsupported::NoGroups]
        );
        assert_eq!(
            unsupported(serde_json::json!({
                "nFormatVersion": 2,
                "filterGroups": [{"rgOptions": []}, {"rgOptions": ["x"]}]
            })),
            [Unsupported::Unreadable(1)]
        );
    }

    /// Steam may change the type of a field: that is not the same as a field that is not there.
    #[test]
    fn a_value_of_another_type_is_unsupported() {
        use serde_json::{Value as J, json};
        let unsupported = |search: J, groups: J| {
            let spec = json!({
                "nFormatVersion": 2,
                "strSearchText": search,
                "filterGroups": groups
            });
            parse_filter_spec(&spec).unsupported
        };
        for search in [json!(5), json!(true), json!(["a"]), json!({"a": "b"})] {
            assert_eq!(
                unsupported(search.clone(), json!([])),
                [Unsupported::UnreadableSearch],
                "{search}"
            );
        }
        assert_eq!(
            unsupported(json!(""), json!(["x", "y"])),
            [Unsupported::Unreadable(0), Unsupported::Unreadable(1)]
        );
        for group in [json!(1), json!([]), json!({"rgOptions": 1})] {
            assert_eq!(
                unsupported(json!(""), json!([{}, group])),
                [Unsupported::Unreadable(1)],
                "{group}"
            );
        }
        for options in [json!([]), json!([1])] {
            let group = json!({"rgOptions": options, "bAcceptUnion": 1});
            assert_eq!(
                unsupported(json!(""), json!([{}, group])),
                [Unsupported::Unreadable(1)],
                "{group}"
            );
        }
        // Each is told: the rest is still read.
        assert_eq!(
            unsupported(json!(5), json!(["x", {"rgOptions": [2]}])),
            [
                Unsupported::UnreadableSearch,
                Unsupported::Unreadable(0),
                Unsupported::Option {
                    group: 1,
                    option: 2
                }
            ]
        );
    }

    #[test]
    fn a_missing_or_null_value_keeps_its_meaning() {
        use serde_json::json;
        let parse = |spec| parse_filter_spec(&spec);
        let null = parse(json!({
            "nFormatVersion": 2,
            "strSearchText": null,
            "filterGroups": [
                null,
                {"rgOptions": [3, 4], "bAcceptUnion": null},
                {"rgOptions": null}
            ]
        }));
        let missing = parse(json!({
            "nFormatVersion": 2,
            "filterGroups": [{}, {"rgOptions": [3, 4]}, {}]
        }));
        assert_eq!(null, missing);
        assert!(null.is_supported() && null.search.is_empty());
        let group = CondGroup {
            any: false,
            conds: vec![Cond::Played, Cond::Unplayed],
        };
        assert_eq!(null.groups, [group]);
        let spec = r#"[["user-collections.uc-n", {"value": "{\"id\":\"uc-n\",\"name\":\"N\",\"filterSpec\":null}"}]]"#;
        assert!(!parse_collections(spec).unwrap()[0].is_dynamic());
    }

    #[test]
    fn missing_data_in_both_languages() {
        let all = [
            MissingData::AppInfo,
            MissingData::Installed,
            MissingData::FriendsPrivate,
            MissingData::FriendsFailed,
            MissingData::FriendsLoading,
        ];
        assert_eq!(
            all.map(MissingData::label),
            [
                "needs Steam’s appinfo data",
                "needs Steam’s install data",
                "the library of a friend is not public",
                "could not fetch the library of a friend",
                "waiting for the libraries of friends…",
            ]
        );
        assert_eq!(
            all.map(MissingData::reason),
            [
                "A search text and conditions on features, hardware, store tags, languages and accessibility are \
                 worked out from Steam’s appinfo data (appcache/appinfo.vdf or the files in appcache/appinfo): it \
                 cannot be read now, or its format is not understood",
                "The “Installed” condition is worked out from steamapps/libraryfolders.vdf and \
                 the appmanifest files of Steam: they cannot be read now",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: the game details of at least one friend are not public, so the games \
                 in this collection are not worked out",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: this failed for at least one friend (a problem with the network, the \
                 server or the API key), so the games in this collection are not worked out. Once a \
                 problem with the network, the server or the API key is solved, “Refresh” tries \
                 again; after other failures it is only tried again a day later",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: this is still in progress",
            ]
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                all.map(MissingData::label),
                [
                    "需要 Steam 的 appinfo 資料", // cjk-ok: zh-TW wording
                    "需要 Steam 的安裝資料",      // cjk-ok: zh-TW wording
                    "好友的遊戲庫未公開",         // cjk-ok: zh-TW wording
                    "好友的遊戲庫抓取失敗",       // cjk-ok: zh-TW wording
                    "等待好友的遊戲庫…",          // cjk-ok: zh-TW wording
                ]
            );
            assert_eq!(
                all.map(MissingData::reason),
                [
                    "搜尋文字，以及功能與硬體、商店標籤、語言、輔助功能條件，要讀取 Steam 的 appinfo 資料（appcache/appinfo.vdf 或 appcache/appinfo 裡的檔案）才能計算：目前讀不到這些資料，或看不懂它的格式", // cjk-ok: zh-TW wording
                    "「已安裝」條件要讀取 Steam 的 steamapps/libraryfolders.vdf 與 appmanifest 才能計算：目前讀不到", // cjk-ok: zh-TW wording
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：至少一位好友的遊戲資料不是公開的，抓不到，所以不計算這個收藏的成員", // cjk-ok: zh-TW wording
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：至少一位好友的遊戲庫抓取失敗（網路、伺服器或 API key 的問題），所以不計算這個收藏的成員。網路、伺服器或 API key 的問題排除後，按「重新抓取」會再試；其他失敗 1 天後才重試", // cjk-ok: zh-TW wording
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：還在抓取中", // cjk-ok: zh-TW wording
                ]
            );
        });
    }
}
