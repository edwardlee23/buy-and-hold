//! Parses the replies of the Steam store, reviews, tag list and Web API (pure functions, no network).

use super::http::STEAMID64_BASE;
use crate::model::{Price, Review};
use crate::region::Region;
use crate::steam::achievements::Achievement;
use crate::t;
use chrono::{DateTime, Datelike, TimeZone};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Why external data was not fetched. Worded when shown, in the language of that moment.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    Http(u16),
    RateLimited,
    Network(String),
    Parse(BadReply),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&match self {
            Self::Http(status) => t!("fetch.http_error", status = status),
            Self::RateLimited => t!("fetch.rate_limited"),
            Self::Network(e) => t!("fetch.network_error", error = e),
            Self::Parse(e) => t!("fetch.not_parsed", error = e),
        })
    }
}

/// What is wrong with a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadReply {
    /// Not JSON; with what the parser reported.
    NotJson(String),
    Missing(&'static str),
    /// The EResult of an item that Steam could not look up for now.
    Success(u64),
    /// An error text of Steam that the app does not know.
    Unknown(String),
    NotAnImage,
}

impl fmt::Display for BadReply {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&match self {
            Self::NotJson(e) => e.clone(),
            Self::Missing(field) => t!("fetch.missing_field", field = field),
            Self::Success(code) => t!("fetch.bad_success", code = code),
            Self::Unknown(reply) => t!("fetch.unknown_reply", reply = reply),
            Self::NotAnImage => t!("fetch.not_an_image"),
        })
    }
}

/// The condensed result of appdetails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDetails {
    pub name: String,
    pub kind: String,
    pub release_date: Option<String>,
    pub coming_soon: bool,
    /// URL of the store banner image; None when missing or an empty string.
    pub header_image: Option<String>,
}

/// One game returned by IStoreBrowseService/GetItems.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreItem {
    pub name: String,
    /// Changed to the same type names as appdetails (game, dlc, music...).
    pub kind: String,
    /// Release time (Unix seconds); None when not set or when the planned date is only a quarter or a year.
    pub release_ts: Option<i64>,
    /// The store's own release date text, or else the planned month, quarter or year (such as "Q1 2028") in the
    /// current language; None when there is neither.
    pub release_note: Option<String>,
    /// URL of the store banner image; None when there is none.
    pub header_image: Option<String>,
    /// Review summary shown on the store page (filtered); None when there are no reviews.
    pub review: Option<Review>,
    /// Store tag IDs, by decreasing weight (used only when appinfo has no tags for this game).
    pub tag_ids: Vec<u32>,
}

/// Prefix of GetItems image URLs; asset_url_format follows it.
const STORE_ASSET_BASE: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

/// Maps the GetItems type (EStoreAppType) to the appdetails type name; "other" when not understood.
fn store_kind(n: u64) -> &'static str {
    match n {
        0 => "game",
        1 => "demo",
        2 => "mod",
        3 => "movie",
        4 => "dlc",
        5 => "guide",
        6 => "application",
        7 => "video",
        8 => "series",
        9 => "episode",
        10 => "hardware",
        11 => "music",
        12 => "beta",
        13 => "tool",
        14 => "advertising",
        _ => "other",
    }
}

/// Splits a GetItems reply into its games: (appid, that game's JSON). The appid is the `id` from the request (for a game
/// not found, `appid` is 0).
pub fn split_store_items(json: &str) -> Result<Vec<(u32, String)>, FetchError> {
    let v = parse_json(json)?;
    let items = v
        .get("response")
        .and_then(|r| r.get("store_items"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("store_items"))?;
    Ok(items
        .iter()
        .filter_map(|item| {
            let id = u32::try_from(item.get("id")?.as_u64()?).ok()?;
            Some((id, item.to_string()))
        })
        .collect())
}

/// Whether the GetItems reply has this game. success is an EResult: 1 has data; 8 (invalid parameter), 9 (not found) and
/// 15 (access denied, delisted) are definite misses; other codes (failure, timeout, rate limit...) are temporary and count as errors.
fn store_item_found(item: &Value) -> Result<bool, FetchError> {
    match item.get("success").and_then(Value::as_u64) {
        Some(1) => Ok(true),
        Some(8 | 9 | 15) => Ok(false),
        Some(code) => Err(FetchError::Parse(BadReply::Success(code))),
        None => Err(missing("success")),
    }
}

/// The name in the answer about a game that is locked out of the store region that was asked. It is all that
/// Steam tells about it there, so parse_store_item has nothing.
pub fn locked_out_name(json: &str) -> Option<String> {
    let v = parse_json(json).ok()?;
    if v.get("success").and_then(Value::as_u64) != Some(15) {
        return None;
    }
    let name = v.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The planned release in words, as precise as Steam says (display). Steam gives a time on the last day of the
/// period, at midnight in its own time zone (seen on 2026-12-27): in UTC that is the same day, also in summer.
fn planned_release(ts: i64, display: &str) -> Option<String> {
    let day = DateTime::from_timestamp(ts, 0)?;
    let year = day.year();
    match display {
        "date_month" => {
            let months = t!("release.months");
            let month = months.split('|').nth(usize::try_from(day.month0()).ok()?)?;
            Some(t!("release.month", month = month, year = year))
        }
        "date_quarter" => Some(t!(
            "release.quarter",
            quarter = day.month0() / 3 + 1,
            year = year
        )),
        "date_year" => Some(t!("release.year", year = year)),
        _ => None,
    }
}

/// The JSON of one game (as split_store_items splits it); returns `Ok(None)` when not found or delisted.
pub fn parse_store_item(json: &str) -> Result<Option<StoreItem>, FetchError> {
    let v = parse_json(json)?;
    if !v.is_object() {
        return Err(missing("store_item"));
    }
    if !store_item_found(&v)? {
        return Ok(None);
    }
    let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
    let rel = v.get("release");
    let rel_text = |key: &str| {
        rel.and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let coming_soon = rel
        .and_then(|r| r.get("is_coming_soon"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // When the planned date is only a quarter or a year, steam_release_date is only an estimate and is not used for sorting.
    let display = rel_text("coming_soon_display").filter(|&d| coming_soon && d != "date_full");
    let release = rel
        .and_then(|r| r.get("steam_release_date"))
        .and_then(Value::as_i64)
        .filter(|&t| t > 0);
    let release_ts = release.filter(|_| display.is_none());
    let release_note = rel_text("custom_release_date_message")
        .map(str::to_owned)
        .or_else(|| planned_release(release?, display?));
    let assets = v.get("assets");
    let asset = |key: &str| {
        assets
            .and_then(|a| a.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let header_image = asset("asset_url_format")
        .zip(asset("header"))
        .map(|(fmt, file)| format!("{STORE_ASSET_BASE}{}", fmt.replace("${FILENAME}", file)));
    let summary = v.get("reviews").and_then(|r| r.get("summary_filtered"));
    let review = summary.and_then(|s| {
        let total = u32::try_from(s.get("review_count")?.as_u64()?).unwrap_or(u32::MAX);
        if total == 0 {
            return None;
        }
        let pct = s
            .get("percent_positive")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(100);
        // GetItems gives only a whole percentage: keep it as it is, and work out the positive count from it (rounded).
        let positive = (u64::from(total) * pct + 50) / 100;
        Some(Review {
            desc: s
                .get("review_score_label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            percent: u32::try_from(pct).unwrap_or(100),
            positive: u32::try_from(positive).unwrap_or(total),
            total,
        })
    });
    let tag_ids = v
        .get("tagids")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|t| u32::try_from(t.as_u64()?).ok())
                .collect()
        })
        .unwrap_or_default();
    Ok(Some(StoreItem {
        name: text("name").trim().to_owned(),
        kind: store_kind(v.get("type").and_then(Value::as_u64).unwrap_or(0)).to_owned(),
        release_ts,
        release_note,
        header_image,
        review,
        tag_ids,
    }))
}

/// Reply of IStoreService/GetTagList: (tag ID, name).
pub fn parse_tag_list(json: &str) -> Result<Vec<(u32, String)>, FetchError> {
    let v = parse_json(json)?;
    let tags = v
        .get("response")
        .and_then(|r| r.get("tags"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("tags"))?;
    Ok(tags
        .iter()
        .filter_map(|t| {
            let id = u32::try_from(t.get("tagid")?.as_u64()?).ok()?;
            let name = t.get("name")?.as_str()?.trim();
            (!name.is_empty()).then(|| (id, name.to_owned()))
        })
        .collect())
}

/// A game the player owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedGame {
    pub appid: u32,
    pub name: String,
    pub playtime_min: u32,
    pub last_played: Option<i64>,
}

/// One game on the wishlist (IWishlistService/GetWishlist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WishlistItem {
    pub appid: u32,
    /// Priority (from 0, 0 first); None when the field is missing.
    pub priority: Option<u32>,
    /// Time added (Unix seconds); None when the field is missing.
    pub date_added: Option<i64>,
}

/// Reply of IWishlistService/GetWishlist. When the wishlist is empty, or the profile's game details are not public,
/// the reply is `{"response":{}}` either way (the two cannot be told apart): returns `Ok(None)`. Items without an appid are skipped,
/// but when no item has one the reply is not understood: an error, so that it does not replace the last list with an empty one.
pub fn parse_wishlist(json: &str) -> Result<Option<Vec<WishlistItem>>, FetchError> {
    let v = parse_json(json)?;
    let resp = v
        .get("response")
        .filter(|r| r.is_object())
        .ok_or_else(|| missing("response"))?;
    let Some(items) = resp.get("items") else {
        return Ok(None);
    };
    let items = items.as_array().ok_or_else(|| missing("items"))?;
    let list: Vec<WishlistItem> = items
        .iter()
        .filter_map(|it| {
            Some(WishlistItem {
                appid: u32::try_from(it.get("appid")?.as_u64()?).ok()?,
                priority: it
                    .get("priority")
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok()),
                date_added: it
                    .get("date_added")
                    .and_then(Value::as_i64)
                    .filter(|&t| t > 0),
            })
        })
        .collect();
    if list.is_empty() && !items.is_empty() {
        return Err(missing("appid"));
    }
    Ok((!list.is_empty()).then_some(list))
}

/// Price of one GetItems game (the JSON split_store_items splits out): takes `best_purchase_option`
/// (the same as the purchase box at the top of the store page); a free game (`is_free`) costs 0.
/// `Ok(None)` when not found, not yet purchasable, or the amount is not understood (no data, not 0).
/// region is the store region that the answer is from.
pub fn parse_price(json: &str, region: Region) -> Result<Option<Price>, FetchError> {
    let v = parse_json(json)?;
    if !v.is_object() {
        return Err(missing("store_item"));
    }
    if !store_item_found(&v)? {
        return Ok(None);
    }
    // Amounts are strings ("39900"); numbers are accepted too, to be safe.
    let cents = |o: &Value, key: &str| -> Option<u64> {
        let x = o.get(key)?;
        x.as_u64().or_else(|| x.as_str()?.parse().ok())
    };
    if let Some(opt) = v.get("best_purchase_option") {
        let Some(final_cents) = cents(opt, "final_price_in_cents") else {
            return Ok(None);
        };
        let original_cents = cents(opt, "original_price_in_cents").unwrap_or(final_cents);
        let discount_pct = opt
            .get("discount_pct")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(100);
        return Ok(Some(Price {
            region,
            original_cents,
            final_cents,
            discount_pct: u8::try_from(discount_pct).unwrap_or(100),
            updated: None,
        }));
    }
    if v.get("is_free").and_then(Value::as_bool) == Some(true) {
        return Ok(Some(Price {
            region,
            original_cents: 0,
            final_cents: 0,
            discount_pct: 0,
            updated: None,
        }));
    }
    Ok(None)
}

fn parse_json(json: &str) -> Result<Value, FetchError> {
    serde_json::from_str(json).map_err(|e| FetchError::Parse(BadReply::NotJson(e.to_string())))
}

fn missing(field: &'static str) -> FetchError {
    FetchError::Parse(BadReply::Missing(field))
}

/// success:false (delisted or not found) returns `Ok(None)`.
pub fn parse_appdetails(appid: u32, json: &str) -> Result<Option<AppDetails>, FetchError> {
    let v = parse_json(json)?;
    let entry = v.get(appid.to_string()).ok_or_else(|| missing("appid"))?;
    if entry.get("success").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let data = entry.get("data").ok_or_else(|| missing("data"))?;
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    let rd = data.get("release_date");
    let date = rd
        .and_then(|r| r.get("date"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(Some(AppDetails {
        name: text("name").to_owned(),
        kind: text("type").to_owned(),
        release_date: date,
        coming_soon: rd
            .and_then(|r| r.get("coming_soon"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        header_image: Some(text("header_image"))
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }))
}

/// The DLC that an appdetails reply lists for its game; empty when it has none, or cannot be read.
pub fn parse_appdetails_dlc(appid: u32, json: &str) -> Vec<u32> {
    let dlc = parse_json(json).ok().and_then(|v| {
        let list = v.get(appid.to_string())?.get("data")?.get("dlc")?;
        Some(list.as_array()?.iter().filter_map(appid_of).collect())
    });
    dlc.unwrap_or_default()
}

fn appid_of(v: &Value) -> Option<u32> {
    let id = u32::try_from(v.as_u64()?).ok()?;
    (id > 0).then_some(id)
}

/// Reply of GetDLCForAppsSolr: the appids of the DLC of this game, empty when it has none. The
/// endpoint is not documented, so anything of another shape is an error, and not "no DLC".
pub fn parse_dlc(appid: u32, json: &str) -> Result<Vec<u32>, FetchError> {
    let v = parse_json(json)?;
    let lists = v
        .get("response")
        .and_then(|r| r.get("dlc_lists"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("dlc_lists"))?;
    let list = lists
        .iter()
        .find(|l| l.get("parent_appid").and_then(Value::as_u64) == Some(u64::from(appid)))
        .ok_or_else(|| missing("parent_appid"))?;
    let Some(ids) = list.get("dlc_appids") else {
        return Ok(Vec::new());
    };
    let ids = ids.as_array().map(|ids| ids.iter().map(appid_of).collect());
    ids.flatten().ok_or_else(|| missing("dlc_appids"))
}

/// Whether Steam has review data for this app, also when that is 0 reviews (see parse_reviews).
pub fn has_review_data(json: &str) -> Result<bool, FetchError> {
    let v = parse_json(json)?;
    let response = v.get("response").ok_or_else(|| missing("response"))?;
    Ok(response.get("query_summary").is_some())
}

/// A review total of 0 or missing returns `Ok(None)`, and so does a `response` without
/// `query_summary`: Steam answers `{"response":{}}` for an app it has no review data for (a tool,
/// a delisted or unknown app). Only a reply without `response` is an error.
pub fn parse_reviews(json: &str) -> Result<Option<Review>, FetchError> {
    let v = parse_json(json)?;
    let response = v.get("response").ok_or_else(|| missing("response"))?;
    let Some(q) = response.get("query_summary") else {
        return Ok(None);
    };
    let num = |key: &str| {
        q.get(key)
            .and_then(Value::as_u64)
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
    };
    // A missing total_reviews counts as 0 (games without reviews may leave it out).
    let total = num("total_reviews").unwrap_or(0);
    if total == 0 {
        return Ok(None);
    }
    let desc = q
        .get("review_score_desc")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let positive = num("total_positive").unwrap_or(0);
    Ok(Some(Review::from_counts(desc, positive, total)))
}

/// An empty `response` object (private profile) returns `Ok(None)`. A missing list is an account
/// without games only when `game_count` is 0, and an empty one unless `game_count` says that there are
/// some. Entries without an appid are skipped, but not when no entry has one. Anything else is an
/// error, so that a reply that is not understood does not replace the last list with an empty one.
pub fn parse_owned_games(json: &str) -> Result<Option<Vec<OwnedGame>>, FetchError> {
    let v = parse_json(json)?;
    let resp = v
        .get("response")
        .and_then(Value::as_object)
        .ok_or_else(|| missing("response"))?;
    if resp.is_empty() {
        return Ok(None);
    }
    let count = resp.get("game_count").and_then(Value::as_u64);
    let games = match resp.get("games") {
        Some(games) => games.as_array().map(Vec::as_slice),
        None => (count == Some(0)).then_some(&[][..]),
    };
    let games = games.ok_or_else(|| missing("games"))?;
    let list: Vec<OwnedGame> = games
        .iter()
        .filter_map(|g| {
            let appid = u32::try_from(g.get("appid")?.as_u64()?).ok()?;
            Some(OwnedGame {
                appid,
                name: g
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                playtime_min: g
                    .get("playtime_forever")
                    .and_then(Value::as_u64)
                    .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
                last_played: g
                    .get("rtime_last_played")
                    .and_then(Value::as_i64)
                    .filter(|&t| t > 0),
            })
        })
        .collect();
    if list.is_empty() && (!games.is_empty() || count.unwrap_or(0) > 0) {
        return Err(missing("appid"));
    }
    Ok(Some(list))
}

/// The app ids of a friend's library as the cache keeps them, None for one that is not public. Steam's
/// reply also tells how much the friend plays, which is nobody's business.
pub fn library_to_keep(library: Option<&[u32]>) -> String {
    serde_json::to_string(&library).unwrap_or_default()
}

/// The library that the cache kept.
pub fn kept_library(json: &str) -> Result<Option<Vec<u32>>, FetchError> {
    serde_json::from_value(parse_json(json)?).map_err(|_| missing("appid"))
}

/// One friend of an account. That is all the app keeps of what Steam tells about them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Friend {
    /// The 32-bit accountid.
    pub id: u32,
    /// Empty when Steam gave none.
    pub name: String,
}

/// More friends than an account can have.
pub const MAX_FRIENDS: usize = 2_000;

/// Steam allows 32 characters.
const MAX_NAME_CHARS: usize = 64;

/// Reply of GetFriendList: the accountids of the friends, each once. One that is not public is no
/// reply but HTTP 401.
pub fn parse_friend_list(json: &str) -> Result<Vec<u32>, FetchError> {
    let v = parse_json(json)?;
    let list = v
        .get("friendslist")
        .and_then(Value::as_object)
        .ok_or_else(|| missing("friendslist"))?;
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let friends = list
        .get("friends")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("friends"))?;
    let mut seen = HashSet::new();
    let ids: Vec<u32> = (friends.iter().filter_map(account_of))
        .filter(|id| seen.insert(*id))
        .take(MAX_FRIENDS)
        .collect();
    if ids.is_empty() && !friends.is_empty() {
        return Err(missing("steamid"));
    }
    Ok(ids)
}

/// Reply of GetPlayerSummaries: the names by accountid. An account that Steam does not know is not
/// in it.
pub fn parse_player_names(json: &str) -> Result<HashMap<u32, String>, FetchError> {
    let v = parse_json(json)?;
    let players = v
        .get("response")
        .and_then(|r| r.get("players"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("players"))?;
    let named = players.iter().filter_map(|p| {
        let name = p.get("personaname").and_then(Value::as_str)?;
        Some((account_of(p)?, person_name(name)))
    });
    Ok(named.collect())
}

/// The accountid of an entry with a SteamID64 of an individual account.
fn account_of(v: &Value) -> Option<u32> {
    let id: u64 = v.get("steamid")?.as_str()?.parse().ok()?;
    u32::try_from(id.checked_sub(STEAMID64_BASE)?).ok()
}

/// The friends as the cache keeps them.
pub fn friends_to_keep(friends: &[Friend]) -> String {
    serde_json::to_string(friends).unwrap_or_default()
}

/// The friends that the cache kept. Read by hand: an error of serde could quote a name.
pub fn kept_friends(json: &str) -> Result<Vec<Friend>, FetchError> {
    let v = parse_json(json)?;
    let list = v.as_array().ok_or_else(|| missing("friends"))?;
    let friend = |f: &Value| {
        Some(Friend {
            id: u32::try_from(f.get("id")?.as_u64()?).ok()?,
            name: person_name(f.get("name").and_then(Value::as_str).unwrap_or_default()),
        })
    };
    Ok(list.iter().filter_map(friend).take(MAX_FRIENDS).collect())
}

/// A name that somebody else chose, as short plain text on one line. Without the characters that
/// change the direction of the text: they would turn around what stands next to the name.
fn person_name(s: &str) -> String {
    let directs = |c: char| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let text: String = s.chars().filter(|c| !directs(*c)).collect();
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    let name: String = words.join(" ").chars().take(MAX_NAME_CHARS).collect();
    match name.chars().any(shows) {
        true => name,
        false => String::new(),
    }
}

/// Whether a character draws anything. Those that do not are Unicode's default ignorable ones, and
/// the empty braille pattern.
fn shows(c: char) -> bool {
    !matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
        && !c.is_whitespace()
}

/// Reply of GetNumberOfCurrentPlayers: the number of players in the game now. None when Steam has
/// no count, that is for any result other than 1 (42 for an app it does not know).
pub fn parse_players(json: &str) -> Result<Option<u32>, FetchError> {
    let v = parse_json(json)?;
    let response = v.get("response").ok_or_else(|| missing("response"))?;
    let result = response.get("result").and_then(Value::as_u64);
    match result.ok_or_else(|| missing("result"))? {
        1 => {
            let count = response.get("player_count").and_then(Value::as_u64);
            let count = count.ok_or_else(|| missing("player_count"))?;
            Ok(Some(u32::try_from(count).unwrap_or(u32::MAX)))
        }
        _ => Ok(None),
    }
}

/// Reply of GetGlobalAchievementPercentagesForApp: how many of all players have each achievement,
/// in percent, by its API name. The percentage is a string now and was a number before; both are
/// read. Empty when Steam has none: it answers with an empty list, or with `{}`.
pub fn parse_achievement_rates(json: &str) -> Result<HashMap<String, f64>, FetchError> {
    let v = parse_json(json)?;
    if v.as_object().is_some_and(serde_json::Map::is_empty) {
        return Ok(HashMap::new());
    }
    let list = v
        .get("achievementpercentages")
        .and_then(|p| p.get("achievements"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("achievementpercentages"))?;
    Ok(list.iter().filter_map(achievement_rate).collect())
}

/// One achievement of that reply; None when it has no usable percentage.
fn achievement_rate(v: &Value) -> Option<(String, f64)> {
    let name = v.get("name")?.as_str()?.trim();
    let percent = v.get("percent")?;
    let percent: f64 = match percent.as_str() {
        Some(text) => text.trim().parse().ok()?,
        None => percent.as_f64()?,
    };
    (0.0..=100.0)
        .contains(&percent)
        .then(|| (name.to_owned(), percent))
}

/// The feed with the announcements of a game's own developer; all others are what others wrote.
pub const OWN_FEED: &str = "steam_community_announcements";

/// The last second of the year 9999: a later date is not one.
const MAX_NEWS_DATE: i64 = 253_402_300_799;

/// One item of GetNewsForApp. Its texts are plain text, and the address is as Steam gave it: check
/// it before it is used (http::web_page_url).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItem {
    pub id: String,
    pub title: String,
    /// Unix seconds.
    pub date: i64,
    /// The feed's name for people.
    pub feed: String,
    /// From the game's own developer (OWN_FEED).
    pub own: bool,
    pub url: String,
}

/// Reply of GetNewsForApp, the newest first. Empty when there is none: Steam answers with an empty
/// list, or with `{}` for an app it does not know. Items without an id, a title, a date
/// or an address are left out.
pub fn parse_news(json: &str) -> Result<Vec<NewsItem>, FetchError> {
    let v = parse_json(json)?;
    if v.as_object().is_some_and(serde_json::Map::is_empty) {
        return Ok(Vec::new());
    }
    let list = v
        .get("appnews")
        .and_then(|n| n.get("newsitems"))
        .and_then(Value::as_array)
        .ok_or_else(|| missing("newsitems"))?;
    let mut items: Vec<NewsItem> = list.iter().filter_map(news_item).collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.date));
    Ok(items)
}

fn news_item(v: &Value) -> Option<NewsItem> {
    let text = |key: &str| {
        let text = plain_text(v.get(key)?.as_str()?);
        (!text.is_empty()).then_some(text)
    };
    let date = v.get("date")?.as_i64()?;
    if !(1..=MAX_NEWS_DATE).contains(&date) {
        return None;
    }
    let feedname = text("feedname").unwrap_or_default();
    Some(NewsItem {
        id: text("gid")?,
        title: text("title")?,
        date,
        own: feedname == OWN_FEED,
        feed: text("feedlabel").unwrap_or(feedname),
        url: v.get("url")?.as_str()?.to_owned(),
    })
}

/// When the game's own developer last announced something; other feeds do not count.
pub fn last_announcement(items: &[NewsItem]) -> Option<i64> {
    items.iter().filter(|i| i.own).map(|i| i.date).max()
}

/// Text that may have HTML character references in it, as plain text on one line. Tags are not
/// looked for: they are shown as they are, never as HTML.
fn plain_text(s: &str) -> String {
    let mut parts = s.split('&');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let decoded = part
            .split_once(';')
            .and_then(|(name, rest)| Some((character(name)?, rest)));
        match decoded {
            Some((c, rest)) => {
                out.push(c);
                out.push_str(rest);
            }
            None => {
                out.push('&');
                out.push_str(part);
            }
        }
    }
    let words = out.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// The character of an HTML reference, without its `&` and `;`.
fn character(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)
        }
    }
}

/// Reply of GetPlayerAchievements. A game without achievements is empty; None when Steam says the profile is not public.
/// The official docs do not describe the error content: "not public" was seen on a real account, "no achievements" is a community report.
/// Any reply not recognized is Err, counted as a failed fetch, and the old data is kept.
pub fn parse_player_achievements(json: &str) -> Result<Option<Vec<Achievement>>, FetchError> {
    let v = parse_json(json)?;
    let stats = v
        .get("playerstats")
        .and_then(Value::as_object)
        .ok_or_else(|| missing("playerstats"))?;
    if let Some(list) = stats.get("achievements").and_then(Value::as_array) {
        return Ok(Some(list.iter().map(player_achievement).collect()));
    }
    if stats.get("success").and_then(Value::as_bool) == Some(true) {
        return Ok(Some(Vec::new()));
    }
    match stats.get("error").and_then(Value::as_str) {
        Some("Requested app has no stats") => Ok(Some(Vec::new())),
        Some("Profile is not public") => Ok(None),
        Some(other) => Err(FetchError::Parse(BadReply::Unknown(other.to_string()))),
        None => Err(missing("achievements")),
    }
}

/// The achievements of one reply, with the texts of the replies in other languages: each has the
/// first name and description that `texts` has for it, and its own when there is none. None when
/// `state` has no list.
pub fn achievements_with_texts(state: &str, texts: &[&str]) -> Option<Vec<Achievement>> {
    let mut list = parse_player_achievements(state).ok()??;
    let texts: Vec<HashMap<String, Achievement>> = texts
        .iter()
        .filter_map(|json| {
            let list = parse_player_achievements(json).ok()??;
            Some(list.into_iter().map(|a| (a.api_name.clone(), a)).collect())
        })
        .collect();
    for a in &mut list {
        // Without a name in the reply, the name is the id.
        let text = texts
            .iter()
            .find_map(|t| t.get(&a.api_name).filter(|t| t.name != t.api_name));
        if let Some(t) = text {
            a.name.clone_from(&t.name);
            a.desc.clone_from(&t.desc);
            a.hidden = t.hidden;
        }
    }
    Some(list)
}

/// One achievement of GetPlayerAchievements.
fn player_achievement(v: &Value) -> Achievement {
    let text = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let unlocked = v.get("achieved").and_then(Value::as_u64) == Some(1);
    let desc = text("description").unwrap_or_default();
    let api_name = text("apiname").unwrap_or_default();
    Achievement {
        api_name: api_name.to_owned(),
        name: text("name").unwrap_or(api_name).to_owned(),
        desc: desc.to_owned(),
        // The reply does not say which are hidden; Steam usually gives no description for hidden achievements, and hiding too many beats spoilers.
        hidden: desc.is_empty(),
        unlocked,
        time: v
            .get("unlocktime")
            .and_then(Value::as_i64)
            .filter(|&t| unlocked && t > 0),
    }
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const GERMAN_MONTHS: [&str; 12] = [
    "januar",
    "februar",
    "märz",
    "april",
    "mai",
    "juni",
    "juli",
    "august",
    "september",
    "oktober",
    "november",
    "dezember",
];

/// English or German month name (full, or abbreviated to at least 3 letters) to 1..=12.
fn month_from_name(s: &str) -> Option<u32> {
    let s = s.to_lowercase();
    if s.chars().count() < 3 {
        return None;
    }
    let i = [MONTHS, GERMAN_MONTHS]
        .iter()
        .find_map(|names| names.iter().position(|m| m.starts_with(&s)))?;
    u32::try_from(i + 1).ok()
}

/// The date of a release in any language of the app: "2020 年 3 月 5 日", "2020年3月5日", // cjk-ok: date examples
/// "2020년 3월 5일", "5 Mar, 2020", "Mar 5, 2020" or "5. März 2020". Returns noon of that day in // cjk-ok: date examples
/// the time zone tz (Unix seconds). The year filter turns it back into a date in the local time
/// zone, and UTC midnight would be a day off west of UTC. Some time zones have no midnight on the
/// day daylight saving time starts, so noon is used.
pub fn parse_release_ts(s: &str, tz: &impl TimeZone) -> Option<i64> {
    let s = s.trim();
    let cleaned: String = s
        .chars()
        .map(|c| {
            if matches!(
                c,
                '年' | '月' | '日' | '년' | '월' | '일' | ',' | '.' // cjk-ok: date separators
            ) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let toks: Vec<&str> = cleaned.split_whitespace().collect();
    let num = |t: &str| t.parse::<u32>().ok();
    let (y, m, d) = match toks.as_slice() {
        [y, m, d] if s.contains(['年', '년']) => (num(y)?, num(m)?, num(d)?), // cjk-ok: year marks
        [d, m, y] if num(d).is_some() => (num(y)?, month_from_name(m)?, num(d)?),
        [m, d, y] => (num(y)?, month_from_name(m)?, num(d)?),
        _ => return None,
    };
    let noon = tz.with_ymd_and_hms(i32::try_from(y).ok()?, m, d, 12, 0, 0);
    Some(noon.earliest()?.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};
    use serde_json::json;

    macro_rules! fx {
        ($n:literal) => {
            include_str!(concat!("../../tests/fixtures/api/", $n))
        };
    }

    #[test]
    fn players_need_result_1() {
        let count = |json| parse_players(json).unwrap();
        assert_eq!(
            count(r#"{"response":{"player_count":53907,"result":1}}"#),
            Some(53_907)
        );
        assert_eq!(
            count(r#"{"response":{"player_count":0,"result":1}}"#),
            Some(0)
        );
        assert_eq!(
            count(r#"{"response":{"player_count":5000000000,"result":1}}"#),
            Some(u32::MAX)
        );
        assert_eq!(count(r#"{"response":{"result":42}}"#), None);
        assert_eq!(
            count(r#"{"response":{"player_count":7,"result":2}}"#),
            None,
            "a count with another result is not one"
        );
        for json in [
            "<html>",
            "{}",
            r#"{"response":{}}"#,
            r#"{"response":{"result":1}}"#,
        ] {
            assert!(
                matches!(parse_players(json), Err(FetchError::Parse(_))),
                "{json}"
            );
        }
    }

    #[test]
    fn appdetails_ok() {
        let a = parse_appdetails(620, fx!("appdetails_ok.json"))
            .unwrap()
            .unwrap();
        assert_eq!(a.name, "Portal 2");
        assert_eq!(a.kind, "game");
        assert_eq!(a.release_date.as_deref(), Some("2011 年 4 月 18 日")); // cjk-ok: tchinese store text from the fixture
        assert!(!a.coming_soon);
        assert_eq!(
            a.header_image.as_deref(),
            Some(
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/0123456789abcdef0123456789abcdef01234567/header_tchinese.jpg?t=1700000000"
            )
        );
    }

    #[test]
    fn appdetails_missing_or_empty_header_image_is_none() {
        let a = parse_appdetails(777, fx!("appdetails_nodate.json"))
            .unwrap()
            .unwrap();
        assert_eq!(a.header_image, None);
        let j = r#"{"5":{"success":true,"data":{"name":"X","header_image":""}}}"#;
        assert_eq!(parse_appdetails(5, j).unwrap().unwrap().header_image, None);
    }

    #[test]
    fn appdetails_unsuccessful_is_none() {
        assert_eq!(
            parse_appdetails(12345, fx!("appdetails_fail.json")).unwrap(),
            None
        );
    }

    #[test]
    fn appdetails_empty_date_is_none() {
        let a = parse_appdetails(777, fx!("appdetails_nodate.json"))
            .unwrap()
            .unwrap();
        assert_eq!(a.release_date, None);
        assert!(a.coming_soon);
    }

    #[test]
    fn appdetails_without_release_date_object() {
        let body = r#"{"5":{"success":true,"data":{"type":"game","name":"N"}}}"#;
        let a = parse_appdetails(5, body).unwrap().unwrap();
        assert_eq!(a.release_date, None);
        assert!(!a.coming_soon);
        assert_eq!(a.header_image, None);
    }

    #[test]
    fn appdetails_bad_json_is_err() {
        assert!(matches!(
            parse_appdetails(1, "{oops"),
            Err(FetchError::Parse(_))
        ));
        assert!(matches!(
            parse_appdetails(1, "{}"),
            Err(FetchError::Parse(_))
        ));
    }

    fn store_item(appid: u32) -> Option<StoreItem> {
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let (_, body) = items.into_iter().find(|(id, _)| *id == appid).unwrap();
        parse_store_item(&body).unwrap()
    }

    #[test]
    fn store_items_split_by_requested_id() {
        let ids: Vec<u32> = split_store_items(fx!("store_items_ok.json"))
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        // A game not found has appid 0, so the id from the request is used.
        assert_eq!(
            ids,
            [620, 323180, 5000001, 5000002, 5000003, 5000004, 12345]
        );
    }

    #[test]
    fn store_item_game() {
        let s = store_item(620).unwrap();
        assert_eq!(s.name, "Portal 2");
        assert_eq!(s.kind, "game");
        assert_eq!(s.release_ts, Some(1_303_186_800));
        assert_eq!(s.release_note, None);
        assert_eq!(
            s.header_image.as_deref(),
            Some(
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/0123456789abcdef0123456789abcdef01234567/header_tchinese.jpg?t=1700000000"
            )
        );
        // 96% × 1290 = 1238.4, rounded.
        assert_eq!(
            s.review,
            Some(Review {
                desc: "壓倒性好評".into(), // cjk-ok: tchinese store text from the fixture
                percent: 96,
                positive: 1238,
                total: 1290
            })
        );
    }

    #[test]
    fn store_item_soundtrack_without_reviews_or_assets() {
        let s = store_item(323180).unwrap();
        assert_eq!(s.kind, "music");
        assert_eq!(s.review, None, "0 reviews count as no data");
        assert_eq!(s.header_image, None);
    }

    #[test]
    fn store_item_coming_soon_quarter_has_no_sort_date() {
        let s = store_item(5000001).unwrap();
        assert_eq!(
            s.release_ts, None,
            "a planned date of only a quarter is not used for sorting"
        );
        assert_eq!(s.release_note.as_deref(), Some("2028 年第 1 季")); // cjk-ok: tchinese store text from the fixture
        assert_eq!(s.review, None, "no reviews block");
    }

    /// Steam gives no text of its own for most planned months, quarters and years.
    #[test]
    fn a_planned_month_quarter_or_year_is_worded_in_the_language_of_the_app() {
        for (lang, month, quarter, year) in [
            (Lang::En, "September 2027", "Q1 2027", "2027"),
            (Lang::ZhTw, "2027 年 9 月", "2027 年第 1 季", "2027 年"), // cjk-ok: zh-TW wording
            (Lang::Ja, "2027年9月", "2027年第1四半期", "2027年"),      // cjk-ok: ja wording
            (Lang::De, "September 2027", "1. Quartal 2027", "2027"),
            (Lang::Ko, "2027년 9월", "2027년 1분기", "2027년"), // cjk-ok: ko wording
        ] {
            with_lang(lang, || {
                for (appid, want) in [(5000002, month), (5000003, quarter), (5000004, year)] {
                    let s = store_item(appid).unwrap();
                    assert_eq!(s.release_note.as_deref(), Some(want), "{lang:?}");
                    assert_eq!(s.release_ts, None, "not used for sorting");
                }
            });
        }
    }

    /// The day counts as it is in UTC, wherever the user is: at either end of a period one of the
    /// two seconds is in another one everywhere else.
    #[test]
    fn a_planned_date_is_the_same_in_every_time_zone() {
        let note = |ts: i64, display: &str| {
            let body = format!(
                r#"{{"id":7,"success":1,"release":{{"steam_release_date":{ts},"is_coming_soon":true,"coming_soon_display":"{display}"}}}}"#
            );
            parse_store_item(&body).unwrap().unwrap().release_note
        };
        for (ts, month, quarter, year) in [
            (1_806_537_599, "March 2027", "Q1 2027", "2027"),
            (1_806_537_600, "April 2027", "Q2 2027", "2027"),
            (1_830_297_599, "December 2027", "Q4 2027", "2027"),
            (1_830_297_600, "January 2028", "Q1 2028", "2028"),
        ] {
            assert_eq!(note(ts, "date_month").as_deref(), Some(month));
            assert_eq!(note(ts, "date_quarter").as_deref(), Some(quarter));
            assert_eq!(note(ts, "date_year").as_deref(), Some(year));
        }
        for (ts, display) in [
            (0, "date_year"),
            (-1, "date_year"),
            (i64::MAX, "date_year"),
            (1_806_537_600, "text_comingsoon"),
            (1_806_537_600, "date_full"),
        ] {
            assert_eq!(note(ts, display), None, "{ts} {display}");
        }
    }

    /// The names of all months, in every language.
    #[test]
    fn every_month_has_a_name() {
        for lang in Lang::ALL {
            with_lang(lang, || {
                let names = t!("release.months");
                let names: Vec<&str> = names.split('|').collect();
                assert_eq!(names.len(), 12, "{lang:?}");
                for (i, name) in names.into_iter().enumerate() {
                    let numbered = name.starts_with(&(i + 1).to_string());
                    let want = u32::try_from(i + 1).ok();
                    assert!(numbered || month_from_name(name) == want, "{name}");
                }
            });
        }
    }

    #[test]
    fn store_item_not_found_is_none() {
        assert_eq!(store_item(12345), None);
    }

    /// Only 8, 9 and 15 are definite misses; other codes (such as 2 failure, 16 timeout, 84 rate limit) are temporary errors.
    #[test]
    fn only_explicit_codes_mean_not_found() {
        for code in [8, 9, 15] {
            let body = format!(r#"{{"id":7,"success":{code}}}"#);
            assert_eq!(parse_store_item(&body).unwrap(), None, "{code}");
            assert_eq!(parse_price(&body, Region::Tw).unwrap(), None, "{code}");
        }
        for body in [
            r#"{"id":7,"success":2}"#,
            r#"{"id":7,"success":16}"#,
            r#"{"id":7,"success":84}"#,
            r#"{"id":7}"#,
        ] {
            assert!(parse_store_item(body).is_err(), "{body}");
            assert!(parse_price(body, Region::Tw).is_err(), "{body}");
        }
    }

    #[test]
    fn store_item_tolerates_missing_fields() {
        let s = parse_store_item(r#"{"id":7,"success":1}"#)
            .unwrap()
            .unwrap();
        assert_eq!(s.name, "");
        assert_eq!(s.kind, "game", "protobuf leaves out the default value 0");
        assert_eq!((s.release_ts, s.header_image, s.review), (None, None, None));
        let s = parse_store_item(r#"{"id":7,"success":1,"type":99}"#)
            .unwrap()
            .unwrap();
        assert_eq!(s.kind, "other");
    }

    #[test]
    fn store_items_bad_responses_are_errors() {
        assert!(matches!(
            split_store_items("{oops"),
            Err(FetchError::Parse(_))
        ));
        assert!(matches!(split_store_items("{}"), Err(FetchError::Parse(_))));
        assert!(matches!(parse_store_item("[]"), Err(FetchError::Parse(_))));
        assert_eq!(
            split_store_items(r#"{"response":{"store_items":[]}}"#).unwrap(),
            []
        );
    }

    #[test]
    fn reviews_ok() {
        let r = parse_reviews(fx!("reviews_ok.json")).unwrap().unwrap();
        assert_eq!(r.desc, "壓倒性好評"); // cjk-ok: tchinese store text from the fixture
        assert_eq!((r.positive, r.total), (1234, 1290));
    }

    #[test]
    fn reviews_zero_total_is_none() {
        assert_eq!(parse_reviews(fx!("reviews_none.json")).unwrap(), None);
        assert!(parse_reviews("nope").is_err());
    }

    #[test]
    fn reviews_without_query_summary_is_none() {
        // Steam's answer for an app it has no review data for.
        assert_eq!(parse_reviews(r#"{"response":{}}"#).unwrap(), None);
    }

    #[test]
    fn reviews_without_response_is_err() {
        assert!(matches!(parse_reviews("{}"), Err(FetchError::Parse(_))));
        assert!(matches!(
            parse_reviews(r#"{"result":{"query_summary":{"total_reviews":5}}}"#),
            Err(FetchError::Parse(_))
        ));
    }

    #[test]
    fn reviews_without_total_is_none() {
        let j = r#"{"response":{"query_summary":{"review_score_desc":"x","total_positive":3}}}"#;
        assert_eq!(parse_reviews(j).unwrap(), None);
    }

    #[test]
    fn tag_list_ok() {
        let j = r#"{"response":{"version_hash":"1","tags":[{"tagid":19,"name":"Action"},{"tagid":492,"name":" Indie "},{"tagid":7,"name":""},{"name":"No ID"}]}}"#;
        assert_eq!(
            parse_tag_list(j).unwrap(),
            [(19, "Action".to_string()), (492, "Indie".to_string())]
        );
        assert!(parse_tag_list("{}").is_err());
        assert!(parse_tag_list("nope").is_err());
    }

    #[test]
    fn store_item_tag_ids_keep_weight_order() {
        assert_eq!(store_item(620).unwrap().tag_ids, [1664, 3839, 19]);
        assert!(store_item(323180).unwrap().tag_ids.is_empty());
    }

    #[test]
    fn owned_games_ok() {
        let g = parse_owned_games(fx!("owned_ok.json")).unwrap().unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(
            g[0],
            OwnedGame {
                appid: 10,
                name: "X".into(),
                playtime_min: 120,
                last_played: Some(1_700_000_000)
            }
        );
        assert_eq!(g[1].name, "");
        assert_eq!(g[1].last_played, None);
    }

    #[test]
    fn dlc_lists_are_read_strictly() {
        let list = |entry: &str| format!(r#"{{"response":{{"dlc_lists":[{entry}]}}}}"#);
        let parsed = |entry: &str| parse_dlc(10, &list(entry));
        let other = r#"{"parent_appid":9,"dlc_appids":[1]}"#;
        let ours = r#"{"parent_appid":10,"dlc_appids":[12,11]}"#;
        assert_eq!(parsed(&format!("{other},{ours}")).unwrap(), [12, 11]);
        assert_eq!(parsed(r#"{"parent_appid":10}"#).unwrap(), [0_u32; 0]);
        for bad in [
            other,
            "",
            r#"{"parent_appid":10,"dlc_appids":7}"#,
            r#"{"parent_appid":10,"dlc_appids":null}"#,
            r#"{"parent_appid":10,"dlc_appids":[11,"12"]}"#,
            r#"{"parent_appid":10,"dlc_appids":[0]}"#,
            r#"{"parent_appid":10,"dlc_appids":[4294967296]}"#,
        ] {
            assert!(parsed(bad).is_err(), "{bad}");
        }
        for bad in [
            "",
            "{}",
            r#"{"response":{}}"#,
            r#"{"response":{"dlc_lists":{}}}"#,
        ] {
            assert!(parse_dlc(10, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn appdetails_lists_the_dlc_of_its_game() {
        let body = r#"{"10":{"success":true,"data":{"name":"A","dlc":[12,0,"x",11]}}}"#;
        assert_eq!(parse_appdetails_dlc(10, body), [12, 11]);
        assert_eq!(parse_appdetails_dlc(11, body), [0_u32; 0]);
        for none in [
            "",
            r#"{"10":{"success":false}}"#,
            r#"{"10":{"data":{"dlc":1}}}"#,
        ] {
            assert_eq!(parse_appdetails_dlc(10, none), [0_u32; 0], "{none}");
        }
    }

    #[test]
    fn news_is_the_newest_first_and_only_the_developers_counts_as_an_update() {
        let reply = r#"{"appnews":{"appid":10,"count":9,"newsitems":[
            {"gid":"1","title":"Patch 1","url":"https://news.example/1","feedlabel":"Community Announcements","feedname":"steam_community_announcements","date":100,"contents":"x"},
            {"gid":"2","title":"A review","url":"http://news.example/2","feedlabel":"Some Magazine","feedname":"magazine","date":300},
            {"gid":"3","title":"Patch 2","url":"https://news.example/3","feedname":"steam_community_announcements","date":200},
            {"gid":"4","title":"No date","url":"https://news.example/4","feedname":"steam_community_announcements"},
            {"gid":"5","title":"Date 0","url":"https://news.example/5","feedname":"steam_community_announcements","date":0},
            {"gid":"6","title":"Too late","url":"https://news.example/6","feedname":"steam_community_announcements","date":253402300800},
            {"gid":"7","title":" &nbsp; ","url":"https://news.example/7","date":400},
            {"gid":7,"title":"Id is no text","url":"https://news.example/8","date":400},
            {"gid":"9","title":"No address","date":400}]}}"#;
        let item = |id: &str, title: &str, date, feed: &str, own, url: &str| NewsItem {
            id: id.into(),
            title: title.into(),
            date,
            feed: feed.into(),
            own,
            url: url.into(),
        };
        let news = parse_news(reply).unwrap();
        assert_eq!(
            news,
            [
                item(
                    "2",
                    "A review",
                    300,
                    "Some Magazine",
                    false,
                    "http://news.example/2"
                ),
                item(
                    "3",
                    "Patch 2",
                    200,
                    OWN_FEED,
                    true,
                    "https://news.example/3"
                ),
                item(
                    "1",
                    "Patch 1",
                    100,
                    "Community Announcements",
                    true,
                    "https://news.example/1"
                ),
            ]
        );
        assert_eq!(last_announcement(&news), Some(200), "not the magazine's");
        assert_eq!(last_announcement(&news[..1]), None);
        let last =
            r#"{"appnews":{"newsitems":[{"gid":"1","title":"T","url":"","date":253402300799}]}}"#;
        assert_eq!(parse_news(last).unwrap()[0].date, MAX_NEWS_DATE);
        for none in ["{}", r#"{"appnews":{"appid":10,"newsitems":[],"count":0}}"#] {
            assert_eq!(parse_news(none), Ok(vec![]), "{none}");
        }
        for json in ["<html>", "[]", "null", r#"{"appnews":{"appid":10}}"#] {
            assert!(
                matches!(parse_news(json), Err(FetchError::Parse(_))),
                "{json}"
            );
        }
    }

    #[test]
    fn news_titles_become_plain_text() {
        for (title, text) in [
            ("Update 1.2", "Update 1.2"),
            (
                "Tom &amp; Ann&#39;s &quot;Day&quot; &lt;3",
                "Tom & Ann's \"Day\" <3",
            ),
            ("&#x41;&#X42;&#67;&apos;&gt;", "ABC'>"),
            ("&amp;lt;b&amp;gt;", "&lt;b&gt;"),
            ("<b>Bold</b>", "<b>Bold</b>"),
            ("R&D; Q&A & more", "R&D; Q&A & more"),
            ("&#xD800; &#x110000; &#; &;", "&#xD800; &#x110000; &#; &;"),
            (" a\r\n\tb&#7;&nbsp;c\u{85}d ", "a b c d"),
            ("&", "&"),
            ("", ""),
        ] {
            assert_eq!(plain_text(title), text, "{title}");
        }
    }

    #[test]
    fn achievement_rates_are_numbers_or_strings() {
        let rates = |json| parse_achievement_rates(json).unwrap();
        let reply = r#"{"achievementpercentages":{"achievements":[
            {"name":"A","percent":"62.4"},
            {"name":" B ","percent":4.900000095367432},
            {"name":"C","percent":0},
            {"name":"D","percent":" 100.0 "},
            {"name":"E","percent":"100.1"},
            {"name":"F","percent":-1},
            {"name":"G","percent":"NaN"},
            {"name":"H","percent":""},
            {"name":"I","percent":null},
            {"name":"J"},
            {"percent":"5.0"}]}}"#;
        let want = [
            ("A", 62.4),
            ("B", 4.900_000_095_367_432),
            ("C", 0.0),
            ("D", 100.0),
        ];
        assert_eq!(
            rates(reply),
            want.map(|(name, rate)| (name.to_owned(), rate)).into()
        );
        for none in ["{}", r#"{"achievementpercentages":{"achievements":[]}}"#] {
            assert_eq!(rates(none), HashMap::new(), "{none}");
        }
        for json in ["<html>", "[]", "null", r#"{"achievementpercentages":{}}"#] {
            assert!(
                matches!(parse_achievement_rates(json), Err(FetchError::Parse(_))),
                "{json}"
            );
        }
    }

    #[test]
    fn player_achievements_list() {
        let list = parse_player_achievements(
            r#"{"playerstats":{"steamID":"1","gameName":"X","success":true,"achievements":[
                {"apiname":"A","achieved":1,"unlocktime":1700000000,"name":" First step ","description":"Start the game"},
                {"apiname":"B","achieved":0,"unlocktime":0,"name":"Secret","description":""},
                {"apiname":"C","achieved":1,"unlocktime":0}]}}"#,
        )
        .unwrap()
        .unwrap();
        let ach = |api_name: &str, name: &str, desc: &str, hidden, unlocked, time| Achievement {
            api_name: api_name.into(),
            name: name.into(),
            desc: desc.into(),
            hidden,
            unlocked,
            time,
        };
        assert_eq!(
            list,
            [
                ach(
                    "A",
                    "First step",
                    "Start the game",
                    false,
                    true,
                    Some(1_700_000_000)
                ),
                ach("B", "Secret", "", true, false, None),
                ach("C", "C", "", true, true, None),
            ]
        );
    }

    #[test]
    fn player_achievements_errors() {
        let parse = parse_player_achievements;
        let error = |e: &str| format!(r#"{{"playerstats":{{"error":"{e}","success":false}}}}"#);
        let empty = |r: Result<Option<Vec<_>>, _>| r.unwrap().unwrap().is_empty();
        assert!(empty(parse(&error("Requested app has no stats"))));
        assert!(empty(parse(r#"{"playerstats":{"success":true}}"#)));
        assert_eq!(parse(&error("Profile is not public")).unwrap(), None);
        for unknown in [
            error("Something else"),
            r#"{"playerstats":{}}"#.into(),
            "{}".into(),
            "<html>Forbidden</html>".into(),
        ] {
            assert!(parse(&unknown).is_err(), "{unknown}");
        }
    }

    /// The SteamID64 of an invented account.
    fn steamid(accountid: u32) -> String {
        (STEAMID64_BASE + u64::from(accountid)).to_string()
    }

    #[test]
    fn friend_lists_are_account_ids() {
        let list = |ids: &[u32]| {
            let friends: Vec<Value> = (ids.iter())
                .map(|id| json!({"steamid": steamid(*id), "relationship": "friend", "friend_since": 1}))
                .collect();
            json!({"friendslist": {"friends": friends}}).to_string()
        };
        assert_eq!(
            parse_friend_list(&list(&[222, 111, 222])).unwrap(),
            [222, 111],
            "each once"
        );
        assert_eq!(parse_friend_list(&list(&[])).unwrap(), [0u32; 0]);
        assert_eq!(
            parse_friend_list(r#"{"friendslist":{}}"#).unwrap(),
            [0u32; 0]
        );
        let many: Vec<u32> = (1..=u32::try_from(MAX_FRIENDS).unwrap() + 5).collect();
        assert_eq!(parse_friend_list(&list(&many)).unwrap().len(), MAX_FRIENDS);
    }

    /// A reply that is not understood is an error, not a list without friends; one entry that is
    /// not an account is left out.
    #[test]
    fn a_strange_friend_list_is_an_error() {
        for bad in [
            "",
            "<html>",
            "{}",
            r#"{"friendslist":[]}"#,
            r#"{"friendslist":{"friends":{}}}"#,
            r#"{"friendslist":{"other":1}}"#,
            r#"{"friendslist":{"friends":[{"steamid":"12"},{"steamid":"x"},{}]}}"#,
        ] {
            assert!(parse_friend_list(bad).is_err(), "{bad}");
        }
        let mixed = json!({"friendslist": {"friends": [
            {"steamid": "12"}, {"steamid": steamid(111)}, {"steamid": u64::MAX.to_string()}]}});
        assert_eq!(parse_friend_list(&mixed.to_string()).unwrap(), [111]);
    }

    #[test]
    fn player_names_are_plain_short_text() {
        let long = "x".repeat(500);
        let players: Vec<Value> = [
            (111, "Ada"),
            (112, "  Bo\n\tb\u{0}\u{1b}[31m  "),
            (
                113,
                "\u{202e}live\u{202c} \u{2066}x\u{2069}\u{200f}\u{200e}\u{61c}",
            ),
            (114, "\u{202e}\u{7}"),
            (115, long.as_str()),
        ]
        .into_iter()
        .map(|(id, name)| json!({"steamid": steamid(id), "personaname": name, "realname": "R"}))
        .collect();
        let body = json!({"response": {"players": players}}).to_string();
        let names = parse_player_names(&body).unwrap();
        assert_eq!(names[&111], "Ada");
        assert_eq!(names[&112], "Bo b [31m");
        assert_eq!(names[&113], "live x");
        assert_eq!(names[&114], "", "nothing is left of it");
        assert_eq!(names[&115].chars().count(), MAX_NAME_CHARS);
        assert!(
            parse_player_names(r#"{"response":{"players":[]}}"#)
                .unwrap()
                .is_empty()
        );
        for bad in ["", "{}", r#"{"response":{}}"#] {
            assert!(parse_player_names(bad).is_err(), "{bad}");
        }
    }

    /// Such a name would be an empty line in the menu.
    #[test]
    fn a_name_that_shows_nothing_is_no_name() {
        let hidden = "\u{200b}".repeat(MAX_NAME_CHARS) + "x";
        for (name, want) in [
            ("\u{3164}", ""),
            ("\u{200b}", ""),
            ("\u{2800}", ""),
            ("\u{ad} \u{34f}\u{115f}\u{1160}", ""),
            (
                "\u{17b4}\u{17b5}\u{180b}\u{180f}\u{200f}\u{2060}\u{206f}",
                "",
            ),
            ("\u{fe00}\u{fe0f}\u{feff}\u{ffa0}\u{fff0}\u{fffb}", ""),
            ("\u{1bca0}\u{1bca3}\u{1d173}\u{1d17a}\u{e0000}\u{e0fff}", ""),
            (hidden.as_str(), ""),
            ("a\u{200d}b", "a\u{200d}b"),
            ("\u{2801}", "\u{2801}"),
        ] {
            assert_eq!(person_name(name), want, "{name:?}");
        }
    }

    /// The cache holds an account ID and a name, and the names are cleaned when read too.
    #[test]
    fn kept_friends_are_read_back() {
        let friends = [(111, "Ada"), (222, "")].map(|(id, name)| Friend {
            id,
            name: name.into(),
        });
        let kept = friends_to_keep(&friends);
        assert_eq!(
            serde_json::from_str::<Value>(&kept).unwrap(),
            json!([{"id": 111, "name": "Ada"}, {"id": 222, "name": ""}])
        );
        assert_eq!(kept_friends(&kept).unwrap(), friends);
        let edited = json!([{"id": 5, "name": "a\u{202e}b"}, {"name": "no id"}]).to_string();
        assert_eq!(
            kept_friends(&edited).unwrap(),
            [Friend {
                id: 5,
                name: "ab".into()
            }]
        );
        assert!(kept_friends("{}").is_err());
    }

    #[test]
    fn owned_games_private_profile_is_none() {
        assert_eq!(parse_owned_games(fx!("owned_private.json")).unwrap(), None);
        assert!(parse_owned_games("nope").is_err());
    }

    /// No list means "owns no games" only when the count says so.
    #[test]
    fn owned_games_without_a_list_are_an_error_unless_the_count_is_0() {
        let none = parse_owned_games(r#"{"response":{"game_count":0}}"#).unwrap();
        assert_eq!(none, Some(Vec::new()));
        for body in [
            r#"{"response":{"game_count":3}}"#,
            r#"{"response":{"game_count":3,"games":{}}}"#,
            r#"{"response":{"game_count":0,"games":{}}}"#,
            r#"{"response":{"error":"x"}}"#,
            r#"{"response":{"game_count":1,"games":[]}}"#,
            r#"{"response":{"game_count":0,"games":[{"id":1}]}}"#,
        ] {
            assert!(parse_owned_games(body).is_err(), "{body}");
        }
        let empty = parse_owned_games(r#"{"response":{"game_count":0,"games":[]}}"#).unwrap();
        assert_eq!(empty, Some(Vec::new()));
        // Single entries without an appid are skipped.
        let body = r#"{"response":{"game_count":2,"games":[{"id":1},{"appid":5}]}}"#;
        let games = parse_owned_games(body).unwrap().unwrap();
        assert_eq!(games.iter().map(|g| g.appid).collect::<Vec<_>>(), [5]);
    }

    fn price_of(appid: u32) -> Option<Price> {
        let items = split_store_items(fx!("price_items_ok.json")).unwrap();
        let (_, body) = items.into_iter().find(|(id, _)| *id == appid).unwrap();
        parse_price(&body, Region::Tw).unwrap()
    }

    #[test]
    fn price_on_sale_has_original_and_discount() {
        let p = price_of(400).unwrap();
        assert_eq!(
            p,
            Price {
                region: Region::Tw,
                original_cents: 26_800,
                final_cents: 8_000,
                discount_pct: 70,
                updated: None,
            }
        );
        assert!(p.on_sale());
    }

    #[test]
    fn price_keeps_the_region_it_was_asked_in() {
        let body = r#"{"success":1,"best_purchase_option":{"final_price_in_cents":"159900"}}"#;
        let free = r#"{"success":1,"is_free":true}"#;
        for region in Region::ALL {
            assert_eq!(parse_price(body, region).unwrap().unwrap().region, region);
            assert_eq!(parse_price(free, region).unwrap().unwrap().region, region);
        }
    }

    #[test]
    fn price_without_sale_uses_final_as_original() {
        let p = price_of(620).unwrap();
        assert_eq!(
            (p.original_cents, p.final_cents, p.discount_pct),
            (26_800, 26_800, 0)
        );
        assert!(!p.on_sale());
    }

    #[test]
    fn free_game_price_is_zero_not_missing() {
        let p = price_of(570).unwrap();
        assert_eq!((p.original_cents, p.final_cents, p.discount_pct), (0, 0, 0));
    }

    #[test]
    fn unpurchasable_or_unknown_has_no_price() {
        assert_eq!(price_of(999), None, "not purchasable yet");
        assert_eq!(price_of(12345), None, "not found");
        assert!(parse_price("[]", Region::Tw).is_err());
        assert!(parse_price("{oops", Region::Tw).is_err());
        // Amount not understood: counts as no price, not as 0.
        let bad = r#"{"success":1,"best_purchase_option":{"final_price_in_cents":"abc"}}"#;
        assert_eq!(parse_price(bad, Region::Tw).unwrap(), None);
        // A discount over 100 is clamped to 100.
        let odd = r#"{"success":1,"best_purchase_option":{"final_price_in_cents":"0","original_price_in_cents":"100","discount_pct":250}}"#;
        assert_eq!(
            parse_price(odd, Region::Tw).unwrap().unwrap().discount_pct,
            100
        );
    }

    #[test]
    fn wishlist_items() {
        let w = parse_wishlist(fx!("wishlist_ok.json")).unwrap().unwrap();
        assert_eq!(
            w,
            [
                WishlistItem {
                    appid: 400,
                    priority: Some(0),
                    date_added: Some(1_700_000_000),
                },
                WishlistItem {
                    appid: 620,
                    priority: Some(1),
                    date_added: Some(1_700_100_000),
                },
                WishlistItem {
                    appid: 70,
                    priority: None,
                    date_added: None,
                },
            ]
        );
    }

    #[test]
    fn wishlist_empty_or_private_is_none() {
        assert_eq!(parse_wishlist(fx!("wishlist_empty.json")).unwrap(), None);
        assert_eq!(
            parse_wishlist(r#"{"response":{"items":[]}}"#).unwrap(),
            None,
            "an empty array is empty too"
        );
    }

    #[test]
    fn wishlist_bad_response_is_error() {
        assert!(parse_wishlist("{oops").is_err());
        assert!(parse_wishlist("{}").is_err(), "no response");
        assert!(parse_wishlist(r#"{"response":{"items":{}}}"#).is_err());
        assert!(parse_wishlist(r#"{"response":{"items":[{"id":1}]}}"#).is_err());
        // Items without an appid are skipped.
        let w = parse_wishlist(r#"{"response":{"items":[{"priority":1},{"appid":5}]}}"#)
            .unwrap()
            .unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].appid, 5);
    }

    /// Back in the same time zone, the date (and so the year) is the same as the text shown.
    #[test]
    fn release_ts_keeps_the_shown_date_in_every_time_zone() {
        for hours in -12..=14 {
            let tz = chrono::FixedOffset::east_opt(hours * 3_600).unwrap();
            for (text, want) in [
                ("2020 年 1 月 1 日", "2020-01-01"), // cjk-ok: Chinese, Japanese or Korean date
                ("2020 年 12 月 31 日", "2020-12-31"), // cjk-ok: Chinese, Japanese or Korean date
            ] {
                let ts = parse_release_ts(text, &tz).unwrap();
                let date = tz.timestamp_opt(ts, 0).unwrap().date_naive();
                assert_eq!(date.to_string(), want, "UTC{hours:+}");
            }
        }
    }

    #[test]
    fn release_ts_formats() {
        let parse_release_ts = |s| super::parse_release_ts(s, &chrono::Utc);
        // 2020-03-05 12:00 UTC
        let want = Some(1_583_409_600);
        assert_eq!(parse_release_ts("2020 年 3 月 5 日"), want); // cjk-ok: Chinese, Japanese or Korean date
        assert_eq!(parse_release_ts("2020年3月5日"), want); // cjk-ok: Chinese, Japanese or Korean date
        assert_eq!(parse_release_ts("5 Mar, 2020"), want);
        assert_eq!(parse_release_ts("Mar 5, 2020"), want);
        assert_eq!(parse_release_ts("March 5, 2020"), want);
        assert_eq!(parse_release_ts("2020년 3월 5일"), want); // cjk-ok: Chinese, Japanese or Korean date
        assert_eq!(parse_release_ts("2020년3월5일"), want); // cjk-ok: Chinese, Japanese or Korean date
        assert_eq!(parse_release_ts("5. März 2020"), want);
        assert_eq!(parse_release_ts("5. Mär. 2020"), want);
        assert_eq!(parse_release_ts("5 ma 2020"), None, "März or Mai");
        assert_eq!(
            parse_release_ts("5 mä 2020"),
            None,
            "two letters, three bytes"
        );
        assert_eq!(parse_release_ts("1 Jan, 1970"), Some(43_200));
        assert_eq!(parse_release_ts("Coming soon"), None);
        assert_eq!(parse_release_ts(""), None);
        assert_eq!(parse_release_ts("Q4 2020"), None);
        assert_eq!(parse_release_ts("31 Feb, 2020"), None);
    }

    #[test]
    fn errors_in_both_languages() {
        let parse = FetchError::Parse;
        let cases = [
            (FetchError::Http(500), "HTTP error: 500", "HTTP 錯誤：500"), // cjk-ok: zh-TW wording
            (
                FetchError::RateLimited,
                "Too many requests (429)",
                "請求過於頻繁（429）", // cjk-ok: zh-TW wording
            ),
            (
                FetchError::Network("x".into()),
                "Network error: x",
                "網路錯誤：x", // cjk-ok: zh-TW wording
            ),
            (
                parse(BadReply::NotJson("x".into())),
                "Could not understand the reply: x",
                "解析失敗：x", // cjk-ok: zh-TW wording
            ),
            (
                parse(BadReply::Missing("response")),
                "Could not understand the reply: missing field: response",
                "解析失敗：缺少欄位：response", // cjk-ok: zh-TW wording
            ),
            (
                parse(BadReply::Success(2)),
                "Could not understand the reply: success is 2",
                "解析失敗：success 是 2", // cjk-ok: zh-TW wording
            ),
            (
                parse(BadReply::Unknown("x".into())),
                "Could not understand the reply: unknown reply: x",
                "解析失敗：不認得的回應：x", // cjk-ok: zh-TW wording
            ),
            (
                parse(BadReply::NotAnImage),
                "Could not understand the reply: the downloaded file is not an image",
                "解析失敗：縮圖的內容不是圖片", // cjk-ok: zh-TW wording
            ),
        ];
        for (error, en, zh) in cases {
            assert_eq!(error.to_string(), en);
            with_lang(Lang::ZhTw, || assert_eq!(error.to_string(), zh));
        }
    }

    /// As the store writes them: English, Traditional Chinese, Japanese, German, Korean.
    #[test]
    fn one_day_is_the_same_in_every_language() {
        for (month, texts) in [
            (
                4,
                [
                    "18 Apr, 2011",
                    "2011 年 4 月 18 日", // cjk-ok: Chinese, Japanese or Korean date
                    "2011年4月18日",      // cjk-ok: Chinese, Japanese or Korean date
                    "18. Apr. 2011",
                    "2011년 4월 18일", // cjk-ok: Chinese, Japanese or Korean date
                ],
            ),
            (
                10,
                [
                    "18 Oct, 2011",
                    "2011 年 10 月 18 日", // cjk-ok: Chinese, Japanese or Korean date
                    "2011年10月18日",      // cjk-ok: Chinese, Japanese or Korean date
                    "18. Okt. 2011",
                    "2011년 10월 18일", // cjk-ok: Chinese, Japanese or Korean date
                ],
            ),
        ] {
            let want = chrono::Utc
                .with_ymd_and_hms(2011, month, 18, 12, 0, 0)
                .unwrap()
                .timestamp();
            for text in texts {
                assert_eq!(parse_release_ts(text, &chrono::Utc), Some(want), "{text}");
            }
        }
    }

    #[test]
    fn german_months() {
        let months = [
            "Jan", "Feb", "März", "Apr", "Mai", "Juni", "Juli", "Aug", "Sep", "Okt", "Nov", "Dez",
        ];
        assert_eq!(
            months.map(month_from_name),
            std::array::from_fn(|i| Some(i as u32 + 1))
        );
    }

    #[test]
    fn achievement_texts_come_from_the_first_reply_that_has_them() {
        let reply = |items: &str| {
            format!(r#"{{"playerstats":{{"success":true,"achievements":[{items}]}}}}"#)
        };
        let newest = reply(
            r#"{"apiname":"A","achieved":1,"unlocktime":5,"name":"eins","description":"d"},
               {"apiname":"B","achieved":0,"name":"zwei","description":"d"},
               {"apiname":"C","achieved":1,"name":"drei","description":""}"#,
        );
        let wanted = reply(
            r#"{"apiname":"B","achieved":1,"name":"two","description":""},
               {"apiname":"A","achieved":0,"name":"one","description":"text"},
               {"apiname":"C","achieved":0}"#,
        );
        let texts = [wanted.as_str(), "broken", newest.as_str()];
        let got: Vec<_> = achievements_with_texts(&newest, &texts)
            .unwrap()
            .into_iter()
            .map(|a| (a.name, a.desc, a.hidden, a.unlocked, a.time))
            .collect();
        let want = |name: &str, desc: &str, hidden, unlocked, time| {
            (name.to_owned(), desc.to_owned(), hidden, unlocked, time)
        };
        assert_eq!(
            got,
            [
                want("one", "text", false, true, Some(5)),
                want("two", "", true, false, None),
                want("drei", "", true, true, None),
            ],
            "what is unlocked is as in the newest"
        );
        assert_eq!(achievements_with_texts("broken", &texts), None);
        let private = r#"{"playerstats":{"error":"Profile is not public","success":false}}"#;
        assert_eq!(achievements_with_texts(private, &texts), None);
    }
}
