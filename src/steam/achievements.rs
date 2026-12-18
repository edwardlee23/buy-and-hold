//! 本機成就完成度：讀 `<Steam>\appcache\stats\` 的二進位 KeyValues（全程唯讀）。
//!
//! Valve 沒有官方文件，格式依本機實驗：
//! - `UserGameStatsSchema_<appid>.bin`（成就定義）：最上層是 `<appid>` 區塊，底下 `stats/<statid>`。
//!   成就是有 `bits` 區塊的 stat，`bits` 的子鍵 0–31 是位元編號，一個位元一個成就。
//! - `UserGameStats_<accountid>_<appid>.bin`（解鎖狀態）：最上層是 `cache` 區塊，
//!   底下 `<statid>/data`（i32）是解鎖位元欄位；`AchievementTimes`（位元編號 → Unix 秒）
//!   不一定齊全，只用來顯示解鎖日期。
//! - 節點：型別位元組＋以 0 結尾的鍵名＋值（0x00 區塊、0x01 字串、0x02 i32、0x03 f32、
//!   0x07 u64…），0x08 或 0x0B 結束區塊；數值皆為 little-endian。
//!
//! 檔案損壞、缺定義檔或沒有成就的遊戲一律當成無資料，不 panic、不影響其他遊戲。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::paths::read_bytes_with_retry;
use super::{ParseProblem, SteamError};
use crate::i18n::Lang;

/// 一款遊戲的成就完成度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Achievements {
    pub unlocked: u32,
    pub total: u32,
}

/// 每個 appid 的成就完成度；本機沒有統計檔（或沒有成就）的遊戲不在裡面。
pub type AchievementMap = HashMap<u32, Achievements>;

/// 一次讀取的結果：讀到的完成度，加上檔案存在卻讀不到（例如被鎖住）的遊戲。
#[derive(Debug, Default)]
pub struct AchievementLoad {
    pub map: AchievementMap,
    /// 讀不到的 appid；不在 map 裡，介面對這些遊戲沿用舊值。檔案不存在或損壞的不列。
    pub unreadable: Vec<u32>,
    /// unreadable 都是上次就讀不到的，又不是使用者或 UI 要求的讀取：已經提示過，不必再提示。
    pub repeated: bool,
}

/// 一個成就的內容與這個帳號的解鎖狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Achievement {
    pub name: String,
    /// 沒有說明時為空字串。
    pub desc: String,
    pub hidden: bool,
    pub unlocked: bool,
    /// 解鎖時間（Unix 秒）；沒解鎖或沒有紀錄時為 None。
    pub time: Option<i64>,
}

/// 目前帳號的統計檔與所有定義檔的檔名、修改時間；有增減或修改就會不同。
pub type StatsStamp = Vec<(String, Option<SystemTime>)>;

/// KeyValues 巢狀層數上限，防止損壞的檔案耗盡堆疊。
const MAX_DEPTH: usize = 32;
const SCHEMA_PREFIX: &str = "UserGameStatsSchema_";
const USER_PREFIX: &str = "UserGameStats_";

impl Achievements {
    /// 一份成就清單的完成度；沒有成就時為 None。
    pub fn of(list: &[Achievement]) -> Option<Self> {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (!list.is_empty()).then(|| Self {
            unlocked: count(list.iter().filter(|a| a.unlocked).count()),
            total: count(list.len()),
        })
    }

    /// 解鎖比例（0–1）；沒有成就時為 0。
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            f64::from(self.unlocked) / f64::from(self.total)
        }
    }

    /// 表格顯示的整數百分比（無條件捨去，沒全解不會顯示 100%）；篩選門檻也比這個值。
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 0;
        }
        let pct = u64::from(self.unlocked.min(self.total)) * 100 / u64::from(self.total);
        u32::try_from(pct).unwrap_or(100)
    }
}

/// 二進位 KeyValues 的值；只保留用得到的區塊、字串與 i32。
enum Node<'a> {
    Object(Vec<(&'a [u8], Node<'a>)>),
    Str(&'a [u8]),
    Int(u32),
    Other,
}

impl<'a> Node<'a> {
    fn children(&self) -> &[(&'a [u8], Node<'a>)] {
        match self {
            Node::Object(c) => c,
            _ => &[],
        }
    }

    fn child(&self, key: &[u8]) -> Option<&Node<'a>> {
        self.children()
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }

    /// 去掉前後空白的文字；不是字串或只有空白時為 None。
    fn text(&self) -> Option<String> {
        let Node::Str(s) = self else {
            return None;
        };
        let s = String::from_utf8_lossy(s);
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    /// 「語言 → 文字」區塊的文字：lang 優先，其次依備援順序。
    fn localized(&self, lang: Lang) -> Option<String> {
        lang.fallbacks()
            .iter()
            .find_map(|lang| self.child(lang.steam().as_bytes())?.text())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len())?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Some(s)
    }

    fn cstr(&mut self) -> Option<&'a [u8]> {
        let rest = self.buf.get(self.pos..)?;
        let len = rest.iter().position(|&b| b == 0)?;
        self.pos += len + 1;
        Some(&rest[..len])
    }

    /// 讀一個區塊的子節點直到結束標記；top 為 true 時檔尾也算結束。
    fn object(&mut self, depth: usize, top: bool) -> Option<Vec<(&'a [u8], Node<'a>)>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut out = Vec::new();
        loop {
            let Some(&ty) = self.buf.get(self.pos) else {
                return top.then_some(out);
            };
            self.pos += 1;
            if ty == 0x08 || ty == 0x0B {
                return Some(out);
            }
            let key = self.cstr()?;
            let value = match ty {
                0x00 => Node::Object(self.object(depth + 1, false)?),
                0x01 => Node::Str(self.cstr()?),
                0x02 => Node::Int(u32::from_le_bytes(self.take(4)?.try_into().ok()?)),
                // float32、pointer、color：4 位元組。
                0x03 | 0x04 | 0x06 => {
                    self.take(4)?;
                    Node::Other
                }
                // uint64、int64。
                0x07 | 0x0A => {
                    self.take(8)?;
                    Node::Other
                }
                _ => return None,
            };
            out.push((key, value));
        }
    }
}

/// 解析整個檔案，回傳最上層的第一個區塊；格式不對為 None。
fn parse_root(bytes: &[u8]) -> Option<Node<'_>> {
    let mut r = Reader { buf: bytes, pos: 0 };
    let top = r.object(0, true)?;
    top.into_iter()
        .next()
        .map(|(_, v)| v)
        .filter(|v| matches!(v, Node::Object(_)))
}

fn key_string(k: &[u8]) -> String {
    String::from_utf8_lossy(k).into_owned()
}

/// `bits` 的子鍵代表的位元編號；超出 0–31 或不是數字時為 None。
fn bit_number(k: &[u8]) -> Option<u32> {
    let b = std::str::from_utf8(k).ok()?.parse().ok()?;
    (b < 32).then_some(b)
}

/// 成就定義檔：每個成就 stat 的位元遮罩（stat ID → 遮罩）。沒有 bits 的一般統計不列；
/// 格式不對為 None。
pub fn parse_schema(bytes: &[u8]) -> Option<HashMap<String, u32>> {
    let root = parse_root(bytes)?;
    let mut out = HashMap::new();
    for (id, stat) in root.child(b"stats")?.children() {
        let Some(bits) = stat.child(b"bits") else {
            continue;
        };
        let mask = bits
            .children()
            .iter()
            .filter_map(|(k, _)| bit_number(k))
            .fold(0u32, |m, b| m | (1 << b));
        out.insert(key_string(id), mask);
    }
    Some(out)
}

/// 統計檔：每個 stat 的 data（stat ID → 位元）；格式不對為 None。
pub fn parse_user_stats(bytes: &[u8]) -> Option<HashMap<String, u32>> {
    let root = parse_root(bytes)?;
    Some(
        root.children()
            .iter()
            .filter_map(|(id, stat)| match stat.child(b"data")? {
                Node::Int(v) => Some((key_string(id), *v)),
                _ => None,
            })
            .collect(),
    )
}

/// 合成完成度：定義的成就數與其中已解鎖的數量；沒有成就時為 None。
pub fn completion(
    schema: &HashMap<String, u32>,
    user: &HashMap<String, u32>,
) -> Option<Achievements> {
    let total: u32 = schema.values().map(|m| m.count_ones()).sum();
    let unlocked: u32 = schema
        .iter()
        .map(|(id, m)| user.get(id).map_or(0, |d| (d & m).count_ones()))
        .sum();
    (total > 0).then_some(Achievements { unlocked, total })
}

/// 依定義檔的順序列出每個成就；是否解鎖和完成度一樣以 data 的位元為準。
fn achievement_list(schema: &Node, user: &Node, lang: Lang) -> Vec<Achievement> {
    let mut out = Vec::new();
    for (id, stat) in schema.child(b"stats").map_or(&[][..], Node::children) {
        let Some(bits) = stat.child(b"bits") else {
            continue;
        };
        let state = user.child(id);
        let data = match state.and_then(|s| s.child(b"data")) {
            Some(Node::Int(v)) => *v,
            _ => 0,
        };
        let times = state.and_then(|s| s.child(b"AchievementTimes"));
        for (key, ach) in bits.children() {
            let Some(bit) = bit_number(key) else {
                continue;
            };
            let unlocked = data >> bit & 1 == 1;
            let time = match times.and_then(|t| t.child(key)) {
                Some(Node::Int(t)) if unlocked && *t > 0 => Some(i64::from(*t)),
                _ => None,
            };
            let display = |field: &[u8]| ach.child(b"display")?.child(field);
            let text = |field: &[u8]| display(field)?.localized(lang);
            out.push(Achievement {
                name: text(b"name")
                    .or_else(|| ach.child(b"name")?.text())
                    .unwrap_or_default(),
                desc: text(b"desc").unwrap_or_default(),
                // 兩種型別都有。
                hidden: matches!(display(b"hidden"), Some(Node::Int(1) | Node::Str(b"1"))),
                unlocked,
                time,
            });
        }
    }
    out
}

/// 讀一款遊戲的成就清單（唯讀），文字用 lang；沒有成就的遊戲是空的。
pub fn load_achievement_list(
    root: &Path,
    account_id: u32,
    appid: u32,
    lang: Lang,
) -> Result<Vec<Achievement>, SteamError> {
    let dir = stats_dir(root);
    let schema_path = dir.join(format!("{SCHEMA_PREFIX}{appid}.bin"));
    let user_path = dir.join(format!("{USER_PREFIX}{account_id}_{appid}.bin"));
    let schema = read_bytes_with_retry(&schema_path)?;
    let user = read_bytes_with_retry(&user_path)?;
    let damaged = |path| SteamError::Parse(path, ParseProblem::Damaged);
    let schema = parse_root(&schema).ok_or_else(|| damaged(schema_path))?;
    let user = parse_root(&user).ok_or_else(|| damaged(user_path))?;
    Ok(achievement_list(&schema, &user, lang))
}

/// `<Steam>\appcache\stats`。
pub fn stats_dir(root: &Path) -> PathBuf {
    root.join("appcache").join("stats")
}

/// 檔名是 `UserGameStats_<account_id>_<appid>.bin` 時回傳 appid。
fn user_file_appid(name: &str, account_id: u32) -> Option<u32> {
    name.strip_prefix(USER_PREFIX)?
        .strip_prefix(&account_id.to_string())?
        .strip_prefix('_')?
        .strip_suffix(".bin")?
        .parse()
        .ok()
}

/// 統計目錄裡的檔名；目錄不存在為 Ok(空)。
fn file_names(dir: &Path) -> Result<Vec<String>, SteamError> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Ok(entries
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(SteamError::Io(dir.to_path_buf(), e)),
    }
}

/// 讀這個帳號在本機的所有成就完成度（唯讀）。單一檔案讀不到或損壞只影響那一款；
/// 檔案存在卻讀不到的另外列在 unreadable。
pub fn load_achievements(root: &Path, account_id: u32) -> Result<AchievementLoad, SteamError> {
    let dir = stats_dir(root);
    let mut out = AchievementLoad::default();
    for name in file_names(&dir)? {
        let Some(appid) = user_file_appid(&name, account_id) else {
            continue;
        };
        let schema_path = dir.join(format!("{SCHEMA_PREFIX}{appid}.bin"));
        let files = read_bytes_with_retry(&schema_path)
            .and_then(|schema| Ok((schema, read_bytes_with_retry(&dir.join(&name))?)));
        let (schema, user) = match files {
            Ok(files) => files,
            Err(SteamError::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                out.unreadable.push(appid);
                continue;
            }
        };
        if let Some(a) = parse_schema(&schema)
            .zip(parse_user_stats(&user))
            .and_then(|(s, u)| completion(&s, &u))
        {
            out.map.insert(appid, a);
        }
    }
    Ok(out)
}

/// 統計目錄目前的狀態（只讀中繼資料）。目錄讀不到時為 None。
/// Steam 就地改寫檔案時目錄的修改時間不一定變，所以逐檔比；只比最新的修改時間會漏掉變動，
/// 因為別的檔案的時間可能在未來。
pub fn stats_stamp(root: &Path, account_id: u32) -> Option<StatsStamp> {
    let entries = std::fs::read_dir(stats_dir(root)).ok()?;
    let files = entries.filter_map(Result::ok).filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        if !(name.starts_with(SCHEMA_PREFIX) || user_file_appid(&name, account_id).is_some()) {
            return None;
        }
        let modified = e.metadata().and_then(|m| m.modified()).ok();
        Some((name, modified))
    });
    Some(files.collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 自編的二進位 KeyValues 樣本。
    pub(crate) enum Kv {
        Obj(&'static str, Vec<Kv>),
        Int(&'static str, i32),
        Str(&'static str, &'static str),
        U64(&'static str, u64),
        F32(&'static str, f32),
    }

    fn put_key(out: &mut Vec<u8>, ty: u8, key: &str) {
        out.push(ty);
        out.extend_from_slice(key.as_bytes());
        out.push(0);
    }

    fn encode_into(out: &mut Vec<u8>, kv: &Kv) {
        match kv {
            Kv::Obj(k, children) => {
                put_key(out, 0x00, k);
                for c in children {
                    encode_into(out, c);
                }
                out.push(0x08);
            }
            Kv::Int(k, v) => {
                put_key(out, 0x02, k);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Kv::Str(k, v) => {
                put_key(out, 0x01, k);
                out.extend_from_slice(v.as_bytes());
                out.push(0);
            }
            Kv::U64(k, v) => {
                put_key(out, 0x07, k);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Kv::F32(k, v) => {
                put_key(out, 0x03, k);
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    /// 編成檔案：最上層一個區塊，檔尾再一個結束標記（Steam 的檔案也是這樣）。
    pub(crate) fn encode(root: &Kv) -> Vec<u8> {
        let mut out = Vec::new();
        encode_into(&mut out, root);
        out.push(0x08);
        out
    }

    fn bit(n: &'static str) -> Kv {
        Kv::Obj(
            n,
            vec![
                Kv::Str("name", "ACH"),
                Kv::Obj("display", vec![Kv::Int("hidden", 0)]),
            ],
        )
    }

    /// 定義檔樣本：stat 1 有 3 個成就（位元 0、1、5），stat 2 有 2 個（位元 0、1），
    /// stat 3 是一般統計（沒有 bits）。
    pub(crate) fn sample_schema() -> Vec<u8> {
        encode(&Kv::Obj(
            "10",
            vec![
                Kv::Str("gamename", "Sample"),
                Kv::Int("version", 3),
                Kv::Obj(
                    "stats",
                    vec![
                        Kv::Obj(
                            "1",
                            vec![
                                Kv::Str("type", "4"),
                                Kv::Int("type_int", 4),
                                Kv::Obj("bits", vec![bit("0"), bit("1"), bit("5")]),
                            ],
                        ),
                        Kv::Obj(
                            "2",
                            vec![
                                Kv::Str("type", "ACHIEVEMENTS"),
                                Kv::Obj("bits", vec![bit("0"), bit("1")]),
                            ],
                        ),
                        Kv::Obj(
                            "3",
                            vec![
                                Kv::Str("type", "INT"),
                                Kv::Str("name", "kills"),
                                Kv::F32("maxchange", 1.5),
                            ],
                        ),
                    ],
                ),
            ],
        ))
    }

    /// 統計檔樣本：stat 1 解鎖位元 0、5（另有定義外的位元 9），stat 2 沒有紀錄，
    /// stat 3（一般統計）的值不算成就。
    pub(crate) fn sample_user() -> Vec<u8> {
        encode(&Kv::Obj(
            "cache",
            vec![
                Kv::Int("crc", 12345),
                Kv::Int("PendingChanges", 0),
                Kv::Obj(
                    "1",
                    vec![
                        Kv::Int("data", 0b10_0010_0001),
                        Kv::Obj("AchievementTimes", vec![Kv::Int("0", 1_700_000_000)]),
                    ],
                ),
                Kv::Obj("3", vec![Kv::Int("data", -1)]),
                Kv::U64("extra", 7),
            ],
        ))
    }

    #[test]
    fn schema_masks_only_achievement_stats() {
        let s = parse_schema(&sample_schema()).unwrap();
        assert_eq!(s.len(), 2, "一般統計不算：{s:?}");
        assert_eq!(s["1"], 0b10_0011);
        assert_eq!(s["2"], 0b11);
    }

    #[test]
    fn user_stats_read_data_bits() {
        let u = parse_user_stats(&sample_user()).unwrap();
        assert_eq!(u["1"], 0b10_0010_0001);
        assert_eq!(u["3"], u32::MAX, "負的 i32 照位元讀");
        assert!(!u.contains_key("2"));
    }

    #[test]
    fn completion_counts_bits_inside_schema() {
        let s = parse_schema(&sample_schema()).unwrap();
        let u = parse_user_stats(&sample_user()).unwrap();
        assert_eq!(
            completion(&s, &u),
            Some(Achievements {
                unlocked: 2,
                total: 5
            })
        );
    }

    #[test]
    fn no_achievements_is_no_data() {
        let schema = encode(&Kv::Obj(
            "10",
            vec![Kv::Obj(
                "stats",
                vec![Kv::Obj("3", vec![Kv::Str("type", "INT")])],
            )],
        ));
        let s = parse_schema(&schema).unwrap();
        assert_eq!(completion(&s, &HashMap::new()), None);
    }

    #[test]
    fn bit_keys_out_of_range_are_ignored() {
        let schema = encode(&Kv::Obj(
            "10",
            vec![Kv::Obj(
                "stats",
                vec![Kv::Obj(
                    "1",
                    vec![Kv::Obj("bits", vec![bit("31"), bit("32"), bit("x")])],
                )],
            )],
        ));
        assert_eq!(parse_schema(&schema).unwrap()["1"], 1 << 31);
    }

    #[test]
    fn damaged_files_do_not_panic() {
        assert_eq!(parse_schema(b""), None);
        assert_eq!(
            parse_user_stats(b"\x00cache\x00\x02data"),
            None,
            "數值被截斷"
        );
        assert_eq!(parse_schema(b"\x00a\x00\x0Fb\x00"), None, "未知型別");
        assert_eq!(parse_user_stats(&[0xFF; 16]), None);
        // 巢狀過深。
        let mut deep = Vec::new();
        for _ in 0..200 {
            deep.extend_from_slice(b"\x00k\x00");
        }
        assert_eq!(parse_schema(&deep), None);
        assert_eq!(parse_user_stats(&deep), None);
    }

    #[test]
    fn truncated_files_are_no_data() {
        for bytes in [sample_schema(), sample_user()] {
            for n in 1..bytes.len() - 1 {
                let cut = &bytes[..n];
                assert!(
                    parse_schema(cut).is_none() && parse_user_stats(cut).is_none(),
                    "截斷在 {n}"
                );
            }
        }
    }

    #[test]
    fn percent_rounds_down() {
        let a = |unlocked, total| Achievements { unlocked, total };
        assert_eq!(a(12, 40).percent(), 30);
        assert_eq!(a(199, 200).percent(), 99, "沒全解不顯示 100%");
        assert_eq!(a(3, 3).percent(), 100);
        assert_eq!(a(0, 0).percent(), 0);
        assert!((a(1, 4).ratio() - 0.25).abs() < 1e-9);
        assert_eq!(a(0, 0).ratio(), 0.0);
    }

    /// 測試用暫存 Steam 根目錄；離開作用域（含 panic）時清除。
    pub(crate) struct TempRoot(pub(crate) PathBuf);
    impl TempRoot {
        pub(crate) fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("scs-ach-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(p.join("appcache").join("stats")).unwrap();
            Self(p)
        }
        pub(crate) fn write(&self, name: &str, bytes: &[u8]) {
            std::fs::write(stats_dir(&self.0).join(name), bytes).unwrap();
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn load_reads_only_this_account() {
        let root = TempRoot::new("load");
        root.write("UserGameStatsSchema_10.bin", &sample_schema());
        root.write("UserGameStats_7_10.bin", &sample_user());
        // 別的帳號、缺定義檔、損壞的檔案都不出現。
        root.write("UserGameStats_8_10.bin", &sample_user());
        root.write("UserGameStats_7_20.bin", &sample_user());
        root.write("UserGameStatsSchema_30.bin", b"garbage");
        root.write("UserGameStats_7_30.bin", &sample_user());
        root.write("UserGameStats_7_x.bin", &sample_user());
        let load = load_achievements(&root.0, 7).unwrap();
        assert!(load.unreadable.is_empty(), "缺檔或損壞不算讀不到");
        assert_eq!(
            load.map,
            HashMap::from([(
                10,
                Achievements {
                    unlocked: 2,
                    total: 5
                }
            )])
        );
        assert!(load_achievements(&root.0, 9).unwrap().map.is_empty());
    }

    fn text(key: &'static str, langs: &[(&'static str, &'static str)]) -> Kv {
        Kv::Obj(key, langs.iter().map(|&(l, s)| Kv::Str(l, s)).collect())
    }

    /// 成就清單的定義檔樣本：stat 1 是語言備援與隱藏的各種寫法，stat 2 有 32 個成就。
    pub(crate) fn list_schema() -> Vec<u8> {
        let ach = |bit, name, display| {
            Kv::Obj(
                bit,
                vec![Kv::Str("name", name), Kv::Obj("display", display)],
            )
        };
        let number = |n: usize| -> &'static str { n.to_string().leak() };
        encode(&Kv::Obj(
            "10",
            vec![Kv::Obj(
                "stats",
                vec![
                    Kv::Obj(
                        "1",
                        vec![Kv::Obj(
                            "bits",
                            vec![
                                ach(
                                    "0",
                                    "ACH_A",
                                    vec![
                                        text(
                                            "name",
                                            &[("english", "First"), ("tchinese", " 第一步 ")],
                                        ),
                                        text(
                                            "desc",
                                            &[("english", "Start"), ("tchinese", "開始遊戲")],
                                        ),
                                        Kv::Str("hidden", "0"),
                                    ],
                                ),
                                ach(
                                    "1",
                                    "ACH_B",
                                    vec![
                                        text("name", &[("english", "Second"), ("tchinese", "")]),
                                        text("desc", &[("english", "Go on")]),
                                        Kv::Str("hidden", "1"),
                                    ],
                                ),
                                ach("5", "ACH_C", vec![Kv::Int("hidden", 1)]),
                            ],
                        )],
                    ),
                    Kv::Obj(
                        "2",
                        vec![Kv::Obj(
                            "bits",
                            (0..32)
                                .map(|n| ach(number(n), number(100 + n), Vec::new()))
                                .collect(),
                        )],
                    ),
                    Kv::Obj("3", vec![Kv::Str("type", "INT")]),
                ],
            )],
        ))
    }

    /// 對應 list_schema 的統計檔：位元 1 沒有解鎖時間，位元 0 沒解鎖卻留著時間。
    pub(crate) fn list_user() -> Vec<u8> {
        encode(&Kv::Obj(
            "cache",
            vec![
                Kv::Obj(
                    "1",
                    vec![
                        Kv::Int("data", 0b10_0010),
                        Kv::Obj(
                            "AchievementTimes",
                            vec![Kv::Int("0", 1_600_000_000), Kv::Int("5", 1_700_000_000)],
                        ),
                    ],
                ),
                Kv::Obj(
                    "2",
                    vec![
                        Kv::Int("data", i32::MIN),
                        Kv::Obj("AchievementTimes", vec![Kv::Int("31", 1_710_000_000)]),
                    ],
                ),
            ],
        ))
    }

    #[test]
    fn list_has_names_hidden_and_unlock_times() {
        let (schema, user) = (list_schema(), list_user());
        let list = achievement_list(
            &parse_root(&schema).unwrap(),
            &parse_root(&user).unwrap(),
            Lang::ZhTw,
        );
        let ach = |name: &str, desc: &str, hidden, unlocked, time| Achievement {
            name: name.into(),
            desc: desc.into(),
            hidden,
            unlocked,
            time,
        };
        assert_eq!(list.len(), 35, "兩個 stat 共超過 32 個");
        assert_eq!(
            list[..4],
            [
                ach("第一步", "開始遊戲", false, false, None),
                ach("Second", "Go on", true, true, None),
                ach("ACH_C", "", true, true, Some(1_700_000_000)),
                ach("100", "", false, false, None),
            ]
        );
        assert_eq!(list[34], ach("131", "", false, true, Some(1_710_000_000)));
        let done = completion(
            &parse_schema(&schema).unwrap(),
            &parse_user_stats(&user).unwrap(),
        );
        let unlocked = list.iter().filter(|a| a.unlocked).count() as u32;
        assert_eq!(
            done,
            Some(Achievements {
                unlocked,
                total: 35
            }),
            "和完成度一致"
        );
    }

    #[test]
    fn list_texts_follow_the_language() {
        let (schema, user) = (list_schema(), list_user());
        let names = |lang| {
            let list = achievement_list(
                &parse_root(&schema).unwrap(),
                &parse_root(&user).unwrap(),
                lang,
            );
            let text = |i: usize| (list[i].name.clone(), list[i].desc.clone());
            let unlocked: Vec<bool> = list.iter().map(|a| a.unlocked).collect();
            (text(0), text(2), unlocked)
        };
        let english = names(Lang::En);
        assert_eq!(english.0, ("First".into(), "Start".into()));
        assert_eq!(english.1, ("ACH_C".into(), String::new()));
        assert_eq!(names(Lang::Ja), english, "English stands in for Japanese");
        assert_eq!(names(Lang::ZhTw).2, english.2);
    }

    #[test]
    fn list_reports_missing_and_damaged_files() {
        let root = TempRoot::new("list");
        let load = || load_achievement_list(&root.0, 7, 10, Lang::ZhTw);
        let missing =
            |r| matches!(r, Err(SteamError::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound);
        assert!(missing(load()), "兩個檔案都沒有");
        root.write("UserGameStatsSchema_10.bin", &list_schema());
        root.write("UserGameStats_8_10.bin", &list_user());
        assert!(missing(load()), "只有別的帳號的統計檔");
        root.write("UserGameStats_7_10.bin", &list_user());
        assert_eq!(load().unwrap().len(), 35);
        for (name, good) in [
            ("UserGameStats_7_10.bin", list_user()),
            ("UserGameStatsSchema_10.bin", list_schema()),
        ] {
            root.write(name, &good[..good.len() / 2]);
            match load() {
                Err(SteamError::Parse(path, _)) => assert!(path.ends_with(name)),
                other => panic!("{name} 損壞，得到 {other:?}"),
            }
            root.write(name, &good);
        }
        // 沒有成就的遊戲：定義檔沒有 stats 也不算損壞。
        root.write(
            "UserGameStatsSchema_10.bin",
            &encode(&Kv::Obj("10", vec![])),
        );
        assert_eq!(load().unwrap(), []);
    }

    /// 檔案存在卻讀不到（這裡用資料夾代替）時回報 appid，不影響其他遊戲。
    #[test]
    fn unreadable_files_are_reported_per_game() {
        let root = TempRoot::new("unreadable");
        for appid in [10, 20, 30] {
            root.write(
                &format!("UserGameStatsSchema_{appid}.bin"),
                &sample_schema(),
            );
            root.write(&format!("UserGameStats_7_{appid}.bin"), &sample_user());
        }
        let dir = stats_dir(&root.0);
        for name in ["UserGameStatsSchema_20.bin", "UserGameStats_7_30.bin"] {
            std::fs::remove_file(dir.join(name)).unwrap();
            std::fs::create_dir(dir.join(name)).unwrap();
        }
        let mut load = load_achievements(&root.0, 7).unwrap();
        load.unreadable.sort_unstable();
        assert_eq!(load.unreadable, [20, 30], "定義檔或統計檔讀不到都要回報");
        assert_eq!(load.map.into_keys().collect::<Vec<_>>(), [10]);
    }

    #[test]
    fn missing_stats_dir_is_empty() {
        let root = TempRoot::new("nodir");
        std::fs::remove_dir_all(stats_dir(&root.0)).unwrap();
        assert!(load_achievements(&root.0, 7).unwrap().map.is_empty());
        assert_eq!(stats_stamp(&root.0, 7), None);
    }

    #[test]
    fn stamp_changes_with_this_accounts_files() {
        let root = TempRoot::new("stamp");
        root.write("UserGameStatsSchema_10.bin", &sample_schema());
        let s0 = stats_stamp(&root.0, 7);
        assert!(s0.is_some());
        // 別的帳號的檔案不算。
        root.write("UserGameStats_8_10.bin", &sample_user());
        assert_eq!(stats_stamp(&root.0, 7), s0);
        root.write("UserGameStats_7_10.bin", &sample_user());
        let s1 = stats_stamp(&root.0, 7);
        assert_ne!(s1, s0, "多了一個檔案");
        // 就地改寫：個數不變，修改時間變了。
        let f = std::fs::File::options()
            .write(true)
            .open(stats_dir(&root.0).join("UserGameStats_7_10.bin"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        let s2 = stats_stamp(&root.0, 7);
        assert_ne!(s2, s1);
        // 只有定義檔更新（例如遊戲加了成就）也要重讀。
        let f = std::fs::File::options()
            .write(true)
            .open(stats_dir(&root.0).join("UserGameStatsSchema_10.bin"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(20))
            .unwrap();
        assert_ne!(stats_stamp(&root.0, 7), s2);
    }
}
