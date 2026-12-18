//! Generates the Tauri configuration and the Windows resources (icon, version), and limits the
//! commands the front end can call.

/// The commands the front end can call; capabilities/main.json grants each of them.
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
    "get_update",
    "check_update",
    "install_update",
    "flushed",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    tauri_build::try_build(attributes).expect("Tauri build configuration failed");
}
