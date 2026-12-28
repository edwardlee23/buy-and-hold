//! Local achievement progress: reads the binary KeyValues in `<Steam>\appcache\stats\` (read-only throughout).
//!
//! Valve has no official documentation; the format is from local experiments:
//! - `UserGameStatsSchema_<appid>.bin` (achievement definitions): the top level is an `<appid>` block, with `stats/<statid>` below.
//!   An achievement is a stat with a `bits` block; the child keys 0-31 of `bits` are bit numbers, one achievement per bit.
//! - `UserGameStats_<accountid>_<appid>.bin` (unlock state): the top level is a `cache` block,
//!   with `<statid>/data` (i32) below as the unlock bit field; `AchievementTimes` (bit number to Unix seconds)
//!   is not always complete and is only used for unlock dates.
//! - Node: type byte + key name ending in 0 + value (0x00 block, 0x01 string, 0x02 i32, 0x03 f32,
//!   0x07 u64...); 0x08 or 0x0B ends a block; numbers are all little-endian.
//!
//! A damaged file, a missing definition file or a game without achievements always counts as no data, with no panic and no effect on other games.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::paths::read_bytes_with_retry;
use super::{ParseProblem, SteamError};
use crate::i18n::Lang;

/// Achievement progress of one game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Achievements {
    pub unlocked: u32,
    pub total: u32,
}

/// The first time that can be right (2007-01-01 UTC): Steam has had achievements since later that year.
const FIRST_TIME: u32 = 1_167_609_600;
/// How many unlock times are kept of one game, more than the most achievements a game has: a
/// damaged file or reply cannot fill the memory. Those left out count as unlocked without a date.
const MAX_TIMES: usize = 20_000;

/// What is kept of one game's achievements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub done: Achievements,
    /// When achievements were unlocked (Unix seconds), the earliest first. There are fewer than
    /// unlocked ones when some have no time that can be right.
    pub times: Vec<u32>,
}

impl Progress {
    fn new(done: Achievements, times: impl Iterator<Item = i64>) -> Self {
        let usable = |time| u32::try_from(time).ok().filter(|time| *time >= FIRST_TIME);
        let mut times: Vec<u32> = times.filter_map(usable).take(MAX_TIMES).collect();
        times.sort_unstable();
        Self { done, times }
    }

    /// Progress of one achievement list; None when there are no achievements.
    pub fn of(list: &[Achievement]) -> Option<Self> {
        let done = Achievements::of(list)?;
        Some(Self::new(done, list.iter().filter_map(|a| a.time)))
    }
}

/// Achievement progress by appid; games without a local stats file (or without achievements) are not in it.
pub type AchievementMap = HashMap<u32, Progress>;

/// Result of one read: the progress read, plus the games whose files exist but cannot be read (such as when locked).
#[derive(Debug, Default)]
pub struct AchievementLoad {
    pub map: AchievementMap,
    /// Appids that cannot be read; not in map, so the interface keeps the old values for these games. Missing or damaged files are not listed.
    pub unreadable: Vec<u32>,
    /// All of unreadable could not be read last time either, and the read was not asked for by the user or the UI: already shown, so need not be shown again.
    pub repeated: bool,
}

/// The content of one achievement and this account's unlock state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Achievement {
    /// Steam's own name for it, the same in every language; empty when there is none.
    pub api_name: String,
    pub name: String,
    /// An empty string when there is no description.
    pub desc: String,
    pub hidden: bool,
    pub unlocked: bool,
    /// Unlock time (Unix seconds); None when not unlocked or not recorded.
    pub time: Option<i64>,
}

/// File names and modification times of the current account's stats files and all definition files; differs when any is added, removed or changed.
pub type StatsStamp = Vec<(String, Option<SystemTime>)>;

/// Limit on KeyValues nesting depth, so a damaged file cannot use up the stack.
const MAX_DEPTH: usize = 32;
const SCHEMA_PREFIX: &str = "UserGameStatsSchema_";
const USER_PREFIX: &str = "UserGameStats_";

impl Achievements {
    /// None when there are no achievements.
    fn of(list: &[Achievement]) -> Option<Self> {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (!list.is_empty()).then(|| Self {
            unlocked: count(list.iter().filter(|a| a.unlocked).count()),
            total: count(list.len()),
        })
    }

    /// Unlocked share (0-1); 0 when there are no achievements.
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            f64::from(self.unlocked) / f64::from(self.total)
        }
    }

    /// Whole percentage shown in the table (rounded down, so 100% shows only when all are unlocked); filter thresholds compare this value too.
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 0;
        }
        let pct = u64::from(self.unlocked.min(self.total)) * 100 / u64::from(self.total);
        u32::try_from(pct).unwrap_or(100)
    }
}

/// Value of binary KeyValues; keeps only the blocks, strings and i32 that are used.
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

    /// The text with leading and trailing spaces removed; None when it is not a string or only spaces.
    fn text(&self) -> Option<String> {
        let Node::Str(s) = self else {
            return None;
        };
        let s = String::from_utf8_lossy(s);
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    /// Text of a "language to text" block: lang first, then the fallback order. A plain string is
    /// the text in every language.
    fn localized(&self, lang: Lang) -> Option<String> {
        self.text().or_else(|| {
            lang.fallbacks()
                .iter()
                .find_map(|lang| self.child(lang.steam().as_bytes())?.text())
        })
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

    /// Reads the child nodes of a block up to the end mark; when top is true, the end of the file also ends it.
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
                // float32, pointer, color: 4 bytes.
                0x03 | 0x04 | 0x06 => {
                    self.take(4)?;
                    Node::Other
                }
                // uint64, int64.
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

/// Parses the whole file and returns the first block at the top level; None when the format is wrong.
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

/// Bit number a child key of `bits` stands for; None when outside 0-31 or not a number.
fn bit_number(k: &[u8]) -> Option<u32> {
    let b = std::str::from_utf8(k).ok()?.parse().ok()?;
    (b < 32).then_some(b)
}

/// Achievement definition file: the bit mask of each achievement stat (stat ID to mask). Ordinary stats without bits are not listed;
/// None when the format is wrong.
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

/// One stat of the stats file.
#[derive(Debug, PartialEq)]
pub struct UserStat {
    /// The unlock bits.
    data: u32,
    /// When each bit was unlocked (Unix seconds); 0 when that is not recorded.
    times: [u32; 32],
}

/// Stats file: each stat by its ID; None when the format is wrong.
pub fn parse_user_stats(bytes: &[u8]) -> Option<HashMap<String, UserStat>> {
    let root = parse_root(bytes)?;
    Some(
        root.children()
            .iter()
            .filter_map(|(id, stat)| {
                let Node::Int(data) = *stat.child(b"data")? else {
                    return None;
                };
                let mut times = [0; 32];
                let recorded = stat
                    .child(b"AchievementTimes")
                    .map_or(&[][..], Node::children);
                // Backwards, so that the first one counts when a damaged file has a bit twice, as
                // in the list of the game.
                for (key, time) in recorded.iter().rev() {
                    if let (Some(bit), Node::Int(time)) = (bit_number(key), time) {
                        times[bit as usize] = *time;
                    }
                }
                Some((key_string(id), UserStat { data, times }))
            })
            .collect(),
    )
}

/// Combines the progress: the number of defined achievements, how many of them are unlocked and when; None when there are no achievements.
pub fn completion(
    schema: &HashMap<String, u32>,
    user: &HashMap<String, UserStat>,
) -> Option<Progress> {
    let total: u32 = schema.values().map(|m| m.count_ones()).sum();
    let unlocked: u32 = schema
        .iter()
        .map(|(id, m)| user.get(id).map_or(0, |s| (s.data & m).count_ones()))
        .sum();
    let times = schema.iter().flat_map(|(id, mask)| {
        let stat = user.get(id);
        let unlocked = move |bit: &usize| stat.is_some_and(|s| (s.data & mask) >> bit & 1 == 1);
        (0..32)
            .filter(unlocked)
            .filter_map(move |bit| Some(stat?.times[bit].into()))
    });
    (total > 0).then(|| Progress::new(Achievements { unlocked, total }, times))
}

/// Lists every achievement in the order of the definition file; whether it is unlocked follows the bits of data, as the progress does.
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
            let api_name = ach.child(b"name").and_then(Node::text).unwrap_or_default();
            out.push(Achievement {
                name: text(b"name").unwrap_or_else(|| api_name.clone()),
                api_name,
                desc: text(b"desc").unwrap_or_default(),
                // Both types occur.
                hidden: matches!(display(b"hidden"), Some(Node::Int(1) | Node::Str(b"1"))),
                unlocked,
                time,
            });
        }
    }
    out
}

/// Reads one game's achievement list (read-only), with texts in lang; empty for a game without achievements.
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

/// `<Steam>\appcache\stats`.
pub fn stats_dir(root: &Path) -> PathBuf {
    root.join("appcache").join("stats")
}

/// Returns the appid when the file name is `UserGameStats_<account_id>_<appid>.bin`.
fn user_file_appid(name: &str, account_id: u32) -> Option<u32> {
    name.strip_prefix(USER_PREFIX)?
        .strip_prefix(&account_id.to_string())?
        .strip_prefix('_')?
        .strip_suffix(".bin")?
        .parse()
        .ok()
}

/// File names in the stats folder; Ok(empty) when the folder does not exist.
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

/// Reads all of this account's local achievement progress (read-only). A single file that cannot be read or is damaged affects only that game;
/// files that exist but cannot be read are listed apart in unreadable.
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

/// Current state of the stats folder (metadata only). None when the folder cannot be read.
/// When Steam rewrites a file in place the folder's modification time does not always change, so files are compared one by one; comparing only the latest modification time would miss changes,
/// because another file's time may be in the future.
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

    /// Invented binary KeyValues samples.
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

    /// Built as a file: one block at the top level and one more end mark at the end of the file (as Steam's files are).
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

    /// Definition file sample: stat 1 has 3 achievements (bits 0, 1 and 5), stat 2 has 2 (bits 0 and 1),
    /// stat 3 is an ordinary stat (without bits).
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

    /// Stats file sample: stat 1 unlocks bits 0 and 5 (plus bit 9, which is not defined), stat 2 has no record,
    /// and the value of stat 3 (an ordinary stat) is not an achievement.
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

    /// Without any time.
    impl From<Achievements> for Progress {
        fn from(done: Achievements) -> Self {
            Self {
                done,
                times: Vec::new(),
            }
        }
    }

    #[test]
    fn schema_masks_only_achievement_stats() {
        let s = parse_schema(&sample_schema()).unwrap();
        assert_eq!(s.len(), 2, "ordinary stats do not count: {s:?}");
        assert_eq!(s["1"], 0b10_0011);
        assert_eq!(s["2"], 0b11);
    }

    #[test]
    fn user_stats_read_data_bits() {
        let u = parse_user_stats(&sample_user()).unwrap();
        assert_eq!(u["1"].data, 0b10_0010_0001);
        assert_eq!(u["3"].data, u32::MAX, "a negative i32 is read by its bits");
        assert!(!u.contains_key("2"));
        let mut times = [0; 32];
        times[0] = 1_700_000_000;
        assert_eq!((u["1"].times, u["3"].times), (times, [0; 32]));
    }

    #[test]
    fn completion_counts_bits_inside_schema() {
        let s = parse_schema(&sample_schema()).unwrap();
        let u = parse_user_stats(&sample_user()).unwrap();
        assert_eq!(
            completion(&s, &u),
            Some(Progress {
                done: Achievements {
                    unlocked: 2,
                    total: 5
                },
                times: vec![1_700_000_000],
            }),
            "one of the two has no time"
        );
    }

    /// Only unlocked and defined achievements count, each once, however often a damaged file has it.
    #[test]
    fn times_are_those_of_unlocked_achievements() {
        let schema = parse_schema(&sample_schema()).unwrap();
        let times = |entries: &[(&'static str, i32)]| {
            let entries = entries.iter().map(|&(bit, time)| Kv::Int(bit, time));
            let stat = vec![
                Kv::Int("data", 0b10_0010_0001),
                Kv::Obj("AchievementTimes", entries.collect()),
            ];
            let user = encode(&Kv::Obj("cache", vec![Kv::Obj("1", stat)]));
            let user = parse_user_stats(&user).unwrap();
            completion(&schema, &user).unwrap().times
        };
        let (a, b, c) = (1_600_000_000, 1_600_000_001, 1_600_000_002);
        assert_eq!(
            times(&[("0", a), ("1", b), ("5", c), ("9", b), ("32", b), ("x", b)]),
            [1_600_000_000, 1_600_000_002],
            "bit 1 is locked and bit 9 is not defined"
        );
        assert_eq!(times(&[("0", a), ("0", b), ("0", c)]), [1_600_000_000]);
    }

    /// The times of a list, those that cannot be right left out.
    #[test]
    fn times_that_cannot_be_right_are_left_out() {
        let of = |times: &[i64]| {
            let achievement = |time: &i64| Achievement {
                api_name: String::new(),
                name: String::new(),
                desc: String::new(),
                hidden: false,
                unlocked: true,
                time: Some(*time),
            };
            let list: Vec<_> = times.iter().map(achievement).collect();
            Progress::of(&list)
        };
        assert_eq!(of(&[]), None);
        let first = i64::from(FIRST_TIME);
        let last = i64::from(u32::MAX);
        let times = [0, -1, 5, last, first - 1, first, last + 1, i64::MAX];
        let progress = of(&times).unwrap();
        assert_eq!(progress.done.unlocked, 8);
        assert_eq!(progress.times, [FIRST_TIME, u32::MAX]);
        let many = of(&vec![first; MAX_TIMES + 1]).unwrap();
        assert_eq!(many.done.unlocked as usize, MAX_TIMES + 1);
        assert_eq!(many.times.len(), MAX_TIMES);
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
            "number cut short"
        );
        assert_eq!(parse_schema(b"\x00a\x00\x0Fb\x00"), None, "unknown type");
        assert_eq!(parse_user_stats(&[0xFF; 16]), None);
        // Nested too deep.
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
                    "cut short at {n}"
                );
            }
        }
    }

    #[test]
    fn percent_rounds_down() {
        let a = |unlocked, total| Achievements { unlocked, total };
        assert_eq!(a(12, 40).percent(), 30);
        assert_eq!(a(199, 200).percent(), 99, "100% only when all are unlocked");
        assert_eq!(a(3, 3).percent(), 100);
        assert_eq!(a(0, 0).percent(), 0);
        assert!((a(1, 4).ratio() - 0.25).abs() < 1e-9);
        assert_eq!(a(0, 0).ratio(), 0.0);
    }

    /// Temporary Steam root folder for tests; removed when it leaves scope (panics included).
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
        // Other accounts, missing definition files and damaged files do not appear.
        root.write("UserGameStats_8_10.bin", &sample_user());
        root.write("UserGameStats_7_20.bin", &sample_user());
        root.write("UserGameStatsSchema_30.bin", b"garbage");
        root.write("UserGameStats_7_30.bin", &sample_user());
        root.write("UserGameStats_7_x.bin", &sample_user());
        let load = load_achievements(&root.0, 7).unwrap();
        assert!(
            load.unreadable.is_empty(),
            "missing or damaged files are not unreadable"
        );
        assert_eq!(
            load.map,
            HashMap::from([(
                10,
                Progress {
                    done: Achievements {
                        unlocked: 2,
                        total: 5
                    },
                    times: vec![1_700_000_000],
                }
            )])
        );
        assert!(load_achievements(&root.0, 9).unwrap().map.is_empty());
    }

    fn text(key: &'static str, langs: &[(&'static str, &'static str)]) -> Kv {
        Kv::Obj(key, langs.iter().map(|&(l, s)| Kv::Str(l, s)).collect())
    }

    /// Definition file sample for the achievement list: stat 1 has the various forms of language fallback and hiding, stat 2 has 32 achievements.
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
                                            &[("english", "First"), ("tchinese", " 第一步 ")], // cjk-ok: Steam sample in tchinese
                                        ),
                                        text(
                                            "desc",
                                            &[("english", "Start"), ("tchinese", "開始遊戲")], // cjk-ok: Steam sample in tchinese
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

    /// Stats file matching list_schema: bit 1 has no unlock time, bit 0 is not unlocked but keeps a time.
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
        let ach = |api_name: &str, name: &str, desc: &str, hidden, unlocked, time| Achievement {
            api_name: api_name.into(),
            name: name.into(),
            desc: desc.into(),
            hidden,
            unlocked,
            time,
        };
        assert_eq!(list.len(), 35, "the two stats hold more than 32 together");
        assert_eq!(
            list[..4],
            [
                ach("ACH_A", "第一步", "開始遊戲", false, false, None), // cjk-ok: Steam sample in tchinese
                ach("ACH_B", "Second", "Go on", true, true, None),
                ach("ACH_C", "ACH_C", "", true, true, Some(1_700_000_000)),
                ach("100", "100", "", false, false, None),
            ]
        );
        assert_eq!(
            list[34],
            ach("131", "131", "", false, true, Some(1_710_000_000))
        );
        let done = completion(
            &parse_schema(&schema).unwrap(),
            &parse_user_stats(&user).unwrap(),
        );
        assert_eq!(done.as_ref().unwrap().done.unlocked, 3);
        assert_eq!(done, Progress::of(&list), "matches the progress");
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

    /// A text that is one string for all languages, instead of a block with one per language.
    #[test]
    fn list_takes_plain_texts() {
        let ach = |bit, name, display| {
            Kv::Obj(
                bit,
                vec![Kv::Str("name", name), Kv::Obj("display", display)],
            )
        };
        let plain = |name, desc| vec![Kv::Str("name", name), Kv::Str("desc", desc)];
        let bits = vec![
            ach("0", "ACH_A", plain(" First win ", "Win once")),
            ach("1", "ACH_B", plain(" ", "")),
        ];
        let stat = Kv::Obj("1", vec![Kv::Obj("bits", bits)]);
        let schema = encode(&Kv::Obj("10", vec![Kv::Obj("stats", vec![stat])]));
        let user = list_user();
        for lang in [Lang::En, Lang::ZhTw] {
            let list = achievement_list(
                &parse_root(&schema).unwrap(),
                &parse_root(&user).unwrap(),
                lang,
            );
            let texts: Vec<(&str, &str)> = (list.iter())
                .map(|a| (a.name.as_str(), a.desc.as_str()))
                .collect();
            assert_eq!(texts, [("First win", "Win once"), ("ACH_B", "")]);
        }
    }

    #[test]
    fn list_reports_missing_and_damaged_files() {
        let root = TempRoot::new("list");
        let load = || load_achievement_list(&root.0, 7, 10, Lang::ZhTw);
        let missing =
            |r| matches!(r, Err(SteamError::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound);
        assert!(missing(load()), "neither file exists");
        root.write("UserGameStatsSchema_10.bin", &list_schema());
        root.write("UserGameStats_8_10.bin", &list_user());
        assert!(missing(load()), "only another account's stats file");
        root.write("UserGameStats_7_10.bin", &list_user());
        assert_eq!(load().unwrap().len(), 35);
        for (name, good) in [
            ("UserGameStats_7_10.bin", list_user()),
            ("UserGameStatsSchema_10.bin", list_schema()),
        ] {
            root.write(name, &good[..good.len() / 2]);
            match load() {
                Err(SteamError::Parse(path, _)) => assert!(path.ends_with(name)),
                other => panic!("{name} damaged, got {other:?}"),
            }
            root.write(name, &good);
        }
        // A game without achievements: a definition file without stats is not damaged either.
        root.write(
            "UserGameStatsSchema_10.bin",
            &encode(&Kv::Obj("10", vec![])),
        );
        assert_eq!(load().unwrap(), []);
    }

    /// When a file exists but cannot be read (a folder stands in for it here), its appid is reported, without affecting other games.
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
        assert_eq!(
            load.unreadable,
            [20, 30],
            "a definition or stats file that cannot be read is reported"
        );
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
        // Another account's files do not count.
        root.write("UserGameStats_8_10.bin", &sample_user());
        assert_eq!(stats_stamp(&root.0, 7), s0);
        root.write("UserGameStats_7_10.bin", &sample_user());
        let s1 = stats_stamp(&root.0, 7);
        assert_ne!(s1, s0, "one more file");
        // Rewritten in place: the same number of files, a changed modification time.
        let f = std::fs::File::options()
            .write(true)
            .open(stats_dir(&root.0).join("UserGameStats_7_10.bin"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        let s2 = stats_stamp(&root.0, 7);
        assert_ne!(s2, s1);
        // When only the definition file is updated (such as a game adding achievements), it is reread too.
        let f = std::fs::File::options()
            .write(true)
            .open(stats_dir(&root.0).join("UserGameStatsSchema_10.bin"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(20))
            .unwrap();
        assert_ne!(stats_stamp(&root.0, 7), s2);
    }
}
