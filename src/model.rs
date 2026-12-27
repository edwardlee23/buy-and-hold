//! Data model, multi-level sorting and filtering.

use chrono::NaiveDate;
use serde::{Deserialize, Deserializer, Serialize};

use crate::days::optional_day_text;
use crate::filter::{Bounds, FilterContext, extra_matches, friends_libraries};
use crate::history::PriceTrend;
use crate::my_tags::key;
pub use crate::notes::{Note, NoteStatus};
use crate::region::Region;
pub use crate::steam::achievements::Achievements;
use std::cmp::Ordering;

/// Review summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub desc: String,
    /// Whole-number percentage of positive reviews; display, sorting and filtering all use this
    /// value (kept as GetItems gives it).
    pub percent: u32,
    /// Number of positive reviews; GetItems does not give it, so it is an approximate value worked
    /// out from the percentage (for the score).
    pub positive: u32,
    pub total: u32,
}

/// Store tag: the Steam tag ID and the shown name (in the interface language or its fallbacks; a
/// placeholder when the name is not known, see TagNames::name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub id: u32,
    pub name: String,
}

/// Store price (in hundredths of the main unit, as in GetItems); for a free game all three are 0
/// (that is data, not missing data).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Price {
    /// The store region it is from: the amounts are in its currency, and it is only compared
    /// with records of the same region.
    pub region: Region,
    pub original_cents: u64,
    pub final_cents: u64,
    /// Discount percentage; 0 when not on sale.
    pub discount_pct: u8,
    /// When the price cache was fetched (Unix seconds); None when parsed, filled in by the UI when
    /// the row is built.
    pub updated: Option<i64>,
}

impl Price {
    /// On sale (discount above 0).
    pub fn on_sale(&self) -> bool {
        self.discount_pct > 0
    }
}

/// The user's target price of a row (see targets.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceTarget {
    pub region: Region,
    pub cents: u32,
    /// The row's price is not out of date (App::price_recent). An older one is still shown, but
    /// the sale may be over by now, so it does not say that the target is reached.
    pub recent: bool,
}

/// One game row in the list.
#[derive(Clone, Debug)]
pub struct GameRow {
    pub appid: u32,
    pub name: String,
    /// Kind (game, dlc, music…): mainly from the type of GetItems (turned into the appdetails
    /// name), and the type of appdetails only when GetItems does not have this game.
    pub kind: Option<String>,
    /// Store tags, by weight descending (appinfo has at most 20; the table only shows the first 5).
    pub tags: Vec<Tag>,
    pub review: Option<Review>,
    /// When the public branch was last published (timeupdated of appinfo); for a game without one,
    /// when its developer last announced something (see app/news.rs).
    pub last_update: Option<i64>,
    /// Text for display: the original string of appdetails, or the custom release text of GetItems
    /// or its planned month, quarter or year; when None, the date of release_ts is shown.
    pub release_date: Option<String>,
    /// For sorting; None when it cannot be parsed.
    pub release_ts: Option<i64>,
    pub playtime_min: u32,
    pub last_played: Option<i64>,
    /// Playtime added in the last 30 days (minutes, see history.rs); None without records.
    pub recent_min: Option<u32>,
    /// recent_min may include time from before the last 30 days (read after too long a gap).
    pub recent_earlier: bool,
    /// Players in the game now, all over Steam (see app/players.rs); None when not fetched or
    /// Steam has no count.
    pub players: Option<u32>,
    /// Achievement completion from the local stats file; None without a stats file or without
    /// achievements (see steam/achievements.rs).
    pub achievements: Option<Achievements>,
    /// The user's own note (status, rating, remark; see notes.rs); empty when not set.
    pub note: Note,
    /// The user's own tags (see my_tags.rs), in display order.
    pub my_tags: Vec<String>,
    /// Whether this game shows a price: only for games on the wishlist that are not owned; when
    /// false, the price and discount columns are blank.
    pub price_wanted: bool,
    /// Store price (fetched only for rows with price_wanted); None when not fetched yet or it
    /// cannot be bought.
    pub price: Option<Price>,
    /// The current price compared with past records (see history.rs); None without a price.
    pub price_trend: Option<PriceTrend>,
    /// The user's target price (only for rows with price_wanted); None when not set in the current
    /// store region.
    pub target: Option<PriceTarget>,
    /// The place in the user's play queue, from 1.
    pub queue: Option<u32>,
    /// When it was added to the wishlist (Unix seconds); None when not on the wishlist or without
    /// this field.
    pub wishlist_added: Option<i64>,
    /// The "what to play next" score (0–100, see score.rs); computed from the settings when the row
    /// is built.
    pub score: Option<f64>,
}

/// The placeholder shown before the name has been fetched.
pub fn placeholder_name(appid: u32) -> String {
    format!("App {appid}")
}

impl GameRow {
    /// A row without any data (no memory allocated), a temporary placeholder while sorting.
    fn empty() -> GameRow {
        GameRow {
            appid: 0,
            name: String::new(),
            kind: None,
            tags: Vec::new(),
            review: None,
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            score: None,
            note: Default::default(),
            my_tags: Vec::new(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            players: None,
            price_trend: None,
            target: None,
            queue: None,
        }
    }

    /// Whether the name is a real name (not the placeholder of `placeholder_name`).
    pub fn has_name(&self) -> bool {
        self.name
            .strip_prefix("App ")
            .is_none_or(|rest| rest != self.appid.to_string())
    }

    /// The whole-number percentage of positive reviews shown in the table; fewer than 10 reviews
    /// counts as no data. Sorting and the filter threshold also compare this value: only games with
    /// the same percentage are sorted by the next level, and a game showing exactly the threshold
    /// value in the table is not filtered out.
    pub fn rating_percent(&self) -> Option<u32> {
        self.review
            .as_ref()
            .filter(|r| r.total >= 10)
            .map(|r| r.percent)
    }

    /// The price is at the user's target or below it, by a price that is not out of date. Free is 0,
    /// so it reaches every target.
    pub fn at_target(&self) -> bool {
        self.target.zip(self.price).is_some_and(|(target, price)| {
            target.recent
                && price.region == target.region
                && price.final_cents <= target.cents.into()
        })
    }

    /// The playtime shown in the table, in tenths of an hour (rounded).
    pub fn playtime_tenths(&self) -> u32 {
        playtime_tenths(self.playtime_min)
    }
}

impl Review {
    /// The percentage from the positive and total counts (rounded, 0.5 rounds up); 0 when total is
    /// 0.
    pub fn from_counts(desc: &str, positive: u32, total: u32) -> Review {
        let pct = (u64::from(positive) * 100 + u64::from(total) / 2)
            .checked_div(u64::from(total))
            .unwrap_or(0);
        Review {
            desc: desc.to_owned(),
            percent: u32::try_from(pct).unwrap_or(u32::MAX),
            positive,
            total,
        }
    }
}

/// Minutes to tenths of an hour (rounded, 0.05 rounds up); shared by the table and the filter.
pub fn playtime_tenths(min: u32) -> u32 {
    min / 6 + u32::from(min % 6 >= 3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortField {
    Name,
    Tag,
    Rating,
    ReviewCount,
    /// Players in the game now.
    Players,
    /// Older settings stored LastNews (latest announcement); it is read as the latest update.
    #[serde(alias = "LastNews")]
    LastUpdate,
    Release,
    Playtime,
    LastPlayed,
    /// Playtime in the last 30 days.
    Recent,
    /// The "what to play next" score (see score.rs).
    Score,
    /// Achievement completion (share unlocked).
    Achievements,
    /// The status of the note (in the order want to play, playing, finished, abandoned).
    Status,
    /// The day the game was finished, while its status says so.
    FinishedOn,
    /// The rating of the note.
    MyRating,
    /// The first of the user's own tags.
    MyTag,
    /// Price (games on the wishlist that are not owned).
    Price,
    /// Discount percentage.
    Discount,
    /// The place in the user's play queue.
    Queue,
    /// When it was added to the wishlist.
    WishlistAdded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortKey {
    pub field: SortField,
    pub descending: bool,
}

/// No data (None) always sorts last, ascending or descending.
fn cmp_opt<T>(
    a: Option<T>,
    b: Option<T>,
    desc: bool,
    cmp: impl Fn(&T, &T) -> Ordering,
) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let o = cmp(&x, &y);
            if desc { o.reverse() } else { o }
        }
    }
}

/// Order of tag names, Steam's and the user's own: without regard to case, then by the exact name.
/// The lower case is compared as it is made: a sort compares too often to build two strings each
/// time.
pub fn cmp_tag_names(a: &str, b: &str) -> Ordering {
    fn lower(name: &str) -> impl Iterator<Item = char> {
        name.chars().flat_map(char::to_lowercase)
    }
    lower(a).cmp(lower(b)).then_with(|| a.cmp(b))
}

/// Order of tags: by name, then by the ID.
pub fn cmp_tags(a: &Tag, b: &Tag) -> Ordering {
    cmp_tag_names(&a.name, &b.name).then(a.id.cmp(&b.id))
}

fn cmp_key(
    a: &GameRow,
    b: &GameRow,
    key: SortKey,
    names: Option<(Option<&str>, Option<&str>)>,
) -> Ordering {
    let d = key.descending;
    match key.field {
        // The placeholder "App {appid}" is not a real name: it counts as no data and sorts last.
        SortField::Name => match names {
            Some((x, y)) => cmp_opt(x, y, d, |x, y| x.cmp(y)),
            None => cmp_opt(name_key(a), name_key(b), d, |x, y| x.cmp(y)),
        },
        SortField::Tag => cmp_opt(a.tags.first(), b.tags.first(), d, |x, y| cmp_tags(x, y)),
        SortField::Rating => cmp_opt(a.rating_percent(), b.rating_percent(), d, |x, y| x.cmp(y)),
        SortField::ReviewCount => cmp_opt(
            a.review.as_ref().map(|r| r.total),
            b.review.as_ref().map(|r| r.total),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::Players => cmp_opt(a.players, b.players, d, |x, y| x.cmp(y)),
        SortField::LastUpdate => cmp_opt(a.last_update, b.last_update, d, |x, y| x.cmp(y)),
        SortField::Release => cmp_opt(a.release_ts, b.release_ts, d, |x, y| x.cmp(y)),
        SortField::Playtime => {
            let o = a.playtime_min.cmp(&b.playtime_min);
            if d { o.reverse() } else { o }
        }
        SortField::LastPlayed => cmp_opt(a.last_played, b.last_played, d, |x, y| x.cmp(y)),
        SortField::Recent => cmp_opt(a.recent_min, b.recent_min, d, |x, y| x.cmp(y)),
        SortField::Score => cmp_opt(a.score, b.score, d, |x, y| x.total_cmp(y)),
        SortField::Achievements => cmp_opt(
            a.achievements.map(|x| x.ratio()),
            b.achievements.map(|x| x.ratio()),
            d,
            |x, y| x.total_cmp(y),
        ),
        SortField::Status => cmp_opt(
            a.note.status.map(NoteStatus::rank),
            b.note.status.map(NoteStatus::rank),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::FinishedOn => {
            let (x, y) = (a.note.finished_day(), b.note.finished_day());
            cmp_opt(x, y, d, |x, y| x.cmp(y))
        }
        SortField::MyRating => cmp_opt(a.note.rating, b.note.rating, d, |x, y| x.cmp(y)),
        SortField::MyTag => cmp_opt(a.my_tags.first(), b.my_tags.first(), d, |x, y| {
            cmp_tag_names(x, y)
        }),
        // Free (0) is data, and comes first when ascending.
        SortField::Price => cmp_opt(
            a.price.map(|p| p.final_cents),
            b.price.map(|p| p.final_cents),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::Discount => cmp_opt(
            a.price.map(|p| p.discount_pct),
            b.price.map(|p| p.discount_pct),
            d,
            |x, y| x.cmp(y),
        ),
        SortField::Queue => cmp_opt(a.queue, b.queue, d, |x, y| x.cmp(y)),
        SortField::WishlistAdded => cmp_opt(a.wishlist_added, b.wishlist_added, d, |x, y| x.cmp(y)),
    }
}

/// Key for sorting by name: lower case; the placeholder "App {appid}" is not a real name and counts
/// as no data.
fn name_key(r: &GameRow) -> Option<String> {
    r.has_name().then(|| r.name.to_lowercase())
}

fn cmp_rows(
    a: &GameRow,
    b: &GameRow,
    keys: &[SortKey],
    names: Option<(Option<&str>, Option<&str>)>,
) -> Ordering {
    keys.iter()
        .map(|k| cmp_key(a, b, *k, names))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a.appid.cmp(&b.appid))
}

/// Sorts by several keys; when all are equal, appid ascending decides.
/// When the name is the first key, the name of each row is turned to lower case once before
/// sorting: converting on every comparison allocates many strings, and sorting 5,000 games by name
/// takes almost 10 ms, over the budget of one frame. When the name is a later key, it is only
/// compared when the keys before it are equal, so converting each time is faster.
pub fn sort_rows(rows: &mut [GameRow], keys: &[SortKey]) {
    if keys.first().is_none_or(|k| k.field != SortField::Name) {
        rows.sort_by(|a, b| cmp_rows(a, b, keys, None));
        return;
    }
    // The rows are moved out for a while to sort together with the name keys, then put back in
    // order; the empty placeholder rows allocate no memory.
    let mut pairs: Vec<(Option<String>, GameRow)> = rows
        .iter_mut()
        .map(|r| (name_key(r), std::mem::replace(r, GameRow::empty())))
        .collect();
    pairs.sort_by(|(na, a), (nb, b)| cmp_rows(a, b, keys, Some((na.as_deref(), nb.as_deref()))));
    for (slot, (_, row)) in rows.iter_mut().zip(pairs) {
        *slot = row;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub unplayed_only: bool,
    pub show_non_games: bool,
    /// Tag IDs; any one matches, or all must match with tags_all.
    #[serde(default)]
    pub tag_ids: Vec<u32>,
    #[serde(default)]
    pub tags_all: bool,
    /// Games with any of these tags are not shown; never overlaps tag_ids.
    #[serde(default)]
    pub tag_excluded: Vec<u32>,
    /// The same three for the user's own tags. By name, compared without regard to case: an ID
    /// would mean another tag after a restore on another computer.
    #[serde(default)]
    pub my_tags: Vec<String>,
    #[serde(default)]
    pub my_tags_all: bool,
    #[serde(default)]
    pub my_tags_excluded: Vec<String>,
    /// English tag names stored by older versions (the SteamSpy era); replaced by tag_ids and
    /// cleared once the English tag list of Steam has arrived.
    #[serde(default, rename = "tags", skip_serializing_if = "Vec::is_empty")]
    pub legacy_tags: Vec<String>,
    /// Accountids of friends who must all own the game too (see filter.rs), at most
    /// MAX_PICKED_FRIENDS.
    #[serde(default, deserialize_with = "picked_friends")]
    pub friends: Vec<u32>,
    /// The "more filters" follow (see filter.rs). Only games installed on this computer.
    #[serde(default)]
    pub installed_only: bool,
    /// Feature and hardware option numbers (as group 3 of dynamic collections), all must match.
    #[serde(default)]
    pub features: Vec<u32>,
    /// Steam language numbers, any one matches.
    #[serde(default)]
    pub languages: Vec<u32>,
    /// Lowest positive share (%).
    #[serde(default)]
    pub min_rating: Option<u8>,
    /// Lowest number of reviews.
    #[serde(default)]
    pub min_reviews: Option<u32>,
    /// Lowest number of players now; games without a count do not match.
    #[serde(default)]
    pub min_players: Option<u32>,
    /// Last updated within this many months, or not for this many or more; both in calendar months
    /// back from today. Games without a last update match neither.
    #[serde(default)]
    pub updated_within: Option<u32>,
    #[serde(default)]
    pub not_updated_for: Option<u32>,
    /// Release year from and to (inclusive).
    #[serde(default)]
    pub year_from: Option<i32>,
    #[serde(default)]
    pub year_to: Option<i32>,
    /// Playtime from and to (hours, inclusive).
    #[serde(default)]
    pub hours_min: Option<u32>,
    #[serde(default)]
    pub hours_max: Option<u32>,
    /// Name search: a substring, ignoring case; blank means no filter.
    #[serde(default)]
    pub name_query: String,
    /// Achievement completion from and to (%, inclusive); compared with the percentage shown in the
    /// table.
    #[serde(default)]
    pub achievements_min: Option<u8>,
    #[serde(default)]
    pub achievements_max: Option<u8>,
    /// The days a game was finished from and to (inclusive); games without one do not match.
    #[serde(default, with = "optional_day_text")]
    pub finished_from: Option<NaiveDate>,
    #[serde(default, with = "optional_day_text")]
    pub finished_to: Option<NaiveDate>,
    /// Hidden when the note status matches any of these; games without a status are not hidden.
    #[serde(default)]
    pub hidden_statuses: Vec<NoteStatus>,
    /// Only games on sale (discount above 0); games without price data do not match.
    #[serde(default)]
    pub on_sale_only: bool,
    /// Only games whose price is now the lowest since recording started; games without price data
    /// do not match.
    #[serde(default)]
    pub at_low_only: bool,
    /// Only games at the user's target price; games without a price, or with one that is out of date,
    /// do not match.
    #[serde(default)]
    pub at_target_only: bool,
    /// Only games in the user's play queue.
    #[serde(default)]
    pub queued_only: bool,
    /// Highest price (in the main unit, inclusive); games without price data do not match.
    #[serde(default)]
    pub price_max: Option<u32>,
    /// The store region that price_max was set in; only applied there, and never converted.
    /// None with a price_max: set before there were regions, so in Taiwan.
    #[serde(default)]
    pub price_region: Option<Region>,
}

/// The most friends the filter takes: the library of each is a request of its own.
pub const MAX_PICKED_FRIENDS: usize = 20;

/// Each friend once, and no more than allowed, whatever a file says.
fn picked_friends<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u32>, D::Error> {
    let mut friends: Vec<u32> = Vec::new();
    for id in Vec::<u32>::deserialize(d)? {
        if friends.len() < MAX_PICKED_FRIENDS && !friends.contains(&id) {
            friends.push(id);
        }
    }
    Ok(friends)
}

impl Filter {
    /// The store region whose prices price_max is in; None without a price_max.
    pub fn price_max_region(&self) -> Option<Region> {
        self.price_max
            .map(|_| self.price_region.unwrap_or(Region::Tw))
    }
}

/// Turns an older English tag filter into tag IDs (compared with the English names of Steam,
/// ignoring case); returns the names that did not match and were dropped.
pub fn migrate_legacy_tags(f: &mut Filter, english: &[(u32, String)]) -> Vec<String> {
    let mut unmatched = Vec::new();
    for name in std::mem::take(&mut f.legacy_tags) {
        match english.iter().find(|(_, n)| n.eq_ignore_ascii_case(&name)) {
            Some((id, _)) if !f.tag_ids.contains(id) && !f.tag_excluded.contains(id) => {
                f.tag_ids.push(*id);
            }
            Some(_) => {}
            None => unmatched.push(name),
        }
    }
    unmatched
}

/// The condition on tags, Steam's or the user's own; has tells whether the row has a tag. A row
/// without tag data yet does not match when tags are chosen, and is only kept when tags are excluded
/// (it is not known whether it has that tag).
fn tags_match<T>(has: impl Fn(&T) -> bool, chosen: &[T], all: bool, excluded: &[T]) -> bool {
    let included = if all {
        chosen.iter().all(&has)
    } else {
        chosen.is_empty() || chosen.iter().any(&has)
    };
    included && !excluded.iter().any(has)
}

/// Filters; `kind == None` (data not fetched yet) counts as a game.
pub fn filter_rows<'a>(rows: &'a [GameRow], f: &Filter, ctx: &FilterContext) -> Vec<&'a GameRow> {
    let query = f.name_query.trim().to_lowercase();
    let bounds = Bounds::of(f, chrono::Local::now().date_naive());
    let keys = |names: &[String]| -> Vec<String> { names.iter().map(|n| key(n)).collect() };
    let (mine, mine_excluded) = (keys(&f.my_tags), keys(&f.my_tags_excluded));
    let libraries = friends_libraries(f, ctx);
    rows.iter()
        .filter(|r| query.is_empty() || r.name.to_lowercase().contains(&query))
        .filter(|r| !f.unplayed_only || r.playtime_min == 0)
        .filter(|r| f.show_non_games || r.kind.as_deref().is_none_or(|k| k == "game"))
        .filter(|r| {
            let has = |id: &u32| r.tags.iter().any(|t| t.id == *id);
            tags_match(has, &f.tag_ids, f.tags_all, &f.tag_excluded)
        })
        .filter(|r| {
            let has = |wanted: &String| r.my_tags.iter().any(|name| key(name) == *wanted);
            tags_match(has, &mine, f.my_tags_all, &mine_excluded)
        })
        .filter(|r| libraries.iter().all(|games| games.contains(&r.appid)))
        .filter(|r| extra_matches(r, f, ctx, &bounds))
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::Datelike;

    use super::*;

    fn row(appid: u32, name: &str, tags: &[(u32, &str)], rev: Option<(u32, u32)>) -> GameRow {
        GameRow {
            appid,
            name: name.into(),
            kind: Some("game".into()),
            tags: tags
                .iter()
                .map(|(id, name)| Tag {
                    id: *id,
                    name: name.to_string(),
                })
                .collect(),
            review: rev.map(|(p, t)| Review::from_counts("", p, t)),
            last_update: None,
            release_date: None,
            release_ts: None,
            playtime_min: 0,
            last_played: None,
            achievements: None,
            note: Default::default(),
            my_tags: Vec::new(),
            price_wanted: false,
            price: None,
            wishlist_added: None,
            recent_min: None,
            recent_earlier: false,
            players: None,
            price_trend: None,
            target: None,
            queue: None,
            score: None,
        }
    }

    fn key(field: SortField, descending: bool) -> SortKey {
        SortKey { field, descending }
    }

    fn ids(rows: &[GameRow]) -> Vec<u32> {
        rows.iter().map(|r| r.appid).collect()
    }

    #[test]
    fn legacy_english_tag_filter_migrates_to_ids() {
        let english = [
            (492, "Indie".to_string()),
            (1664, "Puzzle".to_string()),
            (122, "RPG".to_string()),
        ];
        let old = r#"{"unplayed_only":true,"show_non_games":false,"tags":["indie","RPG","Gone Tag","Puzzle"]}"#;
        let mut f: Filter = serde_json::from_str(old).unwrap();
        assert_eq!(f.legacy_tags.len(), 4);
        f.tag_ids.push(122);
        let unmatched = migrate_legacy_tags(&mut f, &english);
        assert_eq!(unmatched, ["Gone Tag"]);
        assert_eq!(f.tag_ids, [122, 492, 1664], "case ignored, no repeats");
        assert!(f.legacy_tags.is_empty());
        assert!(f.unplayed_only);
        // The old field is no longer written when saving; reading it back gives the same.
        let saved = serde_json::to_string(&f).unwrap();
        assert!(!saved.contains("\"tags\""), "{saved}");
        assert_eq!(serde_json::from_str::<Filter>(&saved).unwrap(), f);
        // Games that the older filter chose are still chosen after the migration.
        let rows = [
            row(1, "A", &[(492, "獨立")], None), // cjk-ok: zh-TW sample tag name
            row(2, "B", &[(19, "動作")], None),  // cjk-ok: zh-TW sample tag name
        ];
        let f = Filter {
            unplayed_only: false,
            ..f
        };
        assert_eq!(filter_rows(&rows, &f, &FilterContext::default()).len(), 1);
    }

    #[test]
    fn old_last_news_sort_key_reads_as_last_update() {
        let k: SortKey = serde_json::from_str(r#"{"field":"LastNews","descending":true}"#).unwrap();
        assert_eq!(k, key(SortField::LastUpdate, true));
        let saved = serde_json::to_string(&k).unwrap();
        assert!(saved.contains("LastUpdate"), "{saved}");
    }

    #[test]
    fn last_update_sorts_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
        ];
        rows[1].last_update = Some(5);
        rows[2].last_update = Some(9);
        for (desc, want) in [(true, [3, 2, 1]), (false, [2, 3, 1])] {
            sort_rows(&mut rows, &[key(SortField::LastUpdate, desc)]);
            assert_eq!(ids(&rows), want, "desc={desc}");
        }
    }

    #[test]
    fn multi_key_sort_tag_then_rating_desc() {
        let mut rows = vec![
            row(1, "A", &[(1716, "類 Rogue")], Some((90, 100))), // cjk-ok: zh-TW sample tag name
            row(2, "B", &[(19, "動作")], Some((70, 100))),       // cjk-ok: zh-TW sample tag name
            row(3, "C", &[(1716, "類 Rogue")], Some((95, 100))), // cjk-ok: zh-TW sample tag name
        ];
        sort_rows(
            &mut rows,
            &[key(SortField::Tag, false), key(SortField::Rating, true)],
        );
        assert_eq!(ids(&rows), vec![2, 3, 1]);
    }

    /// GetItems only gives a whole-number percentage; games with the same percentage must be sorted
    /// by the next level, not by the rounding of the positive count worked back from it.
    #[test]
    fn same_displayed_rating_falls_through_to_next_key() {
        use crate::fetch::parse::parse_store_item;
        let item = |appid, total: u32| {
            let json = format!(
                r#"{{"id":{appid},"success":1,"reviews":{{"summary_filtered":{{"review_count":{total},"percent_positive":96}}}}}}"#
            );
            GameRow {
                review: parse_store_item(&json).unwrap().unwrap().review,
                ..row(appid, "A", &[], None)
            }
        };
        let mut rows = vec![item(1, 1290), item(2, 25), item(3, 200_010)];
        sort_rows(
            &mut rows,
            &[
                key(SortField::Rating, true),
                key(SortField::ReviewCount, true),
            ],
        );
        assert_eq!(ids(&rows), [3, 1, 2]);
    }

    #[test]
    fn missing_values_sort_last_both_directions() {
        for desc in [false, true] {
            let mut rows = vec![
                row(1, "A", &[], None),
                row(2, "B", &[], Some((50, 100))),
                row(3, "C", &[], Some((80, 100))),
            ];
            sort_rows(&mut rows, &[key(SortField::Rating, desc)]);
            assert_eq!(rows.last().unwrap().appid, 1, "desc={desc}");
        }
    }

    #[test]
    fn tag_sort_uses_first_tag_name_then_id() {
        let mut rows = vec![
            row(1, "A", &[(9, "Beta"), (1, "Alpha")], None),
            row(2, "B", &[(5, "Alpha")], None),
            row(3, "C", &[(4, "Alpha")], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Tag, false)]);
        // Only the first tag counts; with the same name, then by ID.
        assert_eq!(ids(&rows), vec![3, 2, 1]);
    }

    #[test]
    fn tags_sort_without_regard_to_case() {
        let mut rows = vec![
            row(1, "A", &[(1, "Zombies")], None),
            row(2, "B", &[(2, "eSports")], None),
            row(3, "C", &[(3, "Action")], None),
            row(4, "D", &[(4, "action")], None),
            row(5, "E", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Tag, false)]);
        assert_eq!(ids(&rows), [3, 4, 2, 1, 5]);
        sort_rows(&mut rows, &[key(SortField::Tag, true)]);
        assert_eq!(ids(&rows), [1, 2, 4, 3, 5]);
    }

    #[test]
    fn score_sorts_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
        ];
        rows[0].score = Some(40.0);
        rows[2].score = Some(90.0);
        for desc in [true, false] {
            sort_rows(&mut rows, &[key(SortField::Score, desc)]);
            assert_eq!(
                *ids(&rows).last().unwrap(),
                2,
                "no score sorts last (descending={desc})"
            );
        }
        sort_rows(&mut rows, &[key(SortField::Score, true)]);
        assert_eq!(ids(&rows), vec![3, 1, 2]);
    }

    /// The appid order a column should have from small to large. Each column has a different order,
    /// and none is appid ascending: comparing the wrong field, or not comparing, gives a different
    /// result.
    fn ascending(field: SortField) -> [u32; 4] {
        match field {
            SortField::Name => [2, 3, 5, 4],
            SortField::Tag => [2, 4, 3, 5],
            SortField::Rating => [2, 4, 5, 3],
            SortField::ReviewCount => [2, 5, 3, 4],
            SortField::Players => [5, 2, 4, 3],
            SortField::LastUpdate => [2, 5, 4, 3],
            SortField::Release => [3, 2, 4, 5],
            SortField::Playtime => [3, 2, 5, 4],
            SortField::LastPlayed => [3, 4, 2, 5],
            SortField::Recent => [3, 4, 5, 2],
            SortField::Score => [3, 5, 2, 4],
            SortField::Achievements => [3, 5, 4, 2],
            SortField::Status => [4, 2, 3, 5],
            SortField::FinishedOn => [5, 3, 4, 2],
            SortField::MyRating => [4, 2, 5, 3],
            SortField::MyTag => [5, 4, 3, 2],
            SortField::Price => [4, 3, 2, 5],
            SortField::Discount => [4, 3, 5, 2],
            SortField::Queue => [5, 2, 3, 4],
            SortField::WishlistAdded => [4, 5, 2, 3],
        }
    }

    /// Sets a column to the value of the rank-th smallest (0–3); each time column has different
    /// values too.
    fn set_rank(r: &mut GameRow, field: SortField, rank: usize) {
        let n = u32::try_from(rank).unwrap();
        let small = u8::try_from(rank).unwrap();
        let time = |base: i64| Some(base + i64::from(n));
        let review = r.review.get_or_insert(Review::from_counts("", 0, 100));
        let price = r.price.get_or_insert(Price {
            region: Region::Tw,
            original_cents: 100_000,
            final_cents: 0,
            discount_pct: 0,
            updated: None,
        });
        match field {
            SortField::Name => r.name = ["alpha", "Beta", "gamma", "Omega"][rank].into(),
            SortField::Tag => {
                r.tags = vec![Tag {
                    id: 9 - n,
                    name: ["A", "B", "C", "D"][rank].into(),
                }];
            }
            SortField::Rating => review.percent = 60 + n,
            SortField::ReviewCount => review.total = 100 + n,
            SortField::Players => r.players = Some(n),
            SortField::LastUpdate => r.last_update = time(1_000),
            SortField::Release => r.release_ts = time(2_000),
            SortField::LastPlayed => r.last_played = time(3_000),
            SortField::WishlistAdded => r.wishlist_added = time(4_000),
            SortField::Playtime => r.playtime_min = 500 + n,
            SortField::Recent => r.recent_min = Some(50 + n),
            SortField::Score => r.score = Some(10.5 + f64::from(n)),
            SortField::Achievements => {
                let (unlocked, total) = [(4, 40), (3, 20), (2, 8), (1, 2)][rank];
                r.achievements = Some(Achievements { unlocked, total });
            }
            SortField::Status => {
                r.note.status = Some(
                    [
                        NoteStatus::Want,
                        NoteStatus::Playing,
                        NoteStatus::Finished,
                        NoteStatus::Abandoned,
                    ][rank],
                );
            }
            SortField::FinishedOn => r.note.finished_on = crate::days::FIRST_DAY.with_day(1 + n),
            SortField::MyRating => r.note.rating = Some(1 + small),
            SortField::MyTag => r.my_tags = vec![["a", "B", "c", "D"][rank].into()],
            SortField::Price => price.final_cents = 10_000 + u64::from(n),
            SortField::Discount => price.discount_pct = 20 + small,
            SortField::Queue => r.queue = Some(1 + n),
        }
    }

    /// For every sortable column of the table, the full order is right in both directions, and rows
    /// without data always sort last.
    #[test]
    fn every_field_sorts_fully_in_both_directions() {
        use crate::app::columns::ALL_FIELDS;
        let orders: std::collections::HashSet<_> = ALL_FIELDS.map(ascending).into();
        assert_eq!(
            orders.len(),
            ALL_FIELDS.len(),
            "the columns must not share an order"
        );

        // The row without data has the smallest appid, so the appid tie-break does not put it last
        // by chance.
        let mut rows = vec![row(1, &placeholder_name(1), &[], None)];
        rows.extend((2..=5).map(|appid| row(appid, "", &[], None)));
        for field in ALL_FIELDS {
            for (rank, appid) in ascending(field).into_iter().enumerate() {
                set_rank(&mut rows[appid as usize - 1], field, rank);
            }
        }
        for field in ALL_FIELDS {
            for desc in [false, true] {
                let mut want = ascending(field).to_vec();
                if desc {
                    want.reverse();
                }
                // Playtime always has a value: never played is 0, first when ascending.
                let missing_first = field == SortField::Playtime && !desc;
                want.insert(if missing_first { 0 } else { 4 }, 1);
                let mut sorted = rows.clone();
                if field == SortField::FinishedOn {
                    for r in &mut sorted {
                        r.note.status = Some(NoteStatus::Finished);
                    }
                }
                sort_rows(&mut sorted, &[key(field, desc)]);
                assert_eq!(ids(&sorted), want, "{field:?} desc={desc}");
            }
        }
    }

    #[test]
    fn price_discount_and_wishlist_sort_with_missing_last() {
        let mut rows: Vec<GameRow> = (1..=4).map(|i| row(i, "A", &[], None)).collect();
        let p = |final_cents, discount_pct| {
            Some(Price {
                region: Region::Tw,
                original_cents: 100_000,
                final_cents,
                discount_pct,
                updated: None,
            })
        };
        rows[0].price = p(39_900, 60);
        rows[1].price = p(0, 0); // free is data
        rows[2].price = p(18_800, 75);
        rows[0].wishlist_added = Some(300);
        rows[2].wishlist_added = Some(100);
        sort_rows(&mut rows, &[key(SortField::Price, false)]);
        assert_eq!(
            ids(&rows),
            vec![2, 3, 1, 4],
            "free is cheapest, no data last"
        );
        sort_rows(&mut rows, &[key(SortField::Price, true)]);
        assert_eq!(ids(&rows), vec![1, 3, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::Discount, true)]);
        assert_eq!(ids(&rows), vec![3, 1, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::WishlistAdded, true)]);
        assert_eq!(ids(&rows), vec![1, 3, 2, 4]);
        sort_rows(&mut rows, &[key(SortField::WishlistAdded, false)]);
        assert_eq!(ids(&rows), vec![3, 1, 2, 4]);
    }

    #[test]
    fn achievements_sort_by_ratio_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
            row(4, "D", &[], None),
        ];
        let a = |unlocked, total| Some(Achievements { unlocked, total });
        rows[1].achievements = a(1, 2);
        rows[2].achievements = a(3, 40);
        rows[3].achievements = a(10, 10);
        sort_rows(&mut rows, &[key(SortField::Achievements, true)]);
        assert_eq!(ids(&rows), vec![4, 2, 3, 1], "share, not number unlocked");
        sort_rows(&mut rows, &[key(SortField::Achievements, false)]);
        assert_eq!(ids(&rows), vec![3, 2, 4, 1]);
        let k: SortKey =
            serde_json::from_str(r#"{"field":"Achievements","descending":true}"#).unwrap();
        assert_eq!(k, key(SortField::Achievements, true));
    }

    #[test]
    fn note_status_and_my_rating_sort_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], None),
            row(2, "B", &[], None),
            row(3, "C", &[], None),
            row(4, "D", &[], None),
        ];
        rows[1].note.status = Some(NoteStatus::Abandoned);
        rows[2].note.status = Some(NoteStatus::Want);
        rows[3].note.status = Some(NoteStatus::Finished);
        sort_rows(&mut rows, &[key(SortField::Status, false)]);
        assert_eq!(
            ids(&rows),
            vec![3, 4, 2, 1],
            "want to play, playing, finished, abandoned; not set last"
        );
        sort_rows(&mut rows, &[key(SortField::Status, true)]);
        assert_eq!(ids(&rows), vec![2, 4, 3, 1]);
        for r in &mut rows {
            r.note.rating = match r.appid {
                2 => Some(5),
                3 => Some(1),
                _ => None,
            };
        }
        sort_rows(&mut rows, &[key(SortField::MyRating, true)]);
        assert_eq!(ids(&rows), vec![2, 3, 1, 4]);
        sort_rows(&mut rows, &[key(SortField::MyRating, false)]);
        assert_eq!(ids(&rows), vec![3, 2, 1, 4]);
    }

    /// The day that a game has kept from before is no day to sort by.
    #[test]
    fn only_finished_games_sort_by_their_day() {
        let mut rows: Vec<GameRow> = (1..=4).map(|i| row(i, "A", &[], None)).collect();
        for (r, (status, day)) in rows.iter_mut().zip([
            (NoteStatus::Playing, Some(1)),
            (NoteStatus::Finished, Some(3)),
            (NoteStatus::Finished, None),
            (NoteStatus::Finished, Some(2)),
        ]) {
            r.note.status = Some(status);
            r.note.finished_on = day.and_then(|d| crate::days::FIRST_DAY.with_day(d));
        }
        sort_rows(&mut rows, &[key(SortField::FinishedOn, true)]);
        assert_eq!(ids(&rows), [2, 4, 1, 3]);
        sort_rows(&mut rows, &[key(SortField::FinishedOn, false)]);
        assert_eq!(ids(&rows), [4, 2, 1, 3]);
    }

    #[test]
    fn empty_tags_sort_last() {
        let mut rows = vec![row(1, "A", &[], None), row(2, "B", &[(7, "Zed")], None)];
        sort_rows(&mut rows, &[key(SortField::Tag, true)]);
        assert_eq!(ids(&rows), vec![2, 1]);
    }

    #[test]
    fn few_reviews_count_as_missing() {
        assert_eq!(row(1, "A", &[], Some((9, 9))).rating_percent(), None);
        assert_eq!(row(1, "A", &[], None).rating_percent(), None);
        assert_eq!(row(1, "A", &[], Some((5, 10))).rating_percent(), Some(50));
    }

    #[test]
    fn name_is_case_insensitive_and_ties_break_by_appid() {
        let mut rows = vec![
            row(3, "banana", &[], None),
            row(2, "Apple", &[], None),
            row(1, "apple", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![1, 2, 3]);
        // Without sort keys it sorts by appid: shuffled first, so it shows that it really sorts.
        rows.swap(0, 2);
        assert_eq!(ids(&rows), vec![3, 2, 1]);
        sort_rows(&mut rows, &[]);
        assert_eq!(ids(&rows), vec![1, 2, 3]);
    }

    /// Rows whose name has not been fetched yet (the placeholder "App {appid}") sort last in both
    /// directions of the name sort.
    #[test]
    fn missing_names_sort_last_both_directions() {
        let placeholder = |appid| row(appid, &placeholder_name(appid), &[], None);
        let mut rows = vec![row(1, "Zelda", &[], None), placeholder(620)];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![1, 620]);
        sort_rows(&mut rows, &[key(SortField::Name, true)]);
        assert_eq!(ids(&rows), vec![1, 620]);

        let mut rows = vec![
            placeholder(900),
            row(2, "Apple", &[], None),
            placeholder(620),
            row(3, "Banana", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::Name, false)]);
        assert_eq!(ids(&rows), vec![2, 3, 620, 900]);
        sort_rows(&mut rows, &[key(SortField::Name, true)]);
        assert_eq!(
            ids(&rows),
            vec![3, 2, 620, 900],
            "those without names still end with appid ascending"
        );
        // A name that happens to be another game's placeholder still counts as a real name.
        assert!(row(5, "App 620", &[], None).has_name());
        assert!(!placeholder(620).has_name());
    }

    #[test]
    fn numeric_fields_sort_with_missing_last() {
        let mut rows = vec![
            row(1, "A", &[], Some((1, 5))),
            row(2, "B", &[], Some((1, 50))),
            row(3, "C", &[], None),
        ];
        sort_rows(&mut rows, &[key(SortField::ReviewCount, true)]);
        assert_eq!(ids(&rows), vec![2, 1, 3]);
        rows[0].last_played = Some(5);
        rows[1].last_played = Some(9);
        rows[0].playtime_min = 3;
        sort_rows(&mut rows, &[key(SortField::LastPlayed, true)]);
        assert_eq!(rows[0].last_played, Some(9));
        assert_eq!(rows[2].last_played, None);
        sort_rows(&mut rows, &[key(SortField::Playtime, true)]);
        assert_eq!(rows[0].playtime_min, 3);
    }

    #[test]
    fn unplayed_filter() {
        let mut a = row(1, "A", &[], None);
        a.playtime_min = 30;
        let b = row(2, "B", &[], None);
        let rows = [a, b];
        let f = Filter {
            unplayed_only: true,
            ..Filter::default()
        };
        let out = filter_rows(&rows, &f, &FilterContext::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].appid, 2);
    }

    #[test]
    fn non_games_hidden_by_default() {
        let mut dlc = row(1, "D", &[], None);
        dlc.kind = Some("dlc".into());
        let mut unknown = row(2, "U", &[], None);
        unknown.kind = None;
        let game = row(3, "G", &[], None);
        let rows = [dlc, unknown, game];
        let out: Vec<u32> = filter_rows(&rows, &Filter::default(), &FilterContext::default())
            .iter()
            .map(|r| r.appid)
            .collect();
        assert_eq!(out, vec![2, 3]);
        let all = Filter {
            show_non_games: true,
            ..Filter::default()
        };
        assert_eq!(filter_rows(&rows, &all, &FilterContext::default()).len(), 3);
    }

    #[test]
    fn name_search_is_case_insensitive_substring() {
        let rows = [
            row(1, "Hollow Knight", &[], None),
            row(2, "Knights of 魔法", &[], None), // cjk-ok: a name that is not ASCII
            row(3, "Celeste", &[], None),
        ];
        let search = |q: &str| -> Vec<u32> {
            let f = Filter {
                name_query: q.into(),
                ..Filter::default()
            };
            filter_rows(&rows, &f, &FilterContext::default())
                .iter()
                .map(|r| r.appid)
                .collect()
        };
        assert_eq!(search("KNIGHT"), [1, 2]);
        assert_eq!(search("  low "), [1], "blanks around it do not count");
        assert_eq!(search("魔法"), [2]); // cjk-ok: a name that is not ASCII
        assert_eq!(search(""), [1, 2, 3]);
        assert_eq!(search("zzz"), Vec::<u32>::new());
        let old: Filter = serde_json::from_str(r#"{"unplayed_only":false}"#).unwrap();
        assert!(
            old.name_query.is_empty(),
            "older settings have no name search"
        );
    }

    #[test]
    fn tag_filter_matches_any() {
        let rows = [
            row(1, "A", &[(19, "動作"), (492, "獨立")], None), // cjk-ok: zh-TW sample tag name
            row(2, "B", &[(122, "角色扮演")], None),           // cjk-ok: zh-TW sample tag name
            row(3, "C", &[(1664, "解謎")], None),              // cjk-ok: zh-TW sample tag name
        ];
        let f = Filter {
            tag_ids: vec![492, 122],
            ..Filter::default()
        };
        let out: Vec<u32> = filter_rows(&rows, &f, &FilterContext::default())
            .iter()
            .map(|r| r.appid)
            .collect();
        assert_eq!(out, vec![1, 2]);
    }

    /// A game without tag data yet (4) may or may not have a tag: it does not match when tags are
    /// chosen, and is only kept when tags are excluded.
    #[test]
    fn tag_filter_all_and_excluded() {
        let rows = [
            row(1, "A", &[(19, "動作"), (492, "獨立")], None), // cjk-ok: zh-TW sample tag name
            row(2, "B", &[(19, "動作"), (1667, "恐怖")], None), // cjk-ok: zh-TW sample tag name
            row(3, "C", &[(492, "獨立"), (19, "動作"), (1667, "恐怖")], None), // cjk-ok: zh-TW sample tag name
            row(4, "D", &[], None),
        ];
        for (tag_ids, tags_all, tag_excluded, want) in [
            (vec![19, 492], false, vec![], vec![1, 2, 3]),
            (vec![19, 492], true, vec![], vec![1, 3]),
            (vec![], false, vec![1667], vec![1, 4]),
            (vec![], false, vec![1667, 492], vec![4]),
            (vec![19, 492], false, vec![1667], vec![1]),
            (vec![19, 1667], true, vec![492], vec![2]),
            (vec![], true, vec![], vec![1, 2, 3, 4]),
        ] {
            let f = Filter {
                tag_ids,
                tags_all,
                tag_excluded,
                ..Filter::default()
            };
            let out: Vec<u32> = filter_rows(&rows, &f, &FilterContext::default())
                .iter()
                .map(|r| r.appid)
                .collect();
            assert_eq!(out, want, "{f:?}");
        }
    }

    /// The user's own tags filter in the same way, by name without regard to case, and apart from
    /// Steam's.
    #[test]
    fn own_tags_filter_like_steam_tags() {
        let rows: Vec<GameRow> = [&["Deck", "short"][..], &["short"], &["Übung", "Deck"], &[]]
            .iter()
            .zip(1..)
            .map(|(names, id)| {
                let mut r = row(id, "x", &[(19, "Deck")], None);
                r.my_tags = names.iter().map(|n| n.to_string()).collect();
                r
            })
            .collect();
        for (chosen, my_tags_all, excluded, want) in [
            (&["DECK", "Short "][..], false, &[][..], &[1, 2, 3][..]),
            (&["DECK", "Short "], true, &[], &[1]),
            (&["übung"], false, &[], &[3]),
            (&[], true, &["deck"], &[2, 4]),
            (&["deck"], false, &["ÜBUNG"], &[1]),
            (&["gone"], false, &[], &[]),
        ] {
            let owned = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
            let f = Filter {
                my_tags: owned(chosen),
                my_tags_all,
                my_tags_excluded: owned(excluded),
                ..Filter::default()
            };
            let out: Vec<u32> = filter_rows(&rows, &f, &FilterContext::default())
                .iter()
                .map(|r| r.appid)
                .collect();
            assert_eq!(out, want, "{f:?}");
        }
    }

    #[test]
    fn own_tags_sort_by_the_first_with_missing_last() {
        let mut rows: Vec<GameRow> = [&["b"][..], &[], &["A", "z"], &["a"]]
            .iter()
            .zip(1..)
            .map(|(names, id)| {
                let mut r = row(id, "x", &[], None);
                r.my_tags = names.iter().map(|n| n.to_string()).collect();
                r
            })
            .collect();
        for (descending, want) in [(false, [3, 4, 1, 2]), (true, [1, 4, 3, 2])] {
            sort_rows(&mut rows, &[key(SortField::MyTag, descending)]);
            let ids: Vec<u32> = rows.iter().map(|r| r.appid).collect();
            assert_eq!(ids, want);
        }
    }

    /// The same tag was excluded while the older tags were not yet turned into IDs: the exclusion
    /// chosen later wins.
    #[test]
    fn migrated_tag_does_not_override_exclusion() {
        let mut f = Filter {
            legacy_tags: vec!["Indie".into()],
            tag_excluded: vec![492],
            ..Filter::default()
        };
        assert!(migrate_legacy_tags(&mut f, &[(492, "Indie".into())]).is_empty());
        assert!(f.tag_ids.is_empty());
        assert_eq!(f.tag_excluded, [492]);
    }
}
