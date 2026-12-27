//! What a change of the user's own data replaced, so that it can be taken back.
//!
//! The rows of the account are read before and after a change, in its transaction, and what differs
//! is kept. So no change can forget to report a row, at the price of reading some thousand small
//! rows twice.
//!
//! NotesStore (notes.rs) owns the file and the transactions; each of its tables of single rows says
//! here how they are read, compared and written. The play queue is no such table: it is put back as
//! a whole or not at all (queue.rs).

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::Connection;

use crate::{my_tags, notes, queue, targets};

/// A row within its table and account: the game, and what else the primary key has (the key of a
/// tag, the code of a store region; empty for a note).
pub type Key = (u32, String);

/// The rows of one account in one table.
pub type Rows<R> = HashMap<Key, R>;

/// A row of one of the tables, with everything a later write must give back.
pub trait Row: Clone {
    fn read(conn: &Connection, account: u32) -> rusqlite::Result<Rows<Self>>;

    /// Whether the user would see no difference: the time of the edit does not count.
    fn same(&self, other: &Self) -> bool;

    /// The time of the last edit.
    fn at(&self) -> i64;

    /// Writes the row with this time of edit, or deletes it with None.
    fn write(
        conn: &Connection,
        account: u32,
        key: &Key,
        row: Option<&Self>,
        at: i64,
    ) -> rusqlite::Result<()>;
}

/// Everything the user wrote for one account.
pub struct Data {
    pub notes: Rows<notes::Stored>,
    pub tags: Rows<my_tags::Stored>,
    targets: Rows<targets::Stored>,
    pub queue: queue::Queue,
}

impl Data {
    pub fn read(conn: &Connection, account: u32) -> rusqlite::Result<Data> {
        Ok(Data {
            notes: Row::read(conn, account)?,
            tags: Row::read(conn, account)?,
            targets: Row::read(conn, account)?,
            queue: queue::read(conn, account)?,
        })
    }
}

/// One row before and after a change; None where there was none.
#[derive(Clone, Debug)]
struct Swap<R> {
    key: Key,
    before: Option<R>,
    after: Option<R>,
}

/// What one change replaced.
#[derive(Clone, Debug)]
pub struct Replaced {
    account: u32,
    notes: Vec<Swap<notes::Stored>>,
    tags: Vec<Swap<my_tags::Stored>>,
    targets: Vec<Swap<targets::Stored>>,
    queue: Option<queue::Replaced>,
}

/// The games whose rows an undo wrote, and those it left alone as they were changed since.
#[derive(Debug, Default, PartialEq)]
pub struct Undone {
    pub restored: HashSet<u32>,
    pub left: HashSet<u32>,
}

impl Replaced {
    pub fn between(account: u32, before: &Data, after: &Data) -> Replaced {
        Replaced {
            account,
            notes: swaps(&before.notes, &after.notes),
            tags: swaps(&before.tags, &after.tags),
            targets: swaps(&before.targets, &after.targets),
            queue: queue::Replaced::between(&before.queue, &after.queue),
        }
    }

    pub fn account(&self) -> u32 {
        self.account
    }

    pub fn is_empty(&self) -> bool {
        self.games().is_empty()
    }

    pub fn games(&self) -> BTreeSet<u32> {
        let notes = self.notes.iter().map(|s| s.key.0);
        let tags = self.tags.iter().map(|s| s.key.0);
        let targets = self.targets.iter().map(|s| s.key.0);
        let queue = self.queue.iter().flat_map(|q| q.games());
        notes.chain(tags).chain(targets).chain(queue).collect()
    }

    /// Makes one change of this and the next one to the same single note, where that goes on from
    /// what this one left. Returns false, and changes nothing, when it does not.
    pub fn absorb(&mut self, next: &Replaced) -> bool {
        let ([mine], [theirs]) = (&mut self.notes[..], &next.notes[..]) else {
            return false;
        };
        let goes_on = self.account == next.account
            && mine.key == theirs.key
            && same(mine.after.as_ref(), theirs.before.as_ref());
        if goes_on {
            mine.after.clone_from(&theirs.after);
            // Typed and deleted again: nothing is left to take back.
            self.notes
                .retain(|s| !same(s.before.as_ref(), s.after.as_ref()));
        }
        goes_on
    }

    /// Writes back the rows from before, where they still are as the change left them. The caller
    /// handles the transaction.
    pub fn restore(&self, conn: &Connection, now: i64) -> rusqlite::Result<Undone> {
        let mut undone = Undone::default();
        restore(conn, self.account, &self.notes, now, &mut undone)?;
        restore(conn, self.account, &self.tags, now, &mut undone)?;
        restore(conn, self.account, &self.targets, now, &mut undone)?;
        if let Some(queue) = &self.queue {
            let games = if queue.restore(conn, self.account, now)? {
                &mut undone.restored
            } else {
                &mut undone.left
            };
            games.extend(queue.games());
        }
        Ok(undone)
    }
}

fn same<R: Row>(a: Option<&R>, b: Option<&R>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

/// The rows that differ, sorted by key.
fn swaps<R: Row>(before: &Rows<R>, after: &Rows<R>) -> Vec<Swap<R>> {
    let keys: BTreeSet<&Key> = before.keys().chain(after.keys()).collect();
    (keys.into_iter())
        .map(|key| (key, before.get(key), after.get(key)))
        .filter(|(_, before, after)| !same(*before, *after))
        .map(|(key, before, after)| Swap {
            key: key.clone(),
            before: before.cloned(),
            after: after.cloned(),
        })
        .collect()
}

/// All rows of a game in this table or none: with only half of a renamed tag back, the game would
/// have it twice or not at all.
fn restore<R: Row>(
    conn: &Connection,
    account: u32,
    swaps: &[Swap<R>],
    now: i64,
    undone: &mut Undone,
) -> rusqlite::Result<()> {
    if swaps.is_empty() {
        return Ok(());
    }
    let current = R::read(conn, account)?;
    for game in swaps.chunk_by(|a, b| a.key.0 == b.key.0) {
        let appid = game[0].key.0;
        if !(game.iter()).all(|s| same(s.after.as_ref(), current.get(&s.key))) {
            undone.left.insert(appid);
            continue;
        }
        undone.restored.insert(appid);
        for Swap { key, before, .. } in game {
            // Later than both, also when one is from a clock that was ahead: a restore keeps the
            // row with the later time, and must not bring back what was undone.
            let times = [before.as_ref(), current.get(key)];
            let at = (times.into_iter().flatten()).fold(now, |at, row| later(at, row.at()));
            R::write(conn, account, key, before.as_ref(), at)?;
        }
    }
    Ok(())
}

/// The time to store for an edit made now of a row that has the time old: always a later one.
pub fn later(now: i64, old: i64) -> i64 {
    now.max(old.saturating_add(1))
}
