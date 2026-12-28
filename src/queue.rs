//! The user's play queue: games in an order of the user's own, in the table `queue` of
//! notes.sqlite.
//!
//! The queue of an account is one thing: every change writes all of it, with places from 1 without
//! gaps and one time of edit. So a restore can only take one side's whole queue, never a mix of two
//! orders. It is separate from the notes and may hold games that are not in the list now; they keep
//! their place.
//!
//! NotesStore (notes.rs) owns the file and the transactions; the functions here run inside them.

use std::collections::HashSet;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::t;
use crate::undo::later;

/// The most games in the queue of one account: an order by hand of more would be of no use.
pub const MAX: usize = 200;

/// The queue of one account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    /// The first is played next.
    pub games: Vec<u32>,
    /// The time of the last edit; 0 for an empty one, which leaves nothing in the file.
    at: i64,
}

/// The queue of an account in a backup file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueRow {
    pub account: u32,
    pub games: Vec<u32>,
    pub updated_at: i64,
}

/// A change by the user.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueChange {
    /// Puts the games at the end, in this order; one that is in the queue stays where it is.
    Add(Vec<u32>),
    Remove(Vec<u32>),
    Up(u32),
    Down(u32),
    Top(u32),
}

impl QueueChange {
    /// Changes games; an error when there would be too many. Moving a game that is not in the queue
    /// or that is at that end already changes nothing.
    fn apply(&self, games: &mut Vec<u32>) -> Result<(), String> {
        let place = |games: &[u32], id: &u32| games.iter().position(|g| g == id);
        match self {
            QueueChange::Add(ids) => {
                for id in ids {
                    if !games.contains(id) {
                        games.push(*id);
                    }
                }
                if games.len() > MAX {
                    return Err(t!("queue.full", max = MAX));
                }
            }
            QueueChange::Remove(ids) => games.retain(|id| !ids.contains(id)),
            QueueChange::Up(id) => {
                if let Some(at) = place(games, id).filter(|at| *at > 0) {
                    games.swap(at - 1, at);
                }
            }
            QueueChange::Down(id) => {
                if let Some(at) = place(games, id).filter(|at| at + 1 < games.len()) {
                    games.swap(at, at + 1);
                }
            }
            QueueChange::Top(id) => {
                if let Some(at) = place(games, id) {
                    games[..=at].rotate_right(1);
                }
            }
        }
        Ok(())
    }
}

fn has_table(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'queue'")?
        .exists([])
}

/// The queues of all accounts, by account. A file that the app has not opened since it has this
/// table lacks it, and a reader cannot make it: there are no queues then.
pub fn rows(conn: &Connection) -> rusqlite::Result<Vec<QueueRow>> {
    if !has_table(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT accountid, appid, updated_at FROM queue ORDER BY accountid, position, appid",
    )?;
    let mut found = stmt.query([])?;
    let mut rows: Vec<QueueRow> = Vec::new();
    while let Some(r) = found.next()? {
        let (account, appid, at) = (r.get(0)?, r.get(1)?, r.get(2)?);
        match rows.last_mut().filter(|q| q.account == account) {
            Some(q) => {
                q.games.push(appid);
                q.updated_at = q.updated_at.max(at);
            }
            None => rows.push(QueueRow {
                account,
                games: vec![appid],
                updated_at: at,
            }),
        }
    }
    Ok(rows)
}

pub fn read(conn: &Connection, account: u32) -> rusqlite::Result<Queue> {
    let row = rows(conn)?.into_iter().find(|q| q.account == account);
    Ok(row.map_or_else(Queue::default, |q| Queue {
        games: q.games,
        at: q.updated_at,
    }))
}

/// Replaces the queue of an account.
fn write(conn: &Connection, account: u32, games: &[u32], at: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM queue WHERE accountid = ?1", [account])?;
    let mut stmt = conn.prepare(
        "INSERT INTO queue (accountid, appid, position, updated_at) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (position, appid) in (1..).zip(games) {
        stmt.execute(params![account, appid, position as i64, at])?;
    }
    Ok(())
}

/// Changes the queue of an account, which is before now. A change of nothing is no edit.
pub fn change(
    conn: &Connection,
    account: u32,
    before: &Queue,
    change: &QueueChange,
    now: i64,
) -> Result<(), String> {
    let mut games = before.games.clone();
    change.apply(&mut games)?;
    if games != before.games {
        write(conn, account, &games, later(now, before.at)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Takes the queues of a backup that are newer than those here, each as a whole; on a tie the one
/// here stays. One that was emptied here has no time, so it comes back, as a deleted note does.
///
/// Out of the queues that stay go the games of done, pairs of account and game that the same backup
/// made finished or abandoned. That is no edit by the user, so the time stays: a queue that the
/// user edits elsewhere before the next restore still counts as the newer one.
pub fn merge(conn: &Connection, rows: &[QueueRow], done: &[(u32, u32)]) -> rusqlite::Result<()> {
    let mut taken = HashSet::new();
    for row in rows {
        if row.updated_at > read(conn, row.account)?.at {
            write(conn, row.account, &row.games, row.updated_at)?;
            taken.insert(row.account);
        }
    }
    for (account, appid) in done.iter().filter(|(account, _)| !taken.contains(account)) {
        let mut queue = read(conn, *account)?;
        if let Some(at) = queue.games.iter().position(|id| id == appid) {
            queue.games.remove(at);
            write(conn, *account, &queue.games, queue.at)?;
        }
    }
    Ok(())
}

/// The queue of an account before and after a change, for undo.
#[derive(Clone, Debug)]
pub struct Replaced {
    before: Queue,
    after: Vec<u32>,
}

impl Replaced {
    /// None when the change left the queue as it was.
    pub fn between(before: &Queue, after: &Queue) -> Option<Replaced> {
        (before.games != after.games).then(|| Replaced {
            before: before.clone(),
            after: after.games.clone(),
        })
    }

    /// The games that came or went; for another order, those whose place is another.
    pub fn games(&self) -> Vec<u32> {
        let (before, after) = (&self.before.games, &self.after);
        let only = |a: &[u32], b: &[u32]| -> Vec<u32> {
            a.iter().copied().filter(|id| !b.contains(id)).collect()
        };
        let mut games = only(before, after);
        games.extend(only(after, before));
        if games.is_empty() {
            let moved = before.iter().zip(after).filter(|(a, b)| a != b);
            games.extend(moved.map(|(a, _)| *a));
        }
        games
    }

    /// Writes the queue from before, unless it was changed since. Returns whether it did.
    pub fn restore(&self, conn: &Connection, account: u32, now: i64) -> rusqlite::Result<bool> {
        let current = read(conn, account)?;
        if current.games != self.after {
            return Ok(false);
        }
        let at = later(later(now, current.at), self.before.at);
        write(conn, account, &self.before.games, at)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::{NoteChange, NoteStatus, NotesStore};

    use QueueChange::{Add, Down, Remove, Top, Up};

    fn games(s: &NotesStore, account: u32) -> Vec<u32> {
        s.queue(account).unwrap()
    }

    fn row(account: u32, games: &[u32], updated_at: i64) -> QueueRow {
        QueueRow {
            account,
            games: games.to_vec(),
            updated_at,
        }
    }

    fn merge(s: &mut NotesStore, rows: &[QueueRow]) {
        s.merge(&[], &[], rows).unwrap().commit().unwrap();
    }

    #[test]
    fn games_are_added_moved_and_removed_without_gaps() {
        let mut s = NotesStore::open_in_memory().unwrap();
        s.change_queue(2, &Add(vec![20]), 1).unwrap();
        for (change, want) in [
            (Add(vec![10, 20, 30]), &[10, 20, 30][..]),
            // One that is there stays where it is, also when it is named twice.
            (Add(vec![40, 10, 40]), &[10, 20, 30, 40]),
            (Up(30), &[10, 30, 20, 40]),
            (Down(30), &[10, 20, 30, 40]),
            (Top(40), &[40, 10, 20, 30]),
            (Up(40), &[40, 10, 20, 30]),
            (Top(40), &[40, 10, 20, 30]),
            (Down(30), &[40, 10, 20, 30]),
            (Up(99), &[40, 10, 20, 30]),
            (Down(99), &[40, 10, 20, 30]),
            (Top(99), &[40, 10, 20, 30]),
            (Remove(vec![10, 99]), &[40, 20, 30]),
            (Remove(vec![40, 30]), &[20]),
            (Remove(vec![20]), &[]),
            (Remove(vec![20]), &[]),
        ] {
            s.change_queue(1, &change, 5).unwrap();
            assert_eq!(games(&s, 1), want, "{change:?}");
            assert_eq!(games(&s, 2), [20], "another account");
        }
    }

    #[test]
    fn a_full_queue_takes_no_more() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let all: Vec<u32> = (1..=200).collect();
        s.change_queue(1, &Add(all[..199].to_vec()), 1).unwrap();
        let e = s.change_queue(1, &Add(vec![200, 201]), 2).unwrap_err();
        assert!(e.contains("200"), "{e}");
        assert_eq!(games(&s, 1).len(), 199, "nothing was added");
        s.change_queue(1, &Add(vec![200]), 3).unwrap();
        s.change_queue(1, &Add(vec![5]), 4).unwrap();
        assert_eq!(games(&s, 1), all);
        s.change_queue(1, &Add(vec![201]), 5).unwrap_err();
    }

    /// Each edit is newer than the one before, also after the clock was ahead; no edit is none.
    #[test]
    fn a_change_gets_a_later_time() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for (change, now, want) in [
            (Add(vec![1, 2]), 100, row(1, &[1, 2], 100)),
            (Up(1), 200, row(1, &[1, 2], 100)),
            (Up(2), 50, row(1, &[2, 1], 101)),
            (Add(vec![3]), 200, row(1, &[2, 1, 3], 200)),
        ] {
            s.change_queue(1, &change, now).unwrap();
            assert_eq!(s.all_queues().unwrap(), [want], "{change:?}");
        }
    }

    #[test]
    fn a_newer_queue_replaces_the_whole_one() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for account in [1, 2, 3] {
            s.change_queue(account, &Add(vec![1, 2, 3]), 5).unwrap();
        }
        let backup = [
            row(1, &[9, 2], 6),
            row(2, &[9, 2], 5),
            row(3, &[9, 2], 4),
            row(4, &[7], 1),
        ];
        for _ in 0..2 {
            merge(&mut s, &backup);
            assert_eq!(
                s.all_queues().unwrap(),
                [
                    row(1, &[9, 2], 6),
                    row(2, &[1, 2, 3], 5),
                    row(3, &[1, 2, 3], 5),
                    row(4, &[7], 1),
                ]
            );
        }
    }

    /// Finished or abandoned, for several games at once; another status or field does nothing.
    #[test]
    fn a_game_that_is_done_leaves_the_queue() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for account in [1, 2] {
            s.change_queue(account, &Add(vec![1, 2, 3, 4, 5]), 1)
                .unwrap();
        }
        let status = |status| NoteChange {
            status: Some(status),
            ..NoteChange::default()
        };
        let rated = NoteChange {
            rating: Some(Some(3)),
            ..NoteChange::default()
        };
        for (ids, change, want) in [
            (&[1, 2][..], status(Some(NoteStatus::Playing)), 5),
            (&[1, 2], status(Some(NoteStatus::Want)), 5),
            (&[1, 2], status(None), 5),
            (&[1, 2], rated, 5),
            (&[1, 3, 9], status(Some(NoteStatus::Finished)), 3),
            (&[4], status(Some(NoteStatus::Abandoned)), 2),
        ] {
            s.change(1, ids, &change, 2).unwrap();
            assert_eq!(games(&s, 1).len(), want, "{change:?}");
        }
        assert_eq!(games(&s, 1), [2, 5]);
        assert_eq!(games(&s, 2), [1, 2, 3, 4, 5]);
    }

    /// A reader cannot make the table, so to it a file from before it has no queue; the app makes
    /// it and keeps what is there.
    #[test]
    fn a_file_from_before_the_queue_opens() {
        let dir = std::env::temp_dir().join(format!("bnh-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        let change = NoteChange {
            text: Some(Some("kept".into())),
            ..NoteChange::default()
        };
        s.change(1, &[1], &change, 1).unwrap();
        drop(s);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE queue").unwrap();
        drop(conn);
        let (store, errors) = NotesStore::open_read_only(&path);
        let store = store.unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(games(&store, 1).is_empty() && store.all_queues().unwrap().is_empty());
        drop(store);
        let mut s = NotesStore::open(&path).unwrap();
        s.change_queue(1, &Add(vec![1]), 1).unwrap();
        assert_eq!(games(&s, 1), [1]);
        assert_eq!(s.load(1).unwrap()[&1].text, "kept");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
