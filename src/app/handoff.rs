//! What an action leaves for Windows or Steam to do: opening an address or a folder, or writing the
//! desktop shortcut. It can take long (a network drive, a slow shell extension), so it runs
//! without the App: act leaves a Handoff, the shell runs it with the App lock released, and
//! handed_over tells the user how it went.

use std::io;
use std::path::PathBuf;

use super::App;
use super::action::{open, open_folder};
use super::game_actions::GameAction;
use super::shortcut::{DESKTOP, Shortcut};
use crate::steam::installed::{install_folder, library_folders};
use crate::t;

/// What was asked for; it chooses the words when it fails.
#[derive(Clone, Copy, Debug)]
pub(super) enum Asked {
    StoreInSteam,
    Library,
    StoreInBrowser,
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
    Shortcut(Shortcut),
}

/// Work to run without the App; it holds all it needs.
#[derive(Debug)]
pub struct Handoff {
    pub(super) asked: Asked,
    pub(super) task: Task,
}

#[derive(Debug)]
enum Done {
    Opened,
    /// The shortcut is in this file.
    Wrote(PathBuf),
    NoInstallFolder,
    NoDesktop,
}

/// How a Handoff went, for App::handed_over.
#[derive(Debug)]
pub struct Outcome {
    asked: Asked,
    result: io::Result<Done>,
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
                match steam_root
                    .and_then(|root| install_folder(&library_folders(&root).ok()?, appid))
                {
                    Some(folder) => open_folder(&folder).map(|()| Done::Opened),
                    None => Ok(Done::NoInstallFolder),
                }
            }
            Self::Shortcut(shortcut) => {
                // The demo writes nothing outside its own temporary folder.
                if cfg!(feature = "demo") && !cfg!(test) {
                    return Ok(Done::Opened);
                }
                match DESKTOP() {
                    Some(folder) => shortcut.write(&folder).map(Done::Wrote),
                    None => Ok(Done::NoDesktop),
                }
            }
        }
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
            Err(e) => self.push_error(match outcome.asked {
                Asked::StoreInSteam => t!("store.steam_not_opened", error = e),
                Asked::Library => t!("store.library_not_opened", error = e),
                Asked::StoreInBrowser => t!("store.browser_not_opened", error = e),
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
