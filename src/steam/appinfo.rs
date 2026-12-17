//! 解析 Steam 的 appcache\appinfo.vdf（二進位，唯讀），取每個 app 動態收藏條件要用的資料：
//! 類型、商店標籤、商店分類、控制器支援、Steam Deck／SteamOS／Steam Machine／Steam Frame
//! 相容性、支援語言；另取公開分支最後一次發佈的時間（「最近更新」欄）。
//!
//! Valve 沒有官方文件，格式依公開的第三方實作（xPaw/SteamAppInfo 與 ValveKeyValue）：
//! - 檔頭：magic（u32，低位元組是版本：0x27、0x28、0x29）、universe（u32）；
//!   0x29 起再接 i64 的字串表位移（從檔案開頭算）。
//! - 字串表（0x29 起）：u32 個數，接著那麼多個以 0 結尾的 UTF-8 字串。
//! - 每個 app：appid（u32，0 表示結束）、size（u32，之後到這個 app 結尾的位元組數）、
//!   infoState（u32）、lastUpdated（u32）、picsToken（u64）、SHA-1（20）、changeNumber（u32），
//!   0x28 起再接二進位資料的 SHA-1（20），最後是二進位 KeyValues。
//! - 二進位 KeyValues：每個節點是型別位元組＋鍵名＋值；鍵名在 0x29 起是字串表索引（i32），
//!   之前是以 0 結尾的字串；0x08 或 0x0B 結束一個區塊。
//!
//! 所有數值皆為 little-endian。檔頭、字串表或長度不對回錯誤，單一款的內容看不懂只略過那一款；
//! 不 panic、不越界、不無限迴圈。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::paths::read_bytes_with_retry;
use super::{ParseProblem, SteamError};
use crate::t;

const FILE_NAME: &str = "appinfo.vdf";
/// magic 去掉版本位元組後的固定部分。
const MAGIC_BASE: u32 = 0x0756_4400;
const OLDEST_VERSION: u32 = 0x27;
/// 有二進位資料 SHA-1 的第一個版本。
const BINARY_SHA_VERSION: u32 = 0x28;
/// 鍵名改用字串表的第一個版本。
const STRING_TABLE_VERSION: u32 = 0x29;
/// KeyValues 巢狀層數上限，防止惡意或損壞的檔案耗盡堆疊。
const MAX_DEPTH: usize = 64;

/// 每個 appid 的 appinfo 資料；appinfo 沒有的 app 視為沒有標籤、分類等（Steam 也是這樣算）。
pub type AppMetaMap = HashMap<u32, AppMeta>;

/// 一次讀取的結果：讀到的資料，加上內容看不懂而略過的款數。
#[derive(Debug, Default)]
pub struct AppMetaLoad {
    pub map: AppMetaMap,
    pub skipped: usize,
}

/// common/controller_support。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControllerSupport {
    #[default]
    None,
    Partial,
    Full,
}

/// 單一 app 從 appinfo 取出的資料。相容性欄位：0 未知、1 不支援、2 可遊玩、3 已驗證
/// （SteamOS 只有 1 不支援、2 相容）；沒有資料時為 0。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppMeta {
    /// common/type（例如 game、dlc、tool），已轉小寫；沒有時為 None。
    pub kind: Option<String>,
    /// common/sortas（排序用名稱），已轉小寫；沒有時為 None。
    pub sort_as: Option<String>,
    /// common/store_tags 的標籤 ID（依出現順序、去重）。
    pub store_tags: Vec<u32>,
    /// common/category 的商店分類 ID（category_N 的 N，遞增）。
    pub categories: Vec<u32>,
    pub controller: ControllerSupport,
    /// common/steam_deck_compatibility/category。
    pub deck: u8,
    /// common/steam_deck_compatibility/steamos_compatibility。
    pub steam_os: u8,
    /// common/steam_deck_compatibility/steam_machine_compatibility。
    pub machine: u8,
    /// common/steam_frame_compatibility/category。
    pub frame: u8,
    /// 支援的語言：第 n 位元是 Steam 語言編號 n（見 LANGUAGES）。
    pub languages: u64,
    /// depots/branches/public/timeupdated：公開分支最後一次發佈的時間（Unix 秒）；
    /// 沒有或不是正數時為 None。
    pub updated: Option<i64>,
}

impl AppMeta {
    /// appinfo 沒有這個 app 時用的空資料。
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
    };
}

/// Steam 的語言編號（ELanguage）依序對應的 appinfo 語言名稱；動態收藏的語言組存的是這個編號。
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

/// appinfo 的語言名稱對應的編號；"korean" 視同 "koreana"（Steam 也這樣對應）。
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

/// 唯讀游標；所有讀取都先檢查長度。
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

    /// 以 0 結尾的字串（不含結尾的 0）。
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

/// 二進位 KeyValues 的值；只保留需要的內容，其餘略過不存。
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

/// 區塊內容要不要保留：只留 appinfo/common 底下用得到的區塊，其餘只略過不存。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    Skip,
    /// 一個 app 的最上層。
    Root,
    /// appinfo 區塊。
    AppInfo,
    /// common 區塊。
    Common,
    /// depots 區塊（只往下找 branches）。
    Depots,
    /// depots/branches 區塊（只往下找 public）。
    Branches,
    /// 用得到的區塊，整個保留。
    All,
}

/// common 底下要保留的區塊。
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
        (Keep::Root | Keep::AppInfo, b"depots") => Keep::Depots,
        (Keep::Depots, b"branches") => Keep::Branches,
        (Keep::Branches, b"public") => Keep::All,
        (Keep::All, _) => Keep::All,
        _ => Keep::Skip,
    }
}

struct KvReader<'a, 't> {
    r: Reader<'a>,
    /// 0x29 起的字串表；None 表示鍵名是以 0 結尾的字串。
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

    /// 讀一個區塊的子節點，直到結束標記；keep 為 Skip 時只略過不存。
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
                // float32、pointer、color：4 位元組。
                0x03 | 0x04 | 0x06 => {
                    self.r.take(4)?;
                    Node::Other
                }
                // 寬字串：i32 字元數（含結尾），每字元 2 位元組。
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

/// 相容性分類（0–3）；沒有或看不懂時為 0（未知）。
fn to_compat(n: Option<&Node>) -> u8 {
    n.and_then(to_u32)
        .and_then(|v| u8::try_from(v).ok())
        .filter(|&v| v <= 3)
        .unwrap_or(0)
}

/// "1"、"true" 或非 0 整數為真。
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

/// 支援語言：以 supported_languages/<語言>/supported 為準；沒有 supported_languages
/// 時才看舊的 languages/<語言>。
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

/// 公開分支最後一次發佈的時間。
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

/// 從一個 app 的 KeyValues 根節點取出 common 底下要用的欄位與公開分支的更新時間。
fn extract(root: &Node) -> AppMeta {
    let info = root.child(b"appinfo").unwrap_or(root);
    let updated = public_updated(info);
    let common = info.child(b"common").or_else(|| root.child(b"common"));
    let Some(common) = common else {
        return AppMeta {
            updated,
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
    }
}

/// 解析 appinfo.vdf 的位元組。此函式不知道路徑，錯誤只帶檔名，由 load_app_meta 補上完整路徑。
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
        // 每個字串至少 1 位元組，個數不可能超過剩下的位元組數。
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
            // 每一款都看不懂，是格式變了或字串表不對，不是個別資料壞掉。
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
        // infoState、lastUpdated、picsToken、SHA-1、changeNumber。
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
                out.skipped += 1;
                first_error
                    .get_or_insert_with(|| t!("appinfo.app_error", appid = appid, error = e));
            }
        }
    }
}

/// Steam 的 appinfo.vdf 路徑。
pub fn appinfo_path(root: &Path) -> PathBuf {
    root.join("appcache").join(FILE_NAME)
}

/// 唯讀讀取並解析 appinfo.vdf。
pub fn load_app_meta(root: &Path) -> Result<AppMetaLoad, SteamError> {
    let path = appinfo_path(root);
    let bytes = read_bytes_with_retry(&path)?;
    parse_appinfo(&bytes).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    /// 自編的 KeyValues 節點，用來組出測試用的二進位資料。
    enum Kv {
        Obj(&'static str, Vec<Kv>),
        Str(&'static str, &'static str),
        I32(&'static str, i32),
        U64(&'static str, u64),
        /// 任意型別：型別位元組、鍵名、值的原始位元組。
        Raw(u8, &'static str, &'static [u8]),
    }

    /// 組二進位 KeyValues；table 為 Some 時鍵名寫成字串表索引（遇到新字串就加入）。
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

    /// 組一個完整的 appinfo.vdf（指定版本）。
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

    /// 自編的兩個 app：10 有類型與標籤（含重複），20 沒有 common/store_tags。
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
                                // 有 supported_languages 時不看舊的 languages。
                                Kv::Obj("languages", vec![Kv::Str("french", "1")]),
                            ],
                        ),
                        Kv::Obj("extended", vec![Kv::Str("developer", "Nobody")]),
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

    /// 自編的 appinfo.vdf（0x29 版）：app 10 有標籤 19、12095，app 20 沒有標籤。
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
                // 超出 0–3 的值看不懂，當成未知。
                frame: 0,
                // english（0）與 tchinese（7）；只有字幕的 german 不算。
                languages: 1 | 1 << 7,
                // 只看 public 分支，不看 beta。
                updated: Some(1_700_000_123),
            }
        );
        assert_eq!(
            apps[&20],
            AppMeta {
                kind: Some("dlc".into()),
                // 舊格式 languages：english（0）與 korean（視同 koreana，4）。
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
        assert_eq!(parse(vec![]), None, "沒有 branches");
        assert_eq!(
            parse(vec![Kv::Obj(
                "branches",
                vec![Kv::Obj("beta", vec![Kv::I32("timeupdated", 9)])]
            )]),
            None,
            "沒有 public 分支"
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
            "整數值"
        );
        assert_eq!(
            parse(vec![Kv::Obj(
                "branches",
                vec![Kv::Obj("public", vec![Kv::Str("timeupdated", "0")])]
            )]),
            None,
            "0 視為沒有"
        );
        // 沒有 common 也要讀得到更新時間。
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

    /// 動態收藏存的是語言編號，順序錯了就會篩到別的語言。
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

    /// 用不到的節點也要略過正確的長度，後面的節點才讀得對。
    #[test]
    fn unused_node_types_are_skipped_by_length() {
        let nodes: [(u8, &'static [u8]); 7] = [
            (0x03, &[0xFF; 4]),
            (0x04, &[0xFF; 4]),
            (0x06, &[0xFF; 4]),
            (0x05, &[2, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]), // 2 個字元，各 2 位元組
            (0x07, &[0xFF; 8]),
            (0x09, &[3, 0, 0, 0, 0xFF, 0xFF, 0xFF]), // 3 位元組
            (0x0A, &[0xFF; 8]),
        ];
        for (ty, value) in nodes {
            let common = vec![Kv::Raw(ty, "x", value), Kv::Str("type", "Game")];
            let apps = [(5, vec![Kv::Obj("common", common)])];
            let parsed = parse_appinfo(&build(0x29, &apps));
            let kind = parsed.map(|l| l.map[&5].kind.clone());
            assert!(
                matches!(&kind, Ok(Some(k)) if k == "game"),
                "型別 {ty:#04x}：{kind:?}"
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
                    "版本 {version:#x} 截到 {len} 位元組應回錯誤"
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
        // 字串表個數改成 0：所有鍵名索引都超出範圍。
        let mut bytes = build(0x29, &sample_apps());
        let offset = i64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        bytes[offset..offset + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // 字串表個數超大。
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // 字串表位移超出檔案。
        let mut bytes = build(0x29, &sample_apps());
        bytes[8..16].copy_from_slice(&i64::MAX.to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        bytes[8..16].copy_from_slice(&(-1i64).to_le_bytes());
        assert!(parse_appinfo(&bytes).is_err());
        // app 的長度超大。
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

    /// 一款的內容看不懂只略過那一款，並回報款數。
    #[test]
    fn unreadable_app_is_skipped_and_counted() {
        for version in [0x27, 0x28, 0x29] {
            let mut apps = sample_apps();
            apps.insert(0, (5, vec![Kv::Raw(0x42, "x", &[])]));
            let load = parse_appinfo(&build(version, &apps)).unwrap();
            assert_eq!(load.skipped, 1, "版本 {version:#x}");
            assert_eq!(load.map.len(), 2);
            assert_eq!(load.map[&10].store_tags, [19, 12095]);
        }
    }

    /// 每一款都看不懂表示格式變了：回錯誤，介面才會沿用上次的資料。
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
            other => panic!("預期解析錯誤，得到 {other:?}"),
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
                "資料在第 0 位元組意外結束"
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
                "the file does not start like appinfo.vdf",
                "開頭標記不符，不是 appinfo.vdf"
            ]
        );
        assert_eq!(
            with(0, &[0x2A]),
            ["unsupported format version 0x2a", "不支援的格式版本 0x2a"]
        );
        assert_eq!(
            with(8, &(-1i64).to_le_bytes()),
            [
                "the string table offset -1 is outside the file",
                "字串表位移 -1 超出檔案範圍"
            ]
        );
        assert_eq!(
            with(8, &i64::MAX.to_le_bytes()),
            [
                "the string table offset 9223372036854775807 is outside the file",
                "字串表位移 9223372036854775807 超出檔案範圍"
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
                "字串表個數 4294967295 超出檔案範圍"
            ]
        );
        let mut inline = build(0x27, &[(5, Vec::new())]);
        inline[12..16].copy_from_slice(&999u32.to_le_bytes());
        assert_eq!(
            reasons(&inline),
            [
                "the data length 999 of app 5 is outside the file",
                "app 5 的資料長度 999 超出檔案範圍"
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
        assert!(zh.starts_with("app 5：第 "), "{zh}");
        assert!(zh.ends_with(" 位元組有未知的節點型別 0x42"), "{zh}");
        let [en, zh] = reasons(&app(0x05, &[0xFF; 4]));
        assert!(
            en.starts_with("app 5: the length of the wide string at byte "),
            "{en}"
        );
        assert!(en.ends_with(" is negative"), "{en}");
        assert!(zh.ends_with(" 位元組的寬字串長度為負"), "{zh}");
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
                "app 5：KeyValues 巢狀超過 64 層"
            ]
        );
    }
}
