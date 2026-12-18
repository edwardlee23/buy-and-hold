//! 使用者設定（帳號、收藏、排序、篩選、具名檢視）的讀寫；存在程式資料夾的 settings.json。

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::i18n::{self, LangChoice};
use crate::model::{Filter, SortField, SortKey};
use crate::region::Region;
use crate::score::{PRESETS, ScoreSettings};
use crate::t;

/// 目前檢視的遊戲集合。
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
pub enum CollectionChoice {
    /// 所有收藏的聯集（扣掉隱藏的遊戲；動態收藏在取得擁有清單且條件都支援時算入）。
    #[default]
    AllCollections,
    /// 整個收藏庫（需 API key）。
    Library,
    /// 單一收藏（收藏 id）。
    One(String),
    /// 目前帳號的願望清單（不需 API key）；取得前或失敗時暫時顯示所有收藏，不改寫選擇。
    Wishlist,
}

/// 清單的顯示方式；不屬於檢視，切換檢視不會改變它。
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    #[default]
    Table,
    Cards,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub layout: Layout,
    /// 使用者調整過的欄寬（px），依欄位代碼；同樣不屬於檢視。
    pub column_widths: HashMap<String, u16>,
    pub account_id: Option<u32>,
    pub collection: CollectionChoice,
    pub sort: Vec<SortKey>,
    pub filter: Filter,
    /// 分數欄的權重與標籤偏好。
    pub score: ScoreSettings,
    /// 存起來的具名檢視；上面的收藏、排序、篩選與分數是目前的狀態，不一定和檢視相同。
    pub views: Vec<View>,
    /// 目前選的檢視名稱；None（或名稱已不存在）表示目前狀態不屬於任何檢視。
    pub active_view: Option<String>,
    /// The language of the app; not part of a view either.
    pub language: LangChoice,
    /// The Steam store region whose prices are shown; not part of a view, and independent of the
    /// language. A settings file from before there were regions has none: its prices were all
    /// from Taiwan. A new install takes the region of Windows.
    pub region: Region,
}

/// The store region of a new install.
#[cfg(not(test))]
use crate::region::system_region as new_install_region;

/// Unit tests must not depend on the computer they run on; a region that is neither the default
/// nor the fallback of system_region.
#[cfg(test)]
fn new_install_region() -> Region {
    Region::Kr
}

/// 具名的檢視：收藏、排序、篩選與分數設定的組合。
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct View {
    pub name: String,
    pub collection: CollectionChoice,
    pub sort: Vec<SortKey>,
    pub filter: Filter,
    pub score: ScoreSettings,
}

/// 工具列「檢視」選單的動作。
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub enum ViewAction {
    /// 切換到這個名稱的檢視。
    Switch(String),
    /// 把目前狀態另存成新檢視。
    SaveAs(String),
    /// 把目前狀態存進目前的檢視。
    Save,
    /// 目前的檢視改名。
    Rename(String),
    /// 刪除目前的檢視（目前狀態保留，不再屬於任何檢視）。
    Delete,
    /// 目前狀態還原成檢視存檔時的樣子。
    Revert,
}

/// The views that come with a new install: score presets, sorted by score, best first. They are
/// named in the current language once; after that they are views like any other.
pub fn builtin_views() -> Vec<View> {
    let by_score = vec![SortKey {
        field: SortField::Score,
        descending: true,
    }];
    let preset = |id: &str| {
        PRESETS
            .iter()
            .find(|(p, _)| *p == id)
            .map(|(_, w)| ScoreSettings {
                weights: *w,
                tag_prefs: Vec::new(),
            })
            .unwrap_or_default()
    };
    vec![
        View {
            name: t!("view.acclaimed"),
            sort: by_score.clone(),
            score: preset("acclaimed"),
            ..View::default()
        },
        View {
            name: t!("view.backlog"),
            sort: by_score,
            filter: Filter {
                unplayed_only: true,
                ..Filter::default()
            },
            score: preset("backlog"),
            ..View::default()
        },
    ]
}

/// For a settings file without views (an old one, or none yet): saves the current state as an
/// unnamed view, selects it and adds the built-in views. The names stay in the language of now.
fn with_default_views(mut s: Settings) -> Settings {
    let name = t!("view.unnamed");
    s.views = vec![s.snapshot(&name)];
    s.views.extend(builtin_views());
    s.active_view = Some(name);
    s
}

/// 檢視名稱：去掉前後空白，不得空白。
fn view_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        Err(t!("view.name_empty"))
    } else {
        Ok(name.to_string())
    }
}

impl Settings {
    /// 目前狀態存成名為 name 的檢視。
    pub fn snapshot(&self, name: &str) -> View {
        View {
            name: name.to_string(),
            collection: self.collection.clone(),
            sort: self.sort.clone(),
            filter: self.filter.clone(),
            score: self.score.clone(),
        }
    }

    /// 把檢視套用成目前狀態；回傳狀態是否有變。
    fn load_view(&mut self, v: View) -> bool {
        let changed = self.snapshot(&v.name) != v;
        self.collection = v.collection;
        self.sort = v.sort;
        self.filter = v.filter;
        self.score = v.score;
        changed
    }

    fn active_index(&self) -> Result<usize, String> {
        let name = self.active_view.as_deref();
        self.views
            .iter()
            .position(|v| Some(v.name.as_str()) == name)
            .ok_or_else(|| t!("view.none_selected"))
    }

    fn ensure_unused(&self, name: &str) -> Result<(), String> {
        if self.views.iter().any(|v| v.name == name) {
            Err(t!("view.name_taken", name = name))
        } else {
            Ok(())
        }
    }

    /// 目前選的檢視；沒選或名稱已不存在時為 None。
    pub fn active(&self) -> Option<&View> {
        self.active_index().ok().map(|i| &self.views[i])
    }

    /// 目前狀態和所選的檢視不同（顯示「（已修改）」）。
    /// 勾選的清單不比順序：取消再選回來會排到最後，條件仍然相同。
    pub fn view_modified(&self) -> bool {
        let sorted = |mut v: View| {
            let f = &mut v.filter;
            for ids in [
                &mut f.tag_ids,
                &mut f.tag_excluded,
                &mut f.features,
                &mut f.languages,
            ] {
                ids.sort_unstable();
            }
            f.hidden_statuses.sort_unstable_by_key(|s| *s as u8);
            // A limit from before there were regions is from Taiwan, as one set there now.
            f.price_region = f.price_max_region();
            v.score.tag_prefs.sort_unstable();
            v
        };
        self.active()
            .is_some_and(|v| sorted(v.clone()) != sorted(self.snapshot(&v.name)))
    }

    /// 執行檢視動作；回傳目前的收藏、排序、篩選或分數是否有變（要重建清單）。
    /// 名稱空白、重複或沒有所選檢視時回傳錯誤訊息，設定不變。
    pub fn view_action(&mut self, action: ViewAction) -> Result<bool, String> {
        match action {
            ViewAction::Switch(name) => {
                let v = self
                    .views
                    .iter()
                    .find(|v| v.name == name)
                    .cloned()
                    .ok_or_else(|| t!("view.not_found", name = name))?;
                self.active_view = Some(name);
                Ok(self.load_view(v))
            }
            ViewAction::SaveAs(name) => {
                let name = view_name(&name)?;
                self.ensure_unused(&name)?;
                self.views.push(self.snapshot(&name));
                self.active_view = Some(name);
                Ok(false)
            }
            ViewAction::Save => {
                let i = self.active_index()?;
                self.views[i] = self.snapshot(&self.views[i].name);
                Ok(false)
            }
            ViewAction::Rename(name) => {
                let i = self.active_index()?;
                let name = view_name(&name)?;
                if self.views[i].name != name {
                    self.ensure_unused(&name)?;
                    self.views[i].name = name.clone();
                    self.active_view = Some(name);
                }
                Ok(false)
            }
            ViewAction::Delete => {
                let i = self.active_index()?;
                self.views.remove(i);
                self.active_view = None;
                Ok(false)
            }
            ViewAction::Revert => {
                let i = self.active_index()?;
                let v = self.views[i].clone();
                Ok(self.load_view(v))
            }
        }
    }
}

/// 讀取設定；檔案不存在或內容壞掉時回傳預設值（解析得了的欄位照樣保留）。
pub fn load_settings(path: &Path) -> Settings {
    load_settings_report(path).0
}

/// 讀設定檔最多試幾次、間隔多久：讀檔在 UI 執行緒，總共只等約 300 ms。
const READ_ATTEMPTS: u32 = 4;
const READ_RETRY_DELAY: Duration = Duration::from_millis(100);

/// 讀取設定檔；防毒、備份或同步軟體可能剛好鎖住它，失敗時等一下（wait）再試。檔案不存在就不重試。
fn read_with_retry(path: &Path, mut wait: impl FnMut()) -> std::io::Result<Vec<u8>> {
    let mut attempt = 1;
    loop {
        match std::fs::read(path) {
            Err(e) if attempt < READ_ATTEMPTS && e.kind() != ErrorKind::NotFound => {
                attempt += 1;
                wait();
            }
            result => return result,
        }
    }
}

/// 讀到的設定少了使用者的什麼；備份時要據此拒絕或說明。
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsLoss {
    /// 檔案讀不到，設定是預設值；存檔覆寫後附上原檔的備份，None 是原檔還在原處。
    Unread(Option<PathBuf>),
    /// 內容整份壞掉，設定是預設值；附上原檔所在的位置。
    Corrupt(PathBuf),
    /// 丟掉了個別看不懂的內容，其餘是使用者的。
    Partial,
}

/// 讀取設定並回報問題。整份解析失敗時改用預設值；個別欄位或陣列元素壞掉時只丟掉那一個。
/// 內容有問題時先把原檔備份（見 `back_up`），之後存檔就不會默默蓋掉使用者唯一的那份。
/// 回傳設定、給錯誤列顯示的訊息、「存檔前要先備份成功」（原檔讀不到或備份失敗時為 true），
/// 以及設定少了什麼。
/// Also makes the saved language the current one.
pub fn load_settings_report(path: &Path) -> (Settings, Vec<String>, bool, Option<SettingsLoss>) {
    load_report(path, || std::thread::sleep(READ_RETRY_DELAY))
}

/// 同 load_settings_report；wait 是每次重試前的等待，測試用它在重試之間放開鎖。
fn load_report(
    path: &Path,
    wait: impl FnMut(),
) -> (Settings, Vec<String>, bool, Option<SettingsLoss>) {
    let read = read_with_retry(path, wait);
    // First of all, as the messages below are in this language.
    i18n::apply(read.as_deref().map(saved_language).unwrap_or_default());
    let bytes = match read {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let mut settings = with_default_views(Settings::default());
            settings.region = new_install_region();
            return (settings, Vec::new(), false, None);
        }
        Err(e) => {
            return (
                with_default_views(Settings::default()),
                vec![t!("settings.unreadable", error = e)],
                true,
                Some(SettingsLoss::Unread(None)),
            );
        }
    };
    let (mut settings, problem) = parse_lenient(&bytes);
    settings.column_widths = upgrade_column_widths(settings.column_widths);
    let usable = serde_json::from_slice::<Map<String, Value>>(&bytes).is_ok();
    // 沒有 views 欄位（舊版設定或整份壞掉）才補；views 是空陣列表示使用者全刪了。
    let has_views =
        serde_json::from_slice::<serde_json::Value>(&bytes).is_ok_and(|v| v.get("views").is_some());
    let settings = if has_views {
        settings
    } else {
        with_default_views(settings)
    };
    let Some(problem) = problem else {
        return (settings, Vec::new(), false, None);
    };
    let mut original = path.to_path_buf();
    let (note, need_backup) = match back_up(path) {
        Ok(Some(bak)) => {
            let note = t!("settings.original_saved", path = bak.display());
            original = bak;
            (note, false)
        }
        Ok(None) => (t!("settings.original_gone"), false),
        Err(e) => (t!("settings.original_not_saved", error = e), true),
    };
    let loss = match usable {
        true => SettingsLoss::Partial,
        false => SettingsLoss::Corrupt(original),
    };
    let problems = vec![t!(
        "settings.problem_and_backup",
        problem = problem,
        backup = note
    )];
    (settings, problems, need_backup, Some(loss))
}

/// The language in a settings file; System when there is none to be read.
fn saved_language(bytes: &[u8]) -> LangChoice {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|v| LangChoice::deserialize(v.get("language")?).ok())
        .unwrap_or_default()
}

/// 設定檔的備份路徑：原檔名加 `.bak`。
pub fn backup_path(path: &Path) -> PathBuf {
    let mut bak = path.as_os_str().to_owned();
    bak.push(".bak");
    PathBuf::from(bak)
}

/// 備份設定檔並回傳備份的路徑；原檔不存在（沒有東西要備份）時為 None。
/// 不蓋掉先前的備份：內容相同就沿用，不同就改用 `.bak2`、`.bak3`……
pub fn back_up(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let original = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let first = backup_path(path);
    let mut bak = first.clone();
    let mut n = 1;
    loop {
        match std::fs::read(&bak) {
            Ok(b) if b == original => return Ok(Some(bak)),
            Ok(_) => {
                n += 1;
                let mut name = first.as_os_str().to_owned();
                name.push(n.to_string());
                bak = PathBuf::from(name);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    if let Err(e) = std::fs::write(&bak, &original) {
        // 不留下寫到一半的備份。
        let _ = std::fs::remove_file(&bak);
        return Err(e);
    }
    Ok(Some(bak))
}

/// 寬鬆解析：先整份解析；失敗時逐欄、逐個陣列元素套用，套不上的欄位留預設值，套不上的元素丟掉。
/// 回傳設定與問題說明（沒有問題時為 `None`）。
fn parse_lenient(bytes: &[u8]) -> (Settings, Option<String>) {
    let input: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            return (
                Settings::default(),
                Some(t!("settings.not_json", error = e)),
            );
        }
    };
    if let Ok(s) = serde_json::from_value::<Settings>(input.clone()) {
        return (s, None);
    }
    if !input.is_object() {
        return (Settings::default(), Some(t!("settings.bad_format")));
    }
    let mut bad = Vec::new();
    let fits = |v| serde_json::from_value::<Settings>(v).is_ok();
    let settings = salvage(input, String::new(), &fits, &mut bad)
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    if bad.is_empty() {
        // 逐欄套用後沒有丟掉任何欄位（例如只是少了欄位），不算問題。
        return (settings, None);
    }
    (
        settings,
        Some(t!("settings.partly_unreadable", places = i18n::join(&bad))),
    )
}

/// 留下 `value` 裡讀得懂的部分：整個放得進設定（`fits`）就原樣保留，否則物件逐欄、
/// 陣列逐個元素再試，放不進去的丟掉並把位置記進 `bad`。
fn salvage(
    value: Value,
    place: String,
    fits: &dyn Fn(Value) -> bool,
    bad: &mut Vec<String>,
) -> Option<Value> {
    if fits(value.clone()) {
        return Some(value);
    }
    match value {
        Value::Object(fields) if fits(Value::Object(Map::new())) => {
            let mut kept = Map::new();
            for (key, v) in fields {
                let field_fits = |v| {
                    let mut with = kept.clone();
                    with.insert(key.clone(), v);
                    fits(Value::Object(with))
                };
                let field_place = if place.is_empty() {
                    key.clone()
                } else {
                    format!("{place}.{key}")
                };
                if let Some(v) = salvage(v, field_place, &field_fits, bad) {
                    kept.insert(key, v);
                }
            }
            Some(Value::Object(kept))
        }
        Value::Array(items) if fits(Value::Array(Vec::new())) => {
            let mut kept = Vec::new();
            for (i, v) in items.into_iter().enumerate() {
                let item_fits = |v| {
                    let mut with = kept.clone();
                    with.push(v);
                    fits(Value::Array(with))
                };
                // Views have a name: say which one it is.
                let item_place = match v.get("name").and_then(Value::as_str) {
                    Some(name) => t!(
                        "settings.named_item",
                        place = place,
                        number = i + 1,
                        name = name
                    ),
                    None => t!("settings.item", place = place, number = i + 1),
                };
                if let Some(v) = salvage(v, item_place, &item_fits, bad) {
                    kept.push(v);
                }
            }
            Some(Value::Array(kept))
        }
        _ => {
            bad.push(place);
            None
        }
    }
}

/// The titles that older versions saved widths under, and the column ids that replaced them.
/// These are keys in existing files, not text to show: never translate or rename them.
const OLD_COLUMN_TITLES: [(&str, &str); 15] = [
    ("縮圖", "thumbnail"),
    ("名稱", "name"),
    ("分數", "score"),
    ("標籤", "tags"),
    ("評價", "rating"),
    ("最近更新", "updated"),
    ("發行日", "released"),
    ("時數", "playtime"),
    ("近 30 天", "recent"),
    ("最後玩", "last_played"),
    ("成就", "achievements"),
    ("狀態", "status"),
    ("自評", "my_rating"),
    ("價格", "price"),
    ("折扣", "discount"),
];

/// Converts widths saved under the old column titles to column ids. Ids stay, and win over
/// the old title of the same column; unknown keys are dropped.
pub fn upgrade_column_widths(old: HashMap<String, u16>) -> HashMap<String, u16> {
    OLD_COLUMN_TITLES
        .iter()
        .filter_map(|&(title, id)| {
            let width = old.get(id).or_else(|| old.get(title))?;
            Some((id.to_string(), *width))
        })
        .collect()
}

/// 先寫 `.tmp` 再改名，避免留下寫到一半的設定檔。
pub fn save_settings(path: &Path, s: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

/// 測試用：以指定的共用模式開著檔案，模擬防毒或備份軟體鎖住它。
/// 0 是獨占；1 只准別人讀；2 只准別人寫；4 不准讀，但准許改名覆寫。
#[cfg(test)]
pub(crate) fn hold_for_test(path: &Path, share: u32) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .open(path)
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    /// 測試用暫存資料夾；離開作用域（含 panic）時清除。
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("scs-settings-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn wishlist_choice_round_trips_and_old_files_still_load() {
        let s = Settings {
            collection: CollectionChoice::Wishlist,
            ..Settings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""collection":"Wishlist""#), "{json}");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.collection, CollectionChoice::Wishlist);
        // 舊版設定：沒有願望清單、價格篩選與折扣權重。
        let old = r#"{"collection":"Library","filter":{"unplayed_only":true},"score":{"weights":{"rating":3}}}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.collection, CollectionChoice::Library);
        assert!(!s.filter.on_sale_only);
        assert_eq!(s.filter.price_max, None);
        assert_eq!(s.score.weights.discount, 0);
    }

    #[test]
    fn region_of_a_new_install_an_old_file_and_a_saved_one() {
        let dir = TempDir::new("region");
        let path = dir.0.join("settings.json");
        assert_ne!(new_install_region(), Region::Tw);
        assert_eq!(
            load_settings(&path).region,
            new_install_region(),
            "new install"
        );
        std::fs::write(&path, r#"{"account_id": 1}"#).unwrap();
        assert_eq!(
            load_settings(&path).region,
            Region::Tw,
            "from before regions"
        );
        for region in Region::ALL {
            let s = Settings {
                region,
                ..Settings::default()
            };
            save_settings(&path, &s).unwrap();
            assert_eq!(load_settings(&path).region, region);
        }
        // An unknown region is dropped alone.
        std::fs::write(&path, r#"{"account_id": 1, "region": "EU"}"#).unwrap();
        let s = load_settings(&path);
        assert_eq!((s.account_id, s.region), (Some(1), Region::Tw));
    }

    #[test]
    fn settings_roundtrip() {
        let dir = TempDir::new("roundtrip");
        let path = dir.0.join("settings.json");
        let s = Settings {
            account_id: Some(7),
            collection: CollectionChoice::One("uc-測試".into()),
            sort: vec![
                SortKey {
                    field: SortField::Tag,
                    descending: false,
                },
                SortKey {
                    field: SortField::Rating,
                    descending: true,
                },
            ],
            filter: Filter {
                unplayed_only: true,
                show_non_games: false,
                tag_ids: vec![1716],
                tags_all: true,
                tag_excluded: vec![1667],
                legacy_tags: Vec::new(),
                features: vec![12],
                min_rating: Some(80),
                ..Filter::default()
            },
            score: ScoreSettings {
                weights: crate::score::PRESETS[2].1,
                tag_prefs: vec![(19, -2)],
            },
            ..Settings::default()
        };
        save_settings(&path, &s).unwrap();
        assert!(!dir.0.join("settings.json.tmp").exists());
        let back = load_settings(&path);
        assert_eq!(back.account_id, Some(7));
        assert_eq!(back.collection, CollectionChoice::One("uc-測試".into()));
        assert_eq!(back.sort, s.sort);
        assert!(back.filter.unplayed_only);
        assert_eq!(back.filter, s.filter);
        assert_eq!(back.score, s.score, "權重與標籤偏好重開後還原");
    }

    #[test]
    fn one_bad_field_keeps_other_settings() {
        let dir = TempDir::new("onebad");
        let path = dir.0.join("settings.json");
        std::fs::write(
            &path,
            r#"{"account_id": 7, "collection": {"One": "uc-x"},
            "sort": [{"field": "Rating", "descending": true}],
            "filter": {"unplayed_only": true, "show_non_games": false, "min_rating": 300}}"#,
        )
        .unwrap();
        assert_eq!(load_settings(&path).account_id, Some(7));
    }

    #[test]
    fn filter_missing_bool_keeps_other_settings() {
        let dir = TempDir::new("nobool");
        let path = dir.0.join("settings.json");
        std::fs::write(
            &path,
            r#"{"account_id": 7, "filter": {"installed_only": true}}"#,
        )
        .unwrap();
        assert_eq!(load_settings(&path).account_id, Some(7));
        let (s, msgs, _, _) = load_settings_report(&path);
        assert!(s.filter.installed_only);
        assert!(
            msgs.is_empty(),
            "篩選少欄位是正常的舊檔，不算錯誤：{msgs:?}"
        );
    }

    #[test]
    fn bad_nested_field_only_resets_that_field() {
        let dir = TempDir::new("nested");
        let path = dir.0.join("settings.json");
        std::fs::write(
            &path,
            r#"{"account_id": 7, "collection": {"One": "uc-x"},
            "sort": [{"field": "Rating", "descending": true}],
            "filter": {"unplayed_only": true, "min_rating": 300, "features": [12]}}"#,
        )
        .unwrap();
        let (s, msgs, _, _) = load_settings_report(&path);
        assert_eq!(s.collection, CollectionChoice::One("uc-x".into()));
        assert_eq!(s.sort.len(), 1);
        assert!(s.filter.unplayed_only, "同一層其他欄位保留");
        assert_eq!(s.filter.features, vec![12]);
        assert_eq!(s.filter.min_rating, None, "壞掉的欄位改用預設值");
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("filter.min_rating"), "{}", msgs[0]);
    }

    #[test]
    fn language_is_kept_and_an_unknown_one_means_system() {
        let dir = TempDir::new("language");
        let path = dir.0.join("settings.json");
        let language = LangChoice::Fixed(Lang::ZhTw);
        let s = Settings {
            language,
            ..Settings::default()
        };
        save_settings(&path, &s).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(json.contains(r#""language": "zh-TW""#), "{json}");
        assert_eq!(load_settings(&path).language, language);

        for (field, known) in [
            ("", true),
            (r#""language": "system","#, true),
            (r#""language": "fr","#, false),
            (r#""language": null,"#, false),
            (r#""language": 3,"#, false),
            (r#""language": {"en": null},"#, false),
        ] {
            let json = format!(r#"{{{field} "account_id": 7, "views": []}}"#);
            std::fs::write(&path, &json).unwrap();
            let _ = std::fs::remove_file(backup_path(&path));
            let (s, msgs, need_backup, loss) = load_settings_report(&path);
            assert_eq!(s.language, LangChoice::System, "{field}");
            assert_eq!(s.account_id, Some(7), "{field}");
            assert!(!need_backup);
            if known {
                assert!(msgs.is_empty() && loss.is_none(), "{field}: {msgs:?}");
            } else {
                assert_eq!(loss, Some(SettingsLoss::Partial), "{field}");
                assert!(msgs.len() == 1 && msgs[0].contains("language"), "{msgs:?}");
                let bak = std::fs::read_to_string(backup_path(&path)).unwrap();
                assert_eq!(bak, json);
            }
        }
    }

    #[test]
    fn loading_applies_the_language() {
        let dir = TempDir::new("applies");
        let path = dir.0.join("settings.json");
        // Also when another field is bad: the message about it is in this language.
        std::fs::write(&path, r#"{"language": "ja", "account_id": "x"}"#).unwrap();
        let (s, msgs, ..) = load_settings_report(&path);
        assert_eq!(s.language, LangChoice::Fixed(Lang::Ja));
        assert_eq!(msgs.len(), 1);
        assert_eq!(i18n::lang(), Lang::Ja);
    }

    #[test]
    fn language_does_not_belong_to_a_view() {
        let mut s = with_default_views(Settings::default());
        s.language = LangChoice::Fixed(Lang::Ja);
        assert!(!s.view_modified());
        let name = s.views[1].name.clone();
        s.view_action(ViewAction::Switch(name)).unwrap();
        assert_eq!(s.language, LangChoice::Fixed(Lang::Ja));
    }

    #[test]
    fn good_settings_report_nothing_and_make_no_backup() {
        let dir = TempDir::new("good");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, r#"{"account_id": 7}"#).unwrap();
        let (s, msgs, _, _) = load_settings_report(&path);
        assert_eq!(s.account_id, Some(7));
        assert!(msgs.is_empty());
        assert!(!backup_path(&path).exists());
        let (_, msgs, _, _) = load_settings_report(&dir.0.join("nope.json"));
        assert!(msgs.is_empty(), "沒有設定檔不算錯誤");
    }

    #[test]
    fn corrupt_settings_are_not_silently_overwritten() {
        let dir = TempDir::new("keepbad");
        let path = dir.0.join("settings.json");
        let original = "{\"account_id\": 7, \"sort\": [";
        std::fs::write(&path, original).unwrap();
        let (s, msgs, _, _) = load_settings_report(&path);
        assert_eq!(s.account_id, None);
        assert_eq!(msgs.len(), 1, "整份壞掉要在錯誤列報告");
        // 程式接著會存檔覆寫 settings.json；原檔得留在 .bak。
        save_settings(&path, &s).unwrap();
        let bak = std::fs::read_to_string(backup_path(&path)).unwrap();
        assert_eq!(bak, original);
    }

    #[test]
    fn briefly_locked_settings_are_read_after_retry() {
        let dir = TempDir::new("brieflock");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, r#"{"account_id": 7, "views": []}"#).unwrap();
        let mut lock = Some(hold_for_test(&path, 0));
        // 第一次重試前放開鎖，不靠另一個執行緒計時。
        let (s, msgs, need_backup, _) = load_report(&path, || drop(lock.take()));
        assert!(lock.is_none(), "讀不到時要重試");
        assert_eq!(s.account_id, Some(7));
        assert!(msgs.is_empty() && !need_backup, "{msgs:?}");
    }

    #[test]
    fn locked_settings_are_retried_a_few_times_but_missing_ones_are_not() {
        let dir = TempDir::new("retries");
        let path = dir.0.join("settings.json");
        let waits = |path: &Path| {
            let mut n = 0;
            load_report(path, || {
                n += 1;
                assert!(n < 10, "停不下來");
            });
            n
        };
        assert_eq!(waits(&path), 0, "沒有檔案不用等");
        std::fs::write(&path, "{}").unwrap();
        let _lock = hold_for_test(&path, 0);
        assert_eq!(waits(&path), READ_ATTEMPTS - 1);
    }

    #[test]
    fn backups_are_numbered_and_never_overwritten() {
        let dir = TempDir::new("numbered");
        let path = dir.0.join("settings.json");
        assert_eq!(back_up(&path).unwrap(), None, "沒有原檔");
        for (content, name) in [
            ("一", "settings.json.bak"),
            ("二", "settings.json.bak2"),
            ("三", "settings.json.bak3"),
            ("二", "settings.json.bak2"),
        ] {
            std::fs::write(&path, content).unwrap();
            let bak = dir.0.join(name);
            assert_eq!(back_up(&path).unwrap(), Some(bak.clone()));
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), content);
        }
        // 先前的備份暫時讀不到、但寫得進去：不知道內容，不能蓋掉。
        let first = backup_path(&path);
        let lock = hold_for_test(&first, 2);
        assert!(back_up(&path).is_err());
        drop(lock);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "一");
    }

    #[test]
    fn unreadable_settings_need_backup_before_saving() {
        let dir = TempDir::new("locked");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, r#"{"account_id": 7, "views": []}"#).unwrap();
        let _lock = hold_for_test(&path, 0);
        let (s, msgs, need_backup, _) = load_settings_report(&path);
        assert_eq!(s.account_id, None);
        assert_eq!(s.views.len(), 3, "和第一次啟動一樣附上預設檢視");
        assert_eq!(msgs.len(), 1);
        assert!(need_backup, "原檔沒讀到，存檔前要先備份");
    }

    #[test]
    fn corrupt_settings_need_backup_before_saving_when_backup_failed() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("nobak");
            let path = dir.0.join("settings.json");
            std::fs::write(&path, "{").unwrap();
            // 備份位置被同名資料夾占住，備份一定失敗。
            std::fs::create_dir(backup_path(&path)).unwrap();
            let (_, msgs, need_backup, _) = load_settings_report(&path);
            assert!(msgs[0].contains("備份失敗"), "{}", msgs[0]);
            assert!(need_backup);
        });
    }

    #[test]
    fn later_backup_keeps_earlier_backup() {
        let dir = TempDir::new("twobaks");
        let path = dir.0.join("settings.json");
        // 同樣的內容讀兩次只留一份備份；內容不同時另存一份，不蓋掉先前的。
        for content in ["{第一份", "{第一份", "{第二份"] {
            std::fs::write(&path, content).unwrap();
            let (_, msgs, _, _) = load_settings_report(&path);
            assert_eq!(msgs.len(), 1);
        }
        let mut baks: Vec<String> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| *p != path)
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        baks.sort();
        assert_eq!(baks, ["{第一份", "{第二份"]);
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).unwrap(),
            "{第一份"
        );
    }

    #[test]
    fn bad_array_element_only_drops_that_element() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("badelement");
            let path = dir.0.join("settings.json");
            let original = r#"{"account_id": 7,
            "sort": [{"field": "Rating", "descending": true}, {"field": "Future", "descending": true}],
            "score": {"tag_prefs": [[19, 2], [21, 999]]},
            "views": [
                {"name": "甲", "sort": [{"field": "Name", "descending": false}], "filter": {"unplayed_only": true}},
                {"name": "乙", "collection": "Library",
                 "sort": [{"field": "Future", "descending": true}, {"field": "Rating", "descending": true}],
                 "filter": {"min_rating": 300, "tag_ids": [19, "x"]}},
                5
            ], "active_view": "乙"}"#;
            std::fs::write(&path, original).unwrap();
            let (s, msgs, need_backup, _) = load_settings_report(&path);
            let rating = SortKey {
                field: SortField::Rating,
                descending: true,
            };
            assert_eq!(s.account_id, Some(7));
            assert_eq!(s.sort, [rating]);
            assert_eq!(s.score.tag_prefs, [(19, 2)]);
            let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
            assert_eq!(names, ["甲", "乙"]);
            assert!(s.views[0].filter.unplayed_only && s.views[0].sort.len() == 1);
            assert_eq!(s.views[1].collection, CollectionChoice::Library);
            assert_eq!(s.views[1].sort, [rating], "只丟讀不懂的排序鍵");
            assert_eq!(s.views[1].filter.tag_ids, [19]);
            assert_eq!(s.views[1].filter.min_rating, None);
            assert_eq!(s.active_view.as_deref(), Some("乙"));
            assert_eq!(msgs.len(), 1);
            for place in [
                "sort 第 2 項",
                "score.tag_prefs 第 2 項",
                "views 第 2 項「乙」.sort 第 1 項",
                "views 第 2 項「乙」.filter.min_rating",
                "views 第 2 項「乙」.filter.tag_ids 第 2 項",
                "views 第 3 項",
            ] {
                assert!(msgs[0].contains(place), "{place}：{}", msgs[0]);
            }
            assert!(!need_backup, "讀取時已經備份");
            let bak = std::fs::read_to_string(backup_path(&path)).unwrap();
            assert_eq!(bak, original);
        });
    }

    fn sample_state() -> Settings {
        Settings {
            account_id: Some(7),
            collection: CollectionChoice::One("uc-甲".into()),
            sort: vec![SortKey {
                field: SortField::Rating,
                descending: true,
            }],
            filter: Filter {
                unplayed_only: true,
                tag_ids: vec![19],
                name_query: "魔".into(),
                ..Filter::default()
            },
            score: ScoreSettings {
                weights: crate::score::PRESETS[2].1,
                tag_prefs: vec![(19, 2)],
            },
            ..Settings::default()
        }
    }

    /// Every title the app used as a key, with the id that replaced it.
    const UPGRADES: [(&str, &str); 15] = [
        ("縮圖", "thumbnail"),
        ("名稱", "name"),
        ("分數", "score"),
        ("標籤", "tags"),
        ("評價", "rating"),
        ("最近更新", "updated"),
        ("發行日", "released"),
        ("時數", "playtime"),
        ("近 30 天", "recent"),
        ("最後玩", "last_played"),
        ("成就", "achievements"),
        ("狀態", "status"),
        ("自評", "my_rating"),
        ("價格", "price"),
        ("折扣", "discount"),
    ];

    fn widths(pairs: &[(&str, u16)]) -> HashMap<String, u16> {
        pairs.iter().map(|(k, w)| (k.to_string(), *w)).collect()
    }

    #[test]
    fn old_column_titles_become_ids_and_ids_stay() {
        for (title, id) in UPGRADES {
            let want = widths(&[(id, 123)]);
            assert_eq!(upgrade_column_widths(widths(&[(title, 123)])), want);
            assert_eq!(upgrade_column_widths(want.clone()), want);
        }
        let ids = UPGRADES.map(|(_, id)| id);
        assert_eq!(ids, crate::app::columns::COLUMNS.map(|c| c.id));
    }

    #[test]
    fn unknown_column_keys_are_dropped() {
        let old = widths(&[("不存在", 80), ("", 90), ("Name", 100), ("名稱", 300)]);
        assert_eq!(upgrade_column_widths(old), widths(&[("name", 300)]));
        assert!(upgrade_column_widths(HashMap::new()).is_empty());
    }

    /// All columns hold both keys, so whichever order the map yields, an old title would
    /// win somewhere if order mattered.
    #[test]
    fn column_id_wins_over_the_old_title() {
        let ids: Vec<_> = (100..).zip(UPGRADES).map(|(w, (_, id))| (id, w)).collect();
        let titles = UPGRADES.map(|(title, _)| (title, 999));
        for both in [
            [&ids[..], &titles[..]].concat(),
            [&titles[..], &ids[..]].concat(),
        ] {
            assert_eq!(upgrade_column_widths(widths(&both)), widths(&ids));
        }
    }

    #[test]
    fn loading_settings_upgrades_column_widths() {
        let dir = TempDir::new("widths");
        let path = dir.0.join("settings.json");
        // The second file also has a broken field, which takes the lenient path.
        for text in [
            r#"{"column_widths": {"名稱": 300, "price": 120}}"#,
            r#"{"account_id": "x", "column_widths": {"名稱": 300, "price": 120}}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            let want = widths(&[("name", 300), ("price", 120)]);
            assert_eq!(load_settings(&path).column_widths, want, "{text}");
        }
    }

    #[test]
    fn old_settings_upgrade_to_unnamed_view() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("upgrade");
            let path = dir.0.join("settings.json");
            std::fs::write(
                &path,
                r#"{"account_id": 7, "collection": {"One": "uc-x"},
            "sort": [{"field": "Rating", "descending": true}],
            "filter": {"unplayed_only": true, "tag_ids": [19]},
            "score": {"weights": {"rating": 5}}}"#,
            )
            .unwrap();
            let (s, msgs, _, _) = load_settings_report(&path);
            assert!(msgs.is_empty(), "{msgs:?}");
            // 目前狀態和升級前相同。
            assert_eq!(s.collection, CollectionChoice::One("uc-x".into()));
            assert_eq!(s.sort.len(), 1);
            assert!(s.filter.unplayed_only && s.filter.tag_ids == [19]);
            assert!(s.filter.name_query.is_empty());
            assert_eq!(s.score.weights.rating, 5);
            // 目前狀態成為「未命名」檢視，並附上內建檢視。
            assert_eq!(s.active_view.as_deref(), Some("未命名"));
            assert_eq!(s.views[0], s.snapshot("未命名"));
            assert!(!s.view_modified());
            let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
            assert_eq!(names, ["未命名", "口碑優先", "清庫存"]);
            assert!(!backup_path(&path).exists());
        });
    }

    #[test]
    fn new_install_gets_builtin_views_and_deleted_views_stay_deleted() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("fresh");
            let path = dir.0.join("settings.json");
            let (s, _, _, _) = load_settings_report(&path);
            assert_eq!(s.views.len(), 3);
            assert_eq!(s.active_view.as_deref(), Some("未命名"));
            // 使用者把檢視全刪了：存檔後重開不會再補回內建檢視。
            let mut s = s;
            s.views.clear();
            s.active_view = None;
            save_settings(&path, &s).unwrap();
            let back = load_settings(&path);
            assert!(back.views.is_empty());
            assert_eq!(back.active_view, None);
        });
    }

    #[test]
    fn builtin_views_match_score_presets() {
        with_lang(Lang::ZhTw, || {
            let views = builtin_views();
            let names: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
            assert_eq!(names, ["口碑優先", "清庫存"]);
            for (v, id) in views.iter().zip(["acclaimed", "backlog"]) {
                let preset = PRESETS.iter().find(|(p, _)| *p == id).unwrap();
                assert_eq!(v.score.weights, preset.1, "{id}");
                assert_eq!(
                    v.sort,
                    [SortKey {
                        field: SortField::Score,
                        descending: true
                    }]
                );
            }
            assert!(
                views
                    .iter()
                    .any(|v| v.name == "清庫存" && v.filter.unplayed_only)
            );
        });
    }

    #[test]
    fn views_roundtrip_and_remember_active() {
        let dir = TempDir::new("views");
        let path = dir.0.join("settings.json");
        let mut s = sample_state();
        assert_eq!(
            s.view_action(ViewAction::SaveAs("短的單人".into())),
            Ok(false)
        );
        s.filter.unplayed_only = false;
        assert_eq!(
            s.view_action(ViewAction::SaveAs("清單二".into())),
            Ok(false)
        );
        assert_eq!(
            s.view_action(ViewAction::Switch("短的單人".into())),
            Ok(true)
        );
        save_settings(&path, &s).unwrap();
        let back = load_settings(&path);
        assert_eq!(back.views, s.views);
        assert_eq!(
            back.active_view.as_deref(),
            Some("短的單人"),
            "停在上次用的那一組"
        );
        assert!(back.filter.unplayed_only);
        assert_eq!(back.filter.name_query, "魔");
        assert!(!back.view_modified());
    }

    #[test]
    fn switching_views_changes_whole_state_and_results() {
        with_lang(Lang::ZhTw, || {
            use crate::filter::FilterContext;
            use crate::model::{GameRow, filter_rows, sort_rows};
            let row = |appid, name: &str, playtime_min| GameRow {
                appid,
                name: name.into(),
                kind: Some("game".into()),
                tags: Vec::new(),
                review: None,
                last_update: None,
                release_date: None,
                release_ts: None,
                playtime_min,
                last_played: None,
                achievements: None,
                note: Default::default(),
                price_wanted: false,
                price: None,
                wishlist_added: None,
                recent_min: None,
                recent_earlier: false,
                price_trend: None,
                score: None,
            };
            let rows = vec![
                row(1, "Alpha 魔法", 0),
                row(2, "Beta", 30),
                row(3, "gamma 魔王", 60),
            ];
            let mut s = Settings {
                sort: vec![SortKey {
                    field: SortField::Name,
                    descending: true,
                }],
                filter: Filter {
                    name_query: "魔".into(),
                    ..Filter::default()
                },
                ..Settings::default()
            };
            s.view_action(ViewAction::SaveAs("甲".into())).unwrap();
            s.collection = CollectionChoice::Library;
            s.sort = vec![SortKey {
                field: SortField::Playtime,
                descending: false,
            }];
            s.filter = Filter {
                unplayed_only: true,
                ..Filter::default()
            };
            s.score.weights = PRESETS[3].1;
            s.view_action(ViewAction::SaveAs("乙".into())).unwrap();
            let result = |s: &Settings| {
                let mut rows = rows.clone();
                sort_rows(&mut rows, &s.sort);
                filter_rows(&rows, &s.filter, &FilterContext::default())
                    .iter()
                    .map(|r| r.appid)
                    .collect::<Vec<u32>>()
            };
            assert_eq!(result(&s), [1]);
            assert_eq!(s.view_action(ViewAction::Switch("甲".into())), Ok(true));
            assert_eq!(s.collection, CollectionChoice::AllCollections);
            assert_eq!(s.score.weights, PRESETS[0].1);
            assert_eq!(result(&s), [3, 1]);
            assert_eq!(s.view_action(ViewAction::Switch("乙".into())), Ok(true));
            assert_eq!(s.collection, CollectionChoice::Library);
            assert_eq!(s.score.weights, PRESETS[3].1);
            assert_eq!(result(&s), [1]);
            assert_eq!(
                s.view_action(ViewAction::Switch("丙".into())),
                Err("找不到檢視「丙」".to_string())
            );
        });
    }

    /// A price limit saved before there were regions is from Taiwan: the same limit set in
    /// Taiwan now is no change, one set in another region is.
    #[test]
    fn a_limit_without_a_region_is_one_from_taiwan() {
        let mut s = sample_state();
        s.view_action(ViewAction::SaveAs("甲".into())).unwrap();
        let view = s.views.iter_mut().find(|v| v.name == "甲").unwrap();
        view.filter.price_max = Some(400);
        view.filter.price_region = None;
        s.filter.price_max = Some(400);
        s.filter.price_region = Some(Region::Tw);
        assert!(!s.view_modified());
        s.filter.price_region = Some(Region::Us);
        assert!(s.view_modified());
        s.filter.price_region = None;
        assert!(!s.view_modified());
    }

    #[test]
    fn modified_save_and_revert() {
        let mut s = sample_state();
        assert!(s.active().is_none() && !s.view_modified());
        s.view_action(ViewAction::SaveAs("  甲  ".into())).unwrap();
        assert_eq!(s.active().unwrap().name, "甲", "名稱去掉前後空白");
        assert!(!s.view_modified());
        s.filter.min_rating = Some(80);
        assert!(s.view_modified());
        assert_eq!(s.view_action(ViewAction::Revert), Ok(true));
        assert_eq!(s.filter.min_rating, None);
        assert!(!s.view_modified());
        for change in [
            |f: &mut Filter| f.tags_all = true,
            |f: &mut Filter| f.tag_excluded = vec![492],
        ] {
            change(&mut s.filter);
            assert!(s.view_modified(), "標籤的全部符合與排除也算");
            assert_eq!(s.view_action(ViewAction::Revert), Ok(true));
            assert!(!s.view_modified());
        }
        s.score.weights.tags = 9;
        assert!(s.view_modified(), "分數權重也算");
        assert_eq!(s.view_action(ViewAction::Save), Ok(false));
        assert!(!s.view_modified());
        assert_eq!(s.active().unwrap().score.weights.tags, 9);
        assert_eq!(
            s.view_action(ViewAction::Revert),
            Ok(false),
            "沒改過，不用重建"
        );
    }

    #[test]
    fn bad_names_are_rejected_without_change() {
        let mut s = sample_state();
        s.view_action(ViewAction::SaveAs("甲".into())).unwrap();
        s.view_action(ViewAction::SaveAs("乙".into())).unwrap();
        let before = s.clone();
        for action in [
            ViewAction::SaveAs(" ".into()),
            ViewAction::SaveAs("甲".into()),
            ViewAction::Rename("甲".into()),
            ViewAction::Rename("".into()),
        ] {
            assert!(s.view_action(action.clone()).is_err(), "{action:?}");
            assert_eq!(s.views, before.views, "{action:?}");
            assert_eq!(s.active_view, before.active_view, "{action:?}");
        }
    }

    #[test]
    fn rename_and_delete_current_view() {
        let mut s = sample_state();
        s.view_action(ViewAction::SaveAs("甲".into())).unwrap();
        s.view_action(ViewAction::SaveAs("乙".into())).unwrap();
        assert_eq!(s.view_action(ViewAction::Rename("丙".into())), Ok(false));
        assert_eq!(s.active_view.as_deref(), Some("丙"));
        let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["甲", "丙"]);
        let state = s.snapshot("丙");
        assert_eq!(s.view_action(ViewAction::Delete), Ok(false));
        assert_eq!(s.views.len(), 1);
        assert_eq!(s.active_view, None);
        assert_eq!(s.snapshot("丙"), state, "刪除檢視不動目前狀態");
        assert!(s.view_action(ViewAction::Delete).is_err());
        assert!(s.view_action(ViewAction::Save).is_err());
        assert!(s.view_action(ViewAction::Revert).is_err());
        assert!(s.view_action(ViewAction::Rename("丁".into())).is_err());
    }

    #[test]
    fn active_view_with_unknown_name_counts_as_none() {
        let mut s = sample_state();
        s.active_view = Some("不存在".into());
        assert!(s.active().is_none());
        assert!(!s.view_modified());
    }

    #[test]
    fn corrupt_settings_fall_back_to_default() {
        let dir = TempDir::new("corrupt");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, "{\"account_id\": 7, \"sort\": [").unwrap();
        let s = load_settings(&path);
        assert_eq!(s.account_id, None);
        assert_eq!(s.collection, CollectionChoice::AllCollections);
        assert!(s.sort.is_empty());
        let missing = load_settings(&dir.0.join("nope.json"));
        assert_eq!(missing.account_id, None);
    }

    #[test]
    fn new_views_are_named_in_the_current_language_and_keep_their_names() {
        let dir = TempDir::new("names");
        let path = dir.0.join("settings.json");
        let names =
            |s: &Settings| -> Vec<String> { s.views.iter().map(|v| v.name.clone()).collect() };
        for (lang, want) in [
            (Lang::En, ["Unnamed", "Acclaimed", "Backlog"]),
            (Lang::ZhTw, ["未命名", "口碑優先", "清庫存"]),
            (Lang::De, ["Unbenannt", "Hochgelobt", "Ungespieltes"]),
        ] {
            let _ = std::fs::remove_file(&path);
            with_lang(lang, || {
                let s = load_settings(&path);
                assert_eq!(names(&s), want);
                assert_eq!(s.active_view.as_deref(), Some(want[0]));
                save_settings(&path, &s).unwrap();
            });
            let later = with_lang(Lang::Ja, || load_settings(&path));
            assert_eq!(names(&later), want, "{lang:?}");
            assert_eq!(later.active().unwrap().name, want[0]);
        }
        for lang in Lang::ALL {
            let s = with_lang(lang, || with_default_views(Settings::default()));
            let different: std::collections::HashSet<String> = names(&s).into_iter().collect();
            assert_eq!(different.len(), 3, "{lang:?}");
        }
    }

    #[test]
    fn refused_view_actions_say_why_in_both_languages() {
        let mut s = Settings::default();
        s.views = vec![s.snapshot("A")];
        for (lang, want) in [
            (
                Lang::En,
                [
                    "The view name cannot be empty",
                    "There is already a view named “A”",
                    "The view “B” was not found",
                    "No view is selected. Select one or save a new view first",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "檢視名稱不能空白",
                    "已有名為「A」的檢視",
                    "找不到檢視「B」",
                    "目前沒有選定的檢視，請先選一個或另存新檢視",
                ],
            ),
        ] {
            let got = with_lang(lang, || {
                [
                    ViewAction::SaveAs(" ".into()),
                    ViewAction::SaveAs("A".into()),
                    ViewAction::Switch("B".into()),
                    ViewAction::Save,
                ]
                .map(|action| s.view_action(action).unwrap_err())
            });
            assert_eq!(got, want);
        }
    }

    /// The texts up to the part that comes from the JSON parser or from Windows.
    #[test]
    fn problems_with_the_file_in_both_languages() {
        let dir = TempDir::new("languages");
        let path = dir.0.join("settings.json");
        let bak = backup_path(&path);
        let partly = r#"{"account_id": "x", "views": [{"name": "A", "sort": [5]}, 5]}"#;
        let messages = || {
            let _ = std::fs::remove_dir(&bak);
            let mut shown = Vec::new();
            for content in ["{", "5", partly] {
                let _ = std::fs::remove_file(&bak);
                std::fs::write(&path, content).unwrap();
                shown.extend(load_settings_report(&path).1);
            }
            let _ = std::fs::remove_file(&bak);
            std::fs::create_dir(&bak).unwrap();
            shown.extend(load_settings_report(&path).1);
            let _lock = hold_for_test(&path, 0);
            shown.extend(load_settings_report(&path).1);
            shown
        };
        for (lang, want) in [
            (
                Lang::En,
                [
                    (
                        "The settings file is damaged, so the default settings are used: ",
                        ". The original file was backed up as <bak>",
                    ),
                    (
                        "The settings file has the wrong format, so the default settings are used",
                        ". The original file was backed up as <bak>",
                    ),
                    (
                        "Parts of the settings file could not be read and were skipped or set to their \
                      defaults: account_id, views #1 “A”.sort #1, views #2",
                        ". The original file was backed up as <bak>",
                    ),
                    (
                        "Parts of the settings file could not be read and were skipped or set to their \
                      defaults: account_id, views #1 “A”.sort #1, views #2. The original file could \
                      not be backed up (",
                        "); it will not be overwritten until that works",
                    ),
                    (
                        "Could not read the settings file. The default settings are used for now; the \
                      original file will be backed up before anything is saved: ",
                        "",
                    ),
                ],
            ),
            (
                Lang::ZhTw,
                [
                    ("設定檔無法解析，已改用預設設定：", "；原檔已備份為 <bak>"),
                    ("設定檔格式不對，已改用預設設定", "；原檔已備份為 <bak>"),
                    (
                        "設定檔有內容無法讀取，已略過或改用預設值：account_id、views 第 1 項「A」.sort 第 1 項、views 第 2 項",
                        "；原檔已備份為 <bak>",
                    ),
                    (
                        "設定檔有內容無法讀取，已略過或改用預設值：account_id、views 第 1 項「A」.sort 第 1 項、views 第 2 項；原檔備份失敗（",
                        "），備份成功前不會存檔覆寫它",
                    ),
                    ("讀取設定檔失敗，本次改用預設設定；存檔前會先備份原檔：", ""),
                ],
            ),
        ] {
            let shown = with_lang(lang, messages);
            assert_eq!(shown.len(), want.len(), "{shown:#?}");
            for (text, (start, end)) in shown.iter().zip(want) {
                let end = end.replace("<bak>", &bak.display().to_string());
                assert!(text.starts_with(start) && text.ends_with(&end), "{text}");
            }
        }
    }
}
