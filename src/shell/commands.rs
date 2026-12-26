//! The commands the front end can call (matching web/src/api.ts). A new one also needs the list in
//! build.rs and capabilities/main.json.
//!
//! All are async: they run on a Tauri background thread, not on the window thread.

use std::path::Path;
use std::sync::PoisonError;

use buy_and_hold::app::achievements::{AchievementItem, AchievementOrder};
use buy_and_hold::app::action::{Acted, Action};
use buy_and_hold::app::details::Details;
use buy_and_hold::app::dlc::DlcList;
use buy_and_hold::app::game_actions::GameActionItem;
use buy_and_hold::app::handoff::Outcome;
use buy_and_hold::app::stats::Stats;
use buy_and_hold::app::{AutomaticBackupItem, NoteEdit, default_backup_path, default_port_path};
use buy_and_hold::history::Period;
use buy_and_hold::steam::paths::steam_root;
use buy_and_hold::update::UpdateEvent;
use tauri::ipc::Response;
use tauri::{AppHandle, Manager, State, Window};

use super::{Shell, update};

/// Converts to JSON bytes that the front end parses itself, which saves IPC encoding large data
/// twice.
fn json(value: &impl serde::Serialize) -> Result<Response, String> {
    serde_json::to_vec(value)
        .map(Response::new)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn get_ui(shell: State<Shell>) -> Result<serde_json::Value, String> {
    serde_json::to_value(shell.lock().ui()).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn get_rows(shell: State<Shell>) -> Result<Response, String> {
    json(&shell.lock().table())
}

/// Returns the state versions that include this result (the version of Ui and of Details), and
/// whether it was done.
#[tauri::command(async)]
pub fn act(handle: AppHandle, shell: State<Shell>, action: Action) -> Acted {
    let (acted, handoff) = shell.update(&handle, |app| {
        let acted = app.act(action);
        // Counted while the App is still locked, so no wait can come between the action and this.
        let handoff = app.take_handoff().map(|h| (h, shell.handoffs.start()));
        (acted, handoff)
    });
    let Some((handoff, running)) = handoff else {
        return acted;
    };
    // Opening something can take long, so it holds neither the App lock nor the front end's next
    // action; how it went comes as a change of its own. The program waits for it before it ends (see
    // HANDOFF_WAIT). The thread is its own because COM is started on it for ShellExecuteW.
    let asked = handoff.asked;
    let thread = {
        let handle = handle.clone();
        std::thread::Builder::new()
            .name("handoff".into())
            .spawn(move || {
                let _running = running;
                let outcome = handoff.run();
                let shell = handle.state::<Shell>();
                shell.update(&handle, |app| app.handed_over(outcome));
            })
    };
    if let Err(e) = thread {
        shell.update(&handle, |app| {
            app.handed_over(Outcome::not_started(asked, e))
        });
    }
    acted
}

#[tauri::command(async)]
pub fn explain(shell: State<Shell>, id: u32) -> String {
    shell.lock().explain(id)
}

#[tauri::command(async)]
pub fn get_note(shell: State<Shell>, id: u32) -> Result<NoteEdit, String> {
    shell.lock().note_edit(id)
}

#[tauri::command(async)]
pub fn get_stats(shell: State<Shell>, period: Period) -> Stats {
    shell.lock().stats(period)
}

/// null when it is not in the current list.
#[tauri::command(async)]
pub fn get_details(shell: State<Shell>, id: u32) -> Option<Details> {
    shell.lock().details(id)
}

/// Steam's own actions for the game, in menu groups; none when it is not in the current list.
#[tauri::command(async)]
pub fn get_game_actions(shell: State<Shell>, id: u32) -> Vec<Vec<GameActionItem>> {
    shell.lock().game_actions(id)
}

/// When there is no list to show, the error is the reason for the user. With a list, how many
/// players have each achievement is fetched too, when it is not known yet; the list is then read
/// again (see Details::achievement_rates_at).
#[tauri::command(async)]
pub fn get_achievements(
    shell: State<Shell>,
    id: u32,
    order: AchievementOrder,
) -> Result<Vec<AchievementItem>, String> {
    // A locked file is retried after a wait, so the App lock is released before reading.
    let source = shell.lock().achievement_source(id)?;
    let list = source.read(order)?;
    shell.lock().request_achievement_rates(id);
    Ok(list)
}

/// The details panel was opened for this game: its news is fetched when it is not known yet, or
/// old, and comes with the details (Details::news).
#[tauri::command(async)]
pub fn request_news(shell: State<Shell>, id: u32) {
    shell.lock().request_news(id);
}

/// The DLC list of the details panel. What is not known yet, or old, is fetched; the list is then
/// read again (see Details::dlc).
#[tauri::command(async)]
pub fn get_dlc(shell: State<Shell>, id: u32) -> DlcList {
    // A locked file is retried after a wait, so the App lock is released before reading.
    let source = shell.lock().open_dlc(id);
    source.read()
}

#[tauri::command]
pub async fn set_key(handle: AppHandle, key: String) -> Result<(), String> {
    change_key(handle, Some(key)).await
}

#[tauri::command]
pub async fn delete_key(handle: AppHandle) -> Result<(), String> {
    change_key(handle, None).await
}

/// The key store may wait for the user to unlock it, so it is called without the App lock, and on
/// a thread for calls that block: there are few of those that run the other commands. The program
/// waits for it before it ends, as for a handoff (see HANDOFF_WAIT).
async fn change_key(handle: AppHandle, key: Option<String>) -> Result<(), String> {
    let change = move || {
        let shell = handle.state::<Shell>();
        let _running = shell.handoffs.start();
        // A key in the wrong format is refused at once, also while another change waits.
        let change = shell.lock().change_key(key.as_deref())?;
        // One change after another, so that the store and the App end up with the same key.
        let _turn = (shell.key_turn.lock()).unwrap_or_else(PoisonError::into_inner);
        let changed = change.run();
        shell.update(&handle, |app| app.key_changed(changed))
    };
    tauri::async_runtime::spawn_blocking(change)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn notes_path() -> String {
    default_port_path().display().to_string()
}

#[tauri::command(async)]
pub fn export_notes(shell: State<Shell>, path: String) -> Result<String, String> {
    let root = steam_root().ok();
    shell
        .lock()
        .export_notes(Path::new(path.trim()), root.as_deref())
}

#[tauri::command(async)]
pub fn import_notes(
    handle: AppHandle,
    shell: State<Shell>,
    path: String,
) -> Result<String, String> {
    shell.update(&handle, |app| app.import_notes(Path::new(path.trim())))
}

/// The front end has sent the input it had not sent yet, so the window can close.
#[tauri::command(async)]
pub fn finish_close(window: Window) -> Result<(), String> {
    window.destroy().map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn backup_path() -> String {
    default_backup_path().display().to_string()
}

#[tauri::command(async)]
pub fn export_backup(shell: State<Shell>, path: String) -> Result<String, String> {
    let root = steam_root().ok();
    shell
        .lock()
        .export_backup(Path::new(path.trim()), root.as_deref())
}

/// The backups the app made by itself, the newest first.
#[tauri::command(async)]
pub fn automatic_backups(shell: State<Shell>) -> Result<Vec<AutomaticBackupItem>, String> {
    let folder = shell.lock().backup_folder();
    buy_and_hold::app::automatic_backups(&folder)
}

/// Returns a summary of the backup; after confirmation, restore_backup restores this one.
#[tauri::command(async)]
pub fn check_backup(shell: State<Shell>, path: String) -> Result<Vec<String>, String> {
    let root = steam_root().ok();
    shell
        .lock()
        .check_backup(Path::new(path.trim()), root.as_deref())
}

#[tauri::command(async)]
pub fn restore_backup(handle: AppHandle, shell: State<Shell>) -> Result<String, String> {
    shell.update(&handle, |app| app.restore_backup())
}

/// What the update bar shows when the page starts; later changes come as "update" events.
#[tauri::command(async)]
pub fn get_update(handle: AppHandle) -> Option<UpdateEvent> {
    update::shown(&handle)
}

/// Looks for a new version now; the result comes as an "update" event. Takes no URL: the endpoint
/// is only in tauri.conf.json.
#[tauri::command(async)]
pub fn check_update(handle: AppHandle) {
    update::manual_check(&handle);
}

/// Downloads and installs the version offered by the last check; progress and failures come as
/// "update" events. A second call while one runs does nothing.
#[tauri::command(async)]
pub fn install_update(handle: AppHandle) -> Result<(), String> {
    update::install(&handle)
}

/// The front end's answer to the "flush" event before an update: whether all input was saved.
#[tauri::command(async)]
pub fn flushed(handle: AppHandle, ok: bool) {
    update::flushed(&handle, ok);
}
