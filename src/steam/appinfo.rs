//! Parses Steam's appcache\appinfo.vdf (binary, read-only) and takes from each app the data dynamic collection conditions use:
//! type, store tags, store categories, controller support, Steam Deck/SteamOS/Steam Machine/Steam Frame
//! compatibility and supported languages; also the time of the last public branch release (the "last updated" column).
//!
//! Valve has no official documentation; the format follows public third-party implementations (xPaw/SteamAppInfo and ValveKeyValue):
//! - Header: magic (u32, the low byte is the version: 0x27, 0x28, 0x29), universe (u32);
//!   from 0x29 on, followed by the i64 string table offset (from the start of the file).
//! - String table (from 0x29 on): a u32 count, then that many UTF-8 strings ending in 0.
//! - Each app: appid (u32, 0 means the end), size (u32, the number of bytes from here to the end of this app),
//!   infoState (u32), lastUpdated (u32), picsToken (u64), SHA-1 (20), changeNumber (u32),
//!   from 0x28 on followed by the SHA-1 of the binary data (20), and finally the binary KeyValues.
//! - Binary KeyValues: each node is a type byte + key name + value; from 0x29 on the key name is a string table index (i32),
//!   before that a string ending in 0; 0x08 or 0x0B ends a block.
//!
//! All numbers are little-endian. A wrong header, string table or length returns an error; content of a single app that is not understood skips only that app;
//! no panics, no out-of-bounds reads, no endless loops.
//!
//! Since format 42 (Steam, late 2026) there is no single appinfo.vdf: Steam keeps the same data
//! in up to 256 files appcache\appinfo\appinfo_00.vdf … appinfo_ff.vdf, and deletes the single
//! file once it has converted it. A shard file is, in this order (SteamDB's SteamAppInfo,
//! "Shard Files"):
//! - a 44-byte header of eleven u32: magic (version 0x2A), universe, shard number, shard count,
//!   app count, index size, string count, string table size, data size, CRC-32 of the index and
//!   the string table, CRC-32 of the 40 header bytes before it;
//! - the index: per app its appid, data offset (from the start of the data), data size and the
//!   size of a summary that follows (fields that Steam derives from the KeyValues; skipped here);
//! - the string table: that many null-terminated strings, without a count in front;
//! - the data: per app the SHA-1 of its binary KeyValues (20 bytes), then the KeyValues, whose
//!   keys are indexes into the shard's own string table.
//!
//! The sizes in the header must add up to the file's length, and both CRCs must match; a shard
//! that fails either is unreadable as a whole. An app whose entry cannot be read skips only that
//! app.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::paths::read_bytes_with_retry;
use super::{ParseProblem, SteamError};
use crate::t;

const FILE_NAME: &str = "appinfo.vdf";
/// The fixed part of magic without the version byte.
const MAGIC_BASE: u32 = 0x0756_4400;
const OLDEST_VERSION: u32 = 0x27;
/// First version with the SHA-1 of the binary data.
const BINARY_SHA_VERSION: u32 = 0x28;
/// First version whose key names use the string table.
const STRING_TABLE_VERSION: u32 = 0x29;
/// Limit on KeyValues nesting depth, so a malicious or damaged file cannot use up the stack.
const MAX_DEPTH: usize = 64;
/// The folder in appcache that holds the shard files (format 42).
const SHARD_DIR: &str = "appinfo";
/// The format version of the shard files.
const SHARD_VERSION: u32 = 0x2A;
/// The length of a shard header.
const SHARD_HEADER_LEN: usize = 44;
/// The header bytes that the header CRC covers: all the fields before it.
const SHARD_HEADER_CRC_COVERS: usize = 40;
/// The fixed fields of an index entry (appid, offset, size, summary size).
const INDEX_ENTRY_LEN: usize = 16;
/// The SHA-1 in front of each app's KeyValues in a shard.
const DATA_SHA_LEN: usize = 20;

/// Appinfo data by appid; an app appinfo does not have counts as having no tags, categories and so on (Steam counts it that way too).
pub type AppMetaMap = HashMap<u32, AppMeta>;

/// Result of one read: the data read, plus the number of apps skipped because their content was not understood.
#[derive(Debug, Default)]
pub struct AppMetaLoad {
    pub map: AppMetaMap,
    pub skipped: usize,
    /// Shard files that could not be read and whose number of apps is unknown (a damaged
    /// header, or the file is locked); their apps have no data. Shards whose header can be
    /// trusted count their apps into skipped instead.
    pub unread_shards: usize,
    /// Shard files that could not be read again when the user asked for it, whose apps still have
    /// the data from before.
    pub kept_shards: usize,
    /// What the map lacks after this reading, also when an earlier one has reported it.
    pub unread: UnreadApps,
}

impl AppMetaLoad {
    fn skip(&mut self, appid: u32) {
        self.skipped += 1;
        self.unread.skipped.insert(appid);
    }
}

/// Apps whose appinfo entry is there but was not read. Most apps that the data lacks have none.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnreadApps {
    /// Apps whose entry was not understood.
    pub skipped: HashSet<u32>,
    /// A shard has no data because it could not be read: any app that was not read may be in it.
    pub shards: bool,
}

impl UnreadApps {
    /// Whether this app, which is not among those read, may have an entry.
    pub fn may_have(&self, appid: u32) -> bool {
        self.shards || self.skipped.contains(&appid)
    }
}

/// common/controller_support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControllerSupport {
    #[default]
    None,
    Partial,
    Full,
}

/// Data taken from appinfo for a single app. Compatibility fields: 0 unknown, 1 unsupported, 2 playable, 3 verified
/// (SteamOS has only 1 unsupported and 2 compatible); 0 when there is no data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppMeta {
    /// common/type (such as game, dlc, tool), in lower case; None when missing.
    pub kind: Option<String>,
    /// common/sortas (the sort name), in lower case; None when missing.
    pub sort_as: Option<String>,
    /// Tag IDs of common/store_tags (in order of appearance, without duplicates).
    pub store_tags: Vec<u32>,
    /// Store category IDs of common/category (the N of category_N, ascending).
    pub categories: Vec<u32>,
    pub controller: ControllerSupport,
    /// common/steam_deck_compatibility/category.
    pub deck: u8,
    /// common/steam_deck_compatibility/steamos_compatibility.
    pub steam_os: u8,
    /// common/steam_deck_compatibility/steam_machine_compatibility.
    pub machine: u8,
    /// common/steam_frame_compatibility/category.
    pub frame: u8,
    /// Supported languages: bit n is Steam language number n (see LANGUAGES).
    pub languages: u64,
    /// depots/branches/public/timeupdated: the time of the last public branch release (Unix seconds);
    /// None when missing or not positive.
    pub updated: Option<i64>,
    /// common/clienticon: the name, without .ico, of the icon Steam keeps in steam\games once it has
    /// needed it. Only a plain hash is taken, as it becomes a file name.
    pub client_icon: Option<String>,
    /// extended/listofdlc: appids of the game's DLC. Steam lists at most 64 here, also ones that the
    /// store does not have, and not always the new ones.
    pub dlc: Vec<u32>,
}

impl AppMeta {
    /// Empty data used when appinfo does not have this app.
    pub const EMPTY: AppMeta = AppMeta {
        kind: None,
        sort_as: None,
        store_tags: Vec::new(),
        categories: Vec::new(),
        controller: ControllerSupport::None,
        deck: 0,
        steam_os: 0,
        machine: 0,
        frame: 0,
        languages: 0,
        updated: None,
        client_icon: None,
        dlc: Vec::new(),
    };
}

/// Appinfo language names in the order of Steam's language numbers (ELanguage); the language group of a dynamic collection stores this number.
pub const LANGUAGES: [&str; 32] = [
    "english",
    "german",
    "french",
    "italian",
    "koreana",
    "spanish",
    "schinese",
    "tchinese",
    "russian",
    "thai",
    "japanese",
    "portuguese",
    "polish",
    "danish",
    "dutch",
    "finnish",
    "norwegian",
    "swedish",
    "hungarian",
    "czech",
    "romanian",
    "turkish",
    "brazilian",
    "bulgarian",
    "greek",
    "arabic",
    "ukrainian",
    "latam",
    "vietnamese",
    "sc_schinese",
    "indonesian",
    "malay",
];

/// Number of an appinfo language name; "korean" counts as "koreana" (Steam maps it that way too).
fn language_index(name: &[u8]) -> Option<u32> {
    let name = if name.eq_ignore_ascii_case(b"korean") {
        b"koreana".as_slice()
    } else {
        name
    };
    LANGUAGES
        .iter()
        .position(|l| l.as_bytes().eq_ignore_ascii_case(name))
        .and_then(|i| u32::try_from(i).ok())
}

/// Read-only cursor; every read checks the length first.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| t!("appinfo.ends_early", position = self.pos))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let s = self.take(N)?;
        let mut a = [0; N];
        a.copy_from_slice(s);
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    /// A string ending in 0 (without the ending 0).
    fn cstr(&mut self) -> Result<&'a [u8], String> {
        let rest = &self.buf[self.pos..];
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| t!("appinfo.unended_string", position = self.pos))?;
        let s = &rest[..len];
        self.pos += len + 1;
        Ok(s)
    }
}

/// Value of binary KeyValues; keeps only what is needed and skips the rest without storing it.
enum Node<'a> {
    Object(Vec<(&'a [u8], Node<'a>)>),
    Str(&'a [u8]),
    Int(i64),
    Other,
}

impl<'a> Node<'a> {
    fn child(&self, key: &[u8]) -> Option<&Node<'a>> {
        match self {
            Node::Object(children) => children.iter().find(|(k, _)| *k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Whether to keep a block's content: only the blocks used are kept, the rest are skipped without storing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    Skip,
    /// Top level of one app.
    Root,
    /// The appinfo block.
    AppInfo,
    /// The common block.
    Common,
    /// The depots block (only branches is looked for below it).
    Depots,
    /// The depots/branches block (only public is looked for below it).
    Branches,
    /// A block that is used, kept whole.
    All,
}

/// Blocks to keep under common.
const COMMON_OBJECTS: [&[u8]; 6] = [
    b"store_tags",
    b"category",
    b"supported_languages",
    b"languages",
    b"steam_deck_compatibility",
    b"steam_frame_compatibility",
];

fn child_keep(parent: Keep, key: &[u8]) -> Keep {
    match (parent, key) {
        (Keep::Root, b"appinfo") => Keep::AppInfo,
        (Keep::Root | Keep::AppInfo, b"common") => Keep::Common,
        (Keep::Common, k) if COMMON_OBJECTS.contains(&k) => Keep::All,
        (Keep::Root | Keep::AppInfo, b"extended") => Keep::All,
        (Keep::Root | Keep::AppInfo, b"depots") => Keep::Depots,
        (Keep::Depots, b"branches") => Keep::Branches,
        (Keep::Branches, b"public") => Keep::All,
        (Keep::All, _) => Keep::All,
        _ => Keep::Skip,
    }
}

struct KvReader<'a, 't> {
    r: Reader<'a>,
    /// String table from 0x29 on; None means key names are strings ending in 0.
    strings: Option<&'t [&'a [u8]]>,
}

impl<'a> KvReader<'a, '_> {
    fn key(&mut self) -> Result<&'a [u8], String> {
        match self.strings {
            Some(table) => {
                let at = self.r.pos;
                let i = self.r.i32()?;
                usize::try_from(i)
                    .ok()
                    .and_then(|i| table.get(i))
                    .copied()
                    .ok_or_else(|| t!("appinfo.bad_string_index", position = at, index = i))
            }
            None => self.r.cstr(),
        }
    }

    /// Reads the child nodes of a block up to the end mark; with keep as Skip they are only skipped, not stored.
    fn object(&mut self, depth: usize, keep: Keep) -> Result<Vec<(&'a [u8], Node<'a>)>, String> {
        if depth > MAX_DEPTH {
            return Err(t!("appinfo.too_deep", max = MAX_DEPTH));
        }
        let mut out = Vec::new();
        loop {
            let at = self.r.pos;
            let ty = self.r.u8()?;
            if ty == 0x08 || ty == 0x0B {
                return Ok(out);
            }
            let key = self.key()?;
            let value = match ty {
                0x00 => {
                    let child = if keep == Keep::Skip {
                        Keep::Skip
                    } else {
                        child_keep(keep, key)
                    };
                    let children = self.object(depth + 1, child)?;
                    if child == Keep::Skip {
                        Node::Other
                    } else {
                        Node::Object(children)
                    }
                }
                0x01 => Node::Str(self.r.cstr()?),
                0x02 => Node::Int(i64::from(self.r.i32()?)),
                // float32, pointer, color: 4 bytes.
                0x03 | 0x04 | 0x06 => {
                    self.r.take(4)?;
                    Node::Other
                }
                // Wide string: i32 character count (with the end), 2 bytes per character.
                0x05 => {
                    let n = usize::try_from(self.r.i32()?)
                        .map_err(|_| t!("appinfo.negative_length", position = at))?;
                    self.r.take(n.saturating_mul(2))?;
                    Node::Other
                }
                0x07 => {
                    self.r.take(8)?;
                    Node::Other
                }
                0x09 => {
                    let n = self.r.u32()? as usize;
                    self.r.take(n)?;
                    Node::Other
                }
                0x0A => Node::Int(self.r.i64()?),
                other => {
                    return Err(t!(
                        "appinfo.unknown_type",
                        position = at,
                        kind = format!("{other:#04x}")
                    ));
                }
            };
            if keep != Keep::Skip {
                out.push((key, value));
            }
        }
    }
}

fn to_u32(n: &Node) -> Option<u32> {
    match n {
        Node::Int(i) => u32::try_from(*i).ok(),
        Node::Str(s) => std::str::from_utf8(s).ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// Compatibility category (0-3); 0 (unknown) when missing or not understood.
fn to_compat(n: Option<&Node>) -> u8 {
    n.and_then(to_u32)
        .and_then(|v| u8::try_from(v).ok())
        .filter(|&v| v <= 3)
        .unwrap_or(0)
}

/// "1", "true" or a non-zero integer is true.
fn truthy(n: &Node) -> bool {
    match n {
        Node::Int(i) => *i != 0,
        Node::Str(s) => s.trim_ascii() == b"1" || s.trim_ascii().eq_ignore_ascii_case(b"true"),
        _ => false,
    }
}

fn lower(n: Option<&Node>) -> Option<String> {
    match n {
        Some(Node::Str(s)) => Some(String::from_utf8_lossy(s).to_lowercase()),
        _ => None,
    }
}

/// Supported languages: supported_languages/<language>/supported counts; only without supported_languages
/// is the old languages/<language> looked at.
fn languages(common: &Node) -> u64 {
    let mut bits = 0u64;
    let mut set = |name: &[u8]| {
        if let Some(i) = language_index(name) {
            bits |= 1 << i;
        }
    };
    if let Some(Node::Object(langs)) = common.child(b"supported_languages") {
        for (name, v) in langs {
            if v.child(b"supported").is_some_and(truthy) {
                set(name);
            }
        }
    } else if let Some(Node::Object(langs)) = common.child(b"languages") {
        for (name, v) in langs {
            if truthy(v) {
                set(name);
            }
        }
    }
    bits
}

/// Time of the last public branch release.
fn public_updated(info: &Node) -> Option<i64> {
    match info
        .child(b"depots")?
        .child(b"branches")?
        .child(b"public")?
        .child(b"timeupdated")?
    {
        Node::Int(i) => Some(*i),
        Node::Str(s) => std::str::from_utf8(s).ok()?.trim().parse().ok(),
        _ => None,
    }
    .filter(|&t| t > 0)
}

fn listed_dlc(info: &Node) -> Vec<u32> {
    let list = info.child(b"extended").and_then(|e| e.child(b"listofdlc"));
    match list {
        Some(Node::Str(s)) => String::from_utf8_lossy(s)
            .split(',')
            .filter_map(|id| id.trim().parse().ok())
            .filter(|&id| id > 0)
            .collect(),
        _ => Vec::new(),
    }
}

/// Takes the fields used under common, the DLC list and the public branch update time from the root KeyValues node of one app.
fn extract(root: &Node) -> AppMeta {
    let info = root.child(b"appinfo").unwrap_or(root);
    let updated = public_updated(info);
    let dlc = listed_dlc(info);
    let common = info.child(b"common").or_else(|| root.child(b"common"));
    let Some(common) = common else {
        return AppMeta {
            updated,
            dlc,
            ..AppMeta::default()
        };
    };
    let mut store_tags = Vec::new();
    if let Some(Node::Object(tags)) = common.child(b"store_tags") {
        for (_, v) in tags {
            if let Some(t) = to_u32(v)
                && !store_tags.contains(&t)
            {
                store_tags.push(t);
            }
        }
    }
    let mut categories = Vec::new();
    if let Some(Node::Object(cats)) = common.child(b"category") {
        for (k, v) in cats {
            let id = k
                .strip_prefix(b"category_")
                .and_then(|n| std::str::from_utf8(n).ok())
                .and_then(|n| n.parse::<u32>().ok());
            if let Some(id) = id
                && truthy(v)
            {
                categories.push(id);
            }
        }
    }
    categories.sort_unstable();
    categories.dedup();
    let controller = match lower(common.child(b"controller_support")).as_deref() {
        Some("full") => ControllerSupport::Full,
        Some("partial") => ControllerSupport::Partial,
        _ => ControllerSupport::None,
    };
    let deck = common.child(b"steam_deck_compatibility");
    let frame = common.child(b"steam_frame_compatibility");
    AppMeta {
        kind: lower(common.child(b"type")),
        sort_as: lower(common.child(b"sortas")),
        store_tags,
        categories,
        controller,
        deck: to_compat(deck.and_then(|d| d.child(b"category"))),
        steam_os: to_compat(deck.and_then(|d| d.child(b"steamos_compatibility"))),
        machine: to_compat(deck.and_then(|d| d.child(b"steam_machine_compatibility"))),
        frame: to_compat(frame.and_then(|f| f.child(b"category"))),
        languages: languages(common),
        updated,
        client_icon: lower(common.child(b"clienticon"))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())),
        dlc,
    }
}

/// Parses the bytes of appinfo.vdf. This function does not know the path: errors carry only the file name, and load_app_meta adds the full path.
pub fn parse_appinfo(bytes: &[u8]) -> Result<AppMetaLoad, SteamError> {
    parse_inner(bytes)
        .map_err(|msg| SteamError::Parse(PathBuf::from(FILE_NAME), ParseProblem::Text(msg)))
}

fn parse_inner(bytes: &[u8]) -> Result<AppMetaLoad, String> {
    let mut head = Reader::new(bytes);
    let magic = head.u32()?;
    let version = magic & 0xFF;
    if magic & !0xFF != MAGIC_BASE {
        return Err(t!("appinfo.wrong_start"));
    }
    if !(OLDEST_VERSION..=STRING_TABLE_VERSION).contains(&version) {
        return Err(t!(
            "appinfo.bad_version",
            version = format!("{version:#04x}")
        ));
    }
    head.u32()?; // universe
    let mut table = Vec::new();
    let mut entries_end = bytes.len();
    if version >= STRING_TABLE_VERSION {
        let offset = head.i64()?;
        let offset = usize::try_from(offset)
            .ok()
            .filter(|&o| o >= head.pos && o <= bytes.len())
            .ok_or_else(|| t!("appinfo.bad_table_offset", offset = offset))?;
        let mut t = Reader::new(bytes);
        t.pos = offset;
        let count = t.u32()?;
        // Every string is at least 1 byte, so the count cannot be more than the bytes left.
        if count as usize > bytes.len() - t.pos {
            return Err(t!("appinfo.bad_table_size", number = count));
        }
        table.reserve(count as usize);
        for _ in 0..count {
            table.push(t.cstr()?);
        }
        entries_end = offset;
    }
    let strings = (version >= STRING_TABLE_VERSION).then_some(table.as_slice());
    let mut r = Reader::new(&bytes[..entries_end]);
    r.pos = head.pos;
    let mut out = AppMetaLoad::default();
    let mut first_error = None;
    loop {
        let appid = r.u32()?;
        if appid == 0 {
            // When no app at all is understood, the format changed or the string table is wrong, not single records broken.
            return match first_error {
                Some(e) if out.map.is_empty() => Err(e),
                _ => Ok(out),
            };
        }
        let size = r.u32()? as usize;
        let body = r
            .take(size)
            .map_err(|_| t!("appinfo.bad_app_size", appid = appid, size = size))?;
        let mut kv = KvReader {
            r: Reader::new(body),
            strings,
        };
        // infoState, lastUpdated, picsToken, SHA-1, changeNumber.
        let mut skip = 4 + 4 + 8 + 20 + 4;
        if version >= BINARY_SHA_VERSION {
            skip += 20;
        }
        kv.r.take(skip)
            .map_err(|e| t!("appinfo.app_error", appid = appid, error = e))?;
        match kv.object(0, Keep::Root) {
            Ok(parsed) => {
                out.map.insert(appid, extract(&Node::Object(parsed)));
            }
            Err(e) => {
                out.skip(appid);
                first_error
                    .get_or_insert_with(|| t!("appinfo.app_error", appid = appid, error = e));
            }
        }
    }
}

/// Path of Steam's appinfo.vdf.
pub fn appinfo_path(root: &Path) -> PathBuf {
    root.join("appcache").join(FILE_NAME)
}

/// Reads appinfo.vdf read-only and parses it.
pub fn load_app_meta(root: &Path) -> Result<AppMetaLoad, SteamError> {
    let path = appinfo_path(root);
    let bytes = read_bytes_with_retry(&path)?;
    parse_appinfo(&bytes).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

/// The folder of the shard files (format 42).
pub fn shard_dir(root: &Path) -> PathBuf {
    root.join("appcache").join(SHARD_DIR)
}

/// The shard number in a file name appinfo_XX.vdf (two hex digits, any case).
fn shard_number(name: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    let hex = name.strip_prefix("appinfo_")?.strip_suffix(".vdf")?;
    if hex.len() != 2 {
        return None;
    }
    u8::from_str_radix(hex, 16).ok()
}

fn shard_name(number: u8) -> String {
    format!("appinfo_{number:02x}.vdf")
}

/// What a directory entry says about a file: its size and modified time.
type FileStamp = (u64, Option<SystemTime>);

fn file_stamp(meta: &std::fs::Metadata) -> FileStamp {
    (meta.len(), meta.modified().ok())
}

/// What the loader compares to notice a change in Steam's appinfo data, from metadata only:
/// the single file and the listing of the shard folder. Reading it opens no file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppInfoStamp {
    /// appinfo.vdf; None when there is none.
    file: Option<FileStamp>,
    /// The shard files by number, in order; empty when the folder is missing or unreadable.
    shards: Vec<(u8, FileStamp)>,
}

impl AppInfoStamp {
    /// The single file is read when it exists and no shard is newer: Steam deletes it after
    /// converting it to shards, so shards that are newer than it are the current data.
    fn single_file(&self) -> bool {
        let Some((_, time)) = self.file else {
            return false;
        };
        self.shards.iter().all(|(_, (_, t))| *t <= time)
    }
}

/// Measures appinfo.vdf and the shard folder (metadata only).
pub fn appinfo_stamp(root: &Path) -> AppInfoStamp {
    let file = std::fs::metadata(appinfo_path(root))
        .ok()
        .map(|m| file_stamp(&m));
    let mut shards = Vec::new();
    if let Ok(entries) = std::fs::read_dir(shard_dir(root)) {
        for entry in entries.flatten() {
            let Some(number) = entry.file_name().to_str().and_then(shard_number) else {
                continue;
            };
            let stamp = entry.metadata().map_or((0, None), |m| file_stamp(&m));
            shards.push((number, stamp));
        }
    }
    shards.sort_unstable_by_key(|&(n, _)| n);
    shards.dedup_by_key(|&mut (n, _)| n);
    AppInfoStamp { file, shards }
}

/// Why a shard could not be read, and how many apps it holds when its header is intact.
type ShardFailure = (String, Option<usize>);

/// The header fields of a shard that the reader uses.
struct ShardHeader {
    number: u32,
    apps: u32,
    index_size: usize,
    strings: u32,
    table_size: usize,
    data_size: usize,
    index_crc: u32,
}

fn shard_header(bytes: &[u8]) -> Result<ShardHeader, String> {
    let mut r = Reader::new(bytes);
    let magic = r.u32()?;
    let version = magic & 0xFF;
    if magic & !0xFF != MAGIC_BASE {
        return Err(t!("appinfo.wrong_start"));
    }
    if version != SHARD_VERSION {
        return Err(t!(
            "appinfo.bad_version",
            version = format!("{version:#04x}")
        ));
    }
    let mut fields = [0u32; 10];
    for f in &mut fields {
        *f = r.u32()?;
    }
    let [
        _universe,
        number,
        _count,
        apps,
        index_size,
        strings,
        table_size,
        data_size,
        index_crc,
        header_crc,
    ] = fields;
    if crc32fast::hash(&bytes[..SHARD_HEADER_CRC_COVERS]) != header_crc {
        return Err(t!("appinfo.bad_header_crc"));
    }
    Ok(ShardHeader {
        number,
        apps,
        index_size: index_size as usize,
        strings,
        table_size: table_size as usize,
        data_size: data_size as usize,
        index_crc,
    })
}

/// Parses one shard file; number is the one in its file name.
fn parse_shard(bytes: &[u8], number: u8) -> Result<AppMetaLoad, ShardFailure> {
    let header = shard_header(bytes).map_err(|e| (e, None))?;
    // Every app takes at least one index entry, so no more than that can be in the index.
    let apps = (header.apps as usize).min(header.index_size / INDEX_ENTRY_LEN);
    shard_body(bytes, number, &header).map_err(|e| (e, Some(apps)))
}

fn shard_body(bytes: &[u8], number: u8, h: &ShardHeader) -> Result<AppMetaLoad, String> {
    if h.number != u32::from(number) {
        return Err(t!(
            "appinfo.wrong_shard",
            expected = number,
            found = h.number
        ));
    }
    let expected = [h.index_size, h.table_size, h.data_size]
        .iter()
        .fold(SHARD_HEADER_LEN as u64, |sum, &n| sum + n as u64);
    if expected != bytes.len() as u64 {
        return Err(t!(
            "appinfo.bad_shard_size",
            size = bytes.len(),
            expected = expected
        ));
    }
    let index_end = SHARD_HEADER_LEN + h.index_size;
    let table_end = index_end + h.table_size;
    if crc32fast::hash(&bytes[SHARD_HEADER_LEN..table_end]) != h.index_crc {
        return Err(t!("appinfo.bad_index_crc"));
    }
    // Every string takes at least its ending byte.
    if h.strings as usize > h.table_size {
        return Err(t!("appinfo.bad_table_size", number = h.strings));
    }
    let mut t = Reader::new(&bytes[..table_end]);
    t.pos = index_end;
    let table = (0..h.strings)
        .map(|_| t.cstr())
        .collect::<Result<Vec<_>, _>>()?;
    let data = &bytes[table_end..];
    let mut index = Reader::new(&bytes[..index_end]);
    index.pos = SHARD_HEADER_LEN;
    let mut out = AppMetaLoad::default();
    let mut first_error = None;
    for _ in 0..h.apps {
        let appid = index.u32()?;
        let offset = index.u32()? as usize;
        let size = index.u32()? as usize;
        let summary = index.u32()? as usize;
        index.take(summary)?;
        let Some(body) = data.get(offset..).and_then(|d| d.get(..size)) else {
            out.skip(appid);
            first_error
                .get_or_insert_with(|| t!("appinfo.bad_app_size", appid = appid, size = size));
            continue;
        };
        let mut kv = KvReader {
            r: Reader::new(body),
            strings: Some(&table),
        };
        match kv
            .r
            .take(DATA_SHA_LEN)
            .and_then(|_| kv.object(0, Keep::Root))
        {
            Ok(parsed) => {
                out.map.insert(appid, extract(&Node::Object(parsed)));
            }
            Err(e) => {
                out.skip(appid);
                first_error
                    .get_or_insert_with(|| t!("appinfo.app_error", appid = appid, error = e));
            }
        }
    }
    // Every app unreadable: the format changed or the file is half written, not one bad entry.
    match first_error {
        Some(e) if out.map.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// Reads and parses one shard file, read-only. One try only, unlike the single file: a shard
/// that cannot be read (locked) is read again when it changes or on the next explicit check,
/// so that many locked shards do not hold up the loader for a second each.
fn read_shard(path: &Path, number: u8) -> Result<AppMetaLoad, (SteamError, Option<usize>)> {
    let bytes = std::fs::read(path).map_err(|e| (SteamError::Io(path.to_path_buf(), e), None))?;
    parse_shard(&bytes, number).map_err(|(reason, apps)| {
        (
            SteamError::Parse(path.to_path_buf(), ParseProblem::Text(reason)),
            apps,
        )
    })
}

/// One shard as the reader last saw it.
struct Shard {
    stamp: FileStamp,
    /// The apps of the last reading that succeeded; None when none has.
    apps: Option<AppMetaMap>,
    /// The apps that the same reading did not understand.
    skipped: HashSet<u32>,
    /// Why the last reading failed (the apps, if any, are from before); None when it did not.
    failed: Option<SteamError>,
    /// Missing from the last listing; dropped when it is missing from the next one too.
    missing: bool,
}

/// Reads Steam's appinfo data, in whichever of the two layouts is current, and keeps what it
/// read of each shard: a later reading parses only the shards whose size or time changed, and
/// a shard that cannot be read (Steam may be rewriting it) keeps its apps from before.
#[derive(Default)]
pub struct AppInfoReader {
    shards: HashMap<u8, Shard>,
    /// The last reading failed for a file that exists: worth trying again on request.
    failed: bool,
}

impl AppInfoReader {
    /// Whether the last reading failed for a file that exists (locked, damaged, ...).
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Whether a shard that is still kept was missing from the last listing: the next check
    /// reads again, to drop it if it is still missing.
    pub fn vanished(&self) -> bool {
        self.shards.values().any(|s| s.missing)
    }

    /// Reads the data; before is the stamp measured just before, so that a file that changes
    /// while it is read differs from it and is read again. retry_failed also rereads the shards
    /// whose last reading failed.
    pub fn load(
        &mut self,
        root: &Path,
        before: &AppInfoStamp,
        retry_failed: bool,
    ) -> Result<AppMetaLoad, SteamError> {
        if before.single_file() {
            self.shards.clear();
            let result = load_app_meta(root);
            self.failed = result.is_err();
            return result;
        }
        let dir = shard_dir(root);
        if before.shards.is_empty() {
            self.shards.clear();
            return Err(match std::fs::read_dir(&dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    self.failed = true;
                    SteamError::Io(dir, e)
                }
                _ => {
                    self.failed = false;
                    let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
                    SteamError::Io(appinfo_path(root), missing)
                }
            });
        }
        // A shard missing from the listing keeps its apps until it is missing from two listings
        // in a row: Steam may be replacing it (delete, then create).
        self.shards.retain(|n, s| {
            let listed = before.shards.iter().any(|(m, _)| m == n);
            let keep = listed || !s.missing;
            s.missing = !listed;
            keep
        });
        let mut out = AppMetaLoad::default();
        for &(number, stamp) in &before.shards {
            let current = self
                .shards
                .get(&number)
                .is_some_and(|s| s.stamp == stamp && !(retry_failed && s.failed.is_some()));
            if current {
                continue;
            }
            let path = dir.join(shard_name(number));
            let result = read_shard(&path, number);
            let shard = self.shards.entry(number).or_insert(Shard {
                stamp,
                apps: None,
                skipped: HashSet::new(),
                failed: None,
                missing: false,
            });
            shard.stamp = stamp;
            match result {
                Ok(load) => {
                    out.skipped += load.skipped;
                    shard.apps = Some(load.map);
                    shard.skipped = load.unread.skipped;
                    shard.failed = None;
                }
                Err((e, apps)) => {
                    // A file that changed since the stamp is being written: it is read again
                    // once it has settled, so it is not reported now. A reader that reads only once
                    // is told by out.unread.
                    let settled = std::fs::metadata(&path).is_ok_and(|m| file_stamp(&m) == stamp);
                    match (&shard.apps, apps) {
                        _ if !settled => {}
                        (Some(_), _) => out.kept_shards += usize::from(retry_failed),
                        (None, Some(n)) => out.skipped += n,
                        (None, None) => out.unread_shards += 1,
                    }
                    shard.failed = Some(e);
                }
            }
        }
        self.failed = self.shards.values().any(|s| s.failed.is_some());
        // No data and a failure, also one from an earlier reading: an error, so the app keeps what
        // it had. The error is handed over with its shard, which is then read again next time.
        let no_data = |s: &Shard| s.apps.as_ref().is_none_or(AppMetaMap::is_empty);
        if self.shards.values().all(no_data) {
            for (number, _) in &before.shards {
                if self.shards.get(number).is_some_and(|s| s.failed.is_some())
                    && let Some(e) = self.shards.remove(number).and_then(|s| s.failed)
                {
                    return Err(e);
                }
            }
        }
        for shard in self.shards.values() {
            let Some(apps) = &shard.apps else {
                out.unread.shards = true;
                continue;
            };
            out.map
                .extend(apps.iter().map(|(id, meta)| (*id, meta.clone())));
            out.unread.skipped.extend(&shard.skipped);
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    /// Invented KeyValues node, for building binary data for tests.
    enum Kv {
        Obj(&'static str, Vec<Kv>),
        Str(&'static str, &'static str),
        I32(&'static str, i32),
        U64(&'static str, u64),
        /// Any type: the raw bytes of the type byte, the key name and the value.
        Raw(u8, &'static str, &'static [u8]),
    }

    /// Builds binary KeyValues; when table is Some, key names are written as string table indexes (new strings are added).
    fn encode(nodes: &[Kv], table: &mut Option<Vec<String>>, out: &mut Vec<u8>) {
        fn key(k: &str, table: &mut Option<Vec<String>>, out: &mut Vec<u8>) {
            match table {
                Some(t) => {
                    let i = t.iter().position(|s| s == k).unwrap_or_else(|| {
                        t.push(k.to_string());
                        t.len() - 1
                    });
                    out.extend((i as i32).to_le_bytes());
                }
                None => {
                    out.extend(k.as_bytes());
                    out.push(0);
                }
            }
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
                Kv::U64(k, v) => {
                    out.push(0x07);
                    key(k, table, out);
                    out.extend(v.to_le_bytes());
                }
                Kv::Raw(ty, k, v) => {
                    out.push(*ty);
                    key(k, table, out);
                    out.extend(*v);
                }
            }
        }
    }

    /// Builds a whole appinfo.vdf (of the given version).
    fn build(version: u32, apps: &[(u32, Vec<Kv>)]) -> Vec<u8> {
        let mut table = (version >= 0x29).then(Vec::new);
        let mut out = Vec::new();
        out.extend((MAGIC_BASE | version).to_le_bytes());
        out.extend(1u32.to_le_bytes());
        let offset_at = out.len();
        if version >= 0x29 {
            out.extend(0i64.to_le_bytes());
        }
        for (appid, kv) in apps {
            let mut body = Vec::new();
            body.extend(2u32.to_le_bytes()); // infoState
            body.extend(1_700_000_000u32.to_le_bytes()); // lastUpdated
            body.extend(0u64.to_le_bytes()); // picsToken
            body.extend([0xAA; 20]); // SHA-1
            body.extend(123u32.to_le_bytes()); // changeNumber
            if version >= 0x28 {
                body.extend([0xBB; 20]);
            }
            encode(kv, &mut table, &mut body);
            body.push(0x08);
            out.extend(appid.to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
        }
        out.extend(0u32.to_le_bytes());
        if let Some(t) = table {
            let offset = out.len() as i64;
            out[offset_at..offset_at + 8].copy_from_slice(&offset.to_le_bytes());
            out.extend((t.len() as u32).to_le_bytes());
            for s in t {
                out.extend(s.as_bytes());
                out.push(0);
            }
        }
        out
    }

    /// Two invented apps: 10 has a type and tags (with a duplicate), 20 has no common/store_tags.
    fn sample_apps() -> Vec<(u32, Vec<Kv>)> {
        vec![
            (
                10,
                vec![Kv::Obj(
                    "appinfo",
                    vec![
                        Kv::I32("appid", 10),
                        Kv::Obj(
                            "common",
                            vec![
                                Kv::Str("name", "Sample Game"),
                                Kv::Str("type", "Game"),
                                Kv::Obj(
                                    "store_tags",
                                    vec![Kv::I32("0", 19), Kv::I32("1", 12095), Kv::I32("2", 19)],
                                ),
                                Kv::U64("gameid", 10),
                                Kv::Str("controller_support", "full"),
                                Kv::Str("sortas", "Sample Game, The"),
                                Kv::Str("clienticon", "00AA11bb"),
                                Kv::Obj(
                                    "category",
                                    vec![
                                        Kv::Str("category_28", "1"),
                                        Kv::I32("category_2", 1),
                                        Kv::I32("category_99", 0),
                                        Kv::Str("bogus", "1"),
                                    ],
                                ),
                                Kv::Obj(
                                    "steam_deck_compatibility",
                                    vec![
                                        Kv::I32("category", 3),
                                        Kv::I32("steamos_compatibility", 2),
                                        Kv::I32("steam_machine_compatibility", 2),
                                        Kv::Obj("configuration", vec![Kv::I32("small_text", 0)]),
                                    ],
                                ),
                                Kv::Obj("steam_frame_compatibility", vec![Kv::I32("category", 9)]),
                                Kv::Obj(
                                    "supported_languages",
                                    vec![
                                        Kv::Obj("english", vec![Kv::Str("supported", "true")]),
                                        Kv::Obj(
                                            "tchinese",
                                            vec![
                                                Kv::Str("supported", "true"),
                                                Kv::Str("subtitles", "true"),
                                            ],
                                        ),
                                        Kv::Obj("german", vec![Kv::Str("subtitles", "true")]),
                                        Kv::Obj("klingon", vec![Kv::Str("supported", "true")]),
                                    ],
                                ),
                                // With supported_languages, the old languages is not looked at.
                                Kv::Obj("languages", vec![Kv::Str("french", "1")]),
                            ],
                        ),
                        Kv::Obj(
                            "extended",
                            vec![
                                Kv::Str("developer", "Nobody"),
                                Kv::Str("listofdlc", "20,0, 30,,x"),
                            ],
                        ),
                        Kv::Obj(
                            "depots",
                            vec![
                                Kv::Obj("11", vec![Kv::Obj("manifests", vec![])]),
                                Kv::Obj(
                                    "branches",
                                    vec![
                                        Kv::Obj(
                                            "public",
                                            vec![
                                                Kv::Str("buildid", "42"),
                                                Kv::Str("timeupdated", "1700000123"),
                                            ],
                                        ),
                                        Kv::Obj("beta", vec![Kv::Str("timeupdated", "1800000000")]),
                                    ],
                                ),
                            ],
                        ),
                    ],
                )],
            ),
            (
                20,
                vec![Kv::Obj(
                    "appinfo",
                    vec![
                        Kv::I32("appid", 20),
                        Kv::Obj(
                            "common",
                            vec![
                                Kv::Str("type", "DLC"),
                                Kv::Obj(
                                    "languages",
                                    vec![
                                        Kv::Str("english", "1"),
                                        Kv::Str("french", "0"),
                                        Kv::Str("korean", "1"),
                                    ],
                                ),
                            ],
                        ),
                    ],
                )],
            ),
        ]
    }

    /// Invented appinfo.vdf (version 0x29): app 10 has tags 19 and 12095, app 20 has no tags.
    pub(crate) fn sample_file() -> Vec<u8> {
        build(0x29, &sample_apps())
    }

    fn check_sample(bytes: &[u8]) {
        let load = parse_appinfo(bytes).unwrap();
        assert_eq!(load.skipped, 0);
        let apps = load.map;
        assert_eq!(apps.len(), 2);
        assert_eq!(
            apps[&10],
            AppMeta {
                kind: Some("game".into()),
                sort_as: Some("sample game, the".into()),
                store_tags: vec![19, 12095],
                categories: vec![2, 28],
                controller: ControllerSupport::Full,
                deck: 3,
                steam_os: 2,
                machine: 2,
                // Values outside 0-3 are not understood and count as unknown.
                frame: 0,
                // english (0) and tchinese (7); german with subtitles only does not count.
                languages: 1 | 1 << 7,
                // Only the public branch counts, not beta.
                updated: Some(1_700_000_123),
                client_icon: Some("00aa11bb".into()),
                dlc: vec![20, 30],
            }
        );
        assert_eq!(
            apps[&20],
            AppMeta {
                kind: Some("dlc".into()),
                // Old-format languages: english (0) and korean (counts as koreana, 4).
                languages: 1 | 1 << 4,
                ..AppMeta::default()
            }
        );
    }

    #[test]
    fn parses_v29_with_string_table() {
        check_sample(&build(0x29, &sample_apps()));
    }

    #[test]
    fn parses_v28_and_v27_with_inline_keys() {
        check_sample(&build(0x28, &sample_apps()));
        check_sample(&build(0x27, &sample_apps()));
    }

    /// It becomes part of a path, so only a plain hash is taken.
    #[test]
    fn a_client_icon_that_is_not_a_hash_is_left_out() {
        for name in ["", "..\\..\\x", "a b", "a.ico", "xyz"] {
            let common = vec![Kv::Str("clienticon", name)];
            let app = vec![(5, vec![Kv::Obj("appinfo", vec![Kv::Obj("common", common)])])];
            let meta = &parse_appinfo(&build(0x29, &app)).unwrap().map[&5];
            assert_eq!(meta.client_icon, None, "{name:?}");
        }
    }

    #[test]
    fn updated_needs_public_branch_time() {
        let app = |depots: Vec<Kv>| {
            vec![(
                5,
                vec![Kv::Obj(
                    "appinfo",
                    vec![
                        Kv::Obj("common", vec![Kv::Str("type", "Game")]),
                        Kv::Obj("depots", depots),
                    ],
                )],
            )]
        };
        let parse = |depots| parse_appinfo(&build(0x29, &app(depots))).unwrap().map[&5].updated;
        assert_eq!(parse(vec![]), None, "no branches");
        assert_eq!(
            parse(vec![Kv::Obj(
                "branches",
                vec![Kv::Obj("beta", vec![Kv::I32("timeupdated", 9)])]
            )]),
            None,
            "no public branch"
        );
        assert_eq!(
            parse(vec![Kv::Obj(
                "branches",
                vec![Kv::Obj(
                    "public",
                    vec![Kv::I32("timeupdated", 1_600_000_000)]
                )]
            )]),
            Some(1_600_000_000),
            "integer value"
        );
        assert_eq!(
            parse(vec![Kv::Obj(
                "branches",
                vec![Kv::Obj("public", vec![Kv::Str("timeupdated", "0")])]
            )]),
            None,
            "0 counts as none"
        );
        // The update time can be read even without common.
        let bare = vec![(
            6,
            vec![Kv::Obj(
                "appinfo",
                vec![Kv::Obj(
                    "depots",
                    vec![Kv::Obj(
                        "branches",
                        vec![Kv::Obj("public", vec![Kv::Str("timeupdated", "77")])],
                    )],
                )],
            )],
        )];
        assert_eq!(
            parse_appinfo(&build(0x29, &bare)).unwrap().map[&6].updated,
            Some(77)
        );
    }

    #[test]
    fn the_dlc_list_can_be_read_without_common() {
        let extended = vec![Kv::Str("listofdlc", "8,7")];
        let app = vec![(
            6,
            vec![Kv::Obj("appinfo", vec![Kv::Obj("extended", extended)])],
        )];
        let load = parse_appinfo(&build(0x29, &app)).unwrap();
        assert_eq!(load.map[&6].dlc, [8, 7]);
    }

    #[test]
    fn empty_file_list_is_ok() {
        let load = parse_appinfo(&build(0x29, &[])).unwrap();
        assert!(load.map.is_empty());
        assert_eq!(load.skipped, 0);
    }

    #[test]
    fn string_tag_values_are_accepted() {
        let apps = vec![(
            5,
            vec![Kv::Obj(
                "appinfo",
                vec![Kv::Obj(
                    "common",
                    vec![Kv::Obj("store_tags", vec![Kv::Str("0", "492")])],
                )],
            )],
        )];
        let parsed = parse_appinfo(&build(0x29, &apps)).unwrap().map;
        assert_eq!(parsed[&5].store_tags, [492]);
        assert_eq!(language_index(b"KOREAN"), Some(4));
        assert_eq!(language_index(b"malay"), Some(31));
        assert_eq!(language_index(b"klingon"), None);
    }

    /// A dynamic collection stores language numbers; the wrong order would filter for other languages.
    #[test]
    fn language_order_is_steam_elanguage() {
        assert_eq!(
            LANGUAGES.join(" "),
            "english german french italian koreana spanish schinese tchinese russian thai \
             japanese portuguese polish danish dutch finnish norwegian swedish hungarian czech \
             romanian turkish brazilian bulgarian greek arabic ukrainian latam vietnamese \
             sc_schinese indonesian malay"
        );
    }

    /// Nodes that are not used are skipped by the right length too, so the nodes after them read right.
    #[test]
    fn unused_node_types_are_skipped_by_length() {
        let nodes: [(u8, &'static [u8]); 7] = [
            (0x03, &[0xFF; 4]),
            (0x04, &[0xFF; 4]),
            (0x06, &[0xFF; 4]),
            (0x05, &[2, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]), // 2 characters, 2 bytes each
            (0x07, &[0xFF; 8]),
            (0x09, &[3, 0, 0, 0, 0xFF, 0xFF, 0xFF]), // 3 bytes
            (0x0A, &[0xFF; 8]),
        ];
        for (ty, value) in nodes {
            let common = vec![Kv::Raw(ty, "x", value), Kv::Str("type", "Game")];
            let apps = [(5, vec![Kv::Obj("common", common)])];
            let parsed = parse_appinfo(&build(0x29, &apps));
            let kind = parsed.map(|l| l.map[&5].kind.clone());
            assert!(
                matches!(&kind, Ok(Some(k)) if k == "game"),
                "type {ty:#04x}: {kind:?}"
            );
        }
    }

    #[test]
    fn wrong_magic_or_version_is_err() {
        let mut bytes = build(0x29, &sample_apps());
        bytes[3] = 0x08;
        assert!(matches!(parse_appinfo(&bytes), Err(SteamError::Parse(..))));
        let mut bytes = build(0x29, &sample_apps());
        bytes[0] = 0x2A;
        assert!(matches!(parse_appinfo(&bytes), Err(SteamError::Parse(..))));
        assert!(parse_appinfo(&[]).is_err());
    }

    #[test]
    fn every_truncation_is_err_not_panic() {
        for version in [0x27, 0x28, 0x29] {
            let bytes = build(version, &sample_apps());
            for len in 0..bytes.len() {
                assert!(
                    parse_appinfo(&bytes[..len]).is_err(),
                    "version {version:#x} cut to {len} bytes should return an error"
                );
            }
        }
    }

    #[test]
    fn corrupted_bytes_never_panic() {
        let bytes = build(0x29, &sample_apps());
        for i in 0..bytes.len() {
            for v in [0x00, 0x08, 0x7F, 0xFF] {
                let mut b = bytes.clone();
                b[i] = v;
                let _ = parse_appinfo(&b);
            }
        }
    }

    #[test]
    fn bad_string_index_and_huge_sizes_are_err() {
        // String table count set to 0: every key name index is out of range.
        let mut bytes = build(0x29, &sample_apps());
        let offset = i64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        bytes[offset..offset + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // A huge string table count.
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // String table offset outside the file.
        let mut bytes = build(0x29, &sample_apps());
        bytes[8..16].copy_from_slice(&i64::MAX.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        bytes[8..16].copy_from_slice(&(-1i64).to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // A huge app length.
        let mut bytes = build(0x27, &sample_apps());
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
    }

    #[test]
    fn deep_nesting_is_err_not_stack_overflow() {
        let mut body = Vec::new();
        for _ in 0..10_000 {
            body.push(0x00);
            body.extend(b"a\0");
        }
        let mut bytes = Vec::new();
        bytes.extend((MAGIC_BASE | 0x27).to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(7u32.to_le_bytes());
        let mut entry = vec![0u8; 4 + 4 + 8 + 20 + 4];
        entry.extend(body);
        bytes.extend((entry.len() as u32).to_le_bytes());
        bytes.extend(entry);
        bytes.extend(0u32.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
    }

    /// Content of one app that is not understood skips only that app, and the count is reported.
    #[test]
    fn unreadable_app_is_skipped_and_counted() {
        for version in [0x27, 0x28, 0x29] {
            let mut apps = sample_apps();
            apps.insert(0, (5, vec![Kv::Raw(0x42, "x", &[])]));
            let load = parse_appinfo(&build(version, &apps)).unwrap();
            assert_eq!(load.skipped, 1, "version {version:#x}");
            assert_eq!(load.unread.skipped, HashSet::from([5]));
            assert_eq!(load.map.len(), 2);
            assert_eq!(load.map[&10].store_tags, [19, 12095]);
        }
    }

    /// When no app is understood, the format changed: return an error, so the interface keeps the last data.
    #[test]
    fn unknown_node_type_in_every_app_is_err() {
        let apps = [5, 6].map(|id| (id, vec![Kv::Raw(0x42, "x", &[])]));
        assert!(parse_appinfo(&build(0x27, &apps)).is_err());
    }

    #[test]
    fn load_app_meta_reads_file_and_reports_path() {
        let root = std::env::temp_dir().join(format!("scs-appinfo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("appcache")).unwrap();
        std::fs::write(appinfo_path(&root), build(0x29, &sample_apps())).unwrap();
        let meta = load_app_meta(&root);
        std::fs::write(appinfo_path(&root), b"garbage").unwrap();
        let bad = load_app_meta(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let meta = meta.unwrap().map;
        assert_eq!(meta.len(), 2);
        assert_eq!(meta[&10].store_tags, [19, 12095]);
        match bad {
            Err(SteamError::Parse(p, _)) => assert!(p.starts_with(&root) && p.ends_with(FILE_NAME)),
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    /// The reason that parse_appinfo gives, in English and in Chinese.
    fn reasons(bytes: &[u8]) -> [String; 2] {
        [Lang::En, Lang::ZhTw].map(|lang| {
            with_lang(lang, || match parse_appinfo(bytes) {
                Err(SteamError::Parse(_, problem)) => problem.to_string(),
                other => panic!("unexpected: {other:?}"),
            })
        })
    }

    #[test]
    fn errors_in_both_languages() {
        assert_eq!(
            reasons(&[]),
            [
                "the data ends unexpectedly at byte 0",
                "資料在第 0 位元組意外結束" // cjk-ok: zh-TW wording
            ]
        );
        let bytes = build(0x29, &sample_apps());
        let with = |at: usize, new: &[u8]| {
            let mut changed = bytes.clone();
            changed[at..at + new.len()].copy_from_slice(new);
            reasons(&changed)
        };
        assert_eq!(
            with(3, &[0x08]),
            [
                "the file does not start like an appinfo file",
                "開頭標記不符，不是 appinfo 檔案" // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            with(0, &[0x2A]),
            ["unsupported format version 0x2a", "不支援的格式版本 0x2a"] // cjk-ok: zh-TW wording
        );
        assert_eq!(
            with(8, &(-1i64).to_le_bytes()),
            [
                "the string table offset -1 is outside the file",
                "字串表位移 -1 超出檔案範圍" // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            with(8, &i64::MAX.to_le_bytes()),
            [
                "the string table offset 9223372036854775807 is outside the file",
                "字串表位移 9223372036854775807 超出檔案範圍" // cjk-ok: zh-TW wording
            ]
        );
        let table = i64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        // One more than the bytes after the number.
        let too_many = u32::try_from(bytes.len() - table - 4 + 1).unwrap();
        assert_eq!(
            with(table, &too_many.to_le_bytes())[0],
            format!("{too_many} strings in the string table do not fit in the file")
        );
        assert_eq!(
            with(table, &u32::MAX.to_le_bytes()),
            [
                "4294967295 strings in the string table do not fit in the file",
                "字串表個數 4294967295 超出檔案範圍" // cjk-ok: zh-TW wording
            ]
        );
        let mut inline = build(0x27, &[(5, Vec::new())]);
        inline[12..16].copy_from_slice(&999u32.to_le_bytes());
        assert_eq!(
            reasons(&inline),
            [
                "the data length 999 of app 5 is outside the file",
                "app 5 的資料長度 999 超出檔案範圍" // cjk-ok: zh-TW wording
            ]
        );
    }

    #[test]
    fn errors_inside_an_app_in_both_languages() {
        let app = |ty, value| build(0x27, &[(5, vec![Kv::Raw(ty, "x", value)])]);
        let [en, zh] = reasons(&app(0x42, &[]));
        assert!(
            en.starts_with("app 5: unknown node type 0x42 at byte "),
            "{en}"
        );
        assert!(zh.starts_with("app 5：第 "), "{zh}"); // cjk-ok: zh-TW wording
        assert!(zh.ends_with(" 位元組有未知的節點型別 0x42"), "{zh}"); // cjk-ok: zh-TW wording
        let [en, zh] = reasons(&app(0x05, &[0xFF; 4]));
        assert!(
            en.starts_with("app 5: the length of the wide string at byte "),
            "{en}"
        );
        assert!(en.ends_with(" is negative"), "{en}");
        assert!(zh.ends_with(" 位元組的寬字串長度為負"), "{zh}"); // cjk-ok: zh-TW wording
    }

    #[test]
    fn nesting_is_allowed_up_to_the_limit() {
        let nested = |levels| {
            let deep = (0..levels).fold(Vec::new(), |inner, _| vec![Kv::Obj("a", inner)]);
            build(0x27, &[(5, deep)])
        };
        assert!(parse_appinfo(&nested(MAX_DEPTH)).is_ok());
        assert_eq!(
            reasons(&nested(MAX_DEPTH + 1)),
            [
                "app 5: KeyValues are nested more than 64 levels deep",
                "app 5：KeyValues 巢狀超過 64 層" // cjk-ok: zh-TW wording
            ]
        );
    }

    /// A shard file (format 42) holding these apps, with the right sizes and CRCs.
    fn build_shard(number: u8, apps: &[(u32, Vec<Kv>)]) -> Vec<u8> {
        let mut table = Some(Vec::new());
        let mut index = Vec::new();
        let mut data = Vec::new();
        for (appid, kv) in apps {
            let mut body = vec![0xBB; DATA_SHA_LEN];
            encode(kv, &mut table, &mut body);
            body.push(0x08);
            index.extend(appid.to_le_bytes());
            index.extend((data.len() as u32).to_le_bytes());
            index.extend((body.len() as u32).to_le_bytes());
            index.extend(64u32.to_le_bytes());
            index.extend([0xCC; 64]); // summary
            data.extend(body);
        }
        let table = table.unwrap();
        let mut strings = Vec::new();
        for s in &table {
            strings.extend(s.as_bytes());
            strings.push(0);
        }
        let mut out = Vec::new();
        let fields = [
            MAGIC_BASE | SHARD_VERSION,
            1,
            u32::from(number),
            256,
            apps.len() as u32,
            index.len() as u32,
            table.len() as u32,
            strings.len() as u32,
            data.len() as u32,
            0,
            0,
        ];
        for f in fields {
            out.extend(f.to_le_bytes());
        }
        out.extend(index);
        out.extend(strings);
        out.extend(data);
        fix_crcs(&mut out);
        out
    }

    /// Header field i (0 is the magic) of a shard.
    fn field(bytes: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    }

    fn set_field(bytes: &mut [u8], i: usize, value: u32) {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Recomputes both CRCs from the header's sizes, so that a test reaches the checks after them.
    fn fix_crcs(bytes: &mut [u8]) {
        let end = SHARD_HEADER_LEN + field(bytes, 5) as usize + field(bytes, 7) as usize;
        let index_crc = crc32fast::hash(&bytes[SHARD_HEADER_LEN..end.min(bytes.len())]);
        set_field(bytes, 9, index_crc);
        let header_crc = crc32fast::hash(&bytes[..SHARD_HEADER_CRC_COVERS]);
        set_field(bytes, 10, header_crc);
    }

    /// A shard with one game that has one store tag.
    pub(crate) fn tagged_shard(number: u8, appid: u32, tag: i32) -> Vec<u8> {
        let common = vec![
            Kv::Str("type", "Game"),
            Kv::Obj("store_tags", vec![Kv::I32("0", tag)]),
        ];
        build_shard(
            number,
            &[(
                appid,
                vec![Kv::Obj("appinfo", vec![Kv::Obj("common", common)])],
            )],
        )
    }

    /// A shard with one game that has one store tag, and one whose entry is not understood.
    pub(crate) fn half_understood_shard(number: u8, good: u32, tag: i32, bad: u32) -> Vec<u8> {
        let common = vec![Kv::Obj("store_tags", vec![Kv::I32("0", tag)])];
        build_shard(
            number,
            &[
                (bad, vec![Kv::Raw(0x42, "x", &[])]),
                (good, vec![Kv::Obj("common", common)]),
            ],
        )
    }

    fn shard_reason(bytes: &[u8], number: u8) -> ShardFailure {
        match parse_shard(bytes, number) {
            Err(e) => e,
            Ok(l) => panic!("expected an error, got {l:?}"),
        }
    }

    #[test]
    fn shard_reads_like_the_single_file() {
        let shard = parse_shard(&build_shard(7, &sample_apps()), 7).unwrap();
        let single = parse_appinfo(&sample_file()).unwrap();
        assert_eq!(shard.map, single.map);
        assert_eq!((shard.skipped, shard.unread_shards), (0, 0));
        assert_eq!(shard.map[&10].store_tags, [19, 12095]);
    }

    #[test]
    fn empty_shard_is_ok() {
        let bytes = build_shard(0, &[]);
        assert_eq!(bytes.len(), SHARD_HEADER_LEN);
        let load = parse_shard(&bytes, 0).unwrap();
        assert!(load.map.is_empty());
        assert_eq!(load.skipped, 0);
    }

    #[test]
    fn shard_header_checks_in_both_languages() {
        let good = build_shard(3, &sample_apps());
        let reasons = |bytes: &[u8], number| {
            [Lang::En, Lang::ZhTw].map(|lang| with_lang(lang, || shard_reason(bytes, number)))
        };
        let mut bytes = good.clone();
        bytes[3] = 0x08;
        assert_eq!(
            reasons(&bytes, 3)[0],
            ("the file does not start like an appinfo file".into(), None)
        );
        let mut bytes = good.clone();
        bytes[0] = 0x29;
        assert_eq!(
            reasons(&bytes, 3)[0],
            ("unsupported format version 0x29".into(), None)
        );
        let mut bytes = good.clone();
        set_field(&mut bytes, 1, 2); // universe, under the header CRC
        assert_eq!(
            reasons(&bytes, 3),
            [
                ("the header checksum does not match".into(), None),
                ("檔頭的檢查碼不符".into(), None) // cjk-ok: zh-TW wording
            ]
        );
        assert_eq!(
            reasons(&good, 4),
            [
                ("the file holds shard 3 instead of shard 4".into(), Some(2)),
                ("檔案存的是第 3 片，不是第 4 片".into(), Some(2)) // cjk-ok: zh-TW wording
            ]
        );
        let mut bytes = good.clone();
        bytes.push(0);
        let len = good.len();
        assert_eq!(
            reasons(&bytes, 3),
            [
                (
                    format!(
                        "the file is {} bytes long, but its header adds up to {len} bytes",
                        len + 1
                    ),
                    Some(2)
                ),
                (
                    format!(
                        "檔案長 {} 位元組，檔頭的長度加起來卻是 {len} 位元組", // cjk-ok: zh-TW wording
                        len + 1
                    ),
                    Some(2)
                )
            ]
        );
        let mut bytes = good.clone();
        bytes[SHARD_HEADER_LEN] ^= 1; // the first appid, under the index CRC
        assert_eq!(
            reasons(&bytes, 3),
            [
                (
                    "the checksum of the index and the string table does not match".into(),
                    Some(2)
                ),
                ("索引與字串表的檢查碼不符".into(), Some(2)) // cjk-ok: zh-TW wording
            ]
        );
    }

    #[test]
    fn every_shard_truncation_is_err_not_panic() {
        let bytes = build_shard(1, &sample_apps());
        for len in 0..bytes.len() {
            assert!(parse_shard(&bytes[..len], 1).is_err(), "cut to {len} bytes");
        }
    }

    #[test]
    fn corrupted_shard_bytes_never_panic() {
        let bytes = build_shard(1, &sample_apps());
        for i in 0..bytes.len() {
            for v in [0x00, 0x08, 0x7F, 0xFF] {
                let mut b = bytes.clone();
                b[i] = v;
                let _ = parse_shard(&b, 1);
                // Past the CRCs too, as if Steam had written nonsense with right checksums.
                fix_crcs(&mut b);
                let _ = parse_shard(&b, 1);
            }
        }
    }

    /// Sizes and counts from the file are not trusted, even with right CRCs.
    #[test]
    fn huge_or_wrong_shard_sizes_are_err() {
        let good = build_shard(2, &sample_apps());
        let with = |i: usize, value: u32| {
            let mut b = good.clone();
            set_field(&mut b, i, value);
            fix_crcs(&mut b);
            parse_shard(&b, 2)
        };
        for i in [5, 7, 8] {
            for value in [0, u32::MAX] {
                assert!(with(i, value).is_err(), "field {i} = {value}");
            }
        }
        // Too many strings for the table, or apps for the index.
        assert!(with(6, u32::MAX).is_err());
        assert!(with(6, field(&good, 6) + 1).is_err());
        let entries = field(&good, 5) as usize / INDEX_ENTRY_LEN;
        assert_eq!(
            with(4, u32::MAX).unwrap_err().1,
            Some(entries),
            "counted up to the index size"
        );
        assert!(with(4, 3).is_err());
        // Fewer strings than the keys use.
        assert!(with(6, 0).is_err());
    }

    /// An entry whose data lies past the end skips only that app.
    #[test]
    fn shard_entry_past_the_end_skips_that_app() {
        let mut bytes = build_shard(2, &sample_apps());
        let entry = SHARD_HEADER_LEN; // the first app's index entry
        let data_size = field(&bytes, 8);
        for (at, value) in [
            (4, data_size),
            (4, u32::MAX),
            (8, data_size + 1),
            (8, u32::MAX),
        ] {
            let mut b = bytes.clone();
            b[entry + at..entry + at + 4].copy_from_slice(&value.to_le_bytes());
            fix_crcs(&mut b);
            let load = parse_shard(&b, 2).unwrap();
            assert_eq!(load.skipped, 1);
            assert_eq!(load.unread.skipped, HashSet::from([10]));
            assert_eq!(load.map.keys().collect::<Vec<_>>(), [&20]);
        }
        // Every app past the end: the shard is unreadable, with its apps counted.
        for entry in [entry, entry + INDEX_ENTRY_LEN + 64] {
            bytes[entry + 4..entry + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        fix_crcs(&mut bytes);
        let (reason, apps) = with_lang(Lang::En, || parse_shard(&bytes, 2).unwrap_err());
        assert_eq!(apps, Some(2));
        assert!(reason.starts_with("the data length "), "{reason}");
        assert!(
            reason.ends_with(" of app 10 is outside the file"),
            "{reason}"
        );
    }

    #[test]
    fn unreadable_shard_app_is_skipped_and_counted() {
        let mut apps = sample_apps();
        apps.insert(0, (5, vec![Kv::Raw(0x42, "x", &[])]));
        let load = parse_shard(&build_shard(0, &apps), 0).unwrap();
        assert_eq!(load.skipped, 1);
        assert_eq!(load.map.len(), 2);
    }

    #[test]
    fn shard_names() {
        assert_eq!(shard_number("appinfo_00.vdf"), Some(0));
        assert_eq!(shard_number("appinfo_ff.vdf"), Some(255));
        assert_eq!(shard_number("APPINFO_1A.VDF"), Some(26));
        for name in [
            "appinfo_1.vdf",
            "appinfo_100.vdf",
            "appinfo_zz.vdf",
            "appinfo_00.tmp",
            "x_00.vdf",
        ] {
            assert_eq!(shard_number(name), None, "{name}");
        }
        assert_eq!(shard_name(10), "appinfo_0a.vdf");
    }

    /// A fake Steam folder for the reader; removed on drop.
    pub(crate) struct ShardRoot(pub PathBuf);
    impl ShardRoot {
        pub(crate) fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("scs-shards-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(shard_dir(&p)).unwrap();
            Self(p)
        }
        /// Writes a shard with its modified time secs seconds from now.
        pub(crate) fn shard(&self, number: u8, bytes: &[u8], secs: u64) {
            let p = shard_dir(&self.0).join(shard_name(number));
            std::fs::write(&p, bytes).unwrap();
            set_time(&p, secs);
        }
    }
    impl Drop for ShardRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set_time(path: &Path, secs: u64) {
        let time = SystemTime::now() + std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn read(
        reader: &mut AppInfoReader,
        root: &Path,
        retry: bool,
    ) -> Result<AppMetaLoad, SteamError> {
        reader.load(root, &appinfo_stamp(root), retry)
    }

    fn tags(load: &AppMetaLoad) -> Vec<(u32, Vec<u32>)> {
        let mut t: Vec<_> = load
            .map
            .iter()
            .map(|(id, m)| (*id, m.store_tags.clone()))
            .collect();
        t.sort_unstable();
        t
    }

    #[test]
    fn reader_joins_the_shards_and_skips_missing_ones() {
        let root = ShardRoot::new("join");
        root.shard(0, &tagged_shard(0, 100, 1), 0);
        root.shard(0x7f, &tagged_shard(0x7f, 200, 2), 0);
        root.shard(0xff, &build_shard(0xff, &[]), 0);
        // Not shards: ignored.
        std::fs::write(shard_dir(&root.0).join("appinfo_00.vdf.tmp"), b"x").unwrap();
        let mut reader = AppInfoReader::default();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1]), (200, vec![2])]);
        assert_eq!((load.skipped, load.unread_shards), (0, 0));
        assert!(!reader.failed());
    }

    #[test]
    fn reader_counts_shards_it_cannot_read() {
        let root = ShardRoot::new("count");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        // Damaged header: its apps are unknown.
        root.shard(2, b"garbage", 0);
        // Intact header, damaged index: its 2 apps are counted as skipped.
        let mut bad_index = build_shard(3, &sample_apps());
        bad_index[SHARD_HEADER_LEN] ^= 1;
        root.shard(3, &bad_index, 0);
        // Readable, with one app that is not: that app is counted.
        let mut one_bad = sample_apps();
        one_bad.insert(0, (5, vec![Kv::Raw(0x42, "x", &[])]));
        root.shard(4, &build_shard(4, &one_bad), 0);
        let mut reader = AppInfoReader::default();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(
            tags(&load),
            [(10, vec![19, 12095]), (20, vec![]), (100, vec![1])]
        );
        assert_eq!((load.skipped, load.unread_shards), (3, 1));
        assert!(reader.failed());
    }

    #[test]
    fn reader_with_no_data_at_all() {
        let root = ShardRoot::new("none");
        let mut reader = AppInfoReader::default();
        let missing = |r: Result<AppMetaLoad, SteamError>| matches!(r, Err(SteamError::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound);
        assert!(missing(read(&mut reader, &root.0, false)), "empty folder");
        std::fs::remove_dir(shard_dir(&root.0)).unwrap();
        assert!(missing(read(&mut reader, &root.0, false)), "no folder");
        assert!(!reader.failed());
        // A file in place of the folder: there, but unreadable.
        std::fs::write(shard_dir(&root.0), b"x").unwrap();
        assert!(matches!(
            read(&mut reader, &root.0, false),
            Err(SteamError::Io(..))
        ));
        assert!(reader.failed());
        std::fs::remove_file(shard_dir(&root.0)).unwrap();
        // Every shard unreadable: an error, as for a single file that cannot be read.
        std::fs::create_dir_all(shard_dir(&root.0)).unwrap();
        root.shard(1, b"garbage", 0);
        match read(&mut reader, &root.0, false) {
            Err(SteamError::Parse(p, _)) => assert!(p.ends_with("appinfo_01.vdf")),
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    /// Only the shards that changed are read again; a shard that cannot be read keeps its
    /// apps from before, and is not reported, as Steam may be writing it.
    #[test]
    fn reader_rereads_only_changed_shards_and_keeps_good_data() {
        let root = ShardRoot::new("change");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, &tagged_shard(2, 200, 2), 0);
        let mut reader = AppInfoReader::default();
        read(&mut reader, &root.0, false).unwrap();
        // Shard 1 changes; shard 2 is replaced behind the reader's back with the same size
        // and time: it is not read again, so its old data stays.
        let other = tagged_shard(2, 200, 9);
        let p2 = shard_dir(&root.0).join(shard_name(2));
        let time = std::fs::metadata(&p2).unwrap().modified().unwrap();
        std::fs::write(&p2, &other).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p2)
            .unwrap()
            .set_modified(time)
            .unwrap();
        root.shard(1, &tagged_shard(1, 100, 3), 10);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![3]), (200, vec![2])]);
        // Half written: shard 1 keeps its data and nothing is reported.
        let half = tagged_shard(1, 100, 4);
        root.shard(1, &half[..half.len() / 2], 20);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![3]), (200, vec![2])]);
        assert_eq!((load.skipped, load.unread_shards), (0, 0));
        assert!(reader.failed());
        // Written out: read again.
        root.shard(1, &half, 30);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![4]), (200, vec![2])]);
        assert!(!reader.failed());
        // A removed shard keeps its apps for one listing (Steam may be replacing it), and they
        // are gone when it is missing from the next listing too.
        std::fs::remove_file(&p2).unwrap();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![4]), (200, vec![2])]);
        assert!(reader.vanished());
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![4])]);
        assert!(!reader.vanished());
    }

    /// While the files are only watched, a damaged shard with data from before is not worth a
    /// message (Steam may be writing it); when the user asks for a refresh it is.
    #[test]
    fn a_refresh_counts_damaged_shards_that_keep_their_data() {
        let root = ShardRoot::new("kept");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, &tagged_shard(2, 200, 2), 0);
        let mut reader = AppInfoReader::default();
        let mut counts = |retry| {
            let load = read(&mut reader, &root.0, retry).unwrap();
            assert_eq!(tags(&load), [(100, vec![1]), (200, vec![2])]);
            (load.skipped, load.unread_shards, load.kept_shards)
        };
        assert_eq!(counts(true), (0, 0, 0));
        // One whose header cannot be read, and one whose number of apps is known.
        root.shard(2, b"garbage", 10);
        assert_eq!(counts(false), (0, 0, 0));
        assert_eq!(counts(true), (0, 0, 1));
        let mut damaged = tagged_shard(1, 100, 1);
        damaged.push(0);
        root.shard(1, &damaged, 10);
        assert_eq!(counts(true), (0, 0, 2));
        assert_eq!(counts(false), (0, 0, 0));
        root.shard(1, &tagged_shard(1, 100, 1), 20);
        root.shard(2, &tagged_shard(2, 200, 2), 20);
        assert_eq!(counts(true), (0, 0, 0));
    }

    /// A shard that is back in the next listing is kept, and counts as missing afresh later.
    #[test]
    fn reader_keeps_a_shard_missing_from_one_listing() {
        let root = ShardRoot::new("vanish");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, &tagged_shard(2, 200, 2), 0);
        let mut reader = AppInfoReader::default();
        read(&mut reader, &root.0, false).unwrap();
        let p2 = shard_dir(&root.0).join(shard_name(2));
        std::fs::remove_file(&p2).unwrap();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1]), (200, vec![2])]);
        // Replaced: back with new data.
        root.shard(2, &tagged_shard(2, 200, 3), 10);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1]), (200, vec![3])]);
        assert!(!reader.vanished());
        // Missing again: kept once more, then dropped.
        std::fs::remove_file(&p2).unwrap();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1]), (200, vec![3])]);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1])]);
    }

    /// A shard that cannot be opened is tried once, not retried for about a second.
    #[test]
    fn reader_does_not_wait_on_unreadable_shards() {
        let root = ShardRoot::new("locked");
        root.shard(0, &tagged_shard(0, 100, 1), 0);
        // Folders in place of shards: they are there but cannot be read.
        for n in 1..=3 {
            std::fs::create_dir(shard_dir(&root.0).join(shard_name(n))).unwrap();
        }
        // A shard that another program holds open with no sharing.
        root.shard(4, &tagged_shard(4, 200, 2), 0);
        let _locked = crate::system::hold_for_test(&shard_dir(&root.0).join(shard_name(4)), 0);
        let mut reader = AppInfoReader::default();
        let start = std::time::Instant::now();
        let load = read(&mut reader, &root.0, false).unwrap();
        let took = start.elapsed();
        assert!(
            took < std::time::Duration::from_millis(400),
            "took {took:?}"
        );
        assert_eq!(tags(&load), [(100, vec![1])]);
        assert!(reader.failed());
    }

    /// A shard that changed after the listing was taken is being written: its failure is not
    /// reported in that reading, only once the shard has settled.
    #[test]
    fn reader_does_not_report_a_shard_that_changed_after_the_listing() {
        let root = ShardRoot::new("stale");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, &tagged_shard(2, 200, 2), 0);
        let stale = appinfo_stamp(&root.0);
        root.shard(2, b"garbage", 10);
        let mut reader = AppInfoReader::default();
        let load = reader.load(&root.0, &stale, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1])]);
        assert_eq!((load.skipped, load.unread_shards), (0, 0));
        assert!(reader.failed());
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(load.unread_shards, 1, "settled: reported");
    }

    /// A shard that failed is read again on request even when it did not change.
    #[test]
    fn reader_retries_failed_shards_on_request() {
        let root = ShardRoot::new("retry");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, b"garbage", 0);
        let mut reader = AppInfoReader::default();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(load.unread_shards, 1);
        let p2 = shard_dir(&root.0).join(shard_name(2));
        let time = std::fs::metadata(&p2).unwrap().modified().unwrap();
        // Same length and time as the garbage: only a retry reads it.
        let good = tagged_shard(2, 200, 2);
        std::fs::write(&p2, &good[..7]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p2)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(
            (load.unread_shards, tags(&load).len()),
            (0, 1),
            "not reread nor reported again"
        );
        let load = read(&mut reader, &root.0, true).unwrap();
        assert_eq!(load.unread_shards, 1, "reread, still damaged");
        root.shard(2, &good, 10);
        let load = read(&mut reader, &root.0, true).unwrap();
        assert_eq!(tags(&load), [(100, vec![1]), (200, vec![2])]);
        assert!(!reader.failed());
    }

    /// With no data left, a shard that failed in an earlier reading and has not changed since is
    /// an error as well: "read, and no app has any data" would be wrong.
    #[test]
    fn reader_without_data_reports_a_shard_that_failed_before() {
        let names_shard = |r: Result<AppMetaLoad, SteamError>, name: &str| match r {
            Err(SteamError::Parse(p, _)) => assert!(p.ends_with(name), "{p:?}"),
            other => panic!("expected a parse error, got {other:?}"),
        };
        let remove = |root: &ShardRoot, number| {
            std::fs::remove_file(shard_dir(&root.0).join(shard_name(number))).unwrap();
        };
        // Both unreadable, then one of them goes away.
        let root = ShardRoot::new("no-data-a");
        root.shard(1, b"garbage", 0);
        root.shard(2, b"garbage", 0);
        let mut reader = AppInfoReader::default();
        names_shard(read(&mut reader, &root.0, false), "appinfo_01.vdf");
        remove(&root, 2);
        for _ in 0..3 {
            names_shard(read(&mut reader, &root.0, false), "appinfo_01.vdf");
            assert!(reader.failed());
        }
        // The only good one goes away; its apps are kept for one listing.
        let root = ShardRoot::new("no-data-b");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        root.shard(2, b"garbage", 0);
        let mut reader = AppInfoReader::default();
        read(&mut reader, &root.0, false).unwrap();
        remove(&root, 1);
        let load = read(&mut reader, &root.0, false).unwrap();
        assert_eq!(tags(&load), [(100, vec![1])]);
        names_shard(read(&mut reader, &root.0, false), "appinfo_02.vdf");
        // A shard that can be read but holds no app is no data either.
        root.shard(1, &build_shard(1, &[]), 10);
        names_shard(read(&mut reader, &root.0, false), "appinfo_02.vdf");
        // Without a failure it is: Steam knows no app.
        remove(&root, 2);
        read(&mut reader, &root.0, false).unwrap();
        let load = read(&mut reader, &root.0, false).unwrap();
        assert!(load.map.is_empty() && !reader.failed());
    }

    /// The single file is read when it is there and no shard is newer.
    #[test]
    fn single_file_or_shards() {
        let root = ShardRoot::new("choice");
        std::fs::write(appinfo_path(&root.0), sample_file()).unwrap();
        set_time(&appinfo_path(&root.0), 10);
        let mut reader = AppInfoReader::default();
        let ids = |reader: &mut AppInfoReader| {
            let load = read(reader, &root.0, false).unwrap();
            let mut ids: Vec<u32> = load.map.keys().copied().collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(ids(&mut reader), [10, 20], "only the single file");
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        assert_eq!(ids(&mut reader), [10, 20], "the shard is older");
        root.shard(1, &tagged_shard(1, 100, 1), 20);
        assert_eq!(ids(&mut reader), [100], "the shard is newer");
        std::fs::remove_file(appinfo_path(&root.0)).unwrap();
        assert_eq!(ids(&mut reader), [100], "converted: only shards");
    }

    #[test]
    fn single_file_rule() {
        let t = |s| Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s));
        let stamp = |file: Option<u64>, shards: &[u64]| AppInfoStamp {
            file: file.map(|s| (1, t(s))),
            shards: shards
                .iter()
                .enumerate()
                .map(|(i, &s)| (i as u8, (1, t(s))))
                .collect(),
        };
        assert!(stamp(Some(5), &[]).single_file());
        assert!(
            stamp(Some(5), &[4, 5]).single_file(),
            "same time: the single file"
        );
        assert!(!stamp(Some(5), &[4, 6]).single_file());
        assert!(!stamp(None, &[1]).single_file());
        assert!(!stamp(None, &[]).single_file());
    }

    /// The stamp changes with a shard's size or time, and with shards coming and going.
    #[test]
    fn stamp_follows_the_shard_folder() {
        let root = ShardRoot::new("stamp");
        let empty = appinfo_stamp(&root.0);
        assert_eq!(empty, AppInfoStamp::default());
        root.shard(1, &tagged_shard(1, 100, 1), 0);
        let one = appinfo_stamp(&root.0);
        assert_eq!(one.shards.len(), 1);
        assert_ne!(one, empty);
        assert_eq!(appinfo_stamp(&root.0), one, "nothing changed");
        root.shard(1, &tagged_shard(1, 100, 1), 10);
        assert_ne!(appinfo_stamp(&root.0), one, "time");
        let p = shard_dir(&root.0).join(shard_name(1));
        let before = appinfo_stamp(&root.0);
        let time = std::fs::metadata(&p).unwrap().modified().unwrap();
        std::fs::write(&p, build_shard(1, &sample_apps())).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_ne!(appinfo_stamp(&root.0), before, "size");
        std::fs::write(appinfo_path(&root.0), b"x").unwrap();
        assert!(appinfo_stamp(&root.0).file.is_some());
    }
}
