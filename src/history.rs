//! 隨時間累積的紀錄（history.sqlite）：每天的累計遊玩時數與願望清單的價格。
//!
//! 過去的資料抓不回來，不是快取。全部紀錄在啟動時讀進記憶體，之後只把有變的部分
//! 交給背景執行緒寫入，介面不等磁碟。

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use chrono::{Datelike, Days, Months, NaiveDate};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::model::Price;
use crate::region::Region;
use crate::t;
use crate::userdb::{self, UserData};
use crate::worker::Notify;

/// 「近 30 天」的天數，含今天。
pub const RECENT_DAYS: u64 = 30;

/// 寫這個程式之前的日期一定是時鐘錯了（例如主機板沒電回到好幾年前）。
const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();

/// 一天的秒數。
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
);";

/// Gives the prices table of a file from before there were store regions a region column, all
/// its rows in Taiwan, where they are from. In one transaction: when any step fails, the old table
/// stays as it was. A table that has the column (made by this version) is left alone. Returns
/// whether it converted. The column is looked for inside the transaction, which takes the write
/// lock first: another connection cannot convert, or add rows from other regions, in between.
fn add_price_regions(conn: &mut Connection) -> rusqlite::Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let has_region = tx
        .prepare("SELECT 1 FROM pragma_table_info('prices') WHERE name = 'region'")?
        .exists([])?;
    if has_region {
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

/// 累計時數的來源。兩者可能不同（擁有清單含其他電腦的時數），所以各記各的：
/// 混在一起比，換來源時會多出沒玩過的時數。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaySource {
    /// 本機的 localconfig.vdf。
    Local,
    /// Web API 的擁有清單。
    Owned,
}

impl PlaySource {
    const ALL: [PlaySource; 2] = [PlaySource::Owned, PlaySource::Local];

    /// 資料庫與備份檔裡的穩定文字值（和 serde 相同）。
    fn as_str(self) -> &'static str {
        match self {
            PlaySource::Local => "local",
            PlaySource::Owned => "owned",
        }
    }
}

/// 一款遊戲在一個來源的紀錄：（日期, 當天最後看到的累計分鐘數），依日期遞增。
type Series = Vec<(NaiveDate, u32)>;

/// 每筆紀錄當天增加的分鐘數。第一筆是基準，不算增加。累計值只會增加，變小表示來源重設，
/// 所以只算超過先前最大值的部分，恢復原值時才不會多出時數。
fn gains(series: &[(NaiveDate, u32)]) -> impl Iterator<Item = (NaiveDate, u32)> + '_ {
    let mut max = series.first().map_or(0, |s| s.1);
    series.iter().map(move |&(day, minutes)| {
        let gain = minutes.saturating_sub(max);
        max = max.max(minutes);
        (day, gain)
    })
}

/// 近 30 天的第一天。
fn window_start(today: NaiveDate) -> NaiveDate {
    today
        .checked_sub_days(Days::new(RECENT_DAYS - 1))
        .unwrap_or(today)
}

/// 統計的期間，都含今天。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Days30,
    Days90,
    Year,
    /// 開始記錄以來。
    All,
}

/// 一根長條合併多長的日子。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Day,
    /// 週一開始。
    Week,
    Month,
}

impl Unit {
    /// 讓長條數量看得清楚的單位。
    fn for_days(days: i64) -> Unit {
        match days {
            ..=31 => Unit::Day,
            32..=183 => Unit::Week,
            _ => Unit::Month,
        }
    }

    /// day 所在的這一段的最後一天。
    pub fn last_day(self, day: NaiveDate) -> NaiveDate {
        let last = match self {
            Unit::Day => Some(day),
            Unit::Week => Some(day.week(chrono::Weekday::Mon).last_day()),
            Unit::Month => day
                .with_day(1)
                .and_then(|d| d.checked_add_months(Months::new(1)))
                .and_then(|d| d.pred_opt()),
        };
        last.unwrap_or(day)
    }
}

/// 一根長條：從 first 到 last（含）增加的時數。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub first: NaiveDate,
    pub last: NaiveDate,
    pub gain: Recent,
}

/// 把 start 到 today 分成一段一段，時數都是 0；頭尾可能不足一週或一個月。
fn empty_bars(start: NaiveDate, today: NaiveDate) -> (Unit, Vec<Bar>) {
    let unit = Unit::for_days((today - start).num_days() + 1);
    let mut bars = Vec::new();
    let mut next = Some(start);
    while let Some(first) = next.filter(|d| *d <= today) {
        let last = unit.last_day(first).min(today);
        let gain = Recent::default();
        bars.push(Bar { first, last, gain });
        next = last.succ_opt();
    }
    (unit, bars)
}

/// 把每天的時數加進所屬的長條。
fn fill_bars(bars: &mut [Bar], gains: &[(NaiveDate, Recent)]) {
    for &(day, gain) in gains {
        let i = bars.partition_point(|b| b.last < day);
        if let Some(bar) = bars.get_mut(i) {
            bar.gain.add(gain);
        }
    }
}

/// 一段期間增加的遊玩時數。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub minutes: u32,
    /// 可能含更早的時數：那次讀取和再上一次之間，有這段期間以前的日子沒讀到。
    pub earlier: bool,
}

impl Recent {
    fn add(&mut self, other: Recent) {
        self.minutes = self.minutes.saturating_add(other.minutes);
        self.earlier |= other.earlier;
    }

    /// 全部加起來。
    pub fn sum(all: impl IntoIterator<Item = Recent>) -> Recent {
        let mut total = Recent::default();
        for r in all {
            total.add(r);
        }
        total
    }
}

/// 讀到的一款遊戲的累計時數。
pub struct Total {
    pub appid: u32,
    pub minutes: u32,
    /// 最後遊玩的日期；Steam 沒有記錄時為 None。
    pub last_played: Option<NaiveDate>,
}

/// 一段期間的統計。
pub struct PlayStats {
    pub unit: Unit,
    /// 全部遊戲的時數（含沒玩的日子），依日期遞增。
    pub bars: Vec<Bar>,
    /// （appid, 時數），多的在前，不含沒玩的。
    pub games: Vec<(u32, Recent)>,
}

/// 一款遊戲在一段期間的時數。
pub struct GamePlay {
    pub unit: Unit,
    pub bars: Vec<Bar>,
    pub total: Recent,
}

/// 不晚於 today 的紀錄。更晚的是時鐘曾經調快時記的：留著，但不拿來算。
fn until(series: &[(NaiveDate, u32)], today: NaiveDate) -> &[(NaiveDate, u32)] {
    &series[..series.partition_point(|r| r.0 <= today)]
}

/// 一個來源讀過的日子。
#[derive(Debug, Default)]
struct Reads {
    days: BTreeSet<NaiveDate>,
    /// 最後一次讀取是哪一天；時鐘往回調過時不是 days 裡最晚的。
    last: Option<NaiveDate>,
}

impl Reads {
    fn add(&mut self, day: NaiveDate) {
        self.days.insert(day);
        self.last = Some(day);
    }

    /// 時鐘往回調到已經讀過的一天：那天的紀錄可能是真的，蓋掉就找不回來。
    fn is_past(&self, today: NaiveDate) -> bool {
        self.last != Some(today) && self.days.contains(&today) && self.days.last() > Some(&today)
    }
}

/// 一個帳號的遊玩紀錄。
#[derive(Debug, Default)]
pub struct PlayLog {
    series: HashMap<(u32, PlaySource), Series>,
    reads: HashMap<PlaySource, Reads>,
}

impl PlayLog {
    /// 記下今天讀到的累計時數；和上一筆相同的不記。回傳要寫入資料庫的（appid, 日期, 分鐘數）；
    /// 可能是空的，表示只有讀取日期要寫入。None 表示沒有東西要寫入。
    ///
    /// 來源以前讀過、這次才出現的遊戲，在上次讀取那天補一筆基準，新買的遊戲才算得到時數。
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

    /// 新出現的遊戲在這之前已經玩了幾分鐘。最近沒玩過的是以前就有、現在才列出來的
    /// （例如取消隱藏）；另一個來源早就有的，例如第一次裝到這台電腦，從那邊的時數算起。
    fn base(&self, total: &Total, source: PlaySource, today: NaiveDate) -> u32 {
        if total.last_played.is_none_or(|d| d < window_start(today)) {
            return total.minutes;
        }
        PlaySource::ALL
            .into_iter()
            .filter(|s| *s != source)
            .filter_map(|s| self.series.get(&(total.appid, s)))
            .filter_map(|series| series.iter().rev().find(|r| r.0 < today))
            .map(|r| r.1.min(total.minutes))
            .max()
            .unwrap_or(0)
    }

    /// start 到 today 有增加的日子與時數；這個來源沒有這一款的紀錄時為 None。
    fn gains_from(
        &self,
        appid: u32,
        source: PlaySource,
        start: NaiveDate,
        today: NaiveDate,
    ) -> Option<Vec<(NaiveDate, Recent)>> {
        let series = until(self.series.get(&(appid, source))?, today);
        series.first()?;
        // 期間前一天也算：每天都讀的話，期間第一天的增加量不會含更早的。
        let first_read = self
            .reads
            .get(&source)
            .and_then(|r| r.days.range(start.pred_opt()?..).next().copied());
        Some(
            gains(series)
                .filter(|&(day, gain)| day >= start && gain > 0)
                .map(|(day, minutes)| {
                    let earlier = Some(day) == first_read;
                    (day, Recent { minutes, earlier })
                })
                .collect(),
        )
    }

    /// start 到 today 增加較多的那個來源。同一款只用一個來源，兩邊才不會重複計算。
    fn best(
        &self,
        appid: u32,
        start: NaiveDate,
        today: NaiveDate,
    ) -> Option<(Vec<(NaiveDate, Recent)>, Recent)> {
        PlaySource::ALL
            .into_iter()
            .filter_map(|src| self.gains_from(appid, src, start, today))
            .map(|gains| {
                let total = Recent::sum(gains.iter().map(|g| g.1));
                (gains, total)
            })
            .max_by_key(|(_, total)| (total.minutes, !total.earlier))
    }

    /// 近 30 天玩了多久；從來沒有紀錄時為 None。
    pub fn recent(&self, appid: u32, today: NaiveDate) -> Option<Recent> {
        self.best(appid, window_start(today), today)
            .map(|(_, total)| total)
    }

    /// 期間的第一天。近 30 天以外不早於開始記錄那天：更早的日子是沒有紀錄，不是沒玩。
    fn period_start(&self, period: Period, today: NaiveDate) -> NaiveDate {
        let since = self.since().map_or(today, |d| d.min(today));
        let days = match period {
            Period::Days30 => return window_start(today),
            Period::Days90 => 90,
            Period::Year => 365,
            Period::All => return since,
        };
        today
            .checked_sub_days(Days::new(days - 1))
            .map_or(since, |d| d.max(since))
    }

    /// 一款遊戲在期間內的時數；從來沒有紀錄時為 None。
    pub fn game(&self, appid: u32, period: Period, today: NaiveDate) -> Option<GamePlay> {
        let start = self.period_start(period, today);
        let (gains, total) = self.best(appid, start, today)?;
        let (unit, mut bars) = empty_bars(start, today);
        fill_bars(&mut bars, &gains);
        Some(GamePlay { unit, bars, total })
    }

    /// 最早的一筆紀錄是哪一天。
    pub fn since(&self) -> Option<NaiveDate> {
        self.series
            .values()
            .filter_map(|s| s.first())
            .map(|s| s.0)
            .min()
    }

    /// 期間內全部遊戲的統計。
    pub fn stats(&self, period: Period, today: NaiveDate) -> PlayStats {
        let start = self.period_start(period, today);
        let (unit, mut bars) = empty_bars(start, today);
        let mut apps: Vec<u32> = self.series.keys().map(|(appid, _)| *appid).collect();
        apps.sort_unstable();
        apps.dedup();
        let mut games = Vec::new();
        for appid in apps {
            let Some((gains, total)) = self
                .best(appid, start, today)
                .filter(|(_, t)| t.minutes > 0)
            else {
                continue;
            };
            games.push((appid, total));
            fill_bars(&mut bars, &gains);
        }
        games.sort_by_key(|&(appid, total)| (std::cmp::Reverse(total.minutes), appid));
        PlayStats { unit, bars, games }
    }
}

/// 一款遊戲的價格紀錄，依時間遞增；只在售價或原價變了才多一筆。時鐘曾經調快時記的價格
/// 也是真的看過的，留著算最低價，但不當成目前的價格。
#[derive(Debug, Default)]
struct PriceLog(Vec<PricePoint>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PricePoint {
    /// 抓到的時間（Unix 秒）。
    pub at: i64,
    pub final_cents: u64,
    pub original_cents: u64,
    pub discount_pct: u8,
}

/// 目前價格和紀錄比較的結果。「最低」只代表開始記錄之後。
/// Only records of one store region are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceTrend {
    /// The store region of the price and of the records it was compared with.
    pub region: Region,
    /// 記錄以來的最低售價，與第一次看到它的時間。
    pub low_cents: u64,
    pub low_at: i64,
    /// 開始記錄的時間。
    pub since: i64,
    /// 目前就是最低價，而且記錄裡有過更高的價格。
    pub at_low: bool,
    /// 比上一次的價格便宜。
    pub dropped: bool,
}

impl PricePoint {
    /// （售價, 原價），兩個都相同才算沒變。
    fn prices(&self) -> (u64, u64) {
        (self.final_cents, self.original_cents)
    }
}

impl PriceLog {
    /// 在 at 抓到價格時，已經有的紀錄。晚一天以內的也算：時鐘可能只是稍微往回調。
    fn until(&self, at: i64) -> &[PricePoint] {
        let end = self
            .0
            .partition_point(|p| p.at < at.saturating_add(DAY_SECS));
        &self.0[..end]
    }

    /// 在 now 記下一次抓到的價格，回傳新增的一筆；和上一筆相同時不記。
    fn record(&mut self, mut p: PricePoint, now: i64) -> Option<PricePoint> {
        // 同一次抓取已經記過；還原別台電腦較新的紀錄後，重建清單會再送來一次。
        if self.0.binary_search_by_key(&p.at, |q| q.at).is_ok() {
            return None;
        }
        let before = self.until(p.at);
        if let Some(last) = before.last() {
            if p.prices() == last.prices() {
                return None;
            }
            // 上一筆比這次抓取晚，卻不比現在晚：不是時鐘往回調，是快取裡的價格比紀錄舊。
            if last.at > p.at && last.at <= now {
                return None;
            }
            p.at = p.at.max(last.at + 1);
        }
        let end = before.len();
        self.0.insert(end, p);
        Some(p)
    }

    /// 在 at 抓到的目前價格（售價, 原價）和紀錄比較。The log is that of region.
    fn trend(&self, region: Region, at: i64, current: (u64, u64)) -> Option<PriceTrend> {
        let until = self.until(at);
        // 還原別台電腦的紀錄後，後面可能有比快取新的價格，不和它們比。
        let end = until.iter().rposition(|p| p.prices() == current)?;
        let until = &until[..=end];
        let (first, last) = (until.first()?, until.last()?);
        // 同價時取最早的一筆。
        let low = self.0.iter().min_by_key(|p| p.final_cents)?;
        // 合併兩台電腦的紀錄後，同一個價格可能連續出現。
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

/// 備份檔裡的一筆遊玩紀錄：一款遊戲在一天最後看到的累計分鐘數。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayRow {
    pub account: u32,
    pub appid: u32,
    pub source: PlaySource,
    #[serde(with = "day_text")]
    pub day: NaiveDate,
    pub minutes: u32,
}

/// 備份檔裡的一個讀取日期。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRow {
    pub account: u32,
    pub source: PlaySource,
    #[serde(with = "day_text")]
    pub day: NaiveDate,
}

/// 備份檔裡的一筆價格。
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

/// 備份用的全部歷史紀錄。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryRows {
    pub playtime: Vec<PlayRow>,
    /// 依讀取的順序。
    pub reads: Vec<ReadRow>,
    pub prices: Vec<PriceRow>,
}

/// 日期存成 YYYY-MM-DD。資料庫依文字排序，所以只收這一種寫法。
mod day_text {
    use crate::t;
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(day: &NaiveDate, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(day)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
        let text = String::deserialize(d)?;
        text.parse()
            .ok()
            .filter(|day: &NaiveDate| text.len() == 10 && day.to_string() == text)
            .ok_or_else(|| D::Error::custom(t!("backup.bad_date", date = text)))
    }
}

/// 讀出備份要的全部紀錄；不認得的來源與日期略過（同 load_play）。
fn export_rows(conn: &Connection) -> rusqlite::Result<HistoryRows> {
    let mut out = HistoryRows::default();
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
            });
        }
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

/// 合併備份裡的讀取日期。最後一筆是「最後一次讀取」，所以現有沒有的日子排在現有的前面。
fn merge_reads(conn: &Connection, reads: &[ReadRow]) -> rusqlite::Result<()> {
    let existing = load_play(conn)?;
    let known = |account, source| Some(&existing.get(&account)?.reads.get(&source)?.days);
    let mut added: Vec<ReadRow> = reads
        .iter()
        .filter(|r| known(r.account, r.source).is_none_or(|days| !days.contains(&r.day)))
        .cloned()
        .collect();
    // v0.5.0 的檔案沒有 reads，有紀錄的日子就是讀過的；跟著補在後面，順序才不會變。
    // 已經在資料表裡的，下面寫入時會略過。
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

/// 讀進記憶體的全部紀錄。
type Loaded = (HashMap<u32, PlayLog>, PriceLogs);

/// The price records of each game in each store region.
type PriceLogs = HashMap<(u32, Region), PriceLog>;

fn load(conn: &Connection) -> rusqlite::Result<Loaded> {
    Ok((load_play(conn)?, load_prices(conn)?))
}

/// 在一個交易裡合併備份，回傳合併後的全部紀錄。只會增加紀錄或把時數改大，不刪除。
fn merge_rows(conn: &mut Connection, rows: &HistoryRows) -> rusqlite::Result<Loaded> {
    let tx = conn.transaction()?;
    merge_reads(&tx, &rows.reads)?;
    let mut stmt = tx.prepare(
        "INSERT INTO playtime (accountid, appid, source, day, minutes)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO UPDATE SET minutes = MAX(minutes, excluded.minutes)",
    )?;
    for r in &rows.playtime {
        let day = r.day.to_string();
        stmt.execute((r.account, r.appid, r.source.as_str(), day, r.minutes))?;
    }
    drop(stmt);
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
    // 提交前先讀：讀不出來就整批退回。
    let loaded = load(&tx)?;
    tx.commit()?;
    Ok(loaded)
}

/// 加入價格紀錄；同一款同一地區同一時間已經有的不動。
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

/// 交給寫入執行緒的工作，依序處理。
enum Job {
    Write(Write),
    Export(Sender<Result<HistoryRows, JobError>>),
    Merge(HistoryRows, Sender<Result<Loaded, JobError>>),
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

/// 要寫入資料庫的一批變更。
enum Write {
    Play {
        account: u32,
        source: PlaySource,
        /// 讀取的日期。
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
                tx.execute(
                    "INSERT OR IGNORE INTO reads (accountid, source, day) VALUES (?1, ?2, ?3)",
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

/// 還沒寫入的變更，依原順序；寫入失敗的留著，下次再試。
#[derive(Default)]
struct Queue(VecDeque<Write>);

impl Queue {
    /// 排在最後。同一天同一來源的時數合成一批，同一款只留最後的值：一直寫不進去時，
    /// 留著的量才不會超過真的要存的紀錄。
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

    /// 依序寫入；失敗時停在那一批，之後的也先不寫。
    fn flush(&mut self, conn: &mut Connection) -> rusqlite::Result<()> {
        while let Some(write) = self.0.front() {
            write.run(conn)?;
            self.0.pop_front();
        }
        Ok(())
    }
}

/// 寫入執行緒。
struct Writer {
    tx: Sender<Job>,
    errors: Receiver<rusqlite::Error>,
    thread: JoinHandle<()>,
}

/// 資料庫裡的來源與日期；不認得時為 None。
fn parse_key(source: &str, day: &str) -> Option<(PlaySource, NaiveDate)> {
    let source = PlaySource::ALL.into_iter().find(|s| s.as_str() == source)?;
    Some((source, day.parse().ok()?))
}

/// 讀出全部帳號的遊玩紀錄與讀取日期；不認得的來源與日期略過。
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
        // v0.5.0 的檔案沒有 reads：有紀錄的日子就是讀過的。
        log.reads.entry(source).or_default().add(day);
    }
    let mut stmt = conn.prepare("SELECT accountid, source, day FROM reads ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some((source, day)) = parse_key(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?) {
            let log = out.entry(r.get(0)?).or_default();
            log.reads.entry(source).or_default().add(day);
        }
    }
    Ok(out)
}

/// 讀出全部價格紀錄；不認得的地區略過。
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

/// 全部紀錄與寫入執行緒。檔案開不起來時只記在記憶體，本次執行仍可用。
#[derive(Default)]
pub struct History {
    /// accountid → 遊玩紀錄。
    play: HashMap<u32, PlayLog>,
    /// (appid, store region) → 價格紀錄（不分帳號）。
    prices: PriceLogs,
    writer: Option<Writer>,
}

impl History {
    /// 開啟紀錄檔並讀出全部紀錄；壞檔先備份再建新檔（見 userdb）。訊息給錯誤列顯示。
    /// notify 在寫入失敗時呼叫，收到後用 take_errors 取出訊息。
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
        let (play, prices) = match load(&conn) {
            Ok(v) => v,
            Err(e) => {
                // 沒讀到舊紀錄就不寫，免得把基準記錯。
                problems.push(t!("history.not_read", error = e));
                return (Self::default(), problems);
            }
        };
        match unknown_region_rows(&conn) {
            Ok(0) => {}
            Ok(count) => problems.push(t!("history.unknown_regions", count = count)),
            Err(e) => problems.push(t!("history.not_read", error = e)),
        }
        let writer = match spawn_writer(conn, notify) {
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
            },
            problems,
        )
    }

    /// 一個帳號的遊玩紀錄；還沒有時為 None。
    pub fn play(&self, account: u32) -> Option<&PlayLog> {
        self.play.get(&account)
    }

    /// 記下一個帳號今天讀到的累計時數；有變的才寫入。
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

    /// 在 now 記下抓到的價格；沒有抓取時間的不記，有變的才寫入。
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

    /// 這一款目前價格和紀錄比較的結果；沒有抓取時間或沒有紀錄時為 None。
    /// Compared only with the records of the price's store region.
    pub fn price_trend(&self, appid: u32, price: &Price) -> Option<PriceTrend> {
        let current = (price.final_cents, price.original_cents);
        let log = self.prices.get(&(appid, price.region))?;
        log.trend(price.region, price.updated?, current)
    }

    /// 這一款在一個商店地區的全部價格紀錄，依時間遞增；第二部分是時鐘曾調快時記的，比現在晚。
    pub fn prices(&self, appid: u32, region: Region, now: i64) -> (&[PricePoint], &[PricePoint]) {
        self.prices
            .get(&(appid, region))
            .map_or((&[], &[]), |log| log.0.split_at(log.until(now).len()))
    }

    fn write(&self, w: Write) {
        if let Some(writer) = &self.writer {
            let _ = writer.tx.send(Job::Write(w));
        }
    }

    /// 請寫入執行緒做 job 並等結果；前面排的寫入會先完成，寫不進去就回傳錯誤。
    fn ask<T>(&self, job: impl FnOnce(Sender<Result<T, JobError>>) -> Job) -> Result<T, String> {
        let writer = self
            .writer
            .as_ref()
            .ok_or_else(|| t!("history.unavailable"))?;
        let (tx, rx) = channel();
        // 執行緒已停止時 send 與 recv 都會失敗，由 recv 回報。
        let _ = writer.tx.send(job(tx));
        rx.recv()
            .map_err(|_| t!("history.stopped"))?
            .map_err(|e| t!("history.error", error = e.text()))
    }

    /// 備份用的全部紀錄。
    pub fn export(&self) -> Result<HistoryRows, String> {
        self.ask(Job::Export)
    }

    /// 合併備份裡的紀錄並存檔；失敗時完全不變。
    pub fn merge(&mut self, rows: HistoryRows) -> Result<(), String> {
        (self.play, self.prices) = self.ask(|reply| Job::Merge(rows, reply))?;
        Ok(())
    }

    /// 取出寫入失敗的訊息。
    pub fn take_errors(&self) -> Vec<String> {
        self.writer
            .as_ref()
            .map(|w| {
                let errors = w.errors.try_iter();
                errors.map(|e| t!("history.not_saved", error = e)).collect()
            })
            .unwrap_or_default()
    }

    /// 等寫入都完成並關閉檔案；之後的紀錄不再存檔。
    pub fn close(&mut self) {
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
                }
            }
            // 要關閉了：最後再試一次。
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

    /// 讀到的時數（appid, 分鐘數），都沒有最後遊玩時間。
    fn totals<const N: usize>(totals: [(u32, u32); N]) -> [Total; N] {
        totals.map(|(appid, minutes)| Total {
            appid,
            minutes,
            last_played: None,
        })
    }

    /// 讀到一款剛玩過的遊戲。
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
        assert_eq!(recent(&[]), None, "沒有紀錄");
        assert_eq!(recent(&[("2026-12-16", 500)]), Some(0), "只有一筆：是基準");
        assert_eq!(
            recent(&[("2026-12-10", 500), ("2026-12-16", 620)]),
            Some(120),
            "視窗前沒有紀錄：用第一筆當基準"
        );
        // 11-17 是近 30 天的第一天，11-16 不是。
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
            "暫時變小再恢復，只算超過原本的部分"
        );
    }

    #[test]
    fn sources_are_compared_only_with_themselves() {
        let mut l = log(
            PlaySource::Local,
            &[("2026-12-01", 100), ("2026-12-10", 160)],
        );
        // 擁有清單含其他電腦的時數：剛出現時多出的 900 分鐘不是這幾天玩的。
        l.record(PlaySource::Owned, totals([(1, 1000)]), day("2026-12-11"));
        assert_eq!(minutes(&l, 1, TODAY), Some(60));
        l.record(PlaySource::Owned, totals([(1, 1090)]), day("2026-12-12"));
        assert_eq!(minutes(&l, 1, TODAY), Some(90), "取增加較多的來源，不相加");
        let PlayStats { bars, games, .. } = l.stats(Period::Days30, day(TODAY));
        assert_eq!((games[0].0, games[0].1.minutes), (1, 90));
        assert_eq!(
            Recent::sum(bars.iter().map(|b| b.gain)).minutes,
            90,
            "和欄位一致"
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
            "只記讀取日期"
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
        // 時鐘曾誤設到 2027-12-16，調回來之後每天多玩 60 分。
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
        assert_eq!(series.last(), Some(&(day("2027-12-16"), 110)), "原紀錄留著");
        assert_eq!(minutes(&l, 1, "2026-12-31"), Some(16 * 60 + 10));
        // 真的到了那一天：舊的那筆比較小，不會多算也不會擋住。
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
        // 時鐘被調到過去：那天已經有真的紀錄，不能蓋掉。
        l.record(PlaySource::Local, totals([(1, 200)]), day("2026-12-01"));
        assert_eq!(l.series, before);
        // 主機板沒電時時鐘會回到好幾年前，這種日期一定是錯的。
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
        // 時鐘調到過去又調回來：最晚的那天還沒過完，要繼續更新。
        l.record(PlaySource::Local, totals([(1, 200)]), day("2026-12-10"));
        assert_eq!(minutes(&l, 1, "2026-12-10"), Some(100));
    }

    #[test]
    fn first_day_is_a_valid_date() {
        let l = log(PlaySource::Local, &[("2026-01-01", 10)]);
        assert_eq!(l.since(), Some(FIRST_DAY));
        let l = log(PlaySource::Local, &[("2025-12-31", 10)]);
        assert_eq!(l.since(), None);
    }

    /// v0.5.0 的資料表；那時還沒有 reads。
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

    /// 建立 v0.5.0 的檔案：帳號 7 的遊戲 1，來源是本機。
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
        // 同一天重開程式，仍更新當天的紀錄。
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
        // 擁有清單早就有這一款，現在第一次裝到這台電腦。
        l.record(PlaySource::Owned, totals([(1, 840)]), day("2026-12-01"));
        l.record(PlaySource::Local, totals([(2, 5)]), day("2026-12-01"));
        l.record(PlaySource::Local, played(1, 900, TODAY), day(TODAY));
        assert_eq!(minutes(&l, 1, TODAY), Some(60));
        // 同一天先看到 0，再玩：時數仍算在今天。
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
        // 另一個來源今天也讀過：從今天以前的時數算起。
        l.record(PlaySource::Owned, totals([(1, 900)]), day(TODAY));
        l.record(PlaySource::Local, played(1, 900, TODAY), day(TODAY));
        assert_eq!(local(&l, 1), (before, 840));
        // 近 30 天的第一天玩過的，才算最近新增的遊戲。
        l.record(PlaySource::Local, played(2, 50, "2026-11-17"), day(TODAY));
        assert_eq!(local(&l, 2), (before, 0));
        l.record(PlaySource::Local, played(3, 50, "2026-11-16"), day(TODAY));
        assert_eq!(local(&l, 3), (before, 50));
    }

    #[test]
    fn earlier_flag_needs_playtime_and_loses_ties() {
        // 隔很久才讀到，但時數變小：沒有增加，就沒有「可能含更早的」。
        let l = log(
            PlaySource::Local,
            &[("2026-10-01", 100), ("2026-12-10", 90)],
        );
        assert_eq!(l.recent(1, day(TODAY)), Some(Recent::default()));
        // 兩個來源一樣多時，用確定在 30 天內的那一個。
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
        // 以前玩的那款之後又玩：只算新增的。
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
        assert_eq!(games, [(2, 60), (1, 35)], "沒玩的不列");
    }

    /// 長條的（第一天, 最後一天, 分鐘數），略過沒玩的。
    fn played_bars(bars: &[Bar]) -> Vec<(String, String, u32)> {
        bars.iter()
            .filter(|b| b.gain.minutes > 0)
            .map(|b| (b.first.to_string(), b.last.to_string(), b.gain.minutes))
            .collect()
    }

    #[test]
    fn longer_periods_group_by_week_and_month_across_years() {
        // 2026-10-01 開始記錄，中間很多天沒開程式。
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
            "第一週不足七天"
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
        assert!(s.games[0].1.earlier, "期間前一天沒有讀");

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
            assert_eq!(b[0].last.succ_opt(), Some(b[1].first), "不漏也不重複");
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
        // 時鐘曾調快：開始記錄那天比今天晚。
        let l = log(PlaySource::Local, &[("2027-12-16", 100)]);
        assert_eq!(l.stats(Period::All, day(TODAY)).bars.len(), 1);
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
        assert_eq!(total(Period::Days30), 90, "擁有清單增加較多");
        assert_eq!(total(Period::All), 520, "本機增加較多");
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
        let units = [31, 32, 183, 184].map(Unit::for_days);
        assert_eq!(units, [Unit::Day, Unit::Week, Unit::Week, Unit::Month]);
        // 天數含頭尾：11-16 到 12-16 是 31 天，多一天就改用週。
        let unit = |start| empty_bars(day(start), day(TODAY)).0;
        assert_eq!(unit("2026-11-16"), Unit::Day);
        assert_eq!(unit("2026-11-15"), Unit::Week);
        // 2028 年是閏年。
        assert_eq!(Unit::Month.last_day(day("2028-02-01")), day("2028-02-29"));
        assert_eq!(Unit::Month.last_day(day("2026-12-31")), day("2026-12-31"));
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
        assert!(!dir.0.join("history.sqlite-wal").exists(), "內容都在主檔裡");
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
                // 視窗的前一天讀過，時數沒變。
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
            "只有一筆不算最低"
        );
        assert_eq!(flags(&[(1, 1000), (2, 1000)]), Some((false, false)), "沒變");
        assert_eq!(flags(&[(1, 1000), (2, 500)]), Some((true, true)), "降價");
        assert_eq!(flags(&[(1, 500), (2, 1000)]), Some((false, false)), "漲價");
        assert_eq!(
            flags(&[(1, 1000), (2, 300), (3, 1000), (4, 500)]),
            Some((false, true)),
            "降價，但不是最低"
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
            "漲價後再降回最低"
        );
        assert_eq!(flags(&[(1, 1000), (2, 0)]), Some((true, true)), "改成免費");
    }

    #[test]
    fn price_from_the_future_is_not_the_current_one() {
        const YEAR: i64 = 365 * 86_400;
        let flags = |prices: &[(i64, u64)]| trend(prices).map(|t| (t.at_low, t.dropped));
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 268)]),
            Some((false, false)),
            "目前是原價"
        );
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 268), (3, 100)]),
            Some((false, true)),
            "真的降價，但看過更低的"
        );
        assert_eq!(
            flags(&[(1, 268), (YEAR, 80), (2, 80)]),
            Some((true, true)),
            "調回正確時間後仍在特價"
        );
        // 時鐘只往回調一點：仍是最新的價格。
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
            "不到一天：仍是最新的，排在後面"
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
        // 紀錄比現在晚：時鐘稍微往回調，這是新的價格。
        h.record_prices([(1, price(3000, 800))], 3000);
        assert_eq!(count(&h), 3);
        // 之後時鐘追上了，同一次抓取再送來也不再記。
        h.record_prices([(1, price(3000, 800))], 9000);
        assert_eq!(count(&h), 3);
        // 同一次抓取，即使有比現在晚的紀錄。
        h.record_prices([(1, price(100, 1000))], 200);
        assert_eq!(count(&h), 3);
    }

    #[test]
    fn repeated_price_does_not_hide_a_drop() {
        // 合併兩台電腦的紀錄後，同一個價格可能連續出現兩次。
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
        // 原價 1000 的特價 500 變成常態價：要付的錢沒變。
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
        // 沒有抓取時間的。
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
        // 售價沒變、原價變了也要記。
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
            assert!(problems[0].contains("歷史紀錄檔損毀"), "{problems:?}");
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
            assert!(errors[0].contains("歷史紀錄存檔失敗"), "{errors:?}");
            assert!(h.play(7).is_some());
        });
    }

    /// 讓 table 寫不進去，直到回傳的連線執行 DROP TRIGGER no。
    fn block(path: &Path, table: &str) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER no BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(ABORT, '磁碟已滿'); END"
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
        assert!(err.contains("磁碟已滿"), "缺紀錄時不能當成完整的：{err}");
        let before = minutes(h.play(7).unwrap(), 1, TODAY);
        assert!(h.merge(HistoryRows::default()).is_err());
        assert_eq!(minutes(h.play(7).unwrap(), 1, TODAY), before, "畫面不變");

        other.execute_batch("DROP TRIGGER no").unwrap();
        // 時數和記憶體裡的相同，這次只寫讀取日期。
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

    /// 備份檔的日期只收 YYYY-MM-DD：資料庫依文字排序。
    #[test]
    fn backup_dates_have_one_format() {
        let read = |day: &str| {
            let json = format!(r#"{{"account":7,"source":"local","day":"{day}"}}"#);
            serde_json::from_str::<ReadRow>(&json).map(|r| r.day)
        };
        assert_eq!(read(TODAY).unwrap(), day(TODAY));
        // chrono 讀得懂後面這幾種，但文字不同。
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
                "歷史紀錄：有紀錄還沒寫入（no such table: playtime），請稍後再試",
                "歷史紀錄存檔失敗，稍後會重試：no such table: playtime",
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
            ["歷史紀錄檔無法使用", "歷史紀錄的寫入執行緒已停止"]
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
        assert_eq!(with_lang(Lang::ZhTw, error), "日期不對：2026-1-1");
    }
}
