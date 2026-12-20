//! Desktop shell (Tauri): the window, commands, the thumbnail protocol, and pushing changes to the
//! front end.
//!
//! The rules are all in the library's app module; this only passes things through.

mod commands;
mod thumb;
mod update;

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use buy_and_hold::app::{App, ThumbDirs};
use buy_and_hold::env::{APP_NAME, AppEnv, EnvProblem};
use buy_and_hold::i18n::{Lang, lang};
use buy_and_hold::migrate::{self, Legacy, Report, find_legacy};
use buy_and_hold::secrets::KeyStore;
use buy_and_hold::t;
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

/// What the App needs to start, kept while the user decides about the old data.
struct Pending {
    legacy: Legacy,
    env: AppEnv,
    problems: Vec<EnvProblem>,
}

struct Shell {
    /// Empty while the migration is pending: an App would create the new data folder.
    app: OnceLock<Started>,
    /// Locked during the whole migration, so there is only one at a time. Commands that need
    /// the App do not wait for it.
    pending: Mutex<Option<Pending>>,
    notify: Notify,
    wake: SyncSender<()>,
}

struct Started {
    app: Mutex<App>,
    thumbs: ThumbDirs,
}

impl Shell {
    /// Starts the App, or with old data only waits for the decision about it.
    fn new(env: AppEnv, problems: Vec<EnvProblem>, notify: Notify, wake: SyncSender<()>) -> Self {
        let shell = Self {
            app: OnceLock::new(),
            pending: Mutex::new(None),
            notify,
            wake,
        };
        match env.root.parent().and_then(|base| find_legacy(&env, base)) {
            Some(legacy) => {
                *shell.pending() = Some(Pending {
                    legacy,
                    env,
                    problems,
                });
            }
            None => shell.start(env, &problems, Vec::new()),
        }
        shell
    }

    /// not_moved is what the migration reported.
    fn start(&self, env: AppEnv, problems: &[EnvProblem], not_moved: Vec<String>) {
        let mut app = App::new(env, self.notify.clone());
        // Only now: the App has set the language that the user chose.
        for problem in problems {
            app.push_error(problem.to_string());
        }
        for problem in not_moved {
            app.push_error(problem);
        }
        let thumbs = app.thumb_dirs();
        let app = Mutex::new(app);
        // Only called once: at the start, or by whoever takes the pending migration.
        let _ = self.app.set(Started { app, thumbs });
        let _ = self.wake.try_send(());
    }

    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Move the old data, then start the App. What was not moved is also in its error list, so
    /// that it is still shown when the page that asked is gone.
    fn migrate(
        &self,
        old_key: &dyn KeyStore,
        old_running: impl Fn() -> bool,
    ) -> Result<Report, String> {
        self.finish_pending(|legacy, env| {
            let report =
                migrate::migrate(legacy, env, old_key, old_running).map_err(|e| e.to_string())?;
            let problems = report.problems();
            Ok((report, problems))
        })
    }

    /// Start the App with empty data.
    fn skip_migration(&self) -> Result<(), String> {
        self.finish_pending(|_, env| {
            migrate::skip(env).map_err(|e| t!("migrate.skip_failed", error = e))?;
            Ok(((), Vec::new()))
        })
    }

    /// Run f, then start the App with the problems f returns. When f fails it is still pending.
    fn finish_pending<T>(
        &self,
        f: impl FnOnce(&Legacy, &AppEnv) -> Result<(T, Vec<String>), String>,
    ) -> Result<T, String> {
        let mut pending = self.pending();
        let waiting = pending
            .as_ref()
            .ok_or_else(|| t!("migrate.nothing_to_move"))?;
        let (out, not_moved) = f(&waiting.legacy, &waiting.env)?;
        if let Some(Pending { env, problems, .. }) = pending.take() {
            self.start(env, &problems, not_moved);
        }
        Ok(out)
    }

    /// Locks the App. It is used even if a thread that held the lock panicked: the state is still
    /// whole, only one action is missing.
    /// None while the migration is pending.
    fn try_lock(&self) -> Option<MutexGuard<'_, App>> {
        let started = self.app.get()?;
        Some(started.app.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// None while the migration is pending.
    fn thumbs(&self) -> Option<&ThumbDirs> {
        self.app.get().map(|started| &started.thumbs)
    }

    /// The App, or the message for a command that came too early.
    fn lock(&self) -> Result<MutexGuard<'_, App>, String> {
        self.try_lock().ok_or_else(|| t!("migrate.decide_first"))
    }

    /// Runs the action and notifies the front end at once; then wakes the push thread, so it works
    /// out the save time again.
    fn update<T>(&self, handle: &AppHandle, f: impl FnOnce(&mut App) -> T) -> Result<T, String> {
        let (out, changes) = {
            let mut app = self.lock()?;
            let out = f(&mut app);
            (out, app.take_changes())
        };
        emit(handle, changes);
        // A full queue means a notice is already waiting, so no need to queue another.
        let _ = self.wake.try_send(());
        Ok(out)
    }
}

/// Runs in the page before its own code, which has no other way to know the language while
/// there is no App: the migration window, and the first moments of each start.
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

/// Push thread: handles new background events, a due settings save or a new day, then notifies the
/// front end.
fn push(handle: &AppHandle, wake: &Receiver<()>) {
    let shell = handle.state::<Shell>();
    let mut checked = false;
    loop {
        // Without an App there is nothing to do until Shell::start wakes this thread.
        let (changes, wait) = match shell.try_lock() {
            Some(mut app) => {
                app.tick();
                (app.take_changes(), app.save_wait())
            }
            None => (None, None),
        };
        // Once, as soon as there is an App: never while the decision about old data is pending.
        if !checked && shell.try_lock().is_some() {
            checked = true;
            update::auto_check(handle);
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
                responder.respond(thumb::response(shell.thumbs(), request.uri().path()));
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
            commands::get_achievements,
            commands::set_key,
            commands::delete_key,
            commands::notes_path,
            commands::export_notes,
            commands::import_notes,
            commands::finish_close,
            commands::backup_path,
            commands::export_backup,
            commands::check_backup,
            commands::restore_backup,
            commands::get_migration,
            commands::run_migration,
            commands::skip_migration,
            commands::get_update,
            commands::check_update,
            commands::install_update,
            commands::flushed,
        ])
        .on_window_event(close_after_flush)
        .setup(move |tauri_app| {
            // The data files are opened only here: two copies open at once would overwrite each
            // other's settings and notes.
            #[cfg(not(feature = "demo"))]
            let (env, problems) = AppEnv::system();
            // The invented library in a temporary folder: no registry, Credential Manager or
            // network.
            #[cfg(feature = "demo")]
            let (env, problems) = buy_and_hold::demo::environment();
            let webview_dir = env.webview_dir();
            tauri_app.manage(Shell::new(env, problems, notify, wake));
            // WebView2's data goes next to the program's own folder, not in the default folder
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
                // Closing during the migration is safe: it starts over next time.
                if let Some(mut app) = handle.state::<Shell>().try_lock() {
                    app.close();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use buy_and_hold::env::Access;
    use buy_and_hold::i18n::set_lang;
    use tauri::http::StatusCode;

    use super::*;

    struct BrokenKey;

    impl KeyStore for BrokenKey {
        fn get(&self) -> Result<Option<String>, String> {
            Err("broken".to_string())
        }
        fn set(&self, _: &str) -> Result<(), String> {
            panic!("the old entry is only read");
        }
        fn delete(&self) -> Result<(), String> {
            panic!("the old entry is only read");
        }
    }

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

    fn assert_pending(shell: &Shell, root: &Path) {
        assert!(shell.pending().is_some());
        assert!(shell.try_lock().is_none());
        // Every command that needs the App gets this error.
        assert!(shell.lock().is_err());
        let thumb = thumb::response(shell.thumbs(), "/620");
        assert_eq!(thumb.status(), StatusCode::NOT_FOUND);
        assert!(!root.exists(), "nothing is created");
    }

    #[test]
    fn old_data_keeps_the_app_from_starting_until_the_decision() {
        let base = Base::new("pending");
        std::fs::create_dir_all(base.dir.join("steam-collection-sorter/data")).unwrap();
        let shell = base.shell();
        for (lang, early, running) in [
            (Lang::ZhTw, "請先完成或略過舊資料的搬移", "舊版程式還在執行"), // cjk-ok: zh-TW wording
            (
                Lang::En,
                "First move the old data, or skip that",
                "The old app is still running",
            ),
        ] {
            set_lang(lang);
            assert_pending(&shell, &base.root());
            assert_eq!(shell.lock().err().as_deref(), Some(early));
            let failed = shell.migrate(&NoKey, || true);
            assert!(failed.is_err_and(|e| e.starts_with(running)));
            assert_pending(&shell, &base.root());
        }

        assert_eq!(shell.skip_migration(), Ok(()));
        assert!(shell.pending().is_none());
        assert!(shell.lock().is_ok());
        assert!(shell.thumbs().is_some());
        // The App has set its own language.
        for (lang, want) in [
            (Lang::ZhTw, "沒有要搬移的資料"), // cjk-ok: zh-TW wording
            (Lang::En, "There is no data to move"),
        ] {
            set_lang(lang);
            assert_eq!(shell.skip_migration(), Err(want.into()), "only once");
        }
    }

    #[test]
    fn what_was_not_moved_is_in_the_error_list() {
        let base = Base::new("problems");
        let old = base.dir.join("steam-collection-sorter/data");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("notes.sqlite"), b"not a database").unwrap();
        // The App that starts takes its language from here.
        std::fs::write(old.join("settings.json"), r#"{"language": "de"}"#).unwrap();
        let shell = base.shell();
        set_lang(Lang::De);
        let report = shell.migrate(&BrokenKey, || false).unwrap();
        assert!(report.key_failed);
        let ui = serde_json::to_value(shell.lock().unwrap().ui()).unwrap();
        let errors = ui["errors"].to_string();
        for problem in report.problems() {
            assert!(errors.contains(&problem), "{problem}: {errors}");
        }
        assert_eq!(report.problems().len(), 2);
    }

    #[test]
    fn failed_skip_says_why() {
        let base = Base::new("skip");
        std::fs::create_dir_all(base.dir.join("steam-collection-sorter/data")).unwrap();
        let shell = base.shell();
        std::fs::write(base.root(), b"a file").unwrap();
        for (lang, want) in [
            (Lang::ZhTw, "無法略過搬移："), // cjk-ok: zh-TW wording
            (Lang::En, "Could not skip moving the data: "),
        ] {
            set_lang(lang);
            let failed = shell.skip_migration();
            assert!(failed.is_err_and(|e| e.starts_with(want)));
        }
        assert!(shell.pending().is_some());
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
        let ui = serde_json::to_value(shell.lock().unwrap().ui()).unwrap();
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
    fn without_old_data_the_app_starts_at_once() {
        let base = Base::new("fresh");
        let shell = base.shell();
        assert!(shell.pending().is_none());
        assert!(shell.lock().is_ok());
        assert!(base.root().join("data").is_dir());
    }
}
