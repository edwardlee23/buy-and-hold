//! What a list, one game or the statistics rest on that is there but could not be read, for a reader
//! such as bnh. The app shows such a list next to its error; a reader must not pass it on as right.
//!
//! `is_unread` decides for each source, `unread_for` which source each datum of a row comes from.
//! Conditions, sort levels and score weights all go through the two:
//!
//! | Datum | Sources |
//! | --- | --- |
//! | name, tags, reviews, players, release date, wishlist date | cache |
//! | last update | appinfo, and the cache for games that it has none for |
//! | achievements | Steam's stats files, and with a key the cache for games without one |
//! | playtime, last played | localconfig.vdf or the kept list of owned games |
//! | last 30 days | playtime records |
//! | status, finish day, rating, own tags, queue, target price | notes |
//! | features and languages; installed; lowest price | appinfo; install data; price records |
//!
//! What it means depends on the use: a condition that chooses games by it fails, and so does a limit
//! on an order by it. Games that a condition should have hidden, games of dynamic collections and
//! the order are said, as the rest of the list is right. A cell without data is empty, and the
//! error list names the file; only the playtime has a value then, 0, so that is said too.
//!
//! A file that is not there is no failure: there may be nothing to keep in it yet.

use super::App;
use super::columns::field_label;
use crate::i18n::join;
use crate::model::{Filter, GameRow, SortField};
use crate::score::{FACTORS, Factor};
use crate::settings::CollectionChoice;
use crate::state::{Reason, Source};
use crate::steam::collections::MissingData;
use crate::t;

#[derive(Clone, Copy)]
enum Data {
    Cache,
    AppInfo,
    Installed,
    Achievements,
    Playtime,
    PlayRecords,
    PriceRecords,
    Notes,
}

impl Data {
    /// Why the list cannot be filtered.
    fn condition_text(self) -> String {
        match self {
            Data::Cache => t!("cli.cache_not_read"),
            Data::AppInfo => t!("cli.appinfo_not_read"),
            Data::Installed => t!("cli.installed_not_read"),
            Data::Achievements => t!("cli.achievements_not_read"),
            Data::Playtime => t!("cli.playtime_not_read"),
            // No condition is on the playtime records.
            Data::PlayRecords | Data::PriceRecords => t!("cli.prices_not_read"),
            Data::Notes => t!("cli.notes_not_read"),
        }
    }
}

/// The datum of a row that a part of the score counts.
fn factor_field(factor: Factor) -> SortField {
    match factor {
        Factor::Rating => SortField::Rating,
        Factor::Reviews => SortField::ReviewCount,
        Factor::Release => SortField::Release,
        Factor::Update => SortField::LastUpdate,
        Factor::Unplayed => SortField::Playtime,
        Factor::Idle => SortField::LastPlayed,
        Factor::Tags => SortField::Tag,
        Factor::Completion => SortField::Achievements,
        Factor::MyRating => SortField::MyRating,
        Factor::Status => SortField::Status,
        Factor::Discount => SortField::Discount,
    }
}

impl App {
    /// Whether the source is there, but could not be read.
    fn is_unread(&self, data: Data) -> bool {
        match data {
            Data::Cache => self.cache_unread,
            Data::AppInfo => matches!(self.app_meta, Source::Failed { last: None, .. }),
            Data::Installed => matches!(self.installed, Source::Failed { last: None, .. }),
            Data::Achievements => matches!(self.achievements, Source::Failed { last: None, .. }),
            Data::Playtime => match self.local {
                // The list of owned games has the playtime too.
                Source::Failed { last: None, .. } => self.owned.value().is_none(),
                // The account may never have played, but that list could tell.
                Source::Unavailable(Reason::NotFound) => self.keyed_unread(),
                _ => false,
            },
            Data::PlayRecords => self.history.is_unread(),
            Data::PriceRecords => self.history.prices_unread(),
            Data::Notes => matches!(self.notes, Source::Failed { .. }),
        }
    }

    fn unread(&self, data: Data) -> Option<Data> {
        self.is_unread(data).then_some(data)
    }

    /// The cache may have what the app fetched with the key (the list of owned games, achievements),
    /// but could not be read. Without a key the app uses none of it.
    fn keyed_unread(&self) -> bool {
        self.cache_unread && self.key.value().is_some()
    }

    /// The source of this datum that could not be read; None when it is as known as it can be.
    fn unread_for(&self, field: SortField) -> Option<Data> {
        // The cache only fills in what the main source does not have.
        let gaps = |missing: fn(&GameRow) -> bool| {
            (self.unread(Data::Cache)).filter(|_| self.rows.iter().any(missing))
        };
        match field {
            SortField::Name
            | SortField::Tag
            | SortField::Rating
            | SortField::ReviewCount
            | SortField::Players
            | SortField::Release
            | SortField::WishlistAdded => self.unread(Data::Cache),
            SortField::LastUpdate => {
                (self.unread(Data::AppInfo)).or_else(|| gaps(|r| r.last_update.is_none()))
            }
            SortField::Achievements => {
                let fetched = || gaps(|r| r.achievements.is_none()).filter(|_| self.keyed_unread());
                self.unread(Data::Achievements).or_else(fetched)
            }
            SortField::Playtime | SortField::LastPlayed => self.unread(Data::Playtime),
            SortField::Recent => self.unread(Data::PlayRecords),
            SortField::Status
            | SortField::FinishedOn
            | SortField::MyRating
            | SortField::MyTag
            | SortField::Queue => self.unread(Data::Notes),
            // Only in the wishlist, which the cache has too: without it there is no such list (see
            // choice_problem), and no other list has a price.
            SortField::Price | SortField::Discount => None,
            SortField::Score => {
                let s = &self.settings.score;
                let counts = |f: &Factor| {
                    f.weight(&s.weights) > 0 && (*f != Factor::Tags || !s.tag_prefs.is_empty())
                };
                (FACTORS.into_iter().filter(counts)).find_map(|f| self.unread_for(factor_field(f)))
            }
        }
    }

    /// Why the filter would choose the wrong games: a condition needs what could not be read, and
    /// without it every game counts as never played, or none as rated.
    pub(crate) fn filter_problem(&self) -> Option<String> {
        // Every field is named, so that a new condition gets its source here.
        let Filter {
            unplayed_only,
            show_non_games: _, // hidden_notes
            tag_ids,
            tags_all: _,
            tag_excluded: _, // hidden_notes
            my_tags,
            my_tags_all: _,
            my_tags_excluded: _, // hidden_notes
            legacy_tags,
            friends: _, // filter_note
            installed_only,
            features,
            languages,
            min_rating,
            min_reviews,
            min_players,
            updated_within,
            not_updated_for,
            year_from,
            year_to,
            hours_min,
            hours_max,
            name_query,
            achievements_min,
            achievements_max,
            finished_from,
            finished_to,
            hidden_statuses: _, // hidden_notes
            on_sale_only: _,    // no source of its own, see SortField::Price
            at_low_only,
            at_target_only,
            queued_only,
            price_max: _, // as on_sale_only
            price_region: _,
        } = &self.settings.filter;
        let by_field = [
            (!name_query.trim().is_empty(), SortField::Name),
            (
                !(tag_ids.is_empty() && legacy_tags.is_empty()),
                SortField::Tag,
            ),
            (min_rating.is_some(), SortField::Rating),
            // A game without reviews has 0.
            (min_reviews.is_some_and(|n| n > 0), SortField::ReviewCount),
            (min_players.is_some(), SortField::Players),
            (
                updated_within.or(*not_updated_for).is_some(),
                SortField::LastUpdate,
            ),
            (year_from.or(*year_to).is_some(), SortField::Release),
            (
                *unplayed_only || hours_min.or(*hours_max).is_some(),
                SortField::Playtime,
            ),
            (
                achievements_min.or(*achievements_max).is_some(),
                SortField::Achievements,
            ),
            (
                finished_from.or(*finished_to).is_some(),
                SortField::FinishedOn,
            ),
            (*queued_only, SortField::Queue),
            (!my_tags.is_empty(), SortField::MyTag),
        ];
        // Without a price no game is at its lowest one, whatever the records say.
        let at_low = *at_low_only && self.rows.iter().any(|r| r.price.is_some());
        let by_data = [
            (
                !(features.is_empty() && languages.is_empty()),
                Data::AppInfo,
            ),
            (*installed_only, Data::Installed),
            (*at_target_only, Data::Notes),
            (at_low, Data::PriceRecords),
        ];
        let active = by_field.into_iter().filter(|(active, _)| *active);
        let data = (active.map(|(_, field)| field)).find_map(|field| self.unread_for(field));
        let data = data.or_else(|| {
            let active = by_data.into_iter().filter(|(active, _)| *active);
            active.map(|(_, data)| data).find(|d| self.is_unread(*d))
        });
        data.map(Data::condition_text)
    }

    /// Said when the filter hides games by what could not be read: they may be in the list.
    pub(crate) fn hidden_notes(&self) -> impl Iterator<Item = String> {
        let f = &self.settings.filter;
        let by_notes = !(f.hidden_statuses.is_empty() && f.my_tags_excluded.is_empty());
        let by_cache = !(f.show_non_games && f.tag_excluded.is_empty());
        let notes =
            (by_notes && self.is_unread(Data::Notes)).then(|| t!("cli.hidden_by_notes_not_known"));
        let cache =
            (by_cache && self.is_unread(Data::Cache)).then(|| t!("cli.hidden_by_cache_not_known"));
        notes.into_iter().chain(cache)
    }

    /// Said with all collections when the games of a dynamic one could not be worked out from what
    /// could not be read. Why one that was chosen cannot be listed is choice_problem's.
    pub(crate) fn members_note(&self) -> Option<String> {
        if self.settings.collection != CollectionChoice::AllCollections {
            return None;
        }
        let known = self.known();
        let filters = self.cols().iter().filter_map(|c| c.filter.as_ref());
        let mut computed = filters.filter(|f| f.is_supported() && f.has_conditions());
        let missing = computed.any(|f| {
            // Without the list of owned games there is nothing to work them out from.
            self.keyed_unread()
                || self.owned.value().is_some()
                    && match f.missing_data(known) {
                        Some(MissingData::AppInfo) => self.is_unread(Data::AppInfo),
                        Some(MissingData::Installed) => self.is_unread(Data::Installed),
                        _ => false,
                    }
        });
        missing.then(|| t!("cli.members_not_known"))
    }

    /// The sort levels that rest on what could not be read; None when the order is right.
    fn unread_order(&self) -> Option<String> {
        if self.visible().len() < 2 {
            return None;
        }
        let fields = self.settings.sort.iter().map(|k| k.field);
        let unread: Vec<String> = fields
            .filter(|f| self.unread_for(*f).is_some())
            .map(field_label)
            .collect();
        (!unread.is_empty()).then(|| join(&unread))
    }

    /// Said when the games are right, but not their order.
    pub(crate) fn order_note(&self) -> Option<String> {
        (self.unread_order()).map(|columns| t!("cli.order_not_known", columns = columns))
    }

    /// Why a limit would keep the wrong games: which come first is not known.
    pub(crate) fn limit_problem(&self, limit: usize) -> Option<String> {
        let columns = self
            .unread_order()
            .filter(|_| self.visible().len() > limit)?;
        Some(t!("cli.limit_not_known", columns = columns))
    }

    /// Said with the playtime of games when it stands for one that is not known.
    pub(crate) fn playtime_note(&self) -> Option<String> {
        (self.is_unread(Data::Playtime)).then(|| t!("cli.playtime_zero"))
    }

    /// Why there are no statistics: the records, the notes with the finished games or the
    /// achievements are there but could not be read. What is left would pass for all there is.
    pub(crate) fn stats_problem(&self) -> Option<String> {
        if self.is_unread(Data::PlayRecords) {
            return Some(t!("cli.records_not_read"));
        }
        if self.is_unread(Data::Notes) {
            return Some(t!("cli.finished_not_read"));
        }
        (self.is_unread(Data::Achievements)).then(|| t!("cli.unlocks_not_read"))
    }

    /// Said with the statistics when achievements fetched with the key could not be read.
    pub(crate) fn stats_note(&self) -> Option<String> {
        self.keyed_unread().then(|| t!("cli.unlocks_incomplete"))
    }
}
