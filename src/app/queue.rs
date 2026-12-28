//! The play queue of the account shown: changing it, and the places in the rows.

use super::App;
use super::data::now_secs;
use super::undo::What;
use crate::queue::QueueChange;
use crate::t;

impl App {
    /// Changes the queue of account; returns whether that was saved.
    pub(super) fn change_queue(&mut self, account: u32, change: &QueueChange) -> bool {
        let result = self.store_for(account).and_then(|store| {
            (store.change_queue(account, change, now_secs()))
                .map_err(|e| t!("queue.save_failed", error = e))
        });
        let (games, replaced) = match result {
            Ok(saved) => saved,
            Err(e) => {
                self.push_error(e);
                return false;
            }
        };
        if self.current_account().map(|a| a.account_id) == Some(account) {
            self.set_queue(&games);
        }
        let what = match change {
            QueueChange::Add(_) | QueueChange::Remove(_) => What::Queue,
            QueueChange::Up(_) | QueueChange::Down(_) | QueueChange::Top(_) => What::QueueOrder,
        };
        self.record(replaced, what);
        true
    }

    /// Takes the queue that was read, and gives each row its place. One change can move every game
    /// after it, and nothing else of their rows depends on that: they are not built again.
    pub(super) fn set_queue(&mut self, games: &[u32]) {
        let places = games.iter().copied().zip(1..).collect();
        if self.queue == places {
            return;
        }
        self.queue = places;
        for r in &mut self.rows {
            r.queue = self.queue.get(&r.appid).copied();
        }
        self.resort();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::test_app::app;
    use super::*;
    use crate::app::action::Action;
    use crate::model::{SortField, SortKey};

    fn send(app: &mut App, action: Value) -> bool {
        let action: Action = serde_json::from_value(action).unwrap();
        app.act(action).ok
    }

    fn change(app: &mut App, change: Value) -> bool {
        send(
            app,
            json!({"type": "queue", "account": 1, "change": change}),
        )
    }

    /// The games as listed, with the cell of the column and the moves.
    fn listed(app: &App) -> Vec<(u32, String, Value)> {
        let rows = serde_json::to_value(app.table()).unwrap();
        (rows.as_array().unwrap().iter())
            .map(|r| {
                let cell = r["c"][17].as_str().unwrap().to_string();
                let id = r["id"].as_u64().unwrap() as u32;
                (id, cell, r["q"].clone())
            })
            .collect()
    }

    #[test]
    fn rows_show_their_place_and_where_they_can_go() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        app.settings.sort = vec![SortKey {
            field: SortField::Queue,
            descending: false,
        }];
        assert_eq!(listed(&app)[0].2, Value::Null);
        // 99 is not in the list.
        assert!(change(&mut app, json!({"add": [2, 99, 1]})));
        let row =
            |id, place: &str, up, down| (id, place.to_string(), json!({"up": up, "down": down}));
        assert_eq!(
            listed(&app)[..2],
            [row(2, "1", false, true), row(1, "3", true, false)]
        );
        // It keeps its place, so one step may only pass it.
        assert!(change(&mut app, json!({"up": 1})));
        assert_eq!(
            listed(&app)[..2],
            [row(2, "1", false, true), row(1, "2", true, true)]
        );
        assert!(change(&mut app, json!({"top": 1})));
        assert_eq!(listed(&app)[0], row(1, "1", false, true));
        assert!(change(&mut app, json!({"down": 1})));
        assert_eq!(listed(&app)[0], row(2, "1", false, true));
        app.settings.filter.queued_only = true;
        assert!(change(&mut app, json!({"remove": [2]})));
        assert_eq!(listed(&app), [row(1, "1", false, true)]);
        // Read again, as after switching the account.
        app.load_notes();
        app.rebuild_all(false);
        assert_eq!(listed(&app), [row(1, "1", false, true)]);
    }

    #[test]
    fn the_details_have_the_place_only_in_the_queue() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        app.rebuild_all(false);
        let place = |app: &App| {
            let d = serde_json::to_value(app.details(1).unwrap()).unwrap();
            let fields = d["fields"].as_array().unwrap();
            let field = fields.iter().find(|f| f["id"] == "queue");
            (d["queued"] == true, field.map(|f| f["value"].clone()))
        };
        assert_eq!(place(&app), (false, None));
        assert!(change(&mut app, json!({"add": [2, 1]})));
        assert_eq!(place(&app), (true, Some(json!("2"))));
    }

    #[test]
    fn a_full_queue_says_so() {
        let (mut app, _jobs, _ev) = app();
        app.load_notes();
        let many: Vec<u32> = (1..=201).collect();
        assert!(!change(&mut app, json!({"add": many})));
        assert!(app.queue.is_empty() && app.undo_text().is_none());
        assert_eq!(
            app.errors.lines(),
            ["Could not save the queue: it holds at most 200 games"]
        );
    }

    /// An action that was sent just before the account was switched.
    #[test]
    fn a_change_of_another_account_is_not_shown() {
        let (mut app, _jobs, _ev) = app();
        app.accounts.push(crate::steam::paths::Account {
            account_id: 2,
            steamid64: 2,
            persona_name: String::new(),
            most_recent: false,
        });
        app.load_notes();
        assert!(send(
            &mut app,
            json!({"type": "queue", "account": 2, "change": {"add": [1]}})
        ));
        assert!(app.queue.is_empty());
        let store = app.note_store.as_ref().unwrap();
        assert_eq!(store.queue(2).unwrap(), [1]);
    }
}
