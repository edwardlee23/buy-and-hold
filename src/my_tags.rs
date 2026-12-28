//! The user's own tags on games: the names and the table `my_tags` in notes.sqlite.
//!
//! One row per game and tag. `key` is the name in lower case, which SQLite itself only does for
//! ASCII; as part of the primary key it keeps a game from having a tag twice. An account spells a
//! tag one way: whatever adds a row takes the spelling that is in use.
//!
//! NotesStore (notes.rs) owns the file and the transactions; the functions here run inside them.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::model::cmp_tag_names;
use crate::t;
use crate::undo::{Key, Row, Rows};

/// Longest name, in characters.
pub const NAME_MAX: usize = 40;
/// Most tags the user can put on one game. A restore or an import may pass it: they drop nothing.
pub const PER_GAME_MAX: usize = 20;

/// The tags of one account (appid → names in display order).
pub type TagMap = HashMap<u32, Vec<String>>;

/// One tag of one game in a backup file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagRow {
    pub account: u32,
    pub appid: u32,
    pub name: String,
    /// When the game got the tag or the tag was renamed. Nothing reads it yet; it is kept because
    /// it could not be worked out later.
    pub updated_at: i64,
}

/// Two names are the same tag when their keys are equal.
pub fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The name without the spaces around it, or why it cannot be one.
pub fn clean(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(t!("my_tags.empty"));
    }
    if name.chars().any(char::is_control) {
        return Err(t!("my_tags.control"));
    }
    if name.chars().count() > NAME_MAX {
        return Err(t!("my_tags.too_long", max = NAME_MAX));
    }
    Ok(name)
}

/// The tags of one account, or of all, sorted by account and appid. A file that the app has not
/// opened since it has this table lacks it, and a reader cannot make it: there are no tags then.
pub fn rows(conn: &Connection, account: Option<u32>) -> rusqlite::Result<Vec<TagRow>> {
    let sql = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'my_tags'";
    if !conn.prepare(sql)?.exists([])? {
        return Ok(Vec::new());
    }
    conn.prepare(
        "SELECT accountid, appid, name, updated_at FROM my_tags
         WHERE ?1 IS NULL OR accountid = ?1 ORDER BY accountid, appid, key",
    )?
    .query_map([account], |r| {
        Ok(TagRow {
            account: r.get(0)?,
            appid: r.get(1)?,
            name: r.get(2)?,
            updated_at: r.get(3)?,
        })
    })?
    .collect()
}

pub fn load(conn: &Connection, account: u32) -> rusqlite::Result<TagMap> {
    let rows = rows(conn, Some(account))?;
    Ok(collect(rows.into_iter().map(|row| (row.appid, row.name))))
}

/// The tags in rows that were read already.
pub fn by_game(rows: Rows<Stored>) -> TagMap {
    collect(rows.into_iter().map(|((appid, _), row)| (appid, row.name)))
}

fn collect(rows: impl Iterator<Item = (u32, String)>) -> TagMap {
    let mut tags = TagMap::new();
    for (appid, name) in rows {
        tags.entry(appid).or_default().push(name);
    }
    for names in tags.values_mut() {
        names.sort_by(|a, b| cmp_tag_names(a, b));
    }
    tags
}

/// A row as it is stored; its key has the `key` of the tag.
#[derive(Clone, Debug)]
pub struct Stored {
    name: String,
    updated_at: i64,
}

impl Row for Stored {
    fn read(conn: &Connection, account: u32) -> rusqlite::Result<Rows<Stored>> {
        conn.prepare("SELECT appid, key, name, updated_at FROM my_tags WHERE accountid = ?1")?
            .query_map([account], |r| {
                let row = Stored {
                    name: r.get(2)?,
                    updated_at: r.get(3)?,
                };
                Ok(((r.get(0)?, r.get(1)?), row))
            })?
            .collect()
    }

    fn same(&self, other: &Stored) -> bool {
        self.name == other.name
    }

    fn at(&self) -> i64 {
        self.updated_at
    }

    fn write(
        conn: &Connection,
        account: u32,
        (appid, key): &Key,
        row: Option<&Stored>,
        at: i64,
    ) -> rusqlite::Result<()> {
        match row {
            Some(row) => conn
                .prepare_cached(
                    "INSERT OR REPLACE INTO my_tags (accountid, appid, key, name, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![account, appid, key, row.name, at])?,
            None => conn
                .prepare_cached(
                    "DELETE FROM my_tags WHERE accountid = ?1 AND appid = ?2 AND key = ?3",
                )?
                .execute(params![account, appid, key])?,
        };
        Ok(())
    }
}

/// How each account spells its tags: (account, key) → name.
type Spellings = HashMap<(u32, String), String>;

fn spellings(conn: &Connection) -> rusqlite::Result<Spellings> {
    conn.prepare("SELECT DISTINCT accountid, key, name FROM my_tags")?
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
        .collect()
}

/// Gives a game a tag, in the spelling that the account has for it. Returns false when it has the
/// tag already; its row stays as it is.
fn insert(conn: &Connection, known: &mut Spellings, row: &TagRow) -> rusqlite::Result<bool> {
    let key = key(&row.name);
    let name = known
        .entry((row.account, key.clone()))
        .or_insert_with(|| row.name.trim().to_string());
    let added = conn.execute(
        "INSERT INTO my_tags (accountid, appid, key, name, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT DO NOTHING",
        params![row.account, row.appid, key, *name, row.updated_at],
    )?;
    Ok(added > 0)
}

/// Removes tags from and adds them to each of the games. The limit per game only stops a game from
/// getting one more: with more tags after a restore it can still be edited.
pub fn edit(
    conn: &Connection,
    account: u32,
    ids: &[u32],
    add: &[String],
    remove: &[String],
    now: i64,
) -> Result<(), String> {
    for name in add {
        clean(name)?;
    }
    let text = |e: rusqlite::Error| e.to_string();
    let mut known = spellings(conn).map_err(text)?;
    for &appid in ids {
        for name in remove {
            conn.execute(
                "DELETE FROM my_tags WHERE accountid = ?1 AND appid = ?2 AND key = ?3",
                params![account, appid, key(name)],
            )
            .map_err(text)?;
        }
        let mut added = false;
        for name in add {
            let row = TagRow {
                account,
                appid,
                name: name.clone(),
                updated_at: now,
            };
            added |= insert(conn, &mut known, &row).map_err(text)?;
        }
        let count: u32 = conn
            .query_row(
                "SELECT COUNT(*) FROM my_tags WHERE accountid = ?1 AND appid = ?2",
                [account, appid],
                |r| r.get(0),
            )
            .map_err(text)?;
        if added && count > PER_GAME_MAX as u32 {
            return Err(t!("my_tags.too_many", max = PER_GAME_MAX));
        }
    }
    Ok(())
}

/// Adds the rows that are missing.
pub fn merge(conn: &Connection, rows: &[TagRow]) -> rusqlite::Result<()> {
    let mut known = spellings(conn)?;
    for row in rows {
        insert(conn, &mut known, row)?;
    }
    Ok(())
}

/// Renames a tag on every game of the account. A name that another tag has is refused: which games
/// had which of the two could not be told apart afterwards.
pub fn rename(
    conn: &Connection,
    account: u32,
    from: &str,
    to: &str,
    now: i64,
) -> Result<(), String> {
    let to = clean(to)?;
    let text = |e: rusqlite::Error| e.to_string();
    let (old, new) = (key(from), key(to));
    let taken = conn
        .prepare("SELECT 1 FROM my_tags WHERE accountid = ?1 AND key = ?2")
        .and_then(|mut s| s.exists(params![account, new]))
        .map_err(text)?;
    if old != new && taken {
        return Err(t!("my_tags.name_taken", name = to));
    }
    let renamed = conn
        .execute(
            "UPDATE my_tags SET key = ?3, name = ?4, updated_at = ?5
             WHERE accountid = ?1 AND key = ?2",
            params![account, old, new, to, now],
        )
        .map_err(text)?;
    if renamed == 0 {
        return Err(t!("my_tags.not_found", tags = from));
    }
    Ok(())
}

/// Takes a tag off every game of the account.
pub fn delete(conn: &Connection, account: u32, name: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM my_tags WHERE accountid = ?1 AND key = ?2",
        params![account, key(name)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::{NoteChange, NotesStore};
    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bnh-my-tags-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn change(add: &[&str], remove: &[&str]) -> NoteChange {
        let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        NoteChange {
            add_tags: owned(add),
            remove_tags: owned(remove),
            ..NoteChange::default()
        }
    }

    fn add(s: &mut NotesStore, account: u32, ids: &[u32], names: &[&str]) {
        s.change(account, ids, &change(names, &[]), 100).unwrap();
    }

    fn tags(s: &NotesStore, account: u32) -> Vec<(u32, Vec<String>)> {
        let mut all: Vec<_> = s.tags(account).unwrap().into_iter().collect();
        all.sort_unstable();
        all
    }

    fn map(want: &[(u32, &[&str])]) -> Vec<(u32, Vec<String>)> {
        (want.iter())
            .map(|(id, names)| (*id, names.iter().map(|n| n.to_string()).collect()))
            .collect()
    }

    fn row(account: u32, appid: u32, name: &str, at: i64) -> TagRow {
        TagRow {
            account,
            appid,
            name: name.into(),
            updated_at: at,
        }
    }

    #[test]
    fn tags_survive_reopening_on_two_accounts_apart() {
        let dir = dir("reopen");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        add(&mut s, 1, &[10, 20], &["Short"]);
        add(&mut s, 1, &[10], &["co-op"]);
        add(&mut s, 2, &[10], &["Deck"]);
        drop(s);
        let mut s = NotesStore::open(&path).unwrap();
        assert_eq!(
            tags(&s, 1),
            map(&[(10, &["co-op", "Short"]), (20, &["Short"])])
        );
        assert_eq!(tags(&s, 2), map(&[(10, &["Deck"])]));
        assert!(s.load(1).unwrap().is_empty(), "a tag is not a note");
        // Renaming and deleting stay within the account too.
        add(&mut s, 2, &[10], &["Short"]);
        s.rename_tag(1, "Short", "Brief", 200).unwrap();
        s.delete_tag(1, "co-op").unwrap();
        assert_eq!(tags(&s, 1), map(&[(10, &["Brief"]), (20, &["Brief"])]));
        assert_eq!(tags(&s, 2), map(&[(10, &["Deck", "Short"])]));
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tag_has_one_spelling_in_an_account() {
        let mut s = NotesStore::open_in_memory().unwrap();
        add(&mut s, 1, &[10], &["  Übung "]);
        // SQLite itself does not fold letters that are not ASCII.
        add(&mut s, 1, &[10, 20], &["ÜBUNG"]);
        add(&mut s, 2, &[10], &["ÜBUNG"]);
        assert_eq!(tags(&s, 1), map(&[(10, &["Übung"]), (20, &["Übung"])]));
        assert_eq!(tags(&s, 2), map(&[(10, &["ÜBUNG"])]));
        let (_, left, _) = s.change(1, &[20], &change(&[], &["übung"]), 200).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(tags(&s, 1), map(&[(10, &["Übung"])]));
    }

    #[test]
    fn names_and_the_number_per_game_are_limited() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let mut try_add = |ids: &[u32], name: &str| {
            s.change(1, ids, &change(&[name], &[]), 1)
                .map(|(_, tags, _)| tags.values().map(Vec::len).sum::<usize>())
        };
        for (name, want) in [
            (" ", "a tag needs a name"),
            (
                "a\nb",
                "a tag cannot contain line breaks or other control characters",
            ),
            (
                &"é".repeat(NAME_MAX + 1),
                "a tag can have at most 40 characters",
            ),
        ] {
            assert_eq!(try_add(&[10], name).unwrap_err(), want);
        }
        assert_eq!(try_add(&[10], &"é".repeat(NAME_MAX)), Ok(1));
        for i in 1..PER_GAME_MAX {
            try_add(&[10], &i.to_string()).unwrap();
        }
        let full = "a game can have at most 20 of your own tags";
        assert_eq!(try_add(&[20, 10], "more").unwrap_err(), full);
        assert_eq!(try_add(&[10], "1"), Ok(PER_GAME_MAX), "it has this one");
        assert!(!s.tags(1).unwrap().contains_key(&20), "none was changed");
        // One goes and one comes.
        s.change(1, &[10], &change(&["more"], &["1"]), 1).unwrap();
        assert_eq!(s.tags(1).unwrap()[&10].len(), PER_GAME_MAX);
    }

    #[test]
    fn renaming_changes_every_game_and_takes_no_name_in_use() {
        let mut s = NotesStore::open_in_memory().unwrap();
        add(&mut s, 1, &[10, 20], &["a"]);
        add(&mut s, 1, &[20], &["b"]);
        let before = tags(&s, 1);
        for (from, to, want) in [
            ("a", "B", "you already have a tag named “B”"),
            ("a", " ", "a tag needs a name"),
            ("c", "d", "None of your own tags has this name: c"),
        ] {
            assert_eq!(s.rename_tag(1, from, to, 200).unwrap_err(), want);
            assert_eq!(tags(&s, 1), before);
        }
        s.rename_tag(1, "a", "A", 200).unwrap();
        assert_eq!(tags(&s, 1), map(&[(10, &["A"]), (20, &["A", "b"])]));
        s.rename_tag(1, "a", " c ", 300).unwrap();
        assert_eq!(tags(&s, 1), map(&[(10, &["c"]), (20, &["b", "c"])]));
        let times: Vec<i64> = s.all_tags().unwrap().iter().map(|t| t.updated_at).collect();
        assert_eq!(times, [300, 100, 300]);
        // The key moved with the name.
        add(&mut s, 1, &[10], &["C"]);
        assert_eq!(tags(&s, 1)[0], map(&[(10, &["c"])])[0]);
    }

    /// The second row of each write fails: nothing of it stays.
    #[test]
    fn a_write_that_fails_halfway_changes_nothing() {
        let dir = dir("fail");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        add(&mut s, 1, &[10, 20], &["old"]);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER a BEFORE INSERT ON my_tags WHEN NEW.appid = 20
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;
                 CREATE TRIGGER b BEFORE UPDATE ON my_tags WHEN OLD.appid = 20
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;
                 CREATE TRIGGER c BEFORE DELETE ON my_tags WHEN OLD.appid = 20
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        let before = s.all_tags().unwrap();
        let both = NoteChange {
            rating: Some(Some(5)),
            ..change(&["new"], &[])
        };
        let failed = [
            s.change(1, &[10, 20], &both, 200).unwrap_err(),
            (s.change(1, &[10, 20], &change(&[], &["old"]), 200)).unwrap_err(),
            s.rename_tag(1, "old", "new", 200).unwrap_err(),
            s.delete_tag(1, "old").unwrap_err().to_string(),
            (s.merge(&[], &[row(1, 10, "new", 1), row(1, 20, "new", 1)], &[]))
                .map(drop)
                .unwrap_err()
                .to_string(),
        ];
        for e in failed {
            assert!(e.contains("disk full"), "{e}");
        }
        assert_eq!(s.all_tags().unwrap(), before);
        assert!(s.load(1).unwrap().is_empty(), "nor is the rating");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What only one side has is in the result, whichever side is restored into which.
    #[test]
    fn merging_keeps_the_tags_of_both_sides() {
        let sides = [
            vec![
                row(1, 10, "Same", 5),
                row(1, 10, "left", 1),
                row(2, 10, "x", 1),
            ],
            vec![
                row(1, 10, "SAME", 9),
                row(1, 20, "same", 9),
                row(1, 20, "right", 1),
            ],
        ];
        for (here, spelling, time) in [(0, "Same", 5), (1, "SAME", 9)] {
            let mut s = NotesStore::open_in_memory().unwrap();
            s.merge(&[], &sides[here], &[]).unwrap().commit().unwrap();
            s.merge(&[], &sides[1 - here], &[])
                .unwrap()
                .commit()
                .unwrap();
            let want = map(&[(10, &["left", spelling]), (20, &["right", spelling])]);
            assert_eq!(tags(&s, 1), want, "the spelling here stays");
            assert_eq!(tags(&s, 2), map(&[(10, &["x"])]));
            let all = s.all_tags().unwrap();
            assert!(all.contains(&row(1, 10, spelling, time)), "{all:?}");
            s.merge(&[], &sides[1 - here], &[])
                .unwrap()
                .commit()
                .unwrap();
            assert_eq!(s.all_tags().unwrap(), all, "a second time adds nothing");
        }
    }

    #[test]
    fn a_merge_drops_no_tag_for_the_limit_per_game() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let rows: Vec<TagRow> = (0..=PER_GAME_MAX)
            .map(|i| row(1, 10, &i.to_string(), 1))
            .collect();
        s.merge(&[], &rows, &[]).unwrap().commit().unwrap();
        assert_eq!(s.tags(1).unwrap()[&10].len(), PER_GAME_MAX + 1);
        // A tag that such a game has already is no new one: a bulk change with it goes through.
        add(&mut s, 1, &[10, 20], &["0"]);
        assert_eq!(s.tags(1).unwrap()[&20], ["0"]);
        assert!(s.change(1, &[10], &change(&["new"], &[]), 1).is_err());
    }

    /// The table of 1.2.0 and one note.
    const OLD_FILE: &str = "CREATE TABLE notes (
            accountid INTEGER NOT NULL, appid INTEGER NOT NULL, status TEXT NULL,
            rating INTEGER NULL, note TEXT NULL, updated_at INTEGER NOT NULL,
            PRIMARY KEY (accountid, appid));
        INSERT INTO notes VALUES (1, 10, 'want', 4, 'n', 1);";

    /// A reader cannot make the table, so to it an old file has no tags; the app makes it.
    #[test]
    fn a_file_from_before_tags_opens_and_gets_them() {
        let dir = dir("old");
        let path = dir.join("notes.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch(OLD_FILE)
            .unwrap();
        let (s, problems) = NotesStore::open_read_only(&path);
        let s = s.unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(s.tags(1).unwrap().is_empty() && s.all_tags().unwrap().is_empty());
        assert_eq!(s.load(1).unwrap().len(), 1);
        assert!(s.export_json(1).is_ok());
        drop(s);
        let (s, problems) = NotesStore::open_or_recover(&path, 5);
        let mut s = s.unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        add(&mut s, 1, &[10], &["a"]);
        assert_eq!(tags(&s, 1), map(&[(10, &["a"])]));
        assert_eq!(s.load(1).unwrap()[&10].text, "n");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A damaged page of the tags is found when the file is opened, and the file is kept.
    #[test]
    fn a_damaged_file_is_kept_with_its_tags() {
        let dir = dir("damaged");
        let path = dir.join("notes.sqlite");
        let mut s = NotesStore::open(&path).unwrap();
        let games: Vec<u32> = (1..=2000).collect();
        add(&mut s, 1, &games, &[&"x".repeat(NAME_MAX)]);
        drop(s);
        let mut bytes = std::fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid..mid + 4096].fill(0xFF);
        std::fs::write(&path, &bytes).unwrap();
        let (s, problems) = NotesStore::open_or_recover(&path, 5);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(s.unwrap().all_tags().unwrap().is_empty());
        assert!(std::fs::read(dir.join("notes.sqlite.5.bak")).unwrap() == bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_export_carries_the_tags_and_an_import_only_adds() {
        let mut s = NotesStore::open_in_memory().unwrap();
        let rated = NoteChange {
            rating: Some(Some(5)),
            ..change(&["a", "b"], &[])
        };
        s.change(1, &[10], &rated, 50).unwrap();
        add(&mut s, 1, &[20], &["a"]);
        add(&mut s, 3, &[30], &["other account"]);
        let json = s.export_json(1).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        // 1.2.0 takes version 1 and ignores the list of tags. An entry for game 20 in the notes
        // would delete the note that it has there.
        assert_eq!(value["version"], 1);
        assert_eq!(
            value["notes"],
            serde_json::json!([{"appid": 10, "rating": 5, "updated_at": 50}])
        );
        assert_eq!(value["my_tags"].as_array().unwrap().len(), 3);
        add(&mut s, 2, &[20], &["A", "mine"]);
        assert_eq!(s.import_json(2, &json, 99).unwrap(), (1, 2));
        assert_eq!(tags(&s, 2), map(&[(10, &["A", "b"]), (20, &["A", "mine"])]));
        let row = row(2, 10, "b", 50);
        assert!(s.all_tags().unwrap().contains(&row), "the time in the file");
        // A file without tags is as before, and without a time it is now.
        assert!(!s.export_json(4).unwrap().contains("my_tags"));
        let file = r#"{"version":1,"notes":[],"my_tags":[{"appid":1,"name":"z"}]}"#;
        s.import_json(4, file, 99).unwrap();
        assert_eq!(s.all_tags().unwrap().pop().unwrap().updated_at, 99);
    }
}
