//! 從快取組出表格的一列。

use super::now_secs;
use crate::cache::{Cache, Cached, Source};
use crate::fetch::parse::{
    OwnedGame, parse_appdetails, parse_release_ts, parse_reviews, parse_store_item,
};
use crate::model::{GameRow, Tag, placeholder_name};
use crate::steam::localconfig::LocalPlay;

/// Fresh 或 Stale 都算有資料；近期失敗時仍用先前存下的內容；無資料或讀取錯誤都算沒有。
pub(super) fn cached_body(cache: &Cache, appid: u32, src: Source, now: i64) -> Option<String> {
    match cache.get(appid, src, now) {
        Ok(Cached::Fresh(b) | Cached::Stale(b)) => Some(b),
        Ok(Cached::FailedRecently) => cache.body(appid, src).ok().flatten(),
        _ => None,
    }
}

/// 遊玩時數（分鐘）與最後遊玩時間：兩個來源各取較新的值。擁有清單只在啟動與重新抓取時更新，
/// 本機檔只知道這台電腦同步到的紀錄，誰比較新不一定；兩個值都只增不減，所以較大的就是較新的。
pub fn newest_play(owned: Option<&OwnedGame>, local: Option<&LocalPlay>) -> (u32, Option<i64>) {
    let owned = owned.map_or((0, None), |o| (o.playtime_min, o.last_played));
    let local = local.map_or((0, None), |p| (p.playtime_min, p.last_played));
    (owned.0.max(local.0), owned.1.max(local.1))
}

/// 從快取組出一列。商店資料與評價：GetItems 有這一款就只用它，否則用 appdetails 與
/// GetAppReviews（同一列不混用兩種來源）。名稱：商店 → OwnedGame.name → `App <appid>`；
/// 遊玩資料：見 newest_play。解析失敗的欄位為 None。
pub fn row_from_cache(
    cache: &Cache,
    appid: u32,
    play: Option<&LocalPlay>,
    owned: Option<&OwnedGame>,
) -> GameRow {
    let now = now_secs();
    let body = |src| cached_body(cache, appid, src, now);
    let item = body(Source::StoreItems)
        .and_then(|b| parse_store_item(&b).ok())
        .flatten();
    let (details, review) = match &item {
        Some(s) => (None, s.review.clone()),
        None => (
            body(Source::AppDetails)
                .and_then(|b| parse_appdetails(appid, &b).ok())
                .flatten(),
            body(Source::Reviews)
                .and_then(|b| parse_reviews(&b).ok())
                .flatten(),
        ),
    };
    // 標籤只有 ID；名稱與 appinfo 的標籤由 UI 補上。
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

    let name = item
        .as_ref()
        .map(|s| s.name.as_str())
        .or(details.as_ref().map(|d| d.name.as_str()))
        .filter(|n| !n.is_empty())
        .or_else(|| owned.map(|o| o.name.as_str()).filter(|n| !n.is_empty()))
        .map_or_else(|| placeholder_name(appid), str::to_owned);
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
        // 最近更新來自 appinfo，由 UI 填入。
        last_update: None,
        release_date,
        release_ts,
        playtime_min,
        last_played,
        // 成就來自本機統計檔；價格與願望清單只有願望清單的列才有：都由 UI 填入。
        achievements: None,
        // 註記來自 notes.sqlite，由 UI 填入。
        note: Default::default(),
        price_wanted: false,
        price: None,
        wishlist_added: None,
        recent_min: None,
        recent_earlier: false,
        price_trend: None,
        score: None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::source::thumb_download_url;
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
            last_played: Some(5),
        };
        let r = row_from_cache(&c, 620, Some(&play), None);
        assert_eq!(r.appid, 620);
        assert_eq!(r.name, "Portal 2");
        assert_eq!(r.kind.as_deref(), Some("game"));
        assert!(r.tags.is_empty(), "appdetails 沒有標籤");
        assert_eq!(
            r.review,
            Some(Review::from_counts("壓倒性好評", 1234, 1290))
        );
        assert_eq!(r.release_date.as_deref(), Some("2011 年 4 月 18 日"));
        let released = chrono::DateTime::from_timestamp(r.release_ts.unwrap(), 0).unwrap();
        assert_eq!(
            released
                .with_timezone(&chrono::Local)
                .date_naive()
                .to_string(),
            "2011-04-18"
        );
        assert_eq!(r.playtime_min, 30);
        assert_eq!(r.last_played, Some(5));
    }

    #[test]
    fn row_from_cache_prefers_owned_playtime() {
        let c = portal_cache();
        let play = LocalPlay {
            playtime_min: 30,
            last_played: Some(5),
        };
        let o = owned(620, "Portal 2 (owned)", 999, Some(1_700_000_000));
        let r = row_from_cache(&c, 620, Some(&play), Some(&o));
        assert_eq!(r.playtime_min, 999);
        assert_eq!(r.last_played, Some(1_700_000_000));
        // appdetails 的名稱優先於 OwnedGame.name。
        assert_eq!(r.name, "Portal 2");
    }

    #[test]
    fn row_from_cache_owned_without_last_played_falls_back_to_local() {
        let c = Cache::open_in_memory().unwrap();
        let play = LocalPlay {
            playtime_min: 30,
            last_played: Some(5),
        };
        let o = owned(10, "X", 0, None);
        let r = row_from_cache(&c, 10, Some(&play), Some(&o));
        assert_eq!(r.playtime_min, 30);
        assert_eq!(r.last_played, Some(5));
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
        // 缺最後遊玩時間的來源不蓋掉另一邊。
        assert_eq!(both(o(60, None), p(30, Some(5))), (60, Some(5)));
        assert_eq!(both(o(60, Some(5)), p(90, None)), (90, Some(5)));
        assert_eq!(newest_play(Some(&o(7, Some(8))), None), (7, Some(8)));
        assert_eq!(newest_play(None, Some(&p(7, Some(8)))), (7, Some(8)));
        assert_eq!(newest_play(None, None), (0, None));
    }

    #[test]
    fn row_from_cache_uses_local_play_newer_than_owned() {
        // 程式開著時玩過，本機檔比擁有清單新。
        let c = Cache::open_in_memory().unwrap();
        let play = LocalPlay {
            playtime_min: 180,
            last_played: Some(9000),
        };
        let o = owned(10, "X", 60, Some(1000));
        let r = row_from_cache(&c, 10, Some(&play), Some(&o));
        assert_eq!((r.playtime_min, r.last_played), (180, Some(9000)));
    }

    #[test]
    fn row_from_cache_name_fallback() {
        let c = Cache::open_in_memory().unwrap();
        let r = row_from_cache(&c, 10, None, None);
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
        assert_eq!(row_from_cache(&c, 10, None, Some(&o)).name, "Owned Name");
        let blank = owned(10, "", 7, None);
        assert_eq!(row_from_cache(&c, 10, None, Some(&blank)).name, "App 10");
    }

    #[test]
    fn row_from_cache_empty_type_is_none() {
        let c = Cache::open_in_memory().unwrap();
        let body = r#"{"5":{"success":true,"data":{"name":"No Type"}}}"#;
        put(&c, 5, Source::AppDetails, body, now_secs());
        let r = row_from_cache(&c, 5, None, None);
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
            Source::AppDetails,
            fx!("appdetails_ok.json"),
            long_ago,
        );
        put(&c, 620, Source::Reviews, fx!("reviews_ok.json"), now);
        c.put_failed(620, Source::Reviews, now).unwrap();
        put(&c, 620, Source::StoreItems, "{oops", now);
        let r = row_from_cache(&c, 620, None, None);
        assert_eq!(r.name, "Portal 2", "過期資料仍算資料");
        assert_eq!(
            r.review.map(|v| v.total),
            Some(1290),
            "近期失敗仍顯示舊資料"
        );
        assert!(r.tags.is_empty(), "GetItems 解析失敗視為沒有，改用備援來源");
        c.put_failed(621, Source::Reviews, now).unwrap();
        let r = row_from_cache(&c, 621, None, None);
        assert_eq!(r.review, None, "近期失敗且沒有舊資料視為無資料");
    }

    #[test]
    fn row_from_cache_unparsable_date_keeps_display_string() {
        let c = Cache::open_in_memory().unwrap();
        let body = r#"{"9":{"success":true,"data":{"type":"game","name":"G","release_date":{"coming_soon":true,"date":"Q4 2027"}}}}"#;
        put(&c, 9, Source::AppDetails, body, now_secs());
        let r = row_from_cache(&c, 9, None, None);
        assert_eq!(r.release_date.as_deref(), Some("Q4 2027"));
        assert_eq!(r.release_ts, None);
    }

    #[test]
    fn store_item_tags_reach_row_without_names() {
        let c = Cache::open_in_memory().unwrap();
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let body = &items.iter().find(|(id, _)| *id == 620).unwrap().1;
        put(&c, 620, Source::StoreItems, body, now_secs());
        let ids: Vec<u32> = row_from_cache(&c, 620, None, None)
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
        put(&c, 620, Source::StoreItems, body, now_secs());
        let r = row_from_cache(&c, 620, None, None);
        assert_eq!(r.name, "Portal 2");
        assert_eq!(r.kind.as_deref(), Some("game"));
        assert_eq!(
            r.review,
            Some(Review {
                desc: "壓倒性好評".into(),
                percent: 96,
                positive: 1238,
                total: 1290
            }),
            "評價只用 GetItems，不和 GetAppReviews 混用"
        );
        assert_eq!(r.release_date, None);
        assert_eq!(r.release_ts, Some(1_303_186_800));
        assert_eq!(
            thumb_download_url(&c, 620),
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/0123456789abcdef0123456789abcdef01234567/header_tchinese.jpg?t=1700000000"
        );
        // 查無的款：用備援來源。
        let missing = &items.iter().find(|(id, _)| *id == 12345).unwrap().1;
        put(&c, 620, Source::StoreItems, missing, now_secs());
        let r = row_from_cache(&c, 620, None, None);
        assert_eq!(r.review.map(|v| v.positive), Some(1234));
        assert_eq!(r.release_date.as_deref(), Some("2011 年 4 月 18 日"));
    }
}
