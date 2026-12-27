//! URLs, cache checks and reply validation of each source.

use super::now_secs;
use super::report::FetchKind;
use crate::cache::{Cache, Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http;
use crate::fetch::parse::{
    has_review_data, kept_friends, parse_achievement_rates, parse_appdetails, parse_dlc,
    parse_news, parse_owned_games, parse_player_achievements, parse_players, parse_reviews,
    parse_store_item, parse_tag_list, parse_wishlist,
};
use crate::i18n::Lang;
use crate::region::Region;
use crate::steam::appinfo::LANGUAGES;
use crate::thumbs::{CoverFrom, Picture};

/// What to do with a single source in this round.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Fresh or failed recently: no fetch.
    Skip,
    /// Needs a fetch, but the host is paused after a 429: keep Missing/Stale and try again later.
    Defer,
    Fetch,
}

pub(super) fn source_step(cached: &Cached, host_paused: bool) -> Step {
    match cached {
        Cached::Fresh(_) | Cached::FailedRecently => Step::Skip,
        Cached::Stale(_) | Cached::Missing if host_paused => Step::Defer,
        Cached::Stale(_) | Cached::Missing => Step::Fetch,
    }
}

/// The kind that names this source in errors, and limits how often they are reported.
pub(super) fn source_kind(src: Source) -> FetchKind {
    match src {
        Source::StoreItems(_)
        | Source::RegionItems(..)
        | Source::AppDetails(_)
        | Source::DlcNames(_) => FetchKind::StoreData,
        Source::Reviews(_) => FetchKind::Reviews,
        Source::TagList(_) => FetchKind::TagList,
        Source::Price(_) => FetchKind::Price,
        Source::Players => FetchKind::Players,
        Source::Wishlist => FetchKind::Wishlist,
        Source::Achievements(..) | Source::AchievementsPrivate(_) => FetchKind::Achievements,
        Source::AchievementRates => FetchKind::AchievementRates,
        Source::News => FetchKind::News,
        Source::Dlc => FetchKind::Dlc,
        // Never queued per game; the same request as a friend's library.
        Source::Owned(_) | Source::Friends(_) => FetchKind::FriendLibrary,
    }
}

pub(super) fn source_url(src: Source, appid: u32) -> String {
    match src {
        // DlcNames is only a note about such requests.
        Source::StoreItems(lang) | Source::DlcNames(lang) => {
            http::store_items_url(&[appid], Region::Tw, lang)
        }
        Source::RegionItems(region, lang) => http::store_items_url(&[appid], region, lang),
        Source::AppDetails(lang) => http::appdetails_url(appid, lang),
        Source::Reviews(lang) => http::reviews_url(appid, lang),
        Source::TagList(lang) => http::tag_list_url(lang),
        Source::Price(region) => http::price_items_url(&[appid], region),
        Source::Players => http::players_url(appid),
        Source::AchievementRates => http::achievement_rates_url(appid),
        Source::News => http::news_url(appid),
        Source::Dlc => http::dlc_url(appid),
        // The wishlist's appid column is the accountid.
        Source::Wishlist => http::wishlist_url(http::STEAMID64_BASE + u64::from(appid)),
        // No key here; achievements.rs sends the real request.
        Source::Achievements(accountid, lang) => http::achievements_url("", accountid, appid, lang),
        // Only a note about the requests above.
        Source::AchievementsPrivate(accountid) => {
            http::achievements_url("", accountid, appid, Lang::En)
        }
        // Never queued per game, only there to name the source; lists.rs sends the real request.
        Source::Owned(accountid) => http::friend_games_url("", accountid),
        // The same, for friend_list.rs.
        Source::Friends(accountid) => http::friend_list_url("", accountid),
    }
}

/// Where to download the cover of a game.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CoverSource {
    pub(super) url: String,
    /// Which cover it is.
    pub(super) picture: Picture,
    /// The language of the store data that names it; None for the fixed address.
    pub(super) named_in: Option<Lang>,
    pub(super) from: CoverFrom,
}

impl CoverSource {
    /// The old fixed address; only older games have a picture there.
    pub(super) fn fixed(appid: u32) -> Self {
        Self {
            url: http::thumb_url(appid),
            picture: Picture::Shared,
            named_in: None,
            from: CoverFrom::Fixed,
        }
    }
}

/// Thumbnail download URL: for each language (lang first), in order, the cached GetItems image and the appdetails header_image are looked for,
/// and used when they point to a Steam image host; when there is none (missing, not https, another host), the old CDN URL is used.
pub(super) fn cover_source(cache: &Cache, appid: u32, region: Region, lang: Lang) -> CoverSource {
    let named = named_covers(cache, appid, region, lang).into_iter().next();
    named.unwrap_or_else(|| CoverSource::fixed(appid))
}

/// Where to look when the cover for lang is not on the image host: the covers that the store
/// data of the other languages names, the shared one first, then the others in the order of
/// lang.fallbacks(). The fixed address comes last, and only when no language names a shared cover.
pub(super) fn fallback_covers(
    cache: &Cache,
    appid: u32,
    region: Region,
    lang: Lang,
) -> Vec<CoverSource> {
    let named = named_covers(cache, appid, region, lang);
    let (mut covers, others): (Vec<_>, Vec<_>) = named
        .into_iter()
        .partition(|c| c.picture == Picture::Shared);
    let fixed = covers.is_empty().then(|| CoverSource::fixed(appid));
    covers.extend(others);
    covers.extend(fixed);
    covers
}

/// The cover that the store data of each language names, in the order of lang.fallbacks(). As in
/// row_from_cache, the user's region comes first for a game that Taiwan's store no longer has.
fn named_covers(cache: &Cache, appid: u32, region: Region, lang: Lang) -> Vec<CoverSource> {
    let images = |of: &dyn Fn(Lang) -> Source, image: &dyn Fn(&str) -> Option<String>| {
        let stored = cache.in_langs(appid, of, lang).unwrap_or_default();
        let usable = stored.into_iter().filter_map(|s| {
            let url = image(&s.body).filter(|u| http::is_steam_image_url(u))?;
            Some((s.lang, url))
        });
        usable.collect::<Vec<_>>()
    };
    let in_item = |b: &str| parse_store_item(b).ok()??.header_image;
    let of_taiwan = images(&Source::StoreItems, &in_item);
    let of_region = images(&|l| Source::RegionItems(region, l), &in_item);
    let details = images(&Source::AppDetails, &|b| {
        parse_appdetails(appid, b).ok()??.header_image
    });
    let mut found = [(Region::Tw, of_taiwan), (region, of_region)];
    if other_region_asked(cache, appid, region, lang) {
        found.reverse();
    }
    let found: Vec<_> = (found.into_iter().chain([(Region::Tw, details)]))
        .flat_map(|(store, covers)| covers.into_iter().map(move |(l, url)| (store, l, url)))
        .collect();
    let named = lang.fallbacks().into_iter().filter_map(|l| {
        let (store, named_in, url) = found.iter().find(|(_, named_in, _)| *named_in == l)?;
        Some(CoverSource {
            url: url.clone(),
            picture: picture_at(url, *named_in),
            named_in: Some(*named_in),
            from: CoverFrom::Store(*store),
        })
    });
    named.collect()
}

/// The cover at the address that the store gave for lang: header_<language>.jpg is made for that
/// language, any other name is the same picture for all languages without their own.
fn picture_at(url: &str, lang: Lang) -> Picture {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let file = path.rsplit('/').next().unwrap_or(path);
    let name = file.rsplit_once('.').map_or(file, |(name, _)| name);
    let localized = name
        .rsplit_once('_')
        .is_some_and(|(_, language)| LANGUAGES.contains(&language));
    if localized {
        Picture::Of(lang)
    } else {
        Picture::Shared
    }
}

/// Put into the item that Taiwan's store had, at its start, once the store answers that it does not have the game any
/// more: the old item stays in use where nothing better is known, but it is no answer for another region.
const GONE: &str = r#"{"gone_from_taiwan":true,"#;

/// The old item of a game that Taiwan's store does not have any more. old is a JSON object that is not empty.
pub(super) fn mark_gone(old: &str) -> String {
    match old.trim_start().strip_prefix('{') {
        Some(rest) if !old.starts_with(GONE) => format!("{GONE}{rest}"),
        _ => old.to_owned(),
    }
}

/// Taiwan's store does not have this game: it is locked out of the region, or gone. The last answer counts, also when an
/// older item is still kept. Content that cannot be parsed is no item (see item_missing).
pub fn not_in_taiwan(cache: &Cache, appid: u32, lang: Lang) -> bool {
    let stored = (cache.in_langs(appid, Source::StoreItems, lang)).unwrap_or_default();
    let last = stored.first().filter(|s| s.lang == lang);
    last.is_some_and(|s| {
        s.body.starts_with(GONE) || !matches!(parse_store_item(&s.body), Ok(Some(_)))
    })
}

/// The user's region is asked for this game too, and what it has is used first.
pub fn other_region_asked(cache: &Cache, appid: u32, region: Region, lang: Lang) -> bool {
    region != Region::Tw && not_in_taiwan(cache, appid, lang)
}

/// GetItems has the game in none of the regions asked: appdetails and GetAppReviews are used instead.
pub(super) fn store_item_missing(cache: &Cache, appid: u32, region: Region, lang: Lang) -> bool {
    item_missing(cache, appid, Source::StoreItems, lang)
        && (region == Region::Tw
            || item_missing(cache, appid, |l| Source::RegionItems(region, l), lang))
}

/// GetItems has answered in the store region of this source, but has no usable data for this game.
/// Old versions also stored temporary error codes in the cache as not found, so content that cannot be parsed counts too.
///
/// Whether GetItems has a game does not depend on the language. When it had the game in another
/// language, the game has gone since: that old item stays in use, as it does in one language.
fn item_missing(cache: &Cache, appid: u32, of: impl Fn(Lang) -> Source, lang: Lang) -> bool {
    let stored = cache.in_langs(appid, of, lang).unwrap_or_default();
    stored.first().is_some_and(|s| s.lang == lang)
        && !(stored.iter()).any(|s| matches!(parse_store_item(&s.body), Ok(Some(_))))
}

/// Another language has a fresh answer that the game has nothing here: it is not in the store,
/// has no reviews or no achievements. Such an answer has no texts and is the same in lang, so
/// asking again would be a wasted request.
pub(super) fn known_empty(
    cache: &Cache,
    appid: u32,
    of: impl Fn(Lang) -> Source,
    lang: Lang,
) -> bool {
    let empty = |src, body: &str| match src {
        Source::AppDetails(_) => matches!(parse_appdetails(appid, body), Ok(None)),
        Source::Reviews(_) => matches!(parse_reviews(body), Ok(None)),
        Source::Achievements(..) => {
            matches!(parse_player_achievements(body), Ok(Some(list)) if list.is_empty())
        }
        _ => false,
    };
    let now = now_secs();
    lang.fallbacks()[1..].iter().any(|&l| {
        let src = of(l);
        matches!(cache.get(appid, src, now), Ok(Cached::Fresh(b)) if empty(src, &b))
    })
}

/// Taiwan's store does not have this game and GetItems has not answered for the user's region yet, so
/// all its store data may still come from there.
pub fn region_item_pending(
    cache: &Cache,
    appid: u32,
    region: Region,
    lang: Lang,
    now: i64,
) -> bool {
    other_region_asked(cache, appid, region, lang)
        && matches!(
            cache.get(appid, Source::RegionItems(region, lang), now),
            Ok(Cached::Missing)
        )
}

/// GetItems has no data for this game and GetAppReviews has not answered yet, so its reviews may
/// still come from there.
pub fn fallback_reviews_pending(
    cache: &Cache,
    appid: u32,
    region: Region,
    lang: Lang,
    now: i64,
) -> bool {
    matches!(
        cache.get(appid, Source::Reviews(lang), now),
        Ok(Cached::Missing)
    ) && store_item_missing(cache, appid, region, lang)
        && !known_empty(cache, appid, Source::Reviews, lang)
}

/// Source of the store data (the thumbnail URL comes from here too).
pub(super) fn is_details(src: Source) -> bool {
    matches!(
        src,
        Source::StoreItems(_) | Source::RegionItems(..) | Source::AppDetails(_)
    )
}

/// Succeeds only when it can be parsed, so what is stored in the cache is always content that can be read. Returns whether the reply has this game (false means not found).
pub(super) fn validate(src: Source, appid: u32, body: &str) -> Result<bool, FetchError> {
    match src {
        Source::StoreItems(_)
        | Source::RegionItems(..)
        | Source::Price(_)
        | Source::DlcNames(_) => parse_store_item(body).map(|s| s.is_some()),
        Source::AppDetails(_) => parse_appdetails(appid, body).map(|d| d.is_some()),
        Source::Reviews(_) => has_review_data(body),
        Source::TagList(_) => parse_tag_list(body).map(|_| true),
        Source::Players => parse_players(body).map(|n| n.is_some()),
        Source::Wishlist => parse_wishlist(body).map(|_| true),
        Source::AchievementRates => parse_achievement_rates(body).map(|rates| !rates.is_empty()),
        Source::News => parse_news(body).map(|items| !items.is_empty()),
        Source::Dlc => parse_dlc(appid, body).map(|ids| !ids.is_empty()),
        // An empty list means "no achievements", not "not found".
        Source::Achievements(..) | Source::AchievementsPrivate(_) => {
            parse_player_achievements(body).map(|_| true)
        }
        Source::Owned(_) => parse_owned_games(body).map(|games| games.is_some()),
        Source::Friends(_) => kept_friends(body).map(|_| true),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_rig::{fx, portal_cache, put};
    use super::*;

    /// The wishlist row's appid is the 32-bit accountid; the request needs the SteamID64.
    #[test]
    fn wishlist_url_is_for_the_account() {
        assert_eq!(
            source_url(Source::Wishlist, 1),
            http::wishlist_url(76_561_197_960_265_729)
        );
    }

    #[test]
    fn thumb_download_url_prefers_header_image() {
        let c = portal_cache();
        assert_eq!(
            cover_source(&c, 620, Region::Tw, Lang::ZhTw).url,
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/0123456789abcdef0123456789abcdef01234567/header_tchinese.jpg?t=1700000000"
        );
    }

    #[test]
    fn thumb_download_url_only_trusts_steam_image_hosts() {
        let c = Cache::open_in_memory().unwrap();
        let cases = [
            (
                "https://shared.akamai.steamstatic.com/a/header.jpg?t=1",
                true,
            ),
            ("https://store.akamai.steamstatic.com/a/header.jpg", true),
            (
                "https://shared.cloudflare.steamstatic.com/a/header.jpg",
                true,
            ),
            ("https://SHARED.Akamai.SteamStatic.com/a/header.jpg", true),
            ("https://evil.example.com/header.jpg", false),
            (
                "https://shared.akamai.steamstatic.com.evil.example/x.jpg",
                false,
            ),
            ("https://evilsteamstatic.com/x.jpg", false),
            ("https://steamstatic.com/x.jpg", false),
            ("https://shared.akamai.steamstatic.com:8443/x.jpg", false),
            (
                "https://shared.akamai.steamstatic.com@evil.example/x.jpg",
                false,
            ),
            // Written in parts so check-privacy does not take it for an email.
            (
                concat!("https://u:p", "@shared.akamai.steamstatic.com/x.jpg"),
                false,
            ),
            ("http://shared.akamai.steamstatic.com/x.jpg", false),
            ("https://", false),
        ];
        for (i, (url, trusted)) in cases.iter().enumerate() {
            let appid = 100 + u32::try_from(i).unwrap();
            let body = format!(
                r#"{{"{appid}":{{"success":true,"data":{{"name":"X","header_image":"{url}"}}}}}}"#
            );
            put(&c, appid, Source::AppDetails(Lang::ZhTw), &body, now_secs());
            let want = if *trusted {
                (*url).to_string()
            } else {
                http::thumb_url(appid)
            };
            assert_eq!(
                cover_source(&c, appid, Region::Tw, Lang::ZhTw).url,
                want,
                "{url}"
            );
        }
    }

    #[test]
    fn thumb_download_url_falls_back_to_cdn() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(
            cover_source(&c, 10, Region::Tw, Lang::ZhTw).url,
            http::thumb_url(10)
        );
        let fail = r#"{"11":{"success":false}}"#;
        put(&c, 11, Source::AppDetails(Lang::ZhTw), fail, now_secs());
        assert_eq!(
            cover_source(&c, 11, Region::Tw, Lang::ZhTw).url,
            http::thumb_url(11)
        );
        // URLs that are not https are not used.
        let odd =
            r#"{"12":{"success":true,"data":{"name":"X","header_image":"file:///C:/x.jpg"}}}"#;
        put(&c, 12, Source::AppDetails(Lang::ZhTw), odd, now_secs());
        assert_eq!(
            cover_source(&c, 12, Region::Tw, Lang::ZhTw).url,
            http::thumb_url(12)
        );
    }

    #[test]
    fn source_step_decision() {
        let body = || "x".to_string();
        assert_eq!(source_step(&Cached::Fresh(body()), false), Step::Skip);
        assert_eq!(source_step(&Cached::Fresh(body()), true), Step::Skip);
        assert_eq!(source_step(&Cached::FailedRecently, true), Step::Skip);
        assert_eq!(source_step(&Cached::Missing, false), Step::Fetch);
        assert_eq!(source_step(&Cached::Stale(body()), false), Step::Fetch);
        assert_eq!(source_step(&Cached::Missing, true), Step::Defer);
        assert_eq!(source_step(&Cached::Stale(body()), true), Step::Defer);
    }

    fn store_item(header: &str) -> String {
        format!(
            r#"{{"id":10,"success":1,"name":"N","assets":{{"asset_url_format":"steam/apps/10/${{FILENAME}}?t=1","header":"{header}"}}}}"#
        )
    }

    #[test]
    fn covers_are_those_of_the_language_first() {
        let c = Cache::open_in_memory().unwrap();
        let now = now_secs();
        let cover = |lang| {
            let s = cover_source(&c, 10, Region::Tw, lang);
            let file = s.url.rsplit_once('/').unwrap().1.to_owned();
            (file, s.picture, s.named_in)
        };
        let want = |file: &str, picture, named_in| (file.to_owned(), picture, named_in);
        assert_eq!(cover(Lang::De), want("header.jpg", Picture::Shared, None));
        let item = |lang, body: &str| put(&c, 10, Source::StoreItems(lang), body, now);
        item(Lang::ZhTw, &store_item("ab/header_tchinese.jpg"));
        let chinese = Picture::Of(Lang::ZhTw);
        assert_eq!(
            cover(Lang::De),
            want("header_tchinese.jpg?t=1", chinese, Some(Lang::ZhTw)),
            "better than the fixed address, which newer games do not have"
        );
        // The store names the cover of one language only in that language's data.
        item(Lang::Ja, &store_item("ab/header.jpg"));
        assert_eq!(
            cover(Lang::Ja),
            want("header.jpg?t=1", Picture::Shared, Some(Lang::Ja))
        );
        assert_eq!(cover(Lang::De).1, chinese, "Chinese is before Japanese");
        // The language itself, even from the second source.
        let details = r#"{"10":{"success":true,"data":{"name":"N","header_image":
            "https://shared.akamai.steamstatic.com/x/header_german.jpg?t=1"}}}"#;
        put(&c, 10, Source::AppDetails(Lang::De), details, now);
        assert_eq!(
            cover(Lang::De),
            want(
                "header_german.jpg?t=1",
                Picture::Of(Lang::De),
                Some(Lang::De)
            )
        );
        item(Lang::De, r#"{"id":10,"success":15}"#);
        assert_eq!(cover(Lang::De).1, Picture::Of(Lang::De));
    }

    #[test]
    fn a_cover_with_a_language_in_its_name_is_not_shared() {
        for (url, shared) in [
            ("https://h/a/header.jpg", true),
            ("https://h/a/header.jpg?t=1_german", true),
            ("https://h/a_german/header.jpg", true),
            ("https://h/a/header_alt_assets_2.jpg", true),
            ("https://h/a/header", true),
            ("https://h/a/header_german.jpg?t=1", false),
            ("https://h/a/header_alt_assets_2_german.jpg", false),
            // Steam's own fallback for the language.
            ("https://h/a/header_english.jpg", false),
            ("https://h/a/header_schinese.jpg#x", false),
        ] {
            let want = if shared {
                Picture::Shared
            } else {
                Picture::Of(Lang::De)
            };
            assert_eq!(picture_at(url, Lang::De), want, "{url}");
        }
    }

    #[test]
    fn missing_in_one_language_only_counts_when_no_language_has_the_game() {
        let c = Cache::open_in_memory().unwrap();
        let gone = r#"{"id":10,"success":15}"#;
        let item = |lang, body: &str, at| put(&c, 10, Source::StoreItems(lang), body, at);
        let missing = |lang| store_item_missing(&c, 10, Region::Tw, lang);
        assert!(!missing(Lang::De), "not asked yet");
        item(Lang::ZhTw, gone, 1);
        assert!(missing(Lang::ZhTw));
        assert!(!missing(Lang::De), "German is still to be asked for");
        item(Lang::De, gone, 1);
        assert!(missing(Lang::De));
        item(Lang::En, r#"{"id":10,"success":1,"name":"N"}"#, 1);
        assert!(!missing(Lang::De) && !missing(Lang::ZhTw));
    }

    #[test]
    fn fallback_reviews_are_pending_until_any_answer() {
        let c = Cache::open_in_memory().unwrap();
        let now = now_secs();
        let pending = |appid, lang| fallback_reviews_pending(&c, appid, Region::Tw, lang, now);
        for appid in [10, 20, 30] {
            assert!(!pending(appid, Lang::De), "GetItems is not asked yet");
            let gone = format!(r#"{{"id":{appid},"success":15}}"#);
            for lang in [Lang::De, Lang::Ja] {
                put(&c, appid, Source::StoreItems(lang), &gone, now);
            }
            assert!(pending(appid, Lang::De));
        }
        put(
            &c,
            10,
            Source::Reviews(Lang::De),
            fx!("reviews_ok.json"),
            now,
        );
        assert!(!pending(10, Lang::De));
        let none = r#"{"response":{"query_summary":{"total_reviews":0}}}"#;
        put(&c, 20, Source::Reviews(Lang::Ja), none, now);
        assert!(!pending(20, Lang::De), "no reviews in any language");
        c.put_failed(30, Source::Reviews(Lang::De), now).unwrap();
        assert!(!pending(30, Lang::De));
    }

    #[test]
    fn empty_answers_count_for_every_language_while_they_are_fresh() {
        let no_stats = r#"{"playerstats":{"error":"Requested app has no stats","success":false}}"#;
        let some = r#"{"playerstats":{"success":true,"achievements":[{"achieved":1}]}}"#;
        let private = r#"{"playerstats":{"error":"Profile is not public","success":false}}"#;
        let details = fx!("appdetails_ok.json");
        let reviews = fx!("reviews_ok.json");
        let no_reviews = r#"{"response":{"query_summary":{"total_reviews":0}}}"#;
        assert!(validate(Source::Reviews(Lang::En), 620, no_reviews).is_ok());
        type Of = fn(Lang) -> Source;
        let cases: [(Of, &str, bool); 8] = [
            (Source::AppDetails, r#"{"620":{"success":false}}"#, true),
            (Source::AppDetails, details, false),
            (Source::Reviews, no_reviews, true),
            (Source::Reviews, reviews, false),
            (|l| Source::Achievements(1, l), no_stats, true),
            (|l| Source::Achievements(1, l), some, false),
            (|l| Source::Achievements(1, l), private, false),
            (Source::StoreItems, r#"{"id":620,"success":15}"#, false),
        ];
        for (of, body, want) in cases {
            let c = Cache::open_in_memory().unwrap();
            let known = |lang| known_empty(&c, 620, of, lang);
            assert!(!known(Lang::De), "{body}");
            put(&c, 620, of(Lang::Ko), body, now_secs());
            assert_eq!(known(Lang::De), want, "{body}");
            assert!(!known(Lang::Ko), "its own answer is for the cache to judge");
            put(&c, 620, of(Lang::Ko), body, 1);
            assert!(!known(Lang::De), "old: {body}");
        }
    }
}
