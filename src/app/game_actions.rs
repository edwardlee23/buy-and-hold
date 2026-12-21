//! Steam's own actions for one game (play, install, uninstall, verify, its pages in Steam), and
//! opening its install folder. The app changes nothing itself: each action is a steam:// address
//! handed to Steam, which asks first where it has a question of its own, or a folder opened in
//! Explorer. Nothing that changes the Steam library (collections, hiding, favourites) is here.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::App;
use crate::steam::installed::{install_folder, library_folders};
use crate::t;

/// Matches GameAction in web/src/types.ts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameAction {
    Play,
    Install,
    /// The game's page in the Steam library.
    Library,
    Properties,
    /// The install folder in Explorer.
    OpenFolder,
    Verify,
    Uninstall,
    Achievements,
    News,
    CommunityHub,
    Discussions,
    Guides,
    Workshop,
    Screenshots,
}

/// Store category ids in appinfo (common/category).
const ACHIEVEMENTS_CATEGORY: u32 = 22;
const WORKSHOP_CATEGORY: u32 = 30;

impl GameAction {
    /// The address Steam is given; None for the folder, which is not a Steam address. Steam's
    /// own client names the steam://url pages (its URL list in steamui) and opens them in its own
    /// window; the screenshots have no such name, so they go through steam://openurl.
    pub(super) fn uri(self, appid: u32) -> Option<String> {
        Some(match self {
            Self::Play => format!("steam://rungameid/{appid}"),
            Self::Install => format!("steam://install/{appid}"),
            Self::Library => format!("steam://nav/games/details/{appid}"),
            Self::Properties => format!("steam://gameproperties/{appid}"),
            Self::OpenFolder => return None,
            Self::Verify => format!("steam://validate/{appid}"),
            Self::Uninstall => format!("steam://uninstall/{appid}"),
            Self::Achievements => format!("steam://url/SteamIDAchievementsPage/{appid}"),
            Self::News => format!("steam://url/GameHubNews/{appid}"),
            Self::CommunityHub => format!("steam://url/GameHub/{appid}"),
            Self::Discussions => format!("steam://url/GameHubDiscussions/{appid}"),
            Self::Guides => format!("steam://url/GameHubGuides/{appid}"),
            Self::Workshop => format!("steam://url/SteamWorkshopPage/{appid}"),
            Self::Screenshots => {
                format!("steam://openurl/https://steamcommunity.com/app/{appid}/screenshots/")
            }
        })
    }

    fn label(self) -> String {
        match self {
            Self::Play => t!("game_action.play"),
            Self::Install => t!("game_action.install"),
            Self::Library => t!("game_action.library"),
            Self::Properties => t!("game_action.properties"),
            Self::OpenFolder => t!("game_action.open_folder"),
            Self::Verify => t!("game_action.verify"),
            Self::Uninstall => t!("game_action.uninstall"),
            Self::Achievements => t!("game_action.achievements"),
            Self::News => t!("game_action.news"),
            Self::CommunityHub => t!("game_action.community_hub"),
            Self::Discussions => t!("game_action.discussions"),
            Self::Guides => t!("game_action.guides"),
            Self::Workshop => t!("game_action.workshop"),
            Self::Screenshots => t!("game_action.screenshots"),
        }
    }
}

/// One action in a menu (matches GameActionItem in web/src/types.ts).
#[derive(Debug, PartialEq, Serialize)]
pub struct GameActionItem {
    action: GameAction,
    label: String,
}

/// What decides the actions a game has.
#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    /// It has a page in the Steam library (App::has_library_page).
    owned: bool,
    /// None while it is not known which games are installed: then neither playing nor
    /// installing is offered.
    installed: Option<bool>,
    /// appinfo says it has achievements, or a workshop.
    achievements: bool,
    workshop: bool,
}

/// The actions in menu groups: the Steam app, the installed files, the game's pages. Empty
/// groups are left out.
fn offered(f: Facts) -> Vec<Vec<GameAction>> {
    use GameAction::*;
    let installed = f.owned && f.installed == Some(true);
    let not_installed = f.owned && f.installed == Some(false);
    let app = [
        (Play, installed),
        (Install, not_installed),
        (Library, f.owned),
        (Properties, f.owned),
    ];
    let files = [
        // From what the loader knows: the folder itself is looked up only when it is opened.
        (OpenFolder, installed),
        (Verify, installed),
        (Uninstall, installed),
    ];
    let pages = [
        (Achievements, f.owned && f.achievements),
        (News, true),
        (CommunityHub, true),
        (Discussions, true),
        (Guides, true),
        (Workshop, f.workshop),
        (Screenshots, true),
    ];
    [&app[..], &files, &pages]
        .into_iter()
        .map(|group| {
            group
                .iter()
                .filter(|(_, on)| *on)
                .map(|(a, _)| *a)
                .collect()
        })
        .filter(|group: &Vec<GameAction>| !group.is_empty())
        .collect()
}

impl App {
    fn action_facts(&self, appid: u32) -> Facts {
        let installed = self.installed.value().map(|s| s.contains(&appid));
        let meta = self.app_meta.value().and_then(|m| m.get(&appid));
        let has = |category| meta.is_some_and(|m| m.categories.contains(&category));
        Facts {
            owned: self.has_library_page(appid),
            installed,
            achievements: has(ACHIEVEMENTS_CATEGORY),
            workshop: has(WORKSHOP_CATEGORY),
        }
    }

    fn offered(&self, appid: u32) -> Vec<Vec<GameAction>> {
        if !self.rows.iter().any(|r| r.appid == appid) {
            return Vec::new();
        }
        offered(self.action_facts(appid))
    }

    /// The actions this game has now, in menu groups; none for a game not in the list.
    pub fn game_actions(&self, appid: u32) -> Vec<Vec<GameActionItem>> {
        self.offered(appid)
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .map(|action| GameActionItem {
                        action,
                        label: action.label(),
                    })
                    .collect()
            })
            .collect()
    }

    /// The game's install folder, read from the Steam files; None when it does not exist. Only
    /// when it is opened, not for every menu.
    pub(super) fn install_folder(&self, appid: u32) -> Option<PathBuf> {
        let root = self.thumb_dirs.steam_root.as_deref()?;
        install_folder(&library_folders(root).ok()?, appid)
    }

    /// Hands the action to Steam, or opens the folder. One the game no longer has (it was
    /// installed or removed since the menu was shown) is not done, and the error bar says so.
    pub(super) fn run_game_action(&mut self, appid: u32, action: GameAction) {
        if !self.offered(appid).iter().flatten().any(|a| *a == action) {
            self.push_error(t!("game_action.unavailable", action = action.label()));
            return;
        }
        let opened = match action.uri(appid) {
            Some(uri) => super::action::open(uri),
            None => match self.install_folder(appid) {
                Some(folder) => super::action::open_folder(&folder),
                None => {
                    self.push_error(t!("game_action.no_folder"));
                    return;
                }
            },
        };
        if let Err(e) = opened {
            self.push_error(t!(
                "game_action.not_done",
                action = action.label(),
                error = e
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::app;
    use super::*;
    use crate::fetch::parse::WishlistItem;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::CollectionChoice;
    use crate::state::Source;
    use crate::steam::appinfo::AppMeta;
    use GameAction::*;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn each_action_has_its_steam_address() {
        let want = [
            (Play, "steam://rungameid/620"),
            (Install, "steam://install/620"),
            (Library, "steam://nav/games/details/620"),
            (Properties, "steam://gameproperties/620"),
            (Verify, "steam://validate/620"),
            (Uninstall, "steam://uninstall/620"),
            (Achievements, "steam://url/SteamIDAchievementsPage/620"),
            (News, "steam://url/GameHubNews/620"),
            (CommunityHub, "steam://url/GameHub/620"),
            (Discussions, "steam://url/GameHubDiscussions/620"),
            (Guides, "steam://url/GameHubGuides/620"),
            (Workshop, "steam://url/SteamWorkshopPage/620"),
            (
                Screenshots,
                "steam://openurl/https://steamcommunity.com/app/620/screenshots/",
            ),
        ];
        for (action, uri) in want {
            assert_eq!(action.uri(620).as_deref(), Some(uri), "{action:?}");
        }
        assert_eq!(OpenFolder.uri(620), None);
    }

    #[test]
    fn the_front_end_sends_each_action_by_its_snake_case_name() {
        for (name, action) in [
            ("play", Play),
            ("open_folder", OpenFolder),
            ("community_hub", CommunityHub),
        ] {
            let parsed: GameAction = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert_eq!(parsed, action);
            assert_eq!(serde_json::to_value(action).unwrap(), name);
        }
    }

    const PAGES: [GameAction; 5] = [News, CommunityHub, Discussions, Guides, Screenshots];

    fn facts(owned: bool, installed: Option<bool>) -> Facts {
        Facts {
            owned,
            installed,
            ..Facts::default()
        }
    }

    #[test]
    fn an_installed_game_plays_and_manages_its_files() {
        assert_eq!(
            offered(facts(true, Some(true))),
            [
                vec![Play, Library, Properties],
                vec![OpenFolder, Verify, Uninstall],
                PAGES.to_vec(),
            ]
        );
    }

    #[test]
    fn an_owned_game_not_installed_can_be_installed() {
        assert_eq!(
            offered(facts(true, Some(false))),
            [vec![Install, Library, Properties], PAGES.to_vec()]
        );
    }

    #[test]
    fn while_installs_are_unknown_neither_play_nor_install() {
        assert_eq!(
            offered(facts(true, None)),
            [vec![Library, Properties], PAGES.to_vec()]
        );
    }

    /// A game on the wishlist that is not owned has only its pages; even when a stray
    /// appmanifest says it is installed, nothing acts on the game itself.
    #[test]
    fn a_game_not_owned_has_only_its_pages() {
        for installed in [None, Some(false), Some(true)] {
            let f = Facts {
                achievements: true,
                ..facts(false, installed)
            };
            assert_eq!(offered(f), [PAGES.to_vec()], "{installed:?}");
        }
    }

    #[test]
    fn achievements_and_workshop_only_when_the_game_has_them() {
        let f = Facts {
            achievements: true,
            workshop: true,
            ..facts(true, Some(false))
        };
        assert_eq!(
            offered(f)[1],
            [
                Achievements,
                News,
                CommunityHub,
                Discussions,
                Guides,
                Workshop,
                Screenshots
            ]
        );
    }

    /// A fake Steam folder in a temporary place; removed when it leaves scope.
    struct TempSteam(PathBuf);
    impl TempSteam {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "buy-and-hold-game-actions-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            let apps = p.join("steamapps");
            std::fs::create_dir_all(&apps).unwrap();
            let path = p.display().to_string().replace('\\', "\\\\");
            std::fs::write(
                apps.join("libraryfolders.vdf"),
                format!("\"libraryfolders\" {{ \"0\" {{ \"path\" \"{path}\" }} }}"),
            )
            .unwrap();
            for id in [1, 2] {
                std::fs::write(
                    apps.join(format!("appmanifest_{id}.acf")),
                    format!("\"AppState\" {{ \"appid\" \"{id}\" \"StateFlags\" \"4\" \"installdir\" \"Game {id}\" }}"),
                )
                .unwrap();
            }
            // Only game 1's folder is there.
            std::fs::create_dir_all(apps.join("common").join("Game 1")).unwrap();
            Self(p)
        }
    }
    impl Drop for TempSteam {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn actions(app: &App, appid: u32) -> Vec<GameAction> {
        app.game_actions(appid)
            .into_iter()
            .flatten()
            .map(|i| i.action)
            .collect()
    }

    /// Collection uc-a = [1, 2], both installed; only game 1's folder exists.
    #[test]
    fn the_folder_is_offered_for_an_installed_game_and_looked_up_when_opened() {
        with_lang(Lang::En, || {
            let steam = TempSteam::new("folder");
            let (mut app, _jobs, _ev) = app();
            app.thumb_dirs.steam_root = Some(steam.0.clone());
            app.installed = Source::Ready(HashSet::from([1, 2]));
            app.rebuild_all(false);
            // Offered from the installed list alone, without reading the Steam files.
            assert!(actions(&app, 1).contains(&OpenFolder));
            assert!(actions(&app, 2).contains(&OpenFolder));
            assert_eq!(
                app.install_folder(1),
                Some(steam.0.join("steamapps").join("common").join("Game 1"))
            );
            assert_eq!(app.install_folder(2), None);
            // Opening game 2's missing folder says so, and creates nothing.
            app.act(super::super::action::Action::Game {
                id: 2,
                action: OpenFolder,
            });
            assert_eq!(
                app.errors.lines(),
                ["The install folder of this game was not found"]
            );
            assert!(!steam.0.join("steamapps/common/Game 2").exists());
            // A game not installed has none.
            app.installed = Source::Ready(HashSet::from([2]));
            assert!(!actions(&app, 1).contains(&OpenFolder));
        });
    }

    #[test]
    fn the_app_decides_from_installs_ownership_and_appinfo() {
        let (mut app, _jobs, _ev) = app();
        app.installed = Source::Ready(HashSet::from([1]));
        let meta = AppMeta {
            categories: vec![ACHIEVEMENTS_CATEGORY, WORKSHOP_CATEGORY],
            ..AppMeta::default()
        };
        app.app_meta = Source::Ready(HashMap::from([(2, meta)]));
        app.wishlist = Source::Ready(
            [2, 7]
                .map(|appid| WishlistItem {
                    appid,
                    priority: None,
                    date_added: None,
                })
                .to_vec(),
        );
        app.rebuild_all(false);
        // No Steam folder: the folder of installed game 1 is still offered; opening it would say
        // it is missing.
        assert_eq!(
            actions(&app, 1),
            [
                Play,
                Library,
                Properties,
                OpenFolder,
                Verify,
                Uninstall,
                News,
                CommunityHub,
                Discussions,
                Guides,
                Screenshots
            ]
        );
        assert_eq!(
            actions(&app, 2),
            [
                Install,
                Library,
                Properties,
                Achievements,
                News,
                CommunityHub,
                Discussions,
                Guides,
                Workshop,
                Screenshots
            ]
        );
        // Game 7 is only on the wishlist; outside the wishlist it is not in the list at all.
        assert!(actions(&app, 7).is_empty());
        app.settings.collection = CollectionChoice::Wishlist;
        app.rebuild_all(false);
        assert_eq!(actions(&app, 7), PAGES);
        assert_eq!(actions(&app, 2)[0], Install, "owned, on the wishlist too");
    }

    #[test]
    fn items_carry_their_labels_in_groups() {
        with_lang(Lang::En, || {
            let (mut app, _jobs, _ev) = app();
            app.installed = Source::Ready(HashSet::new());
            app.rebuild_all(false);
            let groups = serde_json::to_value(app.game_actions(1)).unwrap();
            assert_eq!(
                groups[0][0],
                serde_json::json!({"action": "install", "label": "Install"})
            );
            assert_eq!(groups.as_array().unwrap().len(), 2);
        });
    }

    /// Nothing is opened (see action::OPENER): the error says what was tried, or why not.
    #[test]
    fn running_an_action_hands_it_over_only_when_the_game_has_it() {
        with_lang(Lang::En, || {
            let steam = TempSteam::new("run");
            let (mut app, _jobs, _ev) = app();
            app.thumb_dirs.steam_root = Some(steam.0.clone());
            app.installed = Source::Ready(HashSet::from([1]));
            app.rebuild_all(false);
            let mut errors = |id, action| {
                app.errors = Default::default();
                app.act(super::super::action::Action::Game { id, action });
                app.errors.lines()
            };
            let tried = |e: &[String], what: &str| {
                assert_eq!(e.len(), 1, "{e:?}");
                assert!(
                    e[0].starts_with(&format!("Could not do \"{what}\": ")),
                    "{e:?}"
                );
            };
            tried(&errors(1, Play), "Play");
            tried(&errors(1, OpenFolder), "Open install folder");
            tried(&errors(2, Install), "Install");
            for (id, action) in [(2, Play), (2, Uninstall), (1, Install), (9, News)] {
                let e = errors(id, action);
                assert_eq!(e.len(), 1, "{e:?}");
                assert!(
                    e[0].contains("is not available for this game"),
                    "{id} {action:?}: {e:?}"
                );
            }
        });
    }
}
