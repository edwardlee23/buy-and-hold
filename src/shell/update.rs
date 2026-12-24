//! Looks for a new version and installs it with tauri-plugin-updater. The endpoint and the public
//! key are only in tauri.conf.json; the front end can ask to check and to install the version
//! found, never pass a URL. The rules (when to check, what to show, the order of the steps) are in
//! the library's update module.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use buy_and_hold::app::App;
use buy_and_hold::t;
use buy_and_hold::update::{
    self, Busy, Checked, FLUSH_WAIT, Flushed, Hold, InstallSteps, Offer, UpdateEvent,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use super::{HANDOFF_WAIT, Shell};

/// The longest a check may take (reqwest's timeout covers the whole request).
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest a connection or a download may go without receiving anything, so a stalled one
/// ends with a reason instead of leaving the buttons disabled. A slow download that still makes
/// progress is never cut off, however long it takes.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// The update state of the program, kept by Tauri.
#[derive(Default)]
pub struct Updates {
    /// The version offered, until another check.
    found: Mutex<Option<Update>>,
    /// An installation is under way.
    busy: Busy,
    /// While the front end saves its input: where its answer goes.
    flush: Mutex<Option<Sender<bool>>>,
    /// The last event about a version, for a page that starts listening later.
    last: Mutex<Option<UpdateEvent>>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn emit(handle: &AppHandle, event: UpdateEvent) {
    if event.offer().is_some() {
        *locked(&handle.state::<Updates>().last) = Some(event.clone());
    }
    let _ = handle.emit("update", event);
}

/// What the update bar shows when the page starts: an automatic check may have found a version
/// before the page listened.
pub fn shown(handle: &AppHandle) -> Option<UpdateEvent> {
    let (shell, updates) = (handle.state::<Shell>(), handle.state::<Updates>());
    let app = shell.lock();
    let last = locked(&updates.last);
    app.update_shown_again(last.as_ref())
}

/// Whether there is something that an update can replace: always the installed app on Windows, only
/// an AppImage on Linux and an app bundle on macOS.
#[cfg(windows)]
fn replaceable(_handle: &AppHandle) -> bool {
    true
}

#[cfg(target_os = "macos")]
fn replaceable(_handle: &AppHandle) -> bool {
    std::env::current_exe().is_ok_and(|exe| update::runs_in_app_bundle(&exe))
}

#[cfg(target_os = "linux")]
fn replaceable(handle: &AppHandle) -> bool {
    let env = handle.env();
    // The real paths: the temporary folder it is mounted in can be a link.
    let mounted = env.appdir.and_then(|dir| std::fs::canonicalize(dir).ok());
    std::env::current_exe().is_ok_and(|exe| {
        update::runs_as_appimage(env.appimage.as_deref(), mounted.as_deref(), &exe)
    })
}

/// Whether this build has a real public key; while it has the placeholder nothing is checked. The
/// demo never checks: it has no network access.
fn can_update(handle: &AppHandle) -> bool {
    if cfg!(feature = "demo") || !replaceable(handle) {
        return false;
    }
    let config = handle.config();
    let pubkey = config
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(serde_json::Value::as_str);
    update::can_update(pubkey)
}

/// Checks in the background, at most once a day and only when the user has not turned it off.
/// Failures are not shown.
pub fn auto_check(handle: &AppHandle) {
    if !can_update(handle) {
        return;
    }
    let shell = handle.state::<Shell>();
    if shell.update(handle, App::begin_auto_check) {
        spawn_check(handle.clone(), false);
    }
}

/// A check the user asked for; the result comes as an "update" event.
pub fn manual_check(handle: &AppHandle) {
    if handle.state::<Updates>().busy.running() {
        return;
    }
    if !can_update(handle) {
        emit(
            handle,
            UpdateEvent::Failed {
                offer: None,
                message: t!("update.cannot_update"),
            },
        );
        return;
    }
    spawn_check(handle.clone(), true);
}

fn spawn_check(handle: AppHandle, manual: bool) {
    tauri::async_runtime::spawn(async move {
        let builder = handle
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            // read_timeout restarts with each read, unlike timeout, which bounds the whole
            // request; the download clears timeout and keeps this.
            .configure_client(|client| {
                client
                    .connect_timeout(STALL_TIMEOUT)
                    .read_timeout(STALL_TIMEOUT)
            })
            // The plugin's default hook is app_handle.cleanup_before_exit(), which hides every
            // window before the installer starts. When the installer then fails to start, the
            // app would go on running with no window. App::prepare_update has already saved and
            // closed what matters, and the program ends with std::process::exit right after the
            // installer starts. Tauri-bound, so no unit test covers it (src/shell is excluded
            // from mutation testing); resume shows the window again as well.
            .on_before_exit(|| {});
        let result = match builder.build() {
            Ok(updater) => updater.check().await,
            Err(e) => Err(e),
        };
        let checked = checked(&result);
        let updates = handle.state::<Updates>();
        let held = locked(&updates.found).as_ref().map(offer_of);
        let answer =
            handle
                .state::<Shell>()
                .lock()
                .after_update_check(checked, manual, held.as_ref());
        // A check during an installation changes nothing.
        if updates.busy.running() {
            return;
        }
        match answer.hold {
            Hold::Replace => {
                if let Ok(Some(u)) = result {
                    *locked(&updates.found) = Some(u);
                }
            }
            Hold::Forget => {
                locked(&updates.found).take();
                locked(&updates.last).take();
            }
            Hold::Keep => {}
        }
        if let Some(event) = answer.event {
            emit(&handle, event);
        }
    });
}

/// A release without a file for this system, which has none before the first one for Linux or when
/// its build failed, is no update for it rather than a failure.
fn checked(result: &Result<Option<Update>, Error>) -> Checked {
    match result {
        Ok(Some(u)) => Checked::Found(offer_of(u)),
        Ok(None) | Err(Error::TargetNotFound(_) | Error::TargetsNotFound(_)) => Checked::Latest,
        Err(e) => Checked::Failed(e.to_string()),
    }
}

fn offer_of(u: &Update) -> Offer {
    Offer {
        version: u.version.clone(),
        notes: u.body.clone().filter(|n| !n.trim().is_empty()),
    }
}

/// Installs the version offered; a second press while one runs does nothing. The program ends
/// when the installer starts, or on Linux and macOS when the app is replaced; otherwise the offer is shown again with the reason.
pub fn install(handle: &AppHandle) -> Result<(), String> {
    // The download has no whole-request limit (the plugin leaves Update::timeout as None);
    // STALL_TIMEOUT applies.
    let Some(found) = locked(&handle.state::<Updates>().found).clone() else {
        return Err(t!("update.gone"));
    };
    let handle = handle.clone();
    std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let updates = handle.state::<Updates>();
            let offer = offer_of(&found);
            let mut steps = Steps {
                handle: &handle,
                update: found,
            };
            update::install_once(&updates.busy, &offer, &mut steps, &|e| emit(&handle, e));
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The front end's answer to "flush"; ignored when nothing waits for it.
pub fn flushed(handle: &AppHandle, ok: bool) {
    if let Some(tx) = locked(&handle.state::<Updates>().flush).take() {
        let _ = tx.send(ok);
    }
}

struct Steps<'a> {
    handle: &'a AppHandle,
    update: Update,
}

impl InstallSteps for Steps<'_> {
    fn download(
        &mut self,
        on_chunk: &mut dyn FnMut(usize, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        // The updater checks the signature before it returns the bytes.
        tauri::async_runtime::block_on(self.update.download(on_chunk, || {}))
            .map_err(|e| e.to_string())
    }

    fn flush(&mut self) -> Flushed {
        let (tx, rx) = channel();
        let slot = &self.handle.state::<Updates>().flush;
        *locked(slot) = Some(tx);
        let _ = self.handle.emit("flush", ());
        let answer = rx.recv_timeout(FLUSH_WAIT);
        locked(slot).take();
        match answer {
            Ok(true) => Flushed::Saved,
            Ok(false) => Flushed::NotSaved,
            Err(_) => Flushed::TimedOut,
        }
    }

    fn prepare(&mut self) -> Result<(), String> {
        let shell = self.handle.state::<Shell>();
        // The installer ends the program: a shortcut may still be on its way to the desktop. This
        // comes first because prepare_update does not refuse new actions, so waiting after it would
        // close no gap, only keep the notes closed for longer. The front end sends none from here
        // on: its window is covered since the "installing" event, and flush waited for those before.
        shell.handoffs.wait(HANDOFF_WAIT);
        shell.update(self.handle, App::prepare_update)
    }

    fn install(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.update.install(bytes).map_err(|e| e.to_string())
    }

    /// Goes through RunEvent::Exit, as closing the window does, and only then starts the new one.
    fn restart(&mut self) {
        self.handle.restart();
    }

    fn resume(&mut self) {
        self.handle
            .state::<Shell>()
            .update(self.handle, App::resume_after_update_failure);
        // In case anything hid the window before the installer failed to start: the failure
        // must be seen, and the app must not run on without a window.
        if let Some(window) = self.handle.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use buy_and_hold::update::{PLACEHOLDER_PUBKEY, can_update};

    use super::*;

    /// The only place the endpoint is written; the release workflow changes it only for rc.1.
    const ENDPOINT: &str =
        "https://github.com/edwardlee23/buy-and-hold/releases/latest/download/latest.json";

    fn config() -> serde_json::Value {
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap()
    }

    #[test]
    fn updates_come_only_from_the_latest_release_on_github() {
        let config = config();
        let updater = &config["plugins"]["updater"];
        assert_eq!(updater["endpoints"], serde_json::json!([ENDPOINT]));
        assert_eq!(config["bundle"]["createUpdaterArtifacts"], true);
        assert_eq!(updater["requireSignedVersion"], true);
        assert!(updater.get("dangerousInsecureTransportProtocol").is_none());
        assert!(updater.get("allowDowngrades").is_none());
    }

    #[test]
    fn a_release_without_this_system_is_no_update() {
        for error in [
            Error::TargetsNotFound(vec!["linux-x86_64".into()]),
            Error::TargetNotFound("linux-x86_64".into()),
        ] {
            assert_eq!(checked(&Err(error)), Checked::Latest);
        }
        assert_eq!(checked(&Ok(None)), Checked::Latest);
        let failed = checked(&Err(Error::ReleaseNotFound));
        assert!(matches!(failed, Checked::Failed(_)), "{failed:?}");
    }

    /// The release workflow refuses to build with the placeholder, through the same text.
    #[test]
    fn the_placeholder_key_is_known_to_the_release_check() {
        let script = include_str!("../../scripts/latest-json.mjs");
        assert!(script.contains(&format!("\"{PLACEHOLDER_PUBKEY}\"")));
        let config = config();
        let key = config["plugins"]["updater"]["pubkey"].as_str();
        assert!(
            key.is_some_and(|k| !k.is_empty()),
            "a key or the placeholder"
        );
        // A build that has the placeholder (see AGENTS.md, Releases) checks nothing.
        assert!(!can_update(Some(PLACEHOLDER_PUBKEY)));
    }
}
