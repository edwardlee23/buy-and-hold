//! What an action leaves for Windows or Steam to do: opening an address or a folder, or writing the
//! desktop shortcut. It can take long (a network drive, a slow shell extension), so it runs
//! without the App: act leaves a Handoff, the shell runs it with the App lock released, and
//! handed_over tells the user how it went.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::App;
use super::action::{open, open_folder};
use super::game_actions::GameAction;
use super::notes::in_steam;
use super::shortcut::{DESKTOP, Shortcut};
use crate::steam::installed::{install_folder, library_folders};
use crate::t;

/// What was asked for; it chooses the words when it fails.
#[derive(Clone, Copy, Debug)]
pub enum Asked {
    StoreInSteam,
    Library,
    StoreInBrowser,
    News,
    Game(GameAction),
}

#[derive(Debug)]
pub(super) enum Task {
    /// An address, given to the program Windows has for it.
    Open(String),
    /// The game's install folder, looked up in the Steam files only now.
    InstallFolder {
        steam_root: Option<PathBuf>,
        appid: u32,
    },
    Shortcut {
        shortcut: Shortcut,
        steam_root: Option<PathBuf>,
    },
}

/// Work to run without the App; it holds all it needs.
#[derive(Debug)]
pub struct Handoff {
    /// Kept by the shell in case the work cannot start.
    pub asked: Asked,
    pub(super) task: Task,
}

#[derive(Debug)]
enum Done {
    Opened,
    /// The shortcut is in this file.
    Wrote(PathBuf),
    NoInstallFolder,
    NoDesktop,
    /// The app never writes into the Steam folder.
    DesktopInSteam,
}

/// How a Handoff went, for App::handed_over.
#[derive(Debug)]
pub struct Outcome {
    asked: Asked,
    result: io::Result<Done>,
}

impl Outcome {
    /// The work could not even start: there was no thread to run it on.
    pub fn not_started(asked: Asked, error: io::Error) -> Self {
        Self {
            asked,
            result: Err(error),
        }
    }
}

impl Handoff {
    /// Can block for long: run it without the App lock.
    pub fn run(self) -> Outcome {
        Outcome {
            asked: self.asked,
            result: self.task.run(),
        }
    }
}

impl Task {
    fn run(self) -> io::Result<Done> {
        match self {
            Self::Open(url) => open(url).map(|()| Done::Opened),
            Self::InstallFolder { steam_root, appid } => {
                let Some(root) = steam_root else {
                    return Ok(Done::NoInstallFolder);
                };
                // The error says which Steam file could not be read, and why.
                let folders = library_folders(&root).map_err(io::Error::other)?;
                match install_folder(&folders, appid).map_err(io::Error::other)? {
                    Some(folder) => open_folder(&folder).map(|()| Done::Opened),
                    None => Ok(Done::NoInstallFolder),
                }
            }
            Self::Shortcut {
                shortcut,
                steam_root,
            } => write_shortcut(
                &shortcut,
                steam_root.as_deref(),
                cfg!(feature = "demo") && !cfg!(test),
            ),
        }
    }
}

/// The demo writes no shortcut: the desktop is the real one, not the invented player's.
fn write_shortcut(shortcut: &Shortcut, steam_root: Option<&Path>, demo: bool) -> io::Result<Done> {
    if demo {
        return Ok(Done::Opened);
    }
    let Some(folder) = DESKTOP() else {
        return Ok(Done::NoDesktop);
    };
    // Where it really is, whatever links lead there.
    let real = std::fs::canonicalize(&folder)?;
    if in_steam(&folder, &real, steam_root.as_slice()) {
        return Ok(Done::DesktopInSteam);
    }
    shortcut.write(&folder).map(Done::Wrote)
}

/// Counts the handoffs that run, so the program can wait for them before it ends.
#[derive(Default)]
pub struct Running {
    count: Mutex<usize>,
    ended: Condvar,
}

/// One handoff that runs; it counts until this is dropped, also when its thread panics.
pub struct RunningOne(Arc<Running>);

impl Running {
    fn count(&self) -> MutexGuard<'_, usize> {
        self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start(self: &Arc<Self>) -> RunningOne {
        *self.count() += 1;
        RunningOne(self.clone())
    }

    /// Waits until none runs, at most for limit: opening something can block for as long as Windows
    /// likes. Returns whether all have ended.
    pub fn wait(&self, limit: Duration) -> bool {
        let (count, _) = self
            .ended
            .wait_timeout_while(self.count(), limit, |n| *n > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *count == 0
    }
}

impl Drop for RunningOne {
    fn drop(&mut self) {
        *self.0.count() -= 1;
        self.0.ended.notify_all();
    }
}

impl App {
    /// The work the last action left; run it with the App lock released, then call handed_over.
    pub fn take_handoff(&mut self) -> Option<Handoff> {
        self.handoff.take()
    }

    /// Tells the user what did not work, or where the shortcut is.
    pub fn handed_over(&mut self, outcome: Outcome) {
        match outcome.result {
            Ok(Done::Opened) => {}
            Ok(Done::Wrote(path)) => {
                self.notice = Some(t!("game_action.shortcut_created", path = path.display()));
                self.touch(false);
            }
            Ok(Done::NoInstallFolder) => self.push_error(t!("game_action.no_folder")),
            Ok(Done::NoDesktop) => self.push_error(t!("game_action.no_desktop")),
            Ok(Done::DesktopInSteam) => self.push_error(t!("game_action.desktop_in_steam")),
            Err(e) => self.push_error(match outcome.asked {
                Asked::StoreInSteam => t!("store.steam_not_opened", error = e),
                Asked::Library => t!("store.library_not_opened", error = e),
                Asked::StoreInBrowser => t!("store.browser_not_opened", error = e),
                Asked::News => t!("news.not_opened", error = e),
                Asked::Game(action) => {
                    t!("game_action.not_done", action = action.label(), error = e)
                }
            }),
        }
    }

    /// Does an action and what it leaves, as the shell does.
    #[cfg(test)]
    pub(super) fn act_through(&mut self, action: super::action::Action) {
        self.act(action);
        if let Some(handoff) = self.take_handoff() {
            let outcome = handoff.run();
            self.handed_over(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::notes::tests::FAKE_STEAM_FOLDERS;
    use super::super::shortcut::tests::{FAKE_DESKTOP, TempFolder};
    use super::super::test_app::app;
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use crate::system::{HAS_SHORTCUTS, SHORTCUT_EXTENSION, hold_for_test};
    use std::time::Instant;

    fn sample() -> Shortcut {
        Shortcut {
            appid: 1,
            url: "steam://rungameid/1".into(),
            name: "Sample".into(),
            icon: None,
        }
    }

    #[test]
    fn work_that_cannot_start_is_reported_in_the_users_language() {
        for (lang, want) in [
            (
                Lang::En,
                "Could not do \"Create desktop shortcut\": no thread",
            ),
            (Lang::ZhTw, "無法「建立桌面捷徑」：no thread"), // cjk-ok: zh-TW wording
        ] {
            with_lang(lang, || {
                let (mut app, _jobs, _ev) = app();
                let asked = Asked::Game(GameAction::DesktopShortcut);
                app.handed_over(Outcome::not_started(asked, io::Error::other("no thread")));
                assert_eq!(app.errors.lines(), [want]);
            });
        }
    }

    #[test]
    fn the_demo_writes_no_shortcut() {
        let desktop = TempFolder::new("demo");
        FAKE_DESKTOP.set(Some(desktop.0.clone()));
        let demo = write_shortcut(&sample(), None, true).unwrap();
        assert!(matches!(demo, Done::Opened), "{demo:?}");
        assert!(desktop.files().is_empty());
        let real = write_shortcut(&sample(), None, false);
        FAKE_DESKTOP.set(None);
        if !HAS_SHORTCUTS {
            assert!(real.is_err() && desktop.files().is_empty());
            return;
        }
        let real = real.unwrap();
        assert!(matches!(real, Done::Wrote(_)), "{real:?}");
        assert_eq!(desktop.files(), [format!("Sample.{SHORTCUT_EXTENSION}")]);
    }

    #[test]
    fn no_shortcut_is_written_into_the_steam_folder() {
        let dir = TempFolder::new("in-steam");
        let steam = dir.0.join("steam");
        let inside = steam.join("Desktop");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir(dir.0.join("other")).unwrap();
        // The second is inside only where it really leads.
        for folder in [&inside, &dir.0.join("other/../steam/Desktop")] {
            FAKE_DESKTOP.set(Some(folder.clone()));
            let task = Task::Shortcut {
                shortcut: sample(),
                steam_root: Some(steam.clone()),
            };
            let asked = Asked::Game(GameAction::DesktopShortcut);
            let outcome = Handoff { asked, task }.run();
            with_lang(Lang::En, || {
                let (mut app, _jobs, _ev) = app();
                app.handed_over(outcome);
                assert_eq!(
                    app.errors.lines(),
                    ["The desktop is inside the Steam folder, where the app writes nothing"]
                );
            });
            assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 0);
        }
        FAKE_DESKTOP.set(Some(dir.0.join("other")));
        let done = write_shortcut(&sample(), Some(&steam), false);
        FAKE_DESKTOP.set(None);
        if HAS_SHORTCUTS {
            assert!(matches!(done, Ok(Done::Wrote(_))), "{done:?}");
        }
    }

    /// All Steam folders of the user are refused, also when the app has none of its own.
    #[test]
    fn no_shortcut_is_written_into_any_other_steam_folder() {
        let dir = TempFolder::new("in-other-steam");
        let folders = ["one", "two"].map(|name| dir.0.join(name));
        FAKE_STEAM_FOLDERS.set(folders.to_vec());
        for steam in &folders {
            std::fs::create_dir(steam).unwrap();
            FAKE_DESKTOP.set(Some(steam.clone()));
            for own in [None, Some(&*folders[0])] {
                let done = write_shortcut(&sample(), own, false).unwrap();
                assert!(matches!(done, Done::DesktopInSteam), "{done:?}");
            }
            assert_eq!(std::fs::read_dir(steam).unwrap().count(), 0);
        }
        FAKE_DESKTOP.set(None);
        FAKE_STEAM_FOLDERS.set(Vec::new());
    }

    /// "Not found" is only for what is not there; a Steam file that cannot be read is named.
    #[test]
    fn a_steam_file_that_cannot_be_read_is_not_a_missing_folder() {
        use std::fs::{create_dir_all, write};
        let steam = TempFolder::new("unread");
        let apps = steam.0.join("steamapps");
        create_dir_all(&apps).unwrap();
        let (list, manifest) = (
            apps.join("libraryfolders.vdf"),
            apps.join("appmanifest_1.acf"),
        );
        let open = || {
            with_lang(Lang::En, || {
                let (mut app, _jobs, _ev) = app();
                let asked = Asked::Game(GameAction::OpenFolder);
                let task = Task::InstallFolder {
                    steam_root: Some(steam.0.clone()),
                    appid: 1,
                };
                app.handed_over(Handoff { asked, task }.run());
                app.errors.lines()
            })
        };
        let missing = ["The install folder of this game was not found"];
        let unread = |what: &str, path: &Path| {
            let lines = open();
            let want = format!(
                "Could not do \"Open install folder\": Could not {what} {}: ",
                path.display()
            );
            assert!(lines.len() == 1 && lines[0].starts_with(&want), "{lines:?}");
        };
        let lock = |path: &Path| hold_for_test(path, 0);

        write(&list, r#""libraryfolders" { "0" { "label" "" } }"#).unwrap();
        assert_eq!(open(), missing, "no manifest");
        let app_state = r#""AppState" { "appid" "1" "StateFlags" "4" "installdir" "Game" }"#;
        write(&manifest, app_state).unwrap();
        assert_eq!(open(), missing, "no folder");
        create_dir_all(apps.join("common/Game")).unwrap();
        let locked = lock(&manifest);
        unread("read", &manifest);
        drop(locked);
        let locked = lock(&list);
        unread("read", &list);
        drop(locked);
        write(&manifest, "garbage {").unwrap();
        unread("understand", &manifest);
        write(&list, "garbage {").unwrap();
        unread("understand", &list);
    }

    #[test]
    fn waiting_ends_with_the_last_handoff_or_at_the_limit() {
        let long = Duration::from_secs(60);
        let short = Duration::from_millis(20);
        let running = Arc::new(Running::default());
        assert!(running.wait(Duration::ZERO), "none runs");
        let (first, second) = (running.start(), running.start());
        assert!(
            !running.wait(short),
            "one that blocks does not hang the exit"
        );
        drop(first);
        assert!(!running.wait(short), "one still runs");
        let begun = Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(second);
        });
        assert!(running.wait(long));
        assert!(
            begun.elapsed() < long / 2,
            "woken by the end, not the limit"
        );
        thread.join().unwrap();
    }

    #[test]
    fn a_handoff_that_panics_is_not_waited_for() {
        let running = Arc::new(Running::default());
        let one = running.start();
        let thread = std::thread::spawn(move || {
            let _one = one;
            std::panic::resume_unwind(Box::new("stop"));
        });
        assert!(thread.join().is_err());
        assert!(running.wait(Duration::ZERO));
    }
}
