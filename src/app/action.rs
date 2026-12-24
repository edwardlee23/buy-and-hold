//! User actions sent by the front end (matches Action in web/src/types.ts; change both together).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};

use super::App;
use super::columns::{COLUMNS, can_hide, default_key, header_click, moved};
use super::game_actions::GameAction;
use super::handoff::{Asked, Handoff, Task};
use crate::i18n::{self, LangChoice};
use crate::model::{Filter, NoteStatus, SortField};
use crate::notes::NoteChange;
use crate::region::Region;
use crate::score::{FACTORS, PRESETS, TAG_PREF_MAX, WEIGHT_MAX};
use crate::settings::{CollectionChoice, Layout, ViewAction};
use crate::t;
use crate::worker::Job;

/// The result of act (matches Acted in web/src/types.ts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Acted {
    /// The state version that includes this result.
    pub version: u64,
    /// false when saving a note or a view did not happen; the front end keeps the user's input, and the reason is in the error bar.
    pub ok: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Account {
        id: u32,
    },
    Collection {
        choice: CollectionChoice,
    },
    View {
        action: ViewAction,
    },
    Refresh,
    /// Change the layout (table or cards).
    Layout {
        layout: Layout,
    },
    Language {
        choice: LangChoice,
    },
    /// The Steam store region whose prices are shown; the language stays as it is.
    Region {
        region: Region,
    },
    /// The widths that the user chose, by column id; a column without one has the default width.
    ColumnWidths {
        widths: HashMap<String, u16>,
    },
    /// Show or hide a column of the table; not one that always stays.
    ShowColumn {
        id: String,
        shown: bool,
    },
    /// Move a column of the table one place up (to the left) or down.
    MoveColumn {
        id: String,
        up: bool,
    },
    /// Show all columns, in the original order; the widths stay.
    ResetColumns,
    /// Fields of the filter to change; the rest stay.
    Filter {
        filter: Map<String, Value>,
    },
    /// Check or uncheck one item of a filter list.
    FilterItem {
        item: FilterItem,
        on: bool,
    },
    /// Clear the conditions of "more filters".
    ClearExtra,
    /// Move this sort level one level up or down.
    MoveSort {
        field: SortField,
        forward: bool,
    },
    /// Toggle the direction of this sort level.
    FlipSort {
        field: SortField,
    },
    RemoveSort {
        field: SortField,
    },
    /// Add a sort level in the default direction.
    AddSort {
        field: SortField,
    },
    /// Click a column header.
    Header {
        field: SortField,
        shift: bool,
    },
    /// The weight of factor number index.
    Weight {
        index: usize,
        value: u8,
    },
    /// Preset number index.
    Preset {
        index: usize,
    },
    /// A tag preference; removed when pref is None.
    TagPref {
        id: u32,
        pref: Option<i8>,
    },
    SaveNote {
        account: u32,
        id: u32,
        change: NoteChange,
    },
    /// Change many games at once; counts only when all saves succeed.
    BulkNote {
        account: u32,
        ids: Vec<u32>,
        change: NoteChange,
    },
    /// Rename one of the user's own tags on every game of the account, and in the filter and the
    /// views.
    RenameMyTag {
        account: u32,
        from: String,
        to: String,
    },
    /// Take one of the user's own tags off every game of the account.
    DeleteMyTag {
        account: u32,
        name: String,
    },
    /// Set the target price of a game on the wishlist in a store region, in whole main units of its
    /// currency; None clears it.
    SetTarget {
        account: u32,
        id: u32,
        region: Region,
        amount: Option<u32>,
    },
    /// Force an update of this game.
    Force {
        id: u32,
    },
    /// Open the store page in the Steam app.
    OpenSteam {
        id: u32,
    },
    /// A click on the table thumbnail: the game's page in the Steam library, or its store page in
    /// the Steam app when it has no library page (see App::has_library_page).
    OpenThumb {
        id: u32,
    },
    /// Open the store page in the browser.
    OpenStore {
        id: u32,
    },
    /// Open an item of the game's news in the browser; the address is the one in the cache.
    OpenNews {
        id: u32,
        item: String,
    },
    /// One of Steam's own actions for the game, or its install folder (see game_actions.rs);
    /// done only when the game has it now.
    Game {
        id: u32,
        action: GameAction,
    },
    DismissError {
        line: String,
    },
    DismissDropped,
    DismissNotice,
    /// Turn the automatic update check on or off.
    AutoCheck {
        on: bool,
    },
    /// Do not offer this version again after an automatic check.
    SkipUpdate {
        version: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterItem {
    /// A tag is on one side only: adding it replaces the other side, and removing either side unselects it.
    TagIds(u32),
    TagExcluded(u32),
    /// The same for the user's own tags.
    MyTags(String),
    MyTagsExcluded(String),
    Features(u32),
    Languages(u32),
    HiddenStatuses(NoteStatus),
}

/// Applies the fields to change to the current filter.
fn merged(filter: &Filter, patch: Map<String, Value>) -> serde_json::Result<Filter> {
    let mut all = serde_json::to_value(filter)?;
    for (name, value) in patch {
        // The backend turns old tags into IDs; the ones the front end sends back are not used. The region of the price limit is the
        // backend's too.
        if name != "tags" && name != "price_region" {
            all[name] = value;
        }
    }
    serde_json::from_value(all)
}

fn set_item<T: PartialEq>(list: &mut Vec<T>, item: T, on: bool) {
    list.retain(|x| *x != item);
    if on {
        list.push(item);
    }
}

/// The store page address for the Steam app; when Windows opens it, Steam handles it.
fn steam_uri(appid: u32) -> String {
    format!("steam://store/{appid}")
}

/// The game's page in the Steam library; only an owned game has one.
fn library_uri(appid: u32) -> String {
    format!("steam://nav/games/details/{appid}")
}

fn store_url(appid: u32) -> String {
    format!("https://store.steampowered.com/app/{appid}")
}

impl App {
    pub fn act(&mut self, action: Action) -> Acted {
        let mut ok = true;
        self.version += 1;
        self.touch(false);
        match action {
            Action::Account { id } => {
                let known = self.accounts.iter().any(|a| a.account_id == id);
                if known && self.settings.account_id != Some(id) {
                    self.settings.account_id = Some(id);
                    self.mark_dirty();
                    self.load_account();
                }
            }
            Action::Collection { choice } => {
                // Compare with the saved selection, not the one shown: when "whole library" is saved but falls back for now,
                // selecting "all collections" must still take effect.
                if self.settings.collection != choice {
                    self.settings.collection = choice;
                    self.mark_dirty();
                    self.rebuild_all(true);
                }
            }
            Action::View { action } => ok = self.apply_view(action),
            Action::Refresh => self.refresh(),
            Action::Layout { layout } => {
                self.settings.layout = layout;
                self.mark_dirty();
                // The rows too: whether a number of players is on its way depends on it.
                self.touch(true);
                self.players_change();
            }
            Action::Language { choice } => {
                self.settings.language = choice;
                self.mark_dirty();
                // Also for the same choice: the system may have another language by now.
                let before = i18n::lang();
                i18n::apply(choice);
                let changed = i18n::lang() != before;
                self.rebuild_all(changed);
                if changed {
                    self.language_changed();
                }
            }
            Action::Region { region } => {
                if self.settings.region != region {
                    self.settings.region = region;
                    self.mark_dirty();
                    // This region's prices as far as they are fetched; the worker fetches the rest
                    // in it. The filter is kept as it is: a limit of another region waits.
                    self.rebuild_all(false);
                    self.send_prices();
                }
            }
            Action::ColumnWidths { widths } => {
                self.settings.column_widths = (widths.into_iter())
                    .filter(|(id, width)| *width > 0 && COLUMNS.iter().any(|c| c.id == id))
                    .collect();
                self.mark_dirty();
            }
            Action::ShowColumn { id, shown } => {
                if can_hide(&id) {
                    set_item(&mut self.settings.hidden_columns, id, !shown);
                    self.columns_shown_changed();
                }
            }
            Action::MoveColumn { id, up } => {
                if let Some(order) = moved(&self.settings.column_order, &id, up) {
                    self.settings.column_order = order;
                    self.mark_dirty();
                }
            }
            Action::ResetColumns => {
                self.settings.hidden_columns.clear();
                self.settings.column_order.clear();
                self.columns_shown_changed();
            }
            Action::Filter { filter } => {
                let limit_set = filter.contains_key("price_max");
                match merged(&self.settings.filter, filter) {
                    Ok(mut filter) => {
                        // A limit is in the currency of the region that it is set in; the same
                        // amount again is not a new limit.
                        if limit_set && filter.price_max != self.settings.filter.price_max {
                            filter.price_region = filter.price_max.map(|_| self.settings.region);
                        }
                        self.settings.filter = filter;
                        self.filter_changed();
                    }
                    Err(e) => self.push_error(t!("filter.not_applied", error = e)),
                }
            }
            Action::FilterItem { item, on } => {
                let f = &mut self.settings.filter;
                match item {
                    FilterItem::TagIds(id) => {
                        set_item(&mut f.tag_ids, id, on);
                        set_item(&mut f.tag_excluded, id, false);
                    }
                    FilterItem::TagExcluded(id) => {
                        set_item(&mut f.tag_excluded, id, on);
                        set_item(&mut f.tag_ids, id, false);
                    }
                    FilterItem::MyTags(name) => {
                        f.set_my_tag(&name, on, false);
                    }
                    FilterItem::MyTagsExcluded(name) => {
                        f.set_my_tag(&name, false, on);
                    }
                    FilterItem::Features(id) => set_item(&mut f.features, id, on),
                    FilterItem::Languages(id) => set_item(&mut f.languages, id, on),
                    FilterItem::HiddenStatuses(s) => set_item(&mut f.hidden_statuses, s, on),
                }
                self.filter_changed();
            }
            Action::ClearExtra => {
                self.settings.filter.clear_extra();
                self.filter_changed();
            }
            Action::MoveSort { field, forward } => {
                let sort = &mut self.settings.sort;
                if let Some(i) = sort.iter().position(|k| k.field == field) {
                    let to = if forward { i.saturating_sub(1) } else { i + 1 };
                    if to < sort.len() {
                        sort.swap(i, to);
                        self.sort_changed();
                    }
                }
            }
            Action::FlipSort { field } => {
                if let Some(k) = self.settings.sort.iter_mut().find(|k| k.field == field) {
                    k.descending = !k.descending;
                    self.sort_changed();
                }
            }
            Action::RemoveSort { field } => {
                self.settings.sort.retain(|k| k.field != field);
                self.sort_changed();
            }
            Action::AddSort { field } => {
                if !self.settings.sort.iter().any(|k| k.field == field) {
                    self.settings.sort.push(default_key(field));
                    self.sort_changed();
                }
            }
            Action::Header { field, shift } => {
                header_click(&mut self.settings.sort, field, shift);
                self.sort_changed();
            }
            Action::Weight { index, value } => {
                if let Some(f) = FACTORS.get(index) {
                    *f.weight_mut(&mut self.settings.score.weights) = value.min(WEIGHT_MAX);
                    self.score_changed();
                }
            }
            Action::Preset { index } => {
                if let Some((_, w)) = PRESETS.get(index) {
                    self.settings.score.weights = *w;
                    self.score_changed();
                }
            }
            Action::TagPref { id, pref } => {
                let prefs = &mut self.settings.score.tag_prefs;
                let i = prefs.iter().position(|(t, _)| *t == id);
                match (pref.map(|p| p.clamp(-TAG_PREF_MAX, TAG_PREF_MAX)), i) {
                    (Some(p), Some(i)) => prefs[i].1 = p,
                    (Some(p), None) => prefs.push((id, p)),
                    (None, Some(i)) => {
                        prefs.remove(i);
                    }
                    (None, None) => {}
                }
                self.score_changed();
            }
            Action::SaveNote {
                account,
                id,
                change,
            } => ok = self.change_notes(account, &[id], change),
            Action::BulkNote {
                account,
                ids,
                change,
            } => ok = self.change_notes(account, &ids, change),
            Action::RenameMyTag { account, from, to } => {
                ok = self.rename_my_tag(account, &from, &to);
            }
            Action::DeleteMyTag { account, name } => ok = self.delete_my_tag(account, &name),
            Action::SetTarget {
                account,
                id,
                region,
                amount,
            } => ok = self.set_target(account, id, region, amount),
            Action::Force { id } => {
                self.thumbs.retry(id);
                self.touch(true);
                self.send(Job::ForceOne(i18n::lang(), id));
                if self.wanted_achievements().contains(&id) {
                    self.request_achievements(true);
                }
                self.force_players(id);
            }
            Action::OpenThumb { id } if self.has_library_page(id) => {
                self.hand_over(Asked::Library, Task::Open(library_uri(id)));
            }
            Action::OpenSteam { id } | Action::OpenThumb { id } => {
                self.hand_over(Asked::StoreInSteam, Task::Open(steam_uri(id)));
            }
            Action::OpenStore { id } => {
                self.hand_over(Asked::StoreInBrowser, Task::Open(store_url(id)));
            }
            Action::OpenNews { id, item } => self.open_news(id, &item),
            Action::Game { id, action } => self.run_game_action(id, action),
            Action::DismissError { line } => self.errors.dismiss(&line),
            Action::DismissDropped => self.errors.clear_dropped(),
            Action::DismissNotice => self.notice = None,
            Action::AutoCheck { on } => {
                self.settings.update.auto_check = on;
                self.mark_dirty();
            }
            Action::SkipUpdate { version } => {
                self.settings.update.skipped = Some(version);
                self.mark_dirty();
            }
        }
        Acted {
            version: self.version,
            ok,
        }
    }

    /// Leaves work for the shell to run without the App lock.
    pub(super) fn hand_over(&mut self, asked: Asked, task: Task) {
        self.handoff = Some(Handoff { asked, task });
    }

    fn filter_changed(&mut self) {
        self.mark_dirty();
        self.touch(true);
        self.players_change();
    }

    /// The rows too: whether a number of players or an update is on its way depends on it.
    fn columns_shown_changed(&mut self) {
        self.mark_dirty();
        self.touch(true);
        self.players_change();
    }

    fn sort_changed(&mut self) {
        self.mark_dirty();
        self.resort();
        self.players_change();
    }

    fn score_changed(&mut self) {
        self.mark_dirty();
        self.rescore();
        // One of its factors is the last update.
        self.players_change();
    }
}

/// Opens an address with the program Windows has for it: the default browser for https, and for
/// steam:// Steam itself, which is started if needed, without the browser asking first.
#[cfg(not(test))]
const OPENER: &str = "explorer.exe";
/// Does not exist: tests open nothing and see the message for a failure.
#[cfg(test)]
const OPENER: &str = "buy-and-hold-test-no-such-program.exe";

/// The addresses are made here and in game_actions.rs, or come from a game's news and are checked
/// (news.rs); the front end only gives ids.
/// The demo opens nothing: its games do not exist, and it hands no address to the system.
pub(super) fn open(url: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    if cfg!(feature = "demo") && !cfg!(test) {
        return Ok(());
    }
    std::process::Command::new(OPENER)
        .arg(url)
        .spawn()
        .map(drop)
}

/// The folder as a NUL-terminated wide string, the whole path as one argument; a path with a
/// NUL in it cannot be given.
fn wide(path: &std::path::Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

/// Opens a folder in Explorer with ShellExecuteW's "explore" verb: the path is one argument with
/// no command line in between (explorer.exe would split one at commas), and the verb opens only
/// folders, never runs a file. The demo opens nothing.
pub(super) fn open_folder(folder: &std::path::Path) -> std::io::Result<()> {
    let path = wide(folder)?;
    if cfg!(feature = "demo") && !cfg!(test) {
        return Ok(());
    }
    explore(&path)
}

/// ShellExecuteW's shape. Tests put a stand-in in its place (see EXECUTE), so the code around it
/// runs in tests too, and nothing is opened.
type Execute = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    i32,
) -> *mut std::ffi::c_void;

#[cfg(not(test))]
const EXECUTE: Execute = windows_sys::Win32::UI::Shell::ShellExecuteW;
#[cfg(test)]
const EXECUTE: Execute = tests::fake_execute;

/// COM for the current thread while this lives: ShellExecuteW can hand the work to a shell extension
/// that needs it.
struct Com {
    /// false when the thread already has COM of another kind; it is used as it is.
    ours: bool,
}

impl Com {
    const KIND: u32 = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;

    fn start() -> Self {
        // SAFETY: the reserved pointer must be null.
        let result = unsafe { CoInitializeEx(std::ptr::null(), Self::KIND) };
        Self { ours: result >= 0 }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.ours {
            // SAFETY: matches the successful CoInitializeEx of start; Com stays on its thread, as
            // it is only a local variable of explore.
            unsafe { CoUninitialize() };
        }
    }
}

fn explore(path: &[u16]) -> std::io::Result<()> {
    const SW_SHOWNORMAL: i32 = 1;
    let _com = Com::start();
    let verb: Vec<u16> = "explore\0".encode_utf16().collect();
    // SAFETY: both strings are NUL-terminated and outlive the call; the other pointers may be null.
    let code = unsafe {
        EXECUTE(
            std::ptr::null_mut(),
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    // More than 32 is success. 0 is out of memory. 2, 3, 5 and 8 are the same as Windows' error
    // codes, which have a text in the user's language; the rest are ShellExecute's own.
    match code {
        33.. => Ok(()),
        0 => Err(std::io::ErrorKind::OutOfMemory.into()),
        2 | 3 | 5 | 8 => Err(std::io::Error::from_raw_os_error(code as i32)),
        _ => Err(std::io::Error::other(format!(
            "ShellExecute returned {code}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::{app, refreshed};
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::model::SortKey;
    use crate::state::Source;
    use crate::steam::appinfo::AppMeta;
    use serde_json::json;
    use windows_sys::Win32::System::Com::{
        APTTYPE, APTTYPE_MAINSTA, APTTYPE_MTA, APTTYPE_STA, COINIT_MULTITHREADED,
        CoGetApartmentType,
    };

    /// The JSON the front end sends.
    fn send(app: &mut App, json: serde_json::Value) {
        app.act(serde_json::from_value(json).unwrap());
    }

    fn shown(app: &App) -> Vec<u32> {
        app.visible().iter().map(|r| r.appid).collect()
    }

    thread_local! {
        /// What the stand-in for ShellExecuteW returns, and the verb and file it was given.
        static EXECUTED: std::cell::RefCell<(isize, Vec<(String, String)>)> =
            const { std::cell::RefCell::new((2, Vec::new())) };
    }

    thread_local! {
        /// The kind of COM the stand-in for ShellExecuteW ran with.
        static APARTMENT: std::cell::Cell<Option<APTTYPE>> = const { std::cell::Cell::new(None) };
    }

    /// The kind of COM of this thread; None without COM.
    fn apartment() -> Option<APTTYPE> {
        let (mut kind, mut qualifier) = (0, 0);
        // SAFETY: both point to variables of the right type.
        let result = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) };
        (result >= 0).then_some(kind)
    }

    /// A single-threaded apartment for the call only; COM the thread has already is left alone.
    #[test]
    fn a_folder_is_opened_with_com() {
        let single = |a| matches!(a, Some(APTTYPE_STA | APTTYPE_MAINSTA));
        let path = std::path::Path::new("D:\\Games");
        std::thread::spawn(move || {
            let _ = open_folder(path);
            assert!(single(APARTMENT.get()), "{:?}", APARTMENT.get());
            assert!(!single(apartment()), "ended with the call");
            // SAFETY: the reserved pointer is null; ended below.
            assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) } >= 0);
            let _ = open_folder(path);
            assert_eq!(APARTMENT.get(), Some(APTTYPE_MTA));
            // SAFETY: ends the COM started above.
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    /// Reads a NUL-terminated wide string.
    unsafe fn read(p: *const u16) -> String {
        let mut n = 0;
        // SAFETY: the caller gives a NUL-terminated string.
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        // SAFETY: n characters were read above.
        String::from_utf16(unsafe { std::slice::from_raw_parts(p, n) }).unwrap()
    }

    pub(super) unsafe extern "system" fn fake_execute(
        _: *mut std::ffi::c_void,
        verb: *const u16,
        file: *const u16,
        _: *const u16,
        _: *const u16,
        _: i32,
    ) -> *mut std::ffi::c_void {
        // SAFETY: explore passes NUL-terminated strings.
        let call = unsafe { (read(verb), read(file)) };
        APARTMENT.set(apartment());
        EXECUTED.with_borrow_mut(|(code, calls)| {
            calls.push(call);
            *code as *mut std::ffi::c_void
        })
    }

    /// The whole path, commas included, is one NUL-terminated argument of the "explore" verb;
    /// only a result above 32 is success.
    #[test]
    fn a_folder_is_given_whole() {
        let path = std::path::Path::new("D:\\Games\\a, b");
        let got = wide(path).unwrap();
        assert_eq!(got.last(), Some(&0));
        assert_eq!(got.iter().filter(|c| **c == 0).count(), 1);
        let nul = std::path::Path::new("a\0b");
        assert_eq!(
            wide(nul).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            open_folder(nul).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        for (code, ok) in [(33, true), (32, false), (2, false), (0, false)] {
            EXECUTED.with_borrow_mut(|e| *e = (code, Vec::new()));
            assert_eq!(open_folder(path).is_ok(), ok, "{code}");
            let calls = EXECUTED.with_borrow(|e| e.1.clone());
            assert_eq!(calls, [("explore".into(), "D:\\Games\\a, b".into())]);
        }
        for (code, kind, windows) in [
            (0, std::io::ErrorKind::OutOfMemory, None),
            (2, std::io::ErrorKind::NotFound, Some(2)),
            (3, std::io::ErrorKind::NotFound, Some(3)),
            (5, std::io::ErrorKind::PermissionDenied, Some(5)),
            (8, std::io::ErrorKind::OutOfMemory, Some(8)),
            (31, std::io::ErrorKind::Other, None),
        ] {
            EXECUTED.with_borrow_mut(|e| *e = (code, Vec::new()));
            let e = open_folder(path).unwrap_err();
            assert_eq!((e.kind(), e.raw_os_error()), (kind, windows), "{code}");
            if kind == std::io::ErrorKind::Other {
                assert_eq!(e.to_string(), "ShellExecute returned 31");
            }
        }
    }

    #[test]
    fn urls_contain_only_appid() {
        assert_eq!(steam_uri(620), "steam://store/620");
        assert_eq!(library_uri(620), "steam://nav/games/details/620");
        assert_eq!(store_url(620), "https://store.steampowered.com/app/620");
    }

    /// Nothing is opened (see OPENER): the message says which page the click tried to open.
    #[test]
    fn the_thumbnail_opens_the_store_page_only_for_a_game_not_owned_on_the_wishlist() {
        use crate::fetch::parse::WishlistItem;
        let library = "Could not open the game in the Steam library: ";
        let store = "Could not open the store page in the Steam app: ";
        // Collection uc-a = [1, 2]: 2 is owned, 7 is only on the wishlist.
        for (choice, id, want) in [
            (CollectionChoice::AllCollections, 2, library),
            (CollectionChoice::Wishlist, 2, library),
            (CollectionChoice::Wishlist, 7, store),
        ] {
            with_lang(Lang::En, || {
                let (mut app, _jobs, _ev) = app();
                app.wishlist = Source::Ready(
                    [2, 7]
                        .map(|appid| WishlistItem {
                            appid,
                            priority: None,
                            date_added: None,
                        })
                        .to_vec(),
                );
                app.settings.collection = choice.clone();
                app.rebuild_all(false);
                assert!(shown(&app).contains(&id), "{choice:?} {id}");
                app.act_through(Action::OpenThumb { id });
                let shown = app.errors.lines();
                assert_eq!(shown.len(), 1, "{shown:?}");
                assert!(shown[0].starts_with(want), "{choice:?} {id}: {shown:?}");
            });
        }
    }

    #[test]
    fn states_carry_the_version_act_returned() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        for _ in 0..2 {
            let before = serde_json::to_value(app.ui()).unwrap()["version"].clone();
            let Acted { version, ok } = app.act(Action::DismissDropped);
            assert!(ok);
            assert_ne!(before, version);
            assert_eq!(serde_json::to_value(app.ui()).unwrap()["version"], version);
            let details = serde_json::to_value(app.details(1).unwrap()).unwrap();
            assert_eq!(details["version"], version);
        }
    }

    #[test]
    fn filter_applies_and_is_saved_without_bringing_back_legacy_tags() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(false);
        app.take_changes();
        app.settings.filter.min_rating = Some(0);
        app.settings.filter.unplayed_only = true;
        send(
            &mut app,
            serde_json::json!({
                "type": "filter",
                "filter": {"name_query": "App 2", "min_rating": null, "tags": ["Action"]},
            }),
        );
        assert_eq!(shown(&app), [2]);
        assert!(app.settings.filter.unplayed_only, "fields not sent stay");
        assert!(app.settings.filter.legacy_tags.is_empty());
        assert!(app.settings_dirty.is_some());
        assert_eq!(app.take_changes(), Some(true));
        assert!(refreshed(&jobs).is_empty(), "filtering fetches nothing");

        app.settings.filter.installed_only = true;
        app.settings.filter.legacy_tags = vec!["Indie".into()];
        send(&mut app, serde_json::json!({"type": "clear_extra"}));
        assert!(!app.settings.filter.installed_only);
        assert_eq!(app.settings.filter.name_query, "App 2");
        assert_eq!(
            app.settings.filter.legacy_tags,
            ["Indie"],
            "not yet converted ones stay"
        );
    }

    #[test]
    fn invalid_filter_value_is_reported_and_changes_nothing() {
        with_lang(Lang::ZhTw, || {
            let (mut app, _jobs, _ev) = app();
            let before = app.settings.filter.clone();
            send(
                &mut app,
                serde_json::json!({"type": "filter", "filter": {"name_query": "a", "min_rating": 300}}),
            );
            assert_eq!(app.settings.filter, before);
            assert!(app.settings_dirty.is_none());
            assert!(app.errors.lines()[0].contains("篩選條件無法套用")); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn filter_items_are_added_and_removed_one_by_one() {
        let (mut app, _jobs, _ev) = app();
        for (item, on) in [
            (serde_json::json!({"tag_ids": 19}), true),
            (serde_json::json!({"tag_ids": 492}), true),
            (serde_json::json!({"tag_ids": 19}), true),
            (serde_json::json!({"features": 7}), true),
            (serde_json::json!({"languages": 8}), true),
            (serde_json::json!({"hidden_statuses": "want"}), true),
            (serde_json::json!({"tag_ids": 492}), false),
        ] {
            send(
                &mut app,
                serde_json::json!({"type": "filter_item", "item": item, "on": on}),
            );
        }
        let f = &app.settings.filter;
        assert_eq!(f.tag_ids, [19]);
        assert_eq!(f.features, [7]);
        assert_eq!(f.languages, [8]);
        assert_eq!(f.hidden_statuses, [NoteStatus::Want]);
        assert!(app.settings_dirty.is_some());
        assert_eq!(app.take_changes(), Some(true));
    }

    #[test]
    fn tag_is_either_included_or_excluded() {
        let (mut app, _jobs, _ev) = app();
        for (list, on, included, excluded) in [
            ("tag_ids", true, vec![19], vec![]),
            ("tag_excluded", true, vec![], vec![19]),
            ("tag_ids", true, vec![19], vec![]),
            ("tag_excluded", true, vec![], vec![19]),
            ("tag_ids", false, vec![], vec![]),
            ("tag_ids", true, vec![19], vec![]),
            ("tag_excluded", false, vec![], vec![]),
        ] {
            send(
                &mut app,
                serde_json::json!({"type": "filter_item", "item": {list: 19}, "on": on}),
            );
            let f = &app.settings.filter;
            assert_eq!(
                (&f.tag_ids, &f.tag_excluded),
                (&included, &excluded),
                "{list} {on}"
            );
        }
    }

    #[test]
    fn reselecting_items_restores_the_view() {
        let (mut app, _jobs, _ev) = app();
        let item = |app: &mut App, name: &str, value: &serde_json::Value, on: bool| {
            let item = serde_json::json!({name: value});
            send(
                app,
                serde_json::json!({"type": "filter_item", "item": item, "on": on}),
            );
        };
        let lists = [
            ("tag_ids", serde_json::json!([19, 21])),
            ("tag_excluded", serde_json::json!([492, 493])),
            ("features", serde_json::json!([2, 22])),
            ("languages", serde_json::json!([7, 0])),
            ("hidden_statuses", serde_json::json!(["want", "finished"])),
        ];
        for (name, values) in &lists {
            for value in values.as_array().unwrap() {
                item(&mut app, name, value, true);
            }
        }
        for id in [19, 21] {
            app.act(Action::TagPref { id, pref: Some(2) });
        }
        app.act(Action::View {
            action: ViewAction::SaveAs("A".into()),
        });
        for (name, values) in &lists {
            item(&mut app, name, &values[0], false);
            assert!(app.settings.view_modified(), "{name}");
            item(&mut app, name, &values[0], true);
            assert!(!app.settings.view_modified(), "{name}");
        }
        for (pref, modified) in [(None, true), (Some(2), false)] {
            app.act(Action::TagPref { id: 19, pref });
            assert_eq!(
                app.settings.view_modified(),
                modified,
                "tag preference {pref:?}"
            );
        }
        // The order of sort levels matters.
        for field in [SortField::Name, SortField::Rating] {
            app.act(Action::AddSort { field });
        }
        app.act(Action::View {
            action: ViewAction::Save,
        });
        assert!(!app.settings.view_modified());
        app.act(Action::MoveSort {
            field: SortField::Rating,
            forward: true,
        });
        assert!(app.settings.view_modified());
    }

    #[test]
    fn sort_layers_move_flip_and_remove() {
        let (mut app, _jobs, _ev) = app();
        let key = |field, descending| SortKey { field, descending };
        app.settings.sort = vec![
            key(SortField::Rating, true),
            key(SortField::Name, false),
            key(SortField::Score, true),
        ];
        for action in [
            serde_json::json!({"type": "move_sort", "field": "Rating", "forward": true}),
            serde_json::json!({"type": "move_sort", "field": "Score", "forward": false}),
        ] {
            send(&mut app, action);
        }
        assert_eq!(
            app.settings.sort[0].field,
            SortField::Rating,
            "already first"
        );
        assert_eq!(app.settings.sort[2].field, SortField::Score, "already last");
        for action in [
            serde_json::json!({"type": "move_sort", "field": "Rating", "forward": false}),
            serde_json::json!({"type": "move_sort", "field": "Score", "forward": true}),
            serde_json::json!({"type": "flip_sort", "field": "Name"}),
            serde_json::json!({"type": "remove_sort", "field": "Rating"}),
            serde_json::json!({"type": "flip_sort", "field": "Rating"}),
        ] {
            send(&mut app, action);
        }
        assert_eq!(
            app.settings.sort,
            [key(SortField::Name, true), key(SortField::Score, true)]
        );
        assert!(app.settings_dirty.is_some());
    }

    #[test]
    fn layout_is_saved_and_keeps_rows() {
        let (mut app, jobs, _ev) = app();
        app.rebuild_all(false);
        app.tick();
        app.take_changes();
        jobs.try_iter().count();
        let before = shown(&app);
        send(
            &mut app,
            serde_json::json!({"type": "layout", "layout": "Cards"}),
        );
        let saved = serde_json::to_string(&app.settings).unwrap();
        let back: crate::settings::Settings = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.layout, Layout::Cards);
        assert!(app.settings_dirty.is_some());
        assert_eq!(shown(&app), before);
        app.tick();
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(
            matches!(&sent[..], [Job::Players(ids)] if ids.is_empty()),
            "only the number of players, which the cards do not show, is no longer asked for"
        );
    }

    #[test]
    fn column_widths_are_saved_and_survive_view_and_account_changes() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let columns = |app: &App| serde_json::to_value(app.ui()).unwrap()["columns"].clone();
        assert!(columns(&app)[1]["width"].is_null());
        app.act(Action::View {
            action: ViewAction::SaveAs("A".into()),
        });
        app.take_changes();
        app.settings_dirty = None;
        let widths: HashMap<&str, u16> = (COLUMNS.iter().zip(100..))
            .map(|(c, width)| (c.id, width))
            .collect();
        send(
            &mut app,
            serde_json::json!({"type": "column_widths", "widths": widths}),
        );
        assert!(app.settings_dirty.is_some());
        assert_eq!(app.take_changes(), Some(false), "the rows did not change");
        assert!(!app.settings.view_modified(), "not part of the view");
        assert_eq!(app.settings.column_widths.get("name"), Some(&101));
        let saved = serde_json::to_string(&app.settings).unwrap();
        app.settings = serde_json::from_str(&saved).unwrap();
        app.act(Action::View {
            action: ViewAction::Switch("A".into()),
        });
        app.act(Action::Account { id: 2 });
        for (i, width) in (100..).take(COLUMNS.len()).enumerate() {
            assert_eq!(columns(&app)[i]["width"], width);
        }
        let only_name = serde_json::json!({"name": 300, "price": 0, "no_such": 90});
        send(
            &mut app,
            serde_json::json!({"type": "column_widths", "widths": only_name}),
        );
        assert_eq!(app.settings.column_widths, [("name".into(), 300)].into());
    }

    /// The ids of the columns in the state, in order, with a "-" before a hidden one.
    fn listed(app: &App) -> Vec<String> {
        let ui = serde_json::to_value(app.ui()).unwrap();
        (ui["columns"].as_array().unwrap().iter())
            .map(|c| {
                let mark = if c["shown"] == true { "" } else { "-" };
                format!("{mark}{}", c["id"].as_str().unwrap())
            })
            .collect()
    }

    #[test]
    fn columns_are_hidden_moved_and_reset_for_the_whole_app() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        app.act(Action::View {
            action: ViewAction::SaveAs("A".into()),
        });
        let original = listed(&app);
        assert_eq!(original, COLUMNS.map(|c| c.id));
        app.settings.column_widths = [("tags".into(), 300)].into();
        let change = |app: &mut App, action: serde_json::Value| {
            app.settings_dirty = None;
            app.take_changes();
            send(app, action);
            (app.settings_dirty.is_some(), app.take_changes())
        };
        let hide = |id: &str| serde_json::json!({"type": "show_column", "id": id, "shown": false});
        let up = |id: &str| serde_json::json!({"type": "move_column", "id": id, "up": true});
        assert_eq!(change(&mut app, hide("tags")), (true, Some(true)));
        assert_eq!(change(&mut app, hide("tags")), (true, Some(true)));
        assert_eq!(app.settings.hidden_columns, ["tags"], "once");
        assert_eq!(change(&mut app, up("rating")), (true, Some(false)));
        for refused in [hide("name"), hide("no_such"), up("score"), up("no_such")] {
            assert_eq!(change(&mut app, refused), (false, Some(false)));
        }
        let changed = listed(&app);
        assert_eq!(
            changed[..6],
            ["thumbnail", "name", "score", "rating", "-tags", "players"]
        );
        assert!(!app.settings.view_modified(), "not part of the view");

        let saved = serde_json::to_string(&app.settings).unwrap();
        app.settings = serde_json::from_str(&saved).unwrap();
        app.act(Action::View {
            action: ViewAction::Switch("A".into()),
        });
        app.act(Action::Account { id: 2 });
        assert_eq!(listed(&app), changed);
        with_lang(Lang::De, || assert_eq!(listed(&app), changed));

        let show = serde_json::json!({"type": "show_column", "id": "tags", "shown": true});
        send(&mut app, show);
        assert_eq!(listed(&app)[4], "tags");
        assert_eq!(app.settings.column_widths.get("tags"), Some(&300));
        send(&mut app, hide("price"));
        let reset = serde_json::json!({"type": "reset_columns"});
        assert_eq!(change(&mut app, reset), (true, Some(true)));
        assert_eq!(listed(&app), original);
        assert_eq!(app.settings.column_widths.get("tags"), Some(&300));
    }

    #[test]
    fn sort_actions_reorder_rows() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        let key = |field, descending| SortKey { field, descending };
        app.settings.sort = vec![key(SortField::WishlistAdded, true)];
        for _ in 0..2 {
            send(
                &mut app,
                serde_json::json!({"type": "add_sort", "field": "Playtime"}),
            );
        }
        assert_eq!(
            app.settings.sort,
            [
                key(SortField::WishlistAdded, true),
                key(SortField::Playtime, true)
            ],
            "the same column is not added twice"
        );
        app.rows[0].playtime_min = 10;
        app.rows[1].playtime_min = 20;
        send(
            &mut app,
            serde_json::json!({"type": "header", "field": "Playtime", "shift": false}),
        );
        assert_eq!(app.settings.sort, [key(SortField::Playtime, true)]);
        assert_eq!(shown(&app), [2, 1]);
    }

    #[test]
    fn score_actions_update_weights_and_ignore_bad_index() {
        let (mut app, _jobs, _ev) = app();
        app.rebuild_all(false);
        assert!(
            app.rows[0].score.is_some(),
            "the unplayed factor always has a value"
        );
        send(
            &mut app,
            serde_json::json!({"type": "weight", "index": 0, "value": 200}),
        );
        assert_eq!(app.settings.score.weights.rating, WEIGHT_MAX);
        let before = app.settings.score.clone();
        send(
            &mut app,
            serde_json::json!({"type": "weight", "index": 99, "value": 1}),
        );
        send(&mut app, serde_json::json!({"type": "preset", "index": 99}));
        assert_eq!(app.settings.score, before);
        send(&mut app, serde_json::json!({"type": "preset", "index": 1}));
        assert_eq!(app.settings.score.weights, PRESETS[1].1);
        assert_eq!(
            app.rows[0].score, None,
            "the score is recomputed after switching to \"acclaimed\""
        );
        for pref in [1, 9] {
            send(
                &mut app,
                serde_json::json!({"type": "tag_pref", "id": 19, "pref": pref}),
            );
        }
        assert_eq!(app.settings.score.tag_prefs, [(19, TAG_PREF_MAX)]);
        send(
            &mut app,
            serde_json::json!({"type": "tag_pref", "id": 19, "pref": null}),
        );
        assert!(app.settings.score.tag_prefs.is_empty());
    }

    #[test]
    fn unchanged_or_unknown_choices_do_nothing() {
        let (mut app, jobs, _ev) = app();
        send(&mut app, serde_json::json!({"type": "account", "id": 1}));
        send(&mut app, serde_json::json!({"type": "account", "id": 99}));
        send(
            &mut app,
            serde_json::json!({"type": "collection", "choice": "AllCollections"}),
        );
        assert_eq!(app.settings.account_id, Some(1));
        assert!(app.settings_dirty.is_none());
        assert!(jobs.try_iter().next().is_none());
    }

    #[test]
    fn force_update_waits_for_new_thumbnail() {
        let (mut app, jobs, _ev) = app();
        app.thumbs.failed(2);
        send(&mut app, serde_json::json!({"type": "force", "id": 2}));
        assert!(!app.thumbs.is_failed(2));
        assert_eq!(app.take_changes(), Some(true));
        let sent: Vec<Job> = jobs.try_iter().collect();
        assert!(matches!(&sent[..], [Job::ForceOne(_, 2), Job::Players(ids)] if ids == &[2]));
    }

    #[test]
    fn dismissing_errors() {
        let (mut app, _jobs, _ev) = app();
        for i in 0..6 {
            app.push_error(format!("error {i}"));
        }
        send(
            &mut app,
            serde_json::json!({"type": "dismiss_error", "line": "error 3"}),
        );
        send(&mut app, serde_json::json!({"type": "dismiss_dropped"}));
        assert_eq!(app.errors.lines().len(), 4);
        assert!(app.errors.dropped_note().is_none());
    }

    #[test]
    fn a_chosen_language_is_saved_and_shown_in_the_same_state() {
        let (mut app, jobs, _ev) = app();
        let tagged = AppMeta {
            store_tags: vec![7],
            ..AppMeta::EMPTY
        };
        app.app_meta = Source::Ready([(1, tagged)].into());
        app.rebuild_all(false);
        app.push_error("an old message".into());
        refreshed(&jobs);
        for (choice, saved, lang, tag, count) in [
            (
                "de",
                LangChoice::Fixed(Lang::De),
                "de",
                "Tag Nr. 7",
                "2 Spiele",
            ),
            ("en", LangChoice::Fixed(Lang::En), "en", "Tag #7", "2 games"),
            // In tests the system has the language that the thread has.
            ("system", LangChoice::System, "en", "Tag #7", "2 games"),
        ] {
            app.settings_dirty = None;
            app.take_changes();
            send(
                &mut app,
                serde_json::json!({"type": "language", "choice": choice}),
            );
            assert_eq!(app.settings.language, saved);
            assert!(app.settings_dirty.is_some());
            assert_eq!(app.take_changes(), Some(true), "the rows are new too");
            let ui = serde_json::to_value(app.ui()).unwrap();
            assert_eq!(ui["lang"], lang);
            assert_eq!(ui["settings"]["language"], choice);
            assert_eq!(ui["count"], count);
            assert_eq!(ui["tag_options"][0]["name"], tag, "the menus are rebuilt");
            assert_eq!(app.rows[0].tags[0].name, tag, "the rows are rebuilt");
            assert_eq!(ui["errors"], serde_json::json!(["an old message"]));
            let sent: Vec<Job> = jobs.try_iter().collect();
            let l = i18n::lang();
            if choice == "system" {
                assert!(sent.is_empty(), "the language is the same as before");
            } else {
                assert!(matches!(
                    &sent[..],
                    [Job::Prices(a, _, _), Job::Refresh(b, ids), Job::TagNames(c), Job::Achievements { lang: d, .. }]
                        if [a, b, c, d] == [&l; 4] && ids == &[1, 2]
                ));
            }
        }
        let unknown = serde_json::json!({"type": "language", "choice": "fr"});
        assert!(serde_json::from_value::<Action>(unknown).is_err());
    }

    /// A price limit is in the currency of the store region it was set in: in another region it is
    /// kept, not applied, and explained. A view without a limit is not changed by the region.
    #[test]
    fn the_price_limit_keeps_the_region_it_was_set_in() {
        let (mut app, _jobs, _ev) = app();
        let region = |app: &mut App, region| {
            app.act(Action::Region { region });
        };
        let note = |app: &App| serde_json::to_value(app.ui()).unwrap()["note"].clone();
        let currency = |app: &App| {
            let ui = serde_json::to_value(app.ui()).unwrap();
            (
                ui["currency"]["before"].clone(),
                ui["currency"]["after"].clone(),
            )
        };
        assert_eq!(currency(&app), (json!("NT$ "), json!("")));
        app.act(Action::View {
            action: ViewAction::SaveAs("no limit".into()),
        });
        for r in [Region::Us, Region::Tw] {
            region(&mut app, r);
            assert!(!app.settings.view_modified(), "{r:?}");
        }
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_max": 400}}),
        );
        assert_eq!(app.settings.filter.price_region, Some(Region::Tw));
        app.act(Action::View {
            action: ViewAction::SaveAs("limit".into()),
        });
        region(&mut app, Region::Us);
        assert_eq!(
            app.settings.filter.price_max,
            Some(400),
            "kept, not converted"
        );
        assert_eq!(app.settings.filter.price_region, Some(Region::Tw));
        assert!(!app.settings.view_modified());
        let n = note(&app);
        assert!(n.as_str().unwrap().contains("New Taiwan dollars"), "{n}");
        assert_eq!(
            currency(&app),
            (json!("NT$ "), json!("")),
            "the limit's own currency"
        );
        region(&mut app, Region::Tw);
        assert_eq!(note(&app), serde_json::Value::Null, "applied again");
        region(&mut app, Region::Us);
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_max": 400}}),
        );
        assert_eq!(
            app.settings.filter.price_region,
            Some(Region::Tw),
            "the same amount sent again is the same limit"
        );
        assert!(!app.settings.view_modified());
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_max": 10}}),
        );
        assert_eq!(app.settings.filter.price_region, Some(Region::Us));
        assert_eq!(note(&app), serde_json::Value::Null);
        assert_eq!(currency(&app), (json!("$"), json!("")));
        // Other fields leave it alone, and the front end cannot set it.
        send(
            &mut app,
            json!({"type": "filter", "filter": {"name_query": "x"}}),
        );
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_region": "JP"}}),
        );
        assert_eq!(app.settings.filter.price_region, Some(Region::Us));
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_max": null}}),
        );
        assert_eq!(app.settings.filter.price_region, None);
        region(&mut app, Region::De);
        assert_eq!(
            currency(&app),
            (json!(""), json!(" €")),
            "no limit: the current region"
        );
        send(
            &mut app,
            json!({"type": "filter", "filter": {"price_max": 5}}),
        );
        app.act(Action::ClearExtra);
        assert_eq!(
            (
                app.settings.filter.price_max,
                app.settings.filter.price_region
            ),
            (None, None)
        );
    }

    #[test]
    fn update_choices_are_saved_and_shown() {
        let ui = |app: &App| serde_json::to_value(app.ui()).unwrap();
        let (mut app, _jobs, _ev) = app();
        assert_eq!(ui(&app)["settings"]["auto_check"], true);
        send(
            &mut app,
            serde_json::json!({"type": "auto_check", "on": false}),
        );
        assert!(!app.settings.update.auto_check);
        assert!(app.settings_dirty.is_some(), "saved");
        assert_eq!(ui(&app)["settings"]["auto_check"], false);
        app.settings_dirty = None;
        send(
            &mut app,
            serde_json::json!({"type": "auto_check", "on": true}),
        );
        assert!(app.settings.update.auto_check);
        app.settings_dirty = None;
        send(
            &mut app,
            serde_json::json!({"type": "skip_update", "version": "1.1.0"}),
        );
        assert_eq!(app.settings.update.skipped.as_deref(), Some("1.1.0"));
        assert!(app.settings_dirty.is_some(), "saved");
    }

    /// Nothing is opened: tests have no program for it (see OPENER).
    #[test]
    fn failures_in_both_languages() {
        for (lang, want) in [
            (
                Lang::En,
                [
                    "Could not open the store page in the Steam app: ",
                    "Could not open the store page in the browser: ",
                    "The filter could not be applied: ",
                ],
            ),
            (
                Lang::ZhTw,
                [
                    "無法在Steam 應用程式開啟商店頁：", // cjk-ok: zh-TW wording
                    "無法在瀏覽器開啟商店頁：",         // cjk-ok: zh-TW wording
                    "篩選條件無法套用：",               // cjk-ok: zh-TW wording
                ],
            ),
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev) = app();
                app.act_through(Action::OpenSteam { id: 620 });
                app.act_through(Action::OpenStore { id: 620 });
                let filter = serde_json::json!({"type": "filter", "filter": {"min_rating": 300}});
                send(&mut app, filter);
                let shown = app.errors.lines();
                assert_eq!(shown.len(), 3, "{shown:?}");
                for (text, want) in shown.iter().zip(want) {
                    assert!(text.starts_with(want), "{text}");
                }
            });
        }
    }
}
