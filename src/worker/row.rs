//! Builds one table row from the cache.

use super::source::other_region_asked;
use crate::cache::{Cache, Source};
use crate::fetch::parse::{
    OwnedGame, locked_out_name, parse_appdetails, parse_release_ts, parse_reviews, parse_store_item,
};
use crate::i18n::Lang;
use crate::model::{GameRow, Tag, placeholder_name};
use crate::region::Region;
use crate::steam::localconfig::LocalPlay;

/// Play time (minutes) and last played time: the newer value of the two sources each. The owned list is updated only at start and on fetching again,
/// and the local file only knows what this computer has synced, so either may be newer; both values only grow, so the larger one is the newer one.
pub fn newest_play(owned: Option<&OwnedGame>, local: Option<&LocalPlay>) -> (u32, Option<i64>) {
    let owned = owned.map_or((0, None), |o| (o.playtime_min, o.last_played));
    let local = local.map_or((0, None), |p| (p.playtime_min, p.last_played));
    (owned.0.max(local.0), owned.1.max(local.1))
}

/// 2003-01-01, the year Steam came out.
const STEAM_START: i64 = 1_041_379_200;

/// The last played time of newest_play as a date to show and sort by. For some games that were played long ago
/// Steam gives a time in January 1970 in place of the date it does not have. Such a game was played all the same,
/// so only the row drops the time, and the rules that ask whether it was played do not.
pub fn last_played_date(last_played: Option<i64>) -> Option<i64> {
    last_played.filter(|&t| t >= STEAM_START)
}

/// Builds one row from the cache. Stale or recently failed sources still use the content stored before. Every source uses the content in lang first,
/// and other languages in fallback order when it is missing or not found.
/// GetItems in the user's region comes first for a game that Taiwan's store does not have, or no longer has.
/// Store data and rating: when GetItems has this game only it is used, otherwise appdetails and
/// GetAppReviews (one row never mixes the two kinds of source). Name: store, then OwnedGame.name, then the one Steam gives for a game that is
/// locked out of the region, then `App <appid>`;
/// play data: see newest_play. Fields that fail to parse are None.
pub fn row_from_cache(
    cache: &Cache,
    appid: u32,
    lang: Lang,
    region: Region,
    play: Option<&LocalPlay>,
    owned: Option<&OwnedGame>,
) -> GameRow {
    let stored = |of: &dyn Fn(Lang) -> Source| cache.in_langs(appid, of, lang).unwrap_or_default();
    let item_of = |of: &dyn Fn(Lang) -> Source| {
        (stored(of).iter()).find_map(|s| parse_store_item(&s.body).ok()?)
    };
    let of_taiwan = || item_of(&Source::StoreItems);
    let of_region = || item_of(&|l| Source::RegionItems(region, l));
    let item = if other_region_asked(cache, appid, region, lang) {
        of_region().or_else(of_taiwan)
    } else {
        of_taiwan().or_else(of_region)
    };
    let (details, review) = match &item {
        Some(s) => (None, s.review.clone()),
        None => (
            stored(&Source::AppDetails)
                .iter()
                .find_map(|s| parse_appdetails(appid, &s.body).ok()?),
            stored(&Source::Reviews)
                .iter()
                .find_map(|s| parse_reviews(&s.body).ok()?),
        ),
    };
    // Tags are IDs only; the UI fills in the names and the appinfo tags.
    let tags = item
        .as_ref()
        .map(|s| {
            s.tag_ids
                .iter()
                .map(|&id| Tag {
                    id,
                    name: String::new(),
                })
                .collect()
        })
        .unwrap_or_default();

    let locked_out =
        |of: &dyn Fn(Lang) -> Source| (stored(of).iter()).find_map(|s| locked_out_name(&s.body));
    let name = item
        .as_ref()
        .map(|s| s.name.as_str())
        .or(details.as_ref().map(|d| d.name.as_str()))
        .filter(|n| !n.is_empty())
        .or_else(|| owned.map(|o| o.name.as_str()).filter(|n| !n.is_empty()))
        .map(str::to_owned)
        .or_else(|| locked_out(&Source::StoreItems))
        .or_else(|| locked_out(&|l| Source::RegionItems(region, l)))
        .unwrap_or_else(|| placeholder_name(appid));
    let kind = item
        .as_ref()
        .map(|s| s.kind.clone())
        .or(details.as_ref().map(|d| d.kind.clone()))
        .filter(|k| !k.is_empty());
    let (release_date, release_ts) = match item {
        Some(s) => (s.release_note, s.release_ts),
        None => {
            let date = details.and_then(|d| d.release_date);
            let ts = date
                .as_deref()
                .and_then(|d| parse_release_ts(d, &chrono::Local));
            (date, ts)
        }
    };
    let (playtime_min, last_played) = newest_play(owned, play);

    GameRow {
        appid,
        name,
        kind,
        tags,
        review,
        // Last updated comes from appinfo, or else from the news; the UI fills it in.
        last_update: None,
        release_date,
        release_ts,
        playtime_min,
        last_played: last_played_date(last_played),
        // Achievements come from the local stats files; price and wishlist exist only for wishlist rows: the UI fills them all in.
        achievements: None,
        // Notes come from notes.sqlite; the UI fills them in.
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

#[cfg(test)]
mod tests {
    use super::super::now_secs;
    use super::super::source::cover_source;
    use super::super::test_rig::{fx, portal_cache, put};
    use super::*;
    use crate::fetch::parse::split_store_items;
    use crate::model::Review;

    fn owned(appid: u32, name: &str, playtime_min: u32, last_played: Option<i64>) -> OwnedGame {
        OwnedGame {
            appid,
            name: name.into(),
            playtime_min,
            last_played,
        }
    }

    #[test]
    fn row_from_cache_merges_sources() {
        let c = portal_cache();
        let play = LocalPlay {
            playtime_min: 30,
            last_played: Some(1_400_000_000),
        };
        let r = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, Some(&play), None);
        assert_eq!(r.appid, 620);
        assert_eq!(r.name, "Portal 2");
        assert_eq!(r.kind.as_deref(), Some("game"));
        assert!(r.tags.is_empty(), "appdetails has no tags");
        assert_eq!(
            r.review,
            Some(Review::from_counts("壓倒性好評", 1234, 1290)) // cjk-ok: tchinese store text from the fixture
        );
        assert_eq!(r.release_date.as_deref(), Some("2011 年 4 月 18 日")); // cjk-ok: tchinese store text from the fixture
        let released = chrono::DateTime::from_timestamp(r.release_ts.unwrap(), 0).unwrap();
        assert_eq!(
            released
                .with_timezone(&chrono::Local)
                .date_naive()
                .to_string(),
            "2011-04-18"
        );
        assert_eq!(r.playtime_min, 30);
        assert_eq!(r.last_played, Some(1_400_000_000));
    }

    #[test]
    fn row_from_cache_prefers_owned_playtime() {
        let c = portal_cache();
        let play = LocalPlay {
            playtime_min: 30,
            last_played: Some(1_400_000_000),
        };
        let o = owned(620, "Portal 2 (owned)", 999, Some(1_700_000_000));
        let r = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, Some(&play), Some(&o));
        assert_eq!(r.playtime_min, 999);
        assert_eq!(r.last_played, Some(1_700_000_000));
        // The appdetails name comes before OwnedGame.name.
        assert_eq!(r.name, "Portal 2");
    }

    #[test]
    fn row_from_cache_owned_without_last_played_falls_back_to_local() {
        let c = Cache::open_in_memory().unwrap();
        let play = LocalPlay {
            playtime_min: 30,
            last_played: Some(1_400_000_000),
        };
        let o = owned(10, "X", 0, None);
        let r = row_from_cache(&c, 10, Lang::ZhTw, Region::Tw, Some(&play), Some(&o));
        assert_eq!(r.playtime_min, 30);
        assert_eq!(r.last_played, Some(1_400_000_000));
    }

    #[test]
    fn newest_play_takes_newer_value_of_each_source() {
        let o = |min, last| owned(10, "X", min, last);
        let p = |playtime_min, last_played| LocalPlay {
            playtime_min,
            last_played,
        };
        let both = |o: OwnedGame, p: LocalPlay| newest_play(Some(&o), Some(&p));
        assert_eq!(
            both(o(60, Some(1000)), p(180, Some(9000))),
            (180, Some(9000))
        );
        assert_eq!(
            both(o(180, Some(9000)), p(60, Some(1000))),
            (180, Some(9000))
        );
        // A source missing the last played time does not overwrite the other.
        assert_eq!(both(o(60, None), p(30, Some(5))), (60, Some(5)));
        assert_eq!(both(o(60, Some(5)), p(90, None)), (90, Some(5)));
        assert_eq!(newest_play(Some(&o(7, Some(8))), None), (7, Some(8)));
        assert_eq!(newest_play(None, Some(&p(7, Some(8)))), (7, Some(8)));
        assert_eq!(newest_play(None, None), (0, None));
    }

    #[test]
    fn row_from_cache_uses_local_play_newer_than_owned() {
        // Played while the program was open: the local file is newer than the owned list.
        let c = Cache::open_in_memory().unwrap();
        let play = LocalPlay {
            playtime_min: 180,
            last_played: Some(1_600_000_000),
        };
        let o = owned(10, "X", 60, Some(1_400_000_000));
        let r = row_from_cache(&c, 10, Lang::ZhTw, Region::Tw, Some(&play), Some(&o));
        assert_eq!((r.playtime_min, r.last_played), (180, Some(1_600_000_000)));
    }

    #[test]
    fn row_from_cache_name_fallback() {
        let c = Cache::open_in_memory().unwrap();
        let r = row_from_cache(&c, 10, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.name, "App 10");
        assert_eq!(r.kind, None);
        assert!(r.tags.is_empty());
        assert_eq!(r.review, None);
        assert_eq!(r.last_update, None);
        assert_eq!(r.release_date, None);
        assert_eq!(r.release_ts, None);
        assert_eq!(r.playtime_min, 0);
        assert_eq!(r.last_played, None);

        let o = owned(10, "Owned Name", 7, None);
        assert_eq!(
            row_from_cache(&c, 10, Lang::ZhTw, Region::Tw, None, Some(&o)).name,
            "Owned Name"
        );
        let blank = owned(10, "", 7, None);
        assert_eq!(
            row_from_cache(&c, 10, Lang::ZhTw, Region::Tw, None, Some(&blank)).name,
            "App 10"
        );
    }

    #[test]
    fn row_from_cache_empty_type_is_none() {
        let c = Cache::open_in_memory().unwrap();
        let body = r#"{"5":{"success":true,"data":{"name":"No Type"}}}"#;
        put(&c, 5, Source::AppDetails(Lang::ZhTw), body, now_secs());
        let r = row_from_cache(&c, 5, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.name, "No Type");
        assert_eq!(r.kind, None);
    }

    #[test]
    fn row_from_cache_stale_and_recently_failed_keep_old_data() {
        let c = Cache::open_in_memory().unwrap();
        let now = now_secs();
        let long_ago = now - 365 * 86_400;
        put(
            &c,
            620,
            Source::AppDetails(Lang::ZhTw),
            fx!("appdetails_ok.json"),
            long_ago,
        );
        put(
            &c,
            620,
            Source::Reviews(Lang::ZhTw),
            fx!("reviews_ok.json"),
            now,
        );
        c.put_failed(620, Source::Reviews(Lang::ZhTw), now).unwrap();
        put(&c, 620, Source::StoreItems(Lang::ZhTw), "{oops", now);
        let r = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.name, "Portal 2", "stale data is still data");
        assert_eq!(
            r.review.map(|v| v.total),
            Some(1290),
            "a recent failure still shows the old data"
        );
        assert!(
            r.tags.is_empty(),
            "a GetItems parse failure counts as none, so the fallback source is used"
        );
        c.put_failed(621, Source::Reviews(Lang::ZhTw), now).unwrap();
        let r = row_from_cache(&c, 621, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(
            r.review, None,
            "a recent failure without old data counts as no data"
        );
    }

    #[test]
    fn row_from_cache_unparsable_date_keeps_display_string() {
        let c = Cache::open_in_memory().unwrap();
        let body = r#"{"9":{"success":true,"data":{"type":"game","name":"G","release_date":{"coming_soon":true,"date":"Q4 2027"}}}}"#;
        put(&c, 9, Source::AppDetails(Lang::ZhTw), body, now_secs());
        let r = row_from_cache(&c, 9, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.release_date.as_deref(), Some("Q4 2027"));
        assert_eq!(r.release_ts, None);
    }

    #[test]
    fn store_item_tags_reach_row_without_names() {
        let c = Cache::open_in_memory().unwrap();
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let body = &items.iter().find(|(id, _)| *id == 620).unwrap().1;
        put(&c, 620, Source::StoreItems(Lang::ZhTw), body, now_secs());
        let ids: Vec<u32> = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, None, None)
            .tags
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, [1664, 3839, 19]);
    }

    #[test]
    fn row_from_cache_prefers_store_items() {
        let c = portal_cache();
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let body = &items.iter().find(|(id, _)| *id == 620).unwrap().1;
        put(&c, 620, Source::StoreItems(Lang::ZhTw), body, now_secs());
        let r = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.name, "Portal 2");
        assert_eq!(r.kind.as_deref(), Some("game"));
        assert_eq!(
            r.review,
            Some(Review {
                desc: "壓倒性好評".into(), // cjk-ok: tchinese store text from the fixture
                percent: 96,
                positive: 1238,
                total: 1290
            }),
            "the rating uses only GetItems, without mixing in GetAppReviews"
        );
        assert_eq!(r.release_date, None);
        assert_eq!(r.release_ts, Some(1_303_186_800));
        assert_eq!(
            cover_source(&c, 620, Region::Tw, Lang::ZhTw).url,
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/0123456789abcdef0123456789abcdef01234567/header_tchinese.jpg?t=1700000000"
        );
        // A game not found: the fallback source is used.
        let missing = &items.iter().find(|(id, _)| *id == 12345).unwrap().1;
        put(&c, 620, Source::StoreItems(Lang::ZhTw), missing, now_secs());
        let r = row_from_cache(&c, 620, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(r.review.map(|v| v.positive), Some(1234));
        assert_eq!(r.release_date.as_deref(), Some("2011 年 4 月 18 日")); // cjk-ok: tchinese store text from the fixture
    }

    /// Steam locks a game out of Taiwan, and gives nothing but its name: that is used when no other source has one.
    #[test]
    fn a_locked_out_game_has_the_name_that_steam_gives() {
        let body = |name: &str| {
            format!(
                r#"{{"id":10,"success":15,"visible":false,"unvailable_for_country_restriction":true,"name":"{name}","appid":10}}"#
            )
        };
        let c = Cache::open_in_memory().unwrap();
        let row = |o: Option<&OwnedGame>| row_from_cache(&c, 10, Lang::En, Region::Tw, None, o);
        put(&c, 10, Source::StoreItems(Lang::En), &body(""), now_secs());
        assert_eq!(row(None).name, "App 10");
        put(&c, 10, Source::StoreItems(Lang::De), &body(" "), now_secs());
        put(
            &c,
            10,
            Source::StoreItems(Lang::Ko),
            &body("Ko"),
            now_secs(),
        );
        assert_eq!(row(None).name, "Ko", "past languages without one");
        put(
            &c,
            10,
            Source::StoreItems(Lang::En),
            &body("Locked"),
            now_secs(),
        );
        let r = row(None);
        assert_eq!(r.name, "Locked");
        assert_eq!((r.kind, r.release_date, r.review), (None, None, None));
        assert_eq!(row(Some(&owned(10, "Owned", 7, None))).name, "Owned");
        assert_eq!(row(Some(&owned(10, "", 7, None))).name, "Locked");
        let details = r#"{"10":{"success":true,"data":{"name":"Details"}}}"#;
        put(&c, 10, Source::AppDetails(Lang::En), details, now_secs());
        assert_eq!(row(Some(&owned(10, "Owned", 7, None))).name, "Details");
    }

    /// The user's region does not have the game either, and only its answer has the name.
    #[test]
    fn the_name_may_come_from_the_users_region() {
        let c = Cache::open_in_memory().unwrap();
        let src = Source::RegionItems(Region::Us, Lang::En);
        put(
            &c,
            10,
            src,
            r#"{"id":10,"success":15,"name":"Locked"}"#,
            now_secs(),
        );
        let name = |region| row_from_cache(&c, 10, Lang::En, region, None, None).name;
        assert_eq!(name(Region::Us), "Locked");
        assert_eq!(name(Region::Tw), "App 10");
    }

    /// Each source falls back by itself, past languages where the game is missing.
    #[test]
    fn row_from_cache_falls_back_to_other_languages() {
        let c = Cache::open_in_memory().unwrap();
        let now = now_secs();
        let name = |lang| row_from_cache(&c, 7, lang, Region::Tw, None, None).name;
        let item = |lang, name: &str| {
            let body = format!(r#"{{"id":7,"success":1,"name":"{name}"}}"#);
            put(&c, 7, Source::StoreItems(lang), &body, now);
        };
        item(Lang::Ko, "ko");
        assert_eq!(name(Lang::Ja), "ko");
        item(Lang::ZhTw, "zh");
        assert_eq!(name(Lang::Ja), "zh");
        item(Lang::En, "en");
        assert_eq!(name(Lang::Ja), "en");
        put(
            &c,
            7,
            Source::StoreItems(Lang::Ja),
            r#"{"id":7,"success":15}"#,
            now,
        );
        assert_eq!(name(Lang::Ja), "en", "an answer without the game");
        item(Lang::Ja, "ja");
        assert_eq!(name(Lang::Ja), "ja");
        assert_eq!(name(Lang::ZhTw), "zh");
    }

    /// Without a Unix time, the fallback's date sorts as before.
    #[test]
    fn details_and_reviews_fall_back_apart() {
        let c = portal_cache();
        let german = r#"{"620":{"success":true,"data":{"name":"Portal 2 DE","release_date":
            {"coming_soon":false,"date":"18. Apr. 2011"}}}}"#;
        let chinese = row_from_cache(&c, 620, Lang::De, Region::Tw, None, None);
        put(&c, 620, Source::AppDetails(Lang::De), german, now_secs());
        let mixed = row_from_cache(&c, 620, Lang::De, Region::Tw, None, None);
        assert_eq!(
            (chinese.name.as_str(), mixed.name.as_str()),
            ("Portal 2", "Portal 2 DE")
        );
        assert!(mixed.release_ts.is_some());
        assert_eq!(chinese.release_ts, mixed.release_ts);
        assert!(mixed.review.is_some());
        assert_eq!(chinese.review, mixed.review);
    }
}
