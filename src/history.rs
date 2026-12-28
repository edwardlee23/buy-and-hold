//! Records that build up over time (history.sqlite): the total playtime of each day and the prices
//! of the wishlist.
//!
//! Past data cannot be fetched again; this is not a cache. All records are read into memory at
//! startup, and afterwards only the changed parts are handed to a background thread to write, so
//! the interface does not wait for the disk.
//!
//! Totals from Steam's local file are kept per computer, as a backup can bring those of another one.
//! Each installation has a random id. `playtime` and `reads` hold what this computer read, in the
//! form they always had, and what a backup says another one read goes into tables of its own, under
//! that one's id. So an older file needs no conversion: its rows are this computer's and stay where
//! they are, and version 1.2.0 reads and writes a file of this version as its own, without the other
//! computers' rows, which it leaves alone.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use chrono::{Datelike, Days, Months, NaiveDate};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::days::day_text;
use crate::model::Price;
use crate::region::Region;
use crate::t;
use crate::userdb::{self, UserData};
use crate::worker::Notify;

/// The number of days of "last 30 days", today included.
pub const RECENT_DAYS: u64 = 30;

/// A date before this program was written means the clock is wrong (for example a motherboard
/// without battery power going back years).
pub const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();

/// Seconds in a day.
const DAY_SECS: i64 = 86_400;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS playtime (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    source TEXT NOT NULL,
    day TEXT NOT NULL,
    minutes INTEGER NOT NULL,
    PRIMARY KEY (accountid, appid, source, day)
);
CREATE TABLE IF NOT EXISTS reads (
    id INTEGER PRIMARY KEY,
    accountid INTEGER NOT NULL,
    source TEXT NOT NULL,
    day TEXT NOT NULL,
    UNIQUE (accountid, source, day)
);
CREATE TABLE IF NOT EXISTS prices (
    appid INTEGER NOT NULL,
    region TEXT NOT NULL,
    at INTEGER NOT NULL,
    final_cents INTEGER NOT NULL,
    original_cents INTEGER NOT NULL,
    discount_pct INTEGER NOT NULL,
    PRIMARY KEY (appid, region, at)
);
CREATE TABLE IF NOT EXISTS computer (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS playtime_elsewhere (
    accountid INTEGER NOT NULL,
    computer TEXT NOT NULL,
    appid INTEGER NOT NULL,
    day TEXT NOT NULL,
    minutes INTEGER NOT NULL,
    PRIMARY KEY (accountid, computer, appid, day)
);
CREATE TABLE IF NOT EXISTS reads_elsewhere (
    id INTEGER PRIMARY KEY,
    accountid INTEGER NOT NULL,
    computer TEXT NOT NULL,
    day TEXT NOT NULL,
    UNIQUE (accountid, computer, day)
);";

/// Gives this installation its random id when it has none yet, and returns it. The database has it
/// beside the records it belongs to. A file next to it has it too, for when the database is lost or
/// moved away and starts anew: a backup made before is then still known as this computer's. It is
/// not in the settings, which people copy to other computers and which a restore replaces.
fn give_id(conn: &Connection, path: &Path) -> rusqlite::Result<String> {
    let file = path.with_file_name("computer-id");
    let known = std::fs::read_to_string(&file).ok().filter(|id| {
        let hex = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        id.len() == 32 && id.bytes().all(hex)
    });
    conn.execute(
        "INSERT OR IGNORE INTO computer VALUES (1, COALESCE(?1, lower(hex(randomblob(16)))))",
        [&known],
    )?;
    let id: String = conn.query_row("SELECT id FROM computer", [], |r| r.get(0))?;
    if known.as_ref() != Some(&id) {
        // Only the copy: without it everything works as long as the database is there.
        let _ = std::fs::write(&file, &id);
    }
    Ok(id)
}

/// The id of the computer the file is from; None for a file that this version has not opened yet,
/// which a reader meets as it is.
fn read_id(conn: &Connection) -> rusqlite::Result<Option<String>> {
    if !has_table(conn, "computer")? {
        return Ok(None);
    }
    conn.query_row("SELECT id FROM computer", [], |r| r.get(0))
        .optional()
}

/// Gives the prices table of a file from before there were store regions a region column, all
/// its rows in Taiwan, where they are from. In one transaction: when any step fails, the old table
/// stays as it was. A table that has the column (made by this version) is left alone. Returns
/// whether it converted. The column is looked for inside the transaction, which takes the write
/// lock first: another connection cannot convert, or add rows from other regions, in between.
fn add_price_regions(conn: &mut Connection) -> rusqlite::Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_price_regions(&tx)? {
        return Ok(false);
    }
    tx.execute_batch(
        "CREATE TABLE prices_by_region (
            appid INTEGER NOT NULL,
            region TEXT NOT NULL,
            at INTEGER NOT NULL,
            final_cents INTEGER NOT NULL,
            original_cents INTEGER NOT NULL,
            discount_pct INTEGER NOT NULL,
            PRIMARY KEY (appid, region, at)
        );
        INSERT INTO prices_by_region (appid, region, at, final_cents, original_cents, discount_pct)
            SELECT appid, 'TW', at, final_cents, original_cents, discount_pct FROM prices;
        DROP TABLE prices;
        ALTER TABLE prices_by_region RENAME TO prices;",
    )?;
    tx.commit()?;
    Ok(true)
}

/// Whether the prices table has the region column, which add_price_regions gives files from before
/// there were store regions.
fn has_price_regions(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM pragma_table_info('prices') WHERE name = 'region'")?
        .exists([])
}

/// Whether the file has the table; files of v0.5.0 have no reads table until the app opens them.
fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
        .exists([name])
}

/// Where a total playtime comes from. The two may differ (the owned list includes time on other
/// computers), so each is recorded on its own: comparing them mixed together would add time not
/// played when the source changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaySource {
    /// localconfig.vdf on this computer.
    Local,
    /// The owned list of the Web API.
    Owned,
}

impl PlaySource {
    const ALL: [PlaySource; 2] = [PlaySource::Owned, PlaySource::Local];

    /// The stable text value in the database and in backup files (the same as serde).
    fn as_str(self) -> &'static str {
        match self {
            PlaySource::Local => "local",
            PlaySource::Owned => "owned",
        }
    }
}

/// The records of one game from one source: (date, the last total minutes seen that day), by date
/// ascending.
type Series = Vec<(NaiveDate, u32)>;

/// The minutes added on the day of each record, as the part of the total they are: from 100 to 160
/// is the 101st to the 160th minute. The first record is the base and does not count as added. The
/// total only grows; a smaller one means the source was reset, so only the part above the earlier
/// highest value counts, and getting back to the old value adds no time.
fn gains(series: &[(NaiveDate, u32)]) -> impl Iterator<Item = (NaiveDate, Range<u32>)> + '_ {
    let mut max = series.first().map_or(0, |s| s.1);
    series.iter().map(move |&(day, minutes)| {
        let gain = max..minutes.max(max);
        max = gain.end;
        (day, gain)
    })
}

/// Whether the records of two computers have one in common, a sure sign that they are of one total.
/// Both may have a new game at 0 on one day, which says nothing.
fn share_a_record(a: &[(NaiveDate, u32)], b: &[(NaiveDate, u32)]) -> bool {
    a.iter().any(|r| r.1 > 0 && b.binary_search(r).is_ok())
}

/// Whether the records of two computers can be of one total: a later one is never the smaller one.
/// This can also be so by chance.
fn fit_together(a: &[(NaiveDate, u32)], b: &[(NaiveDate, u32)]) -> bool {
    let never_smaller = |later: &[(NaiveDate, u32)], earlier: &[(NaiveDate, u32)]| {
        later.iter().all(|r| {
            let before = &earlier[..earlier.partition_point(|e| e.0 < r.0)];
            before.last().is_none_or(|e| e.1 <= r.1)
        })
    };
    never_smaller(a, b) && never_smaller(b, a)
}

/// The records of one computer up to today, and the days it was read.
type Computer<'a> = (&'a [(NaiveDate, u32)], Option<&'a BTreeSet<NaiveDate>>);

/// Whether all records of part are in all.
fn is_part(part: &[(NaiveDate, u32)], all: &[(NaiveDate, u32)]) -> bool {
    part.iter().all(|record| all.binary_search(record).is_ok())
}

/// Leaves out the records that are all in those of another computer: they are an older copy, from a
/// backup without ids, or a second computer that saw nothing else, and add no minutes. Only the
/// days it was read can still tell something (surely_saw). Of equal ones the first is kept. A copy
/// from before the total went down would not fit what the full records fit, and split a group.
fn without_copies(computers: Vec<Computer>) -> Vec<Computer> {
    let is_copy = |i: usize, part: &[(NaiveDate, u32)]| {
        computers.iter().enumerate().any(|(j, (all, _))| {
            (all.len() > part.len() || (all.len() == part.len() && j < i)) && is_part(part, all)
        })
    };
    let originals = (computers.iter().enumerate()).filter(|(i, c)| !is_copy(*i, c.0));
    originals.map(|(_, c)| *c).collect()
}

/// The first day from from on that the computer was read. Time that it saw on that day can be from
/// before.
fn first_read(days: Option<&BTreeSet<NaiveDate>>, from: Option<NaiveDate>) -> Option<NaiveDate> {
    days?.range(from?..).next().copied()
}

/// Whether the computer saw time added on day and is sure that it is from no earlier than from, as
/// it was read in between.
fn surely_saw((series, days): Computer, day: NaiveDate, from: Option<NaiveDate>) -> bool {
    first_read(days, from).is_some_and(|first| first < day)
        && gains(series).any(|(d, part)| d == day && !part.is_empty())
}

/// Puts the computers whose records can be of one total together. Steam may give two the same one,
/// and the records of one computer can be here twice: from a backup without ids and from a later
/// one, in which its last day can have a larger total, so without_copies did not find it. Those that
/// share a record go first: a short copy can also fit the total of another computer by chance, but
/// the records it was copied from do not, so it must be with them by then.
fn by_total(computers: Vec<Computer>) -> Vec<Vec<Computer>> {
    let alone = computers.into_iter().map(|c| vec![c]).collect();
    let sharing = join(alone, |a, b| {
        a.iter().any(|a| b.iter().any(|b| share_a_record(a.0, b.0)))
    });
    join(sharing, |a, b| {
        a.iter().all(|a| b.iter().all(|b| fit_together(a.0, b.0)))
    })
}

/// Joins the groups that belong together, also those that only a later group connects. The result is
/// in the order of the first member of each.
fn join<T>(groups: Vec<Vec<T>>, together: impl Fn(&[T], &[T]) -> bool) -> Vec<Vec<T>> {
    let mut joined: Vec<Vec<T>> = Vec::new();
    for mut group in groups {
        let mut place = joined.len();
        for i in (0..joined.len()).rev() {
            if together(&joined[i], &group) {
                let mut earlier = joined.remove(i);
                earlier.append(&mut group);
                group = earlier;
                place = i;
            }
        }
        joined.insert(place, group);
    }
    joined
}

/// Adds a part of a total to those counted and returns how many of its minutes were not counted
/// yet. Parts that overlap or touch become one, so few are kept however long the records are.
fn count_once(counted: &mut Vec<Range<u32>>, part: Range<u32>) -> u32 {
    let mut minutes = part.end - part.start;
    let mut joined = part.clone();
    counted.retain(|c| {
        let (from, to) = (c.start.max(part.start), c.end.min(part.end));
        if from > to {
            return true;
        }
        minutes -= to - from;
        joined = joined.start.min(c.start)..joined.end.max(c.end);
        false
    });
    counted.push(joined);
    minutes
}

/// The first day of the last 30 days.
fn window_start(today: NaiveDate) -> NaiveDate {
    today
        .checked_sub_days(Days::new(RECENT_DAYS - 1))
        .unwrap_or(today)
}

/// Statistics periods. All but a calendar year include today.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Days30,
    Days90,
    Year,
    /// Every day: play time since recording started, and what is known from before it, such as
    /// finished games and achievements.
    All,
    /// From 1 January to 31 December, or to today in the current year.
    Calendar(u16),
}

impl Period {
    /// The first day; None for all days.
    pub fn first_day(self, today: NaiveDate) -> Option<NaiveDate> {
        let days = match self {
            Period::Days30 => return Some(window_start(today)),
            Period::Days90 => 90,
            Period::Year => 365,
            Period::All => return None,
            Period::Calendar(year) => return NaiveDate::from_ymd_opt(year.into(), 1, 1),
        };
        today.checked_sub_days(Days::new(days - 1))
    }

    /// The last day, never after today.
    pub fn last_day(self, today: NaiveDate) -> NaiveDate {
        match self {
            Period::Calendar(year) => {
                NaiveDate::from_ymd_opt(year.into(), 12, 31).map_or(today, |last| last.min(today))
            }
            _ => today,
        }
    }
}

/// The year of a day, as `Period::Calendar` takes it; None for what only a wrong clock gives.
pub fn year_of(day: NaiveDate) -> Option<u16> {
    day.year().try_into().ok()
}

/// How many days one bar combines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Day,
    /// Starting on Monday.
    Week,
    Month,
    Year,
}

impl Unit {
    /// A unit that keeps the number of bars readable.
    fn for_days(days: i64) -> Unit {
        match days {
            ..=31 => Unit::Day,
            32..=183 => Unit::Week,
            // Five years.
            184..=1827 => Unit::Month,
            _ => Unit::Year,
        }
    }

    /// The last day of the part that day is in.
    pub fn last_day(self, day: NaiveDate) -> NaiveDate {
        let last = match self {
            Unit::Day => Some(day),
            Unit::Week => Some(day.week(chrono::Weekday::Mon).last_day()),
            Unit::Month => day
                .with_day(1)
                .and_then(|d| d.checked_add_months(Months::new(1)))
                .and_then(|d| d.pred_opt()),
            Unit::Year => NaiveDate::from_ymd_opt(day.year(), 12, 31),
        };
        last.unwrap_or(day)
    }
}

/// One bar: the time added from first to last (inclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub first: NaiveDate,
    pub last: NaiveDate,
    pub gain: Recent,
}

/// The parts that a period is shown in when what is known of it begins on start, all with 0 time.
pub fn empty_bars(period: Period, start: NaiveDate, today: NaiveDate) -> (Unit, Vec<Bar>) {
    let end = period.last_day(today);
    let unit = match period {
        Period::Calendar(_) => Unit::Month,
        _ => Unit::for_days((end - start).num_days() + 1),
    };
    (unit, bars_of(unit, start, end))
}

/// Splits start to end into parts, all with 0 time; the first and last may be shorter than a whole
/// unit. There are none when it ends before it starts.
fn bars_of(unit: Unit, start: NaiveDate, end: NaiveDate) -> Vec<Bar> {
    let mut bars = Vec::new();
    let mut next = Some(start);
    while let Some(first) = next.filter(|d| *d <= end) {
        let last = unit.last_day(first).min(end);
        let gain = Recent::default();
        bars.push(Bar { first, last, gain });
        next = last.succ_opt();
    }
    bars
}

/// Adds the time of each day to its bar.
fn fill_bars(bars: &mut [Bar], gains: &[(NaiveDate, Recent)]) {
    for &(day, gain) in gains {
        let i = bars.partition_point(|b| b.last < day);
        if let Some(bar) = bars.get_mut(i) {
            bar.gain.add(gain);
        }
    }
}

/// Playtime added in a period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub minutes: u32,
    /// May include earlier time: between that read and the one before it, days before this period
    /// were not read.
    pub earlier: bool,
}

impl Recent {
    fn add(&mut self, other: Recent) {
        self.minutes = self.minutes.saturating_add(other.minutes);
        self.earlier |= other.earlier;
    }

    /// All added together.
    pub fn sum(all: impl IntoIterator<Item = Recent>) -> Recent {
        let mut total = Recent::default();
        for r in all {
            total.add(r);
        }
        total
    }
}

/// The total playtime read for one game.
pub struct Total {
    pub appid: u32,
    pub minutes: u32,
    /// The date last played; None when Steam has no record.
    pub last_played: Option<NaiveDate>,
}

/// Statistics of a period.
pub struct PlayStats {
    pub unit: Unit,
    /// Time of all games (including days without play), by date ascending.
    pub bars: Vec<Bar>,
    /// (appid, time), most first, without games not played.
    pub games: Vec<(u32, Recent)>,
}

/// What the statistics of a calendar year tell besides those of every period.
#[derive(Debug, PartialEq, Eq)]
pub struct YearPlay {
    /// How many games were played.
    pub played: usize,
    /// How many of them were never played before, as far as the records tell; None when they do not
    /// begin before the year, as a game may have been played earlier in it.
    pub first_time: Option<usize>,
    /// The total of the year before; None when that year was not recorded as a whole.
    pub before: Option<Recent>,
}

/// The time of one game in a period.
pub struct GamePlay {
    pub unit: Unit,
    pub bars: Vec<Bar>,
    pub total: Recent,
}

/// Records no later than today. Later ones were recorded while the clock was ahead: they are kept,
/// but not used.
fn until(series: &[(NaiveDate, u32)], today: NaiveDate) -> &[(NaiveDate, u32)] {
    &series[..series.partition_point(|r| r.0 <= today)]
}

/// The day a game was listed whose records begin on first. Only on the first of the days its source
/// was read can that be the day itself; later, PlayLog::record puts the first record on the read
/// before the one that listed the game.
fn listed_on(first: NaiveDate, days: Option<&BTreeSet<NaiveDate>>) -> NaiveDate {
    let next = days
        .filter(|days| days.first() < Some(&first))
        .and_then(|days| days.range(first..).find(|day| **day > first));
    next.copied().unwrap_or(first)
}

/// The days one source was read.
#[derive(Debug, Default)]
struct Reads {
    days: BTreeSet<NaiveDate>,
    /// The day of the last read; after the clock was set back it is not the latest in days.
    last: Option<NaiveDate>,
}

impl Reads {
    fn add(&mut self, day: NaiveDate) {
        self.days.insert(day);
        self.last = Some(day);
    }

    /// The clock was set back to a day already read: that day's record may be real, and overwriting
    /// it would lose it.
    fn is_past(&self, today: NaiveDate) -> bool {
        self.last != Some(today) && self.days.contains(&today) && self.days.last() > Some(&today)
    }
}

/// What another computer read from its local file, from a backup.
#[derive(Debug, Default)]
struct Elsewhere {
    series: HashMap<u32, Series>,
    days: BTreeSet<NaiveDate>,
}

/// The play records of one account.
#[derive(Debug, Default)]
pub struct PlayLog {
    /// What was read on this computer. The owned list is the same everywhere, so it includes what
    /// backups from other computers have of it.
    series: HashMap<(u32, PlaySource), Series>,
    reads: HashMap<PlaySource, Reads>,
    /// The id of another computer → its records.
    elsewhere: BTreeMap<String, Elsewhere>,
}

impl PlayLog {
    /// Records the total time read today; a value equal to the last record is not recorded. Returns
    /// the (appid, date, minutes) to write to the database; it may be empty, meaning only the read
    /// date is written. None means there is nothing to write.
    ///
    /// For a game that appears only now in a source read before, a base record is added on the day
    /// of the last read, so time is counted for a newly bought game.
    fn record(
        &mut self,
        source: PlaySource,
        totals: impl IntoIterator<Item = Total>,
        today: NaiveDate,
    ) -> Option<Vec<(u32, NaiveDate, u32)>> {
        let mut totals = totals.into_iter().peekable();
        totals.peek()?;
        let reads = self.reads.entry(source).or_default();
        if today < FIRST_DAY || reads.is_past(today) {
            return None;
        }
        let new_day = reads.last != Some(today);
        let previous = reads.days.range(..today).next_back().copied();
        reads.add(today);
        let mut changed = Vec::new();
        for total in totals {
            let Total { appid, minutes, .. } = total;
            let base = self.base(&total, source, today);
            let series = self.series.entry((appid, source)).or_default();
            let mut end = until(series, today).len();
            if end == 0
                && let Some(previous) = previous
            {
                series.insert(0, (previous, base));
                changed.push((appid, previous, base));
                end = 1;
            }
            match series[..end].last_mut() {
                Some(last) if last.1 == minutes => continue,
                Some(last) if last.0 == today => last.1 = minutes,
                _ => series.insert(end, (today, minutes)),
            }
            changed.push((appid, today, minutes));
        }
        (new_day || !changed.is_empty()).then_some(changed)
    }

    /// How many minutes a newly listed game had already been played. One not played recently
    /// existed before and is only listed now (such as when unhidden); for one the other source has
    /// had all along, such as when first installed on this computer, it counts from the time there.
    /// So it does for one another computer has had, unless its total is larger: it is another one
    /// then, and says nothing about this one.
    fn base(&self, total: &Total, source: PlaySource, today: NaiveDate) -> u32 {
        if total.last_played.is_none_or(|d| d < window_start(today)) {
            return total.minutes;
        }
        let before = |series: &Series| Some(series.iter().rev().find(|r| r.0 < today)?.1);
        let here = PlaySource::ALL
            .into_iter()
            .filter(|s| *s != source)
            .filter_map(|s| self.series.get(&(total.appid, s)))
            .filter_map(before)
            .map(|minutes| minutes.min(total.minutes));
        let elsewhere = (self.elsewhere.values())
            .filter_map(|c| c.series.get(&total.appid))
            .filter_map(before)
            .filter(|minutes| *minutes <= total.minutes);
        here.chain(elsewhere).max().unwrap_or(0)
    }

    /// Days with added time from start to end, and the time; None when this source has no record
    /// of the game. For the local file that is the time of all computers together: each is compared
    /// only with itself, and minutes that two of them saw of one total count once, on the first day
    /// one of them saw them.
    fn gains_from(
        &self,
        appid: u32,
        source: PlaySource,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Option<Vec<(NaiveDate, Recent)>> {
        let here = (self.series.get(&(appid, source)))
            .map(|series| (until(series, end), self.reads.get(&source).map(|r| &r.days)));
        let mut computers: Vec<Computer> = (self.elsewhere.values())
            .filter(|_| source == PlaySource::Local)
            .filter_map(|c| Some((until(c.series.get(&appid)?, end), Some(&c.days))))
            .chain(here)
            .filter(|(series, _)| !series.is_empty())
            .collect();
        if computers.is_empty() {
            return None;
        }
        // An older copy comes after the records it was copied from, so it does not change the order
        // in which the totals are compared.
        computers.sort_by_key(|(series, _)| Reverse(series.last()));
        // The day before the period counts too: when reading every day, the time added on the first
        // day of the period does not include earlier time.
        let from = start.pred_opt();
        let mut out = Vec::new();
        for group in by_total(without_copies(computers.clone())) {
            let mut parts = Vec::new();
            for (series, days) in group {
                let first = first_read(days, from);
                // Copies left out above vouch for the time of the records they are part of.
                let vouched = |day| {
                    (computers.iter()).any(|c| is_part(c.0, series) && surely_saw(*c, day, from))
                };
                parts.extend(
                    gains(series)
                        .filter(|(_, part)| !part.is_empty())
                        .map(|(day, part)| (day, Some(day) == first && !vouched(day), part)),
                );
            }
            // Of two that saw it on one day, the one sure to be within the period is used.
            parts.sort_by_key(|(day, earlier, _)| (*day, *earlier));
            // Also from before the period: what was counted then is not new in it.
            let mut counted = Vec::new();
            for (day, earlier, part) in parts {
                let minutes = count_once(&mut counted, part);
                if day >= start && minutes > 0 {
                    out.push((day, Recent { minutes, earlier }));
                }
            }
        }
        Some(out)
    }

    /// The source with more added time from start to end. One game only uses one source, so the
    /// two are not counted twice.
    fn best(
        &self,
        appid: u32,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Option<(Vec<(NaiveDate, Recent)>, Recent)> {
        PlaySource::ALL
            .into_iter()
            .filter_map(|src| self.gains_from(appid, src, start, end))
            .map(|gains| {
                let total = Recent::sum(gains.iter().map(|g| g.1));
                (gains, total)
            })
            .max_by_key(|(_, total)| (total.minutes, !total.earlier))
    }

    /// How long it was played in the last 30 days; None when there was never a record.
    pub fn recent(&self, appid: u32, today: NaiveDate) -> Option<Recent> {
        self.best(appid, window_start(today), today)
            .map(|(_, total)| total)
    }

    /// The first day of the period. Except for the last 30 days, it is not before the day recording
    /// started: earlier days have no records, which does not mean no play.
    fn period_start(&self, period: Period, today: NaiveDate) -> NaiveDate {
        let since = self.since().map_or(today, |d| d.min(today));
        match (period, period.first_day(today)) {
            (_, None) => since,
            (Period::Days30, Some(first)) => first,
            (_, Some(first)) => first.max(since),
        }
    }

    /// The first and the last day of the period with its bars, still without time. A period that
    /// was not recorded at all has none, and starts after it ends.
    fn empty_period(
        &self,
        period: Period,
        today: NaiveDate,
    ) -> (NaiveDate, NaiveDate, Unit, Vec<Bar>) {
        let start = self.period_start(period, today);
        let end = period.last_day(today);
        let (unit, bars) = empty_bars(period, start, today);
        (start, end, unit, bars)
    }

    /// The time of one game in the period; None when there was never a record.
    pub fn game(&self, appid: u32, period: Period, today: NaiveDate) -> Option<GamePlay> {
        let (start, end, unit, mut bars) = self.empty_period(period, today);
        let (gains, total) = self.best(appid, start, end)?;
        fill_bars(&mut bars, &gains);
        Some(GamePlay { unit, bars, total })
    }

    /// The day of the earliest record.
    pub fn since(&self) -> Option<NaiveDate> {
        (self.series.values())
            .chain(self.elsewhere.values().flat_map(|c| c.series.values()))
            .filter_map(|s| s.first())
            .map(|s| s.0)
            .min()
    }

    /// Every game with a record.
    fn apps(&self) -> BTreeSet<u32> {
        (self.series.keys().map(|(appid, _)| *appid))
            .chain(
                self.elsewhere
                    .values()
                    .flat_map(|c| c.series.keys().copied()),
            )
            .collect()
    }

    /// Statistics of all games in the period.
    pub fn stats(&self, period: Period, today: NaiveDate) -> PlayStats {
        let (start, end, unit, mut bars) = self.empty_period(period, today);
        let mut games = Vec::new();
        for appid in self.apps() {
            let Some((gains, total)) = self.best(appid, start, end).filter(|(_, t)| t.minutes > 0)
            else {
                continue;
            };
            games.push((appid, total));
            fill_bars(&mut bars, &gains);
        }
        games.sort_by_key(|&(appid, total)| (std::cmp::Reverse(total.minutes), appid));
        PlayStats { unit, bars, games }
    }

    /// More about a calendar year, whose statistics are given; None for another period and for a
    /// year of which nothing was recorded.
    pub fn year(&self, period: Period, stats: &PlayStats, today: NaiveDate) -> Option<YearPlay> {
        let Period::Calendar(year) = period else {
            return None;
        };
        let since = self.since()?;
        if stats.bars.is_empty() {
            return None;
        }
        // Whether the records begin before that year: what was played on their first day before
        // the reading is not in them.
        let whole = |year| Some(since) < Period::Calendar(year).first_day(today);
        let first_time = || {
            let new = |game: &&(u32, Recent)| self.is_new(game.0, period, today);
            stats.games.iter().filter(new).count()
        };
        let before = || {
            let before = self.stats(Period::Calendar(year - 1), today);
            Recent::sum(before.games.iter().map(|g| g.1))
        };
        Some(YearPlay {
            played: stats.games.len(),
            first_time: whole(year).then(first_time),
            before: whole(year - 1).then(before),
        })
    }

    /// Whether a game played in the period had no time before it: at least one record of it begins
    /// at 0, and none of those has time before the period. A record that begins with time does not
    /// speak against it when one of those had as much by the day the game was listed there: then it
    /// only repeats time seen being added (see base). With more time it leaves open when that was,
    /// so the game does not count as new.
    fn is_new(&self, appid: u32, period: Period, today: NaiveDate) -> bool {
        let start = self.period_start(period, today);
        let end = period.last_day(today);
        let here = PlaySource::ALL.into_iter().filter_map(|source| {
            let series = self.series.get(&(appid, source))?;
            Some((series, self.reads.get(&source).map(|r| &r.days)))
        });
        let elsewhere =
            (self.elsewhere.values()).filter_map(|c| Some((c.series.get(&appid)?, Some(&c.days))));
        let (from_zero, with_time): (Vec<_>, Vec<_>) = here
            .chain(elsewhere)
            .filter(|(series, _)| series.first().is_some_and(|r| r.0 <= end))
            .partition(|(series, _)| series[0].1 == 0);
        let known = |day, minutes| {
            let seen = |series| until(series, day).last().is_some_and(|r| r.1 >= minutes);
            from_zero.iter().any(|(series, _)| seen(series))
        };
        (from_zero.iter()).all(|(series, _)| series.iter().all(|r| r.0 >= start || r.1 == 0))
            && (with_time.iter())
                .all(|(series, days)| known(listed_on(series[0].0, *days), series[0].1))
    }

    /// The calendar years with play time.
    pub fn years(&self, today: NaiveDate) -> Vec<u16> {
        let Some(since) = self.since() else {
            return Vec::new();
        };
        let apps = self.apps();
        let played = |year: &u16| {
            let period = Period::Calendar(*year);
            let (start, end) = (self.period_start(period, today), period.last_day(today));
            apps.iter()
                .filter_map(|appid| self.best(*appid, start, end))
                .any(|(_, total)| total.minutes > 0)
        };
        (since.year()..=today.year())
            .filter_map(|year| year.try_into().ok())
            .filter(played)
            .collect()
    }
}

/// The price records of one game, by time ascending; a new record only when the price or the
/// original price changed. Prices recorded while the clock was ahead were really seen too: they are
/// kept for the lowest price, but not taken as the current price.
#[derive(Debug, Default)]
struct PriceLog(Vec<PricePoint>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricePoint {
    /// When it was fetched (Unix seconds).
    pub at: i64,
    pub final_cents: u64,
    pub original_cents: u64,
    pub discount_pct: u8,
}

/// The result of comparing the current price with the records. "Lowest" only means since recording
/// started.
/// Only records of one store region are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceTrend {
    /// The store region of the price and of the records it was compared with.
    pub region: Region,
    /// The lowest price since recording started, and when it was first seen.
    pub low_cents: u64,
    pub low_at: i64,
    /// When recording started.
    pub since: i64,
    /// The current price is the lowest, and the records have had a higher price.
    pub at_low: bool,
    /// Cheaper than the previous price.
    pub dropped: bool,
}

impl PricePoint {
    /// (price, original price); unchanged only when both are equal.
    fn prices(&self) -> (u64, u64) {
        (self.final_cents, self.original_cents)
    }
}

impl PriceLog {
    /// The records already there when a price was fetched at at. Up to a day later counts too: the
    /// clock may only have been set back a little.
    fn until(&self, at: i64) -> &[PricePoint] {
        let end = self
            .0
            .partition_point(|p| p.at < at.saturating_add(DAY_SECS));
        &self.0[..end]
    }

    /// Records a price fetched at now and returns the new record; nothing when it equals the last
    /// one.
    fn record(&mut self, mut p: PricePoint, now: i64) -> Option<PricePoint> {
        // Already recorded for the same fetch; after restoring newer records from another computer,
        // rebuilding the list sends it again.
        if self.0.binary_search_by_key(&p.at, |q| q.at).is_ok() {
            return None;
        }
        let before = self.until(p.at);
        if let Some(last) = before.last() {
            if p.prices() == last.prices() {
                return None;
            }
            // The last record is later than this fetch but not later than now: the clock was not
            // set back, the cached price is older than the records.
            if last.at > p.at && last.at <= now {
                return None;
            }
            p.at = p.at.max(last.at + 1);
        }
        let end = before.len();
        self.0.insert(end, p);
        Some(p)
    }

    /// Compares the current price (price, original price) fetched at at with the records. The log
    /// is that of region.
    fn trend(&self, region: Region, at: i64, current: (u64, u64)) -> Option<PriceTrend> {
        let until = self.until(at);
        // After restoring records from another computer there may be prices newer than the cache
        // later on; they are not compared.
        let end = until.iter().rposition(|p| p.prices() == current)?;
        let until = &until[..=end];
        let (first, last) = (until.first()?, until.last()?);
        // With equal prices, the earliest record is taken.
        let low = self.0.iter().min_by_key(|p| p.final_cents)?;
        // After merging the records of two computers, the same price may appear twice in a row.
        let before = until.iter().rev().find(|p| p.prices() != current);
        Some(PriceTrend {
            region,
            low_cents: low.final_cents,
            low_at: low.at,
            since: first.at,
            at_low: last.final_cents == low.final_cents
                && self.0.iter().any(|p| p.final_cents > low.final_cents),
            dropped: before.is_some_and(|b| last.final_cents < b.final_cents),
        })
    }
}

/// One play record in a backup file: the last total minutes seen for a game on a day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayRow {
    pub account: u32,
    pub appid: u32,
    pub source: PlaySource,
    #[serde(with = "day_text")]
    pub day: NaiveDate,
    pub minutes: u32,
    /// The id of the computer whose local file it is from. The owned list has none, nor has a
    /// file from before there were ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
}

/// One read date in a backup file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRow {
    pub account: u32,
    pub source: PlaySource,
    #[serde(with = "day_text")]
    pub day: NaiveDate,
    /// As in PlayRow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
}

/// One price in a backup file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceRow {
    pub appid: u32,
    /// Backups from before there were store regions have none: those are all from Taiwan.
    #[serde(default)]
    pub region: Region,
    pub at: i64,
    pub final_cents: u64,
    pub original_cents: u64,
    pub discount_pct: u8,
}

/// All history records for a backup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryRows {
    pub playtime: Vec<PlayRow>,
    /// In the order they were read.
    pub reads: Vec<ReadRow>,
    pub prices: Vec<PriceRow>,
}

/// Reads all records a backup needs; unknown sources and dates are skipped (as in load_play).
fn export_rows(conn: &Connection) -> rusqlite::Result<HistoryRows> {
    let mut out = HistoryRows::default();
    let id = read_id(conn)?;
    let here = |source| id.clone().filter(|_| source == PlaySource::Local);
    let mut stmt = conn.prepare(
        "SELECT accountid, source, day, appid, minutes FROM playtime
         ORDER BY accountid, appid, source, day",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?) {
            out.playtime.push(PlayRow {
                account: r.get(0)?,
                appid: r.get(3)?,
                source,
                day,
                minutes: r.get(4)?,
                computer: here(source),
            });
        }
    }
    let mut stmt = conn.prepare("SELECT accountid, source, day FROM reads ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?) {
            out.reads.push(ReadRow {
                account: r.get(0)?,
                source,
                day,
                computer: here(source),
            });
        }
    }
    if id.is_some() {
        export_elsewhere(conn, &mut out)?;
    }
    for ((appid, region), log) in load_prices(conn)? {
        out.prices.extend(log.0.into_iter().map(|p| PriceRow {
            appid,
            region,
            at: p.at,
            final_cents: p.final_cents,
            original_cents: p.original_cents,
            discount_pct: p.discount_pct,
        }));
    }
    out.prices.sort_by_key(|p| (p.appid, p.region, p.at));
    Ok(out)
}

/// Adds what other computers read.
fn export_elsewhere(conn: &Connection, out: &mut HistoryRows) -> rusqlite::Result<()> {
    let local = PlaySource::Local.as_str();
    let mut stmt = conn.prepare(
        "SELECT accountid, computer, day, appid, minutes FROM playtime_elsewhere
         ORDER BY accountid, computer, appid, day",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(local, &r.get::<_, String>(2)?) {
            out.playtime.push(PlayRow {
                account: r.get(0)?,
                appid: r.get(3)?,
                source,
                day,
                minutes: r.get(4)?,
                computer: r.get(1)?,
            });
        }
    }
    let mut stmt =
        conn.prepare("SELECT accountid, computer, day FROM reads_elsewhere ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(local, &r.get::<_, String>(2)?) {
            out.reads.push(ReadRow {
                account: r.get(0)?,
                source,
                day,
                computer: r.get(1)?,
            });
        }
    }
    Ok(())
}

/// Merges the read dates of this computer from a backup. The last one is "the last read", so the days not there yet go
/// before the existing ones.
fn merge_reads(conn: &Connection, reads: &[ReadRow]) -> rusqlite::Result<()> {
    let existing = load_play(conn)?;
    let known = |account, source| Some(&existing.get(&account)?.reads.get(&source)?.days);
    let mut added: Vec<ReadRow> = reads
        .iter()
        .filter(|r| known(r.account, r.source).is_none_or(|days| !days.contains(&r.day)))
        .cloned()
        .collect();
    // Files of v0.5.0 have no reads; days with records are days that were read. They are added
    // after them, so the order does not change. Those already in the table are skipped when writing
    // below.
    let changed: BTreeSet<_> = added.iter().map(|r| (r.account, r.source)).collect();
    for (account, source) in changed {
        added.extend(
            known(account, source)
                .into_iter()
                .flatten()
                .map(|&day| ReadRow {
                    account,
                    source,
                    day,
                    computer: None,
                }),
        );
    }
    let first: i64 = conn.query_row("SELECT COALESCE(MIN(id), 1) FROM reads", [], |r| r.get(0))?;
    let start = first - i64::try_from(added.len()).unwrap_or(0);
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO reads (id, accountid, source, day) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (id, r) in (start..).zip(&added) {
        stmt.execute((id, r.account, r.source.as_str(), r.day.to_string()))?;
    }
    Ok(())
}

/// All records read into memory.
type Loaded = (HashMap<u32, PlayLog>, PriceLogs);

/// The price records of each game in each store region.
type PriceLogs = HashMap<(u32, Region), PriceLog>;

fn load(conn: &Connection) -> rusqlite::Result<Loaded> {
    Ok((load_play(conn)?, load_prices(conn)?))
}

/// Merges a backup in one transaction and returns all records after the merge. It only adds records
/// or raises times, and never deletes. What another computer read of its local file goes under
/// that computer's id, never to this one's records.
fn merge_rows(conn: &mut Connection, rows: &HistoryRows) -> rusqlite::Result<Loaded> {
    let tx = conn.transaction()?;
    let id = read_id(&tx)?;
    let is_here =
        |source, computer: &Option<String>| source == PlaySource::Owned || *computer == id;
    let (here, elsewhere): (Vec<ReadRow>, Vec<ReadRow>) =
        (rows.reads.iter().cloned()).partition(|r| is_here(r.source, &r.computer));
    merge_reads(&tx, &here)?;
    let mut stmt = tx.prepare(
        "INSERT OR IGNORE INTO reads_elsewhere (accountid, computer, day) VALUES (?1, ?2, ?3)",
    )?;
    for r in &elsewhere {
        stmt.execute((r.account, &r.computer, r.day.to_string()))?;
    }
    drop(stmt);
    let mut stmt = tx.prepare(
        "INSERT INTO playtime (accountid, appid, source, day, minutes)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET minutes = MAX(minutes, excluded.minutes)",
    )?;
    let mut stmt_elsewhere = tx.prepare(
        "INSERT INTO playtime_elsewhere (accountid, appid, computer, day, minutes)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET minutes = MAX(minutes, excluded.minutes)",
    )?;
    for r in &rows.playtime {
        let day = r.day.to_string();
        if is_here(r.source, &r.computer) {
            stmt.execute((r.account, r.appid, r.source.as_str(), day, r.minutes))?;
        } else {
            stmt_elsewhere.execute((r.account, r.appid, &r.computer, day, r.minutes))?;
        }
    }
    drop(stmt);
    drop(stmt_elsewhere);
    let prices = rows.prices.iter().map(|p| {
        let point = PricePoint {
            at: p.at,
            final_cents: p.final_cents,
            original_cents: p.original_cents,
            discount_pct: p.discount_pct,
        };
        (p.appid, p.region, point)
    });
    insert_prices(&tx, prices)?;
    // Read before committing: if it cannot be read, the whole batch is rolled back.
    let loaded = load(&tx)?;
    tx.commit()?;
    Ok(loaded)
}

/// Adds price records; one that already exists for the same game, region and time is left alone.
fn insert_prices(
    conn: &Connection,
    rows: impl IntoIterator<Item = (u32, Region, PricePoint)>,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO prices
         (appid, region, at, final_cents, original_cents, discount_pct)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (appid, region, p) in rows {
        stmt.execute((
            appid,
            region.code(),
            p.at,
            i64::try_from(p.final_cents).unwrap_or(i64::MAX),
            i64::try_from(p.original_cents).unwrap_or(i64::MAX),
            p.discount_pct,
        ))?;
    }
    Ok(())
}

/// Jobs for the writer thread, handled in order.
enum Job {
    Write(Write),
    Export(Sender<Result<HistoryRows, JobError>>),
    Merge(HistoryRows, Sender<Result<Loaded, JobError>>),
    /// Write what is waiting, then close the file; on failure it stays open.
    Close(Sender<Result<(), JobError>>),
}

/// Why the writer thread could not do a job. The thread that asked words it.
enum JobError {
    /// Earlier records are still waiting to be written.
    Unwritten(rusqlite::Error),
    Database(rusqlite::Error),
}

impl JobError {
    fn text(&self) -> String {
        match self {
            Self::Unwritten(e) => t!("history.unwritten", error = e),
            Self::Database(e) => e.to_string(),
        }
    }
}

/// A batch of changes to write to the database.
enum Write {
    Play {
        account: u32,
        source: PlaySource,
        /// The date of the read.
        day: NaiveDate,
        rows: Vec<(u32, NaiveDate, u32)>,
    },
    Prices(Vec<(u32, Region, PricePoint)>),
}

impl Write {
    fn run(&self, conn: &mut Connection) -> rusqlite::Result<()> {
        let tx = conn.transaction()?;
        match self {
            Write::Play {
                account,
                source,
                day,
                rows,
            } => {
                let mut stmt = tx.prepare(
                    "INSERT INTO playtime (accountid, appid, source, day, minutes)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT DO UPDATE SET minutes = excluded.minutes",
                )?;
                // The last read is the one with the highest id. A day read before the clock was set
                // back and right again gets a new id, so replace its row.
                tx.execute(
                    "INSERT OR REPLACE INTO reads (accountid, source, day) VALUES (?1, ?2, ?3)",
                    (account, source.as_str(), day.to_string()),
                )?;
                for (appid, day, minutes) in rows {
                    stmt.execute((account, appid, source.as_str(), day.to_string(), minutes))?;
                }
            }
            Write::Prices(rows) => {
                insert_prices(&tx, rows.iter().copied())?;
            }
        }
        tx.commit()
    }
}

/// Changes not written yet, in their original order; those that failed to write stay for the next
/// try.
#[derive(Default)]
struct Queue(VecDeque<Write>);

impl Queue {
    /// Goes last. Times of the same day and source are combined into one batch, keeping only the
    /// last value of each game: when writing keeps failing, what is kept never grows beyond the
    /// records that really need saving.
    fn push(&mut self, mut write: Write) {
        for queued in self.0.iter_mut().rev() {
            match (queued, &mut write) {
                (
                    Write::Play {
                        account,
                        source,
                        day,
                        rows,
                    },
                    Write::Play {
                        account: new_account,
                        source: new_source,
                        day: new_day,
                        rows: new_rows,
                    },
                ) if (*account, *source) == (*new_account, *new_source) => {
                    if day != new_day {
                        break;
                    }
                    let new: HashSet<_> = new_rows.iter().map(|r| (r.0, r.1)).collect();
                    rows.retain(|r| !new.contains(&(r.0, r.1)));
                    rows.append(new_rows);
                    return;
                }
                (Write::Prices(rows), Write::Prices(new_rows)) => {
                    rows.append(new_rows);
                    return;
                }
                _ => {}
            }
        }
        self.0.push_back(write);
    }

    /// Writes in order; on failure it stops at that batch, and the later ones are not written yet
    /// either.
    fn flush(&mut self, conn: &mut Connection) -> rusqlite::Result<()> {
        while let Some(write) = self.0.front() {
            write.run(conn)?;
            self.0.pop_front();
        }
        Ok(())
    }
}

/// The writer thread.
struct Writer {
    tx: Sender<Job>,
    errors: Receiver<rusqlite::Error>,
    thread: JoinHandle<()>,
}

/// The source and date from the database; None when they are not known.
fn parse_key(source: &str, day: &str) -> Option<(PlaySource, NaiveDate)> {
    let source = PlaySource::ALL.into_iter().find(|s| s.as_str() == source)?;
    Some((source, day.parse().ok()?))
}

/// Reads the play records and read dates of all accounts; unknown sources and dates are skipped.
fn load_play(conn: &Connection) -> rusqlite::Result<HashMap<u32, PlayLog>> {
    let mut stmt =
        conn.prepare("SELECT accountid, appid, source, day, minutes FROM playtime ORDER BY day")?;
    let mut rows = stmt.query([])?;
    let mut out: HashMap<u32, PlayLog> = HashMap::new();
    while let Some(r) = rows.next()? {
        let Some((source, day)) = parse_key(&r.get::<_, String>(2)?, &r.get::<_, String>(3)?)
        else {
            continue;
        };
        let log = out.entry(r.get(0)?).or_default();
        let series = log.series.entry((r.get(1)?, source)).or_default();
        series.push((day, r.get(4)?));
        // Files of v0.5.0 have no reads: days with records are days that were read.
        log.reads.entry(source).or_default().add(day);
    }
    // Only a reader, which cannot add the table, meets a file without it.
    if !has_table(conn, "reads")? {
        return Ok(out);
    }
    let mut stmt = conn.prepare("SELECT accountid, source, day FROM reads ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?) {
            let log = out.entry(r.get(0)?).or_default();
            log.reads.entry(source).or_default().add(day);
        }
    }
    drop(rows);
    if has_table(conn, "reads_elsewhere")? {
        load_elsewhere(conn, &mut out)?;
    }
    Ok(out)
}

/// Reads what backups from other computers brought.
fn load_elsewhere(conn: &Connection, out: &mut HashMap<u32, PlayLog>) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT accountid, computer, day, appid, minutes FROM playtime_elsewhere ORDER BY day",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Ok(day) = r.get::<_, String>(2)?.parse() {
            let log = out.entry(r.get(0)?).or_default();
            let computer = log.elsewhere.entry(r.get(1)?).or_default();
            let series = computer.series.entry(r.get(3)?).or_default();
            series.push((day, r.get(4)?));
            // As above: a day with records was read.
            computer.days.insert(day);
        }
    }
    let mut stmt = conn.prepare("SELECT accountid, computer, day FROM reads_elsewhere")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Ok(day) = r.get::<_, String>(2)?.parse() {
            let log = out.entry(r.get(0)?).or_default();
            log.elsewhere.entry(r.get(1)?).or_default().days.insert(day);
        }
    }
    Ok(())
}

/// Reads all price records; unknown regions are skipped.
fn load_prices(conn: &Connection) -> rusqlite::Result<PriceLogs> {
    let mut stmt = conn.prepare(
        "SELECT appid, region, at, final_cents, original_cents, discount_pct FROM prices
         ORDER BY at",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = PriceLogs::new();
    while let Some(r) = rows.next()? {
        let Some(region) = Region::from_code(&r.get::<_, String>(1)?) else {
            continue;
        };
        let cents = |i| r.get::<_, i64>(i).map(|v| u64::try_from(v).unwrap_or(0));
        out.entry((r.get(0)?, region))
            .or_default()
            .0
            .push(PricePoint {
                at: r.get(2)?,
                final_cents: cents(3)?,
                original_cents: cents(4)?,
                discount_pct: r.get(5)?,
            });
    }
    Ok(out)
}

/// The number of price records from store regions that this version does not know: written by a
/// newer version, which has more regions. load_prices leaves them out, so they are not shown or
/// put in backups, but they stay in the file, and the error bar says so.
fn unknown_region_rows(conn: &Connection) -> rusqlite::Result<i64> {
    let mut stmt = conn.prepare("SELECT region, COUNT(*) FROM prices GROUP BY region")?;
    let mut rows = stmt.query([])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        if Region::from_code(&r.get::<_, String>(0)?).is_none() {
            count += r.get::<_, i64>(1)?;
        }
    }
    Ok(count)
}

/// All records and the writer thread. When the file cannot be opened, records are kept only in
/// memory, still usable while the program runs.
#[derive(Default)]
pub struct History {
    /// accountid → play records.
    play: HashMap<u32, PlayLog>,
    /// (appid, store region) → price records (not per account).
    prices: PriceLogs,
    writer: Option<Writer>,
    /// The file and the notice for failed writes, to open the file again after suspend.
    reopen: Option<(PathBuf, Notify)>,
    /// Some while suspended: the writes made meanwhile, saved once the file is open again.
    held: Option<Vec<Write>>,
    /// Opened read-only: where a backup reads the records from, as there is no writer thread.
    read_only: Option<ReadOnly>,
}

/// The record file of a reader that may not write.
enum ReadOnly {
    /// There is none yet: there are no records.
    Missing,
    /// Read when backed up.
    File(PathBuf),
    /// From before there were store regions: the app has to convert it first.
    NeedsUpdate,
}

impl History {
    /// Opens the record file and reads all records; a damaged file is backed up before a new one is
    /// made (see userdb). The messages are for the error list.
    /// notify is called when writing fails; then take_errors takes out the messages.
    pub fn open(path: &Path, now: i64, notify: Notify) -> (Self, Vec<String>) {
        let (conn, mut problems) = userdb::open_or_recover(path, now, SCHEMA, UserData::History);
        let Some(mut conn) = conn else {
            return (Self::default(), problems);
        };
        if let Err(e) = add_price_regions(&mut conn) {
            // Not written either: in the old format, records would go to the wrong place.
            problems.push(t!("history.not_converted", error = e));
            return (Self::default(), problems);
        }
        let loaded = give_id(&conn, path).and_then(|_| load(&conn));
        let (play, prices) = match loaded {
            Ok(v) => v,
            Err(e) => {
                // Without the old records nothing is written, so the base is not recorded wrongly.
                problems.push(t!("history.not_read", error = e));
                return (Self::default(), problems);
            }
        };
        match unknown_region_rows(&conn) {
            Ok(0) => {}
            Ok(count) => problems.push(t!("history.unknown_regions", count = count)),
            Err(e) => problems.push(t!("history.not_read", error = e)),
        }
        let writer = match spawn_writer(conn, notify.clone()) {
            Ok(w) => Some(w),
            Err(e) => {
                problems.push(t!("history.no_writer", error = e));
                None
            }
        };
        (
            Self {
                play,
                prices,
                writer,
                reopen: Some((path.to_path_buf(), notify)),
                held: None,
                read_only: None,
            },
            problems,
        )
    }

    /// Reads all records for a reader that may not write: a missing file is not created, a damaged
    /// one is left as it is, and new records are kept only in memory. A file from before there
    /// were store regions cannot be converted here: its play records are read all the same, and
    /// the messages say that the prices need the app opened once. The messages are for the error
    /// list.
    pub fn open_read_only(path: &Path) -> (Self, Vec<String>) {
        if !path.exists() {
            let history = Self {
                read_only: Some(ReadOnly::Missing),
                ..Self::default()
            };
            return (history, Vec::new());
        }
        let (conn, leftovers) = match userdb::open_read_only(path) {
            Ok(v) => v,
            Err(e) => return (Self::default(), vec![UserData::History.not_opened(&e)]),
        };
        let mut problems = Vec::new();
        let read = userdb::quick_check(&conn).and_then(|()| {
            let play = load_play(&conn)?;
            let prices = if has_price_regions(&conn)? {
                Some(load_prices(&conn)?)
            } else {
                None
            };
            Ok((play, prices))
        });
        let history = match read {
            Ok((play, prices)) => {
                let read_only = match prices {
                    Some(_) => ReadOnly::File(path.to_path_buf()),
                    None => ReadOnly::NeedsUpdate,
                };
                let prices = match prices {
                    Some(prices) => {
                        match unknown_region_rows(&conn) {
                            Ok(0) => {}
                            Ok(count) => {
                                problems.push(t!("history.unknown_regions", count = count));
                            }
                            Err(e) => problems.push(t!("history.not_read", error = e)),
                        }
                        prices
                    }
                    None => {
                        problems.push(t!("history.needs_update"));
                        PriceLogs::new()
                    }
                };
                Self {
                    play,
                    prices,
                    read_only: Some(read_only),
                    ..Self::default()
                }
            }
            Err(e) => {
                problems.push(t!("history.not_read", error = e));
                Self::default()
            }
        };
        drop(conn);
        drop(leftovers);
        (history, problems)
    }

    /// For a reader (open_read_only): the file is there, but its records could not be read, so
    /// what is here is only from this run.
    pub fn is_unread(&self) -> bool {
        self.read_only.is_none()
    }

    /// For a reader: price records are there, but could not be read. Those of a file in the old
    /// format cannot, though its play records can.
    pub fn prices_unread(&self) -> bool {
        self.is_unread() || matches!(self.read_only, Some(ReadOnly::NeedsUpdate))
    }

    /// The play records of one account; None when there are none yet.
    pub fn play(&self, account: u32) -> Option<&PlayLog> {
        self.play.get(&account)
    }

    /// Records the total times read today for one account; only changes are written.
    pub fn record_play(
        &mut self,
        account: u32,
        source: PlaySource,
        totals: impl IntoIterator<Item = Total>,
        today: NaiveDate,
    ) {
        let log = self.play.entry(account).or_default();
        if let Some(rows) = log.record(source, totals, today) {
            self.write(Write::Play {
                account,
                source,
                day: today,
                rows,
            });
        }
    }

    /// Records the prices fetched at now; prices without a fetch time are not recorded, and only
    /// changes are written.
    pub fn record_prices(&mut self, prices: impl IntoIterator<Item = (u32, Price)>, now: i64) {
        let mut rows = Vec::new();
        for (appid, p) in prices {
            let Some(at) = p.updated else { continue };
            let point = PricePoint {
                at,
                final_cents: p.final_cents,
                original_cents: p.original_cents,
                discount_pct: p.discount_pct,
            };
            let log = self.prices.entry((appid, p.region)).or_default();
            if let Some(added) = log.record(point, now) {
                rows.push((appid, p.region, added));
            }
        }
        if !rows.is_empty() {
            self.write(Write::Prices(rows));
        }
    }

    /// The result of comparing the current price of this game with the records; None without a
    /// fetch time or without records.
    /// Compared only with the records of the price's store region.
    pub fn price_trend(&self, appid: u32, price: &Price) -> Option<PriceTrend> {
        let current = (price.final_cents, price.original_cents);
        let log = self.prices.get(&(appid, price.region))?;
        log.trend(price.region, price.updated?, current)
    }

    /// All price records of this game in one store region, by time ascending; the second part was
    /// recorded while the clock was ahead, later than now.
    pub fn prices(&self, appid: u32, region: Region, now: i64) -> (&[PricePoint], &[PricePoint]) {
        self.prices
            .get(&(appid, region))
            .map_or((&[], &[]), |log| log.0.split_at(log.until(now).len()))
    }

    fn write(&mut self, w: Write) {
        if let Some(writer) = &self.writer {
            let _ = writer.tx.send(Job::Write(w));
        } else if let Some(held) = &mut self.held {
            held.push(w);
        }
    }

    /// Asks the writer thread to do job and waits for the result; writes queued before finish
    /// first, and an error is returned when they cannot be written.
    fn ask<T>(&self, job: impl FnOnce(Sender<Result<T, JobError>>) -> Job) -> Result<T, String> {
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| t!("history.unavailable"))?;
        let (tx, rx) = channel();
        // When the thread has stopped, both send and recv fail, and recv reports it.
        let _ = writer.tx.send(job(tx));
        rx.recv()
            .map_err(|_| t!("history.stopped"))?
            .map_err(|e| t!("history.error", error = e.text()))
    }

    /// All records for a backup. Opened read-only, they are read from the file again: records
    /// that were kept only in memory are not in it.
    pub fn export(&self) -> Result<HistoryRows, String> {
        match &self.read_only {
            None => self.ask(Job::Export),
            Some(ReadOnly::Missing) => Ok(HistoryRows::default()),
            Some(ReadOnly::NeedsUpdate) => Err(t!("history.needs_update")),
            Some(ReadOnly::File(path)) => {
                let (conn, leftovers) = (userdb::open_read_only(path))
                    .map_err(|e| t!("history.not_read", error = e))?;
                let rows = export_rows(&conn).map_err(|e| t!("history.not_read", error = e));
                drop(conn);
                drop(leftovers);
                rows
            }
        }
    }

    /// Merges the records of a backup and saves them; nothing changes on failure.
    pub fn merge(&mut self, rows: HistoryRows) -> Result<(), String> {
        (self.play, self.prices) = self.ask(|reply| Job::Merge(rows, reply))?;
        Ok(())
    }

    /// Takes out the messages of failed writes.
    pub fn take_errors(&self) -> Vec<String> {
        self.writer
            .as_ref()
            .map(|w| {
                let errors = w.errors.try_iter();
                errors.map(|e| t!("history.not_saved", error = e)).collect()
            })
            .unwrap_or_default()
    }

    /// Writes what is waiting and closes the file, so that nothing is left in the -wal file
    /// before the program is replaced. The records stay in memory; later ones are held until
    /// resume opens the file again. When the waiting records cannot be written, the file stays
    /// open and saving goes on as before. Without a file there is nothing to close.
    pub fn suspend(&mut self) -> Result<(), String> {
        if self.writer.is_none() {
            return Ok(());
        }
        self.ask(Job::Close)?;
        self.close();
        self.held = Some(Vec::new());
        Ok(())
    }

    /// Opens the file again after suspend and saves the records held meanwhile; does nothing when
    /// not suspended. On failure they stay held, and a later call tries again.
    pub fn resume(&mut self) -> Result<(), String> {
        let (Some(_), Some((path, notify))) = (&self.held, &self.reopen) else {
            return Ok(());
        };
        let not_opened = |e| UserData::History.not_opened(&e);
        let conn = userdb::open(path, SCHEMA).map_err(not_opened)?;
        give_id(&conn, path).map_err(not_opened)?;
        let writer =
            spawn_writer(conn, notify.clone()).map_err(|e| t!("history.no_writer", error = e))?;
        self.writer = Some(writer);
        for w in self.held.take().unwrap_or_default() {
            self.write(w);
        }
        Ok(())
    }

    /// Waits for all writes to finish and closes the file; later records are no longer saved.
    /// Records held after suspend are saved first, so closing without resume loses none.
    pub fn close(&mut self) {
        // The program is closing: nothing can be shown or retried when this fails.
        let _ = self.resume();
        if let Some(Writer { tx, thread, .. }) = self.writer.take() {
            drop(tx);
            let _ = thread.join();
        }
    }
}

fn spawn_writer(mut conn: Connection, notify: Notify) -> std::io::Result<Writer> {
    let (tx, rx) = channel::<Job>();
    let (err_tx, errors) = channel();
    let thread = std::thread::Builder::new()
        .name("history-writer".into())
        .spawn(move || {
            let mut queue = Queue::default();
            for job in rx {
                match job {
                    Job::Write(w) => {
                        queue.push(w);
                        if let Err(e) = queue.flush(&mut conn) {
                            let _ = err_tx.send(e);
                            notify();
                        }
                    }
                    Job::Export(reply) => {
                        let rows = queue
                            .flush(&mut conn)
                            .map_err(JobError::Unwritten)
                            .and_then(|()| export_rows(&conn).map_err(JobError::Database));
                        let _ = reply.send(rows);
                    }
                    Job::Merge(rows, reply) => {
                        let loaded = queue
                            .flush(&mut conn)
                            .map_err(JobError::Unwritten)
                            .and_then(|()| {
                                merge_rows(&mut conn, &rows).map_err(JobError::Database)
                            });
                        let _ = reply.send(loaded);
                    }
                    Job::Close(reply) => {
                        let written = queue.flush(&mut conn).map_err(JobError::Unwritten);
                        let done = written.is_ok();
                        let _ = reply.send(written);
                        if done {
                            // The connection closes as the thread ends, which merges the -wal file.
                            return;
                        }
                    }
                }
            }
            // About to close: one last try.
            let _ = queue.flush(&mut conn);
        })?;
    Ok(Writer { tx, errors, thread })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    const TODAY: &str = "2026-12-16";

    /// Times read (appid, minutes), none with a last played time.
    fn totals<const N: usize>(totals: [(u32, u32); N]) -> [Total; N] {
        totals.map(|(appid, minutes)| Total {
            appid,
            minutes,
            last_played: None,
        })
    }

    /// The read total of one game just played.
    fn played(appid: u32, minutes: u32, last_played: &str) -> [Total; 1] {
        [Total {
            appid,
            minutes,
            last_played: Some(day(last_played)),
        }]
    }

    fn log(source: PlaySource, records: &[(&str, u32)]) -> PlayLog {
        let mut log = PlayLog::default();
        for (d, minutes) in records {
            log.record(source, totals([(1, *minutes)]), day(d));
        }
        log
    }

    fn minutes(log: &PlayLog, appid: u32, today: &str) -> Option<u32> {
        log.recent(appid, day(today)).map(|r| r.minutes)
    }

    fn recent(records: &[(&str, u32)]) -> Option<u32> {
        minutes(&log(PlaySource::Local, records), 1, TODAY)
    }

    #[test]
    fn recent_counts_increase_inside_the_window() {
        assert_eq!(recent(&[]), None, "no records");
        assert_eq!(
            recent(&[("2026-12-16", 500)]),
            Some(0),
            "only one record: the base"
        );
        assert_eq!(
            recent(&[("2026-12-10", 500), ("2026-12-16", 620)]),
            Some(120),
            "no record before the window: the first one is the base"
        );
        // 11-17 is the first day of the last 30 days, 11-16 is not.
        assert_eq!(
            recent(&[
                ("2026-10-01", 100),
                ("2026-11-16", 160),
                ("2026-11-17", 190)
            ]),
            Some(30)
        );
        assert_eq!(recent(&[("2026-10-01", 100), ("2026-11-16", 160)]), Some(0));
    }

    #[test]
    fn decrease_never_shows_as_playtime() {
        assert_eq!(recent(&[("2026-12-01", 500), ("2026-12-10", 20)]), Some(0));
        assert_eq!(
            recent(&[("2026-12-01", 500), ("2026-12-10", 0), ("2026-12-12", 530)]),
            Some(30),
            "smaller for a while and then back: only the part above the old value counts"
        );
    }

    #[test]
    fn sources_are_compared_only_with_themselves() {
        let mut l = log(
            PlaySource::Local,
            &[("2026-12-01", 100), ("2026-12-10", 160)],
        );
        // The owned list includes time on other computers: the 900 extra minutes when it first
        // appears were not played in these days.
        l.record(PlaySource::Owned, totals([(1, 1000)]), day("2026-12-11"));
        assert_eq!(minutes(&l, 1, TODAY), Some(60));
        l.record(PlaySource::Owned, totals([(1, 1090)]), day("2026-12-12"));
        assert_eq!(
            minutes(&l, 1, TODAY),
            Some(90),
            "the source with more added time, not the sum"
        );
        let PlayStats { bars, games, .. } = l.stats(Period::Days30, day(TODAY));
        assert_eq!((games[0].0, games[0].1.minutes), (1, 90));
        assert_eq!(
            Recent::sum(bars.iter().map(|b| b.gain)).minutes,
            90,
            "the same as the column"
        );
    }

    #[test]
    fn same_day_keeps_last_value_and_unchanged_is_not_recorded() {
        let mut l = PlayLog::default();
        let yesterday = day("2026-12-15");
        let both = |m| totals([(1, m), (2, 0)]);
        assert_eq!(
            l.record(PlaySource::Local, both(10), yesterday),
            Some(vec![(1, yesterday, 10), (2, yesterday, 0)])
        );
        assert_eq!(
            l.record(PlaySource::Local, both(10), day(TODAY)),
            Some(vec![]),
            "only the read date is recorded"
        );
        assert_eq!(l.record(PlaySource::Local, both(10), day(TODAY)), None);
        assert_eq!(
            l.record(PlaySource::Local, both(20), day(TODAY)),
            Some(vec![(1, day(TODAY), 20)])
        );
        assert_eq!(
            l.record(PlaySource::Local, both(30), day(TODAY)),
            Some(vec![(1, day(TODAY), 30)])
        );
        assert_eq!(l.series[&(1, PlaySource::Local)].len(), 2);
        assert_eq!(l.since(), Some(day("2026-12-15")));
    }

    #[test]
    fn future_record_does_not_block_later_ones() {
        // The clock was once set to 2027-12-16 by mistake; after setting it back, 60 more minutes a
        // day.
        let mut l = log(
            PlaySource::Local,
            &[("2026-12-01", 100), ("2027-12-16", 110)],
        );
        for d in 16..=31 {
            let today = day(&format!("2026-12-{d}"));
            l.record(PlaySource::Local, totals([(1, 110 + (d - 15) * 60)]), today);
        }
        let series = &l.series[&(1, PlaySource::Local)];
        assert_eq!(series.len(), 18);
        assert!(series.is_sorted(), "{series:?}");
        assert_eq!(
            series.last(),
            Some(&(day("2027-12-16"), 110)),
            "the original record is kept"
        );
        assert_eq!(minutes(&l, 1, "2026-12-31"), Some(16 * 60 + 10));
        // When that day really comes: the old record is smaller, so it neither adds time nor
        // blocks.
        l.record(PlaySource::Local, totals([(1, 1100)]), day("2027-12-15"));
        l.record(PlaySource::Local, totals([(1, 1130)]), day("2027-12-16"));
        assert_eq!(minutes(&l, 1, "2027-12-16"), Some(60));
    }

    #[test]
    fn going_back_to_a_read_day_keeps_its_record() {
        let mut l = log(
            PlaySource::Local,
            &[("2026-12-01", 100), ("2026-12-10", 160)],
        );
        let before = l.series.clone();
        // The clock was set to the past: that day already has a real record, which must not be
        // overwritten.
        l.record(PlaySource::Local, totals([(1, 200)]), day("2026-12-01"));
        assert_eq!(l.series, before);
        // Without motherboard battery power the clock goes back years; such a date is surely wrong.
        l.record(PlaySource::Local, totals([(1, 200)]), day("2020-01-01"));
        assert_eq!(l.series, before);
        l.record(PlaySource::Local, totals([(1, 200)]), day(TODAY));
        assert_eq!(minutes(&l, 1, TODAY), Some(100));
    }

    #[test]
    fn returning_to_the_latest_read_day_still_records() {
        let mut l = log(
            PlaySource::Local,
            &[
                ("2026-12-01", 100),
                ("2026-12-10", 160),
                ("2026-12-05", 160),
            ],
        );
        // The clock was set to the past and back: the latest day is not over yet and keeps being
        // updated.
        l.record(PlaySource::Local, totals([(1, 200)]), day("2026-12-10"));
        assert_eq!(minutes(&l, 1, "2026-12-10"), Some(100));
    }

    /// The file must name the same last read as the memory, also when that day was read before: a
    /// clock set back a second time after a restart must not overwrite the earlier day.
    #[test]
    fn a_restart_keeps_the_day_of_the_last_read() {
        for restart in [false, true] {
            let dir = TempDir::new(&format!("last-read-{restart}"));
            let path = dir.0.join("history.sqlite");
            let (mut h, _) = open(&path);
            for (d, minutes) in [
                ("2026-12-01", 100),
                ("2026-12-10", 160),
                ("2026-12-05", 160),
                ("2026-12-10", 200),
            ] {
                h.record_play(1, PlaySource::Local, totals([(1, minutes)]), day(d));
            }
            if restart {
                h.close();
                h = open(&path).0;
            }
            h.record_play(1, PlaySource::Local, totals([(1, 230)]), day("2026-12-05"));
            let rows = h.export().unwrap().playtime;
            h.close();
            let rows: Vec<_> = rows.iter().map(|r| (r.day, r.minutes)).collect();
            let want = [
                (day("2026-12-01"), 100),
                (day("2026-12-05"), 160),
                (day("2026-12-10"), 200),
            ];
            assert_eq!(rows, want, "restart: {restart}");
        }
    }

    #[test]
    fn first_day_is_a_valid_date() {
        let l = log(PlaySource::Local, &[("2026-01-01", 10)]);
        assert_eq!(l.since(), Some(FIRST_DAY));
        let l = log(PlaySource::Local, &[("2025-12-31", 10)]);
        assert_eq!(l.since(), None);
    }

    /// The tables of v0.5.0; there were no reads yet.
    const SCHEMA_0_5_0: &str = "CREATE TABLE playtime (
        accountid INTEGER NOT NULL,
        appid INTEGER NOT NULL,
        source TEXT NOT NULL,
        day TEXT NOT NULL,
        minutes INTEGER NOT NULL,
        PRIMARY KEY (accountid, appid, source, day)
    );
    CREATE TABLE prices (
        appid INTEGER NOT NULL,
        at INTEGER NOT NULL,
        final_cents INTEGER NOT NULL,
        original_cents INTEGER NOT NULL,
        discount_pct INTEGER NOT NULL,
        PRIMARY KEY (appid, at)
    );";

    /// Creates a v0.5.0 file: game 1 of account 7, from this computer.
    fn write_0_5_0(path: &Path, records: &[(&str, u32)]) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(SCHEMA_0_5_0).unwrap();
        for (d, minutes) in records {
            conn.execute(
                "INSERT INTO playtime VALUES (7, 1, 'local', ?1, ?2)",
                (d, minutes),
            )
            .unwrap();
        }
        conn.execute("INSERT INTO prices VALUES (1, 10, 1000, 1000, 0)", [])
            .unwrap();
    }

    #[test]
    fn file_from_0_5_0_recovers_from_future_record() {
        let dir = TempDir::new("upgrade");
        let path = dir.0.join("history.sqlite");
        write_0_5_0(&path, &[("2026-12-01", 100), ("2027-12-16", 110)]);
        // The program restarted on the same day still updates that day's record.
        for total in [170, 230] {
            let (mut h, problems) = open(&path);
            assert!(problems.is_empty(), "{problems:?}");
            h.record_play(7, PlaySource::Local, totals([(1, total)]), day(TODAY));
            assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(total - 100));
            h.close();
        }
        let (h, _) = open(&path);
        assert_eq!(
            h.play(7).unwrap().series[&(1, PlaySource::Local)],
            [
                (day("2026-12-01"), 100),
                (day(TODAY), 230),
                (day("2027-12-16"), 110)
            ]
        );
        assert_eq!(h.prices[&(1, Region::Tw)].0.len(), 1);
    }

    /// The names of the columns of the prices table, and those of its primary key.
    fn price_columns(conn: &Connection) -> (Vec<String>, Vec<String>) {
        let names = |sql: &str| {
            let mut stmt = conn.prepare(sql).unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<Vec<String>>>().unwrap()
        };
        (
            names("SELECT name FROM pragma_table_info('prices') ORDER BY cid"),
            names("SELECT name FROM pragma_table_info('prices') WHERE pk > 0 ORDER BY pk"),
        )
    }

    type PriceDbRow = (u32, String, i64, i64, i64, u8);

    fn price_rows(conn: &Connection) -> Vec<PriceDbRow> {
        let mut stmt = conn
            .prepare(
                "SELECT appid, region, at, final_cents, original_cents, discount_pct FROM prices
                 ORDER BY appid, region, at",
            )
            .unwrap();
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        });
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    fn in_region(region: Region, at: i64, final_cents: u64) -> Price {
        Price {
            region,
            original_cents: 1000,
            final_cents,
            discount_pct: 0,
            updated: Some(at),
        }
    }

    #[test]
    fn old_price_records_become_taiwan_ones_once() {
        let dir = TempDir::new("regions");
        let path = dir.0.join("history.sqlite");
        write_0_5_0(&path, &[("2026-12-01", 100)]);
        Connection::open(&path)
            .unwrap()
            .execute("INSERT INTO prices VALUES (2, 20, 500, 1000, 50)", [])
            .unwrap();
        let (mut h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(h.play(7).is_some());
        for appid in [1, 2] {
            assert_eq!(h.prices(appid, Region::Tw, 100).0.len(), 1);
            assert!(h.prices(appid, Region::Us, 100).0.is_empty());
        }
        h.record_prices([(1, in_region(Region::Us, 30, 999))], 30);
        h.close();
        let mut conn = Connection::open(&path).unwrap();
        let (columns, key) = price_columns(&conn);
        assert_eq!(
            columns,
            [
                "appid",
                "region",
                "at",
                "final_cents",
                "original_cents",
                "discount_pct"
            ]
        );
        assert_eq!(key, ["appid", "region", "at"]);
        let converted: Vec<PriceDbRow> = vec![
            (1, "TW".into(), 10, 1000, 1000, 0),
            (1, "US".into(), 30, 999, 1000, 0),
            (2, "TW".into(), 20, 500, 1000, 50),
        ];
        assert_eq!(price_rows(&conn), converted);
        // Written by this version: recognised, and not converted again.
        assert!(!add_price_regions(&mut conn).unwrap());
        drop(conn);
        let (h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(h.prices(1, Region::Us, 100).0.len(), 1);
        assert_eq!(h.prices(1, Region::Tw, 100).0.len(), 1);
        drop(h);
        assert_eq!(price_rows(&Connection::open(&path).unwrap()), converted);
    }

    /// Records of regions this version does not know (from a newer one) are kept and reported.
    #[test]
    fn records_of_unknown_regions_are_kept_and_reported() {
        let dir = TempDir::new("regions-unknown");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_prices([(1, in_region(Region::Tw, 30, 999))], 30);
        h.close();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO prices VALUES (1, 'FR', 30, 9, 10, 10), (1, 'FR', 40, 9, 10, 10),
                    (2, 'BR', 30, 9, 10, 10)",
            )
            .unwrap();
        let (mut h, problems) = with_lang(Lang::En, || open(&path));
        assert_eq!(
            problems,
            [
                "3 price records are from store regions that this version does not know (saved by a \
              newer version). They stay in the file, but are not shown or put in backups"
            ]
        );
        assert_eq!(h.prices(1, Region::Tw, 100).0.len(), 1);
        h.record_prices([(1, in_region(Region::Tw, 50, 900))], 50);
        h.close();
        let regions: Vec<String> = price_rows(&Connection::open(&path).unwrap())
            .into_iter()
            .map(|r| r.1)
            .collect();
        assert_eq!(regions, ["FR", "FR", "TW", "TW", "BR"]);
    }

    #[test]
    fn a_new_file_has_regions_from_the_start() {
        let dir = TempDir::new("regions-new");
        let path = dir.0.join("history.sqlite");
        let (mut h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        h.record_prices([(1, in_region(Region::Jp, 30, 999))], 30);
        h.close();
        let mut conn = Connection::open(&path).unwrap();
        assert_eq!(price_columns(&conn).1, ["appid", "region", "at"]);
        assert!(!add_price_regions(&mut conn).unwrap());
        assert_eq!(price_rows(&conn), [(1, "JP".into(), 30, 999, 1000, 0)]);
    }

    /// The records are irreplaceable: a conversion that fails part of the way leaves the old
    /// table as it was, and nothing is read or written.
    #[test]
    fn failed_conversion_leaves_the_old_table() {
        let dir = TempDir::new("regions-fail");
        let path = dir.0.join("history.sqlite");
        write_0_5_0(&path, &[("2026-12-01", 100)]);
        // Renaming checks the views: this one is broken once the old table is dropped, so the
        // conversion fails after copying the rows and dropping the old table.
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE VIEW cheapest AS SELECT MIN(final_cents) FROM prices")
            .unwrap();
        let (mut h, problems) = open(&path);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with("Could not prepare the price records for store regions")
                && problems[0].contains("cheapest"),
            "{problems:?}"
        );
        assert!(h.play(7).is_none() && h.prices.is_empty(), "nothing read");
        h.record_prices([(1, in_region(Region::Tw, 30, 999))], 30);
        h.close();
        let conn = Connection::open(&path).unwrap();
        let (columns, key) = price_columns(&conn);
        assert_eq!(
            columns,
            [
                "appid",
                "at",
                "final_cents",
                "original_cents",
                "discount_pct"
            ]
        );
        assert_eq!(key, ["appid", "at"]);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM prices WHERE at = 10", [], |r| {
                r.get(0)
            })
            .unwrap();
        let all: i64 = conn
            .query_row("SELECT COUNT(*) FROM prices", [], |r| r.get(0))
            .unwrap();
        assert_eq!((rows, all), (1, 1));
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'prices_by_region'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }

    /// A price in one region is never the lowest or a drop because of another region's records.
    #[test]
    fn regions_are_compared_only_with_themselves() {
        let mut h = History::default();
        for (at, cents) in [(1, 1000), (2, 100), (3, 1000)] {
            h.record_prices([(1, in_region(Region::Tw, at, cents))], at);
        }
        let us = in_region(Region::Us, 4, 50);
        h.record_prices([(1, us)], 4);
        let t = h.price_trend(1, &us).unwrap();
        assert!(!t.at_low && !t.dropped, "{t:?}");
        assert_eq!((t.region, t.low_cents, t.since), (Region::Us, 50, 4));
        let tw = h.price_trend(1, &in_region(Region::Tw, 3, 1000)).unwrap();
        assert_eq!((tw.region, tw.low_cents, tw.since), (Region::Tw, 100, 1));
        assert!(!tw.at_low && !tw.dropped);
        assert_eq!(h.price_trend(1, &in_region(Region::Jp, 4, 50)), None);
        // Back and forth: every region keeps its records.
        h.record_prices([(1, in_region(Region::Tw, 3, 1000))], 5);
        h.record_prices([(1, us)], 6);
        assert_eq!(h.prices(1, Region::Tw, 10).0.len(), 3);
        assert_eq!(h.prices(1, Region::Us, 10).0.len(), 1);
        assert!(h.prices(1, Region::Jp, 10).0.is_empty());
    }

    #[test]
    fn new_game_starts_from_the_other_source_if_known_there() {
        let mut l = PlayLog::default();
        // The owned list has had this game all along; now it is installed on this computer for the
        // first time.
        l.record(PlaySource::Owned, totals([(1, 840)]), day("2026-12-01"));
        l.record(PlaySource::Local, totals([(2, 5)]), day("2026-12-01"));
        l.record(PlaySource::Local, played(1, 900, TODAY), day(TODAY));
        assert_eq!(minutes(&l, 1, TODAY), Some(60));
        // On the same day it is first seen at 0, then played: the time still counts for today.
        l.record(PlaySource::Local, totals([(3, 0)]), day(TODAY));
        l.record(PlaySource::Local, played(3, 45, TODAY), day(TODAY));
        assert_eq!(minutes(&l, 3, TODAY), Some(45));
        let bars = l.stats(Period::Days30, day(TODAY)).bars;
        assert_eq!((bars[29].first, bars[29].gain.minutes), (day(TODAY), 105));
    }

    #[test]
    fn new_game_baseline_boundaries() {
        let local = |l: &PlayLog, appid| l.series[&(appid, PlaySource::Local)][0];
        let mut l = PlayLog::default();
        let before = day("2026-12-01");
        l.record(PlaySource::Owned, totals([(1, 840)]), before);
        l.record(PlaySource::Local, totals([(9, 5)]), before);
        // The other source was read today too: it counts from the time before today.
        l.record(PlaySource::Owned, totals([(1, 900)]), day(TODAY));
        l.record(PlaySource::Local, played(1, 900, TODAY), day(TODAY));
        assert_eq!(local(&l, 1), (before, 840));
        // Only one played on the first day of the last 30 days counts as a newly added game.
        l.record(PlaySource::Local, played(2, 50, "2026-11-17"), day(TODAY));
        assert_eq!(local(&l, 2), (before, 0));
        l.record(PlaySource::Local, played(3, 50, "2026-11-16"), day(TODAY));
        assert_eq!(local(&l, 3), (before, 50));
    }

    #[test]
    fn earlier_flag_needs_playtime_and_loses_ties() {
        // Read after a long gap, but the time got smaller: with nothing added there is no "may
        // include earlier".
        let l = log(
            PlaySource::Local,
            &[("2026-10-01", 100), ("2026-12-10", 90)],
        );
        assert_eq!(l.recent(1, day(TODAY)), Some(Recent::default()));
        // When the two sources have the same, the one sure to be within 30 days is used.
        for (sure, gap) in [
            (PlaySource::Local, PlaySource::Owned),
            (PlaySource::Owned, PlaySource::Local),
        ] {
            let mut l = log(gap, &[("2026-10-01", 100), ("2026-12-10", 160)]);
            assert!(l.recent(1, day(TODAY)).unwrap().earlier);
            l.record(sure, totals([(1, 100)]), day("2026-12-01"));
            l.record(sure, totals([(1, 160)]), day("2026-12-02"));
            let recent = Recent {
                minutes: 60,
                earlier: false,
            };
            assert_eq!(l.recent(1, day(TODAY)), Some(recent));
        }
    }

    #[test]
    fn new_game_in_file_from_0_5_0_is_remembered_after_restart() {
        let dir = TempDir::new("new-game");
        let path = dir.0.join("history.sqlite");
        write_0_5_0(&path, &[("2026-12-01", 100)]);
        let (mut h, _) = open(&path);
        let today = day("2026-12-10");
        h.record_play(7, PlaySource::Local, played(2, 600, "2026-12-09"), today);
        h.record_play(7, PlaySource::Local, played(3, 600, "2026-10-01"), today);
        h.close();
        let (mut h, _) = open(&path);
        // The game played before is played again: only the added time counts.
        h.record_play(7, PlaySource::Local, played(3, 630, TODAY), day(TODAY));
        let log = h.play(7).unwrap();
        let recent = [1, 2, 3].map(|id| minutes(log, id, TODAY));
        assert_eq!(recent, [Some(0), Some(600), Some(30)]);
        assert_eq!(log.since(), Some(day("2026-12-01")));
    }

    #[test]
    fn stats_cover_thirty_days_and_sort_games() {
        let mut l = PlayLog::default();
        l.record(
            PlaySource::Local,
            totals([(1, 0), (2, 0), (3, 0)]),
            day("2026-11-01"),
        );
        l.record(
            PlaySource::Local,
            totals([(1, 30), (2, 60)]),
            day("2026-12-01"),
        );
        l.record(PlaySource::Local, totals([(1, 35)]), day(TODAY));
        let PlayStats { unit, bars, games } = l.stats(Period::Days30, day(TODAY));
        assert_eq!((unit, bars.len()), (Unit::Day, 30));
        assert!(bars.iter().all(|b| b.first == b.last));
        assert_eq!(
            (bars[0].first, bars[29].first),
            (day("2026-11-17"), day(TODAY))
        );
        assert_eq!(bars[29].gain.minutes, 5);
        let first = bars.iter().find(|b| b.first == day("2026-12-01")).unwrap();
        assert_eq!(first.gain.minutes, 90);
        let games: Vec<_> = games.iter().map(|g| (g.0, g.1.minutes)).collect();
        assert_eq!(games, [(2, 60), (1, 35)], "games not played are not listed");
    }

    /// (first day, last day, minutes) of the bars, skipping those without play.
    fn played_bars(bars: &[Bar]) -> Vec<(String, String, u32)> {
        bars.iter()
            .filter(|b| b.gain.minutes > 0)
            .map(|b| (b.first.to_string(), b.last.to_string(), b.gain.minutes))
            .collect()
    }

    #[test]
    fn longer_periods_group_by_week_and_month_across_years() {
        // Recording started on 2026-10-01, and the program was not opened on many days in between.
        let l = log(
            PlaySource::Local,
            &[
                ("2026-10-01", 100),
                ("2026-12-27", 130),
                ("2026-12-28", 140),
                ("2027-01-03", 160),
                ("2027-01-04", 200),
                ("2027-02-10", 260),
                ("2027-11-30", 400),
            ],
        );
        let row = |first: &str, last: &str, minutes| (first.into(), last.into(), minutes);

        let today = day("2027-02-10");
        let s = l.stats(Period::Days90, today);
        assert_eq!(s.unit, Unit::Week);
        assert_eq!(
            (s.bars[0].first, s.bars[0].last),
            (day("2026-11-13"), day("2026-11-15")),
            "the first week is shorter than seven days"
        );
        assert_eq!(s.bars.len(), 14);
        assert_eq!(
            played_bars(&s.bars),
            [
                row("2026-12-21", "2026-12-27", 30),
                row("2026-12-28", "2027-01-03", 30),
                row("2027-01-04", "2027-01-10", 40),
                row("2027-02-08", "2027-02-10", 60),
            ]
        );
        assert_eq!(s.games[0].1.minutes, 160);
        assert!(
            s.games[0].1.earlier,
            "the day before the period was not read"
        );

        let today = day("2027-12-16");
        let s = l.stats(Period::Year, today);
        assert_eq!(s.unit, Unit::Month);
        assert_eq!((s.bars[0].first, s.bars.len()), (day("2026-12-17"), 13));
        assert_eq!(
            played_bars(&s.bars),
            [
                row("2026-12-17", "2026-12-31", 40),
                row("2027-01-01", "2027-01-31", 60),
                row("2027-02-01", "2027-02-28", 60),
                row("2027-11-01", "2027-11-30", 140),
            ]
        );
        assert!(s.bars[0].gain.earlier && !s.bars[1].gain.earlier);

        let s = l.stats(Period::All, today);
        assert_eq!((s.bars[0].first, s.bars.len()), (day("2026-10-01"), 15));
        assert_eq!(
            s.games[0].1,
            Recent {
                minutes: 300,
                earlier: false
            }
        );
        for b in s.bars.windows(2) {
            assert_eq!(
                b[0].last.succ_opt(),
                Some(b[1].first),
                "no gaps and no overlaps"
            );
        }
        assert_eq!(s.bars.last().unwrap().last, today);
    }

    #[test]
    fn periods_start_no_earlier_than_the_first_record() {
        let l = log(
            PlaySource::Local,
            &[("2026-12-10", 100), ("2026-12-16", 160)],
        );
        for period in [Period::Days90, Period::Year, Period::All] {
            let s = l.stats(period, day(TODAY));
            assert_eq!((s.unit, s.bars.len()), (Unit::Day, 7), "{period:?}");
            assert_eq!(
                s.games[0].1,
                Recent {
                    minutes: 60,
                    earlier: false
                }
            );
        }
        assert_eq!(l.stats(Period::Days30, day(TODAY)).bars.len(), 30);
        // The clock was once ahead: recording started later than today.
        let l = log(PlaySource::Local, &[("2027-12-16", 100)]);
        assert_eq!(l.stats(Period::All, day(TODAY)).bars.len(), 1);
    }

    fn calendar(l: &PlayLog, year: u16, today: &str) -> PlayStats {
        l.stats(Period::Calendar(year), day(today))
    }

    fn sum(stats: &PlayStats) -> Recent {
        Recent::sum(stats.games.iter().map(|g| g.1))
    }

    fn sure(minutes: u32) -> Recent {
        Recent {
            minutes,
            earlier: false,
        }
    }

    #[test]
    fn a_calendar_year_has_its_own_days_whenever_it_is_asked_for() {
        let l = log(
            PlaySource::Local,
            &[
                ("2026-12-30", 100),
                ("2026-12-31", 130),
                ("2027-01-01", 170),
                ("2027-12-31", 200),
                ("2028-01-01", 260),
                ("2028-02-29", 300),
                ("2028-12-31", 350),
            ],
        );
        let row = |first: &str, last: &str, minutes| (first.into(), last.into(), minutes);
        for today in ["2027-12-31", "2028-01-01", "2028-12-31", "2031-06-01"] {
            let s = calendar(&l, 2027, today);
            assert_eq!((s.unit, s.bars.len()), (Unit::Month, 12), "{today}");
            assert_eq!(
                played_bars(&s.bars),
                [
                    row("2027-01-01", "2027-01-31", 40),
                    row("2027-12-01", "2027-12-31", 30),
                ]
            );
            assert_eq!(s.games, [(1, sure(70))], "{today}");
            // Recording began in this year: its bars begin on that day.
            let s = calendar(&l, 2026, today);
            assert_eq!((s.unit, s.bars.len()), (Unit::Month, 1));
            assert_eq!(played_bars(&s.bars), [row("2026-12-30", "2026-12-31", 30)]);
            assert_eq!(sum(&s), sure(30));
        }
        let leap = calendar(&l, 2028, "2028-12-31").bars;
        assert_eq!(
            played_bars(&leap),
            [
                row("2028-01-01", "2028-01-31", 60),
                row("2028-02-01", "2028-02-29", 40),
                row("2028-12-01", "2028-12-31", 50),
            ]
        );
        // The current year ends today.
        let s = calendar(&l, 2028, "2028-01-05");
        assert_eq!((s.unit, s.bars.len()), (Unit::Month, 1));
        assert_eq!(s.bars[0].last, day("2028-01-05"));
        assert_eq!(sum(&s), sure(60));
    }

    #[test]
    fn a_year_without_records_is_empty() {
        let l = log(
            PlaySource::Local,
            &[("2026-12-30", 100), ("2027-01-02", 130)],
        );
        for year in [0, 1999, 2025, 2028, u16::MAX] {
            let s = calendar(&l, year, "2027-06-01");
            assert_eq!((s.bars.len(), s.games.len()), (0, 0), "{year}");
            let period = Period::Calendar(year);
            assert_eq!(l.year(period, &s, day("2027-06-01")), None, "{year}");
        }
        // Nor does the current year tell anything before the first record.
        let (l, period) = (PlayLog::default(), Period::Calendar(2027));
        let s = l.stats(period, day("2027-06-01"));
        assert_eq!(l.year(period, &s, day("2027-06-01")), None);
    }

    #[test]
    fn time_read_after_a_gap_over_new_year_is_marked_in_the_new_one() {
        let l = log(
            PlaySource::Local,
            &[("2026-12-20", 100), ("2027-01-05", 160)],
        );
        let s = calendar(&l, 2027, "2027-06-01");
        assert!(sum(&s).earlier && s.bars[0].gain.earlier);
        assert_eq!(sum(&s).minutes, 60);
        assert_eq!(calendar(&l, 2026, "2027-06-01").games, []);
        assert_eq!(l.years(day("2027-06-01")), [2027]);
    }

    #[test]
    fn a_calendar_year_counts_what_another_computer_read() {
        let dir = TempDir::new("year-elsewhere");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        for (d, minutes) in [("2026-12-31", 100), ("2027-03-01", 160)] {
            h.record_play(7, PlaySource::Local, totals([(1, minutes)]), day(d));
        }
        h.merge(from_computer(
            "b",
            2,
            &[("2026-12-31", 0), ("2027-02-01", 90), ("2028-01-01", 120)],
        ))
        .unwrap();
        let log = h.play(7).unwrap();
        let today = day("2028-06-01");
        let s = log.stats(Period::Calendar(2027), today);
        assert_eq!(s.games, [(2, sure(90)), (1, sure(60))]);
        let year = log.year(Period::Calendar(2027), &s, today).unwrap();
        assert_eq!((year.played, year.first_time), (2, Some(1)));
        assert_eq!(log.years(today), [2027, 2028]);
    }

    /// Games: 1 is new in 2027, 2 was played before the records, 3 is new in 2028, 4 is never
    /// played.
    #[test]
    fn a_calendar_year_tells_new_games_and_the_year_before() {
        let mut l = PlayLog::default();
        for (d, minutes) in [
            ("2026-12-31", [0, 500, 0, 0]),
            ("2027-05-01", [60, 500, 0, 0]),
            ("2027-12-31", [70, 530, 0, 0]),
            ("2028-01-01", [80, 530, 20, 0]),
        ] {
            let totals = totals([1, 2, 3, 4].map(|id| (id, minutes[id as usize - 1])));
            l.record(PlaySource::Local, totals, day(d));
        }
        let today = day("2028-06-01");
        let year = |l: &PlayLog, year| {
            let period = Period::Calendar(year);
            l.year(period, &l.stats(period, today), today)
        };
        let told = |played, first_time, before: Option<u32>| {
            Some(YearPlay {
                played,
                first_time,
                before: before.map(sure),
            })
        };
        // Recording began on the last day of 2026, so 2027 is whole and 2026 is not.
        assert_eq!(year(&l, 2026), told(0, None, None));
        assert_eq!(year(&l, 2027), told(2, Some(1), None));
        assert_eq!(year(&l, 2028), told(2, Some(1), Some(100)));
        let all = l.stats(Period::All, today);
        assert_eq!(l.year(Period::All, &all, today), None);
        // The owned list is read for the first time in 2028. What it says of game 1 came after its
        // first play in 2027, and tells nothing of that year.
        l.record(PlaySource::Owned, totals([(1, 900)]), day("2028-02-01"));
        assert_eq!(year(&l, 2027), told(2, Some(1), None));

        // On 1 January a part of the day may have passed before the first reading.
        let mut l = log(PlaySource::Local, &[("2027-01-01", 0), ("2027-02-01", 30)]);
        assert_eq!(year(&l, 2027), told(1, None, None));
        assert_eq!(year(&l, 2028), told(0, Some(0), None));
        // Another source knew the game as played.
        let mut other = log(PlaySource::Owned, &[("2026-12-01", 300)]);
        other.record(PlaySource::Local, totals([(1, 0)]), day("2026-12-01"));
        other.record(PlaySource::Local, totals([(1, 40)]), day("2027-02-01"));
        assert_eq!(year(&other, 2027), told(1, Some(0), None));
        // Only the time after 1 January is new: the game was first played the day before.
        l = log(
            PlaySource::Local,
            &[("2026-12-30", 0), ("2026-12-31", 10), ("2027-02-01", 30)],
        );
        assert_eq!(year(&l, 2027), told(1, Some(0), None));
    }

    /// How many games were first played in a year, seen from the end of 2028.
    fn first_time(l: &PlayLog, year: u16) -> Option<usize> {
        let (period, today) = (Period::Calendar(year), day("2028-12-31"));
        l.year(period, &l.stats(period, today), today)
            .unwrap()
            .first_time
    }

    /// Reads game 2, which was played long ago, from these sources on each of these days.
    fn read_old_game(l: &mut PlayLog, sources: &[PlaySource], days: &[&str]) {
        for d in days {
            for source in sources {
                l.record(*source, totals([(2, 500)]), day(d));
            }
        }
    }

    /// The later source begins with the time that the other one saw being added.
    #[test]
    fn a_new_game_stays_new_when_another_source_lists_it_later() {
        let days = ["2026-12-01", "2027-03-09", "2027-03-10"];
        let game = || played(1, 60, "2027-03-10");
        let start = |sources: &[PlaySource]| {
            let mut l = PlayLog::default();
            read_old_game(&mut l, sources, &days);
            l.record(PlaySource::Local, game(), day("2027-03-10"));
            assert_eq!(first_time(&l, 2027), Some(1), "only the local file has it");
            l
        };
        // The app is started again the next day.
        let mut l = start(&PlaySource::ALL);
        l.record(PlaySource::Owned, game(), day("2027-03-11"));
        assert_eq!(first_time(&l, 2027), Some(1), "the next day");
        // The API key is entered months later.
        let mut l = start(&[PlaySource::Local]);
        l.record(PlaySource::Owned, game(), day("2027-08-01"));
        assert_eq!(first_time(&l, 2027), Some(1), "a key in August");
        // First played on another computer, then installed here.
        let mut l = PlayLog::default();
        read_old_game(&mut l, &PlaySource::ALL, &days[..2]);
        l.record(PlaySource::Owned, game(), day("2027-03-10"));
        let more = played(1, 90, "2027-03-12");
        l.record(PlaySource::Local, more, day("2027-03-12"));
        assert_eq!(first_time(&l, 2027), Some(1), "installed here");
    }

    /// The time a later source begins with is recorded on the day it was read before, which can be
    /// in the year before. The game was not played then.
    #[test]
    fn a_new_game_of_january_stays_new_when_the_other_source_was_last_read_in_december() {
        let mut l = PlayLog::default();
        read_old_game(&mut l, &PlaySource::ALL, &["2026-12-01", "2027-12-30"]);
        let game = || played(1, 60, "2028-01-02");
        l.record(PlaySource::Local, game(), day("2028-01-02"));
        l.record(PlaySource::Owned, game(), day("2028-01-05"));
        assert_eq!(l.series[&(1, PlaySource::Owned)], [(day("2027-12-30"), 60)]);
        assert_eq!(first_time(&l, 2028), Some(1));
        // Played in December already.
        let mut l = PlayLog::default();
        read_old_game(&mut l, &PlaySource::ALL, &["2026-12-01", "2027-12-30"]);
        let december = played(1, 10, "2027-12-31");
        l.record(PlaySource::Local, december, day("2027-12-31"));
        l.record(PlaySource::Local, game(), day("2028-01-02"));
        l.record(PlaySource::Owned, game(), day("2028-01-05"));
        // The owned list's time was read in 2028, when the local file had seen all of it.
        assert_eq!(first_time(&l, 2027), Some(1));
        assert_eq!(first_time(&l, 2028), Some(0));
    }

    /// More time than another source had seen by then may be from any year.
    #[test]
    fn a_source_that_begins_with_more_time_leaves_a_new_game_open() {
        let start = |minutes| {
            let mut l = PlayLog::default();
            read_old_game(&mut l, &[PlaySource::Local], &["2026-12-01", "2027-03-09"]);
            l.record(
                PlaySource::Local,
                played(1, minutes, "2027-03-10"),
                day("2027-03-10"),
            );
            l
        };
        for (minutes, new) in [(299, 0), (300, 1)] {
            let mut l = start(minutes);
            l.record(PlaySource::Owned, totals([(1, 300)]), day("2027-08-01"));
            assert_eq!(first_time(&l, 2027), Some(new), "{minutes}");
        }
        // What is played here later does not make up for it, whether or not the list is read again.
        let mut l = start(40);
        l.record(PlaySource::Owned, totals([(1, 300)]), day("2027-08-01"));
        l.record(PlaySource::Local, totals([(1, 350)]), day("2027-09-01"));
        assert_eq!(first_time(&l, 2027), Some(0));
        l.record(PlaySource::Owned, totals([(1, 610)]), day("2027-10-01"));
        assert_eq!(first_time(&l, 2027), Some(0));
    }

    #[test]
    fn the_years_are_those_with_play_time() {
        let l = log(
            PlaySource::Local,
            &[
                ("2026-05-01", 100),
                ("2027-12-31", 130),
                ("2029-01-01", 170),
            ],
        );
        assert_eq!(l.years(day("2028-12-31")), [2027]);
        assert_eq!(l.years(day("2030-01-01")), [2027, 2029]);
        assert!(PlayLog::default().years(day(TODAY)).is_empty());
    }

    #[test]
    fn source_is_chosen_for_each_period() {
        let mut l = log(
            PlaySource::Local,
            &[("2026-08-01", 0), ("2026-09-01", 500), ("2026-12-10", 520)],
        );
        for (d, minutes) in [("2026-08-01", 1000), ("2026-12-12", 1090)] {
            l.record(PlaySource::Owned, totals([(1, minutes)]), day(d));
        }
        let total = |period| {
            let game = l.game(1, period, day(TODAY)).unwrap();
            let sum = Recent::sum(game.bars.iter().map(|b| b.gain));
            assert_eq!(sum, game.total, "{period:?}");
            assert_eq!(l.stats(period, day(TODAY)).games, [(1, game.total)]);
            game.total.minutes
        };
        assert_eq!(total(Period::Days30), 90, "the owned list added more");
        assert_eq!(total(Period::All), 520, "this computer added more");
        assert!(l.game(2, Period::All, day(TODAY)).is_none());
    }

    #[test]
    fn game_leaves_out_other_games() {
        let mut l = PlayLog::default();
        l.record(
            PlaySource::Local,
            totals([(1, 0), (2, 0)]),
            day("2026-12-01"),
        );
        l.record(PlaySource::Local, totals([(1, 30), (2, 60)]), day(TODAY));
        let game = l.game(1, Period::Year, day(TODAY)).unwrap();
        assert_eq!(game.total.minutes, 30);
        assert_eq!(game.bars.last().unwrap().gain.minutes, 30);
    }

    #[test]
    fn unit_follows_the_length() {
        let units = [31, 32, 183, 184, 1827, 1828].map(Unit::for_days);
        let (week, month) = (Unit::Week, Unit::Month);
        assert_eq!(units, [Unit::Day, week, week, month, month, Unit::Year]);
        // Days include both ends: 11-16 to 12-16 is 31 days, and one more day switches to weeks.
        let unit = |start| empty_bars(Period::All, day(start), day(TODAY)).0;
        assert_eq!(unit("2026-11-16"), Unit::Day);
        assert_eq!(unit("2026-11-15"), Unit::Week);
        // 2028 is a leap year.
        assert_eq!(Unit::Month.last_day(day("2028-02-01")), day("2028-02-29"));
        assert_eq!(Unit::Month.last_day(day("2026-12-31")), day("2026-12-31"));
        for on in ["2028-01-01", "2028-12-31"] {
            assert_eq!(Unit::Year.last_day(day(on)), day("2028-12-31"));
        }
    }

    #[test]
    fn prices_split_off_the_future() {
        const YEAR: i64 = 365 * 86_400;
        let mut h = History::default();
        for (at, cents) in [(1, 268), (YEAR, 80), (2, 100)] {
            h.record_prices([(1, price(at, cents))], at);
        }
        let cents = |p: &[PricePoint]| p.iter().map(|p| p.final_cents).collect::<Vec<_>>();
        let (past, future) = h.prices(1, Region::Tw, 2);
        assert_eq!((cents(past), cents(future)), (vec![268, 100], vec![80]));
        assert_eq!(h.prices(1, Region::Tw, YEAR).0.len(), 3);
        assert!(h.prices(2, Region::Tw, 2).0.is_empty());
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("scs-history-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open(path: &Path) -> (History, Vec<String>) {
        History::open(path, 5, Arc::new(|| {}))
    }

    /// How many files a folder has, without the two a reader may leave.
    fn files_without_leftovers(dir: &Path) -> usize {
        let files = std::fs::read_dir(dir).unwrap();
        files
            .filter(|f| !userdb::is_leftover(&f.as_ref().unwrap().path()))
            .count()
    }

    /// A reader gets every record, keeps new ones in memory only, and leaves the file and the
    /// folder as they were; a missing file stays missing, and a damaged one stays where it is.
    #[test]
    fn read_only_reads_all_and_writes_nothing() {
        let dir = TempDir::new("read-only");
        let path = dir.0.join("history.sqlite");
        let (none, problems) = History::open_read_only(&path);
        assert!(none.play.is_empty() && problems.is_empty() && !path.exists());
        assert_eq!(
            none.export(),
            Ok(HistoryRows::default()),
            "nothing is kept yet"
        );
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day("2026-12-01"));
        h.record_prices([(1, in_region(Region::Tw, 30, 999))], 30);
        let exported = h.export().unwrap();
        h.close();
        Connection::open(&path)
            .unwrap()
            .execute_batch("INSERT INTO prices VALUES (2, 'FR', 30, 9, 10, 10)")
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let (mut h, problems) = with_lang(Lang::En, || History::open_read_only(&path));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with("1 price record is "),
            "{problems:?}"
        );
        assert_eq!(
            minutes(h.play(7).unwrap(), 1, "2026-12-01"),
            Some(0),
            "the base"
        );
        assert_eq!(h.prices(1, Region::Tw, 40).0.len(), 1);
        h.record_play(7, PlaySource::Local, totals([(1, 70)]), day(TODAY));
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(60), "in memory");
        assert_eq!(
            h.export(),
            Ok(exported),
            "a backup has what the file has, as the app's"
        );
        h.close();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let files = || files_without_leftovers(&dir.0);
        assert_eq!(files(), 2, "the records and the id");

        std::fs::write(&path, b"not a database, just text that is long enough").unwrap();
        let (h, problems) = History::open_read_only(&path);
        assert!(h.play.is_empty() && problems.len() == 1, "{problems:?}");
        assert!(h.export().is_err(), "no backup without the records");
        assert_eq!(files(), 2, "no backup");
    }

    /// A file from before there were store regions (and reads) cannot be converted by a reader:
    /// the play records are read all the same, and the prices are left out with a message that
    /// the app has to be opened once. The file stays as it was.
    #[test]
    fn read_only_reads_play_records_of_a_file_that_needs_converting() {
        let dir = TempDir::new("read-only-old");
        let path = dir.0.join("history.sqlite");
        write_0_5_0(&path, &[("2026-12-01", 100), ("2026-12-02", 130)]);
        let before = std::fs::read(&path).unwrap();
        let (h, problems) = with_lang(Lang::En, || History::open_read_only(&path));
        assert_eq!(
            problems,
            [
                "The price records are still in an older format, so they are not shown. Open the \
              app once to update the data"
            ]
        );
        assert_eq!(minutes(h.play(7).unwrap(), 1, "2026-12-02"), Some(30));
        assert!(h.prices.is_empty());
        let refused = with_lang(Lang::En, || h.export()).unwrap_err();
        assert!(
            refused.starts_with("The price records are still"),
            "{refused}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    /// Another computer's records of game appid, as a backup has them; each day was also read.
    fn from_computer(id: &str, appid: u32, records: &[(&str, u32)]) -> HistoryRows {
        let computer = Some(id.to_string());
        let (account, source) = (7, PlaySource::Local);
        let mut rows = HistoryRows::default();
        for (d, minutes) in records {
            rows.playtime.push(PlayRow {
                account,
                appid,
                source,
                day: day(d),
                minutes: *minutes,
                computer: computer.clone(),
            });
            rows.reads.push(ReadRow {
                account,
                source,
                day: day(d),
                computer: computer.clone(),
            });
        }
        rows
    }

    /// The rows of the tables that were there before computers had ids.
    fn rows_of_1_2_0(path: &Path) -> Vec<String> {
        let conn = Connection::open(path).unwrap();
        let mut out = Vec::new();
        for table in ["playtime", "reads", "prices"] {
            let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(r) = rows.next().unwrap() {
                let row: Vec<rusqlite::types::Value> =
                    (0..columns).map(|i| r.get(i).unwrap()).collect();
                out.push(format!("{table} {row:?}"));
            }
        }
        out
    }

    /// A file as version 1.2.0 leaves it: game 1 of account 7, read twice.
    fn write_1_2_0(path: &Path) {
        let (mut h, _) = open(path);
        for (d, minutes) in [("2026-12-01", 100), ("2026-12-10", 160)] {
            h.record_play(7, PlaySource::Local, totals([(1, minutes)]), day(d));
        }
        h.record_prices([(1, price(10, 1000))], 10);
        h.close();
        Connection::open(path)
            .unwrap()
            .execute_batch(
                "DROP TABLE computer; DROP TABLE playtime_elsewhere; DROP TABLE reads_elsewhere",
            )
            .unwrap();
        std::fs::remove_file(path.with_file_name("computer-id")).unwrap();
    }

    /// The rows from before there were ids are this computer's and stay as they are; the next
    /// record goes on from them. The id is given once.
    #[test]
    fn an_older_file_gets_an_id_and_keeps_its_rows() {
        let dir = TempDir::new("id-old-file");
        let path = dir.0.join("history.sqlite");
        write_1_2_0(&path);
        let before = rows_of_1_2_0(&path);
        assert_eq!(before.len(), 5);
        let (mut h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        let id = h.export().unwrap().playtime[0].computer.clone().unwrap();
        assert_eq!(id.len(), 32);
        h.close();
        assert_eq!(rows_of_1_2_0(&path), before);
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 190)]), day(TODAY));
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(90));
        let rows = h.export().unwrap();
        assert!(
            rows.playtime
                .iter()
                .all(|r| r.computer.as_ref() == Some(&id))
        );
        assert!(rows.reads.iter().all(|r| r.computer.as_ref() == Some(&id)));
        assert_eq!((rows.playtime.len(), rows.reads.len()), (3, 3));
    }

    /// What version 1.2.0 writes to a file of this version: its tables have the form it knows, and
    /// it does not touch the others.
    #[test]
    fn records_1_2_0_adds_go_on_in_this_version() {
        let dir = TempDir::new("id-downgrade");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 100)]), day("2026-12-01"));
        h.merge(from_computer(
            "b",
            1,
            &[("2026-12-02", 7), ("2026-12-03", 9)],
        ))
        .unwrap();
        h.close();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO playtime (accountid, appid, source, day, minutes)
                     VALUES (7, 1, 'local', '2026-12-10', 160)
                     ON CONFLICT DO UPDATE SET minutes = excluded.minutes;
                 INSERT OR IGNORE INTO reads (accountid, source, day)
                     VALUES (7, 'local', '2026-12-10')",
            )
            .unwrap();
        let (h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(62));
    }

    #[test]
    fn the_id_outlives_the_records_and_the_records_decide() {
        let dir = TempDir::new("id-file");
        let path = dir.0.join("history.sqlite");
        let file = dir.0.join("computer-id");
        let id = || {
            let (mut h, problems) = open(&path);
            assert!(problems.is_empty(), "{problems:?}");
            h.close();
            read_id(&Connection::open(&path).unwrap()).unwrap().unwrap()
        };
        let first = id();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), first);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(id(), first, "a new file of records");
        // Half written, or changed by hand.
        for bad in [&first[1..], "", "G0dbbe4e1880ed1d719b8b16877be8f6"] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(id(), first);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), first);
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&file, "G0dbbe4e1880ed1d719b8b16877be8f6").unwrap();
        let second = id();
        assert!(second != first && !second.starts_with('G'), "{second}");
    }

    /// Steam may give two computers one total: a minute both saw counts once, on the day it was
    /// first seen, which can be before the period.
    #[test]
    fn a_total_two_computers_share_counts_once() {
        let dir = TempDir::new("shared-total");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        let mut read = |d, minutes| {
            h.record_play(7, PlaySource::Local, totals([(1, minutes)]), day(d));
        };
        read("2026-11-01", 100);
        read("2026-12-10", 160);
        read("2026-12-14", 200);
        h.merge(from_computer(
            "b",
            1,
            &[
                ("2026-11-01", 90),
                ("2026-11-10", 120),
                ("2026-12-05", 130),
                ("2026-12-12", 170),
            ],
        ))
        .unwrap();
        let log = h.play(7).unwrap();
        let PlayStats { bars, games, .. } = log.stats(Period::Days30, day(TODAY));
        let row = |d: &str, minutes| (d.to_string(), d.to_string(), minutes);
        assert_eq!(
            played_bars(&bars),
            [
                row("2026-12-05", 10),
                row("2026-12-10", 30),
                row("2026-12-12", 10),
                row("2026-12-14", 30),
            ]
        );
        assert_eq!(games[0].1.minutes, 80);
        assert_eq!(minutes(log, 1, TODAY), Some(80));
    }

    /// This computer was not read for long, so its time may be from before the period; the other
    /// one saw all of it inside, which leaves no doubt.
    #[test]
    fn time_another_computer_is_sure_of_is_not_doubted() {
        let dir = TempDir::new("shared-sure");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        for (d, minutes) in [("2026-10-01", 100), ("2026-12-10", 160)] {
            h.record_play(7, PlaySource::Local, totals([(1, minutes)]), day(d));
        }
        assert!(h.play(7).unwrap().recent(1, day(TODAY)).unwrap().earlier);
        h.merge(from_computer(
            "b",
            1,
            &[("2026-12-01", 100), ("2026-12-05", 160)],
        ))
        .unwrap();
        let sure = Recent {
            minutes: 60,
            earlier: false,
        };
        assert_eq!(h.play(7).unwrap().recent(1, day(TODAY)), Some(sure));
    }

    /// This computer read the total just before the last play. What it is sure of stays sure when
    /// its records are all in those of another one, but it vouches only for time that it saw itself,
    /// of the same total, and adds no minutes.
    #[test]
    fn a_copy_vouches_for_the_time_it_saw() {
        type Records = &'static [(&'static str, u32)];
        let recent = |minutes, earlier| Recent { minutes, earlier };
        let read_before: Records = &[
            ("2026-11-10", 100),
            ("2026-12-09", 100),
            ("2026-12-10", 160),
        ];
        let cases: [(&str, Records, Records, Recent); 5] = [
            (
                "equal records",
                read_before,
                &[("2026-11-10", 100), ("2026-12-10", 160)],
                recent(60, false),
            ),
            (
                "one more there",
                read_before,
                &[
                    ("2026-11-10", 100),
                    ("2026-12-10", 160),
                    ("2026-12-12", 160),
                ],
                recent(60, false),
            ),
            (
                "not read here on the day it was first seen there",
                &[
                    ("2026-11-10", 100),
                    ("2026-12-09", 100),
                    ("2026-12-12", 200),
                ],
                &[
                    ("2026-11-10", 100),
                    ("2026-12-10", 160),
                    ("2026-12-12", 200),
                ],
                recent(100, true),
            ),
            (
                "another total",
                &[
                    ("2026-11-10", 500),
                    ("2026-12-09", 500),
                    ("2026-12-10", 560),
                ],
                &[("2026-11-10", 100), ("2026-12-10", 160)],
                recent(120, true),
            ),
            (
                "getting back to the total from before a reset",
                &[("2026-11-20", 50), ("2026-12-10", 60)],
                &[("2026-11-10", 100), ("2026-11-20", 50), ("2026-12-10", 60)],
                recent(0, false),
            ),
        ];
        for (i, (what, here, there, want)) in cases.into_iter().enumerate() {
            // A folder each: the writer of the case before may still have its file open.
            let dir = TempDir::new(&format!("vouches-{i}"));
            let (mut h, _) = open(&dir.0.join("history.sqlite"));
            for (d, minutes) in here {
                h.record_play(7, PlaySource::Local, totals([(1, *minutes)]), day(d));
            }
            h.merge(from_computer("b", 1, there)).unwrap();
            let got = h.play(7).unwrap().recent(1, day(TODAY));
            assert_eq!(got, Some(want), "{what}");
        }
    }

    /// An older copy of another computer's records can fit this computer's total by chance: it
    /// belongs to the records it was copied from, whichever comes first.
    #[test]
    fn an_older_copy_of_another_computer_adds_nothing() {
        let old = [("2026-11-20", 10), ("2026-12-02", 130)];
        let all = [("2026-11-20", 10), ("2026-12-02", 130), ("2026-12-14", 200)];
        // One id sorts before the copy's name and one after it.
        for id in ["0a", "c0"] {
            for copy_first in [false, true] {
                let dir = TempDir::new("older-copy");
                let (mut h, _) = open(&dir.0.join("history.sqlite"));
                for (d, m) in [
                    ("2026-12-01", 100),
                    ("2026-12-05", 160),
                    ("2026-12-12", 300),
                ] {
                    h.record_play(7, PlaySource::Local, totals([(1, m)]), day(d));
                }
                let copy = from_computer("backup-1", 1, &old);
                if copy_first {
                    h.merge(copy.clone()).unwrap();
                }
                h.merge(from_computer(id, 1, &all)).unwrap();
                if !copy_first {
                    assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(390));
                    h.merge(copy).unwrap();
                }
                let now = minutes(h.play(7).unwrap(), 1, TODAY);
                assert_eq!(now, Some(390), "{id}, copy first: {copy_first}");
            }
        }
    }

    /// The total of the other computer went down after the end of the copy, so the copy fits
    /// records that the full ones do not fit.
    #[test]
    fn a_copy_from_before_a_reset_adds_nothing() {
        let dir = TempDir::new("copy-before-reset");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        for (d, m) in [("2026-11-30", 27), ("2026-12-06", 83)] {
            h.record_play(7, PlaySource::Local, totals([(1, m)]), day(d));
        }
        let all = [("2026-11-19", 6), ("2026-11-21", 84), ("2026-11-28", 20)];
        h.merge(from_computer("b", 1, &all)).unwrap();
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(78));
        h.merge(from_computer("backup-1", 1, &all[..2])).unwrap();
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(78));
    }

    /// Whether it comes before or after the other one. Of equal ones the first is kept.
    #[test]
    fn a_series_that_is_part_of_another_is_left_out() {
        let series = |records: &[(&str, u32)]| -> Series {
            records.iter().map(|(d, m)| (day(d), *m)).collect()
        };
        let all = series(&[("2026-11-19", 6), ("2026-11-21", 84), ("2026-11-28", 20)]);
        let other = series(&[("2026-11-19", 6), ("2026-11-22", 84)]);
        let left = |computers: &[&[(NaiveDate, u32)]]| -> Vec<Series> {
            let computers = computers.iter().map(|s| (*s, None)).collect();
            let kept = without_copies(computers);
            kept.into_iter().map(|(s, _)| s.to_vec()).collect()
        };
        assert_eq!(
            left(&[&all, &all[..2], &other]),
            [all.clone(), other.clone()]
        );
        assert_eq!(
            left(&[&all[..2], &other, &all]),
            [other.clone(), all.clone()]
        );
        assert_eq!(left(&[&all, &all, &all[1..]]), std::slice::from_ref(&all));
        let read = BTreeSet::from([day("2026-11-19")]);
        let equal = without_copies(vec![(&all[..], Some(&read)), (&all[..], None)]);
        assert_eq!(equal, [(&all[..], Some(&read))]);
    }

    /// Records c fits both a and b, which are not of one total. A copy of b must not change which
    /// of them it is counted with.
    #[test]
    fn an_older_copy_does_not_change_what_goes_together() {
        let a = [("2026-11-20", 10), ("2026-12-01", 100), ("2026-12-12", 300)];
        let b = [("2026-11-21", 20), ("2026-12-02", 130), ("2026-12-14", 200)];
        let c = [("2026-11-22", 20), ("2026-12-03", 140)];
        let hours = |computers: &[(&str, &[(&str, u32)])]| {
            let dir = TempDir::new("older-copy-of-three");
            let (mut h, _) = open(&dir.0.join("history.sqlite"));
            for (id, records) in computers {
                h.merge(from_computer(id, 1, records)).unwrap();
            }
            minutes(h.play(7).unwrap(), 1, TODAY)
        };
        for (a_id, b_id, c_id) in [("0a", "0b", "0c"), ("0c", "0b", "0a"), ("0a", "d", "c")] {
            let three = [(a_id, &a[..]), (b_id, &b[..]), (c_id, &c[..])];
            let alone = hours(&three);
            let copy = ("backup-1", &b[..2]);
            let with_copy = hours(&[three[0], three[1], three[2], copy]);
            assert_eq!(with_copy, alone, "{a_id} {b_id} {c_id}");
        }
    }

    /// The first two share no record; the third has one of each, so all three are of one total.
    #[test]
    fn records_that_share_with_two_others_join_them() {
        let dir = TempDir::new("bridge");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        for (id, records) in [
            ("a", &[("2026-12-01", 100), ("2026-12-02", 150)][..]),
            ("b", &[("2026-12-03", 120), ("2026-12-04", 170)]),
            ("c", &[("2026-12-01", 100), ("2026-12-04", 170)]),
        ] {
            h.merge(from_computer(id, 1, records)).unwrap();
        }
        // Minutes 101 to 170, each once.
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(70));
    }

    #[test]
    fn records_of_one_total_are_told_from_those_of_two() {
        let series = |records: &[(&str, u32)]| -> Series {
            records
                .iter()
                .map(|(d, minutes)| (day(d), *minutes))
                .collect()
        };
        let same_total = |a: &Series, b: &Series| share_a_record(a, b) || fit_together(a, b);
        let a = series(&[("2026-12-01", 100), ("2026-12-10", 160)]);
        for (b, want) in [
            (vec![("2026-12-05", 130)], true),
            (vec![("2026-12-05", 100), ("2026-12-11", 160)], true),
            (vec![("2026-12-05", 99)], false),
            (vec![("2026-12-05", 161)], false),
            // The same day: which was read first is not known.
            (vec![("2026-12-01", 99), ("2026-12-10", 170)], true),
            // Reset on one of them, but a record is the same.
            (vec![("2026-12-01", 100), ("2026-12-05", 20)], true),
            (vec![("2026-12-02", 100), ("2026-12-05", 20)], false),
        ] {
            let b = series(&b);
            assert_eq!(same_total(&a, &b), want, "{b:?}");
            assert_eq!(same_total(&b, &a), want, "{b:?}");
        }
        // Both had the new game at 0 on one day, and one was played more.
        let new = [("2026-12-01", 0), ("2026-12-02", 50)];
        let other = [("2026-12-01", 0), ("2026-12-03", 20)];
        assert!(!same_total(&series(&new), &series(&other)));
    }

    #[test]
    fn parts_of_a_total_are_counted_once() {
        let mut counted = Vec::new();
        for (part, new, all) in [
            (10..20, 10, &[(10, 20)][..]),
            (30..40, 10, &[(10, 20), (30, 40)]),
            (20..30, 10, &[(10, 40)]),
            (50..60, 10, &[(10, 40), (50, 60)]),
            (35..55, 10, &[(10, 60)]),
            (0..100, 50, &[(0, 100)]),
            (5..90, 0, &[(0, 100)]),
        ] {
            assert_eq!(count_once(&mut counted, part.clone()), new, "{part:?}");
            let kept: Vec<_> = counted.iter().map(|c| (c.start, c.end)).collect();
            assert_eq!(kept, all, "{part:?}");
        }
    }

    /// A game only another computer has, its days and its doubts are shown too.
    #[test]
    fn games_of_another_computer_are_listed() {
        let dir = TempDir::new("only-elsewhere");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 5)]), day("2026-12-01"));
        h.merge(from_computer(
            "b",
            2,
            &[("2026-10-01", 0), ("2026-12-10", 30)],
        ))
        .unwrap();
        let check = |log: &PlayLog| {
            let gap = Recent {
                minutes: 30,
                earlier: true,
            };
            assert_eq!(log.recent(2, day(TODAY)), Some(gap));
            assert_eq!(log.stats(Period::Days30, day(TODAY)).games, [(2, gap)]);
            assert_eq!(log.since(), Some(day("2026-10-01")));
            assert_eq!(minutes(log, 1, TODAY), Some(0));
            assert_eq!(log.recent(3, day(TODAY)), None);
        };
        check(h.play(7).unwrap());
        // Read the day before the period, without a change: now it is sure.
        let mut read = from_computer("b", 2, &[("2026-11-16", 0)]);
        read.playtime.clear();
        h.merge(read).unwrap();
        let rows = h.export().unwrap();
        h.close();
        let (h, problems) = History::open_read_only(&path);
        assert!(problems.is_empty(), "{problems:?}");
        let sure = Recent {
            minutes: 30,
            earlier: false,
        };
        assert_eq!(h.play(7).unwrap().recent(2, day(TODAY)), Some(sure));
        assert_eq!(h.export().unwrap(), rows);
        assert_eq!((rows.playtime.len(), rows.reads.len()), (3, 4));
    }

    /// First listed here: time another computer had it for is not new, unless its total shows that
    /// it is a different one.
    #[test]
    fn a_new_game_starts_from_another_computer_if_known_there() {
        let dir = TempDir::new("base-elsewhere");
        let (mut h, _) = open(&dir.0.join("history.sqlite"));
        h.record_play(7, PlaySource::Local, totals([(9, 5)]), day("2026-12-01"));
        for appid in [1, 2, 3] {
            h.merge(from_computer("b", appid, &[("2026-12-01", 840)]))
                .unwrap();
        }
        for (appid, total, new) in [(1, 900, 60), (2, 45, 45), (3, 840, 0)] {
            h.record_play(
                7,
                PlaySource::Local,
                played(appid, total, TODAY),
                day(TODAY),
            );
            assert_eq!(minutes(h.play(7).unwrap(), appid, TODAY), Some(new));
        }
    }

    /// A restore that fails on another computer's records leaves this one's as they were too.
    #[test]
    fn a_merge_that_fails_halfway_changes_nothing() {
        let dir = TempDir::new("merge-fails");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 100)]), day("2026-12-01"));
        let before = h.export().unwrap();
        let other = block(&path, "playtime_elsewhere");
        let mut rows = from_computer("b", 1, &[("2026-12-05", 5000)]);
        rows.playtime.insert(
            0,
            PlayRow {
                day: day("2026-12-02"),
                ..before.playtime[0].clone()
            },
        );
        assert!(h.merge(rows.clone()).unwrap_err().contains("disk full"));
        assert_eq!(h.export().unwrap(), before);
        other.execute_batch("DROP TRIGGER no").unwrap();
        h.merge(rows).unwrap();
        assert_eq!(h.export().unwrap().playtime.len(), 3);
    }

    /// A reader leaves a file of version 1.2.0 as it is; its backup has no ids, as one of that
    /// version.
    #[test]
    fn read_only_reads_a_file_without_ids() {
        let dir = TempDir::new("read-only-no-id");
        let path = dir.0.join("history.sqlite");
        write_1_2_0(&path);
        let before = std::fs::read(&path).unwrap();
        let (h, problems) = History::open_read_only(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(60));
        let rows = h.export().unwrap();
        assert_eq!((rows.playtime.len(), rows.reads.len()), (2, 2));
        assert!(rows.playtime.iter().all(|r| r.computer.is_none()));
        assert!(rows.reads.iter().all(|r| r.computer.is_none()));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(files_without_leftovers(&dir.0), 1);
    }

    #[test]
    fn suspend_merges_the_wal_and_resume_saves_what_was_held() {
        let dir = TempDir::new("suspend");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day("2026-12-01"));
        assert_eq!(h.suspend(), Ok(()));
        assert!(
            !dir.0.join("history.sqlite-wal").exists(),
            "everything is in the main file"
        );
        h.record_play(7, PlaySource::Local, totals([(1, 70)]), day(TODAY));
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(60), "in memory");
        assert_eq!(h.resume(), Ok(()));
        h.record_play(8, PlaySource::Owned, totals([(1, 5)]), day(TODAY));
        h.close();
        let (h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            minutes(h.play(7).unwrap(), 1, TODAY),
            Some(60),
            "held, then saved"
        );
        assert!(h.play(8).is_some(), "saved as usual after resume");
    }

    #[test]
    fn closing_while_suspended_saves_what_was_held() {
        let dir = TempDir::new("suspend-close");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        assert_eq!(h.suspend(), Ok(()));
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
        h.close();
        assert!(open(&path).0.play(7).is_some(), "saved without resume");
    }

    #[test]
    fn suspend_without_a_file_or_twice_closes_nothing() {
        let mut h = History::default();
        assert_eq!(h.suspend(), Ok(()));
        assert_eq!(h.resume(), Ok(()));
        let dir = TempDir::new("suspend-twice");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        assert_eq!(h.suspend(), Ok(()));
        assert_eq!(h.suspend(), Ok(()));
        assert_eq!(h.resume(), Ok(()));
        assert_eq!(h.resume(), Ok(()), "already open");
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
        h.close();
        assert!(open(&path).0.play(7).is_some());
    }

    #[test]
    fn suspend_fails_while_records_cannot_be_written_and_saving_goes_on() {
        with_lang(Lang::En, || {
            let dir = TempDir::new("suspend-fail");
            let path = dir.0.join("history.sqlite");
            let (mut h, _) = open(&path);
            let other = Connection::open(&path).unwrap();
            other.execute_batch("DROP TABLE playtime").unwrap();
            h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
            let err = h.suspend().unwrap_err();
            assert!(err.contains("some records are not saved yet"), "{err}");
            assert!(h.take_errors().len() == 1, "the write failed before");
            other.execute_batch(SCHEMA).unwrap();
            drop(other);
            assert_eq!(h.suspend(), Ok(()), "still open, and tried again");
            assert!(open(&path).0.play(7).is_some());
        });
    }

    #[test]
    fn resume_reports_a_file_that_cannot_be_opened_and_keeps_holding() {
        with_lang(Lang::En, || {
            let dir = TempDir::new("resume-fail");
            let path = dir.0.join("history.sqlite");
            let (mut h, _) = open(&path);
            assert_eq!(h.suspend(), Ok(()));
            h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
            std::fs::rename(&path, dir.0.join("away")).unwrap();
            std::fs::create_dir(&path).unwrap();
            let err = h.resume().unwrap_err();
            assert!(
                err.starts_with("Could not open the file with the playtime"),
                "{err}"
            );
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(dir.0.join("away"), &path).unwrap();
            assert_eq!(h.resume(), Ok(()));
            h.close();
            assert!(
                open(&path).0.play(7).is_some(),
                "held until it could be saved"
            );
        });
    }

    #[test]
    fn records_survive_restart_and_accounts_are_separate() {
        let dir = TempDir::new("restart");
        let path = dir.0.join("history.sqlite");
        let (mut h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day("2026-12-01"));
        h.record_play(7, PlaySource::Local, totals([(1, 40)]), day(TODAY));
        h.record_play(7, PlaySource::Local, totals([(1, 70)]), day(TODAY));
        h.record_play(8, PlaySource::Owned, totals([(1, 999)]), day(TODAY));
        h.close();
        assert!(
            !dir.0.join("history.sqlite-wal").exists(),
            "everything is in the main file"
        );
        let (h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), Some(60));
        assert_eq!(minutes(h.play(8).unwrap(), 1, TODAY), Some(0));
        assert!(h.play(9).is_none());
    }

    #[test]
    fn days_read_without_changes_are_remembered() {
        for read_between in [true, false] {
            let dir = TempDir::new(&format!("reads-{read_between}"));
            let path = dir.0.join("history.sqlite");
            write_0_5_0(&path, &[("2026-10-01", 100)]);
            let (mut h, _) = open(&path);
            if read_between {
                // Read the day before the window, with no change in time.
                let before = day("2026-11-16");
                h.record_play(7, PlaySource::Local, totals([(1, 100)]), before);
            }
            h.close();
            let (mut h, _) = open(&path);
            h.record_play(7, PlaySource::Local, totals([(1, 5000)]), day(TODAY));
            let recent = Recent {
                minutes: 4900,
                earlier: !read_between,
            };
            assert_eq!(h.play(7).unwrap().recent(1, day(TODAY)), Some(recent));
        }
    }

    fn price(at: i64, final_cents: u64) -> Price {
        Price {
            region: Region::Tw,
            original_cents: 1000,
            final_cents,
            discount_pct: 0,
            updated: Some(at),
        }
    }

    fn trend(prices: &[(i64, u64)]) -> Option<PriceTrend> {
        let mut h = History::default();
        for (at, cents) in prices {
            h.record_prices([(1, price(*at, *cents))], *at);
        }
        let (at, cents) = prices.last()?;
        h.price_trend(1, &price(*at, *cents))
    }

    #[test]
    fn price_trend_follows_records() {
        let flags = |prices: &[(i64, u64)]| trend(prices).map(|t| (t.at_low, t.dropped));
        assert_eq!(trend(&[]), None);
        assert_eq!(
            flags(&[(1, 1000)]),
            Some((false, false)),
            "a single record is not the lowest"
        );
        assert_eq!(
            flags(&[(1, 1000), (2, 1000)]),
            Some((false, false)),
            "unchanged"
        );
        assert_eq!(
            flags(&[(1, 1000), (2, 500)]),
            Some((true, true)),
            "price drop"
        );
        assert_eq!(
            flags(&[(1, 500), (2, 1000)]),
            Some((false, false)),
            "price rise"
        );
        assert_eq!(
            flags(&[(1, 1000), (2, 300), (3, 1000), (4, 500)]),
            Some((false, true)),
            "a drop, but not the lowest"
        );
        assert_eq!(
            trend(&[(1, 1000), (2, 500), (3, 1000), (4, 500)]),
            Some(PriceTrend {
                region: Region::Tw,
                low_cents: 500,
                low_at: 2,
                since: 1,
                at_low: true,
                dropped: true,
            }),
            "a rise, then back down to the lowest"
        );
        assert_eq!(flags(&[(1, 1000), (2, 0)]), Some((true, true)), "now free");
    }

    #[test]
    fn price_from_the_future_is_not_the_current_one() {
        const YEAR: i64 = 365 * 86_400;
        let flags = |prices: &[(i64, u64)]| trend(prices).map(|t| (t.at_low, t.dropped));
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 268)]),
            Some((false, false)),
            "now the original price"
        );
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 268), (3, 100)]),
            Some((false, true)),
            "a real drop, but a lower price was seen"
        );
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 80)]),
            Some((true, true)),
            "still on sale after the clock was set right"
        );
        // The clock was only set back a little: it is still the latest price.
        assert_eq!(flags(&[(7200, 268), (3600, 80)]), Some((true, true)));
        assert_eq!(
            flags(&[(7200, 268), (3600, 80), (3700, 268)]),
            Some((false, false))
        );
    }

    #[test]
    fn price_a_day_ahead_is_from_the_future() {
        let times = |ahead| {
            let mut h = History::default();
            h.record_prices([(1, price(1000 + ahead, 268))], 1000 + ahead);
            h.record_prices([(1, price(1000, 80))], 1000);
            h.prices[&(1, Region::Tw)]
                .0
                .iter()
                .map(|p| p.at)
                .collect::<Vec<_>>()
        };
        assert_eq!(times(DAY_SECS), [1000, 1000 + DAY_SECS]);
        assert_eq!(
            times(DAY_SECS - 1),
            [1000 + DAY_SECS - 1, 1000 + DAY_SECS],
            "less than a day: still the latest, sorted after"
        );
    }

    #[test]
    fn only_original_price_change_is_not_a_drop() {
        let mut h = History::default();
        h.record_prices([(1, price(1, 900))], 1);
        let raised = Price {
            region: Region::Tw,
            original_cents: 1200,
            ..price(2, 900)
        };
        h.record_prices([(1, raised)], 2);
        assert!(!h.price_trend(1, &raised).unwrap().dropped);
    }

    #[test]
    fn fetch_older_than_the_records_is_not_recorded() {
        let mut h = History::default();
        h.record_prices([(1, price(100, 1000))], 100);
        h.record_prices([(1, price(3600, 500))], 3600);
        let count = |h: &History| h.prices(1, Region::Tw, 3600).0.len();
        for at in [100, 200, 3600] {
            h.record_prices([(1, price(at, 800))], 4000);
            assert_eq!(count(&h), 2, "{at}");
        }
        // The record is later than now: the clock was set back a little, and this is a new price.
        h.record_prices([(1, price(3000, 800))], 3000);
        assert_eq!(count(&h), 3);
        // When the clock catches up later, the same fetch sent again is not recorded again.
        h.record_prices([(1, price(3000, 800))], 9000);
        assert_eq!(count(&h), 3);
        // The same fetch, even with records later than now.
        h.record_prices([(1, price(100, 1000))], 200);
        assert_eq!(count(&h), 3);
    }

    #[test]
    fn repeated_price_does_not_hide_a_drop() {
        // After merging the records of two computers, the same price may appear twice in a row.
        let point = |at, cents| PricePoint {
            at,
            final_cents: cents,
            original_cents: 268,
            discount_pct: 0,
        };
        let log = PriceLog(vec![point(1, 268), point(10, 80), point(12, 80)]);
        assert!(log.trend(Region::Tw, 12, (80, 268)).unwrap().dropped);
        let log = PriceLog(vec![point(1, 80), point(10, 268), point(12, 268)]);
        assert!(!log.trend(Region::Tw, 12, (268, 268)).unwrap().dropped);
    }

    #[test]
    fn lower_list_price_alone_is_not_a_drop() {
        let mut h = History::default();
        let mut dropped = Vec::new();
        // A sale of 500 from an original 1000 becomes the regular price: what one pays did not
        // change.
        for (at, final_cents, original_cents) in [(1, 1000, 1000), (2, 500, 1000), (3, 500, 500)] {
            let price = Price {
                region: Region::Tw,
                original_cents,
                ..price(at, final_cents)
            };
            h.record_prices([(1, price)], at);
            dropped.push(h.price_trend(1, &price).unwrap().dropped);
        }
        assert_eq!(dropped, [false, true, false]);
    }

    #[test]
    fn prices_in_memory_match_the_file_after_clock_changes() {
        let dir = TempDir::new("price-clock");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        for (at, cents) in [(7200, 268), (40_000_000, 80), (3600, 100), (8000, 268)] {
            h.record_prices([(1, price(at, cents))], at);
        }
        h.close();
        let saved = open(&path).0;
        assert_eq!(
            saved.prices[&(1, Region::Tw)].0,
            h.prices[&(1, Region::Tw)].0
        );
        assert_eq!(saved.prices[&(1, Region::Tw)].0.len(), 4);
    }

    #[test]
    fn prices_are_recorded_only_when_changed() {
        let mut h = History::default();
        h.record_prices([(1, price(10, 1000))], 30);
        h.record_prices([(1, price(20, 1000))], 30);
        // Without a fetch time.
        h.record_prices(
            [(
                1,
                Price {
                    region: Region::Tw,
                    updated: None,
                    ..price(0, 800)
                },
            )],
            30,
        );
        assert_eq!(h.prices[&(1, Region::Tw)].0.len(), 1);
        // The price did not change but the original price did: it is recorded too.
        h.record_prices(
            [(
                1,
                Price {
                    region: Region::Tw,
                    original_cents: 1200,
                    ..price(30, 1000)
                },
            )],
            30,
        );
        assert_eq!(h.prices[&(1, Region::Tw)].0.len(), 2);
    }

    #[test]
    fn prices_survive_restart() {
        let dir = TempDir::new("prices");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        h.record_prices([(1, price(10, 1000)), (2, price(10, 700))], 20);
        h.record_prices([(1, price(20, 600))], 20);
        h.close();
        let (h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(h.price_trend(1, &price(20, 600)).unwrap().at_low);
        assert_eq!(h.price_trend(2, &price(10, 700)).unwrap().low_cents, 700);
    }

    #[test]
    fn corrupt_file_is_backed_up_and_recording_continues() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("corrupt");
            let path = dir.0.join("history.sqlite");
            std::fs::write(&path, b"not a database, just text that is long enough").unwrap();
            let (mut h, problems) = open(&path);
            assert_eq!(problems.len(), 1);
            assert!(problems[0].contains("歷史紀錄檔損毀"), "{problems:?}"); // cjk-ok: zh-TW wording
            let bak = std::fs::read(dir.0.join("history.sqlite.5.bak")).unwrap();
            assert!(bak.starts_with(b"not a database"));
            h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
            h.close();
            assert!(open(&path).0.play(7).is_some());
        });
    }

    #[test]
    fn write_failure_is_reported_and_recording_continues_in_memory() {
        with_lang(Lang::ZhTw, || {
            let dir = TempDir::new("fail");
            let path = dir.0.join("history.sqlite");
            let (mut h, _) = open(&path);
            Connection::open(&path)
                .unwrap()
                .execute_batch("DROP TABLE playtime")
                .unwrap();
            h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
            let start = std::time::Instant::now();
            let mut errors = h.take_errors();
            while errors.is_empty() && start.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                errors = h.take_errors();
            }
            assert!(errors[0].contains("歷史紀錄存檔失敗"), "{errors:?}"); // cjk-ok: zh-TW wording
            assert!(h.play(7).is_some());
        });
    }

    /// Makes table unwritable until the returned connection runs DROP TRIGGER no.
    fn block(path: &Path, table: &str) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER no BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(ABORT, 'disk full'); END"
        ))
        .unwrap();
        conn
    }

    #[test]
    fn failed_writes_are_retried_in_order() {
        let dir = TempDir::new("retry");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        let read = |h: &mut History, d, minutes| {
            h.record_play(7, PlaySource::Local, totals([(1, minutes)]), day(d));
        };
        read(&mut h, "2026-12-01", 100);
        h.export().unwrap();
        let other = block(&path, "playtime");
        read(&mut h, "2026-12-10", 160);
        h.record_prices([(1, price(10, 1000))], 10);
        let err = h.export().unwrap_err();
        assert!(
            err.contains("disk full"),
            "missing records must not pass as complete: {err}"
        );
        let before = minutes(h.play(7).unwrap(), 1, TODAY);
        assert!(h.merge(HistoryRows::default()).is_err());
        assert_eq!(
            minutes(h.play(7).unwrap(), 1, TODAY),
            before,
            "the screen does not change"
        );

        other.execute_batch("DROP TRIGGER no").unwrap();
        // The times equal those in memory, so this time only the read date is written.
        read(&mut h, "2026-12-11", 160);
        let rows = h.export().unwrap();
        let play: Vec<_> = rows.playtime.iter().map(|r| (r.day, r.minutes)).collect();
        assert_eq!(play, [(day("2026-12-01"), 100), (day("2026-12-10"), 160)]);
        let reads: Vec<_> = rows.reads.iter().map(|r| r.day).collect();
        assert_eq!(reads, ["2026-12-01", "2026-12-10", "2026-12-11"].map(day));
        assert_eq!(rows.prices.len(), 1);
    }

    #[test]
    fn unwritten_records_do_not_pile_up() {
        let mut queue = Queue::default();
        let play = |source, d, minutes| Write::Play {
            account: 7,
            source,
            day: day(d),
            rows: vec![(1, day(d), minutes)],
        };
        for minutes in 0..1000 {
            queue.push(play(PlaySource::Local, "2026-12-10", minutes));
            queue.push(play(PlaySource::Owned, "2026-12-10", minutes));
        }
        queue.push(play(PlaySource::Local, "2026-12-11", 2000));
        let rows: Vec<_> = (queue.0.iter())
            .map(|w| match w {
                Write::Play { rows, .. } => rows.clone(),
                Write::Prices(_) => unreachable!(),
            })
            .collect();
        let (first, second) = (day("2026-12-10"), day("2026-12-11"));
        assert_eq!(
            rows,
            [[(1, first, 999)], [(1, first, 999)], [(1, second, 2000)]]
        );
    }

    #[test]
    fn unwritten_prices_are_one_batch() {
        let mut queue = Queue::default();
        for at in 0..3 {
            let point = PricePoint {
                at,
                final_cents: 1,
                original_cents: 1,
                discount_pct: 0,
            };
            queue.push(Write::Prices(vec![(1, Region::Tw, point)]));
        }
        assert_eq!(queue.0.len(), 1);
        assert!(matches!(&queue.0[0], Write::Prices(rows) if rows.len() == 3));
    }

    /// Dates in backup files are only accepted as YYYY-MM-DD: the database sorts by text.
    #[test]
    fn backup_dates_have_one_format() {
        let read = |day: &str| {
            let json = format!(r#"{{"account":7,"source":"local","day":"{day}"}}"#);
            serde_json::from_str::<ReadRow>(&json).map(|r| r.day)
        };
        assert_eq!(read(TODAY).unwrap(), day(TODAY));
        // chrono understands the following forms, but the text differs.
        for text in ["", "2026-12-32", "2026-1-5", "2026-1- 05", "+10000-01-01"] {
            assert!(read(text).is_err(), "{text}");
        }
    }

    #[test]
    fn failed_writes_are_retried_before_closing() {
        let dir = TempDir::new("retry-close");
        let path = dir.0.join("history.sqlite");
        let (mut h, _) = open(&path);
        let other = block(&path, "playtime");
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
        assert!(h.export().is_err());
        other.execute_batch("DROP TRIGGER no").unwrap();
        drop(other);
        h.close();
        assert!(open(&path).0.play(7).is_some());
    }

    /// The history file with a table that cannot be read or written any more.
    fn without_table(name: &str) -> (TempDir, History) {
        let dir = TempDir::new(name);
        let path = dir.0.join("history.sqlite");
        let (mut h, problems) = open(&path);
        assert!(problems.is_empty(), "{problems:?}");
        Connection::open(&path)
            .unwrap()
            .execute_batch("DROP TABLE playtime")
            .unwrap();
        h.record_play(7, PlaySource::Local, totals([(1, 10)]), day(TODAY));
        (dir, h)
    }

    #[test]
    fn write_errors_are_worded_by_the_caller() {
        for (lang, unwritten, not_saved) in [
            (
                Lang::En,
                "Playtime and price records: some records are not saved yet \
                 (no such table: playtime). Try again later",
                "Could not save the playtime and price records; this will be tried again later: \
                 no such table: playtime",
            ),
            (
                Lang::ZhTw,
                "歷史紀錄：有紀錄還沒寫入（no such table: playtime），請稍後再試", // cjk-ok: zh-TW wording
                "歷史紀錄存檔失敗，稍後會重試：no such table: playtime", // cjk-ok: zh-TW wording
            ),
        ] {
            with_lang(lang, || {
                let (_dir, mut h) = without_table(&format!("worded-{lang:?}"));
                // The export waits for the write before it.
                assert_eq!(h.export().unwrap_err(), unwritten);
                assert_eq!(h.take_errors(), [not_saved]);
                h.close();
            });
        }
    }

    #[test]
    fn missing_writer_in_both_languages() {
        let mut h = History::default();
        let mut errors = || {
            let (tx, _) = channel();
            let (_, rx) = channel();
            h.writer = None;
            let unavailable = h.export().unwrap_err();
            h.writer = Some(Writer {
                tx,
                errors: rx,
                thread: std::thread::spawn(|| {}),
            });
            [unavailable, h.export().unwrap_err()]
        };
        assert_eq!(
            errors(),
            [
                "The file with the playtime and price records cannot be used",
                "Saving the playtime and price records has stopped",
            ]
        );
        assert_eq!(
            with_lang(Lang::ZhTw, errors),
            ["歷史紀錄檔無法使用", "歷史紀錄的寫入執行緒已停止"] // cjk-ok: zh-TW wording
        );
    }

    #[test]
    fn bad_date_in_both_languages() {
        let error = || {
            let row = serde_json::json!({
                "account": 1, "source": "local", "day": "2026-1-1", "appid": 1, "minutes": 1
            });
            serde_json::from_value::<PlayRow>(row)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(error(), "the date is not valid: 2026-1-1");
        assert_eq!(with_lang(Lang::ZhTw, error), "日期不對：2026-1-1"); // cjk-ok: zh-TW wording
    }
}
