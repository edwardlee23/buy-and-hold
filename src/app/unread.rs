//! What a list, one game or the statistics rest on that is there but could not be read, for a reader
//! such as bnh. The app shows such a list next to its error; a reader must not pass it on as right.
//!
//! `is_unread` decides for each source, `is_unread_for_game` for one game of it, and `unread_for`
//! which sources each datum of a row comes from. Conditions, sort levels and score weights all go
//! through them:
//!
//! | Datum | Sources |
//! | --- | --- |
//! | name | cache, and the kept list of owned games for games without store data |
//! | tags | cache (also their names), but appinfo before it for games that it has tags for |
//! | reviews, players, release date, wishlist date, price | cache |
//! | last update | appinfo, and the cache (news) for games that it has none for |
//! | achievements | Steam's stats files, and the fetched ones for games without one |
//! | playtime, last played | the newer of localconfig.vdf and the kept list of owned games |
//! | last 30 days | playtime records |
//! | status, finish day, rating, own tags, queue, target price | notes |
//! | features and languages; installed; lowest price | appinfo; install data; price records |
//! | games of a dynamic collection | the kept list of owned games, and what its conditions look at |
//! | score | whatever its weights count |
//!
//! The kept list of owned games and the fetched achievements are in the cache, but the app uses them
//! only with an API key. So they are unread without the cache, and also when the key could not be
//! read (a locked keyring) and the cache has some. No key, or no key store at all, is no failure.
//!
//! The price has one more source that is not looked at here: a game known to be owned has none. Steam
//! takes a game that was bought off the wishlist, and only games on it have a price.
//!
//! Three sources have a part per game (appinfo, install data, stats files), of which one may be
//! unread, such as a file that Steam has locked. That counts for the games it is about.
//!
//! What it means depends on the use: a condition that chooses games by it fails, and so do the
//! dynamic collection that was asked for and a limit on an order by it. Games that a condition should
//! have hidden, those of dynamic collections among all others and the order are said, as the rest of
//! the list is right. A cell without data is empty, and the error list names the file; a cell that
//! has a value all the same, from its other sources or as 0, is said too (`values_notes`).
//!
//! A file that is not there is no failure: there may be nothing to keep in it yet.

use super::App;
use super::columns::field_label;
use crate::i18n::join;
use crate::model::{Filter, GameRow, SortField};
use crate::score::{FACTORS, Factor};
use crate::settings::CollectionChoice;
use crate::state::Source;
use crate::steam::appinfo::UnreadApps;
use crate::steam::collections::DynamicFilter;
use crate::t;

/// What could not be read of the sources that have a part per game, when the rest could.
#[derive(Default)]
pub(super) struct ReadInPart {
    /// Games whose appinfo entry was not read, as far as it is known which they are.
    pub(super) appinfo: UnreadApps,
    /// Games whose appmanifest could not be read.
    pub(super) installed: Vec<u32>,
    /// Games whose stats file could not be read.
    pub(super) achievements: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Data {
    Cache,
    /// The API key, without which the app does not use what it fetched with it.
    Key,
    AppInfo,
    Installed,
    Achievements,
    /// localconfig.vdf.
    Playtime,
    PlayRecords,
    PriceRecords,
    Notes,
}

impl Data {
    /// That it could not be read, as the first half of a message.
    fn reason(self) -> String {
        match self {
            Data::Cache => t!("cli.unread.cache"),
            Data::Key => t!("cli.unread.key"),
            Data::AppInfo => t!("cli.unread.appinfo"),
            Data::Installed => t!("cli.unread.installed"),
            Data::Achievements => t!("cli.unread.achievements"),
            Data::Playtime => t!("cli.unread.playtime"),
            Data::PlayRecords | Data::PriceRecords => t!("cli.unread.records"),
            Data::Notes => t!("cli.unread.notes"),
        }
    }

    /// Why the list cannot be filtered.
    fn condition_text(self) -> String {
        match self {
            Data::Cache => t!("cli.cache_not_read"),
            Data::Key => t!("cli.key_not_read"),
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
    /// Whether the source is there, but nothing of it could be read.
    fn is_unread(&self, data: Data) -> bool {
        match data {
            Data::Cache => self.cache_unread,
            // Not when there is no key store: then there is no key either.
            Data::Key => self.key_problem().is_some(),
            Data::AppInfo => matches!(self.app_meta, Source::Failed { last: None, .. }),
            Data::Installed => matches!(self.installed, Source::Failed { last: None, .. }),
            Data::Achievements => matches!(self.achievements, Source::Failed { last: None, .. }),
            Data::Playtime => matches!(self.local, Source::Failed { last: None, .. }),
            Data::PlayRecords => self.history.is_unread(),
            Data::PriceRecords => self.history.prices_unread(),
            Data::Notes => matches!(self.notes, Source::Failed { .. }),
        }
    }

    /// Whether what the source has about this game could not be read.
    fn is_unread_for_game(&self, data: Data, appid: u32) -> bool {
        let part = &self.read_in_part;
        self.is_unread(data)
            || match data {
                Data::AppInfo => {
                    let read = self.app_meta.value();
                    !read.is_some_and(|m| m.contains_key(&appid)) && part.appinfo.may_have(appid)
                }
                Data::Installed => part.installed.contains(&appid),
                Data::Achievements => part.achievements.contains(&appid),
                _ => false,
            }
    }

    /// The source, when it could not be read for one of these games.
    fn unread(&self, data: Data, mut appids: impl Iterator<Item = u32>) -> Option<Data> {
        (appids.any(|id| self.is_unread_for_game(data, id))).then_some(data)
    }

    /// Why what the app fetched with the key is not known: the cache that has it, or the key, could
    /// not be read. With a cache that was read, kept tells whether there is any of it.
    fn keyed_unread(&self, kept: impl FnOnce() -> bool) -> Option<Data> {
        let key_unread = self.is_unread(Data::Key);
        if self.cache_unread {
            return (key_unread || self.key.value().is_some()).then_some(Data::Cache);
        }
        (key_unread && kept()).then_some(Data::Key)
    }

    /// Why the kept list of owned games is not known.
    fn owned_unread(&self) -> Option<Data> {
        self.keyed_unread(|| {
            let kept = self
                .current_account()
                .map(|a| self.saved_owned(a.account_id));
            kept.is_some_and(|list| list.value().is_some())
        })
    }

    /// Why the achievements that the app fetched are not known.
    fn fetched_unread(&self) -> Option<Data> {
        self.keyed_unread(|| self.saved_achievements().is_ok_and(|kept| !kept.is_empty()))
    }

    /// The source of this datum that could not be read for one of the rows; None when it is as known
    /// as it can be.
    fn unread_for(&self, field: SortField, rows: &[&GameRow]) -> Option<Data> {
        let unread = |data| self.unread(data, rows.iter().map(|r| r.appid));
        // For a source that only fills in what the main one does not have.
        let gap = |missing: fn(&GameRow) -> bool| rows.iter().any(|r| missing(r));
        match field {
            SortField::Rating
            | SortField::ReviewCount
            | SortField::Players
            | SortField::Release
            | SortField::WishlistAdded => unread(Data::Cache),
            SortField::Name => unread(Data::Cache).or_else(|| {
                let unnamed = gap(|r| !r.has_name());
                self.owned_unread().filter(|_| unnamed)
            }),
            // Tags of the store are the same data, so only a game that has none is affected.
            SortField::Tag => unread(Data::Cache).or_else(|| {
                let untagged = rows.iter().filter(|r| r.tags.is_empty());
                self.unread(Data::AppInfo, untagged.map(|r| r.appid))
            }),
            SortField::LastUpdate => unread(Data::AppInfo)
                .or_else(|| unread(Data::Cache).filter(|_| gap(|r| r.last_update.is_none()))),
            SortField::Achievements => unread(Data::Achievements)
                .or_else(|| (self.fetched_unread()).filter(|_| gap(|r| r.achievements.is_none()))),
            // Either may be the newer one. Without the file the account may never have played, but the
            // list could tell.
            SortField::Playtime | SortField::LastPlayed => {
                unread(Data::Playtime).or_else(|| self.owned_unread())
            }
            SortField::Recent => unread(Data::PlayRecords),
            SortField::Status
            | SortField::FinishedOn
            | SortField::MyRating
            | SortField::MyTag
            | SortField::Queue => unread(Data::Notes),
            // Only in the wishlist, which the cache has too: without it there is no such list (see
            // choice_problem), and no other list has a price.
            SortField::Price | SortField::Discount => None,
            SortField::Score => {
                let s = &self.settings.score;
                let counts = |f: &Factor| {
                    f.weight(&s.weights) > 0 && (*f != Factor::Tags || !s.tag_prefs.is_empty())
                };
                (FACTORS.into_iter().filter(counts))
                    .find_map(|f| self.unread_for(factor_field(f), rows))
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
        // All games of the list, not those that the filter leaves.
        let rows: Vec<&GameRow> = self.rows.iter().collect();
        let data = (active.map(|(_, field)| field)).find_map(|field| self.unread_for(field, &rows));
        let data = data.or_else(|| {
            let active = by_data.into_iter().filter(|(active, _)| *active);
            (active.map(|(_, data)| data))
                .find_map(|data| self.unread(data, rows.iter().map(|r| r.appid)))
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
        let tags = (self.unread_for(SortField::Tag, &self.visible()))
            .filter(|data| *data == Data::AppInfo && !f.tag_excluded.is_empty())
            .map(|data| t!("cli.hidden_by_tags_not_known", reason = data.reason()));
        notes.into_iter().chain(cache).chain(tags)
    }

    /// The source that the games of a dynamic collection rest on and that could not be read. None
    /// also for one that cannot be worked out anyway, and for one that has only games added by hand.
    fn unread_for_members(&self, filter: &DynamicFilter) -> Option<Data> {
        if !filter.is_supported() || !filter.has_conditions() {
            return None;
        }
        if let Some(data) = self.owned_unread() {
            return Some(data);
        }
        // Without the list there is nothing to work them out from.
        let owned = self.owned.value()?;
        let sources = [
            (filter.needs_appinfo(), Data::AppInfo),
            (filter.needs_installed(), Data::Installed),
            (filter.needs_playtime(), Data::Playtime),
        ];
        let needed = sources.into_iter().filter(|(needed, _)| *needed);
        needed
            .map(|(_, data)| data)
            .find_map(|data| self.unread(data, owned.keys().copied()))
    }

    /// Why the games of the chosen dynamic collection are not known, when some of what it is worked
    /// out from was read. What is missing as a whole is choice_problem's.
    pub(crate) fn members_problem(&self) -> Option<String> {
        let CollectionChoice::One(id) = &self.settings.collection else {
            return None;
        };
        let chosen = self.cols().iter().find(|c| &c.id == id)?;
        let data = self.unread_for_members(chosen.filter.as_ref()?)?;
        Some(t!("cli.members_not_read", reason = data.reason()))
    }

    /// Said with all collections when the games of a dynamic one could not be worked out from what
    /// could not be read.
    pub(crate) fn members_note(&self) -> Option<String> {
        if self.settings.collection != CollectionChoice::AllCollections {
            return None;
        }
        let mut filters = self.cols().iter().filter_map(|c| c.filter.as_ref());
        let data = filters.find_map(|f| self.unread_for_members(f))?;
        Some(t!("cli.members_not_known", reason = data.reason()))
    }

    /// The sort levels that rest on what could not be read; None when the order is right.
    fn unread_order(&self) -> Option<String> {
        let rows = self.visible();
        if rows.len() < 2 {
            return None;
        }
        let fields = self.settings.sort.iter().map(|k| k.field);
        let unread: Vec<String> = fields
            .filter(|f| self.unread_for(*f, &rows).is_some())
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

    /// Said with games whose cells have a value although a source of it could not be read: it may be
    /// an older one, or one worked out from what is left. One line for each source.
    pub(crate) fn values_notes(&self, rows: &[&GameRow]) -> Vec<String> {
        let has_value = |field, r: &GameRow| match field {
            SortField::Score => r.score.is_some(),
            // 0 stands for one that is not known.
            SortField::Playtime => true,
            SortField::LastPlayed => r.last_played.is_some(),
            // One from the cache, in place of the one that could not be read.
            SortField::LastUpdate => {
                r.last_update.is_some() && self.is_unread_for_game(Data::AppInfo, r.appid)
            }
            SortField::Achievements => {
                r.achievements.is_some() && self.is_unread_for_game(Data::Achievements, r.appid)
            }
            _ => false,
        };
        let mut by_source: Vec<(Data, Vec<String>)> = Vec::new();
        for field in [
            SortField::Score,
            SortField::LastUpdate,
            SortField::Playtime,
            SortField::LastPlayed,
            SortField::Achievements,
        ] {
            let shown = rows.iter().any(|r| has_value(field, r));
            let Some(data) = self.unread_for(field, rows).filter(|_| shown) else {
                continue;
            };
            match by_source.iter_mut().find(|(source, _)| *source == data) {
                Some((_, columns)) => columns.push(field_label(field)),
                None => by_source.push((data, vec![field_label(field)])),
            }
        }
        let line = |(data, columns): (Data, Vec<String>)| {
            t!(
                "cli.values_not_known",
                reason = data.reason(),
                columns = join(&columns)
            )
        };
        by_source.into_iter().map(line).collect()
    }

    /// Why there are no statistics: the records, the notes with the finished games or the
    /// achievements are there but could not be read. What is left would pass for all there is.
    pub(crate) fn stats_problem(&self) -> Option<String> {
        if self.is_unread(Data::PlayRecords) {
            return Some(t!("cli.no_stats", reason = Data::PlayRecords.reason()));
        }
        if self.is_unread(Data::Notes) {
            return Some(t!("cli.finished_not_read"));
        }
        (self.is_unread(Data::Achievements)).then(|| t!("cli.unlocks_not_read"))
    }

    /// Said with the statistics when some of the achievements could not be read: a file of Steam, or
    /// those that the app fetched.
    pub(crate) fn stats_notes(&self) -> impl Iterator<Item = String> {
        let in_part = !self.read_in_part.achievements.is_empty();
        let sources = [in_part.then_some(Data::Achievements), self.fetched_unread()];
        let incomplete = |data: Data| t!("cli.unlocks_incomplete", reason = data.reason());
        sources.into_iter().flatten().map(incomplete)
    }
}
