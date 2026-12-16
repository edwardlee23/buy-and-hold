//! 各來源的網址、快取判斷與回應驗證。

use super::now_secs;
use super::report::FetchKind;
use super::row::cached_body;
use crate::cache::{Cache, Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http;
use crate::fetch::parse::{
    parse_appdetails, parse_player_achievements, parse_reviews, parse_store_item, parse_tag_list,
    parse_wishlist,
};

/// 單一來源這一輪要做什麼。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// 新鮮或近期失敗：不抓。
    Skip,
    /// 需要抓但主機因 429 暫停中：保留 Missing/Stale，晚點再試。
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

/// The kind that limits how often this source's errors are reported.
pub(super) fn source_kind(src: Source) -> FetchKind {
    match src {
        Source::StoreItems | Source::AppDetails => FetchKind::StoreData,
        Source::Reviews => FetchKind::Reviews,
        Source::TagListZh | Source::TagListEn => FetchKind::TagList,
        Source::Price => FetchKind::Price,
        Source::Wishlist => FetchKind::Wishlist,
        Source::Achievements(_) | Source::AchievementsPrivate(_) => FetchKind::Achievements,
    }
}

/// 錯誤訊息中的來源名稱。
pub(super) fn source_label(src: Source) -> &'static str {
    match src {
        Source::StoreItems | Source::AppDetails => "商店資料",
        Source::Reviews => "評論",
        Source::TagListZh | Source::TagListEn => "標籤清單",
        Source::Price => "價格",
        Source::Wishlist => "願望清單",
        Source::Achievements(_) | Source::AchievementsPrivate(_) => "成就",
    }
}

pub(super) fn source_url(src: Source, appid: u32) -> String {
    match src {
        Source::StoreItems => http::store_items_url(&[appid]),
        Source::AppDetails => http::appdetails_url(appid),
        Source::Reviews => http::reviews_url(appid),
        Source::TagListZh => http::tag_list_url("tchinese"),
        Source::TagListEn => http::tag_list_url("english"),
        Source::Price => http::price_items_url(&[appid]),
        // 願望清單的 appid 欄是 accountid。
        Source::Wishlist => http::wishlist_url(http::STEAMID64_BASE + u64::from(appid)),
        // 這裡沒有 key；實際的請求由 achievements.rs 送出。
        Source::Achievements(accountid) | Source::AchievementsPrivate(accountid) => {
            http::achievements_url("", accountid, appid)
        }
    }
}

/// 縮圖下載網址：快取的 GetItems 圖片、appdetails 的 header_image 依序找，指向 Steam
/// 圖片主機就用它；都沒有（缺少、非 https、其他主機）則用舊的 CDN 網址。
pub(super) fn thumb_download_url(cache: &Cache, appid: u32) -> String {
    let now = now_secs();
    let store = || {
        cached_body(cache, appid, Source::StoreItems, now)
            .and_then(|b| parse_store_item(&b).ok().flatten())
            .and_then(|s| s.header_image)
            .filter(|u| http::is_steam_image_url(u))
    };
    let details = || {
        cached_body(cache, appid, Source::AppDetails, now)
            .and_then(|b| parse_appdetails(appid, &b).ok().flatten())
            .and_then(|d| d.header_image)
            .filter(|u| http::is_steam_image_url(u))
    };
    store()
        .or_else(details)
        .unwrap_or_else(|| http::thumb_url(appid))
}

/// GetItems 已回應，但沒有這一款可用的資料：要改用 appdetails 與 GetAppReviews。
/// 舊版會把暫時的錯誤代碼也當成查無存進快取，所以解析不了的內容也算。
pub(super) fn store_item_missing(cache: &Cache, appid: u32) -> bool {
    matches!(
        cache.body(appid, Source::StoreItems),
        Ok(Some(b)) if !matches!(parse_store_item(&b), Ok(Some(_)))
    )
}

/// 商店資料（縮圖網址也從這裡來）的來源。
pub(super) fn is_details(src: Source) -> bool {
    matches!(src, Source::StoreItems | Source::AppDetails)
}

/// 解析得了才算成功，存進快取的一定是讀得懂的內容。回傳回應裡有沒有這一款（false 是查無）。
pub(super) fn validate(src: Source, appid: u32, body: &str) -> Result<bool, FetchError> {
    match src {
        Source::StoreItems | Source::Price => parse_store_item(body).map(|s| s.is_some()),
        Source::AppDetails => parse_appdetails(appid, body).map(|d| d.is_some()),
        Source::Reviews => parse_reviews(body).map(|_| true),
        Source::TagListZh | Source::TagListEn => parse_tag_list(body).map(|_| true),
        Source::Wishlist => parse_wishlist(body).map(|_| true),
        // 空的清單是「沒有成就」，不是查無。
        Source::Achievements(_) | Source::AchievementsPrivate(_) => {
            parse_player_achievements(body).map(|_| true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_rig::{portal_cache, put};
    use super::*;

    #[test]
    fn thumb_download_url_prefers_header_image() {
        let c = portal_cache();
        assert_eq!(
            thumb_download_url(&c, 620),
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
            // 分段寫才不會被 check-privacy 當成 email。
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
            put(&c, appid, Source::AppDetails, &body, now_secs());
            let want = if *trusted {
                (*url).to_string()
            } else {
                http::thumb_url(appid)
            };
            assert_eq!(thumb_download_url(&c, appid), want, "{url}");
        }
    }

    #[test]
    fn thumb_download_url_falls_back_to_cdn() {
        let c = Cache::open_in_memory().unwrap();
        assert_eq!(thumb_download_url(&c, 10), http::thumb_url(10));
        let fail = r#"{"11":{"success":false}}"#;
        put(&c, 11, Source::AppDetails, fail, now_secs());
        assert_eq!(thumb_download_url(&c, 11), http::thumb_url(11));
        // 不是 https 的網址不用。
        let odd =
            r#"{"12":{"success":true,"data":{"name":"X","header_image":"file:///C:/x.jpg"}}}"#;
        put(&c, 12, Source::AppDetails, odd, now_secs());
        assert_eq!(thumb_download_url(&c, 12), http::thumb_url(12));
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
}
