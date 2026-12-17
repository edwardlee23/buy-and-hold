//! 產生 Tauri 的設定與 Windows 資源（圖示、版本），並限定前端能呼叫的 command。

/// 前端能呼叫的 command；capabilities/main.json 再逐一授權。
const COMMANDS: &[&str] = &[
    "get_ui",
    "get_rows",
    "act",
    "explain",
    "get_note",
    "get_stats",
    "get_details",
    "get_achievements",
    "set_key",
    "delete_key",
    "notes_path",
    "export_notes",
    "import_notes",
    "finish_close",
    "backup_path",
    "export_backup",
    "check_backup",
    "restore_backup",
    "get_migration",
    "run_migration",
    "skip_migration",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    tauri_build::try_build(attributes).expect("Tauri 建置設定失敗");
}
