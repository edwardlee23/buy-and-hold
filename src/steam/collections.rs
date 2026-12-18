//! 解析 Steam 的 cloud-storage-namespace-1.json（使用者收藏，唯讀）。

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
    /// 一般收藏名稱為空（或只有空白、null）時整個略過，跟 Steam 一樣不顯示；
    /// 內建的 favorite、hidden 名稱為空時以 id 代替。
    pub name: String,
    /// 手動加入的 appid（已扣掉手動移除的）。
    pub apps: Vec<u32>,
    /// 手動移除的 appid；動態收藏即使符合條件也不列入。
    pub removed: Vec<u32>,
    /// 動態收藏的條件（value 內有 filterSpec）；一般收藏為 None。
    pub filter: Option<DynamicFilter>,
}

impl Collection {
    pub fn is_dynamic(&self) -> bool {
        self.filter.is_some()
    }

    /// 在擁有清單上算出動態收藏的成員（遞增、去重），規則同 Steam：
    /// 有任何條件時加入符合的遊戲，再加上手動加入的、扣掉手動移除的；條件全空時只有手動加入的。
    /// 一般收藏、含不支援條件，或缺少條件需要的本機資料（known）的動態收藏回傳 None，不猜。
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

/// 動態收藏條件看的單一遊戲資料（來自擁有清單、本機遊玩紀錄、appinfo 與安裝資料）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFacts<'a> {
    pub appid: u32,
    pub name: &'a str,
    /// 玩過：時數大於 0，而且有最後遊玩時間（同 Steam；時數為 0 時它不採用最後遊玩時間）。
    pub played: bool,
    /// 本機已安裝（appmanifest 的 StateFlags 含「已完整安裝」）。
    pub installed: bool,
    /// appinfo.vdf 的資料；appinfo 沒有這個 app 時為 None，視為沒有標籤、分類等。
    pub meta: Option<&'a AppMeta>,
}

/// 一位好友的遊戲庫（「好友」條件用）；抓取中、失敗等狀態由 Source 表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendLibrary {
    /// 好友擁有的 appid。
    Owned(HashSet<u32>),
    /// 好友的遊戲庫未公開。
    Private,
}

/// 依 accountid 存放的好友遊戲庫；沒有紀錄的好友視為抓取中。
/// 抓取失敗但有上次的結果時沿用上次的結果。
pub type FriendLibraries = BTreeMap<u32, Source<FriendLibrary>>;

/// 沒有任何好友遊戲庫時用的空表。
const NO_FRIENDS: &FriendLibraries = &BTreeMap::new();

/// 條件需要的資料是否已取得。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known<'a> {
    /// 已讀到 appinfo.vdf。
    pub appinfo: bool,
    /// 已讀到安裝資料（libraryfolders.vdf 與 appmanifest）。
    pub installed: bool,
    /// 已取得的好友遊戲庫。
    pub friends: &'a FriendLibraries,
}

impl Known<'static> {
    /// 本機資料都有，但沒有任何好友的遊戲庫。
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

/// appinfo 沒有的 app 用的空資料。
static EMPTY_META: AppMeta = AppMeta::EMPTY;

/// 條件缺少的資料。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingData {
    AppInfo,
    Installed,
    /// 有好友的遊戲庫未公開。
    FriendsPrivate,
    /// 有好友的遊戲庫抓取失敗。
    FriendsFailed,
    /// 還在抓好友的遊戲庫。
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
    /// A group (its position) whose options cannot be read.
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

/// 本程式算得出來的單一條件。比對語意依 Steam 用戶端（steamui）的動態收藏程式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    /// 遊玩狀態：已安裝（影片類 app 不算）。
    Installed,
    /// 遊玩狀態：玩過（有最後遊玩時間）。
    Played,
    /// 遊玩狀態：沒玩過。
    Unplayed,
    /// 功能與硬體組的選項編號（見 feature_matches）。
    Feature(u32),
    /// 商店標籤 ID。
    StoreTag(u32),
    /// Steam 語言編號（見 appinfo::LANGUAGES）。
    Language(u32),
    /// 輔助功能組：商店分類 ID。
    Category(u32),
    /// 好友組：好友的 accountid（32 位元）；好友擁有這款遊戲就符合。
    Friend(u32),
}

impl Cond {
    fn needs_appinfo(self) -> bool {
        matches!(
            self,
            Cond::Feature(_) | Cond::StoreTag(_) | Cond::Language(_) | Cond::Category(_)
        )
    }

    /// 不含好友資料的比對（好友條件一律不符合）；自訂篩選用。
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
            // Steam 另外排除「由這位好友家庭共享給你」的 app；本程式的清單只有自己擁有的遊戲，
            // 不會有這種情形。
            Cond::Friend(a) => {
                matches!(friends.get(&a).and_then(Source::value),
                    Some(FriendLibrary::Owned(apps)) if apps.contains(&g.appid))
            }
        }
    }
}

/// 功能與硬體組（第 3 組）各選項的判斷；數字是商店分類 ID 與相容性分類（0 未知、1 不支援、
/// 2 可遊玩、3 已驗證）。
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
        // 28（任何控制器）：Steam 的比對沒有處理這個選項，一律不符合。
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

/// 一組條件：任一符合（any）或全部符合。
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
/// 功能組的「Steam Deck 不支援」：Steam 讀取 filterSpec 時就把它移除。
const FEATURE_DECK_UNSUPPORTED: u64 = 15;
/// 功能組最大的選項編號。
const FEATURE_MAX: u64 = 34;

/// 動態收藏的條件（filterSpec）。每組條件都要通過；空的組視為通過，
/// 組內依 bAcceptUnion 決定任一符合或全部符合。
///
/// 「類型」與「遊戲類型」兩組 Steam 計算動態收藏成員時不看（只影響「有沒有條件」），
/// 這裡也一樣。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DynamicFilter {
    /// 名稱搜尋字串（strSearchText），保留原樣，與 Steam 相同。
    pub search: String,
    /// 要比對的條件組（不含空的組與 Steam 不看的組）。
    pub groups: Vec<CondGroup>,
    /// 有搜尋字串或任何一組有選項（含 Steam 不比對的組）；全空時 Steam 只列手動加入的遊戲。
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

    /// 有要看 appinfo.vdf 的條件（功能、標籤、語言、輔助功能）。
    pub fn needs_appinfo(&self) -> bool {
        self.conds().any(Cond::needs_appinfo)
    }

    /// 有「已安裝」條件。
    pub fn needs_installed(&self) -> bool {
        self.conds().any(|c| c == Cond::Installed)
    }

    /// 「好友」條件裡的好友 accountid（遞增、去重）。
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

    /// 缺少的資料；都有時為 None。好友的遊戲庫依未公開、失敗、抓取中的順序回報。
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
        // 沒有可用的結果、也不會自己再抓到的：失敗（沒有上次的結果）或不可用。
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

    /// 條件都支援，且需要的本機資料都有。
    pub fn computable(&self, known: Known) -> bool {
        self.is_supported() && self.missing_data(known).is_none()
    }

    /// 有搜尋字串或任何條件；全空時 Steam 只列手動加入的遊戲。
    pub fn has_conditions(&self) -> bool {
        self.nonempty
    }

    /// 測試用：不含好友條件時的比對。
    #[cfg(test)]
    fn matches(&self, g: &GameFacts) -> bool {
        self.matches_in(g, Known::ALL)
    }

    /// 遊戲是否符合條件（不含手動加入與移除）；好友條件看 known 裡的好友遊戲庫。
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

    /// 搜尋字：appid 完全相同，或名稱（及排序用名稱）不分大小寫包含搜尋字。
    /// Steam 另外會納入商店搜尋建議的 app，本程式拿不到這份建議。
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

/// 解析 filterSpec；看不懂的部分記在 unsupported，不當成「沒有條件」。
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
    f.search = spec
        .get("strSearchText")
        .and_then(J::as_str)
        .unwrap_or_default()
        .to_string();
    f.nonempty = !f.search.is_empty();
    // Steam 只讀前 9 組。
    for (i, g) in groups.iter().enumerate().take(GROUPS) {
        let options: Option<Vec<u64>> = match g.get("rgOptions") {
            None | Some(J::Null) => Some(Vec::new()),
            Some(J::Array(a)) => a.iter().map(J::as_u64).collect(),
            Some(_) => None,
        };
        let Some(mut options) = options else {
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
        let any = g
            .get("bAcceptUnion")
            .and_then(J::as_bool)
            .unwrap_or(i == TYPE_GROUP);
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
                // Steam 存的是好友的 32 位元 accountid（不是 SteamID64）。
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

/// appid 陣列：看不懂的元素個別略過，null 視為空的。
fn app_ids<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u32>, D::Error> {
    let items = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    Ok(items
        .iter()
        .filter_map(|v| u32::try_from(v.as_u64()?).ok())
        .collect())
}

/// Steam 內建的收藏：名稱為空也保留。
const BUILTIN_IDS: [&str; 2] = ["favorite", "hidden"];

/// 解析檔案文字；此函式不知道路徑，錯誤只帶檔名，由 load_collections 補上完整路徑。
/// 整個檔案的外層壞掉才回 Err；單一收藏格式不對只略過那一個，非收藏的項目不檢查格式。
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
            // Steam 不顯示名稱為空的收藏，這裡也略過（不列出、不算進聯集）。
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

/// 指定帳號的收藏檔路徑。
pub fn collections_path(root: &Path, account_id: u32) -> PathBuf {
    root.join("userdata")
        .join(account_id.to_string())
        .join("config")
        .join("cloudstorage")
        .join(FILE_NAME)
}

/// 讀取指定帳號的收藏。
pub fn load_collections(root: &Path, account_id: u32) -> Result<Vec<Collection>, SteamError> {
    let path = collections_path(root, account_id);
    let text = read_text_with_retry(&path)?;
    parse_collections(&text).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

/// 扣掉放進「隱藏」收藏的 appid：Steam 把它們從收藏庫移開，只有選「隱藏」時才看得到。
pub fn remove_hidden(ids: &mut Vec<u32>, cols: &[Collection]) {
    if let Some(hidden) = cols.iter().find(|c| c.id == "hidden") {
        let hidden: HashSet<u32> = hidden.apps.iter().copied().collect();
        ids.retain(|a| !hidden.contains(a));
    }
}

/// 所有收藏的 appid 聯集：扣掉隱藏的遊戲，去重並遞增排序。
/// 動態收藏只在有擁有清單（games）且條件都算得出來時算入符合條件的遊戲（見 dynamic_members）；
/// 算不出來時仍納入手動加入的（已扣掉手動移除的），那些一定是成員。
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
        // uc-abc 名稱為空：Steam 不顯示，這裡也略過。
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
        assert_eq!(c.name, "動作");
        assert_eq!(c.apps, vec![10, 30]);
    }

    #[test]
    fn union_excludes_hidden_and_dedups() {
        let mut cols = parse_collections(SAMPLE).unwrap();
        // 隱藏收藏裡放一款只在它裡面的 70：沒排除隱藏收藏就會出現。
        cols.iter_mut()
            .find(|c| c.id == "hidden")
            .unwrap()
            .apps
            .push(70);
        // 沒有擁有清單時動態收藏算不出成員，只納入手動加入的 50（手動移除的 60 不算）。
        // 10 同時在 uc-act 與隱藏收藏裡：也不列。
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
            ["user-collections.uc-n", {"value": "{\"id\":\"uc-n\",\"name\":\"有名字\",\"added\":[3]}"}],
            ["user-collections.uc-b", {"value": "{\"id\":\"uc-b\",\"added\":[2]}"}],
            ["user-collections.uc-c", {"value": "{\"id\":\"uc-c\",\"name\":\"\",\"added\":[4]}"}],
            ["user-collections.uc-s", {"value": "{\"id\":\"uc-s\",\"name\":\"  \",\"added\":[5]}"}],
            ["user-collections.uc-m", {"value": "{\"id\":\"uc-m\",\"name\":\"第二\",\"added\":[6]}"}]
        ]"#;
        let cols = parse_collections(json).unwrap();
        let pairs: Vec<(&str, &str)> = cols
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(pairs, [("uc-n", "有名字"), ("uc-m", "第二")]);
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

    /// Steam 刪除收藏後可能還留著內容，只看 is_deleted。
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

    /// 看不懂的 appid 個別略過，null 視為空的，不讓整個收藏消失。
    #[test]
    fn odd_appids_are_skipped_one_by_one() {
        let apps = |added: &str, removed: &str| {
            let value =
                format!(r#"{{"id":"uc-a","name":"A","added":{added},"removed":{removed}}}"#);
            let json = serde_json::json!([["user-collections.uc-a", { "value": value }]]);
            let mut cols = parse_collections(&json.to_string()).unwrap();
            let col = cols.pop().expect("收藏要留下");
            (col.apps, col.removed)
        };
        for odd in ["-1", "4294967296", "\"30\"", "30.0", "null"] {
            let list = format!("[10,{odd},20]");
            assert_eq!(apps(&list, "[]"), (vec![10, 20], vec![]), "added 有 {odd}");
            assert_eq!(
                apps("[10,40]", &list),
                (vec![40], vec![10, 20]),
                "removed 有 {odd}"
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

    /// 測試用的 appinfo 資料（洩漏成 'static，只在測試中使用）。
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

    /// 自編的擁有清單：50 是手動加入，60 是手動移除；標籤 ID 也是自編的。
    fn owned() -> Vec<GameFacts<'static>> {
        vec![
            tagged(40, "Alpha Quest", false, &[19, 492]),
            tagged(50, "Beta Racer", true, &[699]),
            tagged(60, "Gamma Story", false, &[19]),
            tagged(70, "Delta Alpha", true, &[492]),
        ]
    }

    /// 組一個格式第 2 版、9 組條件的 filterSpec。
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
        // 沒有 filterGroups 的條件看不懂，不能當成「沒有條件」。
        let odd = find(&cols, "uc-dyn").filter.as_ref().unwrap();
        assert!(!odd.is_supported());
    }

    #[test]
    fn unplayed_dynamic_members_follow_added_and_removed() {
        let cols = parse_collections(SAMPLE).unwrap();
        let c = find(&cols, "uc-unplayed");
        // 40 沒玩過；50 玩過但手動加入；60 沒玩過但手動移除。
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
        // 沒有 appinfo 的標籤資料：算不出來，不能當成沒有遊戲符合。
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
                    "遊玩狀態：可立即遊玩".to_string(),
                    "遊玩狀態：可在此平台執行".to_string(),
                    "遊玩狀態：私人".to_string(),
                    "遊玩狀態：可串流".to_string(),
                    "功能與硬體：VR".to_string(),
                    "功能與硬體：非 VR 遊戲".to_string(),
                    "功能與硬體：選項 35".to_string(),
                    format!("商店標籤（選項 {}）", u64::MAX),
                    "訂閱服務".to_string(),
                    "語言（選項 40）".to_string(),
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

    /// 自編的 appinfo 資料：分類、控制器、相容性與語言。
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
            // appinfo 沒有這個 app：沒有分類，相容性未知。
            game(4, "D", false),
        ]
    }

    #[test]
    fn feature_options_follow_steam_semantics() {
        let g = featured();
        let one = |o: u64| ids(&g, &parse_filter_spec(&spec("", &[(2, &[o], false)])));
        assert_eq!(one(1), [1], "完整控制器支援");
        assert_eq!(one(2), [1, 2], "部分控制器支援含完整支援");
        assert_eq!(one(6), [1], "成就");
        assert_eq!(one(7), [1], "單人");
        assert_eq!(one(8), [2], "多人");
        assert_eq!(one(12), [1], "Deck 已驗證");
        assert_eq!(one(13), [1], "Deck 可遊玩以上");
        assert_eq!(one(14), [1, 3, 4], "Deck 未知：不支援以外都算");
        assert_eq!(one(24), [1], "SteamOS 相容");
        assert_eq!(one(25), [1, 3, 4], "SteamOS 未知：不支援以外都算");
        assert!(one(28).is_empty(), "任何控制器：Steam 不比對，一律不符合");
        let both = parse_filter_spec(&spec("", &[(2, &[6, 7], false)]));
        assert_eq!(ids(&g, &both), [1]);
        let either = parse_filter_spec(&spec("", &[(2, &[6, 8], true)]));
        assert_eq!(ids(&g, &either), [1, 2]);
    }

    /// 每個看商店分類的功能選項，各對應哪些分類 ID。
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
            assert_eq!(got, want, "選項 {option}");
        }
    }

    /// 相容性選項各接受哪些分類（0 未知、1 不支援、2 可遊玩、3 已驗證）。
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
            assert_eq!(got, want, "選項 {option}");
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
        assert_eq!(ids(&g, &lang), [1], "繁體中文（編號 7）");
        let access = parse_filter_spec(&spec("", &[(8, &[25], false)]));
        assert_eq!(ids(&g, &access), [2]);
        let installed = parse_filter_spec(&spec("", &[(1, &[1], false)]));
        assert_eq!(ids(&g, &installed), [1], "影片類 app 不算已安裝");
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
        // Steam 算動態收藏成員時不看這兩組，但有選項就不算「條件全空」。
        let f = parse_filter_spec(&spec("", &[(0, &[1], true), (3, &[19], false)]));
        assert!(f.is_supported() && f.has_conditions());
        assert!(f.groups.is_empty());
        assert_eq!(ids(&owned(), &f), [40, 50, 60, 70]);
        // 「Steam Deck 不支援」Steam 讀取時就移除，只有它時等於沒有條件。
        let deck = parse_filter_spec(&spec("", &[(2, &[15], false)]));
        assert!(deck.is_supported() && !deck.has_conditions());
    }

    #[test]
    fn search_is_not_trimmed_and_uses_sort_name() {
        let f = parse_filter_spec(&spec(" alpha", &[]));
        assert_eq!(ids(&owned(), &f), [70], "前面的空白也要比對");
        let sorted = GameFacts {
            meta: Some(leak(AppMeta {
                sort_as: Some("quest, the".into()),
                ..AppMeta::default()
            })),
            ..game(90, "The Quest", false)
        };
        assert!(parse_filter_spec(&spec("quest, t", &[])).matches(&sorted));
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
        // 沒有標籤（appinfo 沒有這個 app）的遊戲不符合任何標籤條件。
        assert!(!any.matches(&game(80, "No Tags", false)));
        // 與其他組一起：每組都要通過。
        let unplayed_19 = parse_filter_spec(&spec("", &[(1, &[4], false), (4, &[19, 492], true)]));
        assert_eq!(ids(&unplayed_19), [40, 60]);
    }

    #[test]
    fn union_adds_supported_dynamic_members_when_owned_known() {
        let cols = parse_collections(SAMPLE).unwrap();
        // 靜態收藏 30（10 已隱藏），加上「沒玩過」的 40、50；沒有標籤資料時標籤收藏不算入。
        assert_eq!(
            union_apps(&cols, Some(&owned()), Known::default()),
            vec![30, 40, 50]
        );
        // 有標籤資料：再加上標籤 19 的 40、60。
        assert_eq!(
            union_apps(&cols, Some(&owned()), Known::ALL),
            vec![30, 40, 50, 60]
        );
    }

    #[test]
    fn union_keeps_added_of_uncomputable_dynamic() {
        // 含不支援條件（VR）的動態收藏算不出成員，仍納入手動加入的、扣掉手動移除的。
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
        // 沒有擁有清單時也一樣。
        assert_eq!(union_apps(&cols, None, Known::ALL), vec![77]);
    }

    /// 自編的好友 accountid（不是真實帳號）。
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
            // 選項超出 accountid 範圍：看不懂，不能當成沒有條件。
            let odd = parse_filter_spec(&spec("", &[(6, &[u64::MAX], true)]));
            assert_eq!(labels(&odd), [format!("好友（選項 {}）", u64::MAX)]);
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
        assert_eq!(pick(&any), [40, 50, 60], "任一好友擁有");
        assert_eq!(pick(&all), [50], "所有好友都擁有");
        // 與其他組一起：每組都要通過（沒玩過 且 任一好友擁有）。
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
        // 還沒抓到：算不出來，等待中。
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
        assert_eq!(c.dynamic_members(&owned(), known), None, "另一位還沒抓到");
        // 任一好友的遊戲庫未公開或抓取失敗：不計算成員，不能當成沒有遊戲符合。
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
            (FRIEND_A, Source::failed("逾時")),
            (FRIEND_B, Source::Loading { last: None }),
        ]);
        let known = Known {
            friends: &failed,
            ..Known::ALL
        };
        assert_eq!(f.missing_data(known), Some(MissingData::FriendsFailed));
        // 重抓失敗但有上次的結果：沿用上次的結果計算。
        let stale = libs(&[
            (
                FRIEND_A,
                Source::Failed {
                    last: Some(FriendLibrary::Owned([40].into())),
                    error: "HTTP 錯誤：500".into(),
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
        // 都抓到：符合的加上手動加入的 70，扣掉手動移除的 60。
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
            assert_eq!(MissingData::FriendsPrivate.label(), "好友的遊戲庫未公開");
            assert!(MissingData::FriendsLoading.label().contains("等待"));
            assert!(MissingData::FriendsFailed.label().contains("失敗"));
            assert!(
                MissingData::FriendsFailed.reason().contains("1 天後"),
                "要說明伺服器錯誤不會馬上重試"
            );
            assert_eq!(MissingData::AppInfo.label(), "需要 Steam 的 appinfo 資料");
        });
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
             filterSpec without filterGroups, Type: unreadable, Play state: Ready to play, \
             Features and hardware: Non-VR games, Features and hardware: option 35, \
             Accessibility: option 1, Subscription services"
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                f.unsupported_text(),
                "filterSpec 格式第 3 版、filterSpec 沒有格式版本、filterSpec 沒有 filterGroups、\
                 類型（無法解析）、遊玩狀態：可立即遊玩、功能與硬體：非 VR 遊戲、\
                 功能與硬體：選項 35、輔助功能（選項 1）、訂閱服務"
            );
        });
        f.unsupported = (0..GROUPS).map(Unreadable).collect();
        with_lang(Lang::ZhTw, || {
            let groups = [
                "類型",
                "遊玩狀態",
                "功能與硬體",
                "遊戲類型",
                "商店標籤",
                "訂閱服務",
                "好友",
                "語言",
                "輔助功能",
            ];
            assert_eq!(labels(&f), groups.map(|name| format!("{name}（無法解析）")));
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
                "Conditions on features, hardware, store tags, languages and accessibility are \
                 worked out from Steam’s appinfo data (appcache\\appinfo.vdf or the files in appcache\\appinfo): it \
                 cannot be read now, or its format is not understood",
                "The “Installed” condition is worked out from steamapps\\libraryfolders.vdf and \
                 the appmanifest files of Steam: they cannot be read now",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: the game details of at least one friend are not public, so the games \
                 in this collection are not worked out",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: this failed for at least one friend (a problem with the network, the \
                 server or the API key), so the games in this collection are not worked out. Once a \
                 problem with the network or the API key is solved, “Refresh” tries again; after \
                 other failures (such as a server error) it is only tried again a day later",
                "For the “Friends” condition, the library of each chosen friend is fetched with \
                 the API key: this is still in progress",
            ]
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(
                all.map(MissingData::label),
                [
                    "需要 Steam 的 appinfo 資料",
                    "需要 Steam 的安裝資料",
                    "好友的遊戲庫未公開",
                    "好友的遊戲庫抓取失敗",
                    "等待好友的遊戲庫…",
                ]
            );
            assert_eq!(
                all.map(MissingData::reason),
                [
                    "功能與硬體、商店標籤、語言、輔助功能條件要讀取 Steam 的 appinfo 資料（appcache\\appinfo.vdf 或 appcache\\appinfo 裡的檔案）才能計算：目前讀不到這些資料，或看不懂它的格式",
                    "「已安裝」條件要讀取 Steam 的 steamapps\\libraryfolders.vdf 與 appmanifest 才能計算：目前讀不到",
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：至少一位好友的遊戲資料不是公開的，抓不到，所以不計算這個收藏的成員",
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：至少一位好友的遊戲庫抓取失敗（網路、伺服器或 API key 的問題），所以不計算這個收藏的成員。網路或 API key 的問題排除後，按「重新抓取」會再試；其他失敗（例如伺服器錯誤）1 天後才重試",
                    "「好友」條件要用 API key 抓每位所選好友的遊戲庫：還在抓取中",
                ]
            );
        });
    }
}
