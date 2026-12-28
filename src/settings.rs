//! Reading and writing the user settings (account, collection, sort, filter, named views), stored
//! in settings.json in the app's data folder.

use std::collections::{BTreeMap, HashMap};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::app::columns;
use crate::files;
use crate::i18n::{self, LangChoice};
use crate::model::{Filter, SortField, SortKey};
use crate::region::Region;
use crate::score::{PRESETS, ScoreSettings};
use crate::t;
use crate::update::UpdateSettings;

/// The set of games being viewed.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
pub enum CollectionChoice {
    /// The union of all collections (minus hidden games; dynamic collections count once the owned
    /// list is fetched and all their conditions are supported).
    #[default]
    AllCollections,
    /// The whole library (needs an API key).
    Library,
    /// A single collection (collection id).
    One(String),
    /// The wishlist of the current account (needs no API key); before it is fetched, or when that
    /// fails, all collections are shown for now, without changing the choice.
    Wishlist,
}

/// How the list is shown; not part of a view, so switching views does not change it.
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
    /// Column widths the user changed (px), by column code; not part of a view either.
    #[serde(serialize_with = "sorted")]
    pub column_widths: HashMap<String, u16>,
    /// The codes of the columns left out of the table, which keep their widths; not part of a view.
    pub hidden_columns: Vec<String>,
    /// The codes of the columns that are left out until the user shows them, and that the user
    /// shows; not part of a view.
    pub shown_columns: Vec<String>,
    /// The codes of the columns in the user's order, empty for the original order; not part of a
    /// view.
    pub column_order: Vec<String>,
    pub account_id: Option<u32>,
    pub collection: CollectionChoice,
    pub sort: Vec<SortKey>,
    pub filter: Filter,
    /// The weights and tag preferences of the score column.
    pub score: ScoreSettings,
    /// Saved named views; the collection, sort, filter and score above are the current state, not
    /// necessarily the same as a view.
    pub views: Vec<View>,
    /// The name of the chosen view; None (or a name that no longer exists) means the current state
    /// belongs to no view.
    pub active_view: Option<String>,
    /// The language of the app; not part of a view either.
    pub language: LangChoice,
    /// The Steam store region whose prices are shown; not part of a view, and independent of the
    /// language. A settings file from before there were regions has none: its prices were all
    /// from Taiwan. A new install takes the region of Windows.
    pub region: Region,
    /// Automatic update checks and the skipped version; not part of a view.
    pub update: UpdateSettings,
    /// Automatic backups; not part of a view.
    pub backup: BackupSettings,
}

/// The same widths always give the same text, by which an automatic backup sees that nothing
/// changed.
fn sorted<S: Serializer>(widths: &HashMap<String, u16>, s: S) -> Result<S::Ok, S::Error> {
    widths.iter().collect::<BTreeMap<_, _>>().serialize(s)
}

/// The backup choices in settings.json; a file from before there were automatic backups has none,
/// and gets the defaults.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct BackupSettings {
    /// Make a backup once a day (see app/automatic_backup.rs).
    pub automatic: bool,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self { automatic: true }
    }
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

/// A named view: a combination of collection, sort, filter and score settings.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct View {
    pub name: String,
    pub collection: CollectionChoice,
    pub sort: Vec<SortKey>,
    pub filter: Filter,
    pub score: ScoreSettings,
}

/// Actions of the "view" menu in the toolbar.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub enum ViewAction {
    /// Switch to the view with this name.
    Switch(String),
    /// Save the current state as a new view.
    SaveAs(String),
    /// Save the current state into the current view.
    Save,
    /// Rename the current view.
    Rename(String),
    /// Delete the current view (the current state stays and no longer belongs to any view).
    Delete,
    /// Restore the current state to how the view was saved.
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

/// View name: blanks around it are removed, and it must not be blank.
fn view_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        Err(t!("view.name_empty"))
    } else {
        Ok(name.to_string())
    }
}

impl Settings {
    /// Puts the column settings of a file in order: old titles become codes, default widths that
    /// the user did not choose go, a width of 0 (how versions before hidden_columns left a column
    /// out) means hidden, and unknown or repeated codes are dropped.
    pub fn clean_columns(&mut self) {
        let mut widths = upgrade_column_widths(std::mem::take(&mut self.column_widths));
        // Later versions save only chosen widths, so a file of theirs lacks some of these columns,
        // and a width that was set to exactly the default stays.
        if (OLD_DEFAULT_WIDTHS.iter()).all(|(id, _)| widths.contains_key(*id)) {
            widths.retain(|id, width| !OLD_DEFAULT_WIDTHS.contains(&(id.as_str(), *width)));
        }
        let (folded, widths): (HashMap<_, _>, HashMap<_, _>) =
            widths.into_iter().partition(|(_, width)| *width == 0);
        self.column_widths = widths;
        self.hidden_columns.extend(folded.into_keys());
        self.hidden_columns = columns::clean_hidden(&self.hidden_columns);
        self.shown_columns = columns::clean_shown(&self.shown_columns);
        self.column_order = columns::clean_order(&self.column_order);
    }

    pub fn column_shown(&self, id: &str) -> bool {
        let named = |list: &[String]| list.iter().any(|c| c == id);
        if columns::hidden_at_first(id) {
            named(&self.shown_columns)
        } else {
            !named(&self.hidden_columns)
        }
    }

    /// Shows a column or leaves it out; one that can_hide does not allow is the caller's to refuse.
    pub fn show_column(&mut self, id: &str, shown: bool) {
        let at_first = columns::hidden_at_first(id);
        // Only what differs from a new installation is kept.
        let list = if at_first {
            &mut self.shown_columns
        } else {
            &mut self.hidden_columns
        };
        list.retain(|c| c != id);
        if shown == at_first {
            list.push(id.to_string());
        }
    }

    /// Shows the columns of a new installation, in their order; the widths stay.
    pub fn reset_columns(&mut self) {
        self.hidden_columns.clear();
        self.shown_columns.clear();
        self.column_order.clear();
    }

    /// Saves the current state as a view named name.
    pub fn snapshot(&self, name: &str) -> View {
        View {
            name: name.to_string(),
            collection: self.collection.clone(),
            sort: self.sort.clone(),
            filter: self.filter.clone(),
            score: self.score.clone(),
        }
    }

    /// Applies a view as the current state; returns whether the state changed.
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

    /// The chosen view; None when none is chosen or the name no longer exists.
    pub fn active(&self) -> Option<&View> {
        self.active_index().ok().map(|i| &self.views[i])
    }

    /// The current state differs from the chosen view (shows "(modified)").
    /// Checked lists are compared without order: unchecking and checking again puts an item last,
    /// and the condition is still the same.
    pub fn view_modified(&self) -> bool {
        let sorted = |mut v: View| {
            let f = &mut v.filter;
            for ids in [
                &mut f.tag_ids,
                &mut f.tag_excluded,
                &mut f.friends,
                &mut f.features,
                &mut f.languages,
            ] {
                ids.sort_unstable();
            }
            f.my_tags.sort_unstable();
            f.my_tags_excluded.sort_unstable();
            f.hidden_statuses.sort_unstable_by_key(|s| *s as u8);
            // A limit from before there were regions is from Taiwan, as one set there now.
            f.price_region = f.price_max_region();
            v.score.tag_prefs.sort_unstable();
            v
        };
        self.active()
            .is_some_and(|v| sorted(v.clone()) != sorted(self.snapshot(&v.name)))
    }

    /// Runs a view action; returns whether the current collection, sort, filter or score changed
    /// (so the list is rebuilt).
    /// A blank or repeated name, or no chosen view, returns an error message and leaves the
    /// settings unchanged.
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

/// Reads the settings; when the file does not exist or its content is broken, returns the defaults
/// (fields that can be parsed are kept).
pub fn load_settings(path: &Path) -> Settings {
    load_settings_report(path).0
}

/// How many times and how far apart the settings file is read: reading is on the UI thread, so the
/// total wait is only about 300 ms.
const READ_ATTEMPTS: u32 = 4;
const READ_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Reads the settings file; antivirus, backup or sync software may lock it just then, so on failure
/// it waits (wait) and tries again. A file that does not exist is not retried.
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

/// What of the user's data the read settings are missing; a backup refuses or explains according to it.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsLoss {
    /// The file cannot be read and the settings are the defaults; after a save overwrites it, the
    /// backup of the original comes with it, None when the original is still in place.
    Unread(Option<PathBuf>),
    /// The whole content is broken and the settings are the defaults; with the place of the
    /// original file.
    Corrupt(PathBuf),
    /// Single parts that could not be understood were dropped; the rest is the user's.
    Partial,
}

/// Reads the settings and reports problems. When the whole file cannot be parsed, the defaults are
/// used; when a single field or array element is broken, only that one is dropped. When the content
/// has problems, the original file is backed up first (see `back_up`), so a later save does not
/// silently overwrite the only copy the user has. Returns the settings, the messages for the error
/// list, "a backup must succeed before saving" (true when the original cannot be read or the backup
/// failed), and what the settings are missing.
/// Also makes the saved language the current one.
pub fn load_settings_report(path: &Path) -> (Settings, Vec<String>, bool, Option<SettingsLoss>) {
    load_report(path, || std::thread::sleep(READ_RETRY_DELAY), true)
}

/// As load_settings_report, for a reader that may not write: nothing is backed up, and a problem
/// is reported as it is.
pub fn load_settings_read_only(path: &Path) -> (Settings, Vec<String>) {
    let (settings, problems, ..) =
        load_report(path, || std::thread::sleep(READ_RETRY_DELAY), false);
    (settings, problems)
}

/// The settings of a new install.
fn new_install() -> Settings {
    let mut settings = with_default_views(Settings::default());
    settings.region = new_install_region();
    settings
}

/// As load_settings_report; wait is the wait before each retry, which tests use to release a lock
/// between retries. Without may_write the original is not backed up.
fn load_report(
    path: &Path,
    wait: impl FnMut(),
    may_write: bool,
) -> (Settings, Vec<String>, bool, Option<SettingsLoss>) {
    let read = read_with_retry(path, wait);
    // First of all, as the messages below are in this language.
    i18n::apply(read.as_deref().map(saved_language).unwrap_or_default());
    let bytes = match read {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return (new_install(), Vec::new(), false, None);
        }
        Err(e) => {
            return (
                new_install(),
                vec![t!("settings.unreadable", error = e)],
                true,
                Some(SettingsLoss::Unread(None)),
            );
        }
    };
    let (mut settings, problem) = parse_lenient(&bytes);
    settings.clean_columns();
    let usable = serde_json::from_slice::<Map<String, Value>>(&bytes).is_ok();
    if !usable {
        // Not a file from before there were regions, which are from Taiwan.
        settings.region = new_install_region();
    }
    // Only added when there is no views field (older settings or a fully broken file); an empty
    // views array means the user deleted them all.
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
    if !may_write {
        return (settings, vec![problem], false, None);
    }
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

/// Backup path of the settings file: the original file name plus `.bak`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut bak = path.as_os_str().to_owned();
    bak.push(".bak");
    PathBuf::from(bak)
}

/// Backs up the settings file and returns the path of the backup; None when the original does not
/// exist (nothing to back up).
/// Earlier backups are not overwritten: the same content reuses one, different content goes to
/// `.bak2`, `.bak3`…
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
    // On the disk before the original is written over.
    files::create(&bak, |f| f.write_all(&original))?;
    Ok(Some(bak))
}

/// Lenient parsing: the whole file is parsed first; on failure each field and each array element is
/// applied one by one, a field that does not fit keeps its default, and an element that does not
/// fit is dropped.
/// Returns the settings and a description of the problems (`None` when there are none).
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
        // No field was dropped when applying field by field (for example, only fields were
        // missing), so it is not a problem.
        return (settings, None);
    }
    (
        settings,
        Some(t!("settings.partly_unreadable", places = i18n::join(&bad))),
    )
}

/// Keeps the parts of `value` that can be understood: if the whole fits in the settings (`fits`) it
/// is kept as it is; otherwise objects are tried field by field and arrays element by element, and
/// what does not fit is dropped with its place noted in `bad`.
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
    ("縮圖", "thumbnail"),     // cjk-ok: an old Chinese column title
    ("名稱", "name"),          // cjk-ok: an old Chinese column title
    ("分數", "score"),         // cjk-ok: an old Chinese column title
    ("標籤", "tags"),          // cjk-ok: an old Chinese column title
    ("評價", "rating"),        // cjk-ok: an old Chinese column title
    ("最近更新", "updated"),   // cjk-ok: an old Chinese column title
    ("發行日", "released"),    // cjk-ok: an old Chinese column title
    ("時數", "playtime"),      // cjk-ok: an old Chinese column title
    ("近 30 天", "recent"),    // cjk-ok: an old Chinese column title
    ("最後玩", "last_played"), // cjk-ok: an old Chinese column title
    ("成就", "achievements"),  // cjk-ok: an old Chinese column title
    ("狀態", "status"),        // cjk-ok: an old Chinese column title
    ("自評", "my_rating"),     // cjk-ok: an old Chinese column title
    ("價格", "price"),         // cjk-ok: an old Chinese column title
    ("折扣", "discount"),      // cjk-ok: an old Chinese column title
];

/// The default widths of these columns in versions before 1.0.0. Those saved the widths of all
/// columns once one was dragged, so theirs are not all widths that the user chose.
const OLD_DEFAULT_WIDTHS: [(&str, u16); 15] = [
    ("thumbnail", 96),
    ("name", 260),
    ("score", 60),
    ("tags", 240),
    ("rating", 220),
    ("updated", 95),
    ("released", 120),
    ("playtime", 90),
    ("recent", 150),
    ("last_played", 95),
    ("achievements", 120),
    ("status", 90),
    ("my_rating", 90),
    ("price", 190),
    ("discount", 70),
];

/// Columns added since widths are saved under ids; they never had an old title.
const NEWER_COLUMNS: [&str; 4] = ["players", "my_tags", "finished_on", "queue"];

/// Converts widths saved under the old column titles to column ids. Ids stay, and win over
/// the old title of the same column; unknown keys are dropped.
fn upgrade_column_widths(old: HashMap<String, u16>) -> HashMap<String, u16> {
    OLD_COLUMN_TITLES
        .iter()
        .filter_map(|&(title, id)| {
            let width = old.get(id).or_else(|| old.get(title))?;
            Some((id.to_string(), *width))
        })
        .chain(NEWER_COLUMNS.iter().filter_map(|&id| {
            let width = old.get(id)?;
            Some((id.to_string(), *width))
        }))
        .collect()
}

/// Written as a whole, so no half-written settings file is left.
pub fn save_settings(path: &Path, s: &Settings) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    files::replace(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::system::hold_for_test;

    /// Temporary folder for tests; removed when it leaves scope (also on panic).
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
        // Older settings: no wishlist, price filter or discount weight.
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

    /// The defaults of a file that could not be used are those of a new install, not of a file
    /// from before regions.
    #[test]
    fn region_after_a_damaged_or_locked_file_is_that_of_a_new_install() {
        let dir = TempDir::new("region-damaged");
        let path = dir.0.join("settings.json");
        let damaged: [&[u8]; 4] = [b"", br#"{"region": "US", "views": ["#, &[0; 4], b"[1]"];
        for bytes in damaged {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(
                load_settings(&path).region,
                new_install_region(),
                "{bytes:?}"
            );
            let (s, _) = load_settings_read_only(&path);
            assert_eq!(s.region, new_install_region(), "read only: {bytes:?}");
        }
        std::fs::write(&path, r#"{"region": "US"}"#).unwrap();
        let _lock = hold_for_test(&path, 0);
        assert_eq!(load_settings(&path).region, new_install_region(), "locked");
    }

    #[test]
    fn update_choices_of_an_old_file_and_a_saved_one() {
        let dir = TempDir::new("update");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, r#"{"account_id": 1}"#).unwrap();
        let (s, problems, _, loss) = load_settings_report(&path);
        assert_eq!(s.update, UpdateSettings::default(), "from before updates");
        assert!(s.update.auto_check);
        assert!(problems.is_empty() && loss.is_none(), "{problems:?}");
        let update = UpdateSettings {
            auto_check: false,
            skipped: Some("1.1.0".into()),
            last_check: Some(1_800_000_000),
        };
        let s = Settings {
            update: update.clone(),
            ..Settings::default()
        };
        save_settings(&path, &s).unwrap();
        assert_eq!(load_settings(&path).update, update);
        // A broken update part is dropped alone.
        std::fs::write(
            &path,
            r#"{"account_id": 1, "update": {"auto_check": "no"}}"#,
        )
        .unwrap();
        let s = load_settings(&path);
        assert_eq!(
            (s.account_id, s.update),
            (Some(1), UpdateSettings::default())
        );
    }

    #[test]
    fn automatic_backups_are_on_until_turned_off() {
        let dir = TempDir::new("automatic-backup");
        let path = dir.0.join("settings.json");
        for (text, on) in [
            (r#"{"account_id": 1}"#, true),
            (r#"{"account_id": 1, "backup": {}}"#, true),
            (
                r#"{"account_id": 1, "backup": {"automatic": false}}"#,
                false,
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            let (s, problems, _, loss) = load_settings_report(&path);
            assert_eq!(s.backup.automatic, on, "{text}");
            assert!(problems.is_empty() && loss.is_none(), "{problems:?}");
            save_settings(&path, &s).unwrap();
            assert_eq!(load_settings(&path).backup, s.backup, "{text}");
        }
    }

    #[test]
    fn settings_roundtrip() {
        let dir = TempDir::new("roundtrip");
        let path = dir.0.join("settings.json");
        let s = Settings {
            account_id: Some(7),
            collection: CollectionChoice::One("uc-test".into()),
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
        assert_eq!(back.collection, CollectionChoice::One("uc-test".into()));
        assert_eq!(back.sort, s.sort);
        assert!(back.filter.unplayed_only);
        assert_eq!(back.filter, s.filter);
        assert_eq!(
            back.score, s.score,
            "weights and tag preferences are restored after a restart"
        );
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

    /// Files from before the filter by friends have none; one that was edited brings no more than
    /// the app allows, and a friend nobody knows stays.
    #[test]
    fn picked_friends_are_bounded_and_older_files_have_none() {
        let dir = TempDir::new("friends");
        let path = dir.0.join("settings.json");
        let old = r#"{"filter": {"min_rating": 80}, "views": [{"name": "A", "filter": {}}]}"#;
        std::fs::write(&path, old).unwrap();
        let (s, msgs, _, _) = load_settings_report(&path);
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!((s.filter.min_rating, s.filter.friends.len()), (Some(80), 0));
        assert!(s.views[0].filter.friends.is_empty());

        let ids: Vec<u32> = [7, 7].into_iter().chain(100..200).collect();
        let edited = serde_json::json!({"filter": {"friends": ids}}).to_string();
        std::fs::write(&path, edited).unwrap();
        let friends = load_settings(&path).filter.friends;
        let want: Vec<u32> = [7].into_iter().chain(100..119).collect();
        assert_eq!(friends, want);
        assert_eq!(friends.len(), crate::model::MAX_PICKED_FRIENDS);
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
            "a filter missing fields is a normal older file, not an error: {msgs:?}"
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
        assert!(
            s.filter.unplayed_only,
            "other fields on the same level are kept"
        );
        assert_eq!(s.filter.features, vec![12]);
        assert_eq!(
            s.filter.min_rating, None,
            "a broken field takes the default value"
        );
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
        assert!(msgs.is_empty(), "no settings file is not an error");
    }

    #[test]
    fn corrupt_settings_are_not_silently_overwritten() {
        let dir = TempDir::new("keepbad");
        let path = dir.0.join("settings.json");
        let original = "{\"account_id\": 7, \"sort\": [";
        std::fs::write(&path, original).unwrap();
        let (s, msgs, _, _) = load_settings_report(&path);
        assert_eq!(s.account_id, None);
        assert_eq!(
            msgs.len(),
            1,
            "a fully broken file must be reported in the error list"
        );
        // The program then saves over settings.json; the original must stay in .bak.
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
        // The lock is released before the first retry, without relying on another thread's timing.
        let (s, msgs, need_backup, _) = load_report(&path, || drop(lock.take()), true);
        assert!(lock.is_none(), "it must retry when it cannot read");
        assert_eq!(s.account_id, Some(7));
        assert!(msgs.is_empty() && !need_backup, "{msgs:?}");
    }

    #[test]
    fn locked_settings_are_retried_a_few_times_but_missing_ones_are_not() {
        let dir = TempDir::new("retries");
        let path = dir.0.join("settings.json");
        let waits = |path: &Path| {
            let mut n = 0;
            load_report(
                path,
                || {
                    n += 1;
                    assert!(n < 10, "does not stop");
                },
                true,
            );
            n
        };
        assert_eq!(waits(&path), 0, "no file, no waiting");
        std::fs::write(&path, "{}").unwrap();
        let _lock = hold_for_test(&path, 0);
        assert_eq!(waits(&path), READ_ATTEMPTS - 1);
    }

    #[test]
    fn backups_are_numbered_and_never_overwritten() {
        let dir = TempDir::new("numbered");
        let path = dir.0.join("settings.json");
        assert_eq!(back_up(&path).unwrap(), None, "no original file");
        for (content, name) in [
            ("one", "settings.json.bak"),
            ("two", "settings.json.bak2"),
            ("three", "settings.json.bak3"),
            ("two", "settings.json.bak2"),
        ] {
            std::fs::write(&path, content).unwrap();
            let bak = dir.0.join(name);
            assert_eq!(back_up(&path).unwrap(), Some(bak.clone()));
            assert_eq!(std::fs::read_to_string(&bak).unwrap(), content);
        }
        // An earlier backup cannot be read for now, but can be written: its content is unknown, so
        // it must not be overwritten.
        let first = backup_path(&path);
        let lock = hold_for_test(&first, 2);
        assert!(back_up(&path).is_err());
        drop(lock);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one");
    }

    /// A reader that may not write keeps what it can of a broken file, says what is wrong, and
    /// leaves the folder as it was.
    #[test]
    fn read_only_settings_make_no_backup() {
        let dir = TempDir::new("readonly");
        let path = dir.0.join("settings.json");
        let broken = r#"{"account_id": 7, "sort": "not a list"}"#;
        std::fs::write(&path, broken).unwrap();
        let (s, msgs) = load_settings_read_only(&path);
        assert_eq!(s.account_id, Some(7));
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(!msgs[0].contains("backed up"), "{}", msgs[0]);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        let good = load_settings_read_only(&dir.0.join("missing.json"));
        assert!(good.1.is_empty(), "{:?}", good.1);
    }

    #[test]
    fn unreadable_settings_need_backup_before_saving() {
        let dir = TempDir::new("locked");
        let path = dir.0.join("settings.json");
        std::fs::write(&path, r#"{"account_id": 7, "views": []}"#).unwrap();
        let _lock = hold_for_test(&path, 0);
        let (s, msgs, need_backup, _) = load_settings_report(&path);
        assert_eq!(s.account_id, None);
        assert_eq!(
            s.views.len(),
            3,
            "the default views are added, as at the first start"
        );
        assert_eq!(msgs.len(), 1);
        assert!(
            need_backup,
            "the original was not read, so it must be backed up before saving"
        );
    }

    #[test]
    fn corrupt_settings_need_backup_before_saving_when_backup_failed() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("nobak");
            let path = dir.0.join("settings.json");
            std::fs::write(&path, "{").unwrap();
            // A folder with the same name takes the backup place, so the backup always fails.
            std::fs::create_dir(backup_path(&path)).unwrap();
            let (_, msgs, need_backup, _) = load_settings_report(&path);
            assert!(msgs[0].contains("備份失敗"), "{}", msgs[0]); // cjk-ok: zh-TW wording
            assert!(need_backup);
        });
    }

    #[test]
    fn later_backup_keeps_earlier_backup() {
        let dir = TempDir::new("twobaks");
        let path = dir.0.join("settings.json");
        // The same content read twice keeps only one backup; different content is saved separately,
        // without overwriting the earlier one.
        for content in ["{first", "{first", "{second"] {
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
        assert_eq!(baks, ["{first", "{second"]);
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).unwrap(),
            "{first"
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
                {"name": "First", "sort": [{"field": "Name", "descending": false}], "filter": {"unplayed_only": true}},
                {"name": "Second", "collection": "Library",
                 "sort": [{"field": "Future", "descending": true}, {"field": "Rating", "descending": true}],
                 "filter": {"min_rating": 300, "tag_ids": [19, "x"]}},
                5
            ], "active_view": "Second"}"#;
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
            assert_eq!(names, ["First", "Second"]);
            assert!(s.views[0].filter.unplayed_only && s.views[0].sort.len() == 1);
            assert_eq!(s.views[1].collection, CollectionChoice::Library);
            assert_eq!(
                s.views[1].sort,
                [rating],
                "only the sort key it cannot read is dropped"
            );
            assert_eq!(s.views[1].filter.tag_ids, [19]);
            assert_eq!(s.views[1].filter.min_rating, None);
            assert_eq!(s.active_view.as_deref(), Some("Second"));
            assert_eq!(msgs.len(), 1);
            for place in [
                "sort 第 2 項",                                   // cjk-ok: zh-TW wording
                "score.tag_prefs 第 2 項",                        // cjk-ok: zh-TW wording
                "views 第 2 項「Second」.sort 第 1 項",           // cjk-ok: zh-TW wording
                "views 第 2 項「Second」.filter.min_rating",      // cjk-ok: zh-TW wording
                "views 第 2 項「Second」.filter.tag_ids 第 2 項", // cjk-ok: zh-TW wording
                "views 第 3 項",                                  // cjk-ok: zh-TW wording
            ] {
                assert!(msgs[0].contains(place), "{place}: {}", msgs[0]);
            }
            assert!(!need_backup, "already backed up when reading");
            let bak = std::fs::read_to_string(backup_path(&path)).unwrap();
            assert_eq!(bak, original);
        });
    }

    fn sample_state() -> Settings {
        Settings {
            account_id: Some(7),
            collection: CollectionChoice::One("uc-first".into()),
            sort: vec![SortKey {
                field: SortField::Rating,
                descending: true,
            }],
            filter: Filter {
                unplayed_only: true,
                tag_ids: vec![19],
                name_query: "mag".into(),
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
        ("縮圖", "thumbnail"),     // cjk-ok: an old Chinese column title
        ("名稱", "name"),          // cjk-ok: an old Chinese column title
        ("分數", "score"),         // cjk-ok: an old Chinese column title
        ("標籤", "tags"),          // cjk-ok: an old Chinese column title
        ("評價", "rating"),        // cjk-ok: an old Chinese column title
        ("最近更新", "updated"),   // cjk-ok: an old Chinese column title
        ("發行日", "released"),    // cjk-ok: an old Chinese column title
        ("時數", "playtime"),      // cjk-ok: an old Chinese column title
        ("近 30 天", "recent"),    // cjk-ok: an old Chinese column title
        ("最後玩", "last_played"), // cjk-ok: an old Chinese column title
        ("成就", "achievements"),  // cjk-ok: an old Chinese column title
        ("狀態", "status"),        // cjk-ok: an old Chinese column title
        ("自評", "my_rating"),     // cjk-ok: an old Chinese column title
        ("價格", "price"),         // cjk-ok: an old Chinese column title
        ("折扣", "discount"),      // cjk-ok: an old Chinese column title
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
        // Every column of today, the newer ones too.
        let ids = crate::app::columns::COLUMNS.map(|c| c.id);
        let want = widths(&ids.map(|id| (id, 123)));
        assert_eq!(upgrade_column_widths(want.clone()), want);
        let old: Vec<_> = (ids.into_iter())
            .filter(|id| !NEWER_COLUMNS.contains(id))
            .collect();
        assert_eq!(old, UPGRADES.map(|(_, id)| id));
    }

    #[test]
    fn unknown_column_keys_are_dropped() {
        let old = widths(&[("不存在", 80), ("", 90), ("Name", 100), ("名稱", 300)]); // cjk-ok: unknown and old Chinese column titles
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
            r#"{"column_widths": {"名稱": 300, "price": 120}}"#, // cjk-ok: an old Chinese column title
            r#"{"account_id": "x", "column_widths": {"名稱": 300, "price": 120}}"#, // cjk-ok: an old Chinese column title
        ] {
            std::fs::write(&path, text).unwrap();
            let want = widths(&[("name", 300), ("price", 120)]);
            assert_eq!(load_settings(&path).column_widths, want, "{text}");
        }
    }

    /// Loads a settings file with this text; returns its widths, hidden columns and order.
    fn loaded_columns(text: &str) -> (HashMap<String, u16>, Vec<String>, Vec<String>) {
        // A folder for each test that calls this, as they run at the same time.
        let dir = TempDir::new(&format!("columns-{:?}", std::thread::current().id()));
        let path = dir.0.join("settings.json");
        std::fs::write(&path, text).unwrap();
        let s = load_settings(&path);
        (s.column_widths, s.hidden_columns, s.column_order)
    }

    #[test]
    fn column_choices_of_a_file_are_cleaned() {
        let none = Vec::<String>::new();
        // As version 1.1.0 wrote it.
        let (w, hidden, order) = loaded_columns(r#"{"column_widths": {"name": 300}, "views": []}"#);
        assert_eq!(w, widths(&[("name", 300)]));
        assert_eq!((hidden, order), (none.clone(), none.clone()));
        // A width of 0 hides the column, but not one that always stays.
        let (w, hidden, order) = loaded_columns(
            r#"{"column_widths": {"price": 0, "name": 0, "thumbnail": 0, "score": 1, "x": 0},
                "hidden_columns": ["tags"]}"#,
        );
        assert_eq!(w, widths(&[("score", 1)]));
        assert_eq!(hidden, ["tags", "price"]);
        assert_eq!(order, none);
        // Unknown and repeated ids; the hidden column keeps its width.
        let (w, hidden, order) = loaded_columns(
            r#"{"column_widths": {"price": 120}, "hidden_columns": ["price", "x", "price"],
                "column_order": ["thumbnail", "name", "tags", "x", "tags", "score", "tags"]}"#,
        );
        assert_eq!(w, widths(&[("price", 120)]));
        assert_eq!(hidden, ["price"]);
        assert_eq!(order[..4], ["thumbnail", "name", "tags", "rating"]);
        assert_eq!(order.len(), columns::COLUMNS.len());
        assert_eq!(order.iter().filter(|id| *id == "tags").count(), 1);
    }

    /// A file from before the column says nothing about it, and one of now only that it is shown.
    #[test]
    fn a_column_hidden_at_first_is_shown_only_when_chosen() {
        let load = |text: &str| {
            let mut s: Settings = serde_json::from_str(text).unwrap();
            s.clean_columns();
            s
        };
        let mut s = load(r#"{"hidden_columns": ["tags", "finished_on"], "views": []}"#);
        assert_eq!(s.hidden_columns, ["tags"]);
        assert!(!s.column_shown("finished_on") && !s.column_shown("tags"));
        assert!(s.column_shown("status"));
        for _ in 0..2 {
            s.show_column("finished_on", true);
            s.show_column("tags", true);
        }
        assert!(s.column_shown("finished_on") && s.column_shown("tags"));
        assert_eq!(s.shown_columns, ["finished_on"]);
        assert!(s.hidden_columns.is_empty());
        s = load(&serde_json::to_string(&s).unwrap());
        assert!(s.column_shown("finished_on"));
        s.show_column("status", false);
        s.reset_columns();
        assert!(!s.column_shown("finished_on") && s.column_shown("status"));
        s.show_column("finished_on", true);
        s.show_column("finished_on", false);
        assert!(!s.column_shown("finished_on") && s.hidden_columns.is_empty());
        let s = load(r#"{"shown_columns": ["x", "tags", "finished_on", "finished_on"]}"#);
        assert_eq!(s.shown_columns, ["finished_on"]);
    }

    /// Versions before 1.0.0 saved the widths of all columns once one was dragged.
    #[test]
    fn default_widths_saved_for_every_column_are_dropped_and_chosen_ones_stay() {
        let saved = |chosen: &[(&str, u16)]| {
            let mut all = widths(&OLD_DEFAULT_WIDTHS);
            all.extend(widths(chosen));
            all
        };
        let loaded = |widths: &HashMap<String, u16>| {
            loaded_columns(&serde_json::json!({"column_widths": widths, "views": []}).to_string())
        };
        let (w, hidden, _) = loaded(&saved(&[("name", 300), ("price", 0)]));
        assert_eq!(w, widths(&[("name", 300)]));
        assert_eq!(hidden, ["price"]);
        // Later versions save only the widths that the user chose, one equal to the default too.
        let mut some = saved(&[("name", 300)]);
        some.remove("tags");
        assert_eq!(loaded(&some).0, some);
        let one = widths(&[("released", 120)]);
        assert_eq!(loaded(&one).0, one);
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
            // The current state is the same as before the upgrade.
            assert_eq!(s.collection, CollectionChoice::One("uc-x".into()));
            assert_eq!(s.sort.len(), 1);
            assert!(s.filter.unplayed_only && s.filter.tag_ids == [19]);
            assert!(s.filter.name_query.is_empty());
            assert_eq!(s.score.weights.rating, 5);
            // The current state becomes the "unnamed" view, and the built-in views are added.
            assert_eq!(s.active_view.as_deref(), Some("未命名")); // cjk-ok: zh-TW wording
            assert_eq!(s.views[0], s.snapshot("未命名")); // cjk-ok: zh-TW wording
            assert!(!s.view_modified());
            let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
            assert_eq!(names, ["未命名", "口碑優先", "清庫存"]); // cjk-ok: zh-TW wording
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
            assert_eq!(s.active_view.as_deref(), Some("未命名")); // cjk-ok: zh-TW wording
            // The user deleted all views: after saving and restarting, the built-in views are not
            // added again.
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
            assert_eq!(names, ["口碑優先", "清庫存"]); // cjk-ok: zh-TW wording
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
                    .any(|v| v.name == "清庫存" && v.filter.unplayed_only) // cjk-ok: zh-TW wording
            );
        });
    }

    #[test]
    fn views_roundtrip_and_remember_active() {
        let dir = TempDir::new("views");
        let path = dir.0.join("settings.json");
        let mut s = sample_state();
        assert_eq!(
            s.view_action(ViewAction::SaveAs("Short solo".into())),
            Ok(false)
        );
        s.filter.unplayed_only = false;
        assert_eq!(
            s.view_action(ViewAction::SaveAs("List two".into())),
            Ok(false)
        );
        assert_eq!(
            s.view_action(ViewAction::Switch("Short solo".into())),
            Ok(true)
        );
        save_settings(&path, &s).unwrap();
        let back = load_settings(&path);
        assert_eq!(back.views, s.views);
        assert_eq!(
            back.active_view.as_deref(),
            Some("Short solo"),
            "it stays on the one used last"
        );
        assert!(back.filter.unplayed_only);
        assert_eq!(back.filter.name_query, "mag");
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
            };
            let rows = vec![
                row(1, "Alpha Magus", 0),
                row(2, "Beta", 30),
                row(3, "gamma Mage", 60),
            ];
            let mut s = Settings {
                sort: vec![SortKey {
                    field: SortField::Name,
                    descending: true,
                }],
                filter: Filter {
                    name_query: "mag".into(),
                    ..Filter::default()
                },
                ..Settings::default()
            };
            s.view_action(ViewAction::SaveAs("First".into())).unwrap();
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
            s.view_action(ViewAction::SaveAs("Second".into())).unwrap();
            let result = |s: &Settings| {
                let mut rows = rows.clone();
                sort_rows(&mut rows, &s.sort);
                filter_rows(&rows, &s.filter, &FilterContext::default())
                    .iter()
                    .map(|r| r.appid)
                    .collect::<Vec<u32>>()
            };
            assert_eq!(result(&s), [1]);
            assert_eq!(s.view_action(ViewAction::Switch("First".into())), Ok(true));
            assert_eq!(s.collection, CollectionChoice::AllCollections);
            assert_eq!(s.score.weights, PRESETS[0].1);
            assert_eq!(result(&s), [3, 1]);
            assert_eq!(s.view_action(ViewAction::Switch("Second".into())), Ok(true));
            assert_eq!(s.collection, CollectionChoice::Library);
            assert_eq!(s.score.weights, PRESETS[3].1);
            assert_eq!(result(&s), [1]);
            assert_eq!(
                s.view_action(ViewAction::Switch("Third".into())),
                Err("找不到檢視「Third」".to_string()) // cjk-ok: zh-TW wording
            );
        });
    }

    /// A price limit saved before there were regions is from Taiwan: the same limit set in
    /// Taiwan now is no change, one set in another region is.
    #[test]
    fn a_limit_without_a_region_is_one_from_taiwan() {
        let mut s = sample_state();
        s.view_action(ViewAction::SaveAs("First".into())).unwrap();
        let view = s.views.iter_mut().find(|v| v.name == "First").unwrap();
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
        s.view_action(ViewAction::SaveAs("  First  ".into()))
            .unwrap();
        assert_eq!(
            s.active().unwrap().name,
            "First",
            "blanks around the name are removed"
        );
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
            assert!(
                s.view_modified(),
                "all-tags matching and excluded tags count too"
            );
            assert_eq!(s.view_action(ViewAction::Revert), Ok(true));
            assert!(!s.view_modified());
        }
        for change in [
            |f: &mut Filter| f.my_tags = vec!["b".into(), "a".into()],
            |f: &mut Filter| f.my_tags_all = true,
            |f: &mut Filter| f.my_tags_excluded = vec!["d".into(), "c".into()],
        ] {
            change(&mut s.filter);
            assert!(s.view_modified(), "own tags count too");
            assert_eq!(s.view_action(ViewAction::Save), Ok(false));
        }
        s.filter.my_tags.reverse();
        s.filter.my_tags_excluded.reverse();
        assert!(!s.view_modified(), "in any order");
        s.filter.friends = vec![2, 1];
        assert!(s.view_modified(), "friends count too");
        assert_eq!(s.view_action(ViewAction::Save), Ok(false));
        s.filter.friends.reverse();
        assert!(!s.view_modified(), "in any order");
        s.score.weights.tags = 9;
        assert!(s.view_modified(), "score weights count too");
        assert_eq!(s.view_action(ViewAction::Save), Ok(false));
        assert!(!s.view_modified());
        assert_eq!(s.active().unwrap().score.weights.tags, 9);
        assert_eq!(
            s.view_action(ViewAction::Revert),
            Ok(false),
            "not changed, no rebuild"
        );
    }

    #[test]
    fn bad_names_are_rejected_without_change() {
        let mut s = sample_state();
        s.view_action(ViewAction::SaveAs("First".into())).unwrap();
        s.view_action(ViewAction::SaveAs("Second".into())).unwrap();
        let before = s.clone();
        for action in [
            ViewAction::SaveAs(" ".into()),
            ViewAction::SaveAs("First".into()),
            ViewAction::Rename("First".into()),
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
        s.view_action(ViewAction::SaveAs("First".into())).unwrap();
        s.view_action(ViewAction::SaveAs("Second".into())).unwrap();
        assert_eq!(s.view_action(ViewAction::Rename("Third".into())), Ok(false));
        assert_eq!(s.active_view.as_deref(), Some("Third"));
        let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["First", "Third"]);
        let state = s.snapshot("Third");
        assert_eq!(s.view_action(ViewAction::Delete), Ok(false));
        assert_eq!(s.views.len(), 1);
        assert_eq!(s.active_view, None);
        assert_eq!(
            s.snapshot("Third"),
            state,
            "deleting a view leaves the current state alone"
        );
        assert!(s.view_action(ViewAction::Delete).is_err());
        assert!(s.view_action(ViewAction::Save).is_err());
        assert!(s.view_action(ViewAction::Revert).is_err());
        assert!(s.view_action(ViewAction::Rename("Fourth".into())).is_err());
    }

    #[test]
    fn active_view_with_unknown_name_counts_as_none() {
        let mut s = sample_state();
        s.active_view = Some("missing".into());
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
            (Lang::ZhTw, ["未命名", "口碑優先", "清庫存"]), // cjk-ok: zh-TW wording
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
                    "檢視名稱不能空白",                           // cjk-ok: zh-TW wording
                    "已有名為「A」的檢視",                        // cjk-ok: zh-TW wording
                    "找不到檢視「B」",                            // cjk-ok: zh-TW wording
                    "目前沒有選定的檢視，請先選一個或另存新檢視", // cjk-ok: zh-TW wording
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
                    ("設定檔無法解析，已改用預設設定：", "；原檔已備份為 <bak>"), // cjk-ok: zh-TW wording
                    ("設定檔格式不對，已改用預設設定", "；原檔已備份為 <bak>"), // cjk-ok: zh-TW wording
                    (
                        "設定檔有內容無法讀取，已略過或改用預設值：account_id、views 第 1 項「A」.sort 第 1 項、views 第 2 項", // cjk-ok: zh-TW wording
                        "；原檔已備份為 <bak>", // cjk-ok: zh-TW wording
                    ),
                    (
                        "設定檔有內容無法讀取，已略過或改用預設值：account_id、views 第 1 項「A」.sort 第 1 項、views 第 2 項；原檔備份失敗（", // cjk-ok: zh-TW wording
                        "），備份成功前不會存檔覆寫它", // cjk-ok: zh-TW wording
                    ),
                    ("讀取設定檔失敗，本次改用預設設定；存檔前會先備份原檔：", ""), // cjk-ok: zh-TW wording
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
