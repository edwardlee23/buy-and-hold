//! What bnh reads from an App opened with `App::load_blocking`: the same lists, rows and
//! records as the app, chosen with the same settings, so there is one implementation of the
//! sorting, filtering and score. Nothing here fetches, and only `write_output` writes.

use std::collections::HashSet;
use std::path::Path;

use chrono::NaiveDate;

use super::App;
use super::data::{now_secs, row_score};
use super::menus::{count_text, dynamic_entry, shown_choice};
use super::notes::export_file;
use super::views::Unusable;
use crate::days::local_day;
use crate::filter::unavailable_note;
use crate::history::{GamePlay, Period, PlayStats, PricePoint, YearPlay};
use crate::i18n::{Lang, set_lang};
use crate::model::GameRow;
use crate::my_tags::key;
use crate::settings::{CollectionChoice, Settings, ViewAction};
use crate::state::{Reason, Source};
use crate::steam::collections::Collection;
use crate::steam::paths::Account;
use crate::t;

impl App {
    /// The Steam accounts on this computer.
    pub(crate) fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    /// The account whose data is shown.
    pub(crate) fn account(&self) -> Option<&Account> {
        self.current_account()
    }

    /// Why nothing of an account can be read: there is none.
    pub(crate) fn account_problem(&self) -> Option<String> {
        self.account().is_none().then(|| t!("cli.no_account"))
    }

    /// Why the list of accounts is not known. One that was read and has none is a right answer.
    pub(crate) fn accounts_problem(&self) -> Option<String> {
        let unread = matches!(self.collections, Source::Unavailable(Reason::NoSteam));
        self.account_problem().filter(|_| unread)
    }

    /// Which account is shown instead of the saved one; None when that one is shown, none was
    /// saved, or there is no account at all.
    pub(crate) fn replaced_account_note(&self, saved: Option<u32>) -> Option<String> {
        let (saved, used) = (saved?, self.account()?);
        (used.account_id != saved).then(|| {
            t!(
                "cli.replaced.account",
                id = saved,
                account = used.persona_name,
                used = used.account_id
            )
        })
    }

    /// Shows another account's data, read before it returns. The choice is not saved.
    pub(crate) fn use_account(&mut self, account_id: u32) {
        if self.settings.account_id == Some(account_id) {
            return;
        }
        self.settings.account_id = Some(account_id);
        // The saved choice may have been replaced for the account before; this one may have it.
        if let Some(choice) = self.replaced_choice.take() {
            self.settings.collection = choice;
        }
        self.load_account();
        self.finish_local_load();
    }

    /// Shows the texts and the Steam data in another language. The choice is not saved.
    pub(crate) fn use_lang(&mut self, lang: Lang) {
        set_lang(lang);
        self.rebuild_all(false);
    }

    /// The current collection, sort, filter and views; what is changed here stays in memory.
    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// Starts from a saved view, as choosing it in the app does, but keeps the collection even
    /// when it cannot be used: `choice_problem` says why instead of showing another list.
    pub(crate) fn switch_view(&mut self, name: &str) -> Result<(), String> {
        self.settings
            .view_action(ViewAction::Switch(name.to_owned()))
            .map(drop)
    }

    /// The current account's collections.
    pub(crate) fn collections(&self) -> &[Collection] {
        self.cols()
    }

    /// The ID of a tag by its name in any language.
    pub(crate) fn tag_id(&self, name: &str) -> Option<u32> {
        self.tag_names.find(name)
    }

    /// The keys of the user's own tags in the current account.
    pub(crate) fn my_tag_keys(&self) -> HashSet<String> {
        self.my_tags.values().flatten().map(|n| key(n)).collect()
    }

    /// Builds the list again from the current settings.
    pub(crate) fn rebuild(&mut self) {
        // The filter may have other friends now.
        self.request_friends(false);
        self.rebuild_all(false);
    }

    /// The rows the app shows: filtered and sorted.
    pub(crate) fn shown_rows(&self) -> Vec<&GameRow> {
        self.visible()
    }

    /// The count the app shows below the list: how many games are shown (fewer than the app shows
    /// when the reader cuts the list) of how many.
    pub(crate) fn count(&self, shown: usize) -> String {
        count_text(shown, self.rows.len())
    }

    /// Why the chosen collection cannot be listed. The app shows all collections for now
    /// instead; a reader must not show another list without saying so.
    pub(crate) fn choice_problem(&self) -> Option<String> {
        let choice = &self.settings.collection;
        match choice {
            // The app keeps such a choice, as it may be there at the next read, and shows no games.
            CollectionChoice::One(_) if self.collections.value().is_none() => {
                return Some(t!("cli.collections_not_read"));
            }
            CollectionChoice::AllCollections if self.collections_unreadable() => {
                return Some(t!("cli.all_collections_not_read"));
            }
            _ => {}
        }
        if self.is_unusable(choice) {
            return Some(match self.unusable_reason(choice) {
                Unusable::NeedsKey => t!("cli.owned.no_key"),
                Unusable::Unsupported(conditions) => {
                    t!("collection.unsupported_conditions", conditions = conditions)
                }
                Unusable::Gone => t!("cli.collection_gone"),
            });
        }
        let menu = self.collection_view();
        if shown_choice(choice, &menu) == *choice {
            return None;
        }
        Some(match choice {
            CollectionChoice::Wishlist => match self.wishlist_menu() {
                Some(_) if matches!(self.wishlist, Source::Unavailable(Reason::NotFound)) => {
                    t!("cli.wishlist_not_saved")
                }
                why => why.and_then(Result::err).unwrap_or_default(),
            },
            CollectionChoice::One(id) if self.owned.value().is_some() => {
                let found = self.cols().iter().find(|c| &c.id == id);
                found
                    .and_then(|c| dynamic_entry(c, true, menu.known).1)
                    .unwrap_or_default()
            }
            _ => self.owned_problem(),
        })
    }

    /// The collections file is there, but could not be read or understood. Without the file there
    /// may be no collections at all, which is no failure.
    fn collections_unreadable(&self) -> bool {
        matches!(self.collections, Source::Failed { last: None, .. })
    }

    /// Why the filter would choose the wrong games: a condition needs what was there but could not
    /// be read, and without it every game counts as never played, or none as noted. The app shows
    /// such a list next to its error; a reader must not pass it on as right.
    pub(crate) fn filter_problem(&self) -> Option<String> {
        let f = &self.settings.filter;
        let by_notes = f.queued_only
            || f.at_target_only
            || !f.my_tags.is_empty()
            || f.finished_from.is_some()
            || f.finished_to.is_some();
        if by_notes && self.notes_unreadable() {
            return Some(t!("cli.notes_not_read"));
        }
        // Without a price no game is at its lowest one, whatever the records say.
        if f.at_low_only
            && self.history.prices_unread()
            && self.rows.iter().any(|r| r.price.is_some())
        {
            return Some(t!("cli.prices_not_read"));
        }
        let by_play = f.unplayed_only || f.hours_min.is_some() || f.hours_max.is_some();
        // The list of owned games has the playtime too.
        let unknown =
            matches!(self.local, Source::Failed { last: None, .. }) && self.owned.value().is_none();
        (by_play && unknown).then(|| t!("cli.playtime_not_read"))
    }

    /// Said when the filter hides games by what is in the notes and these could not be read.
    pub(crate) fn hidden_by_notes_note(&self) -> Option<String> {
        let f = &self.settings.filter;
        let hides = !(f.hidden_statuses.is_empty() && f.my_tags_excluded.is_empty());
        (hides && self.notes_unreadable()).then(|| t!("cli.hidden_by_notes_not_known"))
    }

    /// The notes file is there, but could not be read. Without the file there are no notes yet.
    fn notes_unreadable(&self) -> bool {
        matches!(self.notes, Source::Failed { .. })
    }

    /// Why there are no statistics: the records, or the notes with the finished games, are there
    /// but could not be read. What is left would pass for all there is.
    pub(crate) fn stats_problem(&self) -> Option<String> {
        if self.history.is_unread() {
            return Some(t!("cli.records_not_read"));
        }
        self.notes_unreadable().then(|| t!("cli.finished_not_read"))
    }

    /// Said with the entire library when the hidden games could not be left out of it.
    pub(crate) fn hidden_note(&self) -> Option<String> {
        (self.settings.collection == CollectionChoice::Library && self.collections_unreadable())
            .then(|| t!("cli.hidden_not_known"))
    }

    /// Why all collections are listed instead of the saved choice; None when it was not replaced.
    pub(crate) fn replaced_choice_note(&self) -> Option<String> {
        let choice = self.replaced_choice.as_ref()?;
        Some(match self.unusable_reason(choice) {
            Unusable::NeedsKey => t!("cli.replaced.needs_key"),
            Unusable::Unsupported(conditions) => {
                t!("cli.replaced.unsupported", conditions = conditions)
            }
            Unusable::Gone => t!("cli.replaced.gone"),
        })
    }

    /// Why there is no list of owned games.
    fn owned_problem(&self) -> String {
        match &self.owned {
            Source::Failed { error, .. } => error.to_string(),
            // The list is not read without the key, so it may well have been kept.
            _ => match self.key.error() {
                Some(error) => t!("key.not_read", error = error),
                None => t!("cli.owned.not_saved"),
            },
        }
    }

    /// The conditions of the filter that cannot be applied, as the app says below the table.
    pub(crate) fn filter_note(&self) -> Option<String> {
        unavailable_note(&self.settings.filter, &self.filter_context())
    }

    /// What went wrong while reading, as in the app's error list.
    pub(crate) fn problems(&self) -> Vec<String> {
        let mut lines = self.errors.lines();
        lines.extend(self.errors.dropped_note());
        lines
    }

    /// The row of one game, also when it is not in the current list; None for a game this
    /// computer knows nothing about. A game on the wishlist that is not owned has its price.
    pub(crate) fn game(&mut self, appid: u32) -> Option<GameRow> {
        if let Some(r) = self.rows.iter().find(|r| r.appid == appid) {
            return Some(r.clone());
        }
        let now = now_secs();
        let (mut row, pending) = self.build_row(appid, now);
        let wished = self.wishlist_item(appid).is_some() && !self.owns(appid);
        if !wished && !self.owns(appid) && !row.has_name() {
            return None;
        }
        if wished {
            row.price_wanted = true;
            self.fill_price(&mut row, now);
            // The discount counts in the score, which build_row worked out without the price.
            row.score = row_score(&row, pending, &self.settings.score, now);
        }
        if let Some(price) = &row.price {
            row.price_trend = self.history.price_trend(appid, price);
        }
        // Kept, so the details of the app can be built for it.
        self.rows.push(row.clone());
        Some(row)
    }

    /// The price records of a game in the current store region, oldest first; those recorded
    /// while the clock was ahead come last.
    pub(crate) fn price_records(&self, appid: u32) -> Vec<PricePoint> {
        let (past, future) = (self.history).prices(appid, self.settings.region, now_secs());
        past.iter().chain(future).copied().collect()
    }

    /// A game's playtime over a period, from the current account's records.
    pub(crate) fn play_of(&self, appid: u32, period: Period) -> Option<GamePlay> {
        let today = local_day(now_secs());
        self.play_log()?.game(appid, period, today)
    }

    /// The current account's playtime over a period, what else is told of a calendar year, and the
    /// day recording started; None without records.
    pub(crate) fn play_stats(
        &self,
        period: Period,
    ) -> Option<(PlayStats, Option<YearPlay>, Option<NaiveDate>)> {
        let log = self.play_log()?;
        let today = local_day(now_secs());
        let stats = log.stats(period, today);
        let year = log.year(period, &stats, today);
        Some((stats, year, log.since()))
    }

    /// Writes the text a command printed to a new file, with the checks of an export: nothing is
    /// overwritten, and nothing is written into the Steam folder.
    pub(crate) fn write_output(&self, path: &Path, text: Vec<u8>) -> Result<(), String> {
        export_file(path, &self.steam_roots(None), || {
            String::from_utf8(text).map_err(|e| e.to_string())
        })
    }

    /// A game's name as the list shows it.
    pub(crate) fn game_name(&self, appid: u32) -> String {
        self.build_row(appid, now_secs()).0.name
    }
}
