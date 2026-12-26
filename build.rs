//! Generates the Tauri configuration and the Windows resources (icon, version), limits the commands
//! the front end can call, and has the programs for macOS signed when they are linked.

/// The commands the front end can call; capabilities/main.json grants each of them.
const COMMANDS: &[&str] = &[
    "get_ui",
    "get_rows",
    "act",
    "explain",
    "get_note",
    "get_stats",
    "get_details",
    "get_game_actions",
    "get_achievements",
    "request_news",
    "get_dlc",
    "set_key",
    "delete_key",
    "notes_path",
    "export_notes",
    "import_notes",
    "finish_close",
    "backup_path",
    "export_backup",
    "automatic_backups",
    "check_backup",
    "restore_backup",
    "get_update",
    "check_update",
    "install_update",
    "flushed",
];

fn main() {
    // Apple's linker signs a program without a certificate for Apple silicon only. On Intel the app
    // could not be bundled without this: codesign starts with the app's own program, and refuses it
    // while bnh next to it has no signature.
    let target = |part: &str| std::env::var(format!("CARGO_CFG_TARGET_{part}")).unwrap_or_default();
    if target("OS") == "macos" && target("ARCH") == "x86_64" {
        println!("cargo::rustc-link-arg-bins=-Wl,-adhoc_codesign");
    }
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    tauri_build::try_build(attributes).expect("Tauri build configuration failed");
}
