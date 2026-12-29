//! bnh run in-process on an invented Steam folder and app data: options, output formats, exit
//! codes and the backup. They are unit tests so that the mutation tests (--lib) run them;
//! tests/cli.rs runs bnh.exe itself.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::app::App;
use crate::cache::{Cache, Source};
use crate::env::{Access, AppEnv, EnvProblem};
use crate::history::History;
use crate::i18n::{Lang, LangChoice, set_lang};
use crate::model::{Filter, Price, SortField, SortKey};
use crate::notes::{NoteChange, NoteStatus, NotesStore};
use crate::queue::QueueChange;
use crate::region::Region;
use crate::score::Weights;
use crate::secrets::KeyStore;
use crate::settings::{CollectionChoice, Settings, View, load_settings, save_settings};
use crate::steam::achievements::stats_dir;
use crate::steam::collections::collections_path;
use crate::steam::localconfig::localconfig_path;
use crate::steam::paths::SteamError;
use crate::userdb::is_leftover;
use serde_json::{Value, json};
use unicode_width::UnicodeWidthChar;

/// The language is shared by the whole process, so these tests run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Account 2 of tests/fixtures/loginusers.vdf, the most recent one.
const ACCOUNT: u32 = 2;
const NOW: i64 = 1_800_000_000;

/// A key store that has a key and refuses every change.
struct Keys(Option<&'static str>);

impl KeyStore for Keys {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(self.0.map(str::to_owned))
    }
    fn set(&self, _: &str) -> Result<(), String> {
        Err("read-only".into())
    }
    fn delete(&self) -> Result<(), String> {
        Err("read-only".into())
    }
}

/// A Secret Service that cannot be read: still locked, or not there at all. Without waits, a store
/// that answers at once, as on Windows.
struct NoSecretService {
    missing: bool,
    waits: bool,
}

impl KeyStore for NoSecretService {
    fn get(&self) -> Result<Option<String>, String> {
        Err("no answer".into())
    }
    fn set(&self, _: &str) -> Result<(), String> {
        Err("read-only".into())
    }
    fn delete(&self) -> Result<(), String> {
        Err("read-only".into())
    }
    fn may_wait(&self) -> bool {
        self.waits
    }
    fn is_missing(&self) -> bool {
        self.missing
    }
}

/// A computer: Steam in root/steam, the app's folder in root/app; removed at the end.
struct Pc {
    root: PathBuf,
    key: Option<&'static str>,
    /// The key store is there, but does not answer.
    locked: bool,
    _one: MutexGuard<'static, ()>,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// What with_unread damages.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unread {
    Cache,
    Notes,
    Records,
    Playtime,
    AppInfo,
    Installed,
    Achievements,
}

struct Run {
    code: u8,
    out: String,
    err: String,
}

impl Run {
    fn json(&self) -> Value {
        assert_eq!(self.code, 0, "{}", self.err);
        serde_json::from_str(&self.out).unwrap()
    }

    fn ids(&self) -> Vec<u64> {
        let games = self.json()["games"].as_array().unwrap().clone();
        games.iter().map(|g| g["appid"].as_u64().unwrap()).collect()
    }
}

/// One store item in the shape GetItems gives it.
fn store_item(appid: u32, name: &str, tags: &[u32], positive: u32, released: i64) -> String {
    json!({
        "item_type": 0, "id": appid, "success": 1, "visible": true, "name": name,
        "appid": appid, "type": 0, "tagids": tags,
        "reviews": {"summary_filtered": {
            "review_count": 200, "percent_positive": positive, "review_score": 8,
            "review_score_label": "Very Positive"}},
        "release": {"steam_release_date": released},
    })
    .to_string()
}

fn tag_list(names: [&str; 2]) -> String {
    json!({"response": {"tags": [
        {"tagid": 19, "name": names[0]}, {"tagid": 492, "name": names[1]}]}})
    .to_string()
}

const COLLECTIONS: &str = r#"[
 ["user-collections.hidden", {"key": "user-collections.hidden", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"hidden\",\"name\":\"hidden\",\"added\":[60,80],\"removed\":[]}"}],
 ["user-collections.uc-a", {"key": "user-collections.uc-a", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-a\",\"name\":\"Action Pack\",\"added\":[10,20,30,40,60],\"removed\":[]}"}],
 ["user-collections.uc-b", {"key": "user-collections.uc-b", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-b\",\"name\":\"Dup\",\"added\":[10],\"removed\":[]}"}],
 ["user-collections.uc-c", {"key": "user-collections.uc-c", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-c\",\"name\":\"dup\",\"added\":[20],\"removed\":[]}"}],
 ["user-collections.uc-odd", {"key": "user-collections.uc-odd", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-odd\",\"name\":\"Odd\",\"added\":[],\"removed\":[],\"filterSpec\":{\"nFormatVersion\":2}}"}],
 ["user-collections.uc-tag", {"key": "user-collections.uc-tag", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-tag\",\"name\":\"Tagged\",\"added\":[],\"removed\":[],\"filterSpec\":{\"nFormatVersion\":2,\"filterGroups\":[{\"rgOptions\":[],\"bAcceptUnion\":true},{\"rgOptions\":[],\"bAcceptUnion\":false},{\"rgOptions\":[],\"bAcceptUnion\":false},{\"rgOptions\":[],\"bAcceptUnion\":false},{\"rgOptions\":[19],\"bAcceptUnion\":false}]}}"}],
 ["user-collections.uc-dyn", {"key": "user-collections.uc-dyn", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-dyn\",\"name\":\"Dyn\",\"added\":[],\"removed\":[],\"filterSpec\":{\"nFormatVersion\":2,\"filterGroups\":[{\"rgOptions\":[],\"bAcceptUnion\":true},{\"rgOptions\":[4],\"bAcceptUnion\":false}]}}"}]
]"#;

const LOCALCONFIG: &str = r#""UserLocalConfigStore"
{
	"Software"
	{
		"valve"
		{
			"Steam"
			{
				"apps"
				{
					"10" { "LastPlayed" "1700000200" "Playtime" "1200" }
					"20" { "Playtime" "0" }
					"30" { "LastPlayed" "1700000100" "Playtime" "5" }
					"40" { "Playtime" "0" }
				}
			}
		}
	}
}"#;

/// The kept list of owned games: 20 was played on another computer, and 50 is in no collection.
const OWNED: &str = r#"{"response":{"games":[
    {"appid":10,"playtime_forever":1200},
    {"appid":20,"playtime_forever":600,"rtime_last_played":1700000300},
    {"appid":50,"name":"Fifty","playtime_forever":7,"rtime_last_played":1700000300}]}}"#;

/// What Steam's Web API says of the achievements of a game: one of two is unlocked.
const FETCHED: &str = r#"{"playerstats":{"success":true,"achievements":[
    {"apiname":"A","achieved":1,"unlocktime":1700000000},
    {"apiname":"B","achieved":0,"unlocktime":0}]}}"#;

/// A name that is a formula, with a comma and quotes.
const FORMULA_NAME: &str = "=Sum, \"Q\"";
/// Three Chinese characters, two columns each.
const WIDE_NAME: &str = "\u{904a}\u{6232}\u{4e00}";

impl Pc {
    /// The app has been opened once with a key: the cache holds the store data, the tag names
    /// in five languages, the wishlist and its prices; settings and notes are saved.
    fn new(tag: &str) -> Pc {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("bnh-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let steam = root.join("steam");
        let fixture = |name: &str| std::fs::read(Path::new("tests/fixtures").join(name)).unwrap();
        for (path, content) in [
            (
                steam.join("config/loginusers.vdf"),
                fixture("loginusers.vdf"),
            ),
            (
                collections_path(&steam, ACCOUNT),
                COLLECTIONS.as_bytes().to_vec(),
            ),
            (
                localconfig_path(&steam, ACCOUNT),
                LOCALCONFIG.as_bytes().to_vec(),
            ),
            // Account 1 has a folder, but nothing in it.
            (steam.join("userdata/1/config/nothing"), Vec::new()),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let pc = Pc {
            root,
            key: Some("test-key"),
            locked: false,
            _one: one,
        };
        let mut app = App::new(pc.env_with(Access::Offline), Arc::new(|| {}));
        app.close();
        drop(app);
        pc.settings(|s| {
            s.account_id = Some(ACCOUNT);
            s.language = LangChoice::Fixed(Lang::En);
            s.region = Region::Tw;
            s.collection = CollectionChoice::AllCollections;
            s.sort = vec![key(SortField::Name, false)];
            s.filter = Default::default();
            s.views = vec![
                View {
                    name: "Played".into(),
                    collection: CollectionChoice::One("uc-a".into()),
                    sort: vec![key(SortField::Playtime, true)],
                    ..View::default()
                },
                View {
                    name: "Gone".into(),
                    collection: CollectionChoice::One("uc-deleted".into()),
                    ..View::default()
                },
            ];
            s.active_view = None;
        });
        let cache = pc.cache();
        for (appid, name, tags, positive, released) in [
            (10, "Alpha", &[19, 492][..], 95, 1_500_000_000),
            (20, "Beta", &[19][..], 70, 1_600_000_000),
            (30, FORMULA_NAME, &[492][..], 85, 1_400_000_000),
            (40, WIDE_NAME, &[19, 492][..], 60, 1_300_000_000),
            (60, "Hidden Game", &[19][..], 90, 1_200_000_000),
            (70, "Wished", &[19][..], 88, 1_100_000_000),
        ] {
            let body = store_item(appid, name, tags, positive, released);
            cache
                .put_ok(appid, Source::StoreItems(Lang::En), &body, NOW)
                .unwrap();
        }
        for (lang, names) in [
            (Lang::En, ["Action", "Indie"]),
            (Lang::ZhTw, ["\u{52d5}\u{4f5c}", "\u{7368}\u{7acb}"]),
            (
                Lang::Ja,
                [
                    "\u{30a2}\u{30af}\u{30b7}\u{30e7}\u{30f3}",
                    "\u{30a4}\u{30f3}\u{30c7}\u{30a3}\u{30fc}",
                ],
            ),
            (Lang::De, ["Aktion", "Unabhaengig"]),
            (Lang::Ko, ["\u{c561}\u{c158}", "\u{c778}\u{b514}"]),
        ] {
            cache
                .put_ok(0, Source::TagList(lang), &tag_list(names), NOW)
                .unwrap();
        }
        let wishlist =
            r#"{"response":{"items":[{"appid":70,"date_added":1700000000},{"appid":10}]}}"#;
        cache
            .put_ok(ACCOUNT, Source::Wishlist, wishlist, NOW)
            .unwrap();
        let price = r#"{"id":70,"success":1,"best_purchase_option":{"final_price_in_cents":"8000","original_price_in_cents":"26800","discount_pct":70}}"#;
        cache
            .put_ok(70, Source::Price(Region::Tw), price, NOW)
            .unwrap();
        let players = r#"{"response":{"player_count":4321,"result":1}}"#;
        let fetched = chrono::Utc::now().timestamp() - 7_200;
        cache.put_ok(20, Source::Players, players, fetched).unwrap();
        drop(cache);
        let mut notes = NotesStore::open(&pc.data().join("notes.sqlite")).unwrap();
        let change = NoteChange {
            status: Some(Some(NoteStatus::Playing)),
            rating: Some(Some(4)),
            text: Some(Some("line one, \"two\"".into())),
            add_tags: vec!["=short".into(), "Deck".into()],
            ..NoteChange::default()
        };
        notes.change(ACCOUNT, &[10], &change, NOW).unwrap();
        drop(notes);
        let (mut history, problems) =
            History::open(&pc.data().join("history.sqlite"), NOW, Arc::new(|| {}));
        assert!(problems.is_empty(), "{problems:?}");
        let price = |final_cents, discount_pct, at| Price {
            region: Region::Tw,
            original_cents: 26_800,
            final_cents,
            discount_pct,
            updated: Some(at),
        };
        history.record_prices([(70, price(26_800, 0, NOW - 86_400))], NOW - 86_400);
        history.record_prices([(70, price(8_000, 70, NOW))], NOW);
        history.close();
        // As at the start of a process; the app above and the tests before may have changed it.
        set_lang(Lang::En);
        pc
    }

    fn data(&self) -> PathBuf {
        self.root.join("app/data")
    }

    /// Gives accounts 1 and 2 these persona names.
    fn rename_accounts(&self, [one, two]: [&str; 2]) {
        let users = include_str!("../../tests/fixtures/loginusers.vdf")
            .replace("\u{6e2c}\u{8a66}\u{5e33}\u{865f}\u{4e00}", one)
            .replace("Persona Two", two);
        std::fs::write(self.root.join("steam/config/loginusers.vdf"), users).unwrap();
    }

    fn cache(&self) -> Cache {
        Cache::open(&self.data().join("cache.sqlite")).unwrap()
    }

    fn settings(&self, change: impl FnOnce(&mut Settings)) {
        let path = self.data().join("settings.json");
        let mut s = load_settings(&path);
        change(&mut s);
        save_settings(&path, &s).unwrap();
    }

    fn env_with(&self, access: Access) -> AppEnv {
        let locked = NoSecretService {
            missing: false,
            waits: true,
        };
        AppEnv {
            root: self.root.join("app"),
            steam_root: Some(self.root.join("steam")),
            key_store: match self.locked {
                true => Box::new(locked),
                false => Box::new(Keys(self.key)),
            },
            access,
        }
    }

    fn bnh(&self, args: &[&str]) -> Run {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = self.bnh_into(args, &mut out, &mut err);
        Run {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn bnh_into(&self, args: &[&str], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
        let args = std::iter::once("bnh")
            .chain(args.iter().copied())
            .map(OsString::from);
        super::run(args, self.env_with(Access::ReadOnly), out, err)
    }

    /// Runs check while this file cannot be read or understood.
    fn with_unread(&self, source: Unread, check: impl FnOnce()) {
        let steam = self.root.join("steam");
        let path = match source {
            Unread::Cache => self.data().join("cache.sqlite"),
            Unread::Notes => self.data().join("notes.sqlite"),
            Unread::Records => self.data().join("history.sqlite"),
            Unread::Playtime => localconfig_path(&steam, ACCOUNT),
            Unread::AppInfo => steam.join("appcache/appinfo.vdf"),
            Unread::Installed => steam.join("steamapps/libraryfolders.vdf"),
            // A file in place of the folder.
            Unread::Achievements => stats_dir(&steam),
        };
        let before = std::fs::read(&path).ok();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{{{ not a database, long enough to tell").unwrap();
        check();
        match before {
            Some(content) => std::fs::write(&path, content).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
    }

    /// Keeps this in the cache, as the app does with what it fetched.
    fn keep(&self, appid: u32, source: Source, body: &str) {
        self.cache().put_ok(appid, source, body, NOW).unwrap();
    }

    /// The rows the app itself shows, read-only, in its own order.
    fn app_ids(&self) -> Vec<u64> {
        let app = App::load_blocking(self.env_with(Access::ReadOnly))
            .ok()
            .unwrap();
        let rows = serde_json::to_value(app.table()).unwrap();
        let rows = rows.as_array().unwrap().clone();
        rows.iter().map(|r| r["id"].as_u64().unwrap()).collect()
    }
}

fn key(field: SortField, descending: bool) -> SortKey {
    SortKey { field, descending }
}

#[test]
fn without_options_the_list_is_what_the_app_shows() {
    let pc = Pc::new("same");
    pc.settings(|s| {
        s.sort = vec![key(SortField::Playtime, true), key(SortField::Name, false)];
        s.filter.min_rating = Some(65);
    });
    let run = pc.bnh(&["list", "--json"]);
    // The fake Steam folder has no appinfo data: the app's own error list says so, once.
    assert_eq!(run.err.lines().count(), 1, "{}", run.err);
    assert!(
        run.err
            .starts_with("Steam\u{2019}s appinfo data was not found"),
        "{}",
        run.err
    );
    let ids = run.ids();
    // 60 is hidden; 40 has too low a rating.
    assert_eq!(ids, [10, 30, 20]);
    assert_eq!(ids, pc.app_ids());
}

#[test]
fn options_replace_only_their_own_part() {
    let pc = Pc::new("layers");
    pc.settings(|s| s.filter.unplayed_only = true);
    let list = |args: &[&str]| {
        let mut all = vec!["list", "--json"];
        all.extend(args);
        pc.bnh(&all).ids()
    };
    assert_eq!(list(&[]), [20, 40], "unplayed, by name");
    // "=" sorts before letters, and Chinese after them.
    assert_eq!(list(&["--no-filter"]), [30, 10, 20, 40]);
    assert_eq!(
        list(&["--sort", "rating"]),
        [20, 40],
        "the whole sort is replaced"
    );
    assert_eq!(list(&["--sort", "rating:asc"]), [40, 20]);
    assert_eq!(
        list(&["--min-rating", "65"]),
        [20],
        "the unplayed filter stays"
    );
    // The view's own filter has nothing, so its played games come back.
    assert_eq!(list(&["--view", "played"]), [10, 30, 20, 40]);
    assert_eq!(list(&["--view", "Played", "--unplayed"]), [20, 40]);
    assert_eq!(
        list(&["--view", "Played", "--sort", "name"]),
        [30, 10, 20, 40]
    );
    assert_eq!(list(&["--collection", "uc-b", "--no-filter"]), [10]);
    assert_eq!(list(&["--no-filter", "--limit", "2"]), [30, 10]);
    let installed = pc.bnh(&["list", "--installed"]);
    assert_eq!(installed.code, 0, "{}", installed.err);
    assert!(
        installed.err.contains("“Installed” filter is not applied"),
        "{}",
        installed.err
    );
}

#[test]
fn tags_match_any_or_all_by_name_in_every_language() {
    let pc = Pc::new("tags");
    let list = |args: &[&str]| {
        let mut all = vec!["list", "--json", "--no-filter"];
        all.extend(args);
        pc.bnh(&all).ids()
    };
    assert_eq!(list(&["--tag", "Action"]), [10, 20, 40]);
    assert_eq!(
        list(&["--tag", "action", "--tag", "INDIE"]),
        [30, 10, 20, 40]
    );
    assert_eq!(
        list(&["--tag", "Action", "--tag", "Indie", "--all-tags"]),
        [10, 40]
    );
    for name in [
        "\u{7368}\u{7acb}",
        "\u{30a4}\u{30f3}\u{30c7}\u{30a3}\u{30fc}",
        "unabhaengig",
        "\u{c778}\u{b514}",
    ] {
        assert_eq!(list(&["--tag", name]), [30, 10, 40], "{name}");
    }
    let missing = pc.bnh(&["list", "--tag", "Action", "--tag", "Nope", "--tag", "Other"]);
    assert_eq!(missing.code, 1);
    assert_eq!(missing.out, "");
    assert!(
        missing.err.contains("No tag has this name: Nope, Other"),
        "{}",
        missing.err
    );
}

#[test]
fn what_is_not_found_fails_and_a_shared_name_needs_the_id() {
    let pc = Pc::new("missing");
    for (args, said) in [
        (
            &["list", "--view", "Nope"][..],
            "The view “Nope” was not found",
        ),
        (
            &["list", "--collection", "Nope"],
            "There is no collection “Nope”",
        ),
        (
            &["list", "--account", "nobody"],
            "There is no Steam account “nobody”",
        ),
        (
            &["show", "999999"],
            "Nothing is known about a game with the AppID 999999",
        ),
        (
            &["list", "--collection", "Dup"],
            "Several collections are called “Dup”. Use the collection ID instead: uc-b, uc-c",
        ),
    ] {
        let run = pc.bnh(args);
        assert_eq!(run.code, 1, "{args:?}");
        assert!(run.err.contains(said), "{args:?}: {}", run.err);
        assert_eq!(run.out, "");
    }
    assert_eq!(
        pc.bnh(&["list", "--json", "--collection", "action pack"])
            .ids(),
        [30, 10, 20, 40]
    );
    let other = pc.bnh(&["list", "--json", "--account", "76561197960265729"]);
    assert_eq!(
        other.ids(),
        Vec::<u64>::new(),
        "account 1 has no collections"
    );
    assert_eq!(
        pc.bnh(&["list", "--json", "--account", "2"]).ids(),
        [30, 10, 20, 40]
    );
}

#[test]
fn spaces_around_a_name_do_not_matter() {
    let pc = Pc::new("spaces");
    let spaced = COLLECTIONS.replace("Action Pack", " Action Pack ");
    std::fs::write(collections_path(&pc.root.join("steam"), ACCOUNT), spaced).unwrap();
    for name in [" Action Pack ", "Action Pack", "action pack ", "uc-a"] {
        let run = pc.bnh(&["list", "--json", "--collection", name]);
        assert_eq!(run.ids(), [30, 10, 20, 40], "{name:?}");
    }
    pc.rename_accounts(["One", " Persona Two "]);
    for name in [" Persona Two ", "Persona Two", "persona two "] {
        let run = pc.bnh(&["list", "--json", "--account", name]);
        assert_eq!(run.ids(), [30, 10, 20, 40], "{name:?}");
    }
}

#[test]
fn an_account_id_wins_over_a_name() {
    let pc = Pc::new("account-id");
    // Account 1 is called what identifies account 2, which has all the games.
    for id in ["2", "76561197960265730"] {
        pc.rename_accounts([id, "Persona Two"]);
        let run = pc.bnh(&["list", "--json", "--account", id]);
        assert_eq!(run.ids(), [30, 10, 20, 40], "{id}");
    }
    pc.rename_accounts(["Same", "same"]);
    let run = pc.bnh(&["list", "--account", "Same"]);
    assert_eq!(run.code, 1);
    let said = "Several accounts are called “Same”. Use the account ID instead: 1, 2";
    assert!(run.err.contains(said), "{}", run.err);
}

#[test]
fn wrong_usage_exits_with_2() {
    let pc = Pc::new("usage");
    for (args, said) in [
        (&[][..], "Name a command"),
        (&["lst"], "Unknown command: lst"),
        (&["list", "--colour"], "Unknown option: --colour"),
        (
            &["list", "--json", "--csv"],
            "--json and --csv cannot be used together",
        ),
        (
            &["list", "--collection", "uc-a", "--library"],
            "--collection and --library",
        ),
        (
            &["list", "--wishlist", "--library"],
            "--library and --wishlist",
        ),
        (&["list", "--view"], "--view needs a value"),
        (
            &["list", "--view", "a", "--view", "b"],
            "--view is given more than once",
        ),
        (
            &["list", "--sort", "colour"],
            "Not a valid value for --sort: colour",
        ),
        (
            &["list", "--sort", "name:up"],
            "Not a valid value for --sort: name:up",
        ),
        (
            &["list", "--sort", "name", "--sort", "name:desc"],
            "sorted by more than once",
        ),
        (&["list", "--min-rating", "101"], "--min-rating: 101"),
        (&["list", "--limit", "0"], "--limit: 0"),
        (&["list", "--unplayed=yes"], "--unplayed takes no value"),
        (&["list", "extra"], "Unexpected argument: extra"),
        (&["show"], "bnh show <appid>"),
        (&["show", "abc"], "Not an AppID: abc"),
        (&["show", "0"], "Not an AppID: 0"),
        (&["show", "10", "20"], "Unexpected argument: 20"),
        (&["stats", "--period", "week"], "--period: week"),
        (&["stats", "--period", "20266"], "--period: 20266"),
        (&["stats", "--period", "+202"], "--period: +202"),
        (&["export"], "bnh export --out <file>"),
        (
            &["accounts", "--sort", "name"],
            "--sort cannot be used with accounts",
        ),
        (
            &["export", "--out", "x.json", "--json"],
            "--json cannot be used with export",
        ),
        (&["list", "--lang", "fr"], "--lang: fr"),
    ] {
        let run = pc.bnh(args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.err);
        assert!(run.err.contains(said), "{args:?}: {}", run.err);
        assert!(run.err.contains("bnh --help"), "{args:?}");
    }
    let help = pc.bnh(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.out.contains("wishlist_added") && help.out.contains("Exit codes"));
    let help = pc.bnh(&["list", "-h", "--lang", "de"]);
    assert!(help.out.contains("Befehle"), "{}", help.out);
    let version = pc.bnh(&["--version"]);
    assert_eq!(version.out, format!("bnh {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn json_is_the_same_in_every_language() {
    let pc = Pc::new("json");
    let runs: Vec<Value> = Lang::ALL
        .into_iter()
        .map(|l| {
            pc.bnh(&["list", "--json", "--wishlist", "--lang", l.code()])
                .json()
        })
        .collect();
    // The tag names are Steam's, in the language asked for; every other value is the same,
    // but for the score, whose idle part grows with the clock between the runs.
    let without_tags = |run: &Value| {
        let mut run = run.clone();
        for g in run["games"].as_array_mut().unwrap() {
            let g = g.as_object_mut().unwrap();
            g.remove("tags");
            let score = g["score"].as_f64().unwrap();
            g.insert("score".into(), json!((score * 100.0).round() / 100.0));
        }
        run
    };
    for (lang, run) in Lang::ALL.into_iter().zip(&runs) {
        assert_eq!(without_tags(run), without_tags(&runs[0]), "{lang:?}");
    }
    assert_eq!(runs[1]["games"][1]["tags"], json!(["\u{52d5}\u{4f5c}"]));
    assert_eq!(runs[0]["schema"], 1);
    let wished = &runs[0]["games"][1];
    let fields: Vec<&str> = wished
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = vec![
        "appid",
        "name",
        "score",
        "tags",
        "rating_percent",
        "review_count",
        "players",
        "updated_at",
        "release_date",
        "released_at",
        "playtime_minutes",
        "recent_minutes",
        "last_played_at",
        "achievements_unlocked",
        "achievements_total",
        "status",
        "my_rating",
        "note",
        "price_cents",
        "original_price_cents",
        "discount_percent",
        "region",
        "recent_earlier",
        "my_tags",
        "target_price_cents",
        "finished_on",
        "queue",
    ];
    expected.sort_unstable();
    assert_eq!(fields, expected);
    assert_eq!(wished["players"], Value::Null);
    assert_eq!(wished["appid"], 70);
    assert_eq!(wished["price_cents"], 8000);
    assert_eq!(wished["original_price_cents"], 26800);
    assert_eq!(wished["discount_percent"], 70);
    assert_eq!(wished["region"], "TW");
    assert_eq!(wished["released_at"], 1_100_000_000);
    assert_eq!(wished["tags"], json!(["Action"]));
    let owned = &runs[0]["games"][0];
    assert_eq!(owned["appid"], 10);
    assert_eq!(owned["status"], "playing");
    assert_eq!(owned["my_rating"], 4);
    assert_eq!(owned["note"], "line one, \"two\"");
    assert_eq!(owned["my_tags"], json!(["=short", "Deck"]));
    assert_eq!(owned["playtime_minutes"], 1200);
    assert_eq!(owned["last_played_at"], 1_700_000_200);
    assert_eq!(
        owned["price_cents"],
        Value::Null,
        "an owned game has no price"
    );
    assert_eq!(owned["region"], Value::Null);
}

#[test]
fn csv_quotes_and_defuses_formulas() {
    let pc = Pc::new("csv");
    let run = pc.bnh(&["list", "--csv", "--no-filter", "--sort", "released:asc"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<&str> = run.out.split("\r\n").collect();
    assert_eq!(
        lines[0],
        "appid,name,score,tags,rating_percent,review_count,updated_at,release_date,released_at,\
         playtime_minutes,recent_minutes,last_played_at,achievements_unlocked,achievements_total,\
         status,my_rating,note,price_cents,original_price_cents,discount_percent,region,players,\
         recent_earlier,my_tags,target_price_cents,finished_on,queue"
    );
    assert!(lines[3].ends_with(",'=short;Deck,,,"), "{}", lines[3]);
    assert!(
        lines[1].starts_with(&format!("40,{WIDE_NAME},")),
        "{}",
        lines[1]
    );
    assert!(lines[1].contains(",Action;Indie,60,200,"), "{}", lines[1]);
    assert!(
        lines[2].starts_with("30,\"'=Sum, \"\"Q\"\"\","),
        "{}",
        lines[2]
    );
    assert!(
        lines[3].contains(",playing,4,\"line one, \"\"two\"\"\",,,,"),
        "{}",
        lines[3]
    );
    assert_eq!(lines.len(), 6, "four games and the last line end");
    assert_eq!(lines[5], "");
}

#[test]
fn table_columns_line_up_with_wide_characters() {
    let pc = Pc::new("table");
    let run = pc.bnh(&["list", "--no-filter", "--lang", "zh-TW"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    assert!(lines.iter().any(|l| l.contains(WIDE_NAME)), "{}", run.out);
    // The tag column starts at the same display column in the header and every row.
    let column_at = |line: &str, wanted: &str| -> usize {
        let at = line.find(wanted).unwrap();
        line[..at].chars().map(|c| c.width().unwrap_or(0)).sum()
    };
    let header_tags = crate::t!("column.tags");
    let start = column_at(lines[0], &header_tags);
    for line in &lines[1..5] {
        let tag = ["\u{52d5}\u{4f5c}", "\u{7368}\u{7acb}"]
            .into_iter()
            .filter_map(|t| line.find(t).map(|_| t))
            .min_by_key(|t| line.find(t))
            .unwrap();
        assert_eq!(column_at(line, tag), start, "{line}");
    }
}

/// A saved minimum hides everything once no count is recent: the list stays empty, and says why.
#[test]
fn a_minimum_without_recent_counts_is_explained() {
    let pc = Pc::new("min-players");
    pc.settings(|s| s.filter.min_players = Some(5));
    let note = "no count for these games within a day";
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.ids(), [20]);
    assert!(!run.err.contains(note), "{}", run.err);
    pc.cache().age_for_test(Source::Players, 86_400);
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!((run.code, run.ids()), (0, vec![]));
    assert!(run.err.contains(note), "{}", run.err);
    let run = pc.bnh(&["list", "--json", "--no-filter"]);
    assert_eq!(run.ids().len(), 4);
    assert!(!run.err.contains(note), "{}", run.err);
}

/// The filter by friends works from the libraries that the app kept, and a missing one is said,
/// without telling whose.
#[test]
fn games_of_friends_are_listed_from_the_cache() {
    let pc = Pc::new("friends");
    let friend = |id, games: &[u32]| {
        let library = crate::fetch::parse::library_to_keep(Some(games));
        pc.cache().put_friend_ok(id, &library, NOW).unwrap();
    };
    friend(222, &[10, 20]);
    friend(333, &[20, 30]);
    pc.settings(|s| {
        s.filter.clear_extra();
        s.filter.friends = vec![222];
        s.views.push(View {
            name: "Both".into(),
            filter: crate::model::Filter {
                friends: vec![222, 333],
                ..Default::default()
            },
            ..View::default()
        });
        s.views.push(View {
            name: "Unknown".into(),
            filter: crate::model::Filter {
                friends: vec![222, 444],
                ..Default::default()
            },
            ..View::default()
        });
    });
    let list = |args: &[&str]| {
        let run = pc.bnh(&[&["list", "--json"], args].concat());
        let mut ids = run.ids();
        ids.sort_unstable();
        (ids, run.err)
    };
    let missing = "has not kept the library of 1 chosen friend";
    let (ids, err) = list(&[]);
    assert_eq!(ids, [10, 20]);
    assert!(!err.contains("friend"), "{err}");
    let (ids, err) = list(&["--view", "Both"]);
    assert_eq!(ids, [20]);
    assert!(!err.contains("friend"), "{err}");
    let (ids, err) = list(&["--view", "Unknown"]);
    assert_eq!(ids, [10, 20]);
    assert!(err.contains(missing), "{err}");
    assert!(!err.contains("444"), "{err}");
    let (ids, err) = list(&["--no-filter"]);
    assert_eq!(ids.len(), 4);
    assert!(!err.contains("friend"), "{err}");
}

/// The same for the conditions on the last update, which none of these games has.
#[test]
fn conditions_without_known_updates_are_explained() {
    let pc = Pc::new("updates");
    let note = "the app knows none for these games";
    for set in [
        (|f| f.updated_within = Some(3)) as fn(&mut crate::model::Filter),
        |f| f.not_updated_for = Some(3),
    ] {
        pc.settings(|s| {
            s.filter.clear_extra();
            set(&mut s.filter);
        });
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!((run.code, run.ids()), (0, vec![]));
        assert!(run.err.contains(note), "{}", run.err);
        let run = pc.bnh(&["list", "--json", "--no-filter"]);
        assert_eq!(run.ids().len(), 4);
        assert!(!run.err.contains(note), "{}", run.err);
    }
}

/// The counts the app fetched: in every format, sortable, and a table column only when there are some.
#[test]
fn players_are_listed_when_the_app_has_fetched_some() {
    let pc = Pc::new("players");
    let run = pc.bnh(&["list", "--no-filter", "--sort", "players"]);
    let lines: Vec<&str> = run.out.lines().collect();
    assert!(lines[0].contains("Players now"), "{}", run.out);
    assert!(lines[1].starts_with("   20"), "{}", run.out);
    assert!(lines[1].contains("4,321"), "{}", run.out);
    // Numbers are on the right of the column.
    let end = |line: &str, text: &str| {
        let before = line.split_once(text).unwrap().0;
        before.chars().count() + text.len()
    };
    assert_eq!(end(lines[0], "Players now"), end(lines[1], "4,321"));
    let run = pc.bnh(&["list", "--json", "--no-filter", "--sort", "players"]);
    assert_eq!(run.json()["games"][0]["players"], 4321);
    let run = pc.bnh(&["list", "--csv", "--no-filter", "--sort", "players"]);
    assert!(run.out.contains("20,Beta,"), "{}", run.out);
    let line = run.out.lines().find(|l| l.starts_with("20,")).unwrap();
    assert!(
        line.contains(",4321,"),
        "after the older fields, so none of them moves: {line}"
    );
    let run = pc.bnh(&["list", "--wishlist", "--no-filter"]);
    assert!(run.out.contains("Wished"), "{}", run.out);
    assert!(!run.out.contains("Players now"), "{}", run.out);
}

#[test]
fn lists_that_were_not_kept_say_why() {
    let pc = Pc::new("kept");
    let library = pc.bnh(&["list", "--library"]);
    assert_eq!(library.code, 1);
    assert!(
        library.err.contains("has not kept a list of owned games"),
        "{}",
        library.err
    );
    let dynamic = pc.bnh(&["list", "--collection", "Dyn"]);
    assert_eq!(dynamic.code, 1);
    assert!(
        dynamic.err.contains("has not kept a list of owned games"),
        "{}",
        dynamic.err
    );
    for (args, said) in [
        (
            &["list", "--view", "Gone"][..],
            "The chosen collection no longer exists",
        ),
        (&["list", "--collection", "Odd"], "Unsupported conditions: "),
    ] {
        let run = pc.bnh(args);
        assert_eq!(run.code, 1, "{args:?}");
        assert!(run.err.contains(said), "{args:?}: {}", run.err);
    }
    let cache = pc.cache();
    let owned = r#"{"response":{"games":[{"appid":10},{"appid":20},{"appid":50},{"appid":60}]}}"#;
    cache.put_ok(0, Source::Owned(ACCOUNT), owned, NOW).unwrap();
    assert_eq!(
        pc.bnh(&["list", "--json", "--library", "--no-filter"])
            .ids(),
        [10, 20, 50]
    );
    // Never played: 20 and 50; 60 is hidden.
    assert_eq!(
        pc.bnh(&["list", "--json", "--collection", "Dyn", "--no-filter"])
            .ids(),
        [20, 50]
    );
    // Steam's appinfo data is not there: the collection cannot be worked out, and says why.
    let tagged = pc.bnh(&["list", "--collection", "Tagged"]);
    assert_eq!(tagged.code, 1);
    assert!(
        tagged.err.contains("worked out from Steam’s appinfo data"),
        "{}",
        tagged.err
    );
    let private = include_str!("../../tests/fixtures/api/owned_private.json");
    cache
        .put_ok(0, Source::Owned(ACCOUNT), private, NOW)
        .unwrap();
    let library = pc.bnh(&["list", "--library"]);
    assert_eq!(library.code, 1);
    assert!(library.err.contains("not public"), "{}", library.err);
    cache.remove(ACCOUNT, Source::Wishlist).unwrap();
    let wishlist = pc.bnh(&["list", "--wishlist"]);
    assert_eq!(wishlist.code, 1);
    assert!(
        wishlist.err.contains("has not kept the wishlist"),
        "{}",
        wishlist.err
    );
    // The app keeps Steam's empty answer when the wishlist turns private.
    cache
        .put_ok(ACCOUNT, Source::Wishlist, r#"{"response":{}}"#, NOW)
        .unwrap();
    let wishlist = pc.bnh(&["list", "--wishlist"]);
    assert_eq!(wishlist.code, 1);
    assert!(
        wishlist.err.contains("The wishlist is empty, or"),
        "{}",
        wishlist.err
    );
    drop(cache);
    let mut keyless = pc;
    keyless.key = None;
    let library = keyless.bnh(&["list", "--library"]);
    assert_eq!(library.code, 1);
    assert!(library.err.contains("needs an API key"), "{}", library.err);
}

/// A list the account cannot show falls back to all collections, as in the app; a script must be
/// told. A list asked for by an option has nothing to say.
#[test]
fn a_saved_list_the_account_cannot_show_is_said_to_be_replaced() {
    let mut pc = Pc::new("replaced");
    let other = r#"[
 ["user-collections.uc-x", {"key": "user-collections.uc-x", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-x\",\"name\":\"Other\",\"added\":[20],\"removed\":[]}"}],
 ["user-collections.uc-y", {"key": "user-collections.uc-y", "timestamp": 1, "version": "1",
   "value": "{\"id\":\"uc-y\",\"name\":\"More\",\"added\":[40],\"removed\":[]}"}]
]"#;
    let path = collections_path(&pc.root.join("steam"), 1);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, other).unwrap();
    let saved = |pc: &Pc, choice: CollectionChoice| pc.settings(|s| s.collection = choice);
    let one = |id: &str| CollectionChoice::One(id.into());
    let instead = "All collections are listed instead";

    saved(&pc, one("uc-b"));
    let run = pc.bnh(&["list", "--csv", "--account", "1"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out.lines().count(), 3, "both games: {}", run.out);
    assert_eq!(run.err.matches(instead).count(), 1, "{}", run.err);
    assert!(run.err.contains("is not in this account"), "{}", run.err);
    for (args, ids) in [
        (&["--account", "2"][..], &[10][..]),
        (&["--account", "1", "--collection", "Other"], &[20]),
        (&["--view", "Played"], &[10, 30, 20, 40]),
        (&["--account", "1", "--wishlist"], &[]),
        (&["--account", "1", "--library"], &[]),
    ] {
        let run = pc.bnh(&[&["list", "--json"][..], args].concat());
        assert!(!run.err.contains(instead), "{args:?}: {}", run.err);
        // The lists that were never kept for account 1 fail, as before.
        if !ids.is_empty() {
            assert_eq!(run.ids(), ids, "{args:?}");
        }
    }
    // Only account 1 has it: missing from the saved account, it is still the list to show.
    saved(&pc, one("uc-x"));
    let run = pc.bnh(&["list", "--json", "--account", "1"]);
    assert_eq!(run.ids(), [20]);
    assert!(!run.err.contains(instead), "{}", run.err);

    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.ids(), [30, 10, 20, 40]);
    assert!(run.err.contains("is not in this account"), "{}", run.err);
    for args in [&["--at-target"][..], &["--view", "Played"]] {
        let run = pc.bnh(&[&["list"][..], args].concat());
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(!run.err.contains("is not in this account"), "{}", run.err);
    }
    saved(&pc, one("uc-odd"));
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.ids(), [30, 10, 20, 40]);
    assert!(
        run.err.contains("has unsupported conditions ("),
        "{}",
        run.err
    );
    pc.key = None;
    saved(&pc, CollectionChoice::Library);
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.ids(), [30, 10, 20, 40]);
    assert!(run.err.contains("needs an API key"), "{}", run.err);
    assert_eq!(run.err.matches(instead).count(), 1, "{}", run.err);
}

#[test]
fn export_writes_the_apps_backup_and_refuses_steam_and_existing_files() {
    let pc = Pc::new("export");
    let out = pc.root.join("backup.json");
    let run = pc.bnh(&["export", "--out", out.to_str().unwrap()]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("Backed up to "), "{}", run.out);
    let mut app = App::new(pc.env_with(Access::Offline), Arc::new(|| {}));
    let by_app = pc.root.join("by-app.json");
    app.export_backup(&by_app, None).unwrap();
    app.close();
    drop(app);
    let read = |p: &Path| -> Value {
        let mut v: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("created_at");
        v
    };
    let backup = read(&out);
    assert_eq!(backup, read(&by_app));
    assert_eq!(backup["data"]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(backup["data"]["prices"].as_array().unwrap().len(), 2);

    std::fs::write(&out, "mine").unwrap();
    let again = pc.bnh(&["export", "--out", out.to_str().unwrap()]);
    assert_eq!(again.code, 1);
    assert!(
        again.err.contains("The file already exists"),
        "{}",
        again.err
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "mine");
    let into_steam = pc.root.join("steam/backup.json");
    let refused = pc.bnh(&["export", "--out", into_steam.to_str().unwrap()]);
    assert_eq!(refused.code, 1);
    assert!(
        refused
            .err
            .contains("cannot be exported into the Steam folder"),
        "{}",
        refused.err
    );
    assert!(!into_steam.exists());
}

/// The discount counts in the score of both commands, whatever list is saved.
#[test]
fn show_gives_a_wishlist_game_the_score_of_the_list() {
    let pc = Pc::new("discount");
    // Without the weights that change with the clock, so two runs give the same score.
    let weights = |discount, rating| Weights {
        rating,
        reviews: 0,
        release: 0,
        update: 0,
        unplayed: 0,
        idle: 0,
        tags: 0,
        completion: 0,
        my_rating: 0,
        status: 0,
        discount,
    };
    for (weights, score) in [(weights(1, 0), Some(70.0)), (weights(10, 4), None)] {
        for saved in [CollectionChoice::AllCollections, CollectionChoice::Wishlist] {
            pc.settings(|s| {
                s.score.weights = weights;
                s.collection = saved.clone();
            });
            let list = pc.bnh(&["list", "--wishlist", "--json"]).json();
            let games = list["games"].as_array().unwrap();
            let listed = games.iter().find(|g| g["appid"] == 70).unwrap();
            let shown = pc.bnh(&["show", "70", "--json"]).json();
            assert!(listed["score"].is_f64(), "{listed}");
            assert_eq!(shown["game"]["score"], listed["score"], "{saved:?}");
            if let Some(score) = score {
                assert_eq!(shown["game"]["score"], score);
                let text = pc.bnh(&["show", "70"]).out;
                let label = crate::t!("column.score");
                let line = text.lines().find(|l| l.starts_with(&label)).unwrap();
                assert!(line.ends_with("70"), "{line}");
            }
        }
    }
}

/// Windows PowerShell decodes and writes again what a program sends to `>`, so bnh writes the
/// file itself: the same bytes as its output, with the checks of an export.
#[test]
fn out_writes_the_output_to_a_new_file_in_utf_8() {
    let pc = Pc::new("out");
    let file = pc.root.join("out.txt");
    let name = file.to_str().unwrap();
    for args in [
        &["list", "--csv", "--no-filter", "--sort", "name"][..],
        &["list", "--json"],
        &["show", "40"],
        &["stats"],
        &["accounts", "--csv"],
    ] {
        // The score of a list changes with the clock, so only the others are compared whole.
        let printed = pc.bnh(args);
        let run = pc.bnh(&[args, &["--out", name]].concat());
        assert_eq!(run.code, 0, "{args:?}: {}", run.err);
        assert_eq!(run.out, format!("Written to {name}\n"), "{args:?}");
        assert_eq!(run.err, printed.err, "{args:?}");
        let bytes = std::fs::read(&file).unwrap();
        if args[0] == "list" {
            let wide = "\u{904a}\u{6232}\u{4e00}".as_bytes();
            assert_eq!(wide.len(), 9);
            assert!(bytes.windows(9).any(|w| w == wide), "{args:?}");
            assert!(!bytes.starts_with(b"Written"), "{args:?}");
        } else if args[0] == "accounts" {
            assert_eq!(bytes, printed.out.as_bytes(), "{args:?}");
        } else {
            let first = printed.out.lines().next().unwrap();
            assert!(bytes.starts_with(first.as_bytes()), "{args:?}");
        }
        std::fs::remove_file(&file).unwrap();
    }
    std::fs::write(&file, "mine").unwrap();
    let again = pc.bnh(&["list", "--csv", "--out", name]);
    assert_eq!((again.code, again.out.as_str()), (1, ""));
    assert!(
        again.err.contains("The file already exists"),
        "{}",
        again.err
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    let into_steam = pc.root.join("steam/list.csv");
    let refused = pc.bnh(&["list", "--csv", "--out", into_steam.to_str().unwrap()]);
    assert_eq!((refused.code, refused.out.as_str()), (1, ""));
    assert!(
        refused.err.contains("into the Steam folder"),
        "{}",
        refused.err
    );
    assert!(!into_steam.exists());
    // A command that fails writes no file.
    let missing = pc.root.join("missing.csv");
    let run = pc.bnh(&["show", "91", "--out", missing.to_str().unwrap()]);
    assert_eq!(run.code, 1);
    assert!(!missing.exists());
}

/// Fails as a pipe does whose reader is gone, after taking some bytes.
struct ClosedPipe(usize);

impl Write for ClosedPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let n = buf.len().min(self.0);
        self.0 -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_closed_pipe_ends_quietly() {
    let pc = Pc::new("pipe");
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["list", "--csv"],
        &["accounts"],
    ] {
        let mut err = Vec::new();
        let code = pc.bnh_into(args, &mut ClosedPipe(10), &mut err);
        assert_eq!(code, 0, "{args:?}");
        let err = String::from_utf8(err).unwrap();
        assert!(!err.contains("write"), "{args:?}: {err}");
    }
}

/// Fails as a full disk does.
struct FullDisk;

impl Write for FullDisk {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("disk full"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn excluded_tags_stay_excluded_unless_asked_for() {
    let pc = Pc::new("excluded");
    pc.settings(|s| s.filter.tag_excluded = vec![492]);
    let list = |args: &[&str]| {
        let mut all = vec!["list", "--json"];
        all.extend(args);
        pc.bnh(&all).ids()
    };
    assert_eq!(list(&["--tag", "Action"]), [20], "10 and 40 are Indie too");
    assert_eq!(list(&["--tag", "Indie"]), [30, 10, 40]);
    assert_eq!(
        list(&["--tag", "indie", "--tag", "Unabhaengig", "--all-tags"]),
        [30, 10, 40]
    );
}

/// --my-tag works as --tag does, on the user's own tags.
#[test]
fn own_tags_choose_games_and_are_shown() {
    let pc = Pc::new("own-tags");
    let mut notes = NotesStore::open(&pc.data().join("notes.sqlite")).unwrap();
    let change = NoteChange {
        add_tags: vec!["deck".into()],
        ..NoteChange::default()
    };
    notes.change(ACCOUNT, &[20], &change, NOW).unwrap();
    drop(notes);
    let list = |args: &[&str]| {
        let mut all = vec!["list", "--json", "--sort", "name"];
        all.extend(args);
        let mut ids = pc.bnh(&all).ids();
        ids.sort_unstable();
        ids
    };
    assert_eq!(list(&["--my-tag", "DECK"]), [10, 20]);
    let both = ["--my-tag", "deck", "--my-tag", "=short"];
    assert_eq!(list(&both), [10, 20]);
    assert_eq!(list(&[&both[..], &["--all-tags"]].concat()), [10]);
    assert_eq!(list(&["--my-tag", "deck", "--tag", "indie"]), [10]);
    pc.settings(|s| {
        s.filter.my_tags_excluded = vec!["Deck".into()];
        s.filter.my_tags_all = true;
    });
    assert_eq!(list(&["--my-tag", "=short"]), [] as [u64; 0]);
    assert_eq!(
        list(&both),
        [10, 20],
        "asked for, so not excluded; any of them"
    );
    pc.settings(|s| {
        s.filter = Default::default();
        s.filter.my_tags = vec!["deck".into(), "=short".into()];
    });
    assert_eq!(list(&[]), [10, 20]);
    assert_eq!(list(&["--all-tags"]), [10], "about the saved ones");

    let run = pc.bnh(&["list", "--my-tag", "nope", "--my-tag", "deck"]);
    assert_eq!(run.code, 1);
    let said = "None of your own tags has this name: nope\n";
    assert!(run.err.ends_with(said), "{}", run.err);

    let table = pc.bnh(&["list"]).out;
    assert!(table.lines().next().unwrap().contains("My tags"), "{table}");
    assert!(table.contains("=short, Deck"), "{table}");
    let none = pc.bnh(&["list", "--no-filter", "--tag", "Indie", "--unplayed"]);
    assert_eq!(none.code, 0, "{}", none.err);
    assert!(!none.out.contains("My tags"), "{}", none.out);
    let shown = |id| {
        let out = pc.bnh(&["show", id]).out;
        let line = out.lines().find(|l| l.contains("My tags")).unwrap();
        line.trim().trim_start_matches("My tags").trim().to_string()
    };
    assert_eq!(shown("10"), "=short, Deck");
    assert_eq!(shown("30"), "Not set");
}

/// Only a price that is recent enough counts; an old one is said to be missing.
#[test]
fn targets_choose_wishlist_games_and_are_shown() {
    let pc = Pc::new("targets");
    let path = pc.data().join("notes.sqlite");
    let target = |cents| {
        let mut notes = NotesStore::open(&path).unwrap();
        notes
            .set_target(ACCOUNT, 70, Region::Tw, Some(cents), NOW)
            .unwrap();
    };
    let list = ["list", "--at-target", "--json"];
    let old = "no price from the last 6 hours for 1 game with a target price";
    let run = pc.bnh(&list);
    assert_eq!((run.code, run.ids()), (0, vec![]), "no target");
    assert!(!run.err.contains("6 hours"), "{}", run.err);
    target(8_000);
    // The price of the sample is from the future, so not a recent one.
    let run = pc.bnh(&list);
    assert_eq!((run.code, run.ids()), (0, vec![]));
    assert!(run.err.contains(old), "{}", run.err);
    let cache = pc.cache();
    let put = |cents: &str| {
        let body = json!({"success": 1, "best_purchase_option": {"final_price_in_cents": cents}});
        let now = chrono::Utc::now().timestamp();
        cache
            .put_ok(70, Source::Price(Region::Tw), &body.to_string(), now)
            .unwrap();
    };
    put("8000");
    let run = pc.bnh(&list);
    assert_eq!(run.ids(), [70]);
    assert!(!run.err.contains("6 hours"), "{}", run.err);
    let game = &run.json()["games"][0];
    assert_eq!(game["target_price_cents"], 8_000);
    assert_eq!(
        pc.bnh(&["list", "--at-target", "--library"]).code,
        1,
        "asked for"
    );
    assert_eq!(
        pc.bnh(&["list", "--at-target", "--view", "Played", "--json"])
            .ids(),
        [] as [u64; 0],
        "the list of the view"
    );
    let csv = pc.bnh(&["list", "--at-target", "--csv"]).out;
    let row = csv.lines().nth(1).unwrap();
    assert!(row.starts_with("70,") && row.ends_with(",8000,,"), "{row}");
    put("8001");
    assert_eq!(pc.bnh(&list).ids(), [] as [u64; 0]);
    // Shown whatever the list is, with the region also when there is no price.
    let shown = pc.bnh(&["show", "70"]).out;
    let line = shown.lines().find(|l| l.starts_with("Target price"));
    assert!(line.unwrap().ends_with("NT$ 80"), "{shown}");
    assert!(!pc.bnh(&["show", "10"]).out.contains("Target price"));
    cache.remove(70, Source::Price(Region::Tw)).unwrap();
    let game = &pc.bnh(&["show", "70", "--json"]).json()["game"];
    assert_eq!(game["price_cents"], Value::Null);
    assert_eq!(
        (&game["target_price_cents"], &game["region"]),
        (&json!(8_000), &json!("TW"))
    );
}

/// Alpha is finished today, Beta was long ago; "Formula" is not finished any more.
#[test]
fn finished_games_are_shown_and_counted() {
    let pc = Pc::new("finished");
    let without = pc.bnh(&["list", "--no-filter"]).out;
    assert!(!without.contains("Finished on"), "{without}");
    let none = pc.bnh(&["stats"]).out;
    assert!(!none.contains("Finished"), "{none}");
    let today = chrono::Local::now().date_naive();
    let path = pc.data().join("notes.sqlite");
    let mut notes = NotesStore::open(&path).unwrap();
    for (appid, status, day) in [
        (10, NoteStatus::Finished, Some(today)),
        (20, NoteStatus::Finished, "2010-02-03".parse().ok()),
        (30, NoteStatus::Playing, Some(today)),
    ] {
        let change = NoteChange {
            status: Some(Some(status)),
            finished_on: Some(day),
            ..NoteChange::default()
        };
        notes.change(ACCOUNT, &[appid], &change, NOW).unwrap();
    }
    drop(notes);
    let today = today.to_string();
    let listed = pc.bnh(&["list", "--json", "--no-filter", "--sort", "finished_on"]);
    assert_eq!(listed.ids()[..2], [10, 20]);
    let days: Vec<Value> = (listed.json()["games"].as_array().unwrap().iter())
        .map(|g| g["finished_on"].clone())
        .collect();
    assert_eq!(days[..3], [json!(today), json!("2010-02-03"), Value::Null]);
    let table = pc.bnh(&["list", "--no-filter"]).out;
    assert!(
        table.lines().next().unwrap().contains("Finished on"),
        "{table}"
    );
    assert!(table.contains("Finished   2010-02-03"), "{table}");
    let csv = pc.bnh(&["list", "--csv", "--no-filter"]).out;
    assert!(csv.contains(",2010-02-03,\r\n"), "{csv}");
    let line = |appid| {
        let out = pc.bnh(&["show", appid]).out;
        let line = out.lines().find(|l| l.contains("Finished on"));
        line.map(|l| {
            l.trim()
                .trim_start_matches("Finished on")
                .trim()
                .to_string()
        })
    };
    assert_eq!(line("20").as_deref(), Some("2010-02-03"));
    assert_eq!(line("30"), None);

    let stats =
        |period| pc.bnh(&["stats", "--json", "--period", period]).json()["finished"].clone();
    let alpha = json!({"appid": 10, "name": "Alpha", "finished_on": today});
    let beta = json!({"appid": 20, "name": "Beta", "finished_on": "2010-02-03"});
    assert_eq!(stats("days30"), json!([alpha]));
    assert_eq!(stats("all"), json!([alpha, beta]));
    let text = pc.bnh(&["stats", "--period", "all"]).out;
    assert!(text.contains("\nFinished: 2 games\n"), "{text}");
    assert!(text.contains("2010-02-03"), "{text}");
    // Without any record of play time too.
    std::fs::remove_file(pc.data().join("history.sqlite")).unwrap();
    std::fs::remove_file(pc.root.join("steam/userdata/2/config/localconfig.vdf")).unwrap();
    let text = pc.bnh(&["stats"]).out;
    assert!(
        text.contains("no records yet") && text.contains("Finished: 1 game\n"),
        "{text}"
    );
}

#[test]
fn the_queue_is_listed_in_its_order() {
    let pc = Pc::new("queue");
    let without = pc.bnh(&["list", "--no-filter"]).out;
    assert!(!without.contains("Queue"), "{without}");
    let path = pc.data().join("notes.sqlite");
    let mut notes = NotesStore::open(&path).unwrap();
    // 999 is not in the list and keeps its place.
    let change = QueueChange::Add(vec![40, 999, 10, 20]);
    notes.change_queue(ACCOUNT, &change, NOW).unwrap();
    drop(notes);
    let run = pc.bnh(&["list", "--queue", "--no-filter", "--json"]);
    assert_eq!((run.code, run.ids()), (0, vec![40, 10, 20]), "{}", run.err);
    let places: Vec<Value> = (run.json()["games"].as_array().unwrap().iter())
        .map(|g| g["queue"].clone())
        .collect();
    assert_eq!(places, [1, 3, 4]);
    let by_name = ["list", "--queue", "--no-filter", "--sort", "name", "--json"];
    assert_eq!(pc.bnh(&by_name).ids(), [10, 20, 40]);
    let view = ["list", "--queue", "--view", "Played", "--json"];
    let of_view = pc.bnh(&["list", "--view", "Played", "--json"]).ids();
    let queued: Vec<u64> = (of_view.into_iter())
        .filter(|id| [10, 20, 40].contains(id))
        .collect();
    assert_eq!(pc.bnh(&view).ids(), queued, "the order of the view");
    let table = pc.bnh(&["list", "--no-filter"]).out;
    assert!(table.lines().next().unwrap().ends_with("Queue"), "{table}");
    let shown = |id| pc.bnh(&["show", id]).out;
    let line = |out: String| out.lines().find(|l| l.contains("Queue")).map(str::to_owned);
    assert!(line(shown("20")).unwrap().ends_with(" 4"));
    assert_eq!(line(shown("30")), None);
}

/// Data that a version before the user's own tags wrote: read-only, the table cannot be made.
#[test]
fn notes_from_before_own_tags_are_read() {
    let pc = Pc::new("no-tags-table");
    let path = pc.data().join("notes.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE my_tags").unwrap();
    drop(conn);
    let run = pc.bnh(&["show", "10", "--json"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.err.contains("notes"), "{}", run.err);
    let game: Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(game["game"]["my_rating"], 4);
    assert_eq!(game["game"]["my_tags"], json!([]));
}

/// The same for the day a game was finished, a column of the notes since then.
#[test]
fn notes_from_before_finish_days_are_read() {
    let pc = Pc::new("no-finish-day");
    let path = pc.data().join("notes.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("ALTER TABLE notes DROP COLUMN finished_on")
        .unwrap();
    drop(conn);
    let run = pc.bnh(&["show", "10", "--json"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.err.contains("notes"), "{}", run.err);
    let game: Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(game["game"]["my_rating"], 4);
    assert_eq!(game["game"]["finished_on"], Value::Null);
}

#[test]
fn long_names_and_tags_are_cut_in_the_table() {
    let pc = Pc::new("long");
    let long = "N".repeat(60);
    let body = store_item(20, &long, &[19, 492], 70, 1_600_000_000);
    let cache = pc.cache();
    cache
        .put_ok(20, Source::StoreItems(Lang::En), &body, NOW)
        .unwrap();
    let names = ["A tag with a rather long name", "Another long tag name"];
    cache
        .put_ok(0, Source::TagList(Lang::En), &tag_list(names), NOW)
        .unwrap();
    drop(cache);
    let run = pc.bnh(&["list", "--no-filter"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let line = run.out.lines().find(|l| l.contains("NNNN")).unwrap();
    assert!(line.contains(&format!("{}...", "N".repeat(37))), "{line}");
    assert!(!line.contains(&"N".repeat(38)), "{line}");
    assert!(line.contains("A tag with a rather long na..."), "{line}");
    let count = run.out.lines().last().unwrap();
    assert!(count.contains('4'), "the count below the table: {count}");
}

#[test]
fn stats_list_the_games_played() {
    let pc = Pc::new("played");
    let (mut history, _) = History::open(&pc.data().join("history.sqlite"), NOW, Arc::new(|| {}));
    let day = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap();
    let total = |minutes| crate::history::Total {
        appid: 10,
        minutes,
        last_played: None,
    };
    let local = crate::history::PlaySource::Local;
    history.record_play(ACCOUNT, local, [total(100)], day("2026-01-01"));
    history.record_play(ACCOUNT, local, [total(160)], day("2026-01-02"));
    history.close();
    let run = pc.bnh(&["stats", "--period", "all"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("Alpha"), "{}", run.out);
    let json = pc.bnh(&["stats", "--json", "--period", "all"]).json();
    assert_eq!(json["games"][0]["appid"], 10);
    assert_eq!(json["games"][0]["name"], "Alpha");
    let shown = pc.bnh(&["show", "10", "--json"]).json();
    assert!(!shown["play"].as_array().unwrap().is_empty(), "{shown}");
    // From the first record to what Steam has now, which the reader records in memory.
    assert_eq!(json["games"][0]["minutes"], 1100);
}

#[test]
fn stats_of_a_calendar_year() {
    let pc = Pc::new("calendar");
    let (mut history, _) = History::open(&pc.data().join("history.sqlite"), NOW, Arc::new(|| {}));
    let total = |minutes| crate::history::Total {
        appid: 10,
        minutes,
        last_played: None,
    };
    let local = crate::history::PlaySource::Local;
    let day = |d: &str| d.parse().unwrap();
    history.record_play(ACCOUNT, local, [total(100)], day("2026-01-01"));
    history.record_play(ACCOUNT, local, [total(160)], day("2026-01-02"));
    history.close();
    // What Steam has now is recorded today, which may be in a later year.
    let json = pc.bnh(&["stats", "--json", "--period", "2026"]).json();
    assert_eq!(
        (&json["period"], &json["schema"]),
        (&json!("2026"), &json!(1))
    );
    assert!(json["total_minutes"].as_u64().unwrap() >= 60, "{json}");
    assert_eq!(
        json["year"],
        json!({"games_played": 1, "first_time": null, "year_before": null})
    );
    let text = pc.bnh(&["stats", "--period", "2026"]).out;
    assert!(text.starts_with("Statistics for 2026\nTotal: "), "{text}");
    assert!(
        text.contains("\n1 game played\nRecorded since 2026-01-01;"),
        "{text}"
    );
    let csv = pc.bnh(&["stats", "--csv", "--period", "2026"]).out;
    assert!(
        csv.starts_with("appid,name,minutes,earlier\r\n10,Alpha,"),
        "{csv}"
    );

    // A year without records is empty, and no error.
    let run = pc.bnh(&["stats", "--json", "--period", "1999"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let json = run.json();
    assert_eq!(json["period"], "1999");
    assert_eq!(json["total_minutes"], 0);
    for list in ["games", "bars", "finished"] {
        assert_eq!(json[list], json!([]), "{list}");
    }
    assert_eq!(json["year"], Value::Null);
    let run = pc.bnh(&["stats", "--period", "1999"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(
        run.out
            .starts_with("Statistics for 1999\nRecorded since 2026-01-01;"),
        "{}",
        run.out
    );
    let csv = pc.bnh(&["stats", "--csv", "--period", "1999"]).out;
    assert_eq!(csv, "appid,name,minutes,earlier\r\n");
}

#[test]
fn stats_count_the_achievements_unlocked() {
    use crate::steam::achievements::{
        stats_dir,
        tests::{list_schema, list_user},
    };
    let pc = Pc::new("unlocked");
    let unknown = pc.bnh(&["stats", "--json"]).json();
    assert_eq!(unknown["achievements"], Value::Null);
    let text = pc.bnh(&["stats"]).out;
    assert!(
        text.contains("\nAchievements\nThe app does not know"),
        "{text}"
    );

    // Alpha has a local file, Beta a reply of the API.
    let dir = stats_dir(&pc.root.join("steam"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("UserGameStatsSchema_10.bin"), list_schema()).unwrap();
    std::fs::write(dir.join("UserGameStats_2_10.bin"), list_user()).unwrap();
    let reply = json!({"playerstats": {"success": true, "achievements": [
        {"apiname": "A", "achieved": 1, "unlocktime": 1_700_000_000},
        {"apiname": "B", "achieved": 0, "unlocktime": 0},
    ]}});
    let source = Source::Achievements(ACCOUNT, Lang::En);
    let cache = pc.cache();
    cache.put_ok(20, source, &reply.to_string(), NOW).unwrap();
    drop(cache);
    let first = crate::days::local_day(1_700_000_000).to_string();
    let json = pc.bnh(&["stats", "--json", "--period", "2023"]).json();
    let mut unlocked = json["achievements"].clone();
    let bars = unlocked["bars"].take();
    let game = |appid, name| json!({"appid": appid, "name": name, "unlocked": 1});
    let games = json!([game(10, "Alpha"), game(20, "Beta")]);
    assert_eq!(
        unlocked,
        json!({
            "unlocked": 2, "without_date": 1, "first_on": first,
            "games": games, "bars": null,
        })
    );
    assert_eq!(bars.as_array().unwrap().len(), 12);
    assert_eq!(
        bars[10],
        json!({"first": "2023-11-01", "last": "2023-11-30", "unlocked": 2})
    );

    let text = pc.bnh(&["stats", "--period", "2024"]).out;
    let (_, section) = text.split_once("\nAchievements\n").unwrap();
    let lines: Vec<&str> = section.lines().collect();
    assert_eq!(
        lines[..4],
        [
            "1 unlocked, in 1 game",
            &format!("The earliest date of an achievement is {first}."),
            "1 unlocked achievement has no usable date and is in no period.",
            "Only games whose achievements the app knows are counted, so there may be more.",
        ]
    );
    assert!(
        lines[4].is_empty() && lines[5] == "Games with the most achievements",
        "{text}"
    );
    assert!(lines[6].starts_with("Name"), "{text}");
    assert!(
        lines[7].starts_with("Alpha") && lines[7].ends_with("1 achievement"),
        "{text}"
    );
    assert_eq!(lines.len(), 8, "{text}");
    let none = pc.bnh(&["stats", "--period", "2020"]).out;
    assert!(
        none.contains("\nAchievements\nNo achievement is known"),
        "{none}"
    );
    assert!(!none.contains("Games with the most achievements"), "{none}");
}

/// The records were not read for longer than the period: the time may be from before it, and
/// every format says so.
#[test]
fn time_that_may_be_from_before_the_period_is_marked() {
    let pc = Pc::new("earlier");
    let (mut history, _) = History::open(&pc.data().join("history.sqlite"), NOW, Arc::new(|| {}));
    let total = crate::history::Total {
        appid: 10,
        minutes: 100,
        last_played: None,
    };
    let day = chrono::Local::now().date_naive() - chrono::Days::new(76);
    history.record_play(ACCOUNT, crate::history::PlaySource::Local, [total], day);
    history.close();

    let text = pc.bnh(&["show", "10"]).out;
    assert!(text.contains("18.3 hours (incl. earlier)"), "{text}");
    let shown = pc.bnh(&["show", "10", "--json"]).json();
    let listed = pc.bnh(&["list", "--json"]).json();
    // By name, the game is the second.
    for game in [&shown["game"], &listed["games"][1]] {
        assert_eq!(game["recent_minutes"], 1100);
        assert_eq!(game["recent_earlier"], true);
    }
    let stats = pc.bnh(&["stats", "--json"]).json();
    assert_eq!(stats["games"][0]["earlier"], true);
    // Only the bar with the time has the mark.
    let marks = |bars: &Value| -> Vec<(u64, bool)> {
        let bars = bars.as_array().unwrap().iter();
        bars.map(|b| {
            (
                b["minutes"].as_u64().unwrap(),
                b["earlier"].as_bool().unwrap(),
            )
        })
        .collect()
    };
    let days = marks(&stats["bars"]);
    assert_eq!(days.last(), Some(&(1100, true)));
    assert!(days[..days.len() - 1].iter().all(|b| *b == (0, false)));
    // The read 76 days ago is within the year, so none of this time is from before it.
    let year = marks(&shown["play"]);
    assert_eq!(year.last(), Some(&(1100, false)));

    let csv = pc.bnh(&["stats", "--csv"]).out;
    assert_eq!(csv, "appid,name,minutes,earlier\r\n10,Alpha,1100,true\r\n");
    for args in [&["list", "--csv"][..], &["show", "10", "--csv"]] {
        let csv = pc.bnh(args).out;
        let line = csv.lines().find(|l| l.starts_with("10,")).unwrap();
        assert!(line.ends_with(",true,'=short;Deck,,,"), "{args:?}: {line}");
    }
}

#[test]
fn a_cut_list_says_how_many_games_there_are() {
    let pc = Pc::new("cut");
    for (limit, said) in [("2", "2 of 4 games"), ("4", "4 games"), ("9", "4 games")] {
        let run = pc.bnh(&["list", "--limit", limit]);
        assert_eq!(run.out.lines().last(), Some(said), "{limit}");
    }
}

#[test]
fn games_outside_the_list_are_shown_too() {
    let pc = Pc::new("outside");
    pc.settings(|s| s.collection = CollectionChoice::One("uc-c".into()));
    let cache = pc.cache();
    let price = r#"{"id":10,"success":1,"best_purchase_option":{"final_price_in_cents":"100","original_price_in_cents":"100","discount_pct":0}}"#;
    cache
        .put_ok(10, Source::Price(Region::Tw), price, NOW)
        .unwrap();
    let wishlist = r#"{"response":{"items":[{"appid":70},{"appid":10},{"appid":90}]}}"#;
    cache
        .put_ok(ACCOUNT, Source::Wishlist, wishlist, NOW)
        .unwrap();
    drop(cache);
    let owned = pc.bnh(&["show", "10", "--json"]).json();
    assert_eq!(owned["game"]["name"], "Alpha");
    assert_eq!(
        owned["game"]["price_cents"],
        Value::Null,
        "owned, though on the wishlist"
    );
    let wished = pc.bnh(&["show", "70", "--json"]).json();
    assert_eq!(wished["game"]["price_cents"], 8000);
    // Known, without store data: in a collection, or on the wishlist.
    for appid in ["80", "90"] {
        let run = pc.bnh(&["show", appid, "--json"]);
        assert_eq!(run.json()["game"]["name"], Value::Null, "{appid}");
    }
    assert_eq!(pc.bnh(&["show", "91"]).code, 1, "not known");
}

#[test]
fn problems_while_reading_are_warned_about() {
    let pc = Pc::new("damaged");
    std::fs::write(
        pc.data().join("history.sqlite"),
        "not a database, long enough to tell",
    )
    .unwrap();
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.err.trim().is_empty(), "the damaged records are said");
}

/// What was asked for may be in the file that could not be read, so that is said too, once.
#[test]
fn what_is_not_found_in_an_unreadable_file_says_why() {
    let pc = Pc::new("unreadable");
    let steam = pc.root.join("steam");
    let users = include_str!("../../tests/fixtures/loginusers.vdf");
    for (path, content, args, said, why) in [
        (
            collections_path(&steam, ACCOUNT),
            "not json",
            &["list", "--collection", "Action Pack"][..],
            "There is no collection “Action Pack”",
            "cloud-storage-namespace-1.json",
        ),
        (
            collections_path(&steam, ACCOUNT),
            "not json",
            &["show", "80"],
            "Nothing is known about a game with the AppID 80",
            "cloud-storage-namespace-1.json",
        ),
        (
            pc.data().join("notes.sqlite"),
            "not a database, long enough to tell",
            &["list", "--my-tag", "Deck"],
            "None of your own tags has this name: Deck",
            "Could not open the notes file",
        ),
        (
            steam.join("config/loginusers.vdf"),
            &users[..users.len() / 2],
            &["list", "--account", "2"],
            "There is no Steam account “2”",
            "loginusers.vdf",
        ),
    ] {
        let before = std::fs::read(&path).unwrap();
        std::fs::write(&path, content).unwrap();
        let run = pc.bnh(args);
        std::fs::write(&path, before).unwrap();
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
        assert!(run.err.contains(said), "{args:?}: {}", run.err);
        assert_eq!(run.err.matches(why).count(), 1, "{args:?}: {}", run.err);
        // With the file as it was there is nothing to say but that, if anything.
        let err = pc.bnh(args).err;
        assert!(!err.contains(why), "{args:?}: {err}");
    }
}

/// The app keeps the choice of one collection while the collections cannot be read; an empty list
/// would pass for a collection without games.
#[test]
fn a_collection_chosen_before_is_not_listed_as_empty_when_unreadable() {
    let pc = Pc::new("unreadable-choice");
    let path = collections_path(&pc.root.join("steam"), ACCOUNT);
    pc.settings(|s| s.collection = CollectionChoice::One("uc-a".into()));
    let commands = [
        &["list", "--json", "--view", "Played"][..],
        &["list", "--json"],
        &["list"],
    ];
    for args in commands {
        assert_eq!(pc.bnh(args).code, 0, "{args:?}");
    }
    let all_fail = || {
        for args in commands {
            let run = pc.bnh(args);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
            for said in [
                "The collections could not be read, so the chosen collection cannot be listed",
                "cloud-storage-namespace-1.json",
            ] {
                assert_eq!(run.err.matches(said).count(), 1, "{args:?}: {}", run.err);
            }
        }
        // Other lists do not need that collection.
        assert_eq!(pc.bnh(&["list", "--wishlist"]).code, 0);
    };
    std::fs::write(&path, "not json").unwrap();
    all_fail();
    std::fs::remove_file(&path).unwrap();
    all_fail();
}

/// An empty list would pass for an account without collections, which has no file at all.
#[test]
fn all_collections_are_not_listed_as_empty_when_unreadable() {
    let pc = Pc::new("unreadable-all");
    let path = collections_path(&pc.root.join("steam"), ACCOUNT);
    let commands = [&["list"][..], &["list", "--json"], &["list", "--csv"]];
    std::fs::write(&path, "not json").unwrap();
    for args in commands {
        let run = pc.bnh(args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
        for said in [
            "The collections could not be read, so their games cannot be listed",
            "cloud-storage-namespace-1.json",
        ] {
            assert_eq!(run.err.matches(said).count(), 1, "{args:?}: {}", run.err);
        }
    }
    assert_eq!(pc.bnh(&["list", "--wishlist"]).code, 0);
    std::fs::remove_file(&path).unwrap();
    for args in commands {
        assert_eq!(pc.bnh(args).code, 0, "{args:?}");
    }
    assert_eq!(pc.bnh(&["list", "--json"]).ids(), Vec::<u64>::new());
}

/// What a command could not read must not pass for an empty library, an empty queue or games
/// never played; what is not there yet is no failure.
#[test]
fn what_rests_on_something_unread_fails_and_says_why() {
    const EMPTY: &str = "\"users\" { }";
    const NO_ACCOUNT: &str = "No Steam account was found on this computer";
    const NO_PLAY: &str = "The playtime could not be read";
    const NO_NOTES: &str = "The notes could not be read";
    let pc = Pc::new("unread");
    let steam = pc.root.join("steam");
    let users = steam.join("config/loginusers.vdf");
    let local = localconfig_path(&steam, ACCOUNT);
    let notes = pc.data().join("notes.sqlite");
    let mut store = NotesStore::open(&notes).unwrap();
    let queue = QueueChange::Add(vec![20, 10]);
    store.change_queue(ACCOUNT, &queue, NOW).unwrap();
    drop(store);
    let half = std::fs::read(&users).unwrap();
    let half = &half[..half.len() / 2];

    let run = |args: &[&str], steam_found: bool| {
        let mut env = pc.env_with(Access::ReadOnly);
        let mut problems = Vec::new();
        if !steam_found {
            env.steam_root = None;
            problems.push(EnvProblem::Steam(SteamError::NotInstalled));
        }
        let args = std::iter::once("bnh").chain(args.iter().copied());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = args.map(OsString::from);
        let code = super::run_in(args, (env, problems), &mut out, &mut err);
        Run {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    };
    let fails = |state: &str, args: &[&str], steam_found: bool, said: &[&str]| {
        let run = run(args, steam_found);
        let context = format!("{state}: {args:?}: {}", run.err);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{context}");
        for text in said {
            assert_eq!(run.err.matches(text).count(), 1, "{context}");
        }
    };
    // Runs check while the file holds content, or is not there.
    let with_file = |path: &Path, content: Option<&[u8]>, check: &dyn Fn()| {
        let original = std::fs::read(path).unwrap();
        match content {
            Some(content) => std::fs::write(path, content).unwrap(),
            None => std::fs::remove_file(path).unwrap(),
        }
        check();
        std::fs::write(path, original).unwrap();
    };

    let commands = [
        &["list"][..],
        &["list", "--json"],
        &["list", "--csv", "--queue"],
        &["list", "--json", "--unplayed"],
        &["list", "--json", "--wishlist"],
        &["list", "--json", "--library"],
        &["list", "--json", "--collection", "Action Pack"],
        &["stats"],
        &["stats", "--json"],
        &["stats", "--csv"],
        &["show", "10"],
        &["show", "10", "--json"],
    ];
    for (state, content, reason) in [
        ("damaged", Some(half), Some("loginusers.vdf")),
        ("missing", None, Some("loginusers.vdf")),
        ("no accounts", Some(EMPTY.as_bytes()), None),
    ] {
        with_file(&users, content, &|| {
            for args in commands {
                let said: Vec<&str> = reason.into_iter().chain([NO_ACCOUNT]).collect();
                fails(state, args, true, &said);
            }
            if let Some(reason) = reason {
                for args in [&["accounts"][..], &["accounts", "--json"]] {
                    fails(state, args, true, &[reason, NO_ACCOUNT]);
                }
            } else {
                let accounts = run(&["accounts", "--json"], true).json();
                assert_eq!(accounts["accounts"], json!([]));
            }
        });
    }
    let not_installed = "Steam was not found on this computer";
    for args in [&["list", "--json"][..], &["stats"], &["accounts"]] {
        fails("no Steam", args, false, &[not_installed, NO_ACCOUNT]);
    }

    let ids = |args: &[&str]| {
        let all: Vec<&str> = ["list", "--json"].iter().chain(args).copied().collect();
        run(&all, true).ids()
    };
    let queued = ["--queue"];
    let unplayed = ["--unplayed"];
    assert_eq!(ids(&queued), [20, 10]);
    assert_eq!(ids(&unplayed), [20, 40]);
    with_file(
        &notes,
        Some(b"not a database, long enough to tell"),
        &|| {
            for option in [
                &["--queue"][..],
                &["--at-target"],
                &["--queue", "--limit", "1"],
            ] {
                let args: Vec<&str> = ["list"].iter().chain(option).copied().collect();
                fails("notes damaged", &args, true, &[NO_NOTES]);
            }
            assert_eq!(ids(&[]), [30, 10, 20, 40], "the rest is right");
        },
    );
    with_file(&notes, None, &|| {
        assert_eq!(ids(&queued), Vec::<u64>::new(), "no notes yet");
        assert_eq!(ids(&[]), [30, 10, 20, 40]);
    });
    with_file(&local, Some(b"{{{"), &|| {
        let args = ["list", "--json", "--unplayed"];
        fails(
            "playtime damaged",
            &args,
            true,
            &[NO_PLAY, "localconfig.vdf"],
        );
        assert_eq!(ids(&[]), [30, 10, 20, 40], "the rest is right");
        // The kept list of owned games has the playtime too, but the file may have a newer one.
        let owned = r#"{"response":{"games":[{"appid":10,"playtime_forever":1200},{"appid":30,"playtime_forever":5}]}}"#;
        let cache = pc.cache();
        cache.put_ok(0, Source::Owned(ACCOUNT), owned, NOW).unwrap();
        fails("playtime damaged, list kept", &args, true, &[NO_PLAY]);
        cache.remove(0, Source::Owned(ACCOUNT)).unwrap();
    });
    // The account may never have played.
    with_file(&local, None, &|| {
        assert_eq!(ids(&unplayed), [30, 10, 20, 40]);
    });
}

/// Every condition of the filter, with the source that it needs: without it the filter would choose
/// the wrong games.
#[test]
fn every_condition_on_an_unread_source_fails() {
    type Change = fn(&mut Filter);
    let mut pc = Pc::new("unread-conditions");
    pc.keep(0, Source::Owned(ACCOUNT), OWNED);
    let not_read = |source| match source {
        Unread::Cache => "The cache could not be read, so the list cannot be filtered",
        Unread::Notes => "The notes could not be read, so the list cannot be filtered",
        Unread::Records => "The price records could not be read, so the list cannot be filtered",
        Unread::Playtime => "The playtime could not be read, so the list cannot be filtered",
        Unread::AppInfo => "appinfo data could not be read in full, so the list cannot be filtered",
        Unread::Installed => {
            "install data could not be read in full, so the list cannot be filtered"
        }
        Unread::Achievements => {
            "The achievements could not be read in full, so the list cannot be filtered"
        }
    };
    let conditions: [(Unread, Change); 27] = [
        (Unread::Cache, |f| f.name_query = "a".into()),
        (Unread::Cache, |f| f.tag_ids = vec![19]),
        (Unread::Cache, |f| f.legacy_tags = vec!["Action".into()]),
        (Unread::Cache, |f| f.min_rating = Some(80)),
        (Unread::Cache, |f| f.min_reviews = Some(1)),
        (Unread::Cache, |f| f.min_players = Some(1)),
        (Unread::Cache, |f| f.year_from = Some(2000)),
        (Unread::Cache, |f| f.year_to = Some(2000)),
        // The cache fills in what Steam's own files do not have.
        (Unread::Cache, |f| f.updated_within = Some(1)),
        (Unread::Cache, |f| f.not_updated_for = Some(1)),
        (Unread::Cache, |f| f.achievements_min = Some(1)),
        // The kept list of owned games may have a newer playtime than Steam's file.
        (Unread::Cache, |f| f.unplayed_only = true),
        (Unread::Cache, |f| f.hours_min = Some(1)),
        (Unread::Cache, |f| f.hours_max = Some(1)),
        (Unread::AppInfo, |f| f.updated_within = Some(1)),
        (Unread::AppInfo, |f| f.not_updated_for = Some(1)),
        (Unread::AppInfo, |f| f.features = vec![7]),
        (Unread::AppInfo, |f| f.languages = vec![0]),
        (Unread::Installed, |f| f.installed_only = true),
        (Unread::Achievements, |f| f.achievements_min = Some(1)),
        (Unread::Achievements, |f| f.achievements_max = Some(1)),
        (Unread::Playtime, |f| f.unplayed_only = true),
        (Unread::Playtime, |f| f.hours_min = Some(1)),
        (Unread::Playtime, |f| f.hours_max = Some(1)),
        (Unread::Notes, |f| f.queued_only = true),
        (Unread::Notes, |f| f.at_target_only = true),
        (Unread::Notes, |f| f.my_tags = vec!["Deck".into()]),
    ];
    for (source, change) in conditions {
        let mut filter = Filter::default();
        change(&mut filter);
        let context = format!("{source:?}: {filter:?}");
        pc.settings(|s| s.filter = filter);
        let said = not_read(source);
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!((run.code, run.err.contains(said)), (0, false), "{context}");
        pc.with_unread(source, || {
            let run = pc.bnh(&["list", "--json"]);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{context}");
            assert_eq!(run.err.matches(said).count(), 1, "{context}: {}", run.err);
            let every = pc.bnh(&["list", "--json", "--no-filter"]);
            assert_eq!(every.ids().len(), 4, "{context}: the rest is right");
        });
    }
    // These choose no other games without the cache.
    let harmless: [Change; 4] = [
        |f| f.name_query = " ".into(),
        |f| f.min_reviews = Some(0),
        |f| f.hidden_statuses = vec![NoteStatus::Finished],
        // Only games on the wishlist have a price, so the list is empty with the cache too.
        |f| f.on_sale_only = true,
    ];
    for change in harmless {
        pc.settings(|s| {
            s.filter = Filter::default();
            change(&mut s.filter);
        });
        let ids = pc.bnh(&["list", "--json"]).ids().len();
        pc.with_unread(Unread::Cache, || {
            assert_eq!(pc.bnh(&["list", "--json"]).ids().len(), ids);
        });
    }
    pc.settings(|s| s.filter = Filter::default());
    pc.with_unread(Unread::Cache, || {
        let run = pc.bnh(&["list", "--min-rating", "80"]);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
        let why = "Could not read the cache: file is not a database";
        assert_eq!(run.err.matches(why).count(), 1, "{}", run.err);
    });
    // Without a key either: nothing else reads the cache then.
    pc.key = None;
    pc.with_unread(Unread::Cache, || {
        let run = pc.bnh(&["list"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.err.contains("file is not a database"), "{}", run.err);
    });
    // And the achievements it has are not used.
    pc.settings(|s| s.filter.achievements_min = Some(1));
    pc.with_unread(Unread::Cache, || {
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!(run.ids(), [0_u64; 0], "{}", run.err);
    });
}

/// The app goes on with an empty cache in memory then, which must not pass for one that was read.
#[test]
fn a_cache_that_cannot_be_opened_is_unread_too() {
    let pc = Pc::new("unopened-cache");
    let path = pc.data().join("cache.sqlite");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let run = pc.bnh(&["list", "--min-rating", "80"]);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
    let said = "The cache could not be read, so the list cannot be filtered";
    assert!(run.err.contains(said), "{}", run.err);
    assert_eq!(pc.bnh(&["list", "--json"]).ids().len(), 4);
}

/// Every column --sort takes, with the source that it needs. The games are right without it, but not
/// their order, nor those that a limit keeps.
#[test]
fn an_order_by_an_unread_source_is_said_and_a_limit_fails() {
    let pc = Pc::new("unread-order");
    let sources: [(Unread, &[(&str, &str)]); 6] = [
        (
            Unread::Cache,
            &[
                ("name", "Name"),
                ("tags", "Tags"),
                ("rating", "Positive %"),
                ("reviews", "Review count"),
                ("players", "Players now"),
                ("released", "Release date"),
                ("playtime", "Playtime"),
                ("last_played", "Last played"),
                ("wishlist_added", "Added to wishlist"),
                ("updated", "Last update"),
                ("achievements", "Achievement progress"),
                ("score", "Score"),
            ],
        ),
        (
            Unread::Notes,
            &[
                ("status", "Status"),
                ("finished_on", "Finished on"),
                ("my_rating", "My rating"),
                ("my_tags", "My tags"),
                ("queue", "Queue"),
            ],
        ),
        (Unread::Records, &[("recent", "Last 30 days")]),
        (
            Unread::Playtime,
            &[
                ("playtime", "Playtime"),
                ("last_played", "Last played"),
                ("score", "Score"),
            ],
        ),
        (Unread::AppInfo, &[("updated", "Last update")]),
        (
            Unread::Achievements,
            &[("achievements", "Achievement progress")],
        ),
    ];
    let order = "The list is sorted by what could not be read";
    let list = |options: &[&str]| pc.bnh(&[&["list", "--json"], options].concat());
    let every = sources.iter().flat_map(|(_, columns)| *columns);
    let mut every: Vec<&str> = every.map(|(id, _)| *id).collect();
    // Only games on the wishlist have a price.
    every.extend(["price", "discount"]);
    for (id, _) in super::sort_fields() {
        assert!(every.contains(&id), "{id} has no source here");
        assert!(!list(&["--sort", id]).err.contains(order), "{id}");
    }
    for (source, columns) in sources {
        pc.with_unread(source, || {
            for id in &every {
                let run = list(&["--sort", id]);
                assert_eq!(run.ids().len(), 4, "{source:?}: {id}");
                let label = columns.iter().find(|(c, _)| c == id).map(|(_, l)| *l);
                let said = label.map(|label| format!("{order} ({label})"));
                let right = match &said {
                    Some(said) => run.err.matches(said.as_str()).count() == 1,
                    None => !run.err.contains(order),
                };
                assert!(right, "{source:?}: {id}: {}", run.err);
                let cut = list(&["--sort", id, "--limit", "3"]);
                assert_eq!(cut.code, u8::from(said.is_some()), "{source:?}: {id}");
                if let Some(said) = said {
                    assert!(cut.out.is_empty(), "{source:?}: {id}");
                    let which = "it is not known which games --limit keeps";
                    assert!(
                        cut.err.contains(&said) && cut.err.contains(which),
                        "{}",
                        cut.err
                    );
                }
                assert_eq!(list(&["--sort", id, "--limit", "4"]).code, 0);
            }
        });
    }
    // One game, or none, has no order.
    pc.with_unread(Unread::Notes, || {
        let run = list(&["--sort", "status", "--collection", "uc-b"]);
        assert_eq!((run.ids(), run.err.contains(order)), (vec![10], false));
        let run = list(&["--sort", "status", "--min-rating", "80"]);
        assert_eq!((run.ids().len(), run.err.contains(order)), (2, true));
    });
    pc.with_unread(Unread::Playtime, || {
        let run = list(&[
            "--sort",
            "playtime",
            "--sort",
            "name",
            "--sort",
            "last_played",
        ]);
        let said = format!("{order} (Playtime, Last played)");
        assert!(run.err.contains(&said), "{}", run.err);
    });
}

/// The score rests on what its weights count, and on nothing else.
#[test]
fn a_score_rests_on_the_sources_of_its_weights() {
    type Change = fn(&mut Weights);
    let pc = Pc::new("unread-score");
    let factors: [(Change, &[Unread]); 11] = [
        (|w| w.rating = 1, &[Unread::Cache]),
        (|w| w.reviews = 1, &[Unread::Cache]),
        (|w| w.release = 1, &[Unread::Cache]),
        (|w| w.update = 1, &[Unread::Cache, Unread::AppInfo]),
        (|w| w.unplayed = 1, &[Unread::Cache, Unread::Playtime]),
        (|w| w.idle = 1, &[Unread::Cache, Unread::Playtime]),
        (|w| w.tags = 1, &[Unread::Cache]),
        (|w| w.completion = 1, &[Unread::Cache, Unread::Achievements]),
        (|w| w.my_rating = 1, &[Unread::Notes]),
        (|w| w.status = 1, &[Unread::Notes]),
        (|w| w.discount = 1, &[]),
    ];
    let said = |source| {
        let mut said = false;
        pc.with_unread(source, || {
            let run = pc.bnh(&["list", "--sort", "score"]);
            assert_eq!(run.code, 0, "{}", run.err);
            said = run.err.contains("sorted by what could not be read (Score)");
        });
        said
    };
    for (change, sources) in factors {
        let mut weights = Weights {
            rating: 0,
            reviews: 0,
            release: 0,
            update: 0,
            unplayed: 0,
            idle: 0,
            tags: 0,
            completion: 0,
            my_rating: 0,
            status: 0,
            discount: 0,
        };
        change(&mut weights);
        pc.settings(|s| {
            s.score.weights = weights;
            s.score.tag_prefs = vec![(19, 1)];
        });
        for source in [
            Unread::Cache,
            Unread::Notes,
            Unread::Records,
            Unread::Playtime,
            Unread::AppInfo,
            Unread::Achievements,
        ] {
            let context = format!("{weights:?}: {source:?}");
            assert_eq!(said(source), sources.contains(&source), "{context}");
        }
        if weights.tags > 0 {
            pc.settings(|s| s.score.tag_prefs = Vec::new());
            assert!(!said(Unread::Cache), "no tag counts");
        }
    }
}

/// What may be in the list or missing from it, or stands for what is not known.
#[test]
fn a_list_says_what_an_unread_source_may_have_changed() {
    let mut pc = Pc::new("unread-notes");
    let list = |options: &[&str], said: &str, times: usize| {
        let run = pc.bnh(&[&["list", "--json"], options].concat());
        assert_eq!(run.code, 0, "{options:?}: {}", run.err);
        assert_eq!(
            run.err.matches(said).count(),
            times,
            "{options:?}: {}",
            run.err
        );
    };

    let entries = "The cache could not be read, so entries that are not games, or that the filter \
                   hides by tags, may be in the list";
    let shows_all = Filter {
        show_non_games: true,
        ..Filter::default()
    };
    let hides_tags = Filter {
        tag_excluded: vec![19],
        ..shows_all.clone()
    };
    for (filter, times) in [(Filter::default(), 1), (shows_all, 0), (hides_tags, 1)] {
        pc.settings(|s| s.filter = filter);
        list(&[], entries, 0);
        pc.with_unread(Unread::Cache, || list(&[], entries, times));
    }
    pc.settings(|s| s.filter = Filter::default());

    // The kept list of owned games, which is in the cache, may add games by dynamic collections.
    let members = "games of dynamic collections may be missing from the list";
    list(&[], members, 0);
    pc.with_unread(Unread::Cache, || {
        // The app reads the achievements in it too, which is no second error.
        list(&[], "Could not read the cache", 1);
        list(&[], "(×2)", 0);
        list(&[], members, 1);
        list(&["--collection", "Action Pack"], members, 0);
    });
    let unread = [Unread::AppInfo, Unread::Installed];
    for source in unread {
        pc.with_unread(source, || list(&[], members, 0));
    }
    let owned = r#"{"response":{"games":[{"appid":10},{"appid":50}]}}"#;
    pc.cache()
        .put_ok(0, Source::Owned(ACCOUNT), owned, NOW)
        .unwrap();
    list(&[], members, 0);
    let steam = pc.root.join("steam");
    let path = collections_path(&steam, ACCOUNT);
    for (option, needed) in [("4", vec![Unread::AppInfo]), ("1", unread.to_vec())] {
        // "Tagged" needs appinfo; "Dyn" lists what was not played, then what is installed.
        let content = COLLECTIONS.replace("[4]", &format!("[{option}]"));
        std::fs::write(&path, content).unwrap();
        for source in unread {
            let times = usize::from(needed.contains(&source));
            pc.with_unread(source, || list(&[], members, times));
        }
    }
    // Without dynamic collections that can be worked out nothing is missing.
    let none_dynamic = COLLECTIONS.replace("\\\"filterSpec\\\"", "\\\"noSpec\\\"");
    let no_conditions = COLLECTIONS.replace("[4]", "[]").replace("[19]", "[]");
    for content in [none_dynamic, no_conditions] {
        std::fs::write(&path, content).unwrap();
        for source in [Unread::Cache, Unread::AppInfo] {
            pc.with_unread(source, || list(&[], members, 0));
        }
    }
    std::fs::write(&path, COLLECTIONS).unwrap();
    pc.cache().remove(0, Source::Owned(ACCOUNT)).unwrap();

    let zero = "could not be read, so these values may be wrong: Score, Playtime\n";
    let show = |times: usize| {
        let run = pc.bnh(&["show", "10", "--json"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert_eq!(run.err.matches(zero).count(), times, "{}", run.err);
    };
    list(&[], zero, 0);
    show(0);
    pc.with_unread(Unread::Playtime, || {
        list(&[], zero, 1);
        show(1);
    });
    // Without the file the account may never have played, unless a kept list could tell.
    std::fs::remove_file(localconfig_path(&steam, ACCOUNT)).unwrap();
    list(&[], zero, 0);
    pc.with_unread(Unread::Cache, || list(&[], zero, 1));

    // Without a key the app uses no list of owned games.
    pc.key = None;
    pc.with_unread(Unread::Cache, || {
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!(run.code, 0, "{}", run.err);
        for said in [members, zero] {
            assert!(!run.err.contains(said), "{}", run.err);
        }
    });
}

/// Asserts that bnh does it and says this once.
fn says(pc: &Pc, args: &[&str], said: &str) -> Run {
    let run = pc.bnh(args);
    assert_eq!(run.code, 0, "{args:?}: {}", run.err);
    assert_eq!(run.err.matches(said).count(), 1, "{args:?}: {}", run.err);
    run
}

/// Asserts that bnh does not do it, and says why once.
fn refuses(pc: &Pc, args: &[&str], why: &str) {
    let run = pc.bnh(args);
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
    assert_eq!(run.err.matches(why).count(), 1, "{args:?}: {}", run.err);
}

/// Asserts that bnh lists these games, and says of nothing that it may be wrong.
fn lists(pc: &Pc, options: &[&str], ids: &[u64]) {
    let run = pc.bnh(&[&["list", "--json"], options].concat());
    assert_eq!(run.ids(), ids, "{options:?}: {}", run.err);
    for doubt in [
        "may be wrong:",
        "may be missing",
        "may be in the list",
        "is not right",
    ] {
        assert!(!run.err.contains(doubt), "{options:?}: {}", run.err);
    }
}

/// Steam's file knows what this computer has synced, and the kept list what Steam knew when it was
/// fetched, so either may have the newer playtime.
#[test]
fn a_playtime_rests_on_the_file_and_on_the_kept_list() {
    let pc = Pc::new("both-playtimes");
    pc.keep(0, Source::Owned(ACCOUNT), OWNED);
    let by_playtime = ["--sort", "playtime", "--limit", "2"];
    lists(&pc, &["--unplayed"], &[40]);
    lists(&pc, &by_playtime, &[10, 20]);
    let minutes = |run: Run| run.json()["game"]["playtime_minutes"].clone();
    assert_eq!(minutes(pc.bnh(&["show", "20", "--json"])), 600);

    let limited = [&["list"][..], &by_playtime].concat();
    let order = "The list is sorted by what could not be read (Playtime), so it is not known";
    pc.with_unread(Unread::Cache, || {
        let why = "The cache could not be read, so the list cannot be filtered";
        refuses(&pc, &["list", "--unplayed"], why);
        refuses(&pc, &limited, order);
        let wrong = "The cache could not be read, so these values may be wrong: Score, Playtime\n";
        assert_eq!(minutes(says(&pc, &["show", "20", "--json"], wrong)), 0);
        let wrong = "these values may be wrong: Score, Playtime, Last played\n";
        says(&pc, &["show", "10"], wrong);
    });
    pc.with_unread(Unread::Playtime, || {
        let why = "The playtime could not be read, so the list cannot be filtered";
        refuses(&pc, &["list", "--unplayed"], why);
        refuses(&pc, &limited, order);
        let wrong = "The playtime could not be read, so these values may be wrong: \
                     Score, Playtime, Last played\n";
        assert_eq!(minutes(says(&pc, &["show", "20", "--json"], wrong)), 600);
        // "Dyn" has the games never played.
        let why = "The playtime could not be read, so it is not known which games are in the \
                   chosen dynamic collection";
        refuses(&pc, &["list", "--collection", "Dyn"], why);
        says(
            &pc,
            &["list", "--collection", "Action Pack"],
            "these values may be wrong",
        );
        let members =
            "The playtime could not be read, so games of dynamic collections may be missing";
        says(&pc, &["list"], members);
    });
}

/// The app uses what it fetched with the key only when it has the key. A keyring that is locked, as
/// from cron, must not pass for having none.
#[test]
fn what_was_fetched_with_a_key_that_cannot_be_read_is_not_passed_over() {
    let mut pc = Pc::new("locked-key");
    let steam = pc.root.join("steam");
    std::fs::create_dir_all(steam.join("steamapps")).unwrap();
    let library = steam.join("steamapps/libraryfolders.vdf");
    std::fs::write(library, "\"libraryfolders\" { }").unwrap();
    let manifest = "\"AppState\" { \"appid\" \"50\" \"StateFlags\" \"4\" }";
    std::fs::write(steam.join("steamapps/appmanifest_50.acf"), manifest).unwrap();
    // "Dyn" has the installed games instead.
    let collections = COLLECTIONS.replace("[4]", "[1]");
    std::fs::write(collections_path(&steam, ACCOUNT), collections).unwrap();

    // Without anything that was kept, the key would change nothing.
    pc.locked = true;
    lists(&pc, &["--unplayed"], &[20, 40]);
    lists(&pc, &["--sort", "playtime", "--limit", "2"], &[10, 30]);
    let stats = pc.bnh(&["stats"]);
    assert!(!stats.err.contains("may be missing"), "{}", stats.err);

    pc.locked = false;
    pc.keep(0, Source::Owned(ACCOUNT), OWNED);
    let fetched = Source::Achievements(ACCOUNT, Lang::En);
    pc.keep(20, fetched, FETCHED);
    lists(&pc, &[], &[30, 10, 20, 50, 40]);
    lists(&pc, &["--unplayed"], &[40]);
    pc.settings(|s| s.filter.achievements_min = Some(1));
    lists(&pc, &[], &[20]);

    pc.locked = true;
    let why = "The API key could not be read, so the list cannot be filtered";
    refuses(&pc, &["list"], why);
    refuses(&pc, &["list", "--unplayed", "--no-filter"], why);
    pc.settings(|s| s.filter = Filter::default());
    let args = ["list", "--sort", "playtime", "--limit", "2"];
    refuses(&pc, &args, "sorted by what could not be read (Playtime)");
    refuses(&pc, &args, "Could not read the API key: no answer");
    let args = ["list", "--sort", "achievements", "--limit", "2"];
    refuses(
        &pc,
        &args,
        "sorted by what could not be read (Achievement progress)",
    );
    let members = "The API key could not be read, so games of dynamic collections may be missing";
    says(&pc, &["list"], members);
    let wrong = "The API key could not be read, so these values may be wrong: Score, Playtime";
    says(&pc, &["list"], wrong);
    says(&pc, &["show", "20"], wrong);
    let unlocks =
        "The API key could not be read, so achievements may be missing from the statistics";
    says(&pc, &["stats", "--period", "all"], unlocks);
    // The rest of the filter does not rest on it.
    says(
        &pc,
        &["list", "--tag", "Action", "--min-rating", "65"],
        wrong,
    );

    // The list has the names of games that the store data does not have, and only those matter.
    pc.settings(|s| s.filter.name_query = "a".into());
    assert_eq!(pc.bnh(&["list", "--json"]).ids(), [10, 20]);
    pc.cache().remove(10, Source::StoreItems(Lang::En)).unwrap();
    let named = OWNED.replace("\"appid\":10,", "\"appid\":10,\"name\":\"Ten\",");
    pc.keep(0, Source::Owned(ACCOUNT), &named);
    pc.settings(|s| s.filter.name_query = "ten".into());
    refuses(&pc, &["list"], why);
    says(
        &pc,
        &["list", "--no-filter"],
        "sorted by what could not be read (Name)",
    );
    pc.locked = false;
    lists(&pc, &[], &[10]);

    // Without a key, or a store for one, the app uses neither: nothing is missing.
    pc.settings(|s| s.filter = Filter::default());
    pc.key = None;
    lists(&pc, &["--unplayed"], &[20, 40]);
    let mut env = pc.env_with(Access::ReadOnly);
    env.key_store = Box::new(NoSecretService {
        missing: true,
        waits: true,
    });
    let args = ["bnh", "list", "--unplayed"].map(OsString::from);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = super::run(args.into_iter(), env, &mut out, &mut err);
    let err = String::from_utf8(err).unwrap();
    assert_eq!(code, 0, "{err}");
    assert!(!err.contains("could not be read"), "{err}");
}

/// The factors that are left are averaged, so there is a score without them too.
#[test]
fn a_score_without_all_its_sources_is_said_to_be_wrong() {
    let pc = Pc::new("score-value");
    pc.settings(|s| {
        s.filter.show_non_games = true;
        s.score.weights.my_rating = 3;
    });
    let commands = [
        &["list", "--json", "--sort", "playtime"][..],
        &["list", "--csv"],
        &["show", "10"],
        &["show", "10", "--json"],
    ];
    let wrong = "these values may be wrong";
    for args in commands {
        assert!(!pc.bnh(args).err.contains(wrong), "{args:?}");
    }
    for (source, reason) in [
        (Unread::Cache, "The cache could not be read"),
        (Unread::Notes, "The notes could not be read"),
    ] {
        pc.with_unread(source, || {
            for args in commands {
                says(&pc, args, &format!("{reason}, so {wrong}: Score"));
            }
        });
    }
    pc.settings(|s| {
        s.score.weights.my_rating = 0;
        s.score.weights.status = 0;
    });
    pc.with_unread(Unread::Notes, || {
        for args in commands {
            assert!(!pc.bnh(args).err.contains(wrong), "{args:?}");
        }
    });
}

/// Writes tags of a game as Steam's appinfo data has them.
fn write_shard(steam: &Path, number: u8, appid: u32) -> PathBuf {
    let path = steam.join(format!("appcache/appinfo/appinfo_{number:02}.vdf"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let shard = crate::steam::appinfo::tests::tagged_shard(number, appid, 19);
    std::fs::write(&path, shard).unwrap();
    path
}

/// Tags come from appinfo first, so a game without store data may have them only there.
#[test]
fn tags_rest_on_appinfo_too() {
    let pc = Pc::new("appinfo-tags");
    pc.cache().remove(20, Source::StoreItems(Lang::En)).unwrap();
    let shard = write_shard(&pc.root.join("steam"), 1, 20);
    let hides = |s: &mut Settings| s.filter.tag_excluded = vec![19];
    lists(&pc, &["--tag", "Action"], &[10, 40, 20]);
    pc.settings(hides);
    lists(&pc, &[], &[30]);
    pc.settings(|s| s.filter = Filter::default());

    std::fs::write(shard, "junk").unwrap();
    let reason = "appinfo data could not be read in full, so";
    let why =
        format!("{reason} the list cannot be filtered by features, hardware, languages, tags");
    refuses(&pc, &["list", "--tag", "Action"], &why);
    says(
        &pc,
        &["list", "--sort", "tags"],
        "sorted by what could not be read (Tags)",
    );
    // The tags of the store are the same, so nothing is missing with them.
    lists(&pc, &["--tag", "Action", "--collection", "uc-b"], &[10]);
    pc.settings(hides);
    let hidden = "games that the filter hides by tags may be in the list";
    let run = says(&pc, &["list", "--json"], &format!("{reason} {hidden}"));
    assert_eq!(run.ids(), [30, 20]);
    let run = pc.bnh(&["list", "--json", "--no-filter"]);
    assert!(!run.err.contains(hidden), "{}", run.err);
}

/// Games without an appinfo entry are normal, so one that is not understood is only about its own app.
#[test]
fn an_appinfo_entry_that_is_not_understood_counts_only_for_its_game() {
    use crate::steam::appinfo::tests::half_understood_shard;
    let pc = Pc::new("appinfo-entry");
    pc.keep(0, Source::Owned(ACCOUNT), OWNED);
    pc.cache().remove(30, Source::StoreItems(Lang::En)).unwrap();
    let shard = write_shard(&pc.root.join("steam"), 1, 10);
    // App 999 is in no list.
    for other in [false, true] {
        if other {
            std::fs::write(&shard, half_understood_shard(1, 10, 19, 999)).unwrap();
        }
        lists(&pc, &["--tag", "Action"], &[10, 20, 40]);
        lists(&pc, &["--collection", "Tagged"], &[10]);
        lists(&pc, &["--sort", "updated", "--limit", "2"], &[10, 20]);
        lists(&pc, &[], &[10, 20, 40, 30]);
    }

    // Without store data its tags could only be in appinfo.
    pc.cache().remove(20, Source::StoreItems(Lang::En)).unwrap();
    std::fs::write(&shard, half_understood_shard(1, 10, 19, 20)).unwrap();
    let unread = "appinfo data could not be read in full, so";
    for options in [["--tag", "Action"], ["--collection", "Tagged"]] {
        refuses(&pc, &[&["list"], &options[..]].concat(), unread);
    }
    let limited = ["list", "--sort", "updated", "--limit", "2"];
    refuses(&pc, &limited, "Last update");
    let missing = "games of dynamic collections may be missing";
    says(&pc, &["list", "--json"], missing);
}

/// One file of many that cannot be read, such as one that Steam has locked, leaves the source in
/// place without the games in it.
#[test]
fn a_source_that_was_read_in_part_does_not_pass_for_all_of_it() {
    use crate::steam::achievements::tests::{sample_schema, sample_user};
    let pc = Pc::new("in-part");
    let steam = pc.root.join("steam");
    pc.keep(0, Source::Owned(ACCOUNT), OWNED);
    // "Dyn" has the installed games instead.
    let collections = COLLECTIONS.replace("[4]", "[1]");
    std::fs::write(collections_path(&steam, ACCOUNT), collections).unwrap();
    let write = |path: &str, content: &[u8]| {
        let path = steam.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    };
    write("steamapps/libraryfolders.vdf", b"\"libraryfolders\" { }");
    let mut files = Vec::new();
    for (number, id) in [(1, 10), (2, 20)] {
        let schema = format!("appcache/stats/UserGameStatsSchema_{id}.bin");
        write(&schema, &sample_schema());
        let user = format!("appcache/stats/UserGameStats_{ACCOUNT}_{id}.bin");
        let manifest = format!("\"AppState\" {{ \"appid\" \"{id}\" \"StateFlags\" \"4\" }}");
        files = vec![
            write(
                &format!("steamapps/appmanifest_{id}.acf"),
                manifest.as_bytes(),
            ),
            write(&user, &sample_user()),
            write_shard(&steam, number, id),
        ];
    }
    let achieved = |s: &mut Settings| s.filter.achievements_min = Some(1);
    let updated = |s: &mut Settings| s.filter.updated_within = Some(1);
    lists(&pc, &["--installed"], &[10, 20]);
    lists(&pc, &["--collection", "Tagged"], &[10, 20]);
    lists(&pc, &["--collection", "Dyn"], &[10, 20]);
    // Neither looks at the playtime.
    pc.with_unread(Unread::Playtime, || {
        for name in ["Tagged", "Dyn"] {
            let run = pc.bnh(&["list", "--json", "--collection", name]);
            assert_eq!(run.ids(), [10, 20], "{name}");
        }
    });
    pc.settings(achieved);
    lists(&pc, &[], &[10, 20]);
    pc.settings(|s| s.filter = Filter::default());

    // A folder cannot be read as a file, as one that another program has locked.
    for path in &files {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
    }
    let install = "install data could not be read in full, so";
    let achievements = "The achievements could not be read in full, so";
    let appinfo = "appinfo data could not be read in full, so";
    refuses(
        &pc,
        &["list", "--installed"],
        &format!("{install} the list cannot be filtered"),
    );
    let file = "The install data of 1 game could not be read";
    refuses(&pc, &["list", "--installed"], file);
    // It is not about this game.
    lists(&pc, &["--installed", "--collection", "uc-b"], &[10]);
    let chosen = "it is not known which games are in the chosen dynamic collection";
    refuses(
        &pc,
        &["list", "--collection", "Dyn"],
        &format!("{install} {chosen}"),
    );
    refuses(
        &pc,
        &["list", "--collection", "Tagged"],
        &format!("{appinfo} {chosen}"),
    );
    let run = says(
        &pc,
        &["list", "--json"],
        "so games of dynamic collections may be missing",
    );
    assert_eq!(run.ids(), [30, 10, 20, 40]);
    assert!(run.err.contains(file), "{}", run.err);
    for (change, reason) in [
        (achieved as fn(&mut Settings), achievements),
        (updated, appinfo),
    ] {
        pc.settings(change);
        let why = format!("{reason} the list cannot be filtered");
        refuses(&pc, &["list"], &why);
        pc.settings(|s| s.filter = Filter::default());
    }
    let sorted = ["list", "--sort", "achievements"];
    says(
        &pc,
        &sorted,
        "sorted by what could not be read (Achievement progress)",
    );
    let missing = format!("{achievements} achievements may be missing from the statistics");
    let stats = says(&pc, &["stats", "--json", "--period", "all"], &missing).json();
    assert_eq!(stats["achievements"]["games"].as_array().unwrap().len(), 1);

    // What the cache has in place of it may be older.
    let wrong = "these values may be wrong";
    for id in ["10", "20"] {
        assert!(!pc.bnh(&["show", id]).err.contains(wrong), "{id}");
    }
    let news = r#"{"appnews":{"newsitems":[{"gid":"1","title":"T","url":"","date":1700000000,"feedname":"steam_community_announcements"}]}}"#;
    for id in [10, 20] {
        pc.keep(id, Source::Achievements(ACCOUNT, Lang::En), FETCHED);
        pc.keep(id, Source::News, news);
    }
    assert!(!pc.bnh(&["show", "10"]).err.contains(wrong));
    says(
        &pc,
        &["show", "20"],
        &format!("{appinfo} {wrong}: Last update\n"),
    );
    says(
        &pc,
        &["show", "20"],
        &format!("{achievements} {wrong}: Achievement progress\n"),
    );
}

/// What no other test here holds: a backup without a part of the data is not made, the filter by
/// friends says that it is not applied, and what is not there yet is no failure.
#[test]
fn unread_sources_in_a_backup_and_missing_ones_in_a_list() {
    let pc = Pc::new("unread-rest");
    for (source, why) in [
        (Unread::Notes, "Could not open the notes file"),
        (
            Unread::Records,
            "Could not read the playtime and price records",
        ),
    ] {
        let path = pc.root.join("backup.json");
        pc.with_unread(source, || {
            let run = pc.bnh(&["export", "--out", path.to_str().unwrap()]);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{source:?}");
            assert!(run.err.contains(why), "{source:?}: {}", run.err);
        });
        assert!(!path.exists(), "{source:?}");
    }

    pc.settings(|s| s.filter.friends = vec![222]);
    pc.with_unread(Unread::Cache, || {
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!(run.ids().len(), 4);
        let said = "so the “Friends” filter leaves it out";
        assert!(run.err.contains(said), "{}", run.err);
    });

    std::fs::remove_file(pc.data().join("cache.sqlite")).unwrap();
    pc.settings(|s| {
        s.filter = Filter {
            min_rating: Some(80),
            year_from: Some(2000),
            achievements_min: Some(1),
            ..Filter::default()
        }
    });
    let run = pc.bnh(&["list", "--json"]);
    assert_eq!(run.ids(), [0_u64; 0], "nothing was fetched yet");
    let run = pc.bnh(&["list", "--json", "--no-filter", "--limit", "3"]);
    assert_eq!(run.ids().len(), 3);
    assert!(!run.err.contains("could not be read"), "{}", run.err);
}

/// The statistics count the achievements of the local files, and those the app fetched with a key.
#[test]
fn stats_do_not_pass_unread_achievements_for_none() {
    let mut pc = Pc::new("unread-unlocks");
    let commands = [&["stats"][..], &["stats", "--json"], &["stats", "--csv"]];
    let may_miss =
        "The cache could not be read, so achievements may be missing from the statistics";
    pc.with_unread(Unread::Achievements, || {
        for args in commands {
            let run = pc.bnh(args);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?}");
            let why = "The achievements could not be read, so the statistics cannot count them";
            assert!(run.err.contains(why), "{args:?}: {}", run.err);
        }
    });
    let check = |pc: &Pc, times: usize| {
        for args in commands {
            let run = pc.bnh(args);
            assert_eq!(run.code, 0, "{args:?}: {}", run.err);
            assert_eq!(run.err.matches(may_miss).count(), times, "{}", run.err);
        }
    };
    check(&pc, 0);
    pc.with_unread(Unread::Cache, || check(&pc, 1));
    pc.key = None;
    pc.with_unread(Unread::Cache, || check(&pc, 0));
}

#[test]
fn an_account_that_replaces_the_chosen_one_is_said() {
    let pc = Pc::new("account-gone");
    let said = "The account chosen in the app (ID 7) is not on this computer. \
                \u{201c}Persona Two\u{201d} (ID 2) is used instead";
    let count = |args: &[&str]| {
        let run = pc.bnh(args);
        assert_eq!(run.code, 0, "{args:?}: {}", run.err);
        run.err.matches(said).count()
    };
    let commands = [&["list"][..], &["stats"], &["show", "10"]];
    for (saved, times) in [(Some(7), 1), (Some(ACCOUNT), 0), (None, 0)] {
        pc.settings(|s| s.account_id = saved);
        for args in commands {
            assert_eq!(count(args), times, "{saved:?}: {args:?}");
        }
    }
    pc.settings(|s| s.account_id = Some(7));
    for account in ["1", "2"] {
        for args in commands {
            let args = [args, &["--account", account]].concat();
            assert_eq!(count(&args), 0, "{args:?}");
        }
    }
    assert_eq!(count(&["accounts"]), 0, "it shows no data of an account");
    assert_eq!(pc.bnh(&["list", "--account", "7"]).code, 1);
    // Also when the command fails: it may be for the other account.
    let failed = pc.bnh(&["list", "--collection", "Nothing"]);
    assert_eq!((failed.code, failed.err.matches(said).count()), (1, 1));
    let german = pc.bnh(&["stats", "--lang", "de"]);
    assert!(german.err.contains("Der in der App"), "{}", german.err);
}

/// The conditions a view or the app saved count like the options.
#[test]
fn saved_conditions_on_unread_data_fail_too() {
    type Change = fn(&mut Filter);
    let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    let pc = Pc::new("unread-saved");
    let local = localconfig_path(&pc.root.join("steam"), ACCOUNT);
    let check = |filter: Filter, said: &str| {
        pc.settings(|s| s.filter = filter.clone());
        let run = pc.bnh(&["list"]);
        assert_eq!(run.code, 1, "{filter:?}: {}", run.err);
        assert_eq!(run.err.matches(said).count(), 1, "{}", run.err);
    };
    let of = |change: Change| {
        let mut filter = Filter::default();
        change(&mut filter);
        filter
    };
    std::fs::write(&local, "{{{").unwrap();
    for change in [
        (|f| f.hours_min = Some(1)) as Change,
        |f| f.hours_max = Some(1),
        |f| f.unplayed_only = true,
    ] {
        check(of(change), "The playtime could not be read");
    }
    let junk = "not a database, long enough to tell";
    std::fs::write(pc.data().join("notes.sqlite"), junk).unwrap();
    for change in [
        (|f| f.queued_only = true) as Change,
        |f| f.at_target_only = true,
        |f| f.my_tags = vec!["Deck".into()],
    ] {
        check(of(change), "The notes could not be read");
    }
    for (finished_from, finished_to) in [(day, None), (None, day)] {
        let filter = Filter {
            finished_from,
            finished_to,
            ..Filter::default()
        };
        check(filter, "The notes could not be read");
    }

    let at_low = of(|f| f.at_low_only = true);
    let records = pc.data().join("history.sqlite");
    let said = "The price records could not be read";
    let list = |ids: &[u64]| {
        let run = pc.bnh(&["list", "--json"]);
        assert_eq!(run.ids(), ids);
        assert!(!run.err.contains(said), "{}", run.err);
    };
    pc.settings(|s| {
        s.filter = at_low.clone();
        s.collection = CollectionChoice::Wishlist;
    });
    list(&[70]);
    // From before there were store regions: bnh cannot read its prices.
    let old = rusqlite::Connection::open(&records).unwrap();
    old.execute_batch("ALTER TABLE prices RENAME COLUMN region TO area")
        .unwrap();
    drop(old);
    check(at_low.clone(), said);
    std::fs::write(&records, junk).unwrap();
    check(at_low, said);
    // Only games on the wishlist have prices, so this list is empty with the records too.
    pc.settings(|s| s.collection = CollectionChoice::AllCollections);
    list(&[]);
    pc.settings(|s| s.collection = CollectionChoice::Wishlist);
    std::fs::remove_file(&records).unwrap();
    list(&[]);
}

/// What the filter hides is in the notes; the rest of the list is right without them.
#[test]
fn a_list_says_when_the_filter_could_not_hide_games_by_notes() {
    let pc = Pc::new("hidden-by-notes");
    let notes = pc.data().join("notes.sqlite");
    let readable = std::fs::read(&notes).unwrap();
    let said = "The notes could not be read, so games that the filter hides by status or your \
                own tags may be in the list";
    let by_status = Filter {
        hidden_statuses: vec![NoteStatus::Playing],
        ..Filter::default()
    };
    let by_tag = Filter {
        my_tags_excluded: vec!["Deck".into()],
        ..Filter::default()
    };
    let every = [30, 10, 20, 40];
    for (filter, ids) in [
        (Filter::default(), &every[..]),
        (by_status, &[30, 20, 40]),
        (by_tag, &[30, 20, 40]),
    ] {
        let hides = filter != Filter::default();
        pc.settings(|s| s.filter = filter);
        let list = |args: &[&str], ids: &[u64], times: usize| {
            let run = pc.bnh(&[&["list", "--json"], args].concat());
            assert_eq!(run.ids(), ids, "{args:?}");
            assert_eq!(run.err.matches(said).count(), times, "{}", run.err);
        };
        list(&[], ids, 0);
        std::fs::write(&notes, "not a database, long enough to tell").unwrap();
        list(&[], &every, usize::from(hides));
        list(&["--no-filter"], &every, 0);
        let failed = pc.bnh(&["list", "--queue"]);
        assert_eq!((failed.code, failed.err.contains(said)), (1, false));
        std::fs::remove_file(&notes).unwrap();
        list(&[], &every, 0);
        std::fs::write(&notes, &readable).unwrap();
    }
}

/// Without the records the totals would be wrong, and without the notes no game is finished: what
/// is left would pass for all.
#[test]
fn stats_fail_when_the_records_or_the_notes_cannot_be_read() {
    let pc = Pc::new("stats-unread");
    let commands = [&["stats"][..], &["stats", "--json"], &["stats", "--csv"]];
    for (name, why) in [
        (
            "history.sqlite",
            "The playtime and price records could not be read, so there are no statistics",
        ),
        (
            "notes.sqlite",
            "The notes could not be read, so the statistics cannot count the finished games",
        ),
    ] {
        let path = pc.data().join(name);
        std::fs::write(&path, "not a database, long enough to tell").unwrap();
        for args in commands {
            let run = pc.bnh(args);
            assert_eq!((run.code, run.out.as_str()), (1, ""), "{name}: {args:?}");
            for said in [why, "file is not a database"] {
                assert_eq!(run.err.matches(said).count(), 1, "{args:?}: {}", run.err);
            }
        }
        // These are not stopped by it.
        for args in [&["show", "10"][..], &["list"]] {
            assert_eq!(pc.bnh(args).code, 0, "{name}: {args:?}");
        }
        std::fs::remove_file(&path).unwrap();
        for args in commands {
            assert_eq!(pc.bnh(args).code, 0, "{name}: {args:?}: no file yet");
        }
    }
}

/// Which games are hidden is in the collections file; the rest of the list is right without it.
#[test]
fn the_library_says_when_hidden_games_are_not_known() {
    let pc = Pc::new("hidden-unknown");
    let path = collections_path(&pc.root.join("steam"), ACCOUNT);
    let owned = r#"{"response":{"games":[{"appid":10},{"appid":60}]}}"#;
    let cache = pc.cache();
    cache.put_ok(0, Source::Owned(ACCOUNT), owned, NOW).unwrap();
    drop(cache);
    let said = "The collections could not be read, so games hidden in Steam may be in the list";
    let list = |args: &[&str], ids: &[u64], times: usize| {
        let run = pc.bnh(args);
        assert_eq!(run.ids(), ids, "{args:?}");
        assert_eq!(run.err.matches(said).count(), times, "{}", run.err);
    };
    let library = ["list", "--json", "--library"];
    list(&library, &[10], 0);
    std::fs::write(&path, "not json").unwrap();
    list(&library, &[10, 60], 1);
    // The wishlist shows hidden games anyway.
    let wishlist = pc.bnh(&["list", "--json", "--wishlist"]);
    assert_eq!((wishlist.code, wishlist.err.contains(said)), (0, false));
    // Without the file there are no collections, so nothing is hidden.
    std::fs::remove_file(&path).unwrap();
    list(&library, &[10, 60], 0);
}

/// A key that could not be read says nothing about the list, which may well have been kept.
#[test]
fn a_kept_list_is_not_said_to_be_missing_when_the_key_cannot_be_read() {
    let pc = Pc::new("key-error");
    let owned = r#"{"response":{"games":[{"appid":10}]}}"#;
    let cache = pc.cache();
    cache.put_ok(0, Source::Owned(ACCOUNT), owned, NOW).unwrap();
    drop(cache);
    let mut env = pc.env_with(Access::ReadOnly);
    env.key_store = Box::new(NoSecretService {
        missing: false,
        waits: false,
    });
    let args = ["bnh", "list", "--library"].map(OsString::from);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = super::run(args.into_iter(), env, &mut out, &mut err);
    let err = String::from_utf8(err).unwrap();
    let reason = "Could not read the API key: no answer\n";
    assert_eq!((code, err.matches(reason).count()), (1, 1), "{err}");
    assert!(!err.contains("has not kept"), "{err}");
}

#[test]
fn other_output_errors_are_said() {
    let pc = Pc::new("full");
    let mut err = Vec::new();
    let code = pc.bnh_into(&["accounts"], &mut FullDisk, &mut err);
    assert_eq!(code, 1);
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("disk full"), "{err}");
}

#[test]
fn views_that_differ_only_in_case_need_the_exact_name() {
    let pc = Pc::new("views");
    pc.settings(|s| {
        let view = |name: &str| View {
            name: name.into(),
            sort: vec![key(SortField::Name, true)],
            ..View::default()
        };
        s.views = vec![view("Backlog"), view("backlog")];
    });
    let run = pc.bnh(&["list", "--view", "BACKLOG"]);
    assert_eq!(run.code, 1);
    assert!(
        run.err.contains("Use the exact name: Backlog, backlog"),
        "{}",
        run.err
    );
    assert_eq!(pc.bnh(&["list", "--json", "--view", "backlog"]).code, 0);
}

#[test]
fn problems_of_the_environment_are_said_by_data_commands_once() {
    let pc = Pc::new("env");
    let run = |args: &[&str], steam: bool| {
        let args = std::iter::once("bnh")
            .chain(args.iter().copied())
            .map(OsString::from);
        let mut env = pc.env_with(Access::ReadOnly);
        let mut problems = vec![EnvProblem::NoUserFolder];
        if !steam {
            env.steam_root = None;
            problems.push(EnvProblem::Steam(SteamError::NotInstalled));
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = super::run_in(args, (env, problems), &mut out, &mut err);
        (code, String::from_utf8(err).unwrap())
    };
    let no_folder = crate::t!("env.no_user_folder");
    for args in [&["--help"][..], &["--version"]] {
        assert_eq!(run(args, true), (0, String::new()), "{args:?}");
    }
    let (code, err) = run(&["lst"], true);
    assert_eq!(code, 2);
    assert!(!err.contains(&no_folder), "{err}");
    let (code, err) = run(&["accounts", "--lang", "de"], true);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        err.matches(&crate::i18n::with_lang(Lang::De, || crate::t!(
            "env.no_user_folder"
        )))
        .count(),
        1,
        "{err}"
    );
    let (code, err) = run(&["list"], false);
    assert_eq!(code, 1, "{err}");
    let not_installed = crate::t!("steam.not_installed");
    assert_eq!(err.matches(&not_installed).count(), 1, "{err}");
    assert_eq!(err.matches(&no_folder).count(), 1, "{err}");
    // Another language than the saved one: the app's own message is not said again in it.
    let (_, err) = run(&["list", "--lang", "de"], false);
    let (de_steam, de_folder) = crate::i18n::with_lang(Lang::De, || {
        (
            crate::t!("steam.not_installed"),
            crate::t!("env.no_user_folder"),
        )
    });
    let lines = err.matches(&not_installed).count() + err.matches(&de_steam).count();
    assert_eq!(lines, 1, "{err}");
    assert_eq!(err.matches(&de_folder).count(), 1, "{err}");
}

#[test]
fn text_output_has_no_control_characters() {
    let pc = Pc::new("escape");
    let name = "Bad\u{1b}[31mName\u{9b}2J\nLine";
    let body = store_item(20, name, &[19], 70, 1_600_000_000);
    pc.cache()
        .put_ok(20, Source::StoreItems(Lang::En), &body, NOW)
        .unwrap();
    let mut notes = NotesStore::open(&pc.data().join("notes.sqlite")).unwrap();
    let change = NoteChange {
        text: Some(Some("note\u{1b}]0;title\u{7}\r\nend".into())),
        ..NoteChange::default()
    };
    notes.change(ACCOUNT, &[20], &change, NOW).unwrap();
    drop(notes);
    for args in [&["list", "--no-filter"][..], &["show", "20"]] {
        let run = pc.bnh(args);
        assert_eq!(run.code, 0, "{args:?}: {}", run.err);
        assert!(
            !run.out.chars().any(|c| c.is_control() && c != '\n'),
            "{args:?}: {:?}",
            run.out
        );
        assert!(
            run.out.contains("Bad [31mName 2J Line"),
            "{args:?}: {}",
            run.out
        );
        assert!(!run.out.contains("\nLine"), "{args:?}");
    }
    assert!(pc.bnh(&["show", "20"]).out.contains("note ]0;title   end"));
    let missing = pc.bnh(&["list", "--collection", "x\u{1b}[2J\ny"]);
    assert_eq!(missing.code, 1);
    assert!(
        !missing.err.chars().any(|c| c.is_control() && c != '\n'),
        "{:?}",
        missing.err
    );
    assert!(missing.err.contains("x [2J y"), "{}", missing.err);
    // JSON keeps the value, with every control character escaped.
    for args in [
        &["show", "20", "--json"][..],
        &["list", "--json", "--no-filter"],
    ] {
        let run = pc.bnh(args);
        assert!(
            !run.out.chars().any(|c| c.is_control() && c != '\n'),
            "{:?}",
            run.out
        );
    }
    let json = pc.bnh(&["show", "20", "--json"]).json();
    assert_eq!(json["game"]["name"], name);
    assert!(json["game"]["note"].as_str().unwrap().contains('\u{7}'));
    // CSV keeps line breaks, in quotes, and drops the other control characters.
    for args in [
        &["show", "20", "--csv"][..],
        &["list", "--csv", "--no-filter"],
    ] {
        let csv = pc.bnh(args).out;
        assert!(csv.contains("\"Bad [31mName 2J\nLine\""), "{csv:?}");
        assert!(
            !csv.chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n')),
            "{csv:?}"
        );
    }
    let csv = pc.bnh(&["show", "20", "--csv"]).out;
    assert!(csv.contains("\"note ]0;title \r\nend\""), "{csv:?}");
}

#[test]
fn show_stats_and_accounts() {
    let pc = Pc::new("show");
    let shown = pc.bnh(&["show", "70", "--json"]).json();
    assert_eq!(shown["schema"], 1);
    assert_eq!(shown["game"]["name"], "Wished");
    assert_eq!(shown["game"]["price_cents"], 8000);
    assert_eq!(shown["region"], "TW");
    assert_eq!(
        shown["prices"],
        json!([
            {"at": NOW - 86_400, "price_cents": 26800, "original_price_cents": 26800, "discount_percent": 0},
            {"at": NOW, "price_cents": 8000, "original_price_cents": 26800, "discount_percent": 70},
        ])
    );
    let text = pc.bnh(&["show", "10"]);
    assert_eq!(text.code, 0, "{}", text.err);
    assert!(text.out.starts_with("Alpha (10)\n"), "{}", text.out);
    assert!(text.out.contains("line one, \"two\""), "{}", text.out);
    assert!(text.out.contains("Playing"), "{}", text.out);
    let csv = pc.bnh(&["show", "10", "--csv"]);
    assert_eq!(csv.out.split("\r\n").count(), 3, "{}", csv.out);

    for period in ["days30", "days90", "all"] {
        let stats = pc.bnh(&["stats", "--json", "--period", period]).json();
        assert_eq!(stats["period"], period);
    }
    let stats = pc.bnh(&["stats", "--json", "--period", "year"]).json();
    assert_eq!(stats["schema"], 1);
    assert_eq!(stats["period"], "year");
    assert!(stats["games"].is_array());
    let price_table = crate::t!("game_history.price_table");
    assert!(pc.bnh(&["show", "70"]).out.contains(&price_table));
    assert!(!text.out.contains(&price_table), "no price records of 10");
    let stats = pc.bnh(&["stats"]);
    assert_eq!(stats.code, 0, "{}", stats.err);
    assert!(
        stats.out.starts_with("Statistics for the last 30 days\n"),
        "{}",
        stats.out
    );

    let accounts = pc.bnh(&["accounts", "--json"]).json();
    assert_eq!(
        accounts["accounts"],
        json!([
            {"account_id": 1, "steamid64": "76561197960265729", "name": "\u{6e2c}\u{8a66}\u{5e33}\u{865f}\u{4e00}", "current": false},
            {"account_id": 2, "steamid64": "76561197960265730", "name": "Persona Two", "current": true},
        ])
    );
    let table = pc.bnh(&["accounts"]);
    assert!(table.out.contains("*   2  Persona Two"), "{}", table.out);
}

/// A store that is locked does not hide the reason; that there is none is said only when a list
/// needs the key.
#[test]
fn a_key_that_cannot_be_read_is_explained() {
    let pc = Pc::new("no-secret-service");
    let run = |args: &[&str], missing| {
        let mut env = pc.env_with(Access::ReadOnly);
        env.key_store = Box::new(NoSecretService {
            missing,
            waits: true,
        });
        let args = std::iter::once("bnh").chain(args.iter().copied());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = super::run(args.map(OsString::from), env, &mut out, &mut err);
        (code, String::from_utf8(err).unwrap())
    };
    let reason = "Could not read the API key: no answer\n";
    for missing in [false, true] {
        let (code, err) = run(&["list"], missing);
        assert_eq!((code, err.contains(reason)), (0, !missing), "{err}");
    }
    for missing in [false, true] {
        let (code, err) = run(&["list", "--library"], missing);
        assert_eq!((code, err.matches(reason).count()), (1, 1), "{err}");
        assert!(err.ends_with(reason), "{err}");
    }
    pc.settings(|s| s.filter.friends = vec![222]);
    for (missing, said) in [
        (
            false,
            "The API key could not be read, so the “Friends” filter",
        ),
        (true, "Without an API key"),
    ] {
        let (code, err) = run(&["list"], missing);
        assert_eq!((code, err.contains(said)), (0, true), "{err}");
        assert_eq!(err.contains("Without an API key"), missing, "{err}");
    }
}

/// Friends are other people, and an output may be kept.
#[test]
fn show_tells_nothing_about_friends() {
    use crate::fetch::parse::{Friend, friends_to_keep};
    // Long, so that it is not in another number by chance, such as the decimals of the score.
    const FRIEND: u32 = 1_222_333_444;
    let pc = Pc::new("show-friends");
    pc.cache().put_friend_ok(FRIEND, "[10]", NOW).unwrap();
    pc.settings(|s| s.filter.friends = vec![FRIEND]);
    let list = friends_to_keep(&[Friend {
        id: FRIEND,
        name: "Ada".into(),
    }]);
    for named in [true, false] {
        let cache = pc.cache();
        match named {
            true => cache.put_ok(0, Source::Friends(ACCOUNT), &list, NOW),
            false => cache.remove(0, Source::Friends(ACCOUNT)),
        }
        .unwrap();
        drop(cache);
        for args in [&["show", "10"][..], &["show", "10", "--json"]] {
            let run = pc.bnh(args);
            assert_eq!(run.code, 0, "{}", run.err);
            for about in ["Ada", &FRIEND.to_string(), "Friends"] {
                let said = run.out.contains(about) || run.err.contains(about);
                assert!(!said, "{about}: {}{}", run.out, run.err);
            }
        }
    }
}

#[test]
fn nothing_is_written_to_the_data_folder() {
    let pc = Pc::new("ro");
    let files = |dir: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    let bytes = std::fs::read(&p).unwrap();
                    out.push((p, bytes));
                }
            }
        }
        out.sort();
        out
    };
    let before = (files(&pc.data()), files(&pc.root.join("steam")));
    for args in [
        &["list", "--view", "Played", "--sort", "name"][..],
        &["show", "70"],
        &["list", "--at-target"],
        &["list", "--queue"],
        &["stats"],
        &["accounts", "--csv"],
        &["list", "--account", "1"],
    ] {
        let run = pc.bnh(args);
        assert_eq!(run.code, 0, "{args:?}: {}", run.err);
    }
    let mut data = files(&pc.data());
    data.retain(|(path, _)| !is_leftover(path));
    assert_eq!((data, files(&pc.root.join("steam"))), before);
}
