//! Personal notes: the status, finish date, rating and remark of each game, stored per account in
//! notes.sqlite, and the store of that file, which also has the user's own tags (my_tags.rs), target
//! prices (targets.rs) and play queue (queue.rs).
//!
//! Separate from cache.sqlite: the cache can be deleted, but the notes are the only copy of the
//! user's data. Every write is in a transaction; a damaged file is renamed as a backup before a new
//! one is made (as with settings.json).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Deserializer, Serialize};

use crate::days::{FIRST_DAY, local_day, optional_day_text, parse_day};
use crate::my_tags::{self, TagMap, TagRow};
use crate::queue::{self, QueueChange, QueueRow};
use crate::region::Region;
use crate::t;
use crate::targets::{self, Reached, TargetMap, TargetRow};
use crate::undo::{Data, Key, Replaced, Row, Rows, Undone, later};
use crate::userdb::{self, UserData};

/// Status: four fixed values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteStatus {
    Want,
    Playing,
    Finished,
    Abandoned,
}

impl NoteStatus {
    /// In the order of sorting and of the menu.
    pub const ALL: [NoteStatus; 4] = [
        NoteStatus::Want,
        NoteStatus::Playing,
        NoteStatus::Finished,
        NoteStatus::Abandoned,
    ];

    /// The stable text value in the database and in export files (the same as serde).
    pub fn as_str(self) -> &'static str {
        match self {
            NoteStatus::Want => "want",
            NoteStatus::Playing => "playing",
            NoteStatus::Finished => "finished",
            NoteStatus::Abandoned => "abandoned",
        }
    }

    /// A text value back to a status; None for a value it does not know.
    pub fn parse(s: &str) -> Option<NoteStatus> {
        NoteStatus::ALL.into_iter().find(|v| v.as_str() == s)
    }

    pub fn label(self) -> String {
        match self {
            NoteStatus::Want => t!("note.status.want"),
            NoteStatus::Playing => t!("note.status.playing"),
            NoteStatus::Finished => t!("note.status.finished"),
            NoteStatus::Abandoned => t!("note.status.abandoned"),
        }
    }

    /// Whether a game that gets this status leaves the play queue.
    fn leaves_queue(self) -> bool {
        matches!(self, NoteStatus::Finished | NoteStatus::Abandoned)
    }

    /// The order used for sorting (want to play, playing, finished, abandoned).
    pub fn rank(self) -> u8 {
        match self {
            NoteStatus::Want => 0,
            NoteStatus::Playing => 1,
            NoteStatus::Finished => 2,
            NoteStatus::Abandoned => 3,
        }
    }

    /// The value for the score factor "note status": want to play and playing add points, finished
    /// is in the middle, abandoned takes points away.
    pub fn score_value(self) -> f64 {
        match self {
            NoteStatus::Want | NoteStatus::Playing => 1.0,
            NoteStatus::Finished => 0.5,
            NoteStatus::Abandoned => 0.0,
        }
    }
}

/// The note of one game; without a status, rating or remark it is the same as no note.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub status: Option<NoteStatus>,
    /// Rating 1–5.
    pub rating: Option<u8>,
    /// Remark; an empty string means none.
    pub text: String,
    /// The day the game was finished. It outlives a change of status, so that a mistake costs
    /// nothing; finished_day is what to show and count.
    #[serde(default, with = "optional_day_text")]
    pub finished_on: Option<NaiveDate>,
}

impl Note {
    /// No status or rating, and the remark is only blanks. A day alone is not shown anywhere.
    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.rating.is_none() && self.text.trim().is_empty()
    }

    /// The day the game was finished, only while its status says that it is.
    pub fn finished_day(&self) -> Option<NaiveDate> {
        self.finished_on
            .filter(|_| self.status == Some(NoteStatus::Finished))
    }
}

/// The fields to change; None leaves a field alone, Some(None) clears it.
/// A field missing from the JSON is left alone, `null` clears it.
/// The user's own tags are added and removed one by one, not replaced as a list: a tag that the
/// sender did not know of stays.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct NoteChange {
    #[serde(default, deserialize_with = "present")]
    pub status: Option<Option<NoteStatus>>,
    #[serde(default, deserialize_with = "present")]
    pub rating: Option<Option<u8>>,
    #[serde(default, deserialize_with = "present")]
    pub text: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_day")]
    pub finished_on: Option<Option<NaiveDate>>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
}

/// Some when the field is present (`null` included); by default serde takes both `null` and a
/// missing field as None.
fn present<'de, T, D>(d: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(d).map(Some)
}

fn present_day<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<NaiveDate>>, D::Error> {
    optional_day_text::deserialize(d).map(Some)
}

/// Highest rating.
pub const RATING_MAX: u8 = 5;

/// A rating shown as stars: `★★★★☆`.
pub fn stars(rating: u8) -> String {
    let n = usize::from(rating.min(RATING_MAX));
    "★".repeat(n) + &"☆".repeat(usize::from(RATING_MAX) - n)
}

fn valid_rating(r: Option<i64>) -> Option<u8> {
    r.and_then(|v| u8::try_from(v).ok())
        .filter(|v| (1..=RATING_MAX).contains(v))
}

/// The notes of one account (appid → note).
pub type NoteMap = HashMap<u32, Note>;

/// Version of the export file format.
const EXPORT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct ExportFile {
    version: u32,
    notes: Vec<ExportEntry>,
    /// Not in the entries of notes: versions up to 1.2.0 ignore this list, but would read an entry
    /// with only tags as an empty note and delete the one that the game has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    my_tags: Vec<ExportTag>,
}

#[derive(Serialize, Deserialize)]
struct ExportTag {
    appid: u32,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct ExportEntry {
    appid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<NoteStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rating: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    /// Up to 1.5.0 there was none; those versions ignore it.
    #[serde(
        default,
        with = "optional_day_text",
        skip_serializing_if = "Option::is_none"
    )]
    finished_on: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<i64>,
}

/// One note in a backup file; it includes the account, unlike the export file above, which has only
/// one account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteRow {
    pub account: u32,
    pub appid: u32,
    // With deserialize_with set, a missing field counts as a wrong format.
    #[serde(deserialize_with = "Option::deserialize")]
    pub status: Option<NoteStatus>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub rating: Option<u8>,
    pub note: String,
    /// Backups from before there was a day have none, and only a backup with a day has the field:
    /// older versions refuse a field that they do not know.
    #[serde(
        default,
        with = "optional_day_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub finished_on: Option<NaiveDate>,
    pub updated_at: i64,
}

/// The content of a row as it is stored, with what this version does not know (a status of a newer
/// version, a day in another form), so an edit can leave it alone.
#[derive(Clone, Debug, Default, PartialEq)]
struct Content {
    status: Option<String>,
    rating: Option<i64>,
    text: Option<String>,
    finished_on: Option<String>,
}

/// A row as it is stored.
#[derive(Clone, Debug)]
pub struct Stored {
    content: Content,
    updated_at: i64,
}

impl Row for Stored {
    fn read(conn: &Connection, account: u32) -> rusqlite::Result<Rows<Stored>> {
        conn.prepare(
            "SELECT appid, status, rating, note, updated_at, finished_on FROM notes
             WHERE accountid = ?1",
        )?
        .query_map([account], |r| {
            let content = Content {
                status: r.get(1)?,
                rating: r.get(2)?,
                text: r.get(3)?,
                finished_on: r.get(5)?,
            };
            let updated_at = r.get(4)?;
            Ok((
                row_key(r.get(0)?),
                Stored {
                    content,
                    updated_at,
                },
            ))
        })?
        .collect()
    }

    fn same(&self, other: &Stored) -> bool {
        self.content == other.content
    }

    fn at(&self) -> i64 {
        self.updated_at
    }

    fn write(
        conn: &Connection,
        account: u32,
        key: &Key,
        row: Option<&Stored>,
        at: i64,
    ) -> rusqlite::Result<()> {
        let content = row.map(|r| r.content.clone()).unwrap_or_default();
        put(conn, account, key.0, &content, at)
    }
}

/// A game has one note, so nothing but the game is in its key.
fn row_key(appid: u32) -> Key {
    (appid, String::new())
}

impl Content {
    /// What this version knows of it. A status it does not know, a rating outside 1–5 and a day
    /// that valid_day refuses count as not set.
    fn note(&self) -> Note {
        Note {
            status: self.status.as_deref().and_then(NoteStatus::parse),
            rating: valid_rating(self.rating),
            text: self.text.clone().unwrap_or_default(),
            finished_on: valid_day(self.finished_on.as_deref()),
        }
    }

    /// The status, when this version does not know it.
    fn unknown_status(self) -> Option<String> {
        self.status.filter(|s| NoteStatus::parse(s).is_none())
    }
}

impl From<&Note> for Content {
    fn from(note: &Note) -> Content {
        Content {
            status: note.status.map(|s| s.as_str().to_string()),
            rating: valid_rating(note.rating.map(i64::from)).map(i64::from),
            text: some_text(&note.text),
            finished_on: note.finished_on.map(|d| d.to_string()),
        }
    }
}

/// None for a remark of only blanks.
fn some_text(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_string())
}

/// The day of a stored text. None for one that is no day, or before the days a user can give.
fn valid_day(text: Option<&str>) -> Option<NaiveDate> {
    text.and_then(parse_day).filter(|d| *d >= FIRST_DAY)
}

impl NoteRow {
    pub fn is_empty(&self) -> bool {
        self.shows_nothing() && self.finished_on.is_none()
    }

    /// As Note::is_empty: at most a day, which the note keeps for when it is finished again.
    fn shows_nothing(&self) -> bool {
        self.status.is_none() && self.rating.is_none() && self.note.trim().is_empty()
    }
}

/// A version of the app only makes the tables it knows and leaves the others alone, so new data gets
/// a table of its own: the versions before it still open the file and keep that data. What belongs
/// to a note, and is replaced together with it, is a column that may be NULL instead: older versions
/// name the columns that they write, so theirs leave it as it is (only when they delete the whole
/// row is it lost). add_finish_day gives it to files from before it.
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS notes (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    status TEXT NULL,
    rating INTEGER NULL,
    note TEXT NULL,
    updated_at INTEGER NOT NULL,
    finished_on TEXT NULL,
    PRIMARY KEY (accountid, appid)
);
CREATE TABLE IF NOT EXISTS my_tags (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (accountid, appid, key)
);
CREATE TABLE IF NOT EXISTS price_targets (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    region TEXT NOT NULL,
    cents INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    told INTEGER NOT NULL,
    PRIMARY KEY (accountid, appid, region)
);
CREATE TABLE IF NOT EXISTS queue (
    accountid INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    position INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (accountid, appid)
);";

/// Gives the notes table of a file up to 1.5.0 the day a game was finished. One transaction, so the
/// file stays as it was on an error, and two copies of the app do not add it twice.
fn add_finish_day(conn: &mut Connection) -> rusqlite::Result<()> {
    if has_finish_day(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !has_finish_day(&tx)? {
        tx.execute_batch("ALTER TABLE notes ADD COLUMN finished_on TEXT NULL")?;
    }
    tx.commit()
}

fn has_finish_day(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM pragma_table_info('notes') WHERE name = 'finished_on'")?
        .exists([])
}

/// The same for a reader, which cannot change the file: a view of its own connection, in memory,
/// stands before the table, so every query finds the column.
fn show_finish_day(conn: &Connection) -> rusqlite::Result<()> {
    if has_finish_day(conn)? {
        return Ok(());
    }
    conn.execute_batch(
        "PRAGMA temp_store = MEMORY;
         CREATE TEMP VIEW notes AS
            SELECT accountid, appid, status, rating, note, updated_at, NULL AS finished_on
            FROM main.notes;",
    )
}

/// The error of a write to the file as a message.
fn text(e: rusqlite::Error) -> String {
    e.to_string()
}

/// The notes database.
pub struct NotesStore {
    conn: Connection,
    /// Files a read-only connection made; after conn, so they are removed once it is closed.
    _leftovers: Option<userdb::Leftovers>,
}

impl NotesStore {
    /// Opens (and if needed creates) the file; returns a `DatabaseCorrupt` error when the content
    /// is corrupt.
    pub fn open(path: &Path) -> rusqlite::Result<NotesStore> {
        let mut conn = userdb::open(path, SCHEMA)?;
        add_finish_day(&mut conn)?;
        Ok(NotesStore::with(conn))
    }

    pub fn open_in_memory() -> rusqlite::Result<NotesStore> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(NotesStore::with(conn))
    }

    fn with(conn: Connection) -> NotesStore {
        NotesStore {
            conn,
            _leftovers: None,
        }
    }

    /// Opens the notes file for reading only: a damaged file is left as it is, and a missing one
    /// is not created (there are no notes yet, so the store is empty and in memory). None means
    /// notes cannot be read this time.
    pub fn open_read_only(path: &Path) -> (Option<NotesStore>, Vec<String>) {
        if !path.exists() {
            return (NotesStore::open_in_memory().ok(), Vec::new());
        }
        let opened = userdb::open_read_only(path).and_then(|(conn, leftovers)| {
            userdb::quick_check(&conn)?;
            show_finish_day(&conn)?;
            Ok(NotesStore {
                conn,
                _leftovers: Some(leftovers),
            })
        });
        match opened {
            Ok(store) => {
                let problems = store.left_out();
                (Some(store), problems)
            }
            Err(e) => (None, vec![UserData::Notes.not_opened(&e)]),
        }
    }

    /// Fails at once when the file is locked, so tests do not wait rusqlite's default 5 seconds.
    #[cfg(test)]
    pub(crate) fn do_not_wait_for_locks(&self) {
        self.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    }

    /// Opens the notes file; a damaged file is backed up before a new one is made (see userdb).
    /// None means notes cannot be used this time.
    pub fn open_or_recover(path: &Path, now: i64) -> (Option<NotesStore>, Vec<String>) {
        let (mut conn, mut errors) = userdb::open_or_recover(path, now, SCHEMA, UserData::Notes);
        if let Some(Err(e)) = conn.as_mut().map(add_finish_day) {
            // Not used without the column: a day could not be saved.
            errors.push(UserData::Notes.not_opened(&e));
            return (None, errors);
        }
        let store = conn.map(NotesStore::with);
        errors.extend(store.iter().flat_map(NotesStore::left_out));
        (store, errors)
    }

    /// The number of notes with a status that this version does not know: written by a newer
    /// version. It is not shown or put in backups and exports, but stays in the file.
    pub fn unknown_statuses(&self) -> rusqlite::Result<i64> {
        let mut stmt = (self.conn).prepare("SELECT status, COUNT(*) FROM notes GROUP BY status")?;
        let mut rows = stmt.query([])?;
        let mut count = 0;
        while let Some(r) = rows.next()? {
            let status: Option<String> = r.get(0)?;
            if status.is_some_and(|s| NoteStatus::parse(&s).is_none()) {
                count += r.get::<_, i64>(1)?;
            }
        }
        Ok(count)
    }

    /// The number of target prices for store regions that this version does not know; they are left
    /// out like the statuses above.
    pub fn unknown_target_regions(&self) -> rusqlite::Result<i64> {
        targets::unknown_regions(&self.conn)
    }

    /// The messages for the error list about what this version does not know in the file.
    fn left_out(&self) -> Vec<String> {
        let statuses = match self.unknown_statuses() {
            Ok(0) => None,
            Ok(count) => Some(t!("notes.unknown_statuses", count = count)),
            Err(e) => Some(t!("notes.not_read", error = e)),
        };
        let targets = match self.unknown_target_regions() {
            Ok(0) => None,
            Ok(count) => Some(t!("target.unknown_regions", count = count)),
            Err(e) => Some(t!("notes.not_read", error = e)),
        };
        statuses.into_iter().chain(targets).collect()
    }

    /// Reads all notes of one account that are not empty. A status it does not know and a rating
    /// outside 1–5 count as not set.
    pub fn load(&self, accountid: u32) -> rusqlite::Result<NoteMap> {
        load(&self.conn, accountid)
    }

    /// Saves the whole note of one game (in a transaction); when everything is cleared, the row is
    /// deleted. The program only changes fields, with change.
    #[cfg(test)]
    pub fn set(
        &mut self,
        accountid: u32,
        appid: u32,
        note: &Note,
        now: i64,
    ) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        put(&tx, accountid, appid, &note.into(), now)?;
        tx.commit()
    }

    /// Changes some fields of one or more games: the whole batch is one transaction, and if any row
    /// fails nothing changes.
    /// Only the given fields are written, so a status this version does not know stays until the
    /// user picks another or clears it.
    /// A game that becomes finished gets the day of now, unless it has a day or the change gives
    /// one (or none). One that is finished already gets no day: when that was is not known.
    /// Games that are set to finished or abandoned leave the play queue.
    /// Rows whose content did not change are not written; the others get a later time than before.
    /// The caller checks that a rating is within 1–5. Returns all notes and tags of this account
    /// after the change, and what it replaced.
    pub fn change(
        &mut self,
        accountid: u32,
        ids: &[u32],
        change: &NoteChange,
        now: i64,
    ) -> Result<(NoteMap, TagMap, Replaced), String> {
        let (after, replaced) = self.recorded(accountid, |tx, before| {
            for &appid in ids {
                let row = before.notes.get(&row_key(appid));
                let old = row.map(|r| r.content.clone()).unwrap_or_default();
                let mut new = old.clone();
                if let Some(status) = change.status {
                    new.status = status.map(|s| s.as_str().to_string());
                    let finished = status == Some(NoteStatus::Finished) && new.status != old.status;
                    if finished && new.note().finished_on.is_none() {
                        new.finished_on = Some(local_day(now).to_string());
                    }
                }
                if let Some(rating) = change.rating {
                    new.rating = rating.map(i64::from);
                }
                if let Some(text) = &change.text {
                    new.text = text.as_deref().and_then(some_text);
                }
                if let Some(day) = change.finished_on {
                    new.finished_on = day.map(|d| d.to_string());
                }
                if new != old {
                    let at = row.map_or(now, |r| later(now, r.updated_at));
                    put(tx, accountid, appid, &new, at).map_err(text)?;
                }
            }
            if change
                .status
                .flatten()
                .is_some_and(NoteStatus::leaves_queue)
            {
                let done = QueueChange::Remove(ids.to_vec());
                queue::change(tx, accountid, &before.queue, &done, now)?;
            }
            let (add, remove) = (&change.add_tags, &change.remove_tags);
            my_tags::edit(tx, accountid, ids, add, remove, now)
        })?;
        Ok((known(after.notes), my_tags::by_game(after.tags), replaced))
    }

    /// Runs one change of the user's own data as a transaction: a change that fails changes
    /// nothing. Returns the data after it and what it replaced.
    fn recorded(
        &mut self,
        accountid: u32,
        change: impl FnOnce(&Connection, &Data) -> Result<(), String>,
    ) -> Result<(Data, Replaced), String> {
        let tx = self.conn.transaction().map_err(text)?;
        let before = Data::read(&tx, accountid).map_err(text)?;
        change(&tx, &before)?;
        let after = Data::read(&tx, accountid).map_err(text)?;
        tx.commit().map_err(text)?;
        let replaced = Replaced::between(accountid, &before, &after);
        Ok((after, replaced))
    }

    /// Takes a change back where nothing was changed since, in one transaction.
    pub fn undo(&mut self, change: &Replaced, now: i64) -> rusqlite::Result<Undone> {
        let tx = self.conn.transaction()?;
        let undone = change.restore(&tx, now)?;
        tx.commit()?;
        Ok(undone)
    }

    /// The user's own tags of one account.
    pub fn tags(&self, accountid: u32) -> rusqlite::Result<TagMap> {
        my_tags::load(&self.conn, accountid)
    }

    /// Renames a tag on every game of the account.
    pub fn rename_tag(
        &mut self,
        accountid: u32,
        from: &str,
        to: &str,
        now: i64,
    ) -> Result<Replaced, String> {
        self.recorded(accountid, |tx, _| {
            my_tags::rename(tx, accountid, from, to, now)
        })
        .map(|(_, replaced)| replaced)
    }

    /// Takes a tag off every game of the account.
    pub fn delete_tag(&mut self, accountid: u32, name: &str) -> Result<Replaced, String> {
        self.recorded(accountid, |tx, _| {
            my_tags::delete(tx, accountid, name).map_err(text)
        })
        .map(|(_, replaced)| replaced)
    }

    /// The target prices of one account.
    pub fn targets(&self, accountid: u32) -> rusqlite::Result<TargetMap> {
        targets::load(&self.conn, accountid)
    }

    /// Sets or clears the target price of a game in a store region.
    pub fn set_target(
        &mut self,
        accountid: u32,
        appid: u32,
        region: Region,
        cents: Option<u32>,
        now: i64,
    ) -> Result<Replaced, String> {
        self.recorded(accountid, |tx, _| {
            targets::set(tx, accountid, appid, region, cents, now).map_err(text)
        })
        .map(|(_, replaced)| replaced)
    }

    /// The play queue of one account, in its order.
    pub fn queue(&self, accountid: u32) -> rusqlite::Result<Vec<u32>> {
        queue::read(&self.conn, accountid).map(|q| q.games)
    }

    /// Returns the queue after the change, and what it replaced.
    pub fn change_queue(
        &mut self,
        accountid: u32,
        change: &QueueChange,
        now: i64,
    ) -> Result<(Vec<u32>, Replaced), String> {
        self.recorded(accountid, |tx, before| {
            queue::change(tx, accountid, &before.queue, change, now)
        })
        .map(|(after, replaced)| (after.queue.games, replaced))
    }

    /// Records whether the user was told that these targets were reached.
    pub fn tell_targets(&mut self, reached: &[Reached], told: bool) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        targets::tell(&tx, reached, told)?;
        tx.commit()
    }

    /// Exports the notes of one account that are not empty and its tags (JSON, without accountid),
    /// sorted by appid. Not the target prices and the play queue: they are not notes on a game, and
    /// the backup has them.
    pub fn export_json(&self, accountid: u32) -> Result<String, String> {
        let my_tags = (my_tags::rows(&self.conn, Some(accountid))
            .map_err(text)?
            .into_iter())
        .map(|t| ExportTag {
            appid: t.appid,
            name: t.name,
            updated_at: Some(t.updated_at),
        })
        .collect();
        let notes = (self.all().map_err(text)?.into_iter())
            // An older version takes an entry with only a day for an empty one, which deletes the
            // note that the game has there.
            .filter(|n| n.account == accountid && !n.shows_nothing())
            .map(|n| ExportEntry {
                appid: n.appid,
                status: n.status,
                rating: n.rating,
                note: n.note,
                finished_on: n.finished_on,
                updated_at: Some(n.updated_at),
            })
            .collect();
        serde_json::to_string_pretty(&ExportFile {
            version: EXPORT_VERSION,
            notes,
            my_tags,
        })
        .map_err(|e| e.to_string())
    }

    /// Imports into one account: the games in the file are overwritten, the others left alone. The
    /// whole batch is one transaction; if any row is wrong or a game is there twice, nothing is
    /// imported. Its tags are added and none is removed. A status that this version does not know
    /// stays when the file has none for the game, as an export leaves it out, and so does the day a
    /// game was finished, which older versions do not export; an entry without any content still
    /// deletes the note. Games that become finished or abandoned leave the play queue; one that was
    /// so already may be there on purpose.
    /// Returns the number of notes imported, without the entries that have no content, and the
    /// number of games with tags in the file.
    pub fn import_json(
        &mut self,
        accountid: u32,
        json: &str,
        now: i64,
    ) -> Result<(usize, usize), String> {
        let file: ExportFile =
            serde_json::from_str(json).map_err(|e| t!("notes.import.bad_format", error = e))?;
        if file.version != EXPORT_VERSION {
            return Err(t!("notes.import.bad_version", version = file.version));
        }
        if let Some(bad) = file
            .notes
            .iter()
            .find(|n| n.rating.is_some_and(|r| !(1..=RATING_MAX).contains(&r)))
        {
            return Err(t!(
                "notes.import.bad_rating",
                appid = bad.appid,
                max = RATING_MAX
            ));
        }
        let early = |n: &ExportEntry| n.finished_on.filter(|d| *d < FIRST_DAY);
        if let Some((appid, day)) = (file.notes.iter()).find_map(|n| Some((n.appid, early(n)?))) {
            return Err(t!("notes.import.bad_day", appid = appid, date = day));
        }
        let mut seen = HashSet::new();
        if let Some(repeated) = file.notes.iter().find(|n| !seen.insert(n.appid)) {
            return Err(t!("notes.import.repeated", appid = repeated.appid));
        }
        let mut tagged = HashSet::new();
        let mut tags = Vec::new();
        for t in &file.my_tags {
            my_tags::clean(&t.name)
                .map_err(|e| t!("notes.import.bad_tag", appid = t.appid, error = e))?;
            tagged.insert(t.appid);
            tags.push(TagRow {
                account: accountid,
                appid: t.appid,
                name: t.name.clone(),
                updated_at: t.updated_at.unwrap_or(now),
            });
        }
        let mut imported = 0;
        let mut done = Vec::new();
        let tx = self.conn.transaction().map_err(text)?;
        let mut old = Stored::read(&tx, accountid).map_err(text)?;
        for n in &file.notes {
            let note = Note {
                status: n.status,
                rating: n.rating,
                text: n.note.clone(),
                finished_on: n.finished_on,
            };
            imported += usize::from(!note.is_empty());
            let at = match n.updated_at {
                Some(at) => Ok(at),
                None => edit_time(&tx, accountid, n.appid, now),
            };
            let mut row = Content::from(&note);
            let old = old.remove(&row_key(n.appid)).map(|r| r.content);
            let old = old.unwrap_or_default();
            if n.status.is_some_and(NoteStatus::leaves_queue) && row.status != old.status {
                done.push(n.appid);
            }
            if !note.is_empty() {
                // What the export left out.
                row.finished_on = row.finished_on.or_else(|| old.finished_on.clone());
                row.status = row.status.or_else(|| old.unknown_status());
            }
            at.and_then(|at| put(&tx, accountid, n.appid, &row, at))
                .map_err(text)?;
        }
        my_tags::merge(&tx, &tags).map_err(text)?;
        let queue = queue::read(&tx, accountid).map_err(text)?;
        let done = QueueChange::Remove(done);
        queue::change(&tx, accountid, &queue, &done, now)?;
        tx.commit().map_err(text)?;
        Ok((imported, tagged.len()))
    }
}

impl NotesStore {
    /// The notes of all accounts, sorted by account and appid, with those that have only a day. What
    /// this version does not know counts as not set.
    pub fn all(&self) -> rusqlite::Result<Vec<NoteRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT accountid, appid, status, rating, note, updated_at, finished_on FROM notes
             ORDER BY accountid, appid",
        )?;
        let rows = stmt.query_map([], |r| {
            let status: Option<String> = r.get(2)?;
            Ok(NoteRow {
                account: r.get(0)?,
                appid: r.get(1)?,
                status: status.as_deref().and_then(NoteStatus::parse),
                rating: valid_rating(r.get(3)?),
                note: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                finished_on: valid_day(r.get::<_, Option<String>>(6)?.as_deref()),
                updated_at: r.get(5)?,
            })
        })?;
        rows.filter(|r| !r.as_ref().is_ok_and(NoteRow::is_empty))
            .collect()
    }

    /// The user's own tags of all accounts, sorted by account and appid.
    pub fn all_tags(&self) -> rusqlite::Result<Vec<TagRow>> {
        my_tags::rows(&self.conn, None)
    }

    /// The target prices of all accounts, sorted by account and appid.
    pub fn all_targets(&self) -> rusqlite::Result<Vec<TargetRow>> {
        targets::rows(&self.conn)
    }

    /// The play queues of all accounts, by account.
    pub fn all_queues(&self) -> rusqlite::Result<Vec<QueueRow>> {
        queue::rows(&self.conn)
    }

    /// Merges the notes, tags and queues of a backup: for the same game the note with the newer
    /// updated_at wins, and on a tie the existing one stays. Tags that are missing are added. Games
    /// that become finished or abandoned by it leave the queue here, unless the backup has a newer
    /// one, which is taken as it is.
    /// Returns the transaction before it is committed, so more can be merged in it; without a commit,
    /// everything is rolled back.
    pub fn merge(
        &mut self,
        rows: &[NoteRow],
        tags: &[TagRow],
        queues: &[QueueRow],
    ) -> rusqlite::Result<Transaction<'_>> {
        let tx = self.conn.transaction()?;
        let mut done = Vec::new();
        let mut old = tx.prepare("SELECT status FROM notes WHERE accountid = ?1 AND appid = ?2")?;
        let mut stmt = tx.prepare(
            "INSERT INTO notes (accountid, appid, status, rating, note, updated_at, finished_on)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(accountid, appid) DO UPDATE SET
                status = excluded.status, rating = excluded.rating,
                note = excluded.note, updated_at = excluded.updated_at,
                finished_on = excluded.finished_on
             WHERE excluded.updated_at > notes.updated_at",
        )?;
        for r in rows {
            let status = r.status.map(NoteStatus::as_str);
            let old: Option<Option<String>> = old
                .query_row((r.account, r.appid), |r| r.get(0))
                .optional()?;
            let written = stmt.execute((
                r.account,
                r.appid,
                status,
                r.rating,
                (!r.note.trim().is_empty()).then_some(r.note.as_str()),
                r.updated_at,
                r.finished_on.map(|d| d.to_string()),
            ))?;
            let becomes = written > 0 && old.flatten().as_deref() != status;
            if becomes && r.status.is_some_and(NoteStatus::leaves_queue) {
                done.push((r.account, r.appid));
            }
        }
        drop((old, stmt));
        my_tags::merge(&tx, tags)?;
        queue::merge(&tx, queues, &done)?;
        Ok(tx)
    }
}

fn load(conn: &Connection, accountid: u32) -> rusqlite::Result<NoteMap> {
    Stored::read(conn, accountid).map(known)
}

/// What this version knows of the rows, without those where that is nothing.
fn known(rows: Rows<Stored>) -> NoteMap {
    (rows.into_iter())
        .map(|((appid, _), row)| (appid, row.content.note()))
        .filter(|(_, note)| !note.is_empty())
        .collect()
}

/// The time to store for an edit made now: later than the one the note has, also when that one is
/// from a clock that was ahead, as a restore keeps the note with the later time.
fn edit_time(conn: &Connection, accountid: u32, appid: u32, now: i64) -> rusqlite::Result<i64> {
    let old: Option<i64> = conn
        .prepare_cached("SELECT updated_at FROM notes WHERE accountid = ?1 AND appid = ?2")?
        .query_row((accountid, appid), |r| r.get(0))
        .optional()?;
    Ok(old.map_or(now, |old| later(now, old)))
}

/// Writes or deletes one row (the caller handles the transaction).
fn put(
    conn: &Connection,
    accountid: u32,
    appid: u32,
    row: &Content,
    at: i64,
) -> rusqlite::Result<()> {
    if *row == Content::default() {
        conn.prepare_cached("DELETE FROM notes WHERE accountid = ?1 AND appid = ?2")?
            .execute((accountid, appid))?;
        return Ok(());
    }
    conn.prepare_cached(
        "INSERT INTO notes (accountid, appid, status, rating, note, updated_at, finished_on)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(accountid, appid) DO UPDATE SET
            status = excluded.status, rating = excluded.rating,
            note = excluded.note, updated_at = excluded.updated_at,
            finished_on = excluded.finished_on",
    )?
    .execute((
        accountid,
        appid,
        &row.status,
        row.rating,
        &row.text,
        at,
        &row.finished_on,
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use std::path::PathBuf;

    /// A temporary folder only for tests (one per test, emptied first).
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("scs-notes-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn note(status: Option<NoteStatus>, rating: Option<u8>, text: &str) -> Note {
        Note {
            status,
            rating,
            text: text.into(),
            finished_on: None,
        }
    }

    #[test]
    fn notes_survive_reopen() {
        let dir = temp_dir("reopen");
        let path = dir.join("notes.sqlite");
        let n = note(Some(NoteStatus::Finished), Some(4), "great ending");
        {
            let mut s = NotesStore::open(&path).unwrap();
            s.set(1, 10, &n, 100).unwrap();
        }
        let s = NotesStore::open(&path).unwrap();
        assert_eq!(s.load(1).unwrap(), NoteMap::from([(10, n)]));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unchanged_notes_keep_their_time() {
        // A restore keeps the newer updated_at, so notes that were not changed must not get newer.
        let mut s = NotesStore::open_in_memory().unwrap();
        let change = NoteChange {
            status: Some(Some(NoteStatus::Want)),
            ..NoteChange::default()
        };
        s.change(1, &[1], &change, 100).unwrap();
        s.change(1, &[1, 2], &change, 200).unwrap();
        let times: Vec<(u32, i64)> = (s.all().unwrap().iter())
            .map(|n| (n.appid, n.updated_at))
            .collect();
        assert_eq!(times, [(1, 100), (2, 200)]);
    }

    fn set_text(text: &str) -> NoteChange {
        NoteChange {
            text: Some(Some(text.into())),
            ..NoteChange::default()
        }
    }

    /// The clock was ahead for the first edit: a restore must not bring that text back.
    #[test]
    fn an_edit_is_newer_than_the_note_it_changes() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.change(1, &[10], &set_text("old"), 2000).unwrap();
        let backup = s.all().unwrap();
        s.change(1, &[10], &set_text("new"), 1000).unwrap();
        s.merge(&backup, &[], &[]).unwrap().commit().unwrap();
        assert_eq!(s.load(1).unwrap()[&10].text, "new");
        assert_eq!(s.all().unwrap()[0].updated_at, 2001);
        // With a normal clock it is the current time.
        s.change(1, &[10], &set_text("newer"), 3000).unwrap();
        assert_eq!(s.all().unwrap()[0].updated_at, 3000);
        // An import without a time is an edit too.
        let file = r#"{"version":1,"notes":[{"appid":10,"note":"file"}]}"#;
        s.import_json(1, file, 2500).unwrap();
        assert_eq!(s.all().unwrap()[0].updated_at, 3001);
    }

    #[test]
    fn accounts_are_isolated() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let a = note(Some(NoteStatus::Want), None, "");
        let b = note(Some(NoteStatus::Abandoned), Some(1), "too hard");
        s.set(1, 10, &a, 1).unwrap();
        s.set(2, 10, &b, 1).unwrap();
        assert_eq!(s.load(1).unwrap(), NoteMap::from([(10, a)]));
        assert_eq!(s.load(2).unwrap(), NoteMap::from([(10, b)]));
        assert!(s.load(3).unwrap().is_empty());
    }

    #[test]
    fn clearing_everything_deletes_the_row() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 10, &note(None, Some(3), "x"), 1).unwrap();
        s.set(1, 10, &Note::default(), 2).unwrap();
        assert!(s.load(1).unwrap().is_empty());
        let rows: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "no empty rows are kept");
    }

    #[test]
    fn unknown_status_and_bad_rating_read_as_unset() {
        let s = NotesStore::open_in_memory().unwrap();
        s.conn
            .execute_batch(
                "INSERT INTO notes (accountid, appid, status, rating, note, updated_at)
                 VALUES (1, 10, 'someday', 9, 'n', 1)",
            )
            .unwrap();
        assert_eq!(s.load(1).unwrap()[&10], note(None, None, "n"));
    }

    /// Games 10 (only a status) and 11 (also a remark) with a status of a newer version, and 12
    /// with one that is known.
    const NEWER: &str = "INSERT INTO notes
        (accountid, appid, status, rating, note, updated_at) VALUES
        (1, 10, 'someday', NULL, NULL, 1), (1, 11, 'someday', NULL, 'n', 1),
        (1, 12, 'want', NULL, NULL, 1)";

    fn stored_status(s: &NotesStore, appid: u32) -> Option<String> {
        s.conn
            .query_row("SELECT status FROM notes WHERE appid = ?1", [appid], |r| {
                r.get(0)
            })
            .unwrap()
    }

    #[test]
    fn an_edit_leaves_an_unknown_status_alone() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.conn.execute_batch(NEWER).unwrap();
        let someday = Some("someday".to_string());
        let rate = |rating| NoteChange {
            rating: Some(rating),
            ..NoteChange::default()
        };
        let (notes, ..) = s.change(1, &[10, 11], &rate(Some(3)), 2).unwrap();
        assert_eq!(notes[&10], note(None, Some(3), ""));
        assert_eq!(notes[&11], note(None, Some(3), "n"));
        assert_eq!(notes, s.load(1).unwrap());
        assert_eq!(stored_status(&s, 10), someday);
        assert_eq!(stored_status(&s, 11), someday);
        // Without anything this version can show, the row still holds the status.
        let (notes, ..) = s.change(1, &[10], &rate(None), 3).unwrap();
        assert!(!notes.contains_key(&10));
        assert_eq!(notes, s.load(1).unwrap());
        assert_eq!(stored_status(&s, 10), someday);
        // A status the user picks, or takes away, replaces it.
        let status = |status| NoteChange {
            status: Some(status),
            ..NoteChange::default()
        };
        let playing = status(Some(NoteStatus::Playing));
        s.change(1, &[10], &playing, 4).unwrap();
        assert_eq!(stored_status(&s, 10), Some("playing".into()));
        s.change(1, &[11], &status(None), 5).unwrap();
        assert_eq!(stored_status(&s, 11), None);
        assert_eq!(s.unknown_statuses().unwrap(), 0);
    }

    #[test]
    fn unknown_statuses_are_left_out_of_backups_and_exports() {
        let s = NotesStore::open_in_memory().unwrap();
        s.conn.execute_batch(NEWER).unwrap();
        assert_eq!(s.unknown_statuses().unwrap(), 2);
        let rows: Vec<_> = (s.all().unwrap().into_iter())
            .map(|r| (r.appid, r.status))
            .collect();
        assert_eq!(rows, [(11, None), (12, Some(NoteStatus::Want))]);
        let json: serde_json::Value = serde_json::from_str(&s.export_json(1).unwrap()).unwrap();
        assert_eq!(
            json["notes"],
            serde_json::json!([
                {"appid": 11, "note": "n", "updated_at": 1},
                {"appid": 12, "status": "want", "updated_at": 1}
            ])
        );
        assert_eq!(s.load(1).unwrap().len(), 2, "as many as were exported");
    }

    /// An export leaves out a status that this version does not know, so a note without one in the
    /// file says nothing about it. An entry without any content still deletes the note.
    #[test]
    fn an_import_keeps_unknown_statuses() {
        let someday = Some("someday".to_string());
        let mut s = NotesStore::open_in_memory().unwrap();
        s.conn.execute_batch(NEWER).unwrap();
        let json = s.export_json(1).unwrap();
        s.import_json(1, &json, 20).unwrap();
        assert_eq!(stored_status(&s, 10), someday);
        assert_eq!(stored_status(&s, 11), someday);
        assert_eq!(s.export_json(1).unwrap(), json);
        // Another account's note is not the one that is overwritten.
        s.import_json(2, &json, 20).unwrap();
        let theirs = "SELECT status FROM notes WHERE accountid = 2 AND appid = 11";
        let status: Option<String> = s.conn.query_row(theirs, [], |r| r.get(0)).unwrap();
        assert_eq!(status, None);
        s.conn
            .execute_batch("DELETE FROM notes WHERE accountid = 2")
            .unwrap();
        let import = |s: &mut NotesStore, notes: &str| {
            let json = format!(r#"{{"version": 1, "notes": [{notes}]}}"#);
            s.import_json(1, &json, 30).unwrap();
        };
        // A status that this version knows is overwritten, also with none.
        import(&mut s, r#"{"appid": 12, "rating": 2}"#);
        assert_eq!(stored_status(&s, 12), None);
        import(
            &mut s,
            r#"{"appid": 10, "status": "want"}, {"appid": 11}, {"appid": 12, "note": "n"}"#,
        );
        assert_eq!(stored_status(&s, 10), Some("want".into()));
        assert_eq!(s.load(1).unwrap().len(), 2);
        assert_eq!(s.unknown_statuses().unwrap(), 0, "the empty entry deletes");
    }

    #[test]
    fn unknown_statuses_are_reported_when_opening() {
        let dir = temp_dir("newer");
        let path = dir.join("notes.sqlite");
        let s = NotesStore::open(&path).unwrap();
        s.conn.execute_batch(NEWER).unwrap();
        drop(s);
        let want = "2 notes have a status that this version does not know (saved by a newer \
             version). It stays in the file, but is not shown or put in backups and exports";
        let (store, problems) = NotesStore::open_or_recover(&path, 5);
        assert_eq!(problems, [want]);
        drop(store);
        let (store, problems) = NotesStore::open_read_only(&path);
        assert_eq!(problems, [want]);
        assert!(store.is_some());
        drop(store);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE notes").unwrap();
        drop(conn);
        let (_, problems) = NotesStore::open_read_only(&path);
        assert!(
            problems.len() == 1 && problems[0].starts_with("Could not read the notes"),
            "{problems:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reader leaves a damaged file where it is, and makes no file that is not there.
    #[test]
    fn read_only_leaves_damaged_and_missing_files_alone() {
        let dir = temp_dir("read-only");
        let path = dir.join("notes.sqlite");
        let (store, errors) = NotesStore::open_read_only(&path);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(store.unwrap().load(1).unwrap().is_empty());
        assert!(!path.exists());
        let garbage = b"this is not a sqlite database, just some bytes .........".repeat(100);
        std::fs::write(&path, &garbage).unwrap();
        let (store, errors) = NotesStore::open_read_only(&path);
        assert!(store.is_none() && errors.len() == 1, "{errors:?}");
        assert_eq!(std::fs::read(&path).unwrap(), garbage);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no backup");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_file_is_backed_up_before_starting_fresh() {
        let dir = temp_dir("corrupt");
        let path = dir.join("notes.sqlite");
        let garbage = b"this is not a sqlite database, just some bytes .........".repeat(100);
        std::fs::write(&path, &garbage).unwrap();
        let (store, errors) = NotesStore::open_or_recover(&path, 1_700_000_000);
        let mut store = store.expect("a new file after renaming the damaged one");
        assert_eq!(errors.len(), 1, "{errors:?}");
        let bak = dir.join("notes.sqlite.1700000000.bak");
        assert!(errors[0].contains(&bak.display().to_string()), "{errors:?}");
        assert_eq!(
            std::fs::read(&bak).unwrap(),
            garbage,
            "the original file is kept untouched"
        );
        store
            .set(1, 10, &note(Some(NoteStatus::Want), None, ""), 1)
            .unwrap();
        assert_eq!(store.load(1).unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The header is intact and only a page in the middle is damaged: this must be found when
    /// opening, not only when that page is read.
    #[test]
    fn damaged_page_is_detected_on_open() {
        let dir = temp_dir("damaged-page");
        let path = dir.join("notes.sqlite");
        {
            let mut s = NotesStore::open(&path).unwrap();
            let text = "x".repeat(1000);
            for appid in 1..=50 {
                s.set(1, appid, &note(None, None, &text), 1).unwrap();
            }
        }
        let mut bytes = std::fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid..mid + 4096].fill(0xFF);
        std::fs::write(&path, &bytes).unwrap();
        let (store, errors) = NotesStore::open_or_recover(&path, 5);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            store
                .expect("a new file is used")
                .load(1)
                .unwrap()
                .is_empty()
        );
        let bak = std::fs::read(dir.join("notes.sqlite.5.bak")).unwrap();
        assert!(bak == bytes, "the damaged file is kept untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Read-only only means it cannot be written for now; it is not damaged: it must not be renamed
    /// and replaced by an empty file.
    #[test]
    fn read_only_file_is_left_alone() {
        with_lang(Lang::ZhTw, || {
            let dir = temp_dir("readonly");
            let path = dir.join("notes.sqlite");
            {
                let mut s = NotesStore::open(&path).unwrap();
                s.set(1, 10, &note(None, Some(4), "kept"), 1).unwrap();
                // A read-only file that is not in WAL mode: switching the mode when opening fails.
                s.conn
                    .pragma_update(None, "journal_mode", "DELETE")
                    .unwrap();
            }
            let writable = std::fs::metadata(&path).unwrap().permissions();
            let mut readonly = writable.clone();
            readonly.set_readonly(true);
            std::fs::set_permissions(&path, readonly).unwrap();
            let (store, errors) = NotesStore::open_or_recover(&path, 5);
            std::fs::set_permissions(&path, writable).unwrap();
            assert!(store.is_none());
            assert!(errors[0].contains("開啟失敗"), "{errors:?}"); // cjk-ok: zh-TW wording
            assert!(!dir.join("notes.sqlite.5.bak").exists());
            let notes = NotesStore::open(&path).unwrap().load(1).unwrap();
            assert_eq!(notes[&10], note(None, Some(4), "kept"));
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn healthy_or_missing_file_opens_without_errors() {
        let dir = temp_dir("healthy");
        let path = dir.join("notes.sqlite");
        let (store, errors) = NotesStore::open_or_recover(&path, 1);
        assert!(store.is_some() && errors.is_empty(), "{errors:?}");
        drop(store);
        let (store, errors) = NotesStore::open_or_recover(&path, 2);
        assert!(store.is_some() && errors.is_empty(), "{errors:?}");
        drop(store);
        let baks = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .to_string_lossy()
                    .ends_with(".bak")
            })
            .count();
        assert_eq!(baks, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_then_import_into_other_account() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(
            1,
            10,
            &note(Some(NoteStatus::Playing), Some(5), "第二章"), // cjk-ok: a note that is not ASCII
            50,
        )
        .unwrap();
        s.set(1, 20, &note(None, Some(2), ""), 60).unwrap();
        let json = s.export_json(1).unwrap();
        assert!(!json.contains("accountid"), "{json}");
        // Account 2 already has 20 and 30: 20 in the file overwrites, 30 is left alone.
        s.set(2, 20, &note(Some(NoteStatus::Want), None, "old"), 1)
            .unwrap();
        s.set(2, 30, &note(Some(NoteStatus::Finished), None, ""), 1)
            .unwrap();
        assert_eq!(s.import_json(2, &json, 99).unwrap(), (2, 0));
        let got = s.load(2).unwrap();
        assert_eq!(got[&10], note(Some(NoteStatus::Playing), Some(5), "第二章")); // cjk-ok: a note that is not ASCII
        assert_eq!(got[&20], note(None, Some(2), ""));
        assert_eq!(got[&30], note(Some(NoteStatus::Finished), None, ""));
        assert_eq!(
            s.load(1).unwrap().len(),
            2,
            "the source account is unchanged"
        );
        let times: Vec<_> = (s.all().unwrap().iter())
            .filter(|r| r.account == 2)
            .map(|r| (r.appid, r.updated_at))
            .collect();
        assert_eq!(
            times,
            [(10, 50), (20, 60), (30, 1)],
            "the times in the file are kept"
        );
    }

    /// Only what the import made finished or abandoned: a finished game can be in the queue on
    /// purpose.
    #[test]
    fn games_an_import_finishes_leave_the_queue() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(2, 4, &note(Some(NoteStatus::Finished), None, ""), 1)
            .unwrap();
        s.set(2, 7, &note(Some(NoteStatus::Playing), None, ""), 1)
            .unwrap();
        for account in [1, 2] {
            let all = QueueChange::Add(vec![2, 1, 7, 4]);
            s.change_queue(account, &all, 5).unwrap();
        }
        let json = r#"{"version":1,"notes":[{"appid":2,"status":"finished"},
            {"appid":1,"status":"playing"},{"appid":7,"status":"abandoned"},
            {"appid":4,"status":"finished","rating":3}]}"#;
        s.import_json(2, json, 99).unwrap();
        assert_eq!(s.queue(2).unwrap(), [1, 4]);
        assert_eq!(s.queue(1).unwrap(), [2, 1, 7, 4], "another account");
    }

    #[test]
    fn bad_import_changes_nothing() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 10, &note(Some(NoteStatus::Want), None, ""), 1)
            .unwrap();
        let before = s.load(1).unwrap();
        for bad in [
            "not json",
            r#"{"version":2,"notes":[]}"#,
            r#"{"version":1,"notes":[{"appid":10,"status":"finished"},{"appid":11,"rating":6}]}"#,
            r#"{"version":1,"notes":[{"appid":10,"status":"someday"}]}"#,
            r#"{"version":1,"notes":[{"appid":10,"note":"first"},{"appid":10,"note":"second"}]}"#,
            r#"{"version":1,"notes":[{"appid":10}],
                "my_tags":[{"appid":10,"name":"a"},{"appid":10,"name":"b\nc"}]}"#,
        ] {
            assert!(s.import_json(1, bad, 2).is_err(), "{bad}");
            assert_eq!(s.load(1).unwrap(), before, "{bad}");
            assert!(s.tags(1).unwrap().is_empty(), "{bad}");
        }
    }

    /// An entry without content removes the note of its game, and is not counted.
    #[test]
    fn only_imported_notes_with_content_are_counted() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 11, &note(None, Some(1), ""), 1).unwrap();
        let file = r#"{"version":1,"notes":[{"appid":10,"note":"n"},{"appid":11},
            {"appid":12,"note":" "},{"appid":13,"rating":2},{"appid":14,"status":"want"}]}"#;
        assert_eq!(s.import_json(1, file, 2).unwrap(), (3, 0));
        let mut ids: Vec<u32> = s.load(1).unwrap().into_keys().collect();
        ids.sort_unstable();
        assert_eq!(ids, [10, 13, 14]);
    }

    #[test]
    fn status_strings_are_stable() {
        let all: Vec<&str> = NoteStatus::ALL.iter().map(|s| s.as_str()).collect();
        assert_eq!(all, ["want", "playing", "finished", "abandoned"]);
        for s in NoteStatus::ALL {
            assert_eq!(NoteStatus::parse(s.as_str()), Some(s));
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, format!("\"{}\"", s.as_str()));
        }
        assert_eq!(NoteStatus::parse("x"), None);
    }

    #[test]
    fn stars_and_emptiness() {
        assert_eq!(stars(4), "★★★★☆");
        assert_eq!(stars(1), "★☆☆☆☆");
        assert!(Note::default().is_empty());
        assert!(!note(None, None, "x").is_empty());
        assert!(
            note(None, None, "  ").is_empty(),
            "only blanks counts as empty"
        );
    }

    #[test]
    fn status_labels() {
        let labels = || NoteStatus::ALL.map(NoteStatus::label);
        assert_eq!(
            with_lang(Lang::ZhTw, labels),
            ["想玩", "玩到一半", "玩完", "放棄"] // cjk-ok: zh-TW wording
        );
        assert_eq!(
            labels(),
            ["Want to play", "Playing", "Finished", "Abandoned"]
        );
    }

    #[test]
    fn import_problems_are_explained() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let mut problems = || {
            [
                "{",
                r#"{"version": 2, "notes": []}"#,
                r#"{"version": 1, "notes": [{"appid": 10, "rating": 6}]}"#,
                r#"{"version": 1, "notes": [{"appid": 10}, {"appid": 11}, {"appid": 10}]}"#,
                r#"{"version": 1, "notes": [], "my_tags": [{"appid": 10, "name": " "}]}"#,
            ]
            .map(|json| s.import_json(1, json, 2).unwrap_err())
        };
        let zh = with_lang(Lang::ZhTw, &mut problems);
        assert!(zh[0].starts_with("匯入檔格式不對：EOF"), "{zh:?}"); // cjk-ok: zh-TW wording
        assert_eq!(zh[1], "不支援的匯入檔版本：2"); // cjk-ok: zh-TW wording
        assert_eq!(zh[2], "appid 10 的自評不在 1–5 之間"); // cjk-ok: zh-TW wording
        let en = problems();
        let format = "The import file has the wrong format: EOF";
        assert!(en[0].starts_with(format), "{en:?}");
        assert_eq!(en[1], "Unsupported version of the import file: 2");
        assert_eq!(en[2], "The rating of appid 10 is not between 1 and 5");
        assert_eq!(en[3], "appid 10 is in the import file more than once");
        assert_eq!(
            en[4],
            "A tag of appid 10 cannot be used: a tag needs a name"
        );
    }

    /// notes.sqlite as 1.5.0 makes it, with a note for each of three games.
    const OLD_FILE: &str = "CREATE TABLE notes (
            accountid INTEGER NOT NULL, appid INTEGER NOT NULL, status TEXT NULL,
            rating INTEGER NULL, note TEXT NULL, updated_at INTEGER NOT NULL,
            PRIMARY KEY (accountid, appid));
        INSERT INTO notes VALUES (1, 10, 'finished', 4, 'great ending', 1),
            (1, 11, 'want', NULL, NULL, 2), (2, 10, 'someday', NULL, 'n', 3);";

    fn old_file(tag: &str) -> (PathBuf, PathBuf) {
        let dir = temp_dir(tag);
        let path = dir.join("notes.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(OLD_FILE).unwrap();
        (dir, path)
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    /// The Unix seconds of a local time.
    fn at(text: &str) -> i64 {
        let time: chrono::NaiveDateTime = text.parse().unwrap();
        let local = time.and_local_timezone(chrono::Local);
        local.earliest().unwrap().timestamp()
    }

    fn set_status(status: impl Into<Option<NoteStatus>>) -> NoteChange {
        NoteChange {
            status: Some(status.into()),
            ..NoteChange::default()
        }
    }

    fn set_day(day: Option<NaiveDate>) -> NoteChange {
        NoteChange {
            finished_on: Some(day),
            ..NoteChange::default()
        }
    }

    fn stored_day(s: &NotesStore, appid: u32) -> Option<String> {
        let sql = "SELECT finished_on FROM notes WHERE accountid = 1 AND appid = ?1";
        s.conn.query_row(sql, [appid], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_file_from_before_finish_days_keeps_every_note() {
        let (dir, path) = old_file("old");
        let want = NoteMap::from([
            (
                10,
                note(Some(NoteStatus::Finished), Some(4), "great ending"),
            ),
            (11, note(Some(NoteStatus::Want), None, "")),
        ]);
        let before = std::fs::read(&path).unwrap();
        // A reader cannot add the column.
        let (s, problems) = NotesStore::open_read_only(&path);
        let s = s.unwrap();
        assert_eq!(problems.len(), 1, "only the unknown status: {problems:?}");
        assert_eq!(s.load(1).unwrap(), want);
        let rows = s.all().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(s.export_json(1).is_ok());
        drop(s);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // The day of a game that was finished already is not guessed.
        for _ in 0..2 {
            let (s, problems) = NotesStore::open_or_recover(&path, 5);
            let s = s.unwrap();
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert_eq!(s.load(1).unwrap(), want);
            assert_eq!(s.all().unwrap(), rows);
            assert_eq!(s.unknown_statuses().unwrap(), 1);
            assert_eq!(stored_day(&s, 10), None);
        }
        let mut s = NotesStore::open(&path).unwrap();
        s.change(1, &[10], &set_day(Some(day("2019-05-06"))), 9)
            .unwrap();
        drop(s);
        let (s, _) = NotesStore::open_read_only(&path);
        let finished = s.unwrap().load(1).unwrap()[&10].finished_day();
        assert_eq!(finished, Some(day("2019-05-06")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another program has the file locked: it is neither changed nor taken for a damaged one, and
    /// opens the next time.
    #[test]
    fn a_file_that_cannot_get_the_day_stays_as_it_is() {
        let (dir, path) = old_file("not-converted");
        // The other tables are there, so nothing but the column has to be written.
        let schema = SCHEMA.replace("    finished_on TEXT NULL,\n", "");
        let other = Connection::open(&path).unwrap();
        other.execute_batch(&schema).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (s, problems) = NotesStore::open_or_recover(&path, 5);
        assert!(s.is_none());
        assert!(
            problems.len() == 1 && problems[0].contains("locked"),
            "{problems:?}"
        );
        other.execute_batch("ROLLBACK").unwrap();
        let notes: i64 = other
            .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 3);
        drop(other);
        assert!(!dir.join("notes.sqlite.5.bak").exists());
        let s = NotesStore::open(&path).unwrap();
        assert_eq!(s.load(1).unwrap().len(), 2);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The statements of 1.5.0, which names its columns: it neither fails nor clears the day.
    #[test]
    fn an_older_version_writes_to_the_new_file_and_keeps_the_day() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.change(
            1,
            &[10],
            &set_status(NoteStatus::Finished),
            at("2026-03-04T12:00:00"),
        )
        .unwrap();
        let write = "INSERT INTO notes (accountid, appid, status, rating, note, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(accountid, appid) DO UPDATE SET
                status = excluded.status, rating = excluded.rating,
                note = excluded.note, updated_at = excluded.updated_at";
        for appid in [10, 11] {
            let row = (1, appid, "finished", 5, "edited", 9_000_000_000_i64);
            s.conn.execute(write, row).unwrap();
        }
        let notes = s.load(1).unwrap();
        assert_eq!(notes[&10].text, "edited");
        assert_eq!(notes[&10].finished_on, Some(day("2026-03-04")));
        assert_eq!(notes[&11].finished_on, None);
    }

    #[test]
    fn finishing_a_game_records_the_day_once() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let mut change = |change: &NoteChange, time: &str| {
            let (notes, ..) = s.change(1, &[10], change, at(time)).unwrap();
            assert_eq!(notes, s.load(1).unwrap());
            notes.get(&10).cloned().unwrap_or_default()
        };
        let first = Some(day("2026-03-04"));
        let n = change(&set_status(NoteStatus::Finished), "2026-03-04T12:00:00");
        assert_eq!((n.finished_on, n.finished_day()), (first, first));
        // Any other status keeps it, but it is not a finished game's day.
        for status in [Some(NoteStatus::Playing), Some(NoteStatus::Abandoned)] {
            let n = change(&set_status(status), "2026-03-05T12:00:00");
            assert_eq!((n.finished_on, n.finished_day()), (first, None));
        }
        assert_eq!(
            change(&set_status(None), "2026-03-05T12:00:00"),
            Note::default()
        );
        let n = change(&set_status(NoteStatus::Finished), "2026-03-06T12:00:00");
        assert_eq!(n.finished_day(), first);
        // Another day, and none: a game that is finished already gets no day by itself.
        let other = Some(day("2011-11-11"));
        assert_eq!(
            change(&set_day(other), "2026-03-07T12:00:00").finished_day(),
            other
        );
        for c in [
            set_day(None),
            set_status(NoteStatus::Finished),
            set_text("a remark"),
        ] {
            assert_eq!(change(&c, "2026-03-08T12:00:00").finished_on, None);
        }
        // Both at once: the day given counts, also when it is none.
        for given in [other, None] {
            change(&set_status(NoteStatus::Want), "2026-03-09T12:00:00");
            let both = NoteChange {
                finished_on: Some(given),
                ..set_status(NoteStatus::Finished)
            };
            assert_eq!(change(&both, "2026-03-09T12:00:00").finished_on, given);
            change(&set_day(None), "2026-03-09T12:00:00");
        }
    }

    #[test]
    fn several_games_finished_at_once_keep_the_days_they_have() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 11, &note(Some(NoteStatus::Finished), None, ""), 1)
            .unwrap();
        s.change(1, &[12], &set_day(Some(day("2001-02-03"))), 1)
            .unwrap();
        let ids = [10, 11, 12];
        let (notes, _, replaced) = s
            .change(
                1,
                &ids,
                &set_status(NoteStatus::Finished),
                at("2026-03-04T12:00:00"),
            )
            .unwrap();
        assert_eq!(
            ids.map(|id| notes[&id].finished_day()),
            [Some(day("2026-03-04")), None, Some(day("2001-02-03"))],
            "new; finished before there were days; with a day"
        );
        // Undo gives back what there was, a day alone included.
        s.undo(&replaced, at("2026-03-05T12:00:00")).unwrap();
        assert_eq!(s.load(1).unwrap().into_keys().collect::<Vec<_>>(), [11]);
        assert_eq!(stored_day(&s, 12), Some("2001-02-03".into()));
    }

    #[test]
    fn the_day_is_the_local_one() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for (appid, time, want) in [
            (1, "2026-07-31T23:59:59", "2026-07-31"),
            (2, "2026-08-01T00:00:00", "2026-08-01"),
        ] {
            let (notes, ..) = s
                .change(1, &[appid], &set_status(NoteStatus::Finished), at(time))
                .unwrap();
            assert_eq!(notes[&appid].finished_on, Some(day(want)));
        }
    }

    /// What this version cannot read as a day counts as none and stays until there is a day.
    #[test]
    fn unknown_days_read_as_none_and_stay() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for (appid, text) in [(10, "soon"), (11, "1969-12-31"), (12, "1970-01-01")] {
            s.conn
                .execute(
                    "INSERT INTO notes (accountid, appid, status, updated_at, finished_on)
                     VALUES (1, ?1, 'finished', 1, ?2)",
                    (appid, text),
                )
                .unwrap();
        }
        let notes = s.load(1).unwrap();
        let days = [10, 11, 12].map(|id| notes[&id].finished_on);
        assert_eq!(days, [None, None, Some(day("1970-01-01"))]);
        assert_eq!(
            s.all()
                .unwrap()
                .iter()
                .map(|r| r.finished_on)
                .collect::<Vec<_>>(),
            days
        );
        s.change(1, &[10], &set_text("n"), 2).unwrap();
        assert_eq!(stored_day(&s, 10), Some("soon".into()));
    }

    /// A day alone is no note: a version that does not know it would take its entry in an export
    /// for an empty one, which deletes the note of the game. The backup has it.
    #[test]
    fn a_day_alone_is_backed_up_but_not_exported() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.change(1, &[10], &set_day(Some(day("2020-02-29"))), 7)
            .unwrap();
        assert!(s.load(1).unwrap().is_empty());
        let json: serde_json::Value = serde_json::from_str(&s.export_json(1).unwrap()).unwrap();
        assert_eq!(json["notes"], serde_json::json!([]));
        let rows = s.all().unwrap();
        assert_eq!(rows[0].finished_on, Some(day("2020-02-29")));
        let mut restored = NotesStore::open_in_memory().unwrap();
        restored.merge(&rows, &[], &[]).unwrap().commit().unwrap();
        assert_eq!(restored.all().unwrap(), rows);
    }

    /// The newer note wins as a whole, the day included.
    #[test]
    fn a_merge_takes_the_day_of_the_newer_note() {
        let finished = |day: Option<&str>, updated_at| NoteRow {
            account: 1,
            appid: 10,
            status: Some(NoteStatus::Finished),
            rating: None,
            note: String::new(),
            finished_on: day.map(self::day),
            updated_at,
        };
        let mut s = NotesStore::open_in_memory().unwrap();
        for (row, want) in [
            (finished(Some("2020-01-01"), 5), Some("2020-01-01")),
            (finished(Some("2021-01-01"), 5), Some("2020-01-01")),
            (finished(Some("2022-01-01"), 6), Some("2022-01-01")),
            (finished(None, 7), None),
        ] {
            s.merge(&[row], &[], &[]).unwrap().commit().unwrap();
            assert_eq!(s.all().unwrap()[0].finished_on, want.map(day));
        }
    }

    #[test]
    fn an_export_carries_the_day() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.set(1, 11, &note(None, Some(2), ""), 1).unwrap();
        s.change(
            1,
            &[10],
            &set_status(NoteStatus::Finished),
            at("2026-03-04T12:00:00"),
        )
        .unwrap();
        let json = s.export_json(1).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], 1, "1.5.0 ignores the day");
        assert_eq!(value["notes"][0]["finished_on"], "2026-03-04");
        assert!(value["notes"][1].get("finished_on").is_none());
        s.import_json(2, &json, 99).unwrap();
        assert_eq!(s.load(2).unwrap(), s.load(1).unwrap());
        // A file from before there were days says nothing about them; an entry without any content
        // still deletes the note.
        let import = |s: &mut NotesStore, entry: &str| {
            let json = format!(r#"{{"version": 1, "notes": [{entry}]}}"#);
            s.import_json(1, &json, 99)
        };
        import(
            &mut s,
            r#"{"appid": 10, "status": "finished", "rating": 5}"#,
        )
        .unwrap();
        let got = s.load(1).unwrap().remove(&10).unwrap();
        assert_eq!(
            (got.rating, got.finished_on),
            (Some(5), Some(day("2026-03-04")))
        );
        for bad in ["2026-3-4", "1969-12-31", "2026-02-30"] {
            let entry = format!(r#"{{"appid": 10, "status": "want", "finished_on": "{bad}"}}"#);
            let error = import(&mut s, &entry).unwrap_err();
            assert!(error.contains(bad), "{error}");
        }
        assert_eq!(s.load(1).unwrap()[&10], got);
        let first = r#"{"appid": 12, "status": "finished", "finished_on": "1970-01-01"}"#;
        import(&mut s, first).unwrap();
        assert_eq!(s.load(1).unwrap()[&12].finished_on, Some(FIRST_DAY));
        import(&mut s, r#"{"appid": 10}"#).unwrap();
        assert!(
            s.all()
                .unwrap()
                .iter()
                .all(|r| (r.account, r.appid) != (1, 10))
        );
    }
}
