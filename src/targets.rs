//! The user's target prices for games on the wishlist: the table `price_targets` in notes.sqlite.
//!
//! One row per account, game and store region: an amount means something only in the currency it
//! was set in, so it is never converted and counts only in its region.
//!
//! `told` says that the user has seen that the price reached this target, so the next start does
//! not call it new. It is about this installation, so backups leave it out, and it is only true for
//! the amount it was set for: another amount starts without it.
//!
//! NotesStore (notes.rs) owns the file and the transactions; the functions here run inside them.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::region::Region;
use crate::undo::{Key, Row, Rows};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub cents: u32,
    pub told: bool,
}

/// The targets of one account, by game and store region.
pub type TargetMap = HashMap<(u32, Region), Target>;

/// One target in a backup file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetRow {
    pub account: u32,
    pub appid: u32,
    pub region: Region,
    /// In hundredths of the main unit, as prices are.
    pub cents: u32,
    pub updated_at: i64,
}

/// A target that the price reached, with its amount: a target changed since is another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reached {
    pub account: u32,
    pub appid: u32,
    pub region: Region,
    pub cents: u32,
}

fn has_table(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'price_targets'")?
        .exists([])
}

/// The targets of one account, or of all, each with `told`. A file that the app has not opened
/// since it has this table lacks it, and a reader cannot make it: there are no targets then. A
/// region of a newer version is left out, but its row stays in the file.
fn read(conn: &Connection, account: Option<u32>) -> rusqlite::Result<Vec<(TargetRow, bool)>> {
    if !has_table(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT accountid, appid, region, cents, updated_at, told FROM price_targets
         WHERE ?1 IS NULL OR accountid = ?1 ORDER BY accountid, appid, region",
    )?;
    let mut rows = stmt.query([account])?;
    let mut targets = Vec::new();
    while let Some(r) = rows.next()? {
        let Some(region) = Region::from_code(&r.get::<_, String>(2)?) else {
            continue;
        };
        let row = TargetRow {
            account: r.get(0)?,
            appid: r.get(1)?,
            region,
            cents: r.get(3)?,
            updated_at: r.get(4)?,
        };
        targets.push((row, r.get(5)?));
    }
    Ok(targets)
}

/// How many targets `read` leaves out because this version does not know their region.
pub fn unknown_regions(conn: &Connection) -> rusqlite::Result<i64> {
    if !has_table(conn)? {
        return Ok(0);
    }
    let mut stmt = conn.prepare("SELECT region, COUNT(*) FROM price_targets GROUP BY region")?;
    let mut rows = stmt.query([])?;
    let mut count = 0;
    while let Some(r) = rows.next()? {
        if Region::from_code(&r.get::<_, String>(0)?).is_none() {
            count += r.get::<_, i64>(1)?;
        }
    }
    Ok(count)
}

/// The targets of all accounts, sorted by account and appid.
pub fn rows(conn: &Connection) -> rusqlite::Result<Vec<TargetRow>> {
    Ok(read(conn, None)?.into_iter().map(|(row, _)| row).collect())
}

pub fn load(conn: &Connection, account: u32) -> rusqlite::Result<TargetMap> {
    let rows = read(conn, Some(account))?.into_iter();
    Ok(rows
        .map(|(row, told)| {
            let cents = row.cents;
            ((row.appid, row.region), Target { cents, told })
        })
        .collect())
}

/// Sets the target of a game, or clears it with None. A changed one gets a later time than it had,
/// also when that one is from a clock that was ahead, as a restore keeps the later one. The same
/// amount again changes nothing.
pub fn set(
    conn: &Connection,
    account: u32,
    appid: u32,
    region: Region,
    cents: Option<u32>,
    now: i64,
) -> rusqlite::Result<()> {
    match cents {
        Some(cents) => conn.execute(
            "INSERT INTO price_targets (accountid, appid, region, cents, updated_at, told)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)
             ON CONFLICT(accountid, appid, region) DO UPDATE SET
                cents = excluded.cents, told = 0,
                updated_at = MAX(excluded.updated_at, updated_at + 1)
             WHERE cents <> excluded.cents",
            params![account, appid, region.code(), cents, now],
        )?,
        None => conn.execute(
            "DELETE FROM price_targets WHERE accountid = ?1 AND appid = ?2 AND region = ?3",
            params![account, appid, region.code()],
        )?,
    };
    Ok(())
}

/// A row as it is stored; its key has the code of the region.
#[derive(Clone, Debug)]
pub struct Stored {
    cents: u32,
    told: bool,
    updated_at: i64,
}

impl Row for Stored {
    fn read(conn: &Connection, account: u32) -> rusqlite::Result<Rows<Stored>> {
        conn.prepare(
            "SELECT appid, region, cents, told, updated_at FROM price_targets WHERE accountid = ?1",
        )?
        .query_map([account], |r| {
            let row = Stored {
                cents: r.get(2)?,
                told: r.get(3)?,
                updated_at: r.get(4)?,
            };
            Ok(((r.get(0)?, r.get(1)?), row))
        })?
        .collect()
    }

    /// `told` changes by itself with the price.
    fn same(&self, other: &Stored) -> bool {
        self.cents == other.cents
    }

    fn at(&self) -> i64 {
        self.updated_at
    }

    fn write(
        conn: &Connection,
        account: u32,
        (appid, region): &Key,
        row: Option<&Stored>,
        at: i64,
    ) -> rusqlite::Result<()> {
        match row {
            Some(row) => conn.execute(
                "INSERT OR REPLACE INTO price_targets
                    (accountid, appid, region, cents, updated_at, told)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account, appid, region, row.cents, at, row.told],
            )?,
            None => conn.execute(
                "DELETE FROM price_targets WHERE accountid = ?1 AND appid = ?2 AND region = ?3",
                params![account, appid, region],
            )?,
        };
        Ok(())
    }
}

/// Adds the rows of a backup: for the same game and region the newer one wins, and on a tie the
/// existing one stays.
pub fn merge(conn: &Connection, rows: &[TargetRow]) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO price_targets (accountid, appid, region, cents, updated_at, told)
         VALUES (?1, ?2, ?3, ?4, ?5, 0)
         ON CONFLICT(accountid, appid, region) DO UPDATE SET
            told = told AND cents = excluded.cents,
            cents = excluded.cents, updated_at = excluded.updated_at
         WHERE excluded.updated_at > updated_at",
    )?;
    for r in rows {
        stmt.execute(params![
            r.account,
            r.appid,
            r.region.code(),
            r.cents,
            r.updated_at
        ])?;
    }
    Ok(())
}

/// Records whether the user was told that these were reached; one that has another amount by now
/// is left alone.
pub fn tell(conn: &Connection, reached: &[Reached], told: bool) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "UPDATE price_targets SET told = ?5
         WHERE accountid = ?1 AND appid = ?2 AND region = ?3 AND cents = ?4",
    )?;
    for r in reached {
        stmt.execute(params![r.account, r.appid, r.region.code(), r.cents, told])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::NotesStore;
    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bnh-targets-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn row(account: u32, appid: u32, region: Region, cents: u32, at: i64) -> TargetRow {
        TargetRow {
            account,
            appid,
            region,
            cents,
            updated_at: at,
        }
    }

    fn merge(s: &mut NotesStore, rows: &[TargetRow]) {
        let tx = s.merge(&[], &[], &[]).unwrap();
        super::merge(&tx, rows).unwrap();
        tx.commit().unwrap();
    }

    fn reached(cents: u32) -> Reached {
        Reached {
            account: 1,
            appid: 10,
            region: Region::Tw,
            cents,
        }
    }

    #[test]
    fn a_target_is_set_changed_and_cleared_and_survives_reopening() {
        let dir = dir("reopen");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        s.set_target(1, 10, Region::Tw, Some(20_000), 100).unwrap();
        s.set_target(1, 10, Region::Us, Some(500), 100).unwrap();
        s.set_target(2, 10, Region::Tw, Some(0), 100).unwrap();
        s.set_target(1, 20, Region::Tw, Some(100), 100).unwrap();
        // The clock was ahead before: the change still counts as the later one.
        s.set_target(1, 10, Region::Tw, Some(15_000), 50).unwrap();
        s.set_target(1, 10, Region::Tw, Some(15_000), 900).unwrap();
        s.set_target(1, 20, Region::Tw, None, 100).unwrap();
        drop(s);
        let s = NotesStore::open(&path).unwrap();
        assert_eq!(
            s.all_targets().unwrap(),
            [
                row(1, 10, Region::Tw, 15_000, 101),
                row(1, 10, Region::Us, 500, 100),
                row(2, 10, Region::Tw, 0, 100),
            ]
        );
        let mine = s.targets(2).unwrap();
        let free = Target {
            cents: 0,
            told: false,
        };
        assert_eq!(mine, [((10, Region::Tw), free)].into());
        assert!(s.load(1).unwrap().is_empty(), "a target is not a note");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_newer_target_wins_a_merge_and_the_existing_one_a_tie() {
        let mut s = NotesStore::open_in_memory().unwrap();
        for appid in [10, 20, 30] {
            s.set_target(1, appid, Region::Tw, Some(100), 5).unwrap();
        }
        let backup = [
            row(1, 10, Region::Tw, 200, 6),
            row(1, 20, Region::Tw, 200, 5),
            row(1, 30, Region::Tw, 200, 4),
            row(1, 30, Region::Us, 300, 1),
            row(2, 10, Region::Tw, 400, 1),
        ];
        for _ in 0..2 {
            merge(&mut s, &backup);
            assert_eq!(
                s.all_targets().unwrap(),
                [
                    row(1, 10, Region::Tw, 200, 6),
                    row(1, 20, Region::Tw, 100, 5),
                    row(1, 30, Region::Tw, 100, 5),
                    row(1, 30, Region::Us, 300, 1),
                    row(2, 10, Region::Tw, 400, 1),
                ]
            );
        }
    }

    /// What was told is told for one amount, whether the user or a restore changes it.
    #[test]
    fn another_amount_was_not_told() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let told = |s: &NotesStore| s.targets(1).unwrap()[&(10, Region::Tw)].told;
        s.set_target(1, 10, Region::Tw, Some(100), 1).unwrap();
        s.tell_targets(&[reached(200)], true).unwrap();
        assert!(!told(&s), "another amount");
        s.tell_targets(&[reached(100)], true).unwrap();
        assert!(told(&s));
        s.set_target(1, 10, Region::Tw, Some(100), 2).unwrap();
        merge(&mut s, &[row(1, 10, Region::Tw, 100, 8)]);
        assert!(told(&s), "the same amount");
        merge(&mut s, &[row(1, 10, Region::Tw, 200, 9)]);
        assert!(!told(&s));
        s.tell_targets(&[reached(200)], true).unwrap();
        s.set_target(1, 10, Region::Tw, Some(100), 10).unwrap();
        assert!(!told(&s));
        s.tell_targets(&[reached(100)], true).unwrap();
        s.tell_targets(&[reached(100)], false).unwrap();
        assert!(!told(&s));
    }

    /// The second row of each write fails: nothing of it stays.
    #[test]
    fn a_write_that_fails_halfway_changes_nothing() {
        let dir = dir("fail");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        s.set_target(1, 10, Region::Tw, Some(100), 1).unwrap();
        s.set_target(1, 20, Region::Tw, Some(100), 1).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER a BEFORE UPDATE ON price_targets WHEN OLD.appid = 20
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        let before = s.targets(1).unwrap();
        assert_eq!(before.len(), 2);
        let second = Reached {
            appid: 20,
            ..reached(100)
        };
        let e = s.tell_targets(&[reached(100), second], true).unwrap_err();
        assert!(e.to_string().contains("disk full"), "{e}");
        let newer = [10, 20].map(|appid| row(1, appid, Region::Tw, 200, 2));
        let tx = s.merge(&[], &[], &[]).unwrap();
        super::merge(&tx, &newer).unwrap_err();
        drop(tx);
        s.set_target(1, 20, Region::Tw, Some(5), 2).unwrap_err();
        assert_eq!(s.targets(1).unwrap(), before);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reader cannot make the table, so to it a file of 1.2.0 has no targets; the app makes it.
    #[test]
    fn a_file_from_before_targets_opens_and_gets_them() {
        let dir = dir("old");
        let path = dir.join("notes.sqlite");
        drop(NotesStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE price_targets").unwrap();
        drop(conn);
        let (s, problems) = NotesStore::open_read_only(&path);
        let s = s.unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(s.targets(1).unwrap().is_empty() && s.all_targets().unwrap().is_empty());
        drop(s);
        let mut s = NotesStore::open(&path).unwrap();
        s.set_target(1, 10, Region::Tw, Some(100), 1).unwrap();
        assert_eq!(s.targets(1).unwrap().len(), 1);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_region_of_a_newer_version_stays_in_the_file() {
        let dir = dir("region");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        s.set_target(1, 10, Region::Tw, Some(100), 1).unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("INSERT INTO price_targets VALUES (1, 10, 'XX', 7, 1, 0)")
            .unwrap();
        assert_eq!(s.all_targets().unwrap().len(), 1);
        s.set_target(1, 10, Region::Tw, None, 2).unwrap();
        let left = "SELECT cents FROM price_targets";
        let cents: u32 = conn.query_row(left, [], |r| r.get(0)).unwrap();
        assert_eq!(cents, 7);
        drop((s, conn));
        let want = "1 target price is for a store region that this version does not know (saved by \
             a newer version). It stays in the file, but is not shown or put in backups";
        let (s, problems) = NotesStore::open_or_recover(&path, 5);
        assert_eq!(problems, [want]);
        drop(s);
        let (s, problems) = NotesStore::open_read_only(&path);
        assert_eq!(problems, [want]);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
