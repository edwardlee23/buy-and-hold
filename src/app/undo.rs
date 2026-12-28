//! Undo of the last changes to the user's own data: notes, own tags, target prices and
//! the play queue.
//!
//! Each change leaves a step with the rows it replaced (crate::undo). The steps are in memory only
//! and belong to the account shown: loading an account, a restore and an import end them, as the
//! last two replace data in bulk and have their own way back.
//!
//! Undo takes the newest step first, so its rows are normally as it left them; where they are not,
//! the newer data stays and the message says so.

use super::App;
use super::data::now_secs;
use crate::model::Filter;
use crate::my_tags::key;
use crate::notes::NoteChange;
use crate::t;
use crate::undo::Replaced;

/// How many changes can be taken back; the oldest is dropped beyond it.
const STEPS_MAX: usize = 20;

/// The own tags that a filter includes and excludes.
type TagNames = [Vec<String>; 2];

/// Those of the current filter (None) and of each view, by its name.
type FilterTags = Vec<(Option<String>, TagNames)>;

/// What kind of change a step was.
pub(super) enum What {
    Status,
    Rating,
    /// The day a game was finished, without its status.
    FinishedOn,
    /// A remark; it is saved many times while it is typed, and the saves of one open editor are one
    /// step.
    Text {
        editor: Option<u32>,
    },
    Tags,
    /// Several fields at once.
    Note,
    /// A tag renamed everywhere, which the filter and the views followed.
    Renamed {
        from: String,
        to: String,
        before: FilterTags,
        after: FilterTags,
        /// The view that the current filter was taken from since; None while it is still the
        /// filter of the renaming.
        chosen: Option<String>,
    },
    Deleted {
        name: String,
    },
    Target,
    /// Games that came into the queue or left it.
    Queue,
    /// A game that moved in the queue.
    QueueOrder,
}

impl What {
    pub(super) fn of(change: &NoteChange, editor: Option<u32>) -> What {
        let tags = !(change.add_tags.is_empty() && change.remove_tags.is_empty());
        let fields = (
            change.status.is_some(),
            change.rating.is_some(),
            change.text.is_some(),
            change.finished_on.is_some(),
            tags,
        );
        match fields {
            (true, false, false, false, false) => What::Status,
            (false, true, false, false, false) => What::Rating,
            (false, false, true, false, false) => What::Text { editor },
            (false, false, false, true, false) => What::FinishedOn,
            (false, false, false, false, true) => What::Tags,
            _ => What::Note,
        }
    }
}

/// A change that can be taken back.
pub(super) struct Step {
    replaced: Replaced,
    what: What,
    count: usize,
    /// The name of the game when it is only one.
    name: Option<String>,
}

impl Step {
    /// The change in words, in the current language.
    fn text(&self) -> String {
        let games = match &self.name {
            Some(name) => name.clone(),
            None => t!("undo.games", count = self.count),
        };
        match &self.what {
            What::Status => t!("undo.status", games = games),
            What::Rating => t!("undo.rating", games = games),
            What::FinishedOn => t!("undo.finished_on", games = games),
            What::Text { .. } => t!("undo.text", games = games),
            What::Tags => t!("undo.tags", games = games),
            What::Note => t!("undo.note", games = games),
            What::Renamed { from, to, .. } => t!("undo.renamed", from = from, to = to),
            What::Deleted { name } => t!("undo.deleted", name = name),
            What::Target => t!("undo.target", games = games),
            What::Queue => t!("undo.queue", games = games),
            // The game that moved and those it passed: naming all would mislead.
            What::QueueOrder => t!("undo.queue_order"),
        }
    }
}

fn tag_names(filter: &mut Filter) -> [&mut Vec<String>; 2] {
    [&mut filter.my_tags, &mut filter.my_tags_excluded]
}

impl App {
    /// Remembers a change that was saved. One to an account that is not shown (sent by an editor
    /// that was open when the account was switched) cannot be undone.
    pub(super) fn record(&mut self, replaced: Replaced, what: What) {
        let shown = self.current_account().map(|a| a.account_id);
        if shown != Some(replaced.account()) {
            return;
        }
        if let What::Text { editor: Some(open) } = what
            && let Some(last) = self.undo.back_mut()
            && matches!(last.what, What::Text { editor: Some(e) } if e == open)
            && last.replaced.absorb(&replaced)
        {
            if last.replaced.is_empty() {
                self.undo.pop_back();
            }
            return;
        }
        let games = replaced.games();
        let Some(&first) = games.first() else {
            return;
        };
        let step = Step {
            name: (games.len() == 1).then(|| self.game_name(first)),
            count: games.len(),
            replaced,
            what,
        };
        if self.undo.len() == STEPS_MAX {
            self.undo.pop_front();
        }
        self.undo.push_back(step);
    }

    /// What an undo would take back; None with nothing to undo.
    pub(super) fn undo_text(&self) -> Option<String> {
        self.undo.back().map(Step::text)
    }

    /// Takes the last change back. Returns false when that could not be saved; the step stays then.
    pub(super) fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop_back() else {
            return true;
        };
        let result = self.store_for(step.replaced.account()).and_then(|store| {
            (store.undo(&step.replaced, now_secs())).map_err(|e| t!("undo.failed", error = e))
        });
        let undone = match result {
            Ok(undone) => undone,
            Err(e) => {
                self.undo.push_back(step);
                self.push_error(e);
                return false;
            }
        };
        let done = t!("undo.done", change = step.text());
        self.notice = Some(match undone.left.len() {
            0 => done,
            left => t!("undo.left", result = done, count = left),
        });
        if !undone.restored.is_empty() {
            self.restore_filter_tags(&step.what);
        }
        self.load_notes();
        self.update_rows(&undone.restored);
        self.touch(true);
        true
    }

    pub(super) fn filter_tags(&self) -> FilterTags {
        let views = (self.settings.views.iter()).map(|v| (Some(v.name.clone()), &v.filter));
        std::iter::once((None, &self.settings.filter))
            .chain(views)
            .map(|(view, f)| (view, [f.my_tags.clone(), f.my_tags_excluded.clone()]))
            .collect()
    }

    /// Remembers that the current filter is now that of the active view, not the one from before.
    pub(super) fn filter_from_view(&mut self) {
        for step in &mut self.undo {
            if let What::Renamed { chosen, .. } = &mut step.what {
                chosen.clone_from(&self.settings.active_view);
            }
        }
    }

    /// Gives the filter and the views the old name of a renamed tag again. A filter taken from a
    /// view since is treated as that view. One whose tags are still as the rename left them gets
    /// exactly those from before. In the others, changed or saved since, the new name is replaced,
    /// as no game has that tag any more. One that named the new tag already, such as another
    /// account's, keeps it; a view renamed since is not recognized as one.
    fn restore_filter_tags(&mut self, step: &What) {
        let What::Renamed {
            from,
            to,
            before,
            after,
            chosen,
        } = step
        else {
            return;
        };
        let mut changed = false;
        let views = self.settings.views.iter_mut();
        let views = views.map(|v| (Some(&v.name), &mut v.filter));
        let current = (chosen.as_ref(), &mut self.settings.filter);
        for (view, filter) in std::iter::once(current).chain(views) {
            let known = (before.iter().zip(after))
                .find(|((name, _), _)| name.as_ref() == view)
                .map(|((_, old), (_, new))| (old, new));
            if let Some((old, new)) = known {
                let names = tag_names(filter);
                if old != new && names.iter().zip(new).all(|(now, new)| **now == *new) {
                    for (now, old) in names.into_iter().zip(old) {
                        now.clone_from(old);
                    }
                    changed = true;
                    continue;
                }
                if old == new && old.iter().flatten().any(|name| key(name) == key(to)) {
                    continue;
                }
            }
            changed |= filter.rename_my_tag(to, from);
        }
        if changed {
            // At once, as when the tag was renamed.
            self.mark_dirty();
            self.save_now();
            self.players_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;
    use serde_json::{Value, json};

    use super::super::test_app::app;
    use super::*;
    use crate::app::action::Action;
    use crate::history::History;
    use crate::i18n::{Lang, with_lang};
    use crate::notes::NotesStore;
    use crate::settings::ViewAction;
    use crate::steam::paths::Account;

    /// An App whose notes and settings are files in a folder of its own, and what is in them:
    /// game 1 has a full note, two tags and a target price that the user was told of; game 2 has a
    /// status of a newer version and one of the tags; games 2, 1 and 7 are in the queue.
    struct Rig {
        app: App,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.app.note_store = None;
            self.app.history.close();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str) -> Rig {
            let dir = std::env::temp_dir().join(format!("bnh-undo-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("notes.sqlite");
            let (mut app, _jobs, _ev) = app();
            app.jobs = None;
            app.paths.notes = path.clone();
            app.paths.settings = dir.join("settings.json");
            app.accounts.push(Account {
                account_id: 2,
                steamid64: 2,
                persona_name: String::new(),
                most_recent: false,
            });
            app.note_store = Some(NotesStore::open(&path).unwrap());
            let rig = Rig { app, dir };
            rig.sql(
                "INSERT INTO notes (accountid, appid, status, rating, note, updated_at)
                    VALUES (1, 1, 'finished', 4, 'Great ending', 100),
                    (1, 2, 'paused', NULL, NULL, 100), (2, 1, 'want', NULL, NULL, 100);
                 INSERT INTO my_tags VALUES (1, 1, 'short', 'Short', 100),
                    (1, 1, 'deck', 'Deck', 100), (1, 2, 'deck', 'Deck', 100),
                    (2, 1, 'deck', 'DECK', 100);
                 INSERT INTO price_targets VALUES (1, 1, 'TW', 20000, 100, 1),
                    (1, 1, 'US', 500, 100, 0), (2, 1, 'TW', 100, 100, 0);
                 INSERT INTO queue VALUES (1, 2, 1, 100), (1, 1, 2, 100), (1, 7, 3, 100),
                    (2, 1, 1, 100);",
            );
            let mut rig = rig;
            rig.app.load_notes();
            rig.app.rebuild_all(false);
            rig
        }

        fn conn(&self) -> Connection {
            Connection::open(self.path("notes.sqlite")).unwrap()
        }

        fn sql(&self, sql: &str) {
            self.conn().execute_batch(sql).unwrap();
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }

        /// Every row of the four tables without its time.
        fn rows(&self) -> Vec<String> {
            let conn = self.conn();
            let mut rows = Vec::new();
            for sql in [
                "SELECT concat_ws('|', 'note', accountid, appid, quote(status), quote(rating),
                    quote(note), quote(finished_on)) FROM notes ORDER BY 1",
                "SELECT concat_ws('|', 'tag', accountid, appid, key, name) FROM my_tags ORDER BY 1",
                "SELECT concat_ws('|', 'target', accountid, appid, region, cents, told)
                    FROM price_targets ORDER BY 1",
                "SELECT concat_ws('|', 'queue', accountid, position, appid) FROM queue ORDER BY 1",
            ] {
                let mut stmt = conn.prepare(sql).unwrap();
                let found = stmt.query_map([], |r| r.get(0)).unwrap();
                rows.extend(found.map(Result::unwrap));
            }
            rows
        }

        fn send(&mut self, action: Value) -> bool {
            let action: Action = serde_json::from_value(action).unwrap();
            self.app.act(action).ok
        }

        fn bulk(&mut self, ids: &[u32], change: Value) {
            let action = json!({"type": "bulk_note", "account": 1, "ids": ids, "change": change});
            assert!(self.send(action), "{:?}", self.app.errors.lines());
        }

        fn typed(&mut self, id: u32, text: &str, editor: Option<u32>) {
            let action = json!({"type": "save_note", "account": 1, "id": id,
                "change": {"text": text}, "editor": editor});
            assert!(self.send(action), "{:?}", self.app.errors.lines());
        }

        fn undo(&mut self) -> bool {
            self.send(json!({"type": "undo"}))
        }

        fn ui(&self, field: &str) -> Value {
            serde_json::to_value(self.app.ui()).unwrap()[field].take()
        }

        /// What is shown of the notes, tags and targets of the two games.
        fn shown(&self) -> Vec<String> {
            let mut rows: Vec<String> = (self.app.rows.iter())
                .map(|r| format!("{} {:?} {:?} {:?}", r.appid, r.note, r.my_tags, r.queue))
                .collect();
            rows.sort_unstable();
            rows.push(format!(
                "{:?}",
                self.app.targets.get(&(1, crate::region::Region::Tw))
            ));
            rows
        }
    }

    #[test]
    fn undo_gives_back_exactly_the_rows_from_before() {
        let bulk = |ids: &[u32], change: Value| json!({"type": "bulk_note", "account": 1, "ids": ids, "change": change});
        let target = |id: u32, region: &str, amount: Option<u32>| json!({"type": "set_target", "account": 1, "id": id, "region": region, "amount": amount});
        let queue = |change: Value| json!({"type": "queue", "account": 1, "change": change});
        let rename =
            |to: &str| json!({"type": "rename_my_tag", "account": 1, "from": " deck", "to": to});
        for (action, text) in [
            (bulk(&[1], json!({"status": "want"})), "Status of App 1"),
            (
                bulk(&[1, 2], json!({"status": "want"})),
                "Status of 2 games",
            ),
            (bulk(&[1, 2], json!({"status": null})), "Status of 2 games"),
            // They leave the queue too.
            (
                bulk(&[1, 2], json!({"status": "abandoned"})),
                "Status of 2 games",
            ),
            // It was finished already, and only leaves the queue.
            (bulk(&[1], json!({"status": "finished"})), "Status of App 1"),
            (queue(json!({"add": [1, 5]})), "Queue place of App 5"),
            (queue(json!({"remove": [2, 7]})), "Queue place of 2 games"),
            (queue(json!({"up": 1})), "Order of the queue"),
            (queue(json!({"down": 1})), "Order of the queue"),
            (queue(json!({"top": 7})), "Order of the queue"),
            (bulk(&[2], json!({"rating": 1})), "Rating of App 2"),
            (bulk(&[1, 2], json!({"rating": 1})), "Rating of 2 games"),
            // The other game has none already.
            (bulk(&[1, 2], json!({"rating": null})), "Rating of App 1"),
            // Finished now, so it gets a day; App 1 was finished already.
            (bulk(&[2], json!({"status": "finished"})), "Status of App 2"),
            (
                bulk(&[1], json!({"finished_on": "2020-02-29"})),
                "Finish date of App 1",
            ),
            (
                bulk(
                    &[1, 2],
                    json!({"status": "finished", "finished_on": "2020-02-29"}),
                ),
                "Note of 2 games",
            ),
            (bulk(&[1], json!({"text": "New"})), "Remark of App 1"),
            (bulk(&[1, 2], json!({"text": "New"})), "Remark of 2 games"),
            (bulk(&[1], json!({"text": null})), "Remark of App 1"),
            (
                bulk(&[1], json!({"status": null, "rating": null, "text": ""})),
                "Note of App 1",
            ),
            (
                bulk(&[2], json!({"rating": 3, "add_tags": ["new"]})),
                "Note of App 2",
            ),
            (bulk(&[2], json!({"add_tags": ["new"]})), "My tags of App 2"),
            (
                bulk(&[1, 2], json!({"add_tags": ["new", "SHORT"]})),
                "My tags of 2 games",
            ),
            (
                bulk(&[1], json!({"remove_tags": ["short"]})),
                "My tags of App 1",
            ),
            (
                bulk(
                    &[1, 2],
                    json!({"remove_tags": ["deck"], "add_tags": ["new"]}),
                ),
                "My tags of 2 games",
            ),
            (
                rename("Handheld "),
                "Renaming of the tag “deck” to “Handheld”",
            ),
            (rename("DECK"), "Renaming of the tag “deck” to “DECK”"),
            (
                json!({"type": "delete_my_tag", "account": 1, "name": "Deck "}),
                "Deletion of the tag “Deck”",
            ),
            (target(1, "TW", Some(150)), "Target price of App 1"),
            (target(1, "TW", None), "Target price of App 1"),
            (target(2, "TW", Some(150)), "Target price of App 2"),
        ] {
            let mut rig = Rig::new("each");
            let (rows, shown) = (rig.rows(), rig.shown());
            assert_eq!(rig.ui("undo"), Value::Null);
            assert!(rig.send(action.clone()), "{:?}", rig.app.errors.lines());
            assert_ne!(rig.rows(), rows, "{action}");
            assert_eq!(rig.ui("undo"), text, "{action}");
            rig.app.take_changes();
            assert!(rig.undo());
            assert_eq!(rig.rows(), rows, "{action}");
            assert_eq!(rig.shown(), shown, "{action}");
            assert_eq!(rig.app.take_changes(), Some(true));
            assert_eq!(rig.ui("undo"), Value::Null, "{action}");
            assert_eq!(rig.ui("notice"), format!("Undone: {text}"));
            assert!(rig.app.errors.lines().is_empty());
        }
    }

    #[test]
    fn changes_are_undone_one_by_one_from_the_last() {
        let mut rig = Rig::new("order");
        let mut before = Vec::new();
        for change in [
            json!({"status": "want"}),
            json!({"rating": 2, "add_tags": ["a"]}),
            json!({"status": "playing", "remove_tags": ["a"]}),
            json!({"status": null, "rating": null, "text": null}),
        ] {
            before.push(rig.rows());
            rig.bulk(&[1, 2], change);
        }
        // Changes nothing, so there is nothing to undo.
        rig.bulk(&[1, 2], json!({"status": null}));
        while let Some(rows) = before.pop() {
            assert_ne!(rig.ui("undo"), Value::Null);
            assert!(rig.undo());
            assert_eq!(rig.rows(), rows);
        }
        assert_eq!(rig.ui("undo"), Value::Null);
        rig.app.notice = None;
        let rows = rig.rows();
        assert!(rig.undo(), "nothing to undo is no failure");
        assert_eq!((rig.rows(), rig.ui("notice")), (rows, Value::Null));
    }

    /// Otherwise the restore of a backup made before the undo would bring the undone value back.
    #[test]
    fn what_was_undone_is_later_than_the_change() {
        let times = "SELECT min(updated_at) FROM (
            SELECT updated_at FROM notes WHERE accountid = 1 AND appid = 1
            UNION ALL SELECT updated_at FROM my_tags WHERE accountid = 1 AND key = 'short'
            UNION ALL SELECT updated_at FROM price_targets WHERE accountid = 1 AND region = 'TW'
            UNION ALL SELECT updated_at FROM queue WHERE accountid = 1)";
        let time = |rig: &Rig| -> i64 { rig.conn().query_row(times, [], |r| r.get(0)).unwrap() };
        let change = |rig: &mut Rig| {
            rig.bulk(&[1], json!({"status": "want", "remove_tags": ["short"]}));
            assert!(rig.send(
                json!({"type": "set_target", "account": 1, "id": 1, "region": "TW",
                "amount": null})
            ));
            assert!(rig.send(json!({"type": "queue", "account": 1, "change": {"top": 1}})));
            assert!(rig.undo() && rig.undo() && rig.undo());
        };
        let mut rig = Rig::new("later");
        let start = now_secs();
        change(&mut rig);
        assert!((start..=now_secs()).contains(&time(&rig)));
        // The clock was ahead when these were written.
        let ahead = start + 1_000_000;
        for table in ["notes", "my_tags", "price_targets", "queue"] {
            rig.sql(&format!("UPDATE {table} SET updated_at = {ahead}"));
        }
        change(&mut rig);
        assert!(time(&rig) > ahead);
    }

    #[test]
    fn a_row_changed_since_is_left_alone() {
        let mut rig = Rig::new("since");
        rig.bulk(&[1, 2], json!({"status": "want"}));
        rig.sql("UPDATE notes SET rating = 1 WHERE accountid = 1 AND appid = 1");
        assert!(rig.undo());
        let rows = rig.rows();
        assert!(rows.contains(&"note|1|1|'want'|1|'Great ending'|NULL".to_string()));
        assert!(rows.contains(&"note|1|2|'paused'|NULL|NULL|NULL".to_string()));
        assert_eq!(
            rig.ui("notice"),
            "Undone: Status of 2 games. 1 game has been changed since and was left alone"
        );
        // A tag is renamed back on a game or not, never half.
        assert!(rig.send(
            json!({"type": "rename_my_tag", "account": 1, "from": "Deck", "to": "Handheld"})
        ));
        rig.sql("DELETE FROM my_tags WHERE key = 'handheld' AND appid = 2");
        assert!(rig.undo());
        assert_eq!(rig.app.my_tags_of(1), ["Deck", "Short"]);
        assert!(rig.app.my_tags_of(2).is_empty());
        // Gone, and there again.
        rig.bulk(&[1], json!({"status": null, "rating": null, "text": null}));
        rig.sql("INSERT INTO notes (accountid, appid, rating, updated_at) VALUES (1, 1, 5, 1)");
        assert!(rig.send(
            json!({"type": "set_target", "account": 1, "id": 2, "region": "TW", "amount": 9})
        ));
        rig.sql("UPDATE price_targets SET cents = 7 WHERE appid = 2");
        let rows = rig.rows();
        assert!(rig.undo() && rig.undo());
        assert_eq!(rig.rows(), rows);
        assert_eq!(
            rig.ui("notice"),
            "Undone: Note of App 1. 1 game has been changed since and was left alone"
        );
    }

    /// The queue comes back as a whole or not at all, and the status of the game either way.
    #[test]
    fn a_queue_changed_since_is_left_alone() {
        let mut rig = Rig::new("queue-since");
        let queue = |rig: &Rig| rig.app.note_store.as_ref().unwrap().queue(1).unwrap();
        rig.bulk(&[1], json!({"status": "abandoned"}));
        assert_eq!(queue(&rig), [2, 7]);
        rig.sql("DELETE FROM queue WHERE appid = 2");
        assert!(rig.undo());
        assert_eq!(queue(&rig), [7]);
        let status = rig.app.note_of(1).status;
        assert_eq!(status, Some(crate::notes::NoteStatus::Finished));
        assert_eq!(
            rig.ui("notice"),
            "Undone: Status of App 1. 1 game has been changed since and was left alone"
        );
    }

    #[test]
    fn a_failed_undo_changes_nothing_and_can_be_tried_again() {
        let mut rig = Rig::new("fail");
        let before = rig.rows();
        rig.bulk(&[1, 2], json!({"status": "want", "remove_tags": ["deck"]}));
        let after = rig.rows();
        // Fails at the last row, after the notes were written back.
        rig.sql(
            "CREATE TRIGGER fail BEFORE INSERT ON my_tags WHEN NEW.appid = 2
             BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        );
        assert!(!rig.undo());
        assert_eq!(rig.rows(), after);
        assert_eq!(rig.ui("undo"), "Note of 2 games");
        assert_eq!(rig.ui("notice"), Value::Null);
        assert_eq!(
            rig.app.errors.lines(),
            ["Could not undo the change; nothing was changed: disk full"]
        );
        rig.sql("DROP TRIGGER fail");
        assert!(rig.undo());
        assert_eq!(rig.rows(), before);
    }

    #[test]
    fn the_oldest_of_more_than_20_changes_is_dropped() {
        let mut rig = Rig::new("many");
        rig.bulk(&[1], json!({"text": "0"}));
        let after_first = rig.rows();
        for i in 1..=20 {
            rig.bulk(&[1], json!({"text": i.to_string()}));
        }
        for _ in 0..20 {
            assert_ne!(rig.ui("undo"), Value::Null);
            assert!(rig.undo());
        }
        assert_eq!(rig.ui("undo"), Value::Null);
        assert_eq!(rig.rows(), after_first);
    }

    #[test]
    fn another_account_a_restore_and_an_import_end_the_list() {
        fn switch(rig: &mut Rig) {
            // Late input of the account that was shown before is not in the list either.
            assert!(rig.send(json!({"type": "account", "id": 2})));
            rig.bulk(&[1], json!({"rating": 1}));
            assert_eq!(rig.ui("undo"), Value::Null);
            assert!(rig.send(json!({"type": "account", "id": 1})));
        }
        fn import(rig: &mut Rig) {
            let path = rig.path("import.json");
            std::fs::write(
                &path,
                r#"{"version":1,"notes":[{"appid":1,"note":"file"}]}"#,
            )
            .unwrap();
            rig.app.import_notes(&path).unwrap();
        }
        fn restore(rig: &mut Rig) {
            let records = rig.path("history.sqlite");
            rig.app.history = History::open(&records, 5, std::sync::Arc::new(|| {})).0;
            let path = rig.path("backup.json");
            rig.app.export_backup(&path, None).unwrap();
            rig.app.check_backup(&path, None).unwrap();
            rig.app.restore_backup().unwrap();
        }
        type Way = fn(&mut Rig);
        let ways: [(&str, Way); 3] = [("switch", switch), ("import", import), ("restore", restore)];
        for (name, way) in ways {
            let mut rig = Rig::new(name);
            rig.bulk(&[1], json!({"status": "want"}));
            assert_ne!(rig.ui("undo"), Value::Null);
            way(&mut rig);
            assert_eq!(rig.ui("undo"), Value::Null, "{name}");
        }
        // One that was refused ends nothing.
        let mut rig = Rig::new("refused");
        rig.bulk(&[1], json!({"status": "want"}));
        assert!(
            rig.app
                .import_notes(Path::new("no-such-notes.json"))
                .is_err()
        );
        assert_ne!(rig.ui("undo"), Value::Null);
    }

    #[test]
    fn a_change_to_the_second_account_can_be_undone_while_it_is_shown() {
        let mut rig = Rig::new("second");
        assert!(rig.send(json!({"type": "account", "id": 2})));
        let before = rig.rows();
        let change =
            json!({"type": "bulk_note", "account": 2, "ids": [1], "change": {"rating": 1}});
        assert!(rig.send(change));
        assert_ne!(rig.rows(), before);
        assert_ne!(rig.ui("undo"), Value::Null);
        assert!(rig.undo());
        assert_eq!(rig.rows(), before);
    }

    #[test]
    fn a_remark_typed_in_one_editor_is_one_step() {
        let mut rig = Rig::new("typing");
        let start = rig.rows();
        for text in ["Great", "Great e", "Great end"] {
            rig.typed(1, text, Some(7));
        }
        assert!(rig.undo());
        assert_eq!(rig.rows(), start);
        assert_eq!(rig.ui("undo"), Value::Null);
        // Another editor, another game, a sender without an editor, and a field in between.
        let mut before = Vec::new();
        for (id, text, editor) in [
            (1, "a", Some(1)),
            (1, "ab", Some(2)),
            (2, "a", Some(2)),
            (2, "ab", None),
            (2, "abc", None),
            (2, "abcd", Some(3)),
        ] {
            before.push(rig.rows());
            rig.typed(id, text, editor);
        }
        before.push(rig.rows());
        rig.bulk(&[2], json!({"rating": 1}));
        before.push(rig.rows());
        rig.typed(2, "abcde", Some(3));
        while let Some(rows) = before.pop() {
            assert!(rig.undo());
            assert_eq!(rig.rows(), rows);
        }
        assert_eq!(rig.ui("undo"), Value::Null);
    }

    #[test]
    fn a_remark_typed_and_deleted_again_leaves_no_step() {
        let mut rig = Rig::new("nothing");
        rig.typed(2, "a", Some(1));
        rig.typed(2, "", Some(1));
        assert_eq!(rig.ui("undo"), Value::Null);
        // The next one in the same editor counts from there.
        rig.typed(2, "b", Some(1));
        assert_eq!(rig.ui("undo"), "Remark of App 2");
    }

    /// Not when the row was changed elsewhere in between: undo would lose that.
    #[test]
    fn typing_goes_on_only_from_what_the_step_left() {
        let mut rig = Rig::new("between");
        rig.typed(2, "a", Some(1));
        rig.sql("UPDATE notes SET rating = 5 WHERE accountid = 1 AND appid = 2");
        let between = rig.rows();
        rig.typed(2, "ab", Some(1));
        assert!(rig.undo());
        assert_eq!(rig.rows(), between);
        assert_ne!(rig.ui("undo"), Value::Null);
    }

    #[test]
    fn undoing_a_rename_gives_the_filter_and_the_views_their_tag_back() {
        let mut rig = Rig::new("views");
        let pick = |rig: &mut Rig, item: Value| {
            assert!(rig.send(json!({"type": "filter_item", "item": item, "on": true})));
        };
        let view = |rig: &mut Rig, action: ViewAction| rig.app.act(Action::View { action });
        pick(&mut rig, json!({"my_tags": "Deck"}));
        view(&mut rig, ViewAction::SaveAs("same".into()));
        view(&mut rig, ViewAction::SaveAs("changed".into()));
        pick(&mut rig, json!({"my_tags_excluded": "Short"}));
        // Its tags are not those of the other views, so each must get its own back.
        view(&mut rig, ViewAction::SaveAs("other".into()));
        let before = rig.app.settings.clone();
        assert!(rig.send(
            json!({"type": "rename_my_tag", "account": 1, "from": "deck", "to": "Handheld"})
        ));
        assert_eq!(rig.app.settings.filter.my_tags, ["Handheld"]);
        let changed = |rig: &mut Rig| {
            let views = &mut rig.app.settings.views;
            let i = views.iter().position(|v| v.name == "changed").unwrap();
            views[i].filter.my_tags.push("more".into());
            views[i].clone()
        };
        let mut changed = changed(&mut rig);
        assert!(rig.undo());
        // What was added since stays.
        changed.filter.my_tags = vec!["deck".into(), "more".into()];
        let after = &rig.app.settings;
        assert_eq!(after.filter, before.filter);
        assert_eq!(
            rig.app.visible().len(),
            1,
            "game 1 has Short, so only 2 is shown"
        );
        for old in &before.views {
            let now = after.views.iter().find(|v| v.name == old.name).unwrap();
            let want = if old.name == "changed" { &changed } else { old };
            assert_eq!(now, want);
        }
        assert!(rig.app.settings_dirty.is_none(), "saved");
        let saved = crate::settings::load_settings(&rig.app.paths.settings);
        assert_eq!(saved.filter, before.filter);
        // With no game renamed back, the filter goes on with the new name.
        assert!(rig.send(
            json!({"type": "rename_my_tag", "account": 1, "from": "deck", "to": "Handheld"})
        ));
        rig.sql("DELETE FROM my_tags WHERE key = 'handheld'");
        assert!(rig.undo());
        assert_eq!(rig.app.settings.filter.my_tags, ["Handheld"]);
    }

    /// Views renamed, first saved or changed between the renaming of the tag and its undo.
    #[test]
    fn undoing_a_rename_reaches_views_named_or_saved_since() {
        let mut rig = Rig::new("views-since");
        let pick = |rig: &mut Rig, item: Value, on: bool| {
            assert!(rig.send(json!({"type": "filter_item", "item": item, "on": on})));
        };
        let view = |rig: &mut Rig, action: ViewAction| {
            assert!(rig.app.act(Action::View { action }).ok);
        };
        // It names the new tag before there is one, such as another account's.
        pick(&mut rig, json!({"my_tags": "handheld"}), true);
        view(&mut rig, ViewAction::SaveAs("had it".into()));
        pick(&mut rig, json!({"my_tags": "handheld"}), false);
        view(&mut rig, ViewAction::SaveAs("later".into()));
        view(&mut rig, ViewAction::SaveAs("without".into()));
        pick(&mut rig, json!({"my_tags": "Deck"}), true);
        view(&mut rig, ViewAction::SaveAs("v".into()));
        assert!(rig.send(
            json!({"type": "rename_my_tag", "account": 1, "from": "Deck", "to": "Handheld"})
        ));
        view(&mut rig, ViewAction::Rename("w".into()));
        view(&mut rig, ViewAction::SaveAs("new".into()));
        pick(&mut rig, json!({"my_tags": "Handheld"}), false);
        pick(&mut rig, json!({"my_tags_excluded": "Handheld"}), true);
        view(&mut rig, ViewAction::SaveAs("chosen".into()));
        view(&mut rig, ViewAction::Switch("had it".into()));
        pick(&mut rig, json!({"my_tags_excluded": "Short"}), true);
        view(&mut rig, ViewAction::Save);
        view(&mut rig, ViewAction::Switch("later".into()));
        pick(&mut rig, json!({"my_tags": "Handheld"}), true);
        view(&mut rig, ViewAction::Save);
        view(&mut rig, ViewAction::Switch("new".into()));
        assert!(rig.undo());
        assert_eq!(rig.app.visible().len(), 2);
        let saved = crate::settings::load_settings(&rig.app.paths.settings);
        assert_eq!(saved.views, rig.app.settings.views);
        let tags = |name: &str| {
            let views = &rig.app.settings.views;
            let filter = &views.iter().find(|v| v.name == name).unwrap().filter;
            [filter.my_tags.join(","), filter.my_tags_excluded.join(",")]
        };
        assert_eq!(tags("w"), ["Deck", ""]);
        assert_eq!(tags("new"), ["Deck", ""]);
        assert_eq!(tags("chosen"), ["", "Deck"]);
        assert_eq!(tags("later"), ["Deck", ""]);
        assert_eq!(tags("without"), ["", ""]);
        assert_eq!(tags("had it"), ["handheld", "Short"]);
        for name in ["w", "new"] {
            view(&mut rig, ViewAction::Switch(name.into()));
            assert_eq!(rig.app.visible().len(), 2, "{name}");
        }
    }

    /// The filter that a view brought is that of the view, also when its tags are those that the
    /// renaming left.
    #[test]
    fn undoing_a_rename_keeps_to_the_view_chosen_since() {
        let pick = |rig: &mut Rig, item: Value, on: bool| {
            assert!(rig.send(json!({"type": "filter_item", "item": item, "on": on})));
        };
        let view = |rig: &mut Rig, action: ViewAction| {
            assert!(rig.app.act(Action::View { action }).ok);
        };
        let switch = |name: &str| ViewAction::Switch(name.into());
        // The view at the renaming, what is chosen after it, and the tag of the filter at the end.
        for (at_first, chosen, want) in [
            ("v", vec![], "Deck"),
            ("v", vec![switch("other")], "Handheld"),
            ("v", vec![switch("other"), switch("v")], "Deck"),
            ("other", vec![ViewAction::Revert], "Handheld"),
        ] {
            let mut rig = Rig::new("view-chosen");
            pick(&mut rig, json!({"my_tags": "Handheld"}), true);
            view(&mut rig, ViewAction::SaveAs("other".into()));
            pick(&mut rig, json!({"my_tags": "Handheld"}), false);
            pick(&mut rig, json!({"my_tags": "Deck"}), true);
            view(&mut rig, ViewAction::SaveAs("v".into()));
            view(&mut rig, switch(at_first));
            if at_first == "other" {
                pick(&mut rig, json!({"my_tags": "Handheld"}), false);
                pick(&mut rig, json!({"my_tags": "Deck"}), true);
            }
            // Two steps: the choice of a view counts for the older one too.
            for (from, to) in [("Deck", "Handheld"), ("Short", "Brief")] {
                assert!(
                    rig.send(
                        json!({"type": "rename_my_tag", "account": 1, "from": from, "to": to})
                    )
                );
            }
            for action in chosen.clone() {
                view(&mut rig, action);
            }
            assert!(rig.undo() && rig.undo());
            let s = &rig.app.settings;
            assert_eq!(s.filter.my_tags, [want], "{at_first}, then {chosen:?}");
            assert!(!s.view_modified(), "{at_first}, then {chosen:?}");
        }
    }

    /// The rename takes the new name, left from a deleted tag, out of the other list.
    #[test]
    fn undoing_a_rename_gives_both_lists_of_the_filter_back() {
        let mut rig = Rig::new("lists");
        for item in [
            json!({"my_tags": "Short"}),
            json!({"my_tags_excluded": "Deck"}),
        ] {
            assert!(rig.send(json!({"type": "filter_item", "item": item, "on": true})));
        }
        let (rows, before) = (rig.rows(), rig.app.settings.filter.clone());
        assert!(rig.send(json!({"type": "delete_my_tag", "account": 1, "name": "Deck"})));
        assert!(
            rig.send(json!({"type": "rename_my_tag", "account": 1, "from": "Short", "to": "Deck"}))
        );
        assert_eq!(rig.app.settings.filter.my_tags, ["Deck"]);
        assert!(rig.app.settings.filter.my_tags_excluded.is_empty());
        assert!(rig.undo());
        assert_eq!(rig.app.settings.filter, before);
        assert!(rig.undo());
        assert_eq!(rig.rows(), rows);
    }

    /// The step is worded when it is shown, not when it is made.
    #[test]
    fn the_step_follows_the_language() {
        let mut rig = Rig::new("lang");
        rig.bulk(&[1, 2], json!({"status": "want"}));
        with_lang(Lang::De, || {
            assert_eq!(rig.ui("undo"), "Status von 2 Spielen");
        });
        assert_eq!(rig.ui("undo"), "Status of 2 games");
    }
}
