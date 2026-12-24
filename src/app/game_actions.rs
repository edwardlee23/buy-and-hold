//! Steam's own actions for one game (play, install, uninstall, verify, back up, its pages in
//! Steam), opening its install folder, and a desktop shortcut to it. Except for that shortcut (see
//! shortcut.rs) the app changes nothing itself: each action is a steam:// address handed to Steam,
//! which asks first where it has a question of its own, or a folder opened in Explorer. Nothing
//! that changes the Steam library (collections, hiding, favourites) is here.

use serde::{Deserialize, Serialize};

use super::App;
use super::handoff::{Asked, Task};
use super::shortcut::Shortcut;
use crate::system::HAS_SHORTCUTS;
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
    /// A shortcut on the desktop that starts the game.
    DesktopShortcut,
    /// The install folder in Explorer.
    OpenFolder,
    Verify,
    /// Steam asks for the folder to back up to.
    BackUp,
    Uninstall,
    Achievements,
    News,
    CommunityHub,
    Discussions,
    Guides,
    Reviews,
    Workshop,
    Screenshots,
    Dlc,
    PointsShop,
    Support,
}

/// Store category ids in appinfo (common/category).
const ACHIEVEMENTS_CATEGORY: u32 = 22;
const TRADING_CARDS_CATEGORY: u32 = 29;
const WORKSHOP_CATEGORY: u32 = 30;

impl GameAction {
    /// The address Steam is given; None for the folder and the shortcut, which are not Steam
    /// addresses. Steam's own client names the steam://url pages (its URL list in steamui) and
    /// opens them in its own window; the others have no such name with an appid, so they go
    /// through steam://openurl.
    pub(super) fn uri(self, appid: u32) -> Option<String> {
        Some(match self {
            Self::Play => format!("steam://rungameid/{appid}"),
            Self::Install => format!("steam://install/{appid}"),
            Self::Library => format!("steam://nav/games/details/{appid}"),
            Self::Properties => format!("steam://gameproperties/{appid}"),
            Self::OpenFolder | Self::DesktopShortcut => return None,
            Self::Verify => format!("steam://validate/{appid}"),
            Self::BackUp => format!("steam://backup/{appid}"),
            Self::Uninstall => format!("steam://uninstall/{appid}"),
            Self::Achievements => format!("steam://url/SteamIDAchievementsPage/{appid}"),
            Self::News => format!("steam://url/GameHubNews/{appid}"),
            Self::CommunityHub => format!("steam://url/GameHub/{appid}"),
            Self::Discussions => format!("steam://url/GameHubDiscussions/{appid}"),
            Self::Guides => format!("steam://url/GameHubGuides/{appid}"),
            Self::Reviews => format!("steam://url/GameHubReviews/{appid}"),
            Self::Workshop => format!("steam://url/SteamWorkshopPage/{appid}"),
            Self::Screenshots => {
                format!("steam://openurl/https://steamcommunity.com/app/{appid}/screenshots/")
            }
            Self::Dlc => format!("steam://openurl/https://store.steampowered.com/dlc/{appid}/"),
            Self::PointsShop => {
                format!("steam://openurl/https://store.steampowered.com/points/shop/app/{appid}")
            }
            Self::Support => format!("steam://url/HelpAppPage/{appid}"),
        })
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::Play => t!("game_action.play"),
            Self::Install => t!("game_action.install"),
            Self::Library => t!("game_action.library"),
            Self::Properties => t!("game_action.properties"),
            Self::DesktopShortcut => t!("game_action.desktop_shortcut"),
            Self::OpenFolder => t!("game_action.open_folder"),
            Self::Verify => t!("game_action.verify"),
            Self::BackUp => t!("game_action.back_up"),
            Self::Uninstall => t!("game_action.uninstall"),
            Self::Achievements => t!("game_action.achievements"),
            Self::News => t!("game_action.news"),
            Self::CommunityHub => t!("game_action.community_hub"),
            Self::Discussions => t!("game_action.discussions"),
            Self::Guides => t!("game_action.guides"),
            Self::Reviews => t!("game_action.reviews"),
            Self::Workshop => t!("game_action.workshop"),
            Self::Screenshots => t!("game_action.screenshots"),
            Self::Dlc => t!("game_action.dlc"),
            Self::PointsShop => t!("game_action.points_shop"),
            Self::Support => t!("game_action.support"),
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
    /// Its trading cards, which Steam itself goes by to link a game's Points Shop page; None
    /// while appinfo does not have the game.
    trading_cards: Option<bool>,
    /// This system has desktop shortcuts (macOS does not).
    shortcuts: bool,
}

/// The actions in menu groups: the game itself, the installed files, its community pages, its
/// store and support pages. Whether a game has DLC is not known, so that is always there. Empty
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
        (DesktopShortcut, installed && f.shortcuts),
    ];
    let files = [
        // From what the loader knows: the folder itself is looked up only when it is opened.
        (OpenFolder, installed),
        (Verify, installed),
        (BackUp, installed),
        (Uninstall, installed),
    ];
    let community = [
        (Achievements, f.owned && f.achievements),
        (News, true),
        (CommunityHub, true),
        (Discussions, true),
        (Guides, true),
        (Reviews, true),
        (Workshop, f.workshop),
        (Screenshots, true),
    ];
    let store = [
        (Dlc, true),
        (PointsShop, f.trading_cards != Some(false)),
        // Support helps with the games on the account.
        (Support, f.owned),
    ];
    [&app[..], &files, &community, &store]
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
            trading_cards: meta.map(|_| has(TRADING_CARDS_CATEGORY)),
            shortcuts: HAS_SHORTCUTS,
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

    /// The shortcut for the desktop. Its icon is the one Steam keeps for the game, which may not
    /// be there.
    fn shortcut(&self, appid: u32, url: String) -> Shortcut {
        let row = self.rows.iter().find(|r| r.appid == appid);
        let meta = self.app_meta.value().and_then(|m| m.get(&appid));
        let icon = meta
            .and_then(|m| m.client_icon.as_deref())
            .zip(self.thumb_dirs.steam_root.as_deref())
            .map(|(icon, root)| root.join("steam").join("games").join(format!("{icon}.ico")));
        Shortcut {
            appid,
            url,
            name: row.map(|r| r.name.clone()).unwrap_or_default(),
            icon,
        }
    }

    /// Leaves the action to be handed to Steam, the folder to be opened or the shortcut to be
    /// written (see handoff.rs). One the game no longer has (it was installed or removed since the
    /// menu was shown) is not done, and the error bar says so.
    pub(super) fn run_game_action(&mut self, appid: u32, action: GameAction) {
        if !self.offered(appid).iter().flatten().any(|a| *a == action) {
            self.push_error(t!("game_action.unavailable", action = action.label()));
            return;
        }
        let task = match (action, action.uri(appid)) {
            (_, Some(uri)) => Task::Open(uri),
            (GameAction::DesktopShortcut, None) => {
                let play = GameAction::Play.uri(appid).unwrap_or_default();
                Task::Shortcut {
                    shortcut: self.shortcut(appid, play),
                    steam_root: self.thumb_dirs.steam_root.clone(),
                }
            }
            (_, None) => Task::InstallFolder {
                steam_root: self.thumb_dirs.steam_root.clone(),
                appid,
            },
        };
        self.hand_over(Asked::Game(action), task);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_app::app;
    use super::*;
    use crate::app::action::Action;
    use crate::app::shortcut::tests::{FAKE_DESKTOP, TempFolder};
    use crate::fetch::parse::WishlistItem;
    use crate::i18n::{Lang, with_lang};
    use crate::settings::CollectionChoice;
    use crate::state::Source;
    use crate::steam::appinfo::AppMeta;
    use crate::system::{SHORTCUT_EXTENSION, shortcut_text};
    use GameAction::*;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    #[test]
    fn each_action_has_its_steam_address() {
        let want = [
            (Play, "steam://rungameid/620"),
            (Install, "steam://install/620"),
            (Library, "steam://nav/games/details/620"),
            (Properties, "steam://gameproperties/620"),
            (Verify, "steam://validate/620"),
            (BackUp, "steam://backup/620"),
            (Uninstall, "steam://uninstall/620"),
            (Achievements, "steam://url/SteamIDAchievementsPage/620"),
            (News, "steam://url/GameHubNews/620"),
            (CommunityHub, "steam://url/GameHub/620"),
            (Discussions, "steam://url/GameHubDiscussions/620"),
            (Guides, "steam://url/GameHubGuides/620"),
            (Reviews, "steam://url/GameHubReviews/620"),
            (Workshop, "steam://url/SteamWorkshopPage/620"),
            (
                Screenshots,
                "steam://openurl/https://steamcommunity.com/app/620/screenshots/",
            ),
            (
                Dlc,
                "steam://openurl/https://store.steampowered.com/dlc/620/",
            ),
            (
                PointsShop,
                "steam://openurl/https://store.steampowered.com/points/shop/app/620",
            ),
            (Support, "steam://url/HelpAppPage/620"),
        ];
        for (action, uri) in want {
            assert_eq!(action.uri(620).as_deref(), Some(uri), "{action:?}");
        }
        assert_eq!(OpenFolder.uri(620), None);
        assert_eq!(DesktopShortcut.uri(620), None);
    }

    #[test]
    fn the_front_end_sends_each_action_by_its_snake_case_name() {
        for (name, action) in [
            ("play", Play),
            ("open_folder", OpenFolder),
            ("community_hub", CommunityHub),
            ("desktop_shortcut", DesktopShortcut),
            ("back_up", BackUp),
            ("points_shop", PointsShop),
        ] {
            let parsed: GameAction = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert_eq!(parsed, action);
            assert_eq!(serde_json::to_value(action).unwrap(), name);
        }
    }

    const PAGES: [GameAction; 6] = [
        News,
        CommunityHub,
        Discussions,
        Guides,
        Reviews,
        Screenshots,
    ];
    const STORE: [GameAction; 3] = [Dlc, PointsShop, Support];

    fn facts(owned: bool, installed: Option<bool>) -> Facts {
        Facts {
            owned,
            installed,
            shortcuts: true,
            ..Facts::default()
        }
    }

    #[test]
    fn an_installed_game_plays_and_manages_its_files() {
        assert_eq!(
            offered(facts(true, Some(true))),
            [
                vec![Play, Library, Properties, DesktopShortcut],
                vec![OpenFolder, Verify, BackUp, Uninstall],
                PAGES.to_vec(),
                STORE.to_vec(),
            ]
        );
    }

    #[test]
    fn a_shortcut_is_offered_only_where_the_system_has_them() {
        let without = Facts {
            shortcuts: false,
            ..facts(true, Some(true))
        };
        let all = offered(without);
        assert_eq!(all[0], [Play, Library, Properties]);
        assert_eq!(all[1..], offered(facts(true, Some(true)))[1..]);
    }

    #[test]
    fn an_owned_game_not_installed_can_be_installed() {
        assert_eq!(
            offered(facts(true, Some(false))),
            [
                vec![Install, Library, Properties],
                PAGES.to_vec(),
                STORE.to_vec()
            ]
        );
    }

    #[test]
    fn while_installs_are_unknown_neither_play_nor_install() {
        assert_eq!(
            offered(facts(true, None)),
            [vec![Library, Properties], PAGES.to_vec(), STORE.to_vec()]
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
            assert_eq!(
                offered(f),
                [PAGES.to_vec(), vec![Dlc, PointsShop]],
                "{installed:?}"
            );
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
                Reviews,
                Workshop,
                Screenshots
            ]
        );
    }

    /// As in Steam; a game appinfo does not have may have items.
    #[test]
    fn the_points_shop_is_left_out_only_without_trading_cards() {
        for (trading_cards, offers) in [(None, true), (Some(true), true), (Some(false), false)] {
            let f = Facts {
                trading_cards,
                ..facts(true, None)
            };
            let all = offered(f).concat();
            assert_eq!(all.contains(&PointsShop), offers, "{trading_cards:?}");
        }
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
            // Opening game 1's folder is tried (see action::explore's test).
            app.act_through(Action::Game {
                id: 1,
                action: OpenFolder,
            });
            let shown = app.errors.lines();
            assert_eq!(shown.len(), 1, "{shown:?}");
            // Windows' own text follows, in its language.
            assert!(
                shown[0].starts_with("Could not do \"Open install folder\": "),
                "{shown:?}"
            );
            app.errors = Default::default();
            // Opening game 2's missing folder says so, and creates nothing.
            app.act_through(Action::Game {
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
        let mut want = vec![
            Play,
            Library,
            Properties,
            DesktopShortcut,
            OpenFolder,
            Verify,
            BackUp,
            Uninstall,
            News,
            CommunityHub,
            Discussions,
            Guides,
            Reviews,
            Screenshots,
            Dlc,
            PointsShop,
            Support,
        ];
        want.retain(|action| HAS_SHORTCUTS || *action != DesktopShortcut);
        assert_eq!(actions(&app, 1), want);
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
                Reviews,
                Workshop,
                Screenshots,
                Dlc,
                Support
            ],
            "no trading cards"
        );
        // Game 7 is only on the wishlist; outside the wishlist it is not in the list at all.
        assert!(actions(&app, 7).is_empty());
        app.settings.collection = CollectionChoice::Wishlist;
        app.rebuild_all(false);
        assert_eq!(actions(&app, 7), [&PAGES[..], &[Dlc, PointsShop]].concat());
        let mut cards = app.app_meta.value().unwrap().clone();
        cards.get_mut(&2).unwrap().categories = vec![TRADING_CARDS_CATEGORY];
        app.app_meta = Source::Ready(cards);
        assert!(actions(&app, 2).contains(&PointsShop));
        assert_eq!(actions(&app, 2)[0], Install, "owned, on the wishlist too");
    }

    /// Written to a temporary folder in place of the desktop.
    #[test]
    fn the_shortcut_is_written_after_the_action_and_the_notice_says_where() {
        if !HAS_SHORTCUTS {
            return;
        }
        with_lang(Lang::En, || {
            let steam = TempSteam::new("shortcut");
            let icons = steam.0.join("steam").join("games");
            std::fs::create_dir_all(&icons).unwrap();
            std::fs::write(icons.join("00aa.ico"), "x").unwrap();
            let (mut app, _jobs, _ev) = app();
            app.thumb_dirs.steam_root = Some(steam.0.clone());
            app.installed = Source::Ready(HashSet::from([1]));
            let meta = AppMeta {
                client_icon: Some("00aa".into()),
                ..AppMeta::default()
            };
            app.app_meta = Source::Ready(HashMap::from([(1, meta)]));
            app.rebuild_all(false);
            app.rows.iter_mut().find(|r| r.appid == 1).unwrap().name = "Sample: 1".into();
            let action = || Action::Game {
                id: 1,
                action: DesktopShortcut,
            };
            app.act_through(action());
            assert_eq!(app.errors.lines(), ["The desktop folder was not found"]);
            app.errors = Default::default();

            let desktop = TempFolder::new("action");
            FAKE_DESKTOP.set(Some(desktop.0.clone()));
            // The action alone writes nothing: the shell runs the rest without the App lock.
            app.act(action());
            assert!(desktop.files().is_empty());
            let outcome = app.take_handoff().unwrap().run();
            assert!(app.take_handoff().is_none());
            let _ = app.take_changes();
            app.handed_over(outcome);
            FAKE_DESKTOP.set(None);
            assert_eq!(app.take_changes(), Some(false), "the front end is told");
            assert!(app.errors.lines().is_empty());
            let path = desktop.0.join(format!("Sample 1.{SHORTCUT_EXTENSION}"));
            let text = std::fs::read_to_string(&path).unwrap();
            #[cfg(windows)]
            {
                assert!(text.contains("\r\nURL=steam://rungameid/1\r\n"), "{text}");
                assert!(text.contains("\\steam\\games\\00aa.ico\r\n"), "{text}");
            }
            let icon = icons.join("00aa.ico");
            let want = shortcut_text("Sample: 1", "steam://rungameid/1", Some(&icon));
            assert_eq!(text, want);
            let notice = |app: &App| serde_json::to_value(app.ui()).unwrap()["notice"].clone();
            assert_eq!(
                notice(&app),
                format!("Desktop shortcut created: {}", path.display())
            );
            app.act(Action::DismissNotice);
            assert_eq!(notice(&app), serde_json::Value::Null);
        });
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
            assert_eq!(groups.as_array().unwrap().len(), 3);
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
                app.act_through(Action::Game { id, action });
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
            tried(&errors(1, BackUp), "Back up game files");
            for (id, action) in [
                (2, Play),
                (2, Uninstall),
                (2, DesktopShortcut),
                (1, Install),
                (9, News),
            ] {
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
