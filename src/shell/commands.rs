//! 前端可呼叫的 command（對應 web/src/api.ts）。新增時也要改 build.rs 的清單與
//! capabilities/main.json。
//!
//! 都標 async：在 Tauri 的背景執行緒執行，不佔用視窗執行緒。

use std::path::Path;

use steam_collection_sorter::app::achievements::AchievementItem;
use steam_collection_sorter::app::action::{Acted, Action};
use steam_collection_sorter::app::details::Details;
use steam_collection_sorter::app::stats::Stats;
use steam_collection_sorter::app::{NoteEdit, default_backup_path, default_port_path};
use steam_collection_sorter::history::Period;
use steam_collection_sorter::steam::paths::steam_root;
use tauri::ipc::Response;
use tauri::{AppHandle, State, Window};

use super::Shell;

/// 轉成 JSON 位元組，由前端自己解析，省掉 IPC 對大量資料的重複編碼。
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

/// 回傳包含這次結果的狀態版本（Ui 與 Details 的 version），以及有沒有做到。
#[tauri::command(async)]
pub fn act(handle: AppHandle, shell: State<Shell>, action: Action) -> Acted {
    shell.update(&handle, |app| app.act(action))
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

/// 不在目前的清單裡時為 null。
#[tauri::command(async)]
pub fn get_details(shell: State<Shell>, id: u32) -> Option<Details> {
    shell.lock().details(id)
}

/// 沒有清單可顯示時，錯誤是給使用者看的原因。
#[tauri::command(async)]
pub fn get_achievements(shell: State<Shell>, id: u32) -> Result<Vec<AchievementItem>, String> {
    // 檔案被鎖住時會等待重試，讀檔前先放開 App 的鎖。
    let source = shell.lock().achievement_source(id)?;
    source.read()
}

#[tauri::command(async)]
pub fn set_key(handle: AppHandle, shell: State<Shell>, key: String) -> Result<(), String> {
    shell.update(&handle, |app| app.set_key(&key))
}

#[tauri::command(async)]
pub fn delete_key(handle: AppHandle, shell: State<Shell>) -> Result<(), String> {
    shell.update(&handle, |app| app.delete_key())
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

/// 前端已送完還沒送出的輸入，可以關閉視窗了。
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

/// 回傳備份內容的摘要；確認後由 restore_backup 還原這一份。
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
