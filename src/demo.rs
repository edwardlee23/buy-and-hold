//! Demo mode (cargo feature `demo`, never part of the installer): an invented player, with a
//! Steam folder, collections, notes and play time, who owns real Steam games, written into a fresh
//! temporary folder at every start. The API key is kept in memory only and the app has no network
//! access. The recordings in docs/ are made with it (demo/record.mjs).
//!
//! The data is in demo/library.json, in every language of the app: each game's public store facts
//! (demo/fetch-store.mjs writes them) and the invented player's side. The Steam files and
//! the cache are written by the same formats the app reads, so the demo shows what the app would
//! show for such a library. Covers are the games' own when the recorder has downloaded them into
//! the folder that COVERS_VARIABLE names, and drawn otherwise; the demo itself never downloads.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Mutex;

use chrono::NaiveDate;
use image::{ImageEncoder, Rgb, RgbImage};
use serde::Deserialize;
use serde_json::json;

use crate::cache::{Cache, Source};
use crate::days::local_day;
use crate::env::{Access, AppEnv, EnvProblem};
use crate::fetch::parse::{self, OWN_FEED};
use crate::history::{History, PlaySource, Total};
use crate::i18n::{Lang, LangChoice, set_lang, system_lang};
use crate::notes::{NoteChange, NoteStatus, NotesStore};
use crate::queue::QueueChange;
use crate::region::Region;
use crate::secrets::KeyStore;
use crate::settings::{CollectionChoice, Settings, builtin_views, save_settings};
use crate::system::process_list;
use crate::thumbs::Picture;

/// The invented library.
const LIBRARY: &str = include_str!("../demo/library.json");

/// The environment variable that picks the language of the demo (`en`, `zh-TW`, ...);
/// without it the language of Windows is used.
pub const LANG_VARIABLE: &str = "BUY_AND_HOLD_DEMO_LANG";

/// The environment variable that names a folder of downloaded covers, `<appid>.jpg` each; a
/// game without one there gets a drawn cover.
pub const COVERS_VARIABLE: &str = "BUY_AND_HOLD_DEMO_COVERS";

/// The demo account. Small numbers, as in the tests: the persona name is invented.
const ACCOUNT_ID: u32 = 1;
const STEAMID64_BASE: u64 = 76_561_197_960_265_728;

/// Covers are drawn at the size of a Steam header image.
const COVER_SIZE: (u32, u32) = (460, 215);

const DAY: i64 = 86_400;

/// A text by language; English stands in for one that Steam does not have.
#[derive(Clone, Deserialize)]
struct Text(HashMap<Lang, String>);

impl Text {
    fn get(&self, lang: Lang) -> &str {
        self.0
            .get(&lang)
            .or_else(|| self.0.get(&Lang::En))
            .map_or("", String::as_str)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Library {
    persona: Text,
    tags: Vec<TagDef>,
    games: Vec<Game>,
    wishlist: Vec<Wish>,
    friends: Vec<Friend>,
    collections: Vec<CollectionDef>,
}

#[derive(Deserialize)]
struct TagDef {
    id: u32,
    name: Text,
}

/// A game's public store facts, as demo/fetch-store.mjs found them.
#[derive(Clone, Deserialize)]
struct Store {
    name: Text,
    /// None for a game that is not out yet.
    #[serde(deserialize_with = "optional_date")]
    released: Option<NaiveDate>,
    /// Steam's user tags (GetItems' tagids), in the store's order.
    tags: Vec<u32>,
    /// Steam Deck compatibility: 0 unknown, 1 unsupported, 2 playable, 3 verified.
    deck: i32,
    /// Store category IDs (single-player, co-op, ...).
    categories: Vec<u32>,
    /// Steam's names of the supported languages (english, tchinese, ...).
    languages: Vec<String>,
    /// full, partial or none.
    controller: String,
    /// The review summary; none when it was not fetched.
    reviews: Option<u32>,
    positive: Option<u8>,
    /// Steam's review score, 1 (overwhelmingly negative) to 9 (overwhelmingly positive).
    score: Option<u8>,
    /// Players in the game when the facts were fetched; none when Steam has no count.
    #[serde(default)]
    players: Option<u32>,
    /// The developer's own latest news, the newest first; none for a game without any.
    #[serde(default)]
    news: Vec<NewsDef>,
    /// Its DLC with a name in the store, the newest first.
    #[serde(default)]
    dlc: Vec<DlcDef>,
    /// Only for a game whose achievements the demo player has.
    #[serde(default)]
    achievements: Vec<AchievementDef>,
    /// Prices by store region code (`US`, `TW`, ...), one for each language (see region).
    #[serde(default)]
    price: HashMap<String, Price>,
}

#[derive(Clone, Deserialize)]
struct DlcDef {
    id: u32,
    name: Text,
}

#[derive(Clone, Deserialize)]
struct NewsDef {
    title: String,
    /// Unix time.
    date: i64,
    /// Steam's name of the feed.
    feed: String,
    url: String,
}

#[derive(Clone, Deserialize)]
struct AchievementDef {
    /// Steam's own name for it.
    id: String,
    name: Text,
    desc: Text,
    hidden: bool,
    /// How many of all players have it, in percent, as Steam writes it.
    rate: String,
}

#[derive(Clone, Deserialize)]
struct Price {
    /// Cents before the discount.
    initial: u64,
    /// Cents after it.
    #[serde(rename = "final")]
    now: u64,
    discount: u8,
}

/// A game the demo player owns: the real game's store facts and invented play data.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Game {
    appid: u32,
    store: Store,
    hours: f64,
    /// Days ago; None for never.
    last_played: Option<i64>,
    installed: bool,
    note: Option<NoteDef>,
    /// The achievements the player has, and how many days ago each was unlocked.
    #[serde(default)]
    unlocked: HashMap<String, i64>,
    /// The DLC that GetOwnedGames gives for the player, and those that Steam has installed.
    #[serde(default)]
    dlc_owned: Vec<u32>,
    #[serde(default)]
    dlc_installed: Vec<u32>,
}

#[derive(Deserialize)]
struct NoteDef {
    status: Option<String>,
    rating: Option<u8>,
    text: Option<Text>,
    /// The player's own tags.
    #[serde(default, rename = "myTags")]
    my_tags: Vec<Text>,
}

/// A game on the demo player's wishlist.
#[derive(Deserialize)]
struct Wish {
    appid: u32,
    store: Store,
    /// Days since it was added.
    added: i64,
}

#[derive(Deserialize)]
struct Friend {
    accountid: u32,
    name: String,
    games: Vec<u32>,
}

#[derive(Deserialize)]
struct CollectionDef {
    id: String,
    name: Text,
    #[serde(default)]
    games: Vec<u32>,
    /// A dynamic collection: games with this store tag ...
    tag: Option<u32>,
    /// ... that one of these friends owns.
    #[serde(default)]
    friends: Vec<u32>,
}

fn optional_date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|text| NaiveDate::parse_from_str(&text, "%Y-%m-%d").map_err(serde::de::Error::custom))
        .transpose()
}

fn library() -> Library {
    serde_json::from_str(LIBRARY).expect("demo/library.json is valid")
}

/// The API key of the demo: in memory only, never in the Credential Manager.
pub struct MemoryKeyStore(Mutex<Option<String>>);

impl MemoryKeyStore {
    fn new(key: &str) -> Self {
        Self(Mutex::new(Some(key.to_string())))
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl KeyStore for MemoryKeyStore {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(self.slot().clone().filter(|k| !k.trim().is_empty()))
    }

    fn set(&self, key: &str) -> Result<(), String> {
        *self.slot() = Some(key.trim().to_string());
        Ok(())
    }

    fn delete(&self) -> Result<(), String> {
        *self.slot() = None;
        Ok(())
    }
}

/// The environment of the demo app: a fresh copy of the demo data in a folder of the temporary
/// folder named after this process. Looks up neither the registry nor the Credential Manager.
pub fn environment() -> (AppEnv, Vec<EnvProblem>) {
    let lang = lang_of(std::env::var(LANG_VARIABLE).ok().as_deref()).unwrap_or_else(system_lang);
    // The app shows the demo in its language from the start, and the views that come with a new
    // install are named in it when the demo is written.
    set_lang(lang);
    let temp = std::env::temp_dir();
    for old in ended_runs(&temp, process_list, std::process::id()) {
        let _ = std::fs::remove_dir_all(old);
    }
    let dir = temp.join(format!("{DEMO_PREFIX}{}", std::process::id()));
    let covers = std::env::var_os(COVERS_VARIABLE).map(std::path::PathBuf::from);
    let env = build(
        &dir,
        lang,
        chrono::Utc::now().timestamp(),
        covers.as_deref(),
    )
    .expect("the demo data is written");
    (env, Vec::new())
}

/// The start of the name of a run's folder in the temporary folder; the process id follows.
const DEMO_PREFIX: &str = "buy-and-hold-demo-";

/// The folders in temp that earlier runs of the demo left behind: named after a process that is
/// not running. Nothing else in temp is listed, and nothing at all when the list of running
/// processes is missing or does not have this process (me), as it is then not complete. The
/// folder is read before the processes are listed, so a demo that starts in between, whose
/// folder is not seen yet, never has its folder listed.
fn ended_runs(
    temp: &Path,
    processes: impl FnOnce() -> Option<Vec<(u32, String)>>,
    me: u32,
) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(temp) else {
        return Vec::new();
    };
    let runs: Vec<(u32, std::path::PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name();
            let pid = name
                .to_str()?
                .strip_prefix(DEMO_PREFIX)?
                .parse::<u32>()
                .ok()?;
            Some((pid, e.path()))
        })
        .collect();
    let running: HashSet<u32> = processes()
        .unwrap_or_default()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    if !running.contains(&me) {
        return Vec::new();
    }
    runs.into_iter()
        .filter(|(pid, _)| !running.contains(pid))
        .map(|(_, path)| path)
        .collect()
}

/// The language a code such as en or zh-TW names; None for anything else.
fn lang_of(code: Option<&str>) -> Option<Lang> {
    Lang::ALL.into_iter().find(|l| Some(l.code()) == code)
}

/// Writes the demo into dir, replacing what an earlier run left there, and returns the
/// environment that reads it: Steam in dir\steam, the app's data in dir\app, the key in memory
/// and no network. Dates are relative to now. Covers are copied from covers (only read) where it
/// has a picture for the game.
pub fn build(dir: &Path, lang: Lang, now: i64, covers: Option<&Path>) -> io::Result<AppEnv> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let lib = library();
    let steam = dir.join("steam");
    let env = AppEnv {
        root: dir.join("app"),
        steam_root: Some(steam.clone()),
        key_store: Box::new(MemoryKeyStore::new("demo")),
        access: Access::Offline,
    };
    write_steam(&steam, &lib, lang, now)?;
    write_data(&env.data_dir(), &lib, lang, now, covers).map_err(io::Error::other)?;
    Ok(env)
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

fn minutes(hours: f64) -> u64 {
    // Hours in the data have one decimal and are far below u64::MAX.
    (hours * 60.0).round() as u64
}

/// The last played time; a few hours into the day, so that the times are not all alike.
fn played_at(g: &Game, now: i64) -> Option<i64> {
    g.last_played
        .map(|days| now - days * DAY - i64::from(g.appid % 7) * 3_600)
}

/// A date at noon UTC, as a Unix time.
fn unix(date: NaiveDate) -> i64 {
    date.and_hms_opt(12, 0, 0)
        .expect("noon exists")
        .and_utc()
        .timestamp()
}

/// The Steam folder: the account, play time, collections, install state and appinfo.
fn write_steam(steam: &Path, lib: &Library, lang: Lang, now: i64) -> io::Result<()> {
    let steamid64 = STEAMID64_BASE + u64::from(ACCOUNT_ID);
    write(
        &steam.join("config").join("loginusers.vdf"),
        &format!(
            "\"users\"\n{{\n\t\"{steamid64}\"\n\t{{\n\t\t\"AccountName\"\t\t\"demo\"\n\t\t\"PersonaName\"\t\t\"{}\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t\t\"Timestamp\"\t\t\"{now}\"\n\t}}\n}}\n",
            lib.persona.get(lang)
        ),
    )?;
    let config = steam
        .join("userdata")
        .join(ACCOUNT_ID.to_string())
        .join("config");
    let apps: String = lib
        .games
        .iter()
        .map(|g| {
            let last = played_at(g, now).unwrap_or(0);
            format!(
                "\t\t\t\t\t\"{}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"{last}\"\n\t\t\t\t\t\t\"Playtime\"\t\t\"{}\"\n\t\t\t\t\t}}\n",
                g.appid,
                minutes(g.hours)
            )
        })
        .collect();
    write(
        &config.join("localconfig.vdf"),
        &format!(
            "\"UserLocalConfigStore\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\"apps\"\n\t\t\t\t{{\n{apps}\t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n"
        ),
    )?;
    write(
        &config
            .join("cloudstorage")
            .join("cloud-storage-namespace-1.json"),
        &collections_json(lib, lang, now),
    )?;
    write_installed(steam, lib)?;
    let appcache = steam.join("appcache");
    std::fs::create_dir_all(&appcache)?;
    std::fs::write(appcache.join("appinfo.vdf"), appinfo(lib))
}

/// cloud-storage-namespace-1.json: static collections list their games; dynamic ones a store tag
/// and friends (the groups of Steam's filterSpec, version 2).
fn collections_json(lib: &Library, lang: Lang, now: i64) -> String {
    let entries: Vec<serde_json::Value> = lib
        .collections
        .iter()
        .map(|c| {
            let mut value = json!({
                "id": c.id,
                "name": c.name.get(lang),
                "added": c.games,
                "removed": [],
            });
            if c.tag.is_some() || !c.friends.is_empty() {
                let mut groups: Vec<serde_json::Value> = (0..9)
                    .map(|i| json!({"rgOptions": [], "bAcceptUnion": i == 0}))
                    .collect();
                if let Some(tag) = c.tag {
                    groups[STORE_TAG_GROUP] = json!({"rgOptions": [tag], "bAcceptUnion": false});
                }
                if !c.friends.is_empty() {
                    groups[FRIEND_GROUP] = json!({"rgOptions": c.friends, "bAcceptUnion": true});
                }
                value["filterSpec"] = json!({
                    "nFormatVersion": 2,
                    "strSearchText": "",
                    "filterGroups": groups,
                    "setSuggestions": {},
                });
            }
            let key = format!("user-collections.{}", c.id);
            json!([key, {
                "key": key,
                "timestamp": now,
                "value": value.to_string(),
                "version": "1",
            }])
        })
        .collect();
    serde_json::to_string_pretty(&entries).expect("JSON values serialize")
}

/// The filter groups of a dynamic collection that hold store tags and friends.
const STORE_TAG_GROUP: usize = 4;
const FRIEND_GROUP: usize = 6;

/// steamapps\libraryfolders.vdf with the Steam folder as the only library, and an appmanifest
/// and an empty install folder for each installed game.
fn write_installed(steam: &Path, lib: &Library) -> io::Result<()> {
    let apps = steam.join("steamapps");
    let path = steam.display().to_string().replace('\\', "\\\\");
    write(
        &apps.join("libraryfolders.vdf"),
        &format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{path}\"\n\t}}\n}}\n"),
    )?;
    for g in lib.games.iter().filter(|g| g.installed) {
        let id = g.appid;
        let depots: String = (g.dlc_installed.iter())
            .map(|d| format!("\t\t\"{d}\"\n\t\t{{\n\t\t\t\"dlcappid\"\t\t\"{d}\"\n\t\t}}\n"))
            .collect();
        write(
            &apps.join(format!("appmanifest_{id}.acf")),
            &format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"StateFlags\"\t\t\"4\"\n\t\"installdir\"\t\t\"app{id}\"\n\t\"InstalledDepots\"\n\t{{\n{depots}\t}}\n}}\n"
            ),
        )?;
        std::fs::create_dir_all(apps.join("common").join(format!("app{id}")))?;
    }
    Ok(())
}

/// A node of binary KeyValues.
enum Kv {
    Obj(String, Vec<Kv>),
    Str(String, String),
    I32(String, i32),
}

impl Kv {
    fn str(key: &str, value: impl ToString) -> Self {
        Self::Str(key.to_string(), value.to_string())
    }

    fn obj(key: &str, children: Vec<Kv>) -> Self {
        Self::Obj(key.to_string(), children)
    }
}

/// Writes nodes with key names as indexes into table (version 0x29 of appinfo.vdf).
fn encode(nodes: &[Kv], table: &mut Vec<String>, out: &mut Vec<u8>) {
    fn key(k: &str, table: &mut Vec<String>, out: &mut Vec<u8>) {
        let i = table.iter().position(|s| s == k).unwrap_or_else(|| {
            table.push(k.to_string());
            table.len() - 1
        });
        out.extend(i32::try_from(i).expect("few keys").to_le_bytes());
    }
    for n in nodes {
        match n {
            Kv::Obj(k, children) => {
                out.push(0x00);
                key(k, table, out);
                encode(children, table, out);
                out.push(0x08);
            }

            Kv::Str(k, v) => {
                out.push(0x01);
                key(k, table, out);
                out.extend(v.as_bytes());
                out.push(0);
            }
            Kv::I32(k, v) => {
                out.push(0x02);
                key(k, table, out);
                out.extend(v.to_le_bytes());
            }
        }
    }
}

/// appcache\appinfo.vdf (version 0x29) with each game's type, store tags, store categories,
/// supported languages, controller support and Steam Deck compatibility. The last update is left
/// out, as no public source has it without a key: the demo's comes from the news.
fn appinfo(lib: &Library) -> Vec<u8> {
    let mut table = Vec::new();
    let mut out = Vec::new();
    out.extend(0x0756_4429u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    let offset_at = out.len();
    out.extend(0i64.to_le_bytes());
    for g in &lib.games {
        let id = g.appid;
        let store = &g.store;
        let numbered = |ids: &[u32]| {
            (ids.iter().enumerate())
                .map(|(i, &t)| Kv::I32(i.to_string(), i32::try_from(t).expect("small ids")))
                .collect()
        };
        let mut common = vec![
            Kv::str("name", store.name.get(Lang::En)),
            Kv::str("type", "Game"),
            Kv::obj("store_tags", numbered(&store.tags)),
            Kv::obj(
                "steam_deck_compatibility",
                vec![Kv::I32("category".into(), store.deck)],
            ),
            Kv::obj(
                "category",
                (store.categories.iter())
                    .map(|c| Kv::I32(format!("category_{c}"), 1))
                    .collect(),
            ),
            Kv::obj(
                "supported_languages",
                (store.languages.iter())
                    .map(|l| Kv::obj(l, vec![Kv::str("supported", "true")]))
                    .collect(),
            ),
        ];
        if store.controller != "none" {
            common.push(Kv::str("controller_support", &store.controller));
        }
        let kv = Kv::obj(
            "appinfo",
            vec![
                Kv::I32("appid".into(), i32::try_from(id).expect("appids fit")),
                Kv::obj("common", common),
            ],
        );
        let mut body = Vec::new();
        body.extend(2u32.to_le_bytes()); // infoState
        body.extend(0u32.to_le_bytes()); // lastUpdated
        body.extend(0u64.to_le_bytes()); // picsToken
        body.extend([0; 20]); // SHA-1
        body.extend(1u32.to_le_bytes()); // changeNumber
        body.extend([0; 20]); // SHA-1 of the binary data
        encode(&[kv], &mut table, &mut body);
        body.push(0x08);
        out.extend(id.to_le_bytes());
        out.extend(u32::try_from(body.len()).expect("small").to_le_bytes());
        out.extend(body);
    }
    out.extend(0u32.to_le_bytes());
    let offset = i64::try_from(out.len()).expect("small");
    out[offset_at..offset_at + 8].copy_from_slice(&offset.to_le_bytes());
    out.extend(u32::try_from(table.len()).expect("few keys").to_le_bytes());
    for s in table {
        out.extend(s.as_bytes());
        out.push(0);
    }
    out
}

/// Steam's rating label for a review score, as GetItems (review_score_label) and the store have it
/// in each language.
fn review_label(score: u8, lang: Lang) -> &'static str {
    // From score 1 to 9.
    let labels = match lang {
        Lang::En => [
            "Overwhelmingly Negative",
            "Very Negative",
            "Negative",
            "Mostly Negative",
            "Mixed",
            "Mostly Positive",
            "Positive",
            "Very Positive",
            "Overwhelmingly Positive",
        ],
        Lang::ZhTw => [
            "壓倒性負評", // cjk-ok: Steam's zh-TW label
            "極度負評",   // cjk-ok: Steam's zh-TW label
            "負評",       // cjk-ok: Steam's zh-TW label
            "大多負評",   // cjk-ok: Steam's zh-TW label
            "褒貶不一",   // cjk-ok: Steam's zh-TW label
            "大多好評",   // cjk-ok: Steam's zh-TW label
            "好評",       // cjk-ok: Steam's zh-TW label
            "極度好評",   // cjk-ok: Steam's zh-TW label
            "壓倒性好評", // cjk-ok: Steam's zh-TW label
        ],
        Lang::Ja => [
            "圧倒的に不評", // cjk-ok: Steam's ja label
            "非常に不評",   // cjk-ok: Steam's ja label
            "不評",         // cjk-ok: Steam's ja label
            "やや不評",     // cjk-ok: Steam's ja label
            "賛否両論",     // cjk-ok: Steam's ja label
            "やや好評",     // cjk-ok: Steam's ja label
            "好評",         // cjk-ok: Steam's ja label
            "非常に好評",   // cjk-ok: Steam's ja label
            "圧倒的に好評", // cjk-ok: Steam's ja label
        ],
        Lang::De => [
            "Äußerst negativ",
            "Sehr negativ",
            "Negativ",
            "Größtenteils negativ",
            "Ausgeglichen",
            "Größtenteils positiv",
            "Positiv",
            "Sehr positiv",
            "Äußerst positiv",
        ],
        Lang::Ko => [
            "압도적으로 부정적", // cjk-ok: Steam's ko label
            "매우 부정적",       // cjk-ok: Steam's ko label
            "부정적",            // cjk-ok: Steam's ko label
            "대체로 부정적",     // cjk-ok: Steam's ko label
            "복합적",            // cjk-ok: Steam's ko label
            "대체로 긍정적",     // cjk-ok: Steam's ko label
            "긍정적",            // cjk-ok: Steam's ko label
            "매우 긍정적",       // cjk-ok: Steam's ko label
            "압도적으로 긍정적", // cjk-ok: Steam's ko label
        ],
    };
    labels[usize::from(score.clamp(1, 9)) - 1]
}

/// One game as IStoreBrowseService/GetItems answers in lang; without a review summary when the
/// store facts have none.
fn store_item(id: u32, store: &Store, lang: Lang) -> String {
    let mut item = json!({
        "item_type": 0,
        "id": id,
        "success": 1,
        "visible": true,
        "name": store.name.get(lang),
        "appid": id,
        "type": 0,
        "tagids": store.tags,
    });
    if let Some(released) = store.released {
        item["release"] = json!({"steam_release_date": unix(released)});
    }
    if let (Some(count), Some(positive), Some(score)) = (store.reviews, store.positive, store.score)
    {
        item["reviews"] = json!({"summary_filtered": {
            "review_count": count,
            "percent_positive": positive,
            "review_score": score,
            "review_score_label": review_label(score, lang),
        }});
    }
    item.to_string()
}

/// A GetPlayerAchievements reply for the demo player; as Steam's, it has no description for a
/// hidden achievement.
fn player_achievements(g: &Game, lang: Lang, now: i64) -> String {
    let list: Vec<_> = (g.store.achievements.iter())
        .map(|a| {
            let days = g.unlocked.get(&a.id);
            json!({
                "apiname": a.id,
                "achieved": i32::from(days.is_some()),
                "unlocktime": days.map_or(0, |d| now - d * DAY),
                "name": a.name.get(lang),
                "description": if a.hidden { "" } else { a.desc.get(lang) },
            })
        })
        .collect();
    json!({"playerstats": {"success": true, "achievements": list}}).to_string()
}

/// The store region whose prices the demo shows in a language.
fn region(lang: Lang) -> Region {
    match lang {
        Lang::En => Region::Us,
        Lang::ZhTw => Region::Tw,
        Lang::Ja => Region::Jp,
        Lang::De => Region::De,
        Lang::Ko => Region::Kr,
    }
}

/// The app's data folder: the cache as the app would have kept it, notes, settings and covers.
fn write_data(
    data: &Path,
    lib: &Library,
    lang: Lang,
    now: i64,
    covers: Option<&Path>,
) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let cache = Cache::open(&data.join("cache.sqlite")).map_err(|e| e.to_string())?;
    let put = |id: u32, src: Source, body: &str| {
        cache.put_ok(id, src, body, now).map_err(|e| e.to_string())
    };
    for l in Lang::ALL {
        let tags: Vec<_> = (lib.tags.iter())
            .map(|t| json!({"tagid": t.id, "name": t.name.get(l)}))
            .collect();
        put(
            0,
            Source::TagList(l),
            &json!({"response": {"tags": tags}}).to_string(),
        )?;
        let all = (lib.games.iter().map(|g| (g.appid, &g.store)))
            .chain(lib.wishlist.iter().map(|w| (w.appid, &w.store)));
        for (id, store) in all {
            put(id, Source::StoreItems(l), &store_item(id, store, l))?;
            // A name that is only in English is written once: the app shows it in every language.
            for d in store.dlc.iter().filter(|d| d.name.0.contains_key(&l)) {
                // Type 4 is a DLC, which the table leaves out.
                let item = json!({
                    "id": d.id,
                    "appid": d.id,
                    "success": 1,
                    "visible": true,
                    "name": d.name.get(l),
                    "type": 4,
                });
                put(d.id, Source::StoreItems(l), &item.to_string())?;
            }
        }
    }
    let all = (lib.games.iter().map(|g| (g.appid, &g.store)))
        .chain(lib.wishlist.iter().map(|w| (w.appid, &w.store)));
    for (id, store) in all {
        // As Steam answers, with result 42 for an app it has no count for.
        let response = match store.players {
            Some(n) => json!({"player_count": n, "result": 1}),
            None => json!({"result": 42}),
        };
        put(
            id,
            Source::Players,
            &json!({"response": response}).to_string(),
        )?;
        let news: Vec<_> = (store.news.iter().enumerate())
            .map(|(i, n)| {
                json!({"gid": i.to_string(), "title": n.title, "url": n.url, "date": n.date,
                       "feedlabel": n.feed, "feedname": OWN_FEED})
            })
            .collect();
        let body = json!({"appnews": {"appid": id, "newsitems": news}});
        put(id, Source::News, &body.to_string())?;
        let mut list = json!({"parent_appid": id});
        // As Steam answers: none at all for a game without DLC.
        if !store.dlc.is_empty() {
            list["dlc_appids"] = store.dlc.iter().map(|d| d.id).collect();
        }
        let body = json!({"response": {"dlc_lists": [list]}});
        put(id, Source::Dlc, &body.to_string())?;
    }
    for g in (lib.games.iter()).filter(|g| !g.store.achievements.is_empty()) {
        for l in Lang::ALL {
            let src = Source::Achievements(ACCOUNT_ID, l);
            put(g.appid, src, &player_achievements(g, l, now))?;
        }
        let rates: Vec<_> = (g.store.achievements.iter())
            .map(|a| json!({"name": a.id, "percent": a.rate}))
            .collect();
        let body = json!({"achievementpercentages": {"achievements": rates}});
        put(g.appid, Source::AchievementRates, &body.to_string())?;
    }
    let owned = |ids: &mut dyn Iterator<Item = &Game>, dlc: &[u32]| {
        let games: Vec<_> = ids
            .map(|g| {
                json!({
                    "appid": g.appid,
                    "name": g.store.name.get(Lang::En),
                    "playtime_forever": minutes(g.hours),
                    "rtime_last_played": played_at(g, now).unwrap_or(0),
                })
            })
            .chain(
                dlc.iter()
                    .map(|id| json!({"appid": id, "playtime_forever": 0})),
            )
            .collect();
        json!({"response": {"game_count": games.len(), "games": games}}).to_string()
    };
    let dlc: Vec<u32> = (lib.games.iter())
        .flat_map(|g| g.dlc_owned.iter().copied())
        .collect();
    put(
        0,
        Source::Owned(ACCOUNT_ID),
        &owned(&mut lib.games.iter(), &dlc),
    )?;
    for f in &lib.friends {
        let games = lib.games.iter().map(|g| g.appid);
        let games: Vec<u32> = games.filter(|id| f.games.contains(id)).collect();
        cache
            .put_friend_ok(f.accountid, &parse::library_to_keep(Some(&games)), now)
            .map_err(|e| e.to_string())?;
    }
    let friends: Vec<parse::Friend> = (lib.friends.iter())
        .map(|f| parse::Friend {
            id: f.accountid,
            name: f.name.clone(),
        })
        .collect();
    put(
        0,
        Source::Friends(ACCOUNT_ID),
        &parse::friends_to_keep(&friends),
    )?;
    let items: Vec<_> = (lib.wishlist.iter().enumerate())
        .map(|(i, w)| json!({"appid": w.appid, "priority": i, "date_added": now - w.added * DAY}))
        .collect();
    put(
        ACCOUNT_ID,
        Source::Wishlist,
        &json!({"response": {"items": items}}).to_string(),
    )?;
    for w in &lib.wishlist {
        for (code, price) in &w.store.price {
            let region = Region::from_code(code).ok_or_else(|| format!("region {code}"))?;
            let body = json!({
                "item_type": 0,
                "id": w.appid,
                "success": 1,
                "visible": true,
                "appid": w.appid,
                "type": 0,
                "best_purchase_option": {
                    "final_price_in_cents": price.now.to_string(),
                    "original_price_in_cents": price.initial.to_string(),
                    "formatted_final_price": region.format(price.now),
                    "formatted_original_price": region.format(price.initial),
                    "discount_pct": price.discount,
                },
            });
            put(w.appid, Source::Price(region), &body.to_string())?;
        }
    }
    write_notes(&data.join("notes.sqlite"), lib, lang, now)?;
    write_history(&data.join("history.sqlite"), lib, now)?;
    let settings = Settings {
        account_id: Some(ACCOUNT_ID),
        collection: CollectionChoice::Library,
        // The views that come with a new install, named in the current language: environment()
        // makes it the demo's.
        views: builtin_views(),
        language: LangChoice::Fixed(lang),
        region: region(lang),
        ..Settings::default()
    };
    save_settings(&data.join("settings.json"), &settings).map_err(|e| e.to_string())?;
    let thumbs = data.join("thumbs");
    std::fs::create_dir_all(&thumbs).map_err(|e| e.to_string())?;
    let ids = (lib.games.iter().map(|g| g.appid)).chain(lib.wishlist.iter().map(|w| w.appid));
    for id in ids {
        let path = thumbs.join(Picture::Shared.file_name(id));
        let picture = covers
            .and_then(|dir| downloaded(dir, id))
            .unwrap_or_else(|| cover(id));
        std::fs::write(path, picture).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The downloaded cover of a game in dir (`<appid>.jpg`), when there is one and it is a
/// picture.
fn downloaded(dir: &Path, appid: u32) -> Option<Vec<u8>> {
    let bytes = std::fs::read(dir.join(format!("{appid}.jpg"))).ok()?;
    image::load_from_memory(&bytes).ok()?;
    Some(bytes)
}

/// How many of the games to be played are in the queue.
const QUEUED: usize = 3;

fn write_notes(path: &Path, lib: &Library, lang: Lang, now: i64) -> Result<(), String> {
    let mut store = NotesStore::open(path).map_err(|e| e.to_string())?;
    for g in &lib.games {
        let Some(note) = &g.note else {
            continue;
        };
        let status = match note.status.as_deref() {
            Some(s) => Some(NoteStatus::parse(s).ok_or_else(|| format!("status {s}"))?),
            None => None,
        };
        let change = NoteChange {
            status: Some(status),
            rating: Some(note.rating),
            text: Some(note.text.as_ref().map(|t| t.get(lang).to_string())),
            finished_on: Some(
                played_at(g, now)
                    .filter(|_| status == Some(NoteStatus::Finished))
                    .map(local_day),
            ),
            add_tags: (note.my_tags.iter())
                .map(|t| t.get(lang).to_string())
                .collect(),
            remove_tags: Vec::new(),
        };
        store.change(ACCOUNT_ID, &[g.appid], &change, now)?;
    }
    let wanted = (lib.games.iter())
        .filter(|g| (g.note.as_ref()).is_some_and(|n| n.status.as_deref() == Some("want")))
        .map(|g| g.appid)
        .take(QUEUED);
    store.change_queue(ACCOUNT_ID, &QueueChange::Add(wanted.collect()), now)?;
    Ok(())
}

/// How far back the play records go, in days.
const HISTORY_DAYS: i64 = 90;

/// The days (ago) a game was played on: its last day and a few before it, within the records.
fn sessions(g: &Game) -> Vec<i64> {
    let Some(last) = g.last_played else {
        return Vec::new();
    };
    let gap = 2 + i64::from(g.appid % 4);
    (0..6)
        .map(|i| last + i * gap)
        .filter(|&d| d < HISTORY_DAYS)
        .collect()
}

/// Play records of the last days, as if the app had been reading localconfig.vdf every day: the
/// recent hours of each game are spread over its last sessions, and the last record matches the
/// play time in the Steam files, so the app's own record of today adds nothing.
fn write_history(path: &Path, lib: &Library, now: i64) -> Result<(), String> {
    let (mut history, problems) = History::open(path, now, std::sync::Arc::new(|| {}));
    if let Some(problem) = problems.into_iter().next() {
        return Err(problem);
    }
    let today = chrono::DateTime::from_timestamp(now, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
        .date_naive();
    let plan: Vec<(&Game, u64, Vec<i64>)> = (lib.games.iter())
        .map(|g| {
            let total = minutes(g.hours);
            let days = sessions(g);
            // A share of the time, at most 15 hours, is recent.
            let recent = (total / 3).min(900);
            (g, recent, days)
        })
        .collect();
    for ago in (1..=HISTORY_DAYS).rev() {
        let totals = (plan.iter()).map(|(g, recent, days)| total_on(g, *recent, days, ago, today));
        let day = today - chrono::Days::new(ago.unsigned_abs());
        history.record_play(ACCOUNT_ID, PlaySource::Local, totals, day);
    }
    history.close();
    match history.take_errors().into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(()),
    }
}

/// A game's total as read on the day ago days before today: the time before its recent share, and
/// the part of that share played in the sessions up to that day.
fn total_on(g: &Game, recent: u64, days: &[i64], ago: i64, today: NaiveDate) -> Total {
    let played: Vec<i64> = days.iter().copied().filter(|&d| d >= ago).collect();
    let count = u64::try_from(days.len().max(1)).unwrap_or(1);
    let done = recent * u64::try_from(played.len()).unwrap_or(0) / count;
    let minutes = minutes(g.hours) - recent + done;
    Total {
        appid: g.appid,
        minutes: u32::try_from(minutes).unwrap_or(u32::MAX),
        last_played: (played.iter().min()).map(|&d| today - chrono::Days::new(d.unsigned_abs())),
    }
}

/// Numbers from 0 up to 1 (in steps of 0.001), the same for the same id every time.
fn randoms(id: u32) -> impl FnMut() -> f32 {
    let mut seed = id.wrapping_mul(2_654_435_761) | 1;
    move || {
        // xorshift32
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % 1000) as f32 / 1000.0
    }
}

/// A drawn cover, for a game whose own was not downloaded: a landscape of a sky in two colors, a
/// sun and two ridges, all from the id, so that each game looks different and every run draws the
/// same.
fn cover(id: u32) -> Vec<u8> {
    let (w, h) = COVER_SIZE;
    let img = landscape(id);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .expect("an image in memory is encoded");
    out
}

/// The picture of a cover, before it is encoded.
fn landscape(id: u32) -> RgbImage {
    let (w, h) = COVER_SIZE;
    let mut unit = randoms(id);
    let hue = unit() * 360.0;
    let top = hsl(hue, 0.55, 0.28);
    let bottom = hsl((hue + 40.0 + unit() * 60.0) % 360.0, 0.65, 0.62);
    let sun = hsl((hue + 180.0) % 360.0, 0.80, 0.80);
    let (sun_x, sun_y, sun_r) = (
        w as f32 * (0.15 + unit() * 0.7),
        h as f32 * (0.15 + unit() * 0.3),
        18.0 + unit() * 30.0,
    );
    // Each ridge: height (share of the picture from the top), and two waves of frequency and
    // phase.
    let ridges: Vec<(f32, [f32; 4], [u8; 3])> = [(0.55, 0.45), (0.75, 0.75)]
        .into_iter()
        .map(|(height, dark)| {
            let waves = [
                1.0 + unit() * 3.0,
                unit() * 6.3,
                4.0 + unit() * 6.0,
                unit() * 6.3,
            ];
            (height, waves, mix(top, [8, 10, 18], dark))
        })
        .collect();
    let mut img = RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut c = mix(top, bottom, fy);
        let d = ((x as f32 - sun_x).powi(2) + (y as f32 - sun_y).powi(2)).sqrt();
        // A solid sun out to 0.75 of its radius, fading out to twice the radius.
        c = mix(c, sun, 1.6 - 0.8 * d / sun_r);
        for (height, [f1, p1, f2, p2], color) in &ridges {
            let tau = std::f32::consts::TAU;
            let ridge = height
                + 0.08 * (fx * f1 * tau / 4.0 + p1).sin()
                + 0.03 * (fx * f2 * tau / 4.0 + p2).sin();
            if fy > ridge {
                c = *color;
            }
        }
        *px = Rgb(c);
    }
    img
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    // Between two u8 values, so it fits.
    let channel = |i: usize| (f32::from(a[i]) * (1.0 - t) + f32::from(b[i]) * t).round() as u8;
    [channel(0), channel(1), channel(2)]
}

/// A color from hue (degrees), saturation and lightness (0 to 1).
fn hsl(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| ((v + m) * 255.0).round() as u8;
    [to(r), to(g), to(b)]
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::*;
    use crate::app::App;

    /// A folder of its own for each test, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bah-demo-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NOW: i64 = 1_800_000_000;

    /// Games of the demo, by their real appids.
    const STARDEW_VALLEY: u32 = 413_150;
    const IT_TAKES_TWO: u32 = 1_426_210;
    const ELDEN_RING: u32 = 1_245_620;
    const PORTAL_2: u32 = 620;
    const RIMWORLD: u32 = 294_100;
    const UNDERTALE: u32 = 391_540;
    /// Steam's tag IDs of Indie and RPG.
    const INDIE: u32 = 492;
    const RPG: u32 = 122;

    fn game(lib: &Library, appid: u32) -> &Game {
        lib.games.iter().find(|g| g.appid == appid).unwrap()
    }

    #[test]
    fn everything_stays_in_the_demo_folder_without_network() {
        let dir = TempDir::new("env");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        assert_eq!(env.root, dir.0.join("app"));
        assert_eq!(
            env.steam_root.as_deref(),
            Some(dir.0.join("steam").as_path())
        );
        assert_eq!(env.access, Access::Offline);
        assert!(!env.access.allows_network());
        for entry in walk(&dir.0) {
            assert!(entry.starts_with(&dir.0), "{}", entry.display());
        }
    }

    /// The key lives in memory: setting and deleting it touch no Credential Manager entry.
    #[test]
    fn the_key_is_only_in_memory() {
        let keys = MemoryKeyStore::new("demo");
        assert_eq!(keys.get(), Ok(Some("demo".into())));
        keys.set("  other ").unwrap();
        assert_eq!(keys.get(), Ok(Some("other".into())));
        keys.delete().unwrap();
        assert_eq!(keys.get(), Ok(None));
        keys.set(" ").unwrap();
        assert_eq!(keys.get(), Ok(None), "blanks are no key");
    }

    #[test]
    fn a_second_build_starts_afresh() {
        let dir = TempDir::new("again");
        build(&dir.0, Lang::En, NOW, None).unwrap();
        let left = dir.0.join("app").join("data").join("left-over.txt");
        std::fs::write(&left, "x").unwrap();
        build(&dir.0, Lang::ZhTw, NOW, None).unwrap();
        assert!(!left.exists());
    }

    #[test]
    fn a_folder_that_cannot_be_replaced_is_an_error() {
        let dir = TempDir::new("file");
        std::fs::create_dir_all(dir.0.parent().unwrap()).unwrap();
        std::fs::write(&dir.0, "a file").unwrap();
        assert!(build(&dir.0, Lang::En, NOW, None).is_err());
        let _ = std::fs::remove_file(&dir.0);
    }

    /// A file held open without sharing keeps the old folder from being removed: that is an
    /// error, not a demo mixed with what was there.
    #[cfg(windows)]
    #[test]
    fn a_folder_that_cannot_be_emptied_is_an_error() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new("locked");
        std::fs::create_dir_all(&dir.0).unwrap();
        let locked = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(dir.0.join("locked.txt"))
            .unwrap();
        assert!(build(&dir.0, Lang::En, NOW, None).is_err());
        drop(locked);
    }

    #[test]
    fn only_folders_of_ended_runs_are_listed() {
        let dir = TempDir::new("ended");
        for name in [
            "buy-and-hold-demo-10",
            "buy-and-hold-demo-11",
            "buy-and-hold-demo-x",
            "buy-and-hold-other-12",
            "other",
        ] {
            std::fs::create_dir_all(dir.0.join(name)).unwrap();
        }
        std::fs::write(dir.0.join("buy-and-hold-demo-13"), "a file").unwrap();
        let list = |ids: &'static [u32]| {
            move || Some(ids.iter().map(|&id| (id, "x.exe".to_string())).collect())
        };
        assert_eq!(
            ended_runs(&dir.0, list(&[1, 11]), 1),
            [dir.0.join("buy-and-hold-demo-10")]
        );
        let none = Vec::<PathBuf>::new();
        assert_eq!(ended_runs(&dir.0.join("missing"), list(&[1, 11]), 1), none);
        // A list without this process, or none, is not to be trusted.
        assert_eq!(ended_runs(&dir.0, list(&[11]), 1), none);
        assert_eq!(ended_runs(&dir.0, || None, 1), none);
    }

    /// A demo that starts after the folder was read, and so is missing from the process list,
    /// keeps its folder.
    #[test]
    fn a_run_that_starts_meanwhile_keeps_its_folder() {
        let dir = TempDir::new("meanwhile");
        std::fs::create_dir_all(dir.0.join("buy-and-hold-demo-10")).unwrap();
        let started = || {
            std::fs::create_dir_all(dir.0.join("buy-and-hold-demo-12")).unwrap();
            Some(vec![(1, "buy-and-hold.exe".to_string())])
        };
        assert_eq!(
            ended_runs(&dir.0, started, 1),
            [dir.0.join("buy-and-hold-demo-10")]
        );
        assert!(dir.0.join("buy-and-hold-demo-12").exists());
    }

    #[test]
    fn the_language_comes_from_its_code() {
        assert_eq!(lang_of(Some("en")), Some(Lang::En));
        assert_eq!(lang_of(Some("zh-TW")), Some(Lang::ZhTw));
        assert_eq!(lang_of(Some("xx")), None);
        assert_eq!(lang_of(None), None);
    }

    /// Only the collections with a tag or friends are dynamic; a group without a condition is the
    /// one Steam writes.
    #[test]
    fn dynamic_collections_have_their_conditions() {
        let text = collections_json(&library(), Lang::En, NOW);
        let entries: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
        let spec = |id: &str| {
            let entry = (entries.iter())
                .find(|e| e[0] == format!("user-collections.{id}"))
                .unwrap();
            let value: serde_json::Value =
                serde_json::from_str(entry[1]["value"].as_str().unwrap()).unwrap();
            value.get("filterSpec").cloned()
        };
        assert_eq!(spec("favorite"), None);
        assert_eq!(spec("uc-cozy"), None);
        let friends = spec("uc-indie-friends").unwrap();
        assert_eq!(
            spec("uc-rpg").unwrap()["filterGroups"][STORE_TAG_GROUP],
            json!({"rgOptions": [RPG], "bAcceptUnion": false})
        );
        assert_eq!(
            friends["filterGroups"][FRIEND_GROUP],
            json!({"rgOptions": [2, 3], "bAcceptUnion": true})
        );
        assert_eq!(
            friends["filterGroups"][STORE_TAG_GROUP],
            json!({"rgOptions": [INDIE], "bAcceptUnion": false})
        );
        let rpg = spec("uc-rpg").unwrap();
        assert_eq!(
            rpg["filterGroups"][FRIEND_GROUP],
            json!({"rgOptions": [], "bAcceptUnion": false})
        );
    }

    /// The installed games are the ones the data marks, in the Steam folder as the only library;
    /// appinfo has their tags, categories, languages, controller support and Steam Deck
    /// compatibility, and no last update, which no public source has.
    #[test]
    fn installed_games_and_app_data_are_in_the_steam_files() {
        use crate::steam::appinfo::{ControllerSupport, load_app_meta};
        use crate::steam::installed::{InstalledScan, library_folders};
        let dir = TempDir::new("steamfiles");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        let steam = env.steam_root.unwrap();
        let folders = library_folders(&steam).unwrap();
        assert_eq!(folders, std::slice::from_ref(&steam));
        let installed = InstalledScan::read(&folders, &InstalledScan::default()).appids();
        let lib = library();
        let want: HashSet<u32> = (lib.games.iter())
            .filter(|g| g.installed)
            .map(|g| g.appid)
            .collect();
        assert_eq!(installed, want);
        for id in &want {
            assert!(
                crate::steam::installed::install_folder(&folders, *id)
                    .unwrap()
                    .is_some(),
                "{id} has its folder"
            );
        }
        let meta = load_app_meta(&steam).unwrap().map;
        assert_eq!(meta[&STARDEW_VALLEY].controller, ControllerSupport::Full);
        assert_eq!(meta[&RIMWORLD].controller, ControllerSupport::Partial);
        assert_eq!(meta[&UNDERTALE].controller, ControllerSupport::None);
        let stardew = &game(&lib, STARDEW_VALLEY).store;
        let m = &meta[&STARDEW_VALLEY];
        assert_eq!(m.store_tags, stardew.tags);
        assert!(!stardew.tags.is_empty());
        assert_eq!(m.categories, stardew.categories);
        let languages: Vec<&str> = (crate::steam::appinfo::LANGUAGES.iter().enumerate())
            .filter(|(i, _)| m.languages & (1 << i) != 0)
            .map(|(_, l)| *l)
            .collect();
        let mut want = stardew.languages.clone();
        want.sort_by_key(|l| crate::steam::appinfo::LANGUAGES.iter().position(|x| x == l));
        assert_eq!(languages, want);
        assert_eq!(m.updated, None);
        for g in &lib.games {
            assert_eq!(i32::from(meta[&g.appid].deck), g.store.deck, "{}", g.appid);
        }
        assert!(lib.games.iter().any(|g| g.store.deck == 3));
    }

    /// The settings open the whole library of the demo account, in the demo's language and with the
    /// store region that fits it, and the views of a new install named in it.
    #[test]
    fn the_settings_are_in_the_demo_language() {
        for (lang, region) in [
            (Lang::En, Region::Us),
            (Lang::ZhTw, Region::Tw),
            (Lang::Ja, Region::Jp),
            (Lang::De, Region::De),
            (Lang::Ko, Region::Kr),
        ] {
            let dir = TempDir::new(&format!("settings-{}", lang.code()));
            let env = crate::i18n::with_lang(lang, || build(&dir.0, lang, NOW, None)).unwrap();
            let settings = crate::settings::load_settings(&env.data_dir().join("settings.json"));
            assert_eq!(settings.account_id, Some(ACCOUNT_ID));
            assert_eq!(settings.language, LangChoice::Fixed(lang));
            assert_eq!(settings.region, region);
            assert!(settings.column_widths.is_empty());
            assert!(
                settings.hidden_columns.is_empty(),
                "as in a new installation"
            );
            assert!(settings.column_order.is_empty());
            let names = |views: &[crate::settings::View]| -> Vec<String> {
                views.iter().map(|v| v.name.clone()).collect()
            };
            let want = crate::i18n::with_lang(lang, builtin_views);
            assert!(!want.is_empty());
            assert_eq!(names(&settings.views), names(&want));
        }
    }

    /// The finished games were finished on the day they were last played, also when the demo starts
    /// shortly after midnight: the hours of the last played time then reach into the day before.
    #[test]
    fn finished_games_have_their_day() {
        use chrono::TimeZone;
        let night = chrono::Local.with_ymd_and_hms(2027, 1, 15, 0, 30, 0);
        for (name, now) in [("day", NOW), ("night", night.unwrap().timestamp())] {
            let dir = TempDir::new(&format!("finished-{name}"));
            let env = build(&dir.0, Lang::En, now, None).unwrap();
            let store = NotesStore::open(&env.data_dir().join("notes.sqlite")).unwrap();
            let notes = store.load(ACCOUNT_ID).unwrap();
            let played: HashMap<u32, Option<i64>> = (library().games.iter())
                .map(|g| (g.appid, played_at(g, now)))
                .collect();
            let mut finished = 0;
            for (appid, note) in notes {
                let is_finished = note.status == Some(NoteStatus::Finished);
                finished += usize::from(is_finished);
                let day = played[&appid].map(local_day);
                let want = day.filter(|_| is_finished);
                assert_eq!(note.finished_on, want, "{name}: {appid}");
            }
            assert!(finished > 0);
        }
    }

    #[test]
    fn games_to_play_are_in_the_queue() {
        let dir = TempDir::new("queue");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        let store = NotesStore::open(&env.data_dir().join("notes.sqlite")).unwrap();
        let queue = store.queue(ACCOUNT_ID).unwrap();
        assert_eq!(queue.len(), QUEUED);
        let notes = store.load(ACCOUNT_ID).unwrap();
        assert!((queue.iter()).all(|id| notes[id].status == Some(NoteStatus::Want)));
    }

    /// Every wishlist game has a price in the region of each language, so no recording shows an
    /// empty price column.
    #[test]
    fn the_wishlist_has_prices_in_every_region_of_the_demo() {
        for w in library().wishlist {
            for lang in Lang::ALL {
                let code = region(lang).code();
                assert!(w.store.price.contains_key(code), "{}: {code}", w.appid);
            }
        }
    }

    /// Before its sessions a game has its time less the recent share; each session adds a part,
    /// and the last one brings it to the play time in the Steam files.
    #[test]
    fn a_game_s_total_grows_over_its_sessions() {
        let lib = library();
        let game = game(&lib, ELDEN_RING);
        let today = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
        let days = sessions(game);
        let total = |ago| total_on(game, 900, &days, ago, today);
        assert_eq!(minutes(game.hours), 6744);
        assert_eq!(total(90).minutes, 6744 - 900);
        assert_eq!(total(90).last_played, None);
        // Played on days 11, 9, 7 and 5 ago: four of six sessions.
        assert_eq!(total(5).minutes, 6744 - 900 + 600);
        assert_eq!(total(5).last_played, NaiveDate::from_ymd_opt(2027, 1, 26));
        assert_eq!(total(1).minutes, 6744);
        assert_eq!(total(1).last_played, NaiveDate::from_ymd_opt(2027, 1, 30));
    }

    /// A downloaded cover is used as it is; a game without one, or with a file that is no
    /// picture, gets a drawn cover. The folder is only read.
    #[test]
    fn downloaded_covers_are_used_when_they_are_pictures() {
        let dir = TempDir::new("covers");
        let covers = dir.0.join("covers");
        std::fs::create_dir_all(&covers).unwrap();
        let picture = cover(7);
        std::fs::write(covers.join(format!("{STARDEW_VALLEY}.jpg")), &picture).unwrap();
        std::fs::write(covers.join(format!("{ELDEN_RING}.jpg")), "not a picture").unwrap();
        let env = build(&dir.0.join("demo"), Lang::En, NOW, Some(&covers)).unwrap();
        let thumb = |id: u32| {
            std::fs::read(
                env.data_dir()
                    .join("thumbs")
                    .join(Picture::Shared.file_name(id)),
            )
            .unwrap()
        };
        assert_eq!(thumb(STARDEW_VALLEY), picture);
        assert_eq!(thumb(ELDEN_RING), cover(ELDEN_RING));
        assert_eq!(thumb(PORTAL_2), cover(PORTAL_2));
        let mut left: Vec<_> = walk(&covers);
        left.sort();
        assert_eq!(left.len(), 2, "{left:?}");
        // A folder that does not exist draws every cover.
        let env = build(
            &dir.0.join("demo"),
            Lang::En,
            NOW,
            Some(&dir.0.join("none")),
        )
        .unwrap();
        let path = env
            .data_dir()
            .join("thumbs")
            .join(Picture::Shared.file_name(STARDEW_VALLEY));
        assert_eq!(std::fs::read(path).unwrap(), cover(STARDEW_VALLEY));
    }

    /// Each cover is the same picture every time (a hash of its pixels), so a change to the
    /// drawing shows up here and in the recordings at once.
    #[test]
    fn covers_are_the_same_every_time() {
        // Hues of about 291, 343 and 54 degrees: the sun's color wraps around the circle or not.
        for (id, want) in [
            (1, 0xfc5d_ecaf_72f1_0a7e_u64),
            (2, 0xadb9_cfd1_b24a_cf2e),
            (4, 0xdfbb_2d7f_ad1f_772f),
        ] {
            let img = landscape(id);
            // FNV-1a
            let hash = (img.as_raw().iter()).fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            assert_eq!(hash, want, "{id}");
        }
    }

    #[test]
    fn covers_are_drawn_from_the_same_numbers_every_time() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        for (id, want) in [
            (1, [0.809, 0.966, 0.275, 0.711]),
            (2, [0.954, 0.063, 0.911, 0.483]),
        ] {
            let mut next = randoms(id);
            for w in want {
                let got = next();
                assert!(close(got, w), "{id}: {got} != {w}");
            }
        }
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(walk(&path));
            }
            out.push(path);
        }
        out
    }

    fn json_of(app: &App) -> (serde_json::Value, serde_json::Value) {
        (
            serde_json::to_value(app.ui()).unwrap(),
            serde_json::to_value(app.table()).unwrap(),
        )
    }

    /// The app reads the demo as it reads a real library: every game, with its play time, tags,
    /// notes and cover, and nothing reported wrong.
    #[test]
    fn the_app_shows_the_whole_library_in_each_language() {
        for (lang, name, tag, note) in [
            (
                Lang::En,
                "ELDEN RING",
                "Indie",
                "Finish the community center",
            ),
            (Lang::ZhTw, "艾爾登法環", "獨立", "把社區中心修完"), // cjk-ok: zh-TW demo data
            (Lang::Ja, "ELDEN RING", "インディー", "公民館を完成させる"), // cjk-ok: ja demo data
            (
                Lang::De,
                "ELDEN RING",
                "Indie",
                "Das Gemeindezentrum fertigstellen",
            ),
            (Lang::Ko, "ELDEN RING", "인디", "마을회관 완성하기"), // cjk-ok: ko demo data
        ] {
            let dir = TempDir::new(lang.code());
            let env = build(&dir.0, lang, NOW, None).unwrap();
            let app = App::load_blocking(env).unwrap();
            let (ui, rows) = json_of(&app);
            assert_eq!(ui["errors"], serde_json::json!([]), "{lang:?}");
            let rows = rows.as_array().unwrap();
            assert_eq!(rows.len(), library().games.len(), "{lang:?}");
            let text = serde_json::to_string(rows).unwrap();
            for want in [name, tag, note] {
                assert!(text.contains(want), "{lang:?}: {want}");
            }
            let own: Vec<&str> = (ui["my_tags"].as_array().unwrap().iter())
                .map(|t| t["name"].as_str().unwrap())
                .collect();
            assert_eq!(own.len(), 4, "{lang:?}: {own:?}");
            let lib = library();
            let evenings = &game(&lib, STARDEW_VALLEY).note.as_ref().unwrap().my_tags[0];
            assert!(own.contains(&evenings.get(lang)), "{lang:?}: {own:?}");
            let thumbs = app.thumb_dirs();
            for g in &library().games {
                assert!(thumbs.read(g.appid).is_some(), "{lang:?}: {}", g.appid);
            }
        }
    }

    fn ids_in(app: &mut App, choice: CollectionChoice) -> Vec<u32> {
        app.act(crate::app::action::Action::Collection { choice });
        let (_, rows) = json_of(app);
        let mut ids: Vec<u32> = (rows.as_array().unwrap().iter())
            .map(|r| u32::try_from(r["id"].as_u64().unwrap()).unwrap())
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Dynamic collections work out their store tag and friends' libraries from the demo data,
    /// and the wishlist has its prices.
    #[test]
    fn collections_and_the_wishlist_have_their_games() {
        let dir = TempDir::new("collections");
        let mut app = App::load_blocking(build(&dir.0, Lang::En, NOW, None).unwrap()).unwrap();
        let one = |id: &str| CollectionChoice::One(id.into());
        assert_eq!(
            ids_in(&mut app, one("uc-indie-friends")),
            [
                105_600, 322_330, 367_520, 413_150, 504_230, 588_650, 646_570, 728_880, 892_970,
                1_794_680, 1_868_140
            ]
        );
        assert_eq!(
            ids_in(&mut app, one("uc-rpg")),
            [
                105_600, 268_500, 292_030, 391_540, 413_150, 590_380, 632_470, 646_570, 814_380,
                1_086_940, 1_091_500, 1_145_360, 1_245_620, 1_272_080, 1_716_740, 1_794_680,
                1_868_140
            ]
        );
        assert_eq!(
            ids_in(&mut app, one("favorite")),
            [105_600, 292_030, 413_150, 1_245_620]
        );
        assert_eq!(
            ids_in(&mut app, CollectionChoice::Wishlist),
            [1_030_300, 1_145_350, 2_358_720, 2_379_780]
        );
        let (ui, rows) = json_of(&app);
        assert_eq!(ui["errors"], serde_json::json!([]));
        let text = rows.to_string();
        assert!(text.contains("$17.99"), "{text}");
    }

    /// Everything of the filter by friends is in the demo's folder: their names without the menu
    /// being opened, and their libraries.
    #[test]
    fn friends_have_names_and_libraries_without_network() {
        let dir = TempDir::new("friends");
        let mut app = App::load_blocking(build(&dir.0, Lang::En, NOW, None).unwrap()).unwrap();
        let send = |app: &mut App, action| app.act(serde_json::from_value(action).unwrap());
        send(&mut app, json!({"type": "friend_list"}));
        for f in &library().friends {
            let item = json!({"friends": f.accountid});
            send(
                &mut app,
                json!({"type": "filter_item", "item": item, "on": true}),
            );
        }
        let (ui, rows) = json_of(&app);
        assert_eq!(ui["friends"]["text"], "Friends: Mossy Lantern, Pixel Otter");
        assert_eq!(ui["friends"]["note"], json!(null));
        assert_eq!(ui["note"], json!(null), "both libraries are known");
        let mut ids: Vec<u64> = (rows.as_array().unwrap().iter())
            .map(|r| r["id"].as_u64().unwrap())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, [105_600, 548_430, 1_426_210]);
        assert_eq!(ui["errors"], json!([]));
    }

    /// Games played lately have hours in the last 30 days, and the last record is the play time
    /// in the Steam files.
    #[test]
    fn play_records_lead_up_to_the_steam_files() {
        let dir = TempDir::new("history");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        let (history, problems) = History::open_read_only(&env.data_dir().join("history.sqlite"));
        assert!(problems.is_empty(), "{problems:?}");
        let log = history.play(ACCOUNT_ID).unwrap();
        let today = chrono::DateTime::from_timestamp(NOW, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .date_naive();
        let lib = library();
        let game = |id: u32| game(&lib, id);
        // Played a day ago, 112.4 hours in all: the recent part is capped at 15 hours.
        let recent = log.recent(ELDEN_RING, today).unwrap();
        assert_eq!(recent.minutes, 900);
        // Last played 200 days ago: nothing in the records.
        assert!(log.recent(PORTAL_2, today).is_none_or(|r| r.minutes == 0));
        assert_eq!(sessions(game(ELDEN_RING)), [1, 3, 5, 7, 9, 11]);
        assert_eq!(sessions(game(PORTAL_2)), Vec::<i64>::new());
        // Last played before the records begin (Don't Starve Together), and never played
        // (Unpacking).
        assert_eq!(sessions(game(322_330)), Vec::<i64>::new());
        assert_eq!(sessions(game(1_135_690)), Vec::<i64>::new());
        // Civilization VI: every fourth day. Cyberpunk 2077: sessions that reach past the
        // beginning are left out.
        assert_eq!(sessions(game(289_070)), [15, 19, 23, 27, 31, 35]);
        assert_eq!(sessions(game(1_091_500)), [85, 87, 89]);
        // A session on the day the records begin is left out too.
        let mut lib = library();
        let elden = lib
            .games
            .iter_mut()
            .find(|g| g.appid == ELDEN_RING)
            .unwrap();
        elden.last_played = Some(80);
        assert_eq!(sessions(elden), [80, 82, 84, 86, 88]);
    }

    #[test]
    fn every_name_is_in_every_language_and_unique() {
        let lib = library();
        let names = (lib.games.iter().map(|g| &g.store.name))
            .chain(lib.wishlist.iter().map(|w| &w.store.name))
            .chain(lib.tags.iter().map(|t| &t.name))
            .chain(lib.collections.iter().map(|c| &c.name))
            .chain([&lib.persona]);
        for lang in Lang::ALL {
            let mut seen = HashSet::new();
            for name in names.clone() {
                let text = name.0.get(&lang).map_or("", String::as_str);
                assert!(!text.is_empty(), "{lang:?}: {:?}", name.0);
                assert!(seen.insert(text), "{lang:?}: {text} twice");
            }
        }
        assert_eq!(lib.games.len(), 40);
        let ids: HashSet<u32> = (lib.games.iter().map(|g| g.appid))
            .chain(lib.wishlist.iter().map(|w| w.appid))
            .collect();
        assert_eq!(ids.len(), lib.games.len() + lib.wishlist.len());
    }

    /// An invented text left out would show in English in the middle of another language.
    #[test]
    fn notes_and_own_tags_are_in_every_language() {
        let lib = library();
        let notes = || lib.games.iter().filter_map(|g| g.note.as_ref());
        let texts =
            (notes().filter_map(|n| n.text.as_ref())).chain(notes().flat_map(|n| &n.my_tags));
        for text in texts {
            for lang in Lang::ALL {
                assert!(text.0.contains_key(&lang), "{lang:?}: {:?}", text.0);
            }
        }
    }

    /// The number of players is as Steam answers it; a game without one gets Steam's "no count".
    #[test]
    fn games_have_their_number_of_players() {
        use crate::fetch::parse::parse_players;
        let dir = TempDir::new("players");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        let cache = Cache::open(&env.data_dir().join("cache.sqlite")).unwrap();
        let lib = library();
        assert!(
            game(&lib, STARDEW_VALLEY)
                .store
                .players
                .is_some_and(|n| n > 0)
        );
        let all = (lib.games.iter().map(|g| (g.appid, &g.store)))
            .chain(lib.wishlist.iter().map(|w| (w.appid, &w.store)));
        for (id, store) in all {
            let body = cache.body(id, Source::Players).unwrap().unwrap();
            assert_eq!(parse_players(&body).unwrap(), store.players, "{id}");
        }
    }

    /// Every game has the last update that its news gives, and no news lies in the future.
    #[test]
    fn games_have_their_news_and_last_update() {
        use crate::fetch::parse::{last_announcement, parse_news};
        let dir = TempDir::new("news");
        let env = build(&dir.0, Lang::En, NOW, None).unwrap();
        let cache = Cache::open(&env.data_dir().join("cache.sqlite")).unwrap();
        let lib = library();
        let all = (lib.games.iter().map(|g| (g.appid, &g.store)))
            .chain(lib.wishlist.iter().map(|w| (w.appid, &w.store)));
        // Not NOW, which is later than the day the facts were fetched.
        let today = chrono::Utc::now().timestamp();
        let mut dated = 0;
        for (id, store) in all {
            let body = cache.body(id, Source::News).unwrap().unwrap();
            let items = parse_news(&body).unwrap();
            assert_eq!(items.len(), store.news.len(), "{id}");
            assert!(items.iter().all(|i| i.url.starts_with("https://")), "{id}");
            assert!(items.iter().all(|i| i.date <= today), "{id}");
            assert_eq!(
                last_announcement(&items),
                store.news.first().map(|n| n.date)
            );
            dated += usize::from(!items.is_empty());
        }
        assert!(dated > 40, "{dated}");
    }

    /// Every game has the store's list of its DLC, all with names, and some of the player's are
    /// marked.
    #[test]
    fn games_have_their_dlc_with_marks() {
        for (lang, name, marks) in [
            (
                Lang::En,
                "ELDEN RING Shadow of the Erdtree",
                ["Owned", "Installed"],
            ),
            (Lang::ZhTw, "艾爾登法環 黃金樹幽影", ["已擁有", "已安裝"]), // cjk-ok: zh-TW demo data
        ] {
            let dir = TempDir::new(&format!("dlc-{}", lang.code()));
            let env = build(&dir.0, lang, NOW, None).unwrap();
            let app = App::load_blocking(env).unwrap();
            let read = |id| serde_json::to_value(app.dlc_source(id).read()).unwrap();
            let lib = library();
            let all = (lib.games.iter().map(|g| (g.appid, &g.store)))
                .chain(lib.wishlist.iter().map(|w| (w.appid, &w.store)));
            for (id, store) in all {
                let list = read(id);
                let items = list["items"].as_array().unwrap();
                assert_eq!(items.len(), store.dlc.len(), "{id}");
                assert!(items.iter().all(|i| i["name"].is_string()), "{id}");
                assert_eq!(list["note"].is_string(), items.is_empty(), "{id}");
            }
            let list = read(ELDEN_RING);
            let mut items = list["items"].as_array().unwrap().iter();
            let item = items.find(|i| i["name"] == name).unwrap();
            assert_eq!(item["marks"], serde_json::json!(marks));
            for g in &lib.games {
                let known: Vec<u32> = g.store.dlc.iter().map(|d| d.id).collect();
                let mut marked = g.dlc_owned.iter().chain(&g.dlc_installed);
                assert!(marked.all(|id| known.contains(id)), "{}", g.appid);
                assert!(g.installed || g.dlc_installed.is_empty(), "{}", g.appid);
            }
        }
    }

    /// One game has its achievements: some unlocked, a rare and a hidden one among them.
    #[test]
    fn a_game_has_achievements_with_their_rates() {
        use crate::app::achievements::AchievementOrder::RarestFirst;
        for (lang, first) in [
            (Lang::En, "Minigame Megalomania"),
            (Lang::ZhTw, "小遊戲大亨"), // cjk-ok: zh-TW demo data
        ] {
            let dir = TempDir::new(&format!("achievements-{}", lang.code()));
            let env = build(&dir.0, lang, NOW, None).unwrap();
            let app = App::load_blocking(env).unwrap();
            let source = app.achievement_source(IT_TAKES_TWO).unwrap();
            let list = serde_json::to_value(source.read(RarestFirst).unwrap()).unwrap();
            let list = list.as_array().unwrap();
            let count = |key: &str| list.iter().filter(|a| a[key] == true).count();
            assert_eq!(list.len(), 20);
            assert_eq!(list[0]["name"], first);
            assert_eq!((count("rare"), count("secret")), (1, 2));
            assert!(list.iter().all(|a| a["rate"].is_string()));
        }
        // Every achievement the player has is one of the game's.
        let lib = library();
        let g = game(&lib, IT_TAKES_TWO);
        let ids: HashSet<_> = g.store.achievements.iter().map(|a| &a.id).collect();
        assert_eq!(g.unlocked.len(), 10);
        assert!(g.unlocked.keys().all(|id| ids.contains(id)));
    }

    /// A text that Steam has not in a language, such as the name of a DLC, is the English one.
    #[test]
    fn a_missing_text_falls_back_to_english() {
        let text = Text(HashMap::from([
            (Lang::En, "One".to_string()),
            (Lang::De, "Eins".to_string()),
        ]));
        assert_eq!(text.get(Lang::De), "Eins");
        assert_eq!(text.get(Lang::Ja), "One");
        assert_eq!(Text(HashMap::new()).get(Lang::En), "");
    }

    /// A game that is not out yet has no release date; any other date is read as written.
    #[test]
    fn release_dates_may_be_missing() {
        let store = |released: serde_json::Value| {
            serde_json::from_value::<Store>(json!({
                "name": {"en": "A"}, "released": released, "tags": [], "deck": 0,
                "categories": [], "languages": [], "controller": "none",
                "reviews": null, "positive": null, "score": null,
            }))
        };
        assert_eq!(store(json!(null)).unwrap().released, None);
        assert_eq!(
            store(json!("2020-01-02")).unwrap().released,
            NaiveDate::from_ymd_opt(2020, 1, 2)
        );
        assert!(store(json!("2 Jan 2020")).is_err());
    }

    #[test]
    fn rating_labels_follow_steam() {
        let en: Vec<&str> = (1..=9).rev().map(|s| review_label(s, Lang::En)).collect();
        assert_eq!(
            en,
            [
                "Overwhelmingly Positive",
                "Very Positive",
                "Positive",
                "Mostly Positive",
                "Mixed",
                "Mostly Negative",
                "Negative",
                "Very Negative",
                "Overwhelmingly Negative",
            ]
        );
        assert_eq!(review_label(10, Lang::En), "Overwhelmingly Positive");
        assert_eq!(review_label(0, Lang::En), "Overwhelmingly Negative");
        let zh: Vec<&str> = (1..=9).rev().map(|s| review_label(s, Lang::ZhTw)).collect();
        assert_eq!(
            zh,
            [
                "壓倒性好評", // cjk-ok: Steam's zh-TW label
                "極度好評",   // cjk-ok: Steam's zh-TW label
                "好評",       // cjk-ok: Steam's zh-TW label
                "大多好評",   // cjk-ok: Steam's zh-TW label
                "褒貶不一",   // cjk-ok: Steam's zh-TW label
                "大多負評",   // cjk-ok: Steam's zh-TW label
                "負評",       // cjk-ok: Steam's zh-TW label
                "極度負評",   // cjk-ok: Steam's zh-TW label
                "壓倒性負評", // cjk-ok: Steam's zh-TW label
            ]
        );
        for (lang, worst, mixed, best) in [
            (Lang::Ja, "圧倒的に不評", "賛否両論", "圧倒的に好評"), // cjk-ok: Steam's ja labels
            (
                Lang::De,
                "Äußerst negativ",
                "Ausgeglichen",
                "Äußerst positiv",
            ),
            (Lang::Ko, "압도적으로 부정적", "복합적", "압도적으로 긍정적"), // cjk-ok: Steam's ko labels
        ] {
            assert_eq!(review_label(1, lang), worst);
            assert_eq!(review_label(5, lang), mixed);
            assert_eq!(review_label(9, lang), best);
            let all: HashSet<&str> = (1..=9).map(|s| review_label(s, lang)).collect();
            assert_eq!(all.len(), 9, "{lang:?}");
        }
    }

    /// The store item has the review summary only when the facts have one.
    #[test]
    fn store_items_have_reviews_when_known() {
        let lib = library();
        let mut store = game(&lib, ELDEN_RING).store.clone();
        store.reviews = Some(1000);
        store.positive = Some(93);
        store.score = Some(9);
        let item: serde_json::Value =
            serde_json::from_str(&store_item(ELDEN_RING, &store, Lang::En)).unwrap();
        assert_eq!(
            item["reviews"]["summary_filtered"],
            json!({"review_count": 1000, "percent_positive": 93, "review_score": 9,
                "review_score_label": "Overwhelmingly Positive"})
        );
        assert_eq!(item["tagids"], json!(store.tags));
        assert_eq!(
            item["release"]["steam_release_date"],
            json!(unix(store.released.unwrap()))
        );
        let mut soon = store.clone();
        soon.released = None;
        let item: serde_json::Value =
            serde_json::from_str(&store_item(ELDEN_RING, &soon, Lang::En)).unwrap();
        assert_eq!(item.get("release"), None);
        for missing in 0..3 {
            let mut partial = store.clone();
            match missing {
                0 => partial.reviews = None,
                1 => partial.positive = None,
                _ => partial.score = None,
            }
            let item: serde_json::Value =
                serde_json::from_str(&store_item(ELDEN_RING, &partial, Lang::En)).unwrap();
            assert_eq!(item.get("reviews"), None, "{missing}");
        }
    }

    #[test]
    fn covers_differ_and_are_header_sized() {
        let a = image::load_from_memory(&cover(1)).unwrap();
        assert_eq!((a.width(), a.height()), COVER_SIZE);
        assert_ne!(cover(1), cover(2));
        assert_eq!(cover(3), cover(3));
    }

    #[test]
    fn colors() {
        assert_eq!(hsl(0.0, 1.0, 0.5), [255, 0, 0]);
        assert_eq!(hsl(120.0, 1.0, 0.5), [0, 255, 0]);
        assert_eq!(hsl(240.0, 1.0, 0.5), [0, 0, 255]);
        assert_eq!(hsl(60.0, 1.0, 0.5), [255, 255, 0]);
        assert_eq!(hsl(180.0, 1.0, 0.5), [0, 255, 255]);
        assert_eq!(hsl(300.0, 1.0, 0.5), [255, 0, 255]);
        assert_eq!(hsl(0.0, 0.0, 1.0), [255, 255, 255]);
        assert_eq!(mix([0, 100, 200], [200, 100, 0], 0.5), [100, 100, 100]);
        assert_eq!(mix([0, 0, 0], [200, 200, 200], 2.0), [200, 200, 200]);
        assert_eq!(mix([0, 0, 0], [200, 200, 200], -1.0), [0, 0, 0]);
    }

    #[test]
    fn played_and_released_times() {
        let lib = library();
        let g = &lib.games[0];
        // 413150 is 3 more than a multiple of 7.
        assert_eq!(played_at(g, NOW), Some(NOW - 2 * DAY - 3 * 3_600));
        assert_eq!(minutes(86.5), 5190);
        assert_eq!(
            unix(NaiveDate::from_ymd_opt(2021, 3, 18).unwrap()),
            1_616_068_800
        );
    }
}
