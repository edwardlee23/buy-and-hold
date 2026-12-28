//! SQLite cache: holds the raw JSON strings of each source and failure records.

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::fetch::parse::{library_to_keep, parse_owned_games, parse_players};
use crate::i18n::Lang;
use crate::region::Region;
use crate::system;
use crate::t;
use crate::thumbs::{CoverFrom, Picture};
use crate::userdb::{self, Leftovers};

/// Error when opening the cache.
#[derive(thiserror::Error, Debug)]
pub enum CacheError {
    CreateDir(PathBuf, std::io::Error),
    Sqlite(#[from] rusqlite::Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::CreateDir(path, e) => f.write_str(&t!(
                "cache.folder_not_created",
                path = path.display(),
                error = e
            )),
            Self::Sqlite(e) => e.fmt(f),
        }
    }
}

/// Where the cache is. The UI decides and hands it to the worker, so both read and write the same data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheLocation {
    /// The cache.sqlite file.
    File(PathBuf),
    /// Temporary cache when the file cannot be opened: a named shared in-memory database, with one connection each for the UI and the worker.
    SharedMemory(String),
}

impl CacheLocation {
    /// A new temporary cache location; the name holds the process ID and a sequence number, so it differs every time within one process.
    pub fn new_shared_memory() -> CacheLocation {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        CacheLocation::SharedMemory(format!("scs-temp-cache-{}-{n}", std::process::id()))
    }

    /// Opens a connection to this location.
    pub fn open(&self) -> Result<Cache, CacheError> {
        match self {
            CacheLocation::File(path) => Cache::open(path),
            CacheLocation::SharedMemory(name) => Ok(Cache::open_shared_memory(name)?),
        }
    }
}

/// Data source; maps to a stable TEXT value in the database.
/// A source with texts is kept once per language, each with its own age and failures.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// One game from IStoreBrowseService/GetItems (name, type, release date, rating, images, tags).
    StoreItems(Lang),
    /// The same in the user's store region, for a game that Steam does not have in Taiwan's.
    /// Never asked for with Taiwan: that is StoreItems.
    RegionItems(Region, Lang),
    AppDetails(Lang),
    Reviews(Lang),
    /// IStoreService/GetTagList; appid is always 0. The English one also converts English tag filters in old settings.
    TagList(Lang),
    /// One game's GetNumberOfCurrentPlayers reply, also when Steam has no count for it.
    Players,
    /// GetItems for the price of one game only (a game on the wishlist that is not owned), in a
    /// store region. The same for every language.
    Price(Region),
    /// Reply of IWishlistService/GetWishlist; the appid column holds the account's 32-bit accountid.
    Wishlist,
    /// One account's (32-bit accountid) GetPlayerAchievements reply.
    Achievements(u32, Lang),
    /// One game's GetGlobalAchievementPercentagesForApp reply, the same for every language and
    /// account; also when Steam has no rates for it.
    AchievementRates,
    /// One game's GetNewsForApp reply (only its developer's own announcements), the same for every
    /// language and account; also when it has none.
    News,
    /// One game's GetDLCForAppsSolr reply (the appids of its DLC), the same for every language and
    /// account; also when it has none.
    Dlc,
    /// Under a game's appid: the store data of its DLC, asked for in batches of GetItems, could not
    /// be fetched; only failure records. The store data itself is in StoreItems.
    DlcNames(Lang),
    /// Games where one account's achievement request answered "not public"; only failure records. Kept apart from failures for other reasons,
    /// so only these can be expired once the user makes the profile public.
    AchievementsPrivate(u32),
    /// One account's (32-bit accountid) last GetOwnedGames reply, under appid 0, for readers that
    /// cannot fetch it (bnh). The app fetches it again at every start all the same. Never holds the key.
    Owned(u32),
    /// One account's (32-bit accountid) friends, under appid 0: only their accountids and names, not
    /// Steam's reply, which tells more about them (see friends_to_keep).
    Friends(u32),
}

impl Source {
    /// Cache lifetime in seconds: appdetails and the tag list 30 days, GetItems, reviews, achievements and DLC lists 7 days (GetItems includes reviews),
    /// the wishlist, the news and how many players have each achievement 1 day, prices 6 hours (they change fast), the number of players now 1 hour (see lifetime).
    pub fn ttl_secs(self) -> i64 {
        match self {
            Source::AppDetails(_) | Source::TagList(_) => 30 * 86_400,
            Source::StoreItems(_)
            | Source::RegionItems(..)
            | Source::Reviews(_)
            | Source::Achievements(..)
            | Source::AchievementsPrivate(_)
            | Source::Dlc
            | Source::DlcNames(_) => 7 * 86_400,
            Source::Wishlist
            | Source::Owned(_)
            | Source::Friends(_)
            | Source::AchievementRates
            | Source::News => 86_400,
            Source::Price(_) => 6 * 3_600,
            Source::Players => 3_600,
        }
    }

    /// How long this content holds, in seconds. As ttl_secs, but the answer that Steam has no
    /// number of players for a game holds 1 day: that seldom changes.
    fn lifetime(self, body: &str) -> i64 {
        match self {
            Source::Players if matches!(parse_players(body), Ok(None)) => 86_400,
            _ => self.ttl_secs(),
        }
    }

    /// How long this content holds for the table, in seconds (see Cache::due). As lifetime, but news
    /// 7 days: the table takes only the date of the last update from it, for many games.
    fn table_lifetime(self, body: &str) -> i64 {
        match self {
            Source::News => 7 * 86_400,
            _ => self.lifetime(body),
        }
    }

    /// How long a failure record holds, in seconds: 1 day, but no longer than the data would. The
    /// news, the DLC list, the names in it and how many players have each achievement 1 hour: they are asked for one
    /// game at a time, when shown.
    pub fn failure_secs(self) -> i64 {
        match self {
            Source::AchievementRates | Source::News | Source::Dlc | Source::DlcNames(_) => 3_600,
            _ => FAILURE_TTL_SECS.min(self.ttl_secs()),
        }
    }

    /// The stable text value stored in the database.
    fn as_str(self) -> Cow<'static, str> {
        match self {
            Source::StoreItems(lang) => with_language("store_items", lang),
            Source::RegionItems(region, lang) => {
                with_language(format!("store_items_{}", region.code()), lang)
            }
            Source::AppDetails(lang) => with_language("appdetails", lang),
            // v2: records left by the old appreviews endpoint (retired 2026-10-22) are no longer read.
            Source::Reviews(lang) => with_language("reviews_v2", lang),
            Source::TagList(lang) => format!("tag_list_{}", lang.steam()).into(),
            // Taiwan has no suffix: before there were other regions every price was from there.
            Source::Price(Region::Tw) => "price".into(),
            Source::Price(region) => format!("price:{}", region.code()).into(),
            Source::Players => "players".into(),
            Source::Wishlist => "wishlist".into(),
            Source::Achievements(accountid, lang) => {
                with_language(format!("achievements_{accountid}"), lang)
            }
            Source::AchievementRates => "achievement_rates".into(),
            // Not "news": that was the source removed in 2026-12, which init deletes.
            Source::News => "game_news".into(),
            Source::Dlc => "dlc".into(),
            Source::DlcNames(lang) => with_language("dlc_names", lang),
            Source::AchievementsPrivate(accountid) => {
                format!("achievements_private_{accountid}").into()
            }
            Source::Owned(accountid) => format!("{OWNED_PREFIX}{accountid}").into(),
            Source::Friends(accountid) => format!("{FRIENDS_PREFIX}{accountid}").into(),
        }
    }
}

/// The start of every account's `Source::Owned` value.
const OWNED_PREFIX: &str = "owned_";
/// The start of every account's `Source::Friends` value.
const FRIENDS_PREFIX: &str = "friend_list_";

/// Traditional Chinese has no suffix: before there were other languages everything was in it, and
/// those records stay valid.
fn with_language(name: impl Into<Cow<'static, str>>, lang: Lang) -> Cow<'static, str> {
    let name = name.into();
    match lang {
        Lang::ZhTw => name,
        _ => format!("{name}:{}", lang.code()).into(),
    }
}

/// Where the failed download of a cover is noted in entries. None: in thumb_failures, the table
/// from before there were other languages. Taiwan has no suffix, as for the store data.
fn thumb_source(picture: Picture, from: CoverFrom) -> Option<Cow<'static, str>> {
    match (picture, from) {
        (Picture::Shared, CoverFrom::Fixed) => Some("thumb_fixed".into()),
        (Picture::Shared, CoverFrom::Store(Region::Tw)) => Some("thumb".into()),
        (Picture::Shared, CoverFrom::Store(region)) => {
            Some(format!("thumb_shared_{}", region.code()).into())
        }
        (Picture::Of(lang), CoverFrom::Store(region)) if region != Region::Tw => {
            Some(with_language(format!("thumb_{}", region.code()), lang))
        }
        (Picture::Of(Lang::ZhTw), _) => None,
        (Picture::Of(lang), _) => Some(with_language("thumb", lang)),
    }
}

/// How long a failure record holds, in seconds (1 day); less for some data (see Source::failure_secs).
pub const FAILURE_TTL_SECS: i64 = 86_400;
/// The user_version of a cache file without old content in its free space.
const CLEAN_VERSION: i64 = 1;
/// Cache lifetime of friends' game libraries in seconds (1 day).
pub const FRIEND_TTL_SECS: i64 = 86_400;

/// Timestamp `t` is still valid only when it is less than `ttl` seconds before `now`.
/// A `t` in the future (the clock ran fast at fetch time and was set back later) always counts as expired, so nothing waits for the clock to catch up before refetching or retrying.
fn within(t: i64, now: i64, ttl: i64) -> bool {
    t <= now && now - t < ttl
}

/// Query result.
#[derive(Debug, PartialEq, Eq)]
pub enum Cached {
    Fresh(String),
    Stale(String),
    FailedRecently,
    Missing,
}

/// The columns body, fetched_at and failed_at of a row in entries.
struct Record(Option<String>, Option<i64>, Option<i64>);

impl Record {
    /// Order of checks: recent failure, then fresh, then stale, then no data. The content is fresh
    /// for as long as lifetime says.
    fn state(self, src: Source, now: i64, lifetime: fn(Source, &str) -> i64) -> Cached {
        let Record(body, fetched_at, failed_at) = self;
        if failed_at.is_some_and(|t| within(t, now, src.failure_secs())) {
            return Cached::FailedRecently;
        }
        match (body, fetched_at) {
            // A negative fetch time: expire_app marked it as needing a refetch.
            (Some(b), Some(t)) if t >= 0 && within(t, now, lifetime(src, &b)) => Cached::Fresh(b),
            (Some(b), _) => Cached::Stale(b),
            _ => Cached::Missing,
        }
    }
}

/// What Cache::due finds, each game with the fetch time of what is stored.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Due {
    /// To be asked for now, in this order.
    pub games: Vec<(u32, Option<i64>)>,
    /// Not to be asked for yet, as the last request failed. What is stored gets old all the same.
    pub failed_recently: Vec<(u32, Option<i64>)>,
}

/// What is stored of a source in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub lang: Lang,
    pub body: String,
    pub fetched_at: i64,
}

pub struct Cache {
    conn: Connection,
    /// Files a read-only connection made; after conn, so they are removed once it is closed.
    _leftovers: Option<Leftovers>,
}

impl Cache {
    /// Opens (creating it if needed) the file database; a missing parent folder is created too.
    /// A damaged file is deleted and replaced with a new one: kept in place, it would have everything
    /// fetched again at every start. All of it can be fetched again, so no copy is kept, which would
    /// hold what is known about friends after the API key was deleted, and a full check of the
    /// content is not worth its time.
    pub fn open(path: &Path) -> Result<Cache, CacheError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            system::create_private_dir(parent)
                .map_err(|e| CacheError::CreateDir(parent.to_path_buf(), e))?;
        }
        delete_old_backup(path);
        let damaged = match Self::open_file(path) {
            Err(e) if userdb::is_corrupt(&e) => e,
            opened => return Ok(opened?),
        };
        // Not deleted while another program has it open: it stays, and so does the error.
        if delete_damaged(path).is_err() {
            return Err(damaged.into());
        }
        Ok(Self::open_file(path)?)
    }

    fn open_file(path: &Path) -> rusqlite::Result<Cache> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // What is deleted or replaced is overwritten with zeros: friends' names and libraries must
        // not stay in the free space of the file.
        conn.pragma_update(None, "secure_delete", "ON")?;
        let cache = Self::init(conn)?;
        // The cache works without it, and the next start tries again.
        let _ = cache.clean_free_space_once();
        Ok(cache)
    }

    /// Versions up to 1.7.0 left the content of what they deleted in the free space of the file.
    /// Writes the file anew without it, once: user_version tells that it was done.
    fn clean_free_space_once(&self) -> rusqlite::Result<()> {
        let version: i64 = (self.conn).query_row("PRAGMA user_version", (), |r| r.get(0))?;
        if version >= CLEAN_VERSION {
            return Ok(());
        }
        self.conn.execute_batch("VACUUM")?;
        self.conn
            .pragma_update(None, "user_version", CLEAN_VERSION)?;
        self.empty_wal();
        Ok(())
    }

    /// Moves the write-ahead log into the file and empties it, as it still holds the pages from
    /// before a deletion. It does not while another connection reads for longer than SQLite waits;
    /// then the log goes when the last connection closes.
    fn empty_wal(&self) {
        let _ = (self.conn).query_row("PRAGMA wal_checkpoint(TRUNCATE)", (), |_| Ok(()));
    }

    /// Opens an existing cache file for reading only: no folder, file, table or -wal file is
    /// created, nothing is written, and it can be read while the app writes to it.
    pub fn open_read_only(path: &Path) -> rusqlite::Result<Cache> {
        let (conn, leftovers) = userdb::open_read_only(path)?;
        Ok(Cache {
            conn,
            _leftovers: Some(leftovers),
        })
    }

    /// Whether all of the file can be read, for a reader: SQLite opens any file, and a row that it
    /// cannot read looks like one that was never fetched.
    pub fn check(&self) -> rusqlite::Result<()> {
        userdb::quick_check(&self.conn)?;
        // A file without the table is one that the app has not finished making.
        (self.conn).query_row(
            "SELECT count(*) FROM (SELECT 1 FROM entries LIMIT 1)",
            (),
            |_| Ok(()),
        )
    }

    pub fn open_in_memory() -> rusqlite::Result<Cache> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Opens a named shared in-memory database: connections opened by the same name within one process see the same data.
    /// The data is gone when the last connection closes.
    pub fn open_shared_memory(name: &str) -> rusqlite::Result<Cache> {
        let uri = format!("file:{name}?mode=memory&cache=shared");
        let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(uri, flags)?;
        // The shared cache uses table locks: while another connection reads, a write fails at once (SQLITE_LOCKED, no waiting).
        // Reading without taking locks keeps it from blocking writes; every write is a single statement, also in write_if, so reading uncommitted data does no harm. A write that meets write_if fails, and is reported.
        conn.pragma_update(None, "read_uncommitted", true)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> rusqlite::Result<Cache> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (
                appid INTEGER NOT NULL,
                source TEXT NOT NULL,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL,
                PRIMARY KEY (appid, source)
            );
            CREATE TABLE IF NOT EXISTS thumb_failures (
                appid INTEGER PRIMARY KEY,
                failed_at INTEGER NOT NULL
            );
            -- Friends' game libraries (parse::library_to_keep), keyed by 32-bit accountid.
            CREATE TABLE IF NOT EXISTS friend_games (
                accountid INTEGER PRIMARY KEY,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL
            );
            -- Records left by the old appreviews endpoint (retired 2026-10-22), the first news source (replaced by
            -- appinfo since 2026-12-07; the present one is called game_news) and the SteamSpy source (replaced by official tag IDs) are no longer read; delete them so they take no space.
            DELETE FROM entries WHERE source IN ('reviews', 'news', 'steamspy');",
        )?;
        reduce_libraries(&conn)?;
        Ok(Cache {
            conn,
            _leftovers: None,
        })
    }

    /// Order of checks: recent failure, then fresh, then stale, then no data.
    pub fn get(&self, appid: u32, src: Source, now: i64) -> rusqlite::Result<Cached> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT body, fetched_at, failed_at FROM entries WHERE appid = ?1 AND source = ?2",
            )?
            .query_row((appid, src.as_str()), |r| {
                Ok(Record(r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        Ok(row.map_or(Cached::Missing, |record| {
            record.state(src, now, Source::lifetime)
        }))
    }

    /// Those of these games whose data from a source is to be fetched now for the table, with the
    /// fetch time of what is stored: first the ones with nothing stored, in the order given, then the oldest.
    /// Those whose last request failed come after all others, so they do not hold them up; those that
    /// failed too recently to be asked again are listed apart.
    pub fn due(&self, src: Source, appids: &[u32], now: i64) -> rusqlite::Result<Due> {
        let list = serde_json::json!(appids).to_string();
        let mut stmt = self.conn.prepare_cached(
            "SELECT game.value, body, fetched_at, failed_at
             FROM json_each(?1) AS game
             LEFT JOIN entries ON appid = game.value AND source = ?2
             ORDER BY game.key",
        )?;
        let rows = stmt.query_map((list, src.as_str()), |r| {
            Ok((r.get(0)?, Record(r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        let mut due = Vec::new();
        let mut failed_recently = Vec::new();
        for row in rows {
            let (appid, record) = row?;
            let fetched_at = record.1.map(i64::abs);
            let failed = record.2.is_some();
            match record.state(src, now, Source::table_lifetime) {
                Cached::Missing | Cached::Stale(_) => due.push((failed, fetched_at, appid)),
                Cached::FailedRecently => failed_recently.push((appid, fetched_at)),
                Cached::Fresh(_) => {}
            }
        }
        due.sort_by_key(|&(failed, fetched_at, _)| (failed, fetched_at));
        Ok(Due {
            games: (due.into_iter())
                .map(|(_, fetched_at, appid)| (appid, fetched_at))
                .collect(),
            failed_recently,
        })
    }

    /// Makes everything of a source this much older, as if the time had gone by.
    #[cfg(test)]
    pub fn age_for_test(&self, src: Source, secs: i64) {
        self.conn
            .execute(
                "UPDATE entries SET fetched_at = fetched_at - ?2, failed_at = failed_at - ?2
                 WHERE source = ?1",
                (src.as_str(), secs),
            )
            .unwrap();
    }

    /// Reads only the stored content, ignoring failure records and age (for display; whether to refetch is still decided by get).
    pub fn body(&self, appid: u32, src: Source) -> rusqlite::Result<Option<String>> {
        let body: Option<Option<String>> = self
            .conn
            .prepare_cached("SELECT body FROM entries WHERE appid = ?1 AND source = ?2")?
            .query_row((appid, src.as_str()), |r| r.get(0))
            .optional()?;
        Ok(body.flatten())
    }

    /// The stored content when it was fetched less than max_age seconds before now, ignoring
    /// failure records. For data that says nothing once it is old, such as who is playing now.
    pub fn recent_body(
        &self,
        appid: u32,
        src: Source,
        max_age: i64,
        now: i64,
    ) -> rusqlite::Result<Option<String>> {
        let row: Option<(String, i64)> = self
            .conn
            .prepare_cached(
                "SELECT body, ABS(fetched_at) FROM entries
                 WHERE appid = ?1 AND source = ?2 AND body IS NOT NULL",
            )?
            .query_row((appid, src.as_str()), |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row.and_then(|(body, at)| within(at, now, max_age).then_some(body)))
    }

    /// What is stored of a source in every language that has it, whatever its age and failures:
    /// first lang, then the others in the order in which they stand in for it. `of` is the
    /// source in a language, such as `Source::StoreItems`.
    pub fn in_langs(
        &self,
        appid: u32,
        of: impl Fn(Lang) -> Source,
        lang: Lang,
    ) -> rusqlite::Result<Vec<Stored>> {
        let keys = lang.fallbacks().map(|l| of(l).as_str());
        let [a, b, c, d, e] = &keys;
        let mut rows: Vec<(String, String, i64)> = self
            .conn
            .prepare_cached(
                "SELECT source, body, ABS(fetched_at) FROM entries
                 WHERE appid = ?1 AND source IN (?2, ?3, ?4, ?5, ?6) AND body IS NOT NULL",
            )?
            .query_map((appid, a, b, c, d, e), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(lang
            .fallbacks()
            .into_iter()
            .zip(&keys)
            .filter_map(|(lang, key)| {
                let i = rows.iter().position(|(source, ..)| source == key)?;
                let (_, body, fetched_at) = rows.swap_remove(i);
                Some(Stored {
                    lang,
                    body,
                    fetched_at,
                })
            })
            .collect())
    }

    /// All content one source has stored, every language included: (appid, content, fetch time), ignoring failure records and age.
    pub fn bodies(&self, of: impl Fn(Lang) -> Source) -> rusqlite::Result<Vec<(u32, String, i64)>> {
        let keys = Lang::ALL.map(|l| of(l).as_str());
        self.conn
            .prepare(
                "SELECT appid, body, ABS(fetched_at) FROM entries
                 WHERE source IN (?1, ?2, ?3, ?4, ?5) AND body IS NOT NULL",
            )?
            .query_map(keys, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }

    /// Fetch time (Unix seconds) of the successful content; None when there is none.
    pub fn fetched_at(&self, appid: u32, src: Source) -> rusqlite::Result<Option<i64>> {
        let t: Option<Option<i64>> = self
            .conn
            .prepare_cached(
                "SELECT ABS(fetched_at) FROM entries WHERE appid = ?1 AND source = ?2 AND body IS NOT NULL",
            )?
            .query_row((appid, src.as_str()), |r| r.get(0))
            .optional()?;
        Ok(t.flatten())
    }

    /// Writes successful content and clears the failure record.
    pub fn put_ok(&self, appid: u32, src: Source, body: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO entries (appid, source, body, fetched_at, failed_at)
             VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(appid, source) DO UPDATE SET
                body = excluded.body, fetched_at = excluded.fetched_at, failed_at = NULL",
            (appid, src.as_str(), body, now),
        )?;
        Ok(())
    }

    /// Deletes one source's record (content and failure time).
    pub fn remove(&self, appid: u32, src: Source) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM entries WHERE appid = ?1 AND source = ?2",
            (appid, src.as_str()),
        )?;
        Ok(())
    }

    /// Records only the failure time, without overwriting existing successful content.
    pub fn put_failed(&self, appid: u32, src: Source, now: i64) -> rusqlite::Result<()> {
        self.put_failed_as(appid, &src.as_str(), now)
    }

    fn put_failed_as(&self, appid: u32, source: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO entries (appid, source, failed_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(appid, source) DO UPDATE SET failed_at = excluded.failed_at",
            (appid, source, now),
        )?;
        Ok(())
    }

    /// Forgets that the last request failed, as nothing is known from it; the content stays.
    pub fn clear_failure(&self, appid: u32, src: Source) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET failed_at = NULL WHERE appid = ?1 AND source = ?2",
            (appid, src.as_str()),
        )?;
        Ok(())
    }

    /// Deletes the owned lists of every account and what is known about friends (the API key that
    /// fetched them was deleted).
    pub fn remove_key_lists(&self) -> rusqlite::Result<()> {
        self.remove_lists(OWNED_PREFIX)?;
        self.remove_friends()
    }

    /// Deletes the friend lists of every account and the friends' libraries, failures included, so
    /// that nothing of them stays in the files either.
    pub fn remove_friends(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM friend_games", ())?;
        self.remove_lists(FRIENDS_PREFIX)?;
        self.empty_wal();
        Ok(())
    }

    /// Writes unless `wanted` says no; returns whether it wrote. `wanted` is asked while this
    /// connection has the lock for writing. So when another thread first makes it say no and then
    /// deletes, either nothing is written or the deletion comes after the write.
    pub fn write_if(
        &self,
        wanted: impl FnOnce() -> bool,
        write: impl FnOnce(&Self) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<bool> {
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if !wanted() {
            return Ok(false);
        }
        write(self)?;
        transaction.commit()?;
        Ok(true)
    }

    fn remove_lists(&self, prefix: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM entries WHERE source GLOB ?1 || '*'", (prefix,))?;
        Ok(())
    }

    /// Makes all failure records of one source count as expired; the content stays. The time is made
    /// negative instead of cleared (as in expire_app), so failures still tells which ones failed.
    pub fn expire_failures(&self, src: Source) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET failed_at = -ABS(failed_at) WHERE source = ?1",
            (src.as_str(),),
        )?;
        Ok(())
    }

    /// Everything whose last request to one source failed, however long ago, with the time.
    pub fn failures(&self, src: Source) -> rusqlite::Result<HashMap<u32, i64>> {
        self.conn
            .prepare(
                "SELECT appid, ABS(failed_at) FROM entries
                 WHERE source = ?1 AND failed_at IS NOT NULL",
            )?
            .query_map((src.as_str(),), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// For tests: every later write fails, reads work as usual.
    #[cfg(test)]
    pub fn fail_writes_for_test(&self) {
        self.conn
            .execute_batch(
                "CREATE TEMP TRIGGER no_insert BEFORE INSERT ON main.entries
                    BEGIN SELECT RAISE(FAIL, 'test: write failed'); END;
                 CREATE TEMP TRIGGER no_update BEFORE UPDATE ON main.entries
                    BEGIN SELECT RAISE(FAIL, 'test: write failed'); END;",
            )
            .unwrap();
    }

    /// For tests: the next write here finds the file locked by `other`, another connection to it.
    /// While it waits, `other` lets go of the lock and `meanwhile` runs.
    #[cfg(test)]
    pub fn delay_write_for_test(
        &mut self,
        other: Cache,
        meanwhile: impl Fn(&Cache) + Send + 'static,
    ) {
        other.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let wait = move |_| {
            if !other.conn.is_autocommit() {
                other.conn.execute_batch("COMMIT").unwrap();
                meanwhile(&other);
            }
            true
        };
        self.conn.busy_handler(Some(wait)).unwrap();
    }

    /// For tests: wraps many writes in one transaction (for building lots of data in measurements).
    #[cfg(test)]
    pub fn batch_for_test(&self, f: impl FnOnce()) {
        self.conn.execute_batch("BEGIN").unwrap();
        f();
        self.conn.execute_batch("COMMIT").unwrap();
    }

    /// For tests: drops the table, so later reads and writes fail.
    #[cfg(test)]
    pub fn fail_reads_for_test(&self) {
        self.conn.execute_batch("DROP TABLE entries;").unwrap();
    }

    /// Notes when the download of a cover failed. A cover that failed says nothing about those of
    /// other languages, nor about one that another place names.
    pub fn put_thumb_failed(
        &self,
        appid: u32,
        picture: Picture,
        from: CoverFrom,
        now: i64,
    ) -> rusqlite::Result<()> {
        if let Some(source) = thumb_source(picture, from) {
            return self.put_failed_as(appid, &source, now);
        }
        self.conn.execute(
            "INSERT INTO thumb_failures (appid, failed_at) VALUES (?1, ?2)
             ON CONFLICT(appid) DO UPDATE SET failed_at = excluded.failed_at",
            (appid, now),
        )?;
        Ok(())
    }

    /// Whether a thumbnail download failed within the failure record's lifetime (1 day); the same rule as failures of other sources.
    pub fn thumb_failed_recently(
        &self,
        appid: u32,
        picture: Picture,
        from: CoverFrom,
        now: i64,
    ) -> rusqlite::Result<bool> {
        let failed_at: Option<Option<i64>> = match thumb_source(picture, from) {
            Some(source) => self
                .conn
                .prepare_cached("SELECT failed_at FROM entries WHERE appid = ?1 AND source = ?2")?
                .query_row((appid, source), |r| r.get(0)),
            None => self
                .conn
                .prepare_cached("SELECT failed_at FROM thumb_failures WHERE appid = ?1")?
                .query_row((appid,), |r| r.get(0)),
        }
        .optional()?;
        Ok(failed_at
            .flatten()
            .is_some_and(|t| within(t, now, FAILURE_TTL_SECS)))
    }

    /// Cache of friends' game libraries; order of checks as in get: recent failure, then fresh (within 1 day), then stale, then no data.
    pub fn get_friend(&self, accountid: u32, now: i64) -> rusqlite::Result<Cached> {
        let row: Option<(Option<String>, Option<i64>, Option<i64>)> = self
            .conn
            .prepare_cached(
                "SELECT body, fetched_at, failed_at FROM friend_games WHERE accountid = ?1",
            )?
            .query_row((accountid,), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((body, fetched_at, failed_at)) = row else {
            return Ok(Cached::Missing);
        };
        if failed_at.is_some_and(|t| within(t, now, FAILURE_TTL_SECS)) {
            return Ok(Cached::FailedRecently);
        }
        Ok(match (body, fetched_at) {
            (Some(b), Some(t)) if within(t, now, FRIEND_TTL_SECS) => Cached::Fresh(b),
            (Some(b), _) => Cached::Stale(b),
            _ => Cached::Missing,
        })
    }

    /// Reads only the stored friend game library, ignoring failure records and age.
    pub fn friend_body(&self, accountid: u32) -> rusqlite::Result<Option<String>> {
        let body: Option<Option<String>> = self
            .conn
            .prepare_cached("SELECT body FROM friend_games WHERE accountid = ?1")?
            .query_row((accountid,), |r| r.get(0))
            .optional()?;
        Ok(body.flatten())
    }

    /// Writes a friend game library (parse::library_to_keep) and clears the failure record.
    pub fn put_friend_ok(&self, accountid: u32, body: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO friend_games (accountid, body, fetched_at, failed_at)
             VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT(accountid) DO UPDATE SET
                body = excluded.body, fetched_at = excluded.fetched_at, failed_at = NULL",
            (accountid, body, now),
        )?;
        Ok(())
    }

    /// Records only the friend game library's failure time, without overwriting existing content.
    pub fn put_friend_failed(&self, accountid: u32, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO friend_games (accountid, failed_at) VALUES (?1, ?2)
             ON CONFLICT(accountid) DO UPDATE SET failed_at = excluded.failed_at",
            (accountid, now),
        )?;
        Ok(())
    }

    /// Marks every source (in every language) of a game as needing a refetch, and clears its thumbnail failure record (for forcing an update of one row).
    /// The content stays: the old data still shows until a fetch succeeds, and nothing is lost when it fails. The fetch time is made negative instead of cleared,
    /// so the update time on screen and the comparison with price records do not disappear; no column is added, so old cache files work as they are.
    /// The wishlist's appid column holds an accountid, not this game, so it is left alone.
    pub fn expire_app(&self, appid: u32) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE entries SET fetched_at = -ABS(fetched_at), failed_at = NULL
             WHERE appid = ?1 AND source != ?2",
            (appid, Source::Wishlist.as_str()),
        )?;
        self.conn
            .execute("DELETE FROM thumb_failures WHERE appid = ?1", (appid,))?;
        Ok(())
    }
}

/// Deletes a damaged cache with its -wal, so the new file does not read it, and its -shm. An error
/// while another copy of the app has the file open, which would go on writing to it: Windows
/// refuses then, and elsewhere only the process with the lock of the data folder may do it.
fn delete_damaged(path: &Path) -> std::io::Result<()> {
    system::lock_data(path.parent().unwrap_or(Path::new("")))?;
    std::fs::remove_file(path)?;
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(userdb::with_suffix(path, suffix));
    }
    Ok(())
}

/// Versions up to 1.7.0 kept the last damaged cache. It is deleted under the same lock; what cannot
/// be deleted now is tried again at the next start.
fn delete_old_backup(path: &Path) {
    let folder = path.parent().unwrap_or(Path::new(""));
    let old = [".bak", ".bak-wal"].map(|suffix| userdb::with_suffix(path, suffix));
    // Mostly there is none, and then no lock is needed.
    for file in old.iter().filter(|file| file.exists()) {
        if system::lock_data(folder).is_ok() {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Up to version 1.5.0 Steam's whole replies were kept as friends' libraries, with the time they
/// played. Only what library_to_keep keeps stays of them.
fn reduce_libraries(conn: &Connection) -> rusqlite::Result<()> {
    let replies: Vec<(i64, String)> = conn
        .prepare("SELECT accountid, body FROM friend_games WHERE body LIKE '{%'")?
        .query_map((), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (accountid, reply) in replies {
        let kept = parse_owned_games(&reply).ok().map(|games| {
            let ids = games.map(|games| games.iter().map(|g| g.appid).collect::<Vec<_>>());
            library_to_keep(ids.as_deref())
        });
        match kept {
            Some(body) => conn.execute(
                "UPDATE friend_games SET body = ?2 WHERE accountid = ?1",
                (accountid, body),
            )?,
            None => conn.execute(
                "DELETE FROM friend_games WHERE accountid = ?1",
                (accountid,),
            )?,
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Where the covers of most tests come from.
    const TAIWAN: CoverFrom = CoverFrom::Store(Region::Tw);

    use rusqlite::StatementStatus;

    use super::*;
    use crate::i18n::{Lang, with_lang};

    const DAY: i64 = 86_400;

    #[test]
    fn prices_are_kept_per_region_and_taiwan_keeps_the_old_key() {
        let c = Cache::open_in_memory().unwrap();
        // Stored before there were regions.
        c.conn
            .execute(
                "INSERT INTO entries (appid, source, body, fetched_at) VALUES (10, 'price', 'tw', 1000)",
                [],
            )
            .unwrap();
        let get = |region| c.get(10, Source::Price(region), 1_000).unwrap();
        assert_eq!(get(Region::Tw), Cached::Fresh("tw".into()));
        for region in &Region::ALL[1..] {
            assert_eq!(get(*region), Cached::Missing, "{region:?}");
        }
        c.put_ok(10, Source::Price(Region::Us), "us", 1_000)
            .unwrap();
        c.put_failed(10, Source::Price(Region::Jp), 1_000).unwrap();
        assert_eq!(get(Region::Us), Cached::Fresh("us".into()));
        assert_eq!(get(Region::Jp), Cached::FailedRecently);
        assert_eq!(get(Region::Tw), Cached::Fresh("tw".into()));
        let keys: std::collections::HashSet<_> =
            Region::ALL.map(|r| Source::Price(r).as_str()).into();
        assert_eq!(keys.len(), Region::ALL.len());
        assert_eq!(Source::Price(Region::De).as_str(), "price:DE");
        for region in Region::ALL {
            assert_eq!(Source::Price(region).ttl_secs(), 6 * 3_600);
        }
    }

    #[test]
    fn price_expires_after_six_hours_and_wishlist_after_a_day() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Price(Region::Tw), "p", 1_000).unwrap();
        c.put_ok(10, Source::Wishlist, "w", 1_000).unwrap();
        let at = |src, t| c.get(10, src, t).unwrap();
        assert!(matches!(
            at(Source::Price(Region::Tw), 1_000 + 6 * 3_600 - 1),
            Cached::Fresh(_)
        ));
        assert!(matches!(
            at(Source::Price(Region::Tw), 1_000 + 6 * 3_600),
            Cached::Stale(_)
        ));
        assert!(matches!(
            at(Source::Wishlist, 1_000 + DAY - 1),
            Cached::Fresh(_)
        ));
        assert!(matches!(
            at(Source::Wishlist, 1_000 + DAY),
            Cached::Stale(_)
        ));
        assert_eq!(
            c.fetched_at(10, Source::Price(Region::Tw)).unwrap(),
            Some(1_000)
        );
        assert_eq!(c.fetched_at(11, Source::Price(Region::Tw)).unwrap(), None);
        c.put_failed(12, Source::Price(Region::Tw), 1_000).unwrap();
        assert_eq!(
            c.fetched_at(12, Source::Price(Region::Tw)).unwrap(),
            None,
            "only a failure record"
        );
    }

    #[test]
    fn expire_failures_touches_only_one_source_and_keeps_the_time() {
        let c = Cache::open_in_memory().unwrap();
        let now = 1_700_000_000;
        let sources = [
            Source::Achievements(1, Lang::ZhTw),
            Source::Achievements(2, Lang::ZhTw),
            Source::StoreItems(Lang::ZhTw),
        ];
        for src in sources {
            c.put_failed(10, src, now).unwrap();
        }
        // The second time changes nothing.
        for _ in 0..2 {
            c.expire_failures(sources[0]).unwrap();
        }
        c.put_ok(11, sources[0], "x", now).unwrap();
        assert_eq!(c.failures(sources[0]).unwrap(), [(10, now)].into());
        assert_eq!(
            sources.map(|src| c.get(10, src, now).unwrap()),
            [
                Cached::Missing,
                Cached::FailedRecently,
                Cached::FailedRecently
            ]
        );
    }

    #[test]
    fn friend_lists_are_kept_a_day_and_go_with_the_key() {
        let c = Cache::open_in_memory().unwrap();
        let fill = || {
            for source in [Source::Friends(1), Source::Friends(2), Source::Owned(1)] {
                c.put_ok(0, source, "x", 1_000).unwrap();
            }
            c.put_ok(10, Source::Players, "x", 1_000).unwrap();
            c.put_friend_ok(111, "[1]", 1_000).unwrap();
            c.put_friend_failed(222, 1_000).unwrap();
        };
        let libraries = || [111, 222].map(|id| c.get_friend(id, 1_000).unwrap());
        let left = || {
            [
                (0, Source::Friends(1)),
                (0, Source::Friends(2)),
                (0, Source::Owned(1)),
                (10, Source::Players),
            ]
            .map(|(id, source)| c.body(id, source).unwrap().is_some())
        };
        fill();
        let at = |t| c.get(0, Source::Friends(1), 1_000 + t).unwrap();
        assert_eq!(at(DAY - 1), Cached::Fresh("x".into()));
        assert_eq!(at(DAY), Cached::Stale("x".into()));
        c.remove_friends().unwrap();
        assert_eq!(left(), [false, false, true, true]);
        assert_eq!(libraries(), [Cached::Missing, Cached::Missing]);
        fill();
        c.remove_key_lists().unwrap();
        assert_eq!(left(), [false, false, false, true]);
        assert_eq!(libraries(), [Cached::Missing, Cached::Missing]);
    }

    /// Up to version 1.5.0 Steam's whole reply was kept, with the time somebody played.
    #[test]
    fn libraries_kept_by_older_versions_are_reduced() {
        let (dir, path) = dir_with_cache("libraries", b"");
        let c = Cache::open(&path).unwrap();
        let reply = r#"{"response":{"game_count":2,"games":[{"appid":40,"playtime_forever":5,"rtime_last_played":1700000000},{"appid":60}]}}"#;
        for (id, body) in [
            (1, reply),
            (2, r#"{"response":{}}"#),
            (3, r#"{"response":{"game_count":0}}"#),
            (4, r#"{"cut off"#),
            (5, "[7]"),
        ] {
            c.put_friend_ok(id, body, 1_000).unwrap();
        }
        drop(c);
        for _ in 0..2 {
            let c = Cache::open(&path).unwrap();
            let fresh = |body: &str| Cached::Fresh(body.into());
            assert_eq!(
                [1, 2, 3, 4, 5].map(|id| c.get_friend(id, 1_000 + DAY - 1).unwrap()),
                [
                    fresh("[40,60]"),
                    fresh("null"),
                    fresh("[]"),
                    Cached::Missing,
                    fresh("[7]")
                ]
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn achievements_are_kept_per_account() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Achievements(1, Lang::ZhTw), "a", 1_000)
            .unwrap();
        c.put_ok(20, Source::Achievements(1, Lang::ZhTw), "b", 1_000)
            .unwrap();
        c.put_ok(10, Source::Achievements(2, Lang::ZhTw), "c", 1_000)
            .unwrap();
        c.put_failed(30, Source::Achievements(1, Lang::ZhTw), 1_000)
            .unwrap();
        let at = |account, t| {
            c.get(10, Source::Achievements(account, Lang::ZhTw), t)
                .unwrap()
        };
        assert_eq!(at(1, 1_000 + 7 * DAY - 1), Cached::Fresh("a".into()));
        assert_eq!(at(1, 1_000 + 7 * DAY), Cached::Stale("a".into()));
        assert_eq!(at(2, 1_000), Cached::Fresh("c".into()));
        assert_eq!(at(3, 1_000), Cached::Missing);
        let mut all = c.bodies(|l| Source::Achievements(1, l)).unwrap();
        all.sort();
        assert_eq!(all, [(10, "a".into(), 1_000), (20, "b".into(), 1_000)]);
    }

    #[test]
    fn force_update_keeps_wishlist_stored_under_same_number() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Price(Region::Tw), "p", 1_000).unwrap();
        c.put_ok(10, Source::Wishlist, "w", 1_000).unwrap();
        c.expire_app(10).unwrap();
        assert_eq!(
            c.get(10, Source::Price(Region::Tw), 1_000).unwrap(),
            Cached::Stale("p".into())
        );
        assert_eq!(
            c.get(10, Source::Wishlist, 1_000).unwrap(),
            Cached::Fresh("w".into())
        );
    }

    #[test]
    fn fresh_then_stale_after_ttl() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::AppDetails(Lang::ZhTw), "{}", 1_000)
            .unwrap();
        let ttl = 30 * DAY;
        assert!(
            matches!(c.get(10, Source::AppDetails(Lang::ZhTw), 1_000 + ttl - 1).unwrap(), Cached::Fresh(b) if b == "{}")
        );
        assert!(
            matches!(c.get(10, Source::AppDetails(Lang::ZhTw), 1_000 + ttl + 1).unwrap(), Cached::Stale(b) if b == "{}")
        );
        assert!(matches!(
            c.get(10, Source::Reviews(Lang::ZhTw), 1_000).unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn failure_suppresses_retry_for_a_day() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(20, Source::Reviews(Lang::ZhTw), 5_000)
            .unwrap();
        assert!(matches!(
            c.get(20, Source::Reviews(Lang::ZhTw), 5_000 + DAY - 1)
                .unwrap(),
            Cached::FailedRecently
        ));
        assert!(matches!(
            c.get(20, Source::Reviews(Lang::ZhTw), 5_000 + DAY + 1)
                .unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn failure_keeps_old_body() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(30, Source::Reviews(Lang::ZhTw), "old", 1_000)
            .unwrap();
        c.put_failed(30, Source::Reviews(Lang::ZhTw), 8 * DAY)
            .unwrap();
        assert!(matches!(
            c.get(30, Source::Reviews(Lang::ZhTw), 8 * DAY + 10)
                .unwrap(),
            Cached::FailedRecently
        ));
        assert!(
            matches!(c.get(30, Source::Reviews(Lang::ZhTw), 9 * DAY + 10).unwrap(), Cached::Stale(b) if b == "old")
        );
    }

    #[test]
    fn body_ignores_failure_and_age() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(c.body(31, Source::Reviews(Lang::ZhTw)).unwrap(), None);
        c.put_failed(31, Source::Reviews(Lang::ZhTw), 100).unwrap();
        assert_eq!(c.body(31, Source::Reviews(Lang::ZhTw)).unwrap(), None);
        c.put_ok(32, Source::Reviews(Lang::ZhTw), "old", 1).unwrap();
        c.put_failed(32, Source::Reviews(Lang::ZhTw), 100).unwrap();
        assert_eq!(
            c.body(32, Source::Reviews(Lang::ZhTw)).unwrap().as_deref(),
            Some("old")
        );
    }

    #[test]
    fn legacy_reviews_rows_are_ignored() {
        let c = Cache::open_in_memory().unwrap();
        c.conn
            .execute(
                "INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews', 'html', 1)",
                (),
            )
            .unwrap();
        c.conn
            .execute(
                "INSERT INTO entries (appid, source, failed_at) VALUES (61, 'reviews', 1)",
                (),
            )
            .unwrap();
        assert!(matches!(
            c.get(60, Source::Reviews(Lang::ZhTw), 2).unwrap(),
            Cached::Missing
        ));
        assert!(matches!(
            c.get(61, Source::Reviews(Lang::ZhTw), 2).unwrap(),
            Cached::Missing
        ));
    }

    #[test]
    fn open_deletes_legacy_reviews_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE entries (
                appid INTEGER NOT NULL,
                source TEXT NOT NULL,
                body TEXT NULL,
                fetched_at INTEGER NULL,
                failed_at INTEGER NULL,
                PRIMARY KEY (appid, source)
            );
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews', 'html', 1);
            INSERT INTO entries (appid, source, failed_at) VALUES (61, 'reviews', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'reviews_v2', 'new', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'news', 'old', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'game_news', 'new', 1);
            INSERT INTO entries (appid, source, body, fetched_at) VALUES (60, 'steamspy', 'old', 1);",
        )
        .unwrap();
        let c = Cache::init(conn).unwrap();
        let count = |src: &str| -> i64 {
            c.conn
                .query_row(
                    "SELECT COUNT(*) FROM entries WHERE source = ?1",
                    (src,),
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            count("reviews"),
            0,
            "rows of the old endpoint should be deleted"
        );
        assert_eq!(count("reviews_v2"), 1, "rows of the new source are kept");
        assert_eq!(
            count("news"),
            0,
            "rows of the removed news source should be deleted"
        );
        assert_eq!(
            c.body(60, Source::News).unwrap().as_deref(),
            Some("new"),
            "the present one has another name"
        );
        assert_eq!(
            count("steamspy"),
            0,
            "rows of the removed SteamSpy source should be deleted"
        );
    }

    #[test]
    fn put_ok_clears_failure() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(40, Source::Reviews(Lang::ZhTw), 100).unwrap();
        c.put_ok(40, Source::Reviews(Lang::ZhTw), "new", 200)
            .unwrap();
        assert!(
            matches!(c.get(40, Source::Reviews(Lang::ZhTw), 300).unwrap(), Cached::Fresh(b) if b == "new")
        );
    }

    #[test]
    fn expire_app_marks_all_sources_for_refetch_and_keeps_bodies() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(50, Source::AppDetails(Lang::ZhTw), "a", 1)
            .unwrap();
        c.put_ok(50, Source::Reviews(Lang::ZhTw), "n", 1).unwrap();
        c.put_ok(51, Source::Reviews(Lang::ZhTw), "other", 1)
            .unwrap();
        c.put_failed(50, Source::Reviews(Lang::ZhTw), 1).unwrap();
        c.put_failed(50, Source::StoreItems(Lang::ZhTw), 1).unwrap();
        c.expire_app(50).unwrap();
        assert_eq!(
            c.get(50, Source::AppDetails(Lang::ZhTw), 2).unwrap(),
            Cached::Stale("a".into())
        );
        assert_eq!(
            c.get(50, Source::Reviews(Lang::ZhTw), 2).unwrap(),
            Cached::Stale("n".into()),
            "the failure record is cleared too, so it is refetched at once"
        );
        assert_eq!(
            c.get(50, Source::StoreItems(Lang::ZhTw), 2).unwrap(),
            Cached::Missing,
            "one with only a failure record has no content to keep"
        );
        assert!(matches!(
            c.get(51, Source::Reviews(Lang::ZhTw), 2).unwrap(),
            Cached::Fresh(_)
        ));
    }

    #[test]
    fn players_expire_after_an_hour_and_an_old_count_is_not_read() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Players, "p", 1_000).unwrap();
        let at = |t| c.get(10, Source::Players, t).unwrap();
        assert_eq!(at(1_000 + 3_599), Cached::Fresh("p".into()));
        assert_eq!(at(1_000 + 3_600), Cached::Stale("p".into()));
        let recent = |id, t| c.recent_body(id, Source::Players, DAY, t).unwrap();
        assert_eq!(recent(10, 1_000 + DAY - 1).as_deref(), Some("p"));
        assert_eq!(recent(10, 1_000 + DAY), None);
        assert_eq!(recent(11, 1_000), None);
        // Marked for a refetch, or failed since: still as old as it is.
        c.expire_app(10).unwrap();
        c.put_failed(10, Source::Players, 1_000).unwrap();
        assert_eq!(recent(10, 1_000).as_deref(), Some("p"));
        assert_eq!(recent(10, 1_000 + DAY), None);
        c.put_failed(12, Source::Players, 1_000).unwrap();
        assert_eq!(recent(12, 1_000), None, "only a failure record");
    }

    const SEVEN_PLAY: &str = r#"{"response":{"player_count":7,"result":1}}"#;
    const NO_COUNT: &str = r#"{"response":{"result":42}}"#;

    /// Steam has no count: that holds a day. A failure holds as long as the data, a day at most.
    #[test]
    fn no_count_holds_a_day_and_a_failure_no_longer_than_the_data() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::Players, NO_COUNT, 1_000).unwrap();
        let at = |id, src, t| c.get(id, src, 1_000 + t).unwrap();
        assert_eq!(
            at(10, Source::Players, DAY - 1),
            Cached::Fresh(NO_COUNT.into())
        );
        assert_eq!(at(10, Source::Players, DAY), Cached::Stale(NO_COUNT.into()));
        for (src, holds) in [
            (Source::Players, 3_600),
            (Source::Price(Region::Tw), 6 * 3_600),
            (Source::Wishlist, DAY),
            (Source::AchievementRates, 3_600),
            (Source::News, 3_600),
            (Source::Dlc, 3_600),
            (Source::DlcNames(Lang::En), 3_600),
            (Source::StoreItems(Lang::En), DAY),
            (Source::RegionItems(Region::Us, Lang::En), DAY),
            (Source::AppDetails(Lang::En), DAY),
        ] {
            c.put_failed(20, src, 1_000).unwrap();
            assert_eq!(at(20, src, holds - 1), Cached::FailedRecently, "{src:?}");
            assert_eq!(at(20, src, holds), Cached::Missing, "{src:?}");
        }
    }

    #[test]
    fn due_lists_what_is_missing_then_the_oldest() {
        let c = Cache::open_in_memory().unwrap();
        let src = Source::Players;
        let now = 10 * DAY;
        for (id, age) in [(1, 3_600), (2, 3_599), (3, 9_000), (4, 5_000)] {
            c.put_ok(id, src, SEVEN_PLAY, now - age).unwrap();
        }
        c.put_ok(5, src, NO_COUNT, now - 9_999).unwrap();
        c.put_failed(6, src, now - 10).unwrap();
        c.put_failed(7, src, now - 3_600).unwrap();
        c.put_ok(8, Source::Wishlist, "another source", now)
            .unwrap();
        // An old count, and a request that failed since.
        c.put_ok(11, src, SEVEN_PLAY, now - 20_000).unwrap();
        c.put_failed(11, src, now - 4_000).unwrap();
        // Asked for again by the user.
        c.put_ok(9, src, SEVEN_PLAY, now - 20).unwrap();
        c.expire_app(9).unwrap();
        let all = [11, 9, 8, 1, 2, 3, 4, 5, 6, 7];
        assert_eq!(
            c.due(src, &all, now).unwrap().games,
            [
                (8, None),
                (3, Some(now - 9_000)),
                (4, Some(now - 5_000)),
                (1, Some(now - 3_600)),
                (9, Some(now - 20)),
                (7, None),
                (11, Some(now - 20_000)),
            ]
        );
        let due = c.due(src, &[2, 1], now).unwrap();
        assert_eq!(due.games, [(1, Some(now - 3_600))]);
        assert_eq!(due.failed_recently, []);
        assert_eq!(c.due(src, &[], now).unwrap(), Due::default());
        // Failed within the hour, with and without an older count.
        c.put_failed(3, src, now - 10).unwrap();
        let due = c.due(src, &[6, 3, 2], now).unwrap();
        assert_eq!(due.games, []);
        assert_eq!(due.failed_recently, [(6, None), (3, Some(now - 9_000))]);
    }

    /// The details show news of a day; for the date in the table a week is new enough.
    #[test]
    fn news_holds_a_day_and_a_week_for_the_table() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(10, Source::News, "{}", 0).unwrap();
        let get = |t| c.get(10, Source::News, t).unwrap();
        assert_eq!(get(DAY - 1), Cached::Fresh("{}".into()));
        assert_eq!(get(DAY), Cached::Stale("{}".into()));
        let due = |t| c.due(Source::News, &[10], t).unwrap().games;
        assert_eq!(due(7 * DAY - 1), []);
        assert_eq!(due(7 * DAY), [(10, Some(0))]);
    }

    /// Thousands of rows are looked up one by one: compiling the SQL each time would take most of it.
    #[test]
    fn single_lookups_compile_their_sql_once() {
        type Lookup = fn(&Cache);
        let lookups: [(&str, Lookup); 7] = [
            (
                "SELECT body, fetched_at, failed_at FROM entries WHERE appid = ?1 AND source = ?2",
                |c| drop(c.get(1, Source::Players, 0).unwrap()),
            ),
            (
                "SELECT body FROM entries WHERE appid = ?1 AND source = ?2",
                |c| drop(c.body(1, Source::Players).unwrap()),
            ),
            (
                "SELECT ABS(fetched_at) FROM entries WHERE appid = ?1 AND source = ?2 AND body IS NOT NULL",
                |c| assert_eq!(c.fetched_at(1, Source::Players).unwrap(), None),
            ),
            (
                "SELECT failed_at FROM entries WHERE appid = ?1 AND source = ?2",
                |c| {
                    assert!(
                        !c.thumb_failed_recently(1, Picture::Shared, TAIWAN, 0)
                            .unwrap()
                    )
                },
            ),
            (
                "SELECT failed_at FROM thumb_failures WHERE appid = ?1",
                |c| {
                    let own = Picture::Of(Lang::ZhTw);
                    assert!(!c.thumb_failed_recently(1, own, TAIWAN, 0).unwrap());
                },
            ),
            (
                "SELECT body, fetched_at, failed_at FROM friend_games WHERE accountid = ?1",
                |c| drop(c.get_friend(1, 0).unwrap()),
            ),
            ("SELECT body FROM friend_games WHERE accountid = ?1", |c| {
                drop(c.friend_body(1).unwrap())
            }),
        ];
        let c = Cache::open_in_memory().unwrap();
        for (sql, lookup) in lookups {
            lookup(&c);
            lookup(&c);
            // Taken from the kept statements when the text is the same; a new one has not run yet.
            let kept = c.conn.prepare_cached(sql).unwrap();
            assert_eq!(kept.get_status(StatementStatus::Run), 2, "{sql}");
        }
    }

    /// The fetch time is the update time on screen, and what price records are compared against.
    #[test]
    fn expire_app_keeps_fetched_at() {
        let c = Cache::open_in_memory().unwrap();
        let now = 1_700_000_000;
        c.put_ok(50, Source::Price(Region::Tw), "p", now).unwrap();
        for _ in 0..2 {
            c.expire_app(50).unwrap();
            assert_eq!(
                c.get(50, Source::Price(Region::Tw), now).unwrap(),
                Cached::Stale("p".into())
            );
            assert_eq!(
                c.fetched_at(50, Source::Price(Region::Tw)).unwrap(),
                Some(now)
            );
        }
        c.put_ok(50, Source::Price(Region::Tw), "q", now + 1)
            .unwrap();
        assert_eq!(
            c.fetched_at(50, Source::Price(Region::Tw)).unwrap(),
            Some(now + 1)
        );
        assert_eq!(
            c.get(50, Source::Price(Region::Tw), now + 1).unwrap(),
            Cached::Fresh("q".into())
        );
    }

    #[test]
    fn thumb_failure_lasts_one_day_and_clears_with_expire_app() {
        let c = Cache::open_in_memory().unwrap();
        assert!(
            !c.thumb_failed_recently(70, Picture::Of(Lang::ZhTw), TAIWAN, 1000)
                .unwrap()
        );
        c.put_thumb_failed(70, Picture::Of(Lang::ZhTw), TAIWAN, 1000)
            .unwrap();
        assert!(
            c.thumb_failed_recently(70, Picture::Of(Lang::ZhTw), TAIWAN, 1000)
                .unwrap()
        );
        assert!(
            c.thumb_failed_recently(
                70,
                Picture::Of(Lang::ZhTw),
                TAIWAN,
                1000 + FAILURE_TTL_SECS - 1
            )
            .unwrap()
        );
        assert!(
            !c.thumb_failed_recently(70, Picture::Of(Lang::ZhTw), TAIWAN, 1000 + FAILURE_TTL_SECS)
                .unwrap()
        );
        assert!(
            !c.thumb_failed_recently(71, Picture::Of(Lang::ZhTw), TAIWAN, 1000)
                .unwrap()
        );
        c.expire_app(70).unwrap();
        assert!(
            !c.thumb_failed_recently(70, Picture::Of(Lang::ZhTw), TAIWAN, 1000)
                .unwrap()
        );
    }

    #[test]
    fn friend_games_last_one_day_and_failure_keeps_body() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(c.get_friend(111, 0).unwrap(), Cached::Missing);
        c.put_friend_ok(111, "games", 1_000).unwrap();
        assert_eq!(
            c.get_friend(111, 1_000 + DAY - 1).unwrap(),
            Cached::Fresh("games".into())
        );
        assert_eq!(
            c.get_friend(111, 1_000 + DAY).unwrap(),
            Cached::Stale("games".into())
        );
        c.put_friend_failed(111, 5 * DAY).unwrap();
        assert_eq!(
            c.get_friend(111, 5 * DAY + 1).unwrap(),
            Cached::FailedRecently
        );
        assert_eq!(
            c.get_friend(111, 6 * DAY + 1).unwrap(),
            Cached::Stale("games".into()),
            "old content is still there after the failure record expires"
        );
        assert_eq!(c.friend_body(111).unwrap().as_deref(), Some("games"));
        assert_eq!(c.friend_body(222).unwrap(), None);
        // Apart from the games' cache: an appid with the same number is not affected, and forcing a game update does not touch friends.
        assert_eq!(
            c.get(111, Source::AppDetails(Lang::ZhTw), 0).unwrap(),
            Cached::Missing
        );
        c.put_friend_ok(111, "games", 6 * DAY).unwrap();
        c.expire_app(111).unwrap();
        assert_eq!(
            c.get_friend(111, 6 * DAY + 1).unwrap(),
            Cached::Fresh("games".into())
        );
    }

    #[test]
    fn future_fetched_at_counts_as_stale() {
        let c = Cache::open_in_memory().unwrap();
        c.put_ok(80, Source::Reviews(Lang::ZhTw), "x", 1_000 + 365 * DAY)
            .unwrap();
        assert_eq!(
            c.get(80, Source::Reviews(Lang::ZhTw), 1_000 + 8 * DAY)
                .unwrap(),
            Cached::Stale("x".into()),
            "a fetch time in the future (clock set back) should count as expired"
        );
    }

    #[test]
    fn shared_memory_is_seen_by_both_connections() {
        // The UI and the worker open a connection each; the UI must read what the worker writes.
        let name = "scs-test-shared-memory";
        let ui = Cache::open_shared_memory(name).unwrap();
        let worker = Cache::open_shared_memory(name).unwrap();
        worker
            .put_ok(10, Source::StoreItems(Lang::ZhTw), "{}", 1)
            .unwrap();
        assert_eq!(
            ui.get(10, Source::StoreItems(Lang::ZhTw), 1).unwrap(),
            Cached::Fresh("{}".into())
        );
    }

    /// While the UI reads, the worker's writes do not fail on table locks.
    #[test]
    fn shared_memory_writes_succeed_while_other_connection_reads() {
        let location = CacheLocation::new_shared_memory();
        let ui = location.open().unwrap();
        let worker = location.open().unwrap();
        let body = "x".repeat(2_000);
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut errors = Vec::new();
            for batch in 0..20 {
                for i in 0..50 {
                    let appid = batch * 50 + i;
                    if let Err(e) = worker.put_ok(appid, Source::StoreItems(Lang::ZhTw), &body, 1) {
                        errors.push(e.to_string());
                    }
                    tx.send(appid).unwrap();
                }
            }
            errors
        });
        let mut unread = 0;
        for appid in rx {
            if ui
                .body(appid, Source::StoreItems(Lang::ZhTw))
                .unwrap()
                .is_none()
            {
                unread += 1;
            }
        }
        let errors = writer.join().unwrap();
        assert!(
            errors.is_empty(),
            "{} games failed to write, first error: {}",
            errors.len(),
            errors[0]
        );
        assert_eq!(
            unread, 0,
            "notified only after writing, so the UI should read them all"
        );
    }

    #[test]
    fn future_failed_at_allows_retry() {
        let c = Cache::open_in_memory().unwrap();
        c.put_failed(81, Source::Reviews(Lang::ZhTw), 1_000 + 365 * DAY)
            .unwrap();
        assert_eq!(
            c.get(81, Source::Reviews(Lang::ZhTw), 1_000 + 2 * DAY)
                .unwrap(),
            Cached::Missing,
            "a failure time in the future (clock set back) should count as past the retry period"
        );
    }

    #[test]
    fn future_thumb_failure_allows_retry() {
        let c = Cache::open_in_memory().unwrap();
        c.put_thumb_failed(82, Picture::Of(Lang::ZhTw), TAIWAN, 1_000 + 365 * DAY)
            .unwrap();
        assert!(
            !c.thumb_failed_recently(82, Picture::Of(Lang::ZhTw), TAIWAN, 1_000 + 2 * DAY)
                .unwrap(),
            "a thumbnail failure time in the future should count as past the retry period"
        );
    }

    #[test]
    fn future_friend_timestamps_count_as_expired() {
        let c = Cache::open_in_memory().unwrap();
        c.put_friend_ok(83, "games", 1_000 + 365 * DAY).unwrap();
        assert_eq!(
            c.get_friend(83, 1_000 + 2 * DAY).unwrap(),
            Cached::Stale("games".into()),
            "a friend game library fetch time in the future should count as expired"
        );
        c.put_friend_failed(84, 1_000 + 365 * DAY).unwrap();
        assert_eq!(
            c.get_friend(84, 1_000 + 2 * DAY).unwrap(),
            Cached::Missing,
            "a friend game library failure time in the future should count as past the retry period"
        );
    }

    #[test]
    fn shared_memory_locations_are_distinct_and_shared() {
        let a = CacheLocation::new_shared_memory();
        let b = CacheLocation::new_shared_memory();
        assert_ne!(a, b, "every temporary cache name made is different");
        let ui = a.open().unwrap();
        let worker = a.open().unwrap();
        let other = b.open().unwrap();
        worker
            .put_ok(11, Source::Reviews(Lang::ZhTw), "r", 1)
            .unwrap();
        assert_eq!(
            ui.get(11, Source::Reviews(Lang::ZhTw), 1).unwrap(),
            Cached::Fresh("r".into()),
            "two connections to the same location share data"
        );
        assert_eq!(
            other.get(11, Source::Reviews(Lang::ZhTw), 1).unwrap(),
            Cached::Missing,
            "different locations do not affect each other"
        );
    }

    #[test]
    fn open_reports_dir_creation_failure() {
        with_lang(Lang::ZhTw, || {
            let dir =
                std::env::temp_dir().join(format!("scs-cache-blocker-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // A plain file takes the parent folder's place, so creating the folder always fails.
            let blocker = dir.join("blocker");
            std::fs::write(&blocker, b"x").unwrap();
            let err = Cache::open(&blocker.join("sub").join("cache.sqlite"))
                .err()
                .expect("should fail");
            let msg = err.to_string();
            std::fs::remove_dir_all(&dir).unwrap();
            assert!(msg.contains("無法建立快取資料夾"), "message: {msg}"); // cjk-ok: zh-TW wording
        });
    }

    #[test]
    fn open_creates_parent_dir_and_persists() {
        let dir = std::env::temp_dir().join(format!("scs-cache-test-{}", std::process::id()));
        let path = dir.join("sub").join("cache.sqlite");
        {
            let c = Cache::open(&path).unwrap();
            c.put_ok(1, Source::AppDetails(Lang::ZhTw), "x", 1).unwrap();
        }
        let c = Cache::open(&path).unwrap();
        assert!(matches!(
            c.get(1, Source::AppDetails(Lang::ZhTw), 2).unwrap(),
            Cached::Fresh(_)
        ));
        drop(c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder of its own for a test, with cache.sqlite as its only file.
    fn dir_with_cache(name: &str, content: &[u8]) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("bnh-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.sqlite");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let files = std::fs::read_dir(dir).unwrap();
        let mut names: Vec<String> = files
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        // Setting a file aside takes the lock of the folder, which is a file on some systems.
        #[cfg(not(windows))]
        names.retain(|name| name != "lock");
        names.sort();
        names
    }

    const GARBAGE: &[u8] = b"this is not an SQLite file, only text that is long enough to be read";

    /// All of it can be fetched again, and it may hold what is known about friends.
    #[test]
    fn a_damaged_file_is_deleted_and_a_new_one_keeps_data() {
        let (dir, path) = dir_with_cache("damaged", GARBAGE);
        let src = Source::StoreItems(Lang::ZhTw);
        std::fs::write(dir.join("cache.sqlite-wal"), GARBAGE).unwrap();
        let c = Cache::open(&path).unwrap();
        c.put_ok(1, src, "x", 1).unwrap();
        drop(c);
        let c = Cache::open(&path).unwrap();
        assert_eq!(c.get(1, src, 2).unwrap(), Cached::Fresh("x".into()));
        drop(c);
        assert_eq!(files_in(&dir), ["cache.sqlite"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Versions up to 1.7.0 kept the last damaged file.
    #[test]
    fn a_damaged_file_kept_by_an_older_version_is_deleted() {
        let (dir, path) = dir_with_cache("old-bak", b"");
        let baks = ["cache.sqlite.bak", "cache.sqlite.bak-wal"].map(|name| dir.join(name));
        for bak in &baks {
            std::fs::write(bak, GARBAGE).unwrap();
        }
        // Not the cache's, and never to be deleted.
        let others = ["notes.sqlite.5.bak", "history.sqlite.5.bak"];
        for name in others {
            std::fs::write(dir.join(name), GARBAGE).unwrap();
        }
        drop(Cache::open_read_only(&path).unwrap());
        assert!(baks.iter().all(|bak| bak.exists()), "a reader deletes none");
        drop(Cache::open(&path).unwrap());
        let mut left = files_in(&dir);
        left.retain(|name| !others.contains(&name.as_str()));
        assert_eq!(left, ["cache.sqlite"]);
        assert_eq!(files_in(&dir).len(), 3);
        // One that cannot be deleted does not keep the cache from opening.
        std::fs::create_dir(&baks[0]).unwrap();
        drop(Cache::open(&path).unwrap());
        assert!(baks[0].exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const FRIEND_NAME: &str = "Invented Friend Name";
    const FRIEND_GAME: &str = "987654321";

    fn put_friends(c: &Cache) {
        let list = format!(r#"[{{"id":7,"name":"{FRIEND_NAME}"}}]"#);
        c.put_ok(0, Source::Friends(1), &list, 1).unwrap();
        c.put_friend_ok(7, &format!("[{FRIEND_GAME}]"), 1).unwrap();
    }

    /// What the files in the folder still hold of the friend.
    fn left_of_friends(dir: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for name in files_in(dir) {
            let bytes = std::fs::read(dir.join(&name)).unwrap();
            for text in [FRIEND_NAME, FRIEND_GAME] {
                if bytes.windows(text.len()).any(|w| w == text.as_bytes()) {
                    found.push(format!("{name}: {text}"));
                }
            }
        }
        found
    }

    /// The worker has the file open too, so closing one connection does not remove the -wal.
    #[test]
    fn nothing_of_deleted_friends_stays_in_the_files() {
        let (dir, path) = dir_with_cache("friends", b"");
        let ui = Cache::open(&path).unwrap();
        let worker = Cache::open(&path).unwrap();
        put_friends(&worker);
        // A longer library is replaced: what it had is not left either.
        let long = format!("[{}{FRIEND_GAME}]", "1234567,".repeat(5_000));
        worker.put_friend_ok(8, &long, 1).unwrap();
        worker.put_friend_ok(8, "[1]", 2).unwrap();
        assert!(!left_of_friends(&dir).is_empty());
        ui.remove_key_lists().unwrap();
        assert_eq!(left_of_friends(&dir), [""; 0], "still open");
        drop((ui, worker));
        assert_eq!(left_of_friends(&dir), [""; 0], "closed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Versions up to 1.7.0 left what they deleted in the free space of the file.
    #[test]
    fn what_older_versions_deleted_is_removed_from_the_file_once() {
        let (dir, path) = dir_with_cache("free-space", b"");
        let c = Cache::open(&path).unwrap();
        c.conn.pragma_update(None, "secure_delete", "OFF").unwrap();
        c.conn.pragma_update(None, "user_version", 0).unwrap();
        put_friends(&c);
        c.put_ok(1, Source::Players, "kept", 1).unwrap();
        c.conn
            .execute_batch("DELETE FROM friend_games; DELETE FROM entries WHERE appid = 0")
            .unwrap();
        drop(c);
        assert!(!left_of_friends(&dir).is_empty());

        let c = Cache::open(&path).unwrap();
        assert_eq!(left_of_friends(&dir), [""; 0]);
        assert_eq!(c.body(1, Source::Players).unwrap().unwrap(), "kept");
        // Free space from now on is empty, so it is left for new data.
        c.put_ok(2, Source::Players, &"x".repeat(50_000), 1)
            .unwrap();
        c.remove(2, Source::Players).unwrap();
        drop(c);
        let c = Cache::open(&path).unwrap();
        let free: i64 = c
            .conn
            .query_row("PRAGMA freelist_count", (), |r| r.get(0))
            .unwrap();
        assert!(free > 0);
        drop(c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_file_in_use_or_opened_for_reading_only_is_left_alone() {
        let (dir, path) = dir_with_cache("in-use", GARBAGE);
        let user = system::use_for_test(&path);
        let err = Cache::open(&path).err().expect("should fail");
        assert!(err.to_string().contains("not a database"), "{err}");
        drop(user);
        let c = Cache::open_read_only(&path).unwrap();
        assert!(c.body(1, Source::Players).is_err());
        drop(c);
        assert_eq!(files_in(&dir), ["cache.sqlite"]);
        assert_eq!(std::fs::read(&path).unwrap(), GARBAGE);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_as_a_whole_is_told() {
        let (dir, path) = dir_with_cache("check", b"");
        let check = || Cache::open_read_only(&path).unwrap().check();
        assert!(check().is_err(), "no table yet");
        let cache = Cache::open(&path).unwrap();
        cache.check().unwrap();
        let body = "x".repeat(100_000);
        cache.put_ok(1, Source::Players, &body, 1).unwrap();
        cache.put_ok(2, Source::Players, "{}", 1).unwrap();
        drop(cache);
        check().unwrap();
        let sound = std::fs::read(&path).unwrap();
        std::fs::write(&path, &sound[..sound.len() / 2]).unwrap();
        assert!(check().is_err(), "cut in half");
        std::fs::write(&path, GARBAGE).unwrap();
        assert!(check().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Nothing is wrong with a file that is locked, or that cannot be written.
    #[test]
    fn a_sound_file_that_cannot_be_opened_is_left_alone() {
        let (dir, path) = dir_with_cache("sound", b"");
        let c = Connection::open(&path).unwrap();
        c.execute_batch("CREATE TABLE t (x)").unwrap();
        drop(c);
        let content = std::fs::read(&path).unwrap();

        let lock = system::hold_for_test(&path, 0);
        assert!(Cache::open(&path).is_err());
        drop(lock);

        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();
        assert!(Cache::open(&path).is_err());
        std::fs::set_permissions(&path, writable).unwrap();

        assert_eq!(files_in(&dir), ["cache.sqlite"]);
        assert_eq!(std::fs::read(&path).unwrap(), content);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors_in_both_languages() {
        let folder = CacheError::CreateDir("a".into(), std::io::Error::other("x"));
        let sqlite = CacheError::Sqlite(rusqlite::Error::InvalidQuery);
        assert_eq!(folder.to_string(), "Could not create the cache folder a: x");
        assert_eq!(
            sqlite.to_string(),
            rusqlite::Error::InvalidQuery.to_string()
        );
        with_lang(Lang::ZhTw, || {
            assert_eq!(folder.to_string(), "無法建立快取資料夾 a：x"); // cjk-ok: zh-TW wording
        });
    }

    /// Written to the database: a change would lose what is stored.
    #[test]
    fn chinese_keeps_the_keys_from_before_there_were_languages() {
        let keys = |lang| {
            [
                Source::StoreItems(lang),
                Source::AppDetails(lang),
                Source::Reviews(lang),
                Source::TagList(lang),
                Source::Achievements(7, lang),
            ]
            .map(|src| src.as_str().into_owned())
        };
        assert_eq!(
            keys(Lang::ZhTw),
            [
                "store_items",
                "appdetails",
                "reviews_v2",
                "tag_list_tchinese",
                "achievements_7"
            ]
        );
        assert_eq!(
            keys(Lang::En),
            [
                "store_items:en",
                "appdetails:en",
                "reviews_v2:en",
                "tag_list_english",
                "achievements_7:en"
            ]
        );
        assert_eq!(
            [Lang::Ja, Lang::De, Lang::Ko].map(|l| keys(l)[0].clone()),
            ["store_items:ja", "store_items:de", "store_items:ko"]
        );
        assert_eq!(Source::AchievementRates.as_str(), "achievement_rates");
        assert_eq!(Source::Dlc.as_str(), "dlc");
        assert_eq!(
            [Lang::ZhTw, Lang::En].map(|l| Source::RegionItems(Region::Us, l).as_str()),
            ["store_items_US", "store_items_US:en"]
        );
        assert_eq!(Source::DlcNames(Lang::En).as_str(), "dlc_names:en");
    }

    /// A file of the previous version, which knew no languages.
    #[test]
    fn old_records_are_fresh_in_chinese_only() {
        let c = Cache::open_in_memory().unwrap();
        c.conn
            .execute_batch(
                "INSERT INTO entries (appid, source, body, fetched_at) VALUES
                     (10, 'store_items', 'i', 1000), (10, 'reviews_v2', 'r', 1000),
                     (0, 'tag_list_tchinese', 'z', 1000), (0, 'tag_list_english', 'e', 1000);
                 INSERT INTO thumb_failures VALUES (10, 1000);",
            )
            .unwrap();
        let at = |appid, src| c.get(appid, src, 1_001).unwrap();
        for (appid, of, body) in [
            (10, Source::StoreItems as fn(Lang) -> Source, "i"),
            (10, Source::Reviews, "r"),
            (0, Source::TagList, "z"),
        ] {
            assert_eq!(at(appid, of(Lang::ZhTw)), Cached::Fresh(body.into()));
            assert_eq!(at(appid, of(Lang::Ja)), Cached::Missing);
        }
        assert_eq!(at(0, Source::TagList(Lang::En)), Cached::Fresh("e".into()));
        let failed = |p| c.thumb_failed_recently(10, p, TAIWAN, 1_001).unwrap();
        assert!(failed(Picture::Of(Lang::ZhTw)));
        assert!(!failed(Picture::Of(Lang::En)) && !failed(Picture::Shared));
    }

    #[test]
    fn languages_are_listed_in_fallback_order() {
        let c = Cache::open_in_memory().unwrap();
        for (lang, at) in [(Lang::Ko, 1), (Lang::ZhTw, 2), (Lang::En, 3), (Lang::De, 4)] {
            c.put_ok(10, Source::StoreItems(lang), lang.code(), at)
                .unwrap();
        }
        c.put_failed(10, Source::StoreItems(Lang::Ja), 5).unwrap();
        c.put_ok(11, Source::StoreItems(Lang::Ja), "another app", 5)
            .unwrap();
        c.put_ok(10, Source::Reviews(Lang::Ja), "another source", 5)
            .unwrap();
        let shown = |lang| -> Vec<(Lang, String, i64)> {
            let stored = c.in_langs(10, Source::StoreItems, lang).unwrap();
            (stored.into_iter().map(|s| (s.lang, s.body, s.fetched_at))).collect()
        };
        let row = |lang: Lang, at| (lang, lang.code().to_owned(), at);
        assert_eq!(
            shown(Lang::Ja),
            [
                row(Lang::En, 3),
                row(Lang::ZhTw, 2),
                row(Lang::De, 4),
                row(Lang::Ko, 1)
            ],
            "what failed is left out"
        );
        assert_eq!(shown(Lang::De)[0], row(Lang::De, 4));
        c.expire_app(10).unwrap();
        assert_eq!(
            shown(Lang::De)[0],
            row(Lang::De, 4),
            "still shown, same time"
        );
        for lang in [Lang::De, Lang::ZhTw] {
            let now = c.get(10, Source::StoreItems(lang), 4).unwrap();
            assert_eq!(now, Cached::Stale(lang.code().into()));
        }
        let mut all = c.bodies(Source::StoreItems).unwrap();
        all.sort();
        assert_eq!(
            all[..2],
            [(10, "de".into(), 4), (10, "en".into(), 3)],
            "every language, with the time it was fetched"
        );
        assert_eq!(all.len(), 5);
    }

    /// Every place that names a cover has a note of its own.
    #[test]
    fn thumb_failures_are_kept_per_place() {
        let places = [
            CoverFrom::Fixed,
            TAIWAN,
            CoverFrom::Store(Region::Us),
            CoverFrom::Store(Region::Jp),
        ];
        for picture in Picture::order(Lang::ZhTw) {
            for from in &places[usize::from(picture != Picture::Shared)..] {
                let c = Cache::open_in_memory().unwrap();
                c.put_thumb_failed(10, picture, *from, 1_000).unwrap();
                for other in Picture::order(Lang::ZhTw) {
                    for place in &places[usize::from(other != Picture::Shared)..] {
                        let failed = c.thumb_failed_recently(10, other, *place, 1_000);
                        let same = (other, place) == (picture, from);
                        assert_eq!(failed.unwrap(), same, "{other:?} {place:?}");
                    }
                }
                c.expire_app(10).unwrap();
                let failed = c.thumb_failed_recently(10, picture, *from, 1_000);
                assert!(!failed.unwrap());
            }
        }
    }

    #[test]
    fn thumb_failures_are_kept_per_picture() {
        let all = Picture::order(Lang::En);
        for failed in all {
            let c = Cache::open_in_memory().unwrap();
            c.put_thumb_failed(10, failed, TAIWAN, 1_000).unwrap();
            for p in all {
                let at = |t| c.thumb_failed_recently(10, p, TAIWAN, t).unwrap();
                assert_eq!(at(1_000), p == failed, "{failed:?} {p:?}");
                assert!(!at(1_000 + FAILURE_TTL_SECS));
            }
            assert!(!c.thumb_failed_recently(11, failed, TAIWAN, 1_000).unwrap());
            c.expire_app(10).unwrap();
            assert!(!c.thumb_failed_recently(10, failed, TAIWAN, 1_000).unwrap());
        }
    }
}
