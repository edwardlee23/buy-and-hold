//! Desktop shell (Tauri): the window, commands, the thumbnail protocol, and pushing changes to the
//! front end.
//!
//! The rules are all in the library's app module; this only passes things through.

mod commands;
mod thumb;
mod update;

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use buy_and_hold::app::handoff::Running;
use buy_and_hold::app::{App, AutomaticBackup, ThumbDirs};
use buy_and_hold::env::{APP_NAME, AppEnv, EnvProblem};
use buy_and_hold::i18n::{Lang, lang};
use buy_and_hold::worker::Notify;
// The demo leaves out the single-instance plugin (see run), but the crate is still a dependency.
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, Window, WindowEvent,
};
#[cfg(feature = "demo")]
use tauri_plugin_single_instance as _;

/// At least this long between two notices to the front end, so it does not redraw all the time
/// during the first fetch of many games.
const PUSH_INTERVAL: Duration = Duration::from_millis(100);

/// Even without events it looks at least this often, so "last 30 days" is updated when the day
/// changes.
const IDLE_INTERVAL: Duration = Duration::from_secs(60);

/// When the window closes, the longest wait for the front end to send its input.
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// The longest wait for what an action opens or writes (see commands::act) before the program ends;
/// what still blocks then is given up.
const HANDOFF_WAIT: Duration = Duration::from_secs(2);

struct Shell {
    app: Mutex<App>,
    thumbs: ThumbDirs,
    wake: SyncSender<()>,
    handoffs: Arc<Running>,
    /// Held while the API key is saved or deleted (see commands::change_key).
    key_turn: Mutex<()>,
}

impl Shell {
    fn new(env: AppEnv, problems: Vec<EnvProblem>, notify: Notify, wake: SyncSender<()>) -> Self {
        let mut app = App::new(env, notify);
        // Only now: the App has set the language that the user chose.
        for problem in problems {
            app.push_error(problem.to_string());
        }
        let thumbs = app.thumb_dirs();
        Self {
            app: Mutex::new(app),
            thumbs,
            wake,
            handoffs: Arc::default(),
            key_turn: Mutex::default(),
        }
    }

    /// Locks the App. It is used even if a thread that held the lock panicked: the state is still
    /// whole, only one action is missing.
    fn lock(&self) -> MutexGuard<'_, App> {
        self.app.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs the action and notifies the front end at once; then wakes the push thread, so it works
    /// out the save time again.
    fn update<T>(&self, handle: &AppHandle, f: impl FnOnce(&mut App) -> T) -> T {
        let (out, changes) = {
            let mut app = self.lock();
            let out = f(&mut app);
            (out, app.take_changes())
        };
        emit(handle, changes);
        // A full queue means a notice is already waiting, so no need to queue another.
        let _ = self.wake.try_send(());
        out
    }
}

/// Runs in the page before its own code, which has no other way to know the language in the first
/// moments of each start, before it has the App's state.
fn start_script(lang: Lang) -> String {
    format!("window.startLang = {};", serde_json::json!(lang))
}

/// Tells the front end to fetch the state again; true means the table rows changed too. While the
/// window is closing it cannot be sent, which can be ignored.
fn emit(handle: &AppHandle, changes: Option<bool>) {
    if let Some(rows) = changes {
        let _ = handle.emit("changed", rows);
    }
}

/// Makes an automatic backup on a thread of its own, so that neither the window nor closing it waits
/// for the disk. When the program ends meanwhile, either no file has the name of the backup and the
/// next start makes it, or it is whole and the next backup deletes the old ones.
fn make_backup(handle: &AppHandle, backup: AutomaticBackup) {
    let done = {
        let handle = handle.clone();
        move |result| {
            let shell = handle.state::<Shell>();
            shell.update(&handle, |app| app.automatic_backup_done(result));
        }
    };
    let when_made = done.clone();
    let thread = std::thread::Builder::new()
        .name("backup".into())
        .spawn(move || when_made(backup.run()));
    if let Err(e) = thread {
        done(Err(e.to_string()));
    }
}

/// Push thread: handles new background events, a due settings save, a new day or a due automatic
/// backup, then notifies the front end.
fn push(handle: &AppHandle, wake: &Receiver<()>) {
    let shell = handle.state::<Shell>();
    update::auto_check(handle);
    loop {
        let shown = window_shown(handle);
        let (changes, wait, backup) = {
            let mut app = shell.lock();
            app.set_window_shown(shown);
            app.tick();
            let backup = app.automatic_backup_due();
            (app.take_changes(), app.save_wait(), backup)
        };
        if let Some(backup) = backup {
            make_backup(handle, backup);
        }
        if changes.is_some() {
            emit(handle, changes);
            std::thread::sleep(PUSH_INTERVAL);
        }
        let woken = wake.recv_timeout(wait.map_or(IDLE_INTERVAL, |w| w.min(IDLE_INTERVAL)));
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

/// Whether the window can be seen; when that cannot be told, it can. The main thread answers, and
/// it may be waiting for the App: never call this with the App locked.
fn window_shown(handle: &AppHandle) -> bool {
    handle.get_webview_window("main").is_none_or(|window| {
        !window.is_minimized().unwrap_or(false) && window.is_visible().unwrap_or(true)
    })
}

/// A window that is back gets what waited for it at once.
fn wake_on_return(window: &Window, event: &WindowEvent) {
    if let WindowEvent::Focused(true) = event
        && let Some(shell) = window.try_state::<Shell>()
    {
        let _ = shell.wake.try_send(());
    }
}

/// Brings the existing window to the front; nothing to do while starting up before there is a
/// window.
#[cfg(not(feature = "demo"))]
fn show_window(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// First asks the front end to send the input it has not sent, and it calls finish_close to close;
/// if the front end does not answer, the window closes when the time is up.
fn close_after_flush(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let waiting = window.clone();
    let timer = std::thread::Builder::new()
        .name("close".into())
        .spawn(move || {
            std::thread::sleep(CLOSE_WAIT);
            let _ = waiting.destroy();
        });
    // If the timer thread cannot be created, the window closes as usual, so it can always be
    // closed.
    if timer.is_ok() {
        api.prevent_close();
        let _ = window.emit("closing", ());
    }
}

pub fn run() {
    // Only "something to do" has to be remembered, so one slot is enough.
    let (wake, woken) = sync_channel(1);
    let notify: Notify = {
        let wake = wake.clone();
        Arc::new(move || {
            let _ = wake.try_send(());
        })
    };
    let builder = tauri::Builder::default();
    // When one is already running, the second one ends here and never reaches setup. The demo
    // runs beside the app: each has its own data, and neither should end the other.
    #[cfg(not(feature = "demo"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|handle, _, _| {
        show_window(handle);
    }));
    builder
        // Only the shell uses it: capabilities/main.json grants the front end none of its commands.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::Updates::default())
        .register_asynchronous_uri_scheme_protocol("thumb", |ctx, request, responder| {
            let handle = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let shell = handle.state::<Shell>();
                responder.respond(thumb::response(&shell.thumbs, request.uri().path()));
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_ui,
            commands::get_rows,
            commands::act,
            commands::explain,
            commands::get_note,
            commands::get_stats,
            commands::get_details,
            commands::get_game_actions,
            commands::get_achievements,
            commands::request_news,
            commands::get_dlc,
            commands::set_key,
            commands::delete_key,
            commands::notes_path,
            commands::export_notes,
            commands::import_notes,
            commands::finish_close,
            commands::backup_path,
            commands::export_backup,
            commands::automatic_backups,
            commands::check_backup,
            commands::restore_backup,
            commands::get_update,
            commands::check_update,
            commands::install_update,
            commands::flushed,
        ])
        .on_window_event(close_after_flush)
        .on_window_event(wake_on_return)
        .setup(move |tauri_app| {
            // The data files are opened only here: two copies open at once would overwrite each
            // other's settings and notes.
            #[cfg(not(feature = "demo"))]
            let (env, problems) = AppEnv::system();
            // The invented library in a temporary folder, without the Credential Manager or the
            // network. Only an export or a backup's check looks in the registry: for the real
            // Steam folder, which it refuses.
            #[cfg(feature = "demo")]
            let (env, problems) = buy_and_hold::demo::environment();
            let webview_dir = env.webview_dir();
            tauri_app.manage(Shell::new(env, problems, notify, wake));
            // The web view's data goes next to the program's own folder, not in the default folder
            // named by the identifier.
            WebviewWindowBuilder::new(tauri_app, "main", WebviewUrl::default())
                .title(APP_NAME)
                .inner_size(1200.0, 800.0)
                .min_inner_size(640.0, 400.0)
                .data_directory(webview_dir)
                .initialization_script(start_script(lang()))
                .build()?;
            let handle = tauri_app.handle().clone();
            std::thread::Builder::new()
                .name("push".into())
                .spawn(move || push(&handle, &woken))?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the app can be built")
        .run(|handle, event| {
            if let RunEvent::Exit = event {
                let shell = handle.state::<Shell>();
                // Without the App lock, which a handoff takes when it ends.
                shell.handoffs.wait(HANDOFF_WAIT);
                shell.lock().close();
            }
        });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use buy_and_hold::env::Access;
    use buy_and_hold::i18n::set_lang;
    use buy_and_hold::secrets::KeyStore;
    use tauri::http::{StatusCode, header};

    use super::*;

    struct NoKey;

    impl KeyStore for NoKey {
        fn get(&self) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn set(&self, _: &str) -> Result<(), String> {
            panic!("there is no key to save");
        }
        fn delete(&self) -> Result<(), String> {
            panic!("there is no key to delete");
        }
    }

    /// The language belongs to the whole process, and each App that starts sets it.
    static LANGUAGE: Mutex<()> = Mutex::new(());

    /// A made-up %LOCALAPPDATA%; removed afterwards. Only one exists at a time, so that the
    /// tests do not change the language of each other.
    struct Base {
        dir: PathBuf,
        _alone: MutexGuard<'static, ()>,
    }

    impl Base {
        fn new(name: &str) -> Self {
            let alone = LANGUAGE.lock().unwrap_or_else(PoisonError::into_inner);
            let dir = std::env::temp_dir().join(format!("bah-shell-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, _alone: alone }
        }

        fn root(&self) -> PathBuf {
            self.dir.join("buy-and-hold")
        }

        fn shell(&self) -> Shell {
            self.shell_with(Vec::new())
        }

        fn shell_with(&self, problems: Vec<EnvProblem>) -> Shell {
            let env = AppEnv {
                root: self.root(),
                steam_root: None,
                key_store: Box::new(NoKey),
                access: Access::Offline,
            };
            Shell::new(env, problems, Arc::new(|| {}), sync_channel(1).0)
        }
    }

    impl Drop for Base {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The environment is looked up before the settings with the language are read.
    #[test]
    fn startup_problems_are_in_the_saved_language() {
        let base = Base::new("env-problems");
        let data = base.root().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("settings.json"), r#"{"language": "zh-TW"}"#).unwrap();
        set_lang(Lang::En);
        let shell = base.shell_with(vec![EnvProblem::NoUserFolder]);
        let ui = serde_json::to_value(shell.lock().ui()).unwrap();
        let errors = ui["errors"].to_string();
        assert!(
            errors.contains("找不到使用者資料夾，改用暫存資料夾"), // cjk-ok: zh-TW wording
            "{errors}"
        );
    }

    /// web/src/i18n.ts reads this variable.
    #[test]
    fn the_page_is_told_the_language() {
        let script = start_script(Lang::ZhTw);
        assert_eq!(script, r#"window.startLang = "zh-TW";"#);
        let reader = include_str!("../../web/src/i18n.ts");
        assert!(reader.contains("window.startLang"));
    }

    #[test]
    fn a_new_install_starts_with_empty_data() {
        let base = Base::new("fresh");
        let shell = base.shell();
        assert!(base.root().join("data").is_dir());
        let ui = serde_json::to_value(shell.lock().ui()).unwrap();
        assert_eq!(ui["errors"], serde_json::json!([]), "{ui}");
    }

    /// The part of a source file after `start`, up to `end`.
    fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
        let (_, rest) = text.split_once(start).expect(start);
        rest.split_once(end).expect(end).0
    }

    /// A command missing from one of these lists builds, and fails only when the page of the
    /// installed app calls it: the front-end tests have a fake back end.
    #[test]
    fn every_command_is_in_all_four_lists() {
        let build = between(
            include_str!("../../build.rs"),
            "COMMANDS: &[&str] = &[",
            "];",
        );
        let build: BTreeSet<String> = build
            .split('"')
            .skip(1)
            .step_by(2)
            .map(Into::into)
            .collect();

        let handler = between(include_str!("mod.rs"), "generate_handler![", "]");
        let handler: BTreeSet<String> = handler
            .split(',')
            .filter_map(|path| path.trim().strip_prefix("commands::"))
            .map(Into::into)
            .collect();

        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities/main.json")).unwrap();
        // Tauri's own permissions have a prefix, such as "core:event:allow-listen".
        let granted: BTreeSet<String> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|permission| permission.as_str()?.strip_prefix("allow-"))
            .map(|name| name.replace('-', "_"))
            .collect();

        // invoke<Type>("name", ...): the name is the first quoted text after it.
        let called: BTreeSet<String> = include_str!("../../web/src/api.ts")
            .split("invoke<")
            .skip(1)
            .filter_map(|call| call.split('"').nth(1))
            .map(Into::into)
            .collect();

        assert!(!build.is_empty());
        assert_eq!(handler, build, "src/shell/mod.rs and build.rs");
        assert_eq!(granted, build, "capabilities/main.json and build.rs");
        assert_eq!(called, build, "web/src/api.ts and build.rs");
    }

    /// Both forms of the thumbnail address (thumbUrl in web/src/api.ts), as the policy is the same
    /// on every system. A thumbnail it does not allow only looks like a missing one.
    #[test]
    fn both_policies_allow_the_thumbnails_of_every_system() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        for policy in ["csp", "devCsp"] {
            let text = config["app"]["security"][policy].as_str().unwrap();
            let images = between(text, "img-src ", ";");
            assert_eq!(images, "'self' http://thumb.localhost thumb:", "{policy}");
        }
    }

    /// Settings for one system are merged over the main file, so one that is not only about the
    /// bundle could make the apps differ unnoticed.
    #[test]
    fn the_other_systems_change_only_the_bundle() {
        let linux = include_str!("../../tauri.linux.conf.json");
        let macos = include_str!("../../tauri.macos.conf.json");
        for (config, bundle) in [
            (
                linux,
                serde_json::json!({"targets": ["appimage"], "icon": ["assets/icon-256.png"]}),
            ),
            (
                macos,
                serde_json::json!({
                    "targets": ["app", "dmg"],
                    // The .icns is for the bundle; Tauri takes the window's icon from a .png.
                    "icon": ["assets/icon.icns", "assets/icon-256.png"],
                    // The oldest system with what src/system/macos.rs calls. "-" signs without a
                    // certificate: Apple silicon starts nothing that is not signed.
                    "macOS": {"minimumSystemVersion": "14.0", "signingIdentity": "-"},
                }),
            ),
        ] {
            let config: serde_json::Value = serde_json::from_str(config).unwrap();
            let schema = "https://schema.tauri.app/config/2";
            assert_eq!(
                config,
                serde_json::json!({"$schema": schema, "bundle": bundle})
            );
        }
    }

    #[test]
    fn a_thumbnail_is_sent_with_its_type_and_bytes() {
        let base = Base::new("thumb");
        let thumbs = base.shell().thumbs;
        std::fs::create_dir_all(&thumbs.own_dir).unwrap();
        std::fs::write(thumbs.own_dir.join("10_shared.jpg"), b"picture").unwrap();

        let found = thumb::response(&thumbs, "/10");
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(found.body(), b"picture");

        for path in ["/x", "/", "/11"] {
            let missing = thumb::response(&thumbs, path);
            assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
}
