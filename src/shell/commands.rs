//! The commands the front end can call (matching web/src/api.ts). A new one also needs the list in
//! build.rs and capabilities/main.json.
//!
//! All are async: they run on a Tauri background thread, not on the window thread.
//!
//! While the migration is pending there is no App, and commands that need it return an error.

use std::path::Path;

use buy_and_hold::app::achievements::AchievementItem;
use buy_and_hold::app::action::{Acted, Action};
use buy_and_hold::app::details::Details;
use buy_and_hold::app::stats::Stats;
use buy_and_hold::app::{NoteEdit, default_backup_path, default_port_path};
use buy_and_hold::history::Period;
use buy_and_hold::migrate::{self, Report};
use buy_and_hold::steam::paths::steam_root;
use buy_and_hold::update::UpdateEvent;
use tauri::ipc::Response;
use tauri::{AppHandle, State, Window};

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
    serde_json::to_value(shell.lock()?.ui()).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn get_rows(shell: State<Shell>) -> Result<Response, String> {
    json(&shell.lock()?.table())
}

/// Returns the state versions that include this result (the version of Ui and of Details), and
/// whether it was done.
#[tauri::command(async)]
pub fn act(handle: AppHandle, shell: State<Shell>, action: Action) -> Result<Acted, String> {
    shell.update(&handle, |app| app.act(action))
}

#[tauri::command(async)]
pub fn explain(shell: State<Shell>, id: u32) -> Result<String, String> {
    Ok(shell.lock()?.explain(id))
}

#[tauri::command(async)]
pub fn get_note(shell: State<Shell>, id: u32) -> Result<NoteEdit, String> {
    shell.lock()?.note_edit(id)
}

#[tauri::command(async)]
pub fn get_stats(shell: State<Shell>, period: Period) -> Result<Stats, String> {
    Ok(shell.lock()?.stats(period))
}

/// null when it is not in the current list.
#[tauri::command(async)]
pub fn get_details(shell: State<Shell>, id: u32) -> Result<Option<Details>, String> {
    Ok(shell.lock()?.details(id))
}

/// When there is no list to show, the error is the reason for the user.
#[tauri::command(async)]
pub fn get_achievements(shell: State<Shell>, id: u32) -> Result<Vec<AchievementItem>, String> {
    // A locked file is retried after a wait, so the App lock is released before reading.
    let source = shell.lock()?.achievement_source(id)?;
    source.read()
}

#[tauri::command(async)]
pub fn set_key(handle: AppHandle, shell: State<Shell>, key: String) -> Result<(), String> {
    shell.update(&handle, |app| app.set_key(&key))?
}

#[tauri::command(async)]
pub fn delete_key(handle: AppHandle, shell: State<Shell>) -> Result<(), String> {
    shell.update(&handle, |app| app.delete_key())?
}

#[tauri::command(async)]
pub fn notes_path() -> String {
    default_port_path().display().to_string()
}

#[tauri::command(async)]
pub fn export_notes(shell: State<Shell>, path: String) -> Result<String, String> {
    let root = steam_root().ok();
    shell
        .lock()?
        .export_notes(Path::new(path.trim()), root.as_deref())
}

#[tauri::command(async)]
pub fn import_notes(
    handle: AppHandle,
    shell: State<Shell>,
    path: String,
) -> Result<String, String> {
    shell.update(&handle, |app| app.import_notes(Path::new(path.trim())))?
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
        .lock()?
        .export_backup(Path::new(path.trim()), root.as_deref())
}

/// Returns a summary of the backup; after confirmation, restore_backup restores this one.
#[tauri::command(async)]
pub fn check_backup(shell: State<Shell>, path: String) -> Result<Vec<String>, String> {
    let root = steam_root().ok();
    shell
        .lock()?
        .check_backup(Path::new(path.trim()), root.as_deref())
}

#[tauri::command(async)]
pub fn restore_backup(handle: AppHandle, shell: State<Shell>) -> Result<String, String> {
    shell.update(&handle, |app| app.restore_backup())?
}

/// "pending" when there is old data and the user has not decided yet. Waits for a migration
/// that is running, for example after the page was reloaded.
#[tauri::command(async)]
pub fn get_migration(shell: State<Shell>) -> &'static str {
    match *shell.pending() {
        Some(_) => "pending",
        None => "none",
    }
}

/// Move the old data and start the App. On an error, the reason for the user, nothing has
/// changed and it can be tried again.
#[tauri::command(async)]
pub fn run_migration(shell: State<Shell>) -> Result<Report, String> {
    shell.migrate(&migrate::old_key_store(), migrate::old_app_running)
}

/// Start the App with empty data. The old data stays where it is.
#[tauri::command(async)]
pub fn skip_migration(shell: State<Shell>) -> Result<(), String> {
    shell.skip_migration()
}

/// What the update bar shows when the page starts; later changes come as "update" events.
#[tauri::command(async)]
pub fn get_update(handle: AppHandle) -> Result<Option<UpdateEvent>, String> {
    update::shown(&handle)
}

/// Looks for a new version now; the result comes as an "update" event. Takes no URL: the endpoint
/// is only in tauri.conf.json.
#[tauri::command(async)]
pub fn check_update(handle: AppHandle) -> Result<(), String> {
    update::manual_check(&handle)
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
