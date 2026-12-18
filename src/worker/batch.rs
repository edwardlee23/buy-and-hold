//! 逐款處理：商店資料、評價與價格（GetItems 批次）。

use super::source::{
    Step, is_details, known_empty, source_kind, source_step, source_url, store_item_missing,
    validate,
};
use super::thumbs::ThumbStep;
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::split_store_items;
use crate::i18n::Lang;
use crate::t;

/// GetItems 一次最多查幾款。
const STORE_BATCH: usize = 50;
/// 每個 appid 依序處理的來源。AppDetails 與 Reviews 只在 GetItems 查無這一款時才抓（備援）。
const SOURCES: [fn(Lang) -> Source; 3] = [Source::StoreItems, Source::AppDetails, Source::Reviews];

/// 處理一個 appid 的結果。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// 本批算完成（含因網路錯誤而本次執行略過）。
    Finished,
    /// 有來源因主機暫停而延後；progressed 表示仍有抓到或寫入東西。
    Deferred { progressed: bool },
}

/// 一次 GetItems 批次請求的結果。
#[derive(Debug, PartialEq, Eq)]
enum BatchStep {
    /// 已寫入（或記下失敗）；progressed 表示至少寫進一筆。
    Done { progressed: bool },
    /// 主機限流：這一款延後。
    RateLimited,
    /// 網路錯誤：這一批先略過，等網路恢復再試。
    NetworkFailed,
}

/// 記下被延後的主機（不重複）。
fn block_on(hosts: &mut Vec<String>, host: &str) {
    if !hosts.iter().any(|h| h == host) {
        hosts.push(host.to_string());
    }
}

impl Worker {
    /// 處理一個 appid：主機暫停中或回 429 的來源留待下一輪；網路錯誤則先略過此 appid。
    /// Everything is asked for, and stored, in the language of the queue at the start.
    pub(super) fn process(&mut self, appid: u32) -> Outcome {
        let lang = self.lang;
        self.net_failed.remove(&appid);
        // 只剩連不上的主機時不留在佇列：照常處理會改放進 net_failed，才不會每秒醒來一次。
        if let Some(hosts) = self.blocked.get(&appid)
            && hosts.iter().any(|h| self.http.host_paused(h))
            && hosts
                .iter()
                .all(|h| self.http.host_paused(h) || self.down_hosts.contains(h))
        {
            return Outcome::Deferred { progressed: false };
        }
        self.blocked.remove(&appid);
        let mut blocked_hosts = Vec::new();
        // 商店資料延後時縮圖也要等它（網址從商店資料來）：記下造成延後的主機。
        let mut details_wait: Option<String> = None;
        let mut progressed = false;
        for of in SOURCES {
            let src = of(lang);
            if matches!(src, Source::AppDetails(_) | Source::Reviews(_))
                && (!store_item_missing(&self.cache, appid, lang)
                    || known_empty(&self.cache, appid, of, lang))
            {
                continue;
            }
            let url = source_url(src, appid);
            let cached = match self.cache.get(appid, src, now_secs()) {
                Ok(c) => c,
                Err(e) => {
                    self.report_cache_read(&e);
                    continue;
                }
            };
            match source_step(&cached, self.http.is_paused(&url)) {
                Step::Skip => continue,
                Step::Defer => {
                    block_on(&mut blocked_hosts, &host_of(&url));
                    if is_details(src) {
                        details_wait.get_or_insert_with(|| host_of(&url));
                    }
                    continue;
                }
                Step::Fetch => {}
            }
            if self.skip_down_host(&url, appid) {
                return Outcome::Finished;
            }
            if matches!(src, Source::StoreItems(_)) {
                match self.fetch_batch(src, appid) {
                    BatchStep::Done { progressed: p } => progressed |= p,
                    BatchStep::RateLimited => {
                        block_on(&mut blocked_hosts, &host_of(&url));
                        details_wait.get_or_insert_with(|| host_of(&url));
                    }
                    BatchStep::NetworkFailed => return Outcome::Finished,
                }
                continue;
            }
            let fetched = self.http.get_text(&url);
            self.note_response(&url, &fetched);
            let result =
                fetched.and_then(|body| validate(src, appid, &body).map(|found| (body, found)));
            let stored = match result {
                Ok((body, found)) => self.store(appid, src, &body, found, now_secs()),
                Err(FetchError::RateLimited) => {
                    block_on(&mut blocked_hosts, &host_of(&url));
                    if is_details(src) {
                        details_wait.get_or_insert_with(|| host_of(&url));
                    }
                    continue;
                }
                Err(e @ FetchError::Network(_)) => {
                    self.network_failed(&url, &[appid], &e);
                    return Outcome::Finished;
                }
                Err(e) => {
                    self.report_fetch(source_kind(src), e);
                    self.cache.put_failed(appid, src, now_secs())
                }
            };
            match stored {
                Ok(()) => {
                    progressed = true;
                    self.send(Event::AppUpdated(appid));
                }
                Err(e) => self.report_cache_write(&e),
            }
        }
        if self.price_ids.contains(&appid) {
            match self.price_step(appid) {
                BatchStep::Done { progressed: p } => progressed |= p,
                BatchStep::RateLimited => {
                    block_on(
                        &mut blocked_hosts,
                        &host_of(&source_url(Source::Price(self.price_region), appid)),
                    );
                }
                BatchStep::NetworkFailed => return Outcome::Finished,
            }
        }
        match self.fetch_thumb(appid, lang, details_wait) {
            ThumbStep::Done => {}
            ThumbStep::Deferred(host) => block_on(&mut blocked_hosts, &host),
            ThumbStep::NetworkFailed if blocked_hosts.is_empty() => return Outcome::Finished,
            // 還有延後的來源：留在佇列裡，不放進 net_failed；記下縮圖主機，才會定期試探。
            ThumbStep::NetworkFailed => {
                if let Some(host) = self.net_failed.remove(&appid) {
                    block_on(&mut blocked_hosts, &host);
                }
            }
        }
        if blocked_hosts.is_empty() {
            Outcome::Finished
        } else {
            self.blocked.insert(appid, blocked_hosts);
            Outcome::Deferred { progressed }
        }
    }

    /// 這一款加上佇列中同樣缺 src 資料（沒有或過期）的款，最多 STORE_BATCH 款。
    /// 新鮮、近期失敗、因網路錯誤略過或讀不到快取的不放進來；價格只放 price_ids 裡的。
    fn batch_for(&self, src: Source, first: u32) -> Vec<u32> {
        let now = now_secs();
        let mut batch = vec![first];
        for id in self.queue.iter() {
            if batch.len() >= STORE_BATCH {
                break;
            }
            if batch.contains(&id)
                || self.net_failed.contains_key(&id)
                || (matches!(src, Source::Price(_)) && !self.price_ids.contains(&id))
            {
                continue;
            }
            if matches!(
                self.cache.get(id, src, now),
                Ok(Cached::Missing | Cached::Stale(_))
            ) {
                batch.push(id);
            }
        }
        batch
    }

    /// 價格：快取沒有或過期才抓（和其他款一起批次查）；主機暫停中延後。
    fn price_step(&mut self, appid: u32) -> BatchStep {
        let src = Source::Price(self.price_region);
        let url = source_url(src, appid);
        let cached = match self.cache.get(appid, src, now_secs()) {
            Ok(c) => c,
            Err(e) => {
                self.report_cache_read(&e);
                return BatchStep::Done { progressed: false };
            }
        };
        match source_step(&cached, self.http.is_paused(&url)) {
            Step::Skip => BatchStep::Done { progressed: false },
            Step::Defer => BatchStep::RateLimited,
            Step::Fetch if self.skip_down_host(&url, appid) => BatchStep::NetworkFailed,
            Step::Fetch => self.fetch_batch(src, appid),
        }
    }

    /// 存一款抓到的回應；found 是回應裡有沒有這一款（見 validate）。查無但快取已有資料時
    /// 留著舊資料，只更新檢查時間。價格的抓取時間會顯示在介面並記進價格紀錄，不能變成現在，
    /// 所以改記失敗時間（1 天後再查）。
    fn store(
        &self,
        appid: u32,
        src: Source,
        body: &str,
        found: bool,
        now: i64,
    ) -> rusqlite::Result<()> {
        let old = if found {
            None
        } else {
            let old = self.cache.body(appid, src)?;
            old.filter(|b| matches!(validate(src, appid, b), Ok(true)))
        };
        match old {
            Some(_) if matches!(src, Source::Price(_)) => self.cache.put_failed(appid, src, now),
            Some(old) => self.cache.put_ok(appid, src, &old, now),
            None => self.cache.put_ok(appid, src, body, now),
        }
    }

    /// 一次 GetItems 查一批（src 為 StoreItems 或 Price），每款各自存進快取。回應裡沒有、
    /// 或解析不了的款記失敗（1 天後重試）；整批失敗（HTTP 錯誤、回應看不懂）則每款都記失敗。
    /// 網路錯誤時整批都先略過，不讓同批的其他款各自再送一次。
    fn fetch_batch(&mut self, src: Source, appid: u32) -> BatchStep {
        let batch = self.batch_for(src, appid);
        let url = match src {
            Source::StoreItems(lang) => http::store_items_url(&batch, lang),
            Source::Price(region) => http::price_items_url(&batch, region),
            // Only the two above are asked for in batches.
            _ => return BatchStep::Done { progressed: false },
        };
        let fetched = self.http.get_text(&url);
        self.note_response(&url, &fetched);
        let items = match fetched.and_then(|body| split_store_items(&body)) {
            Ok(items) => items,
            Err(FetchError::RateLimited) => return BatchStep::RateLimited,
            Err(e @ FetchError::Network(_)) => {
                self.network_failed(&url, &batch, &e);
                return BatchStep::NetworkFailed;
            }
            Err(e) => {
                self.report_fetch(source_kind(src), e);
                Vec::new()
            }
        };
        let now = now_secs();
        let mut progressed = false;
        let mut no_data = 0;
        for id in batch {
            let body = items
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, b)| (b.as_str(), validate(src, id, b)));
            if !matches!(body, Some((_, Ok(_)))) {
                no_data += 1;
            }
            let stored = match body {
                Some((b, Ok(found))) => self.store(id, src, b, found, now),
                // 從來沒有資料的款留下這個回應，才會改抓備援；抓取時間填 0，1 天後照樣重查。
                Some((b, Err(_)))
                    if matches!(src, Source::StoreItems(_))
                        && matches!(self.cache.body(id, src), Ok(None)) =>
                {
                    self.cache
                        .put_ok(id, src, b, 0)
                        .and_then(|()| self.cache.put_failed(id, src, now))
                }
                _ => self.cache.put_failed(id, src, now),
            };
            match stored {
                Ok(()) => {
                    progressed = true;
                    self.send(Event::AppUpdated(id));
                }
                Err(e) => self.report_cache_write(&e),
            }
        }
        if no_data > 0 {
            // 整批失敗時上面剛報過原因，同來源的冷卻會擋下這一則。
            self.report_fetch(source_kind(src), t!("fetch.batch_no_data", count = no_data));
        }
        BatchStep::Done { progressed }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::super::Job;
    use super::super::row::row_from_cache;
    use super::super::test_rig::{IMAGE, Rig, drain_queue, fx, put};
    use super::super::thumbs::save_thumb;
    use super::*;
    use crate::fetch::http::testing::Reply;
    use crate::i18n::with_lang;
    use crate::region::Region;
    use crate::thumbs::Picture;

    #[test]
    fn failed_cache_write_is_not_progress() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            // 過期的「查無此款」：GetItems 要重抓，appdetails 也要補抓。
            put(
                &r.w.cache,
                620,
                Source::StoreItems(Lang::ZhTw),
                r#"{"id":620,"success":0}"#,
                0,
            );
            // 評論被限流，這一款才會延後，progressed 才看得到。
            r.net.route("GetAppReviews", Reply::status(429));
            r.w.cache.fail_writes_for_test();
            assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
            // 兩個寫入點都真的試過寫入（GetItems 批次與 appdetails）。
            assert_eq!(r.net.calls_to("GetItems"), 1);
            assert_eq!(r.net.calls_to("api/appdetails"), 1);
            let evs = r.events();
            assert_eq!(
                Rig::errors_containing(&evs, "寫入快取失敗"),
                1,
                "同類錯誤只報一次"
            );
            assert!(!evs.contains(&Event::AppUpdated(620)), "沒寫進去就不算更新");
        });
    }

    #[test]
    fn app_blocked_on_paused_host_skips_cache_reads() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(429));
        // 只有 GetItems 一個來源，被限流時這一款沒有任何進展。
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        r.events();
        // 暫停期間再輪到它：不該再讀快取（讀了就會回報錯誤）。
        r.w.cache.fail_reads_for_test();
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        assert!(r.events().is_empty());
        assert_eq!(r.net.calls_to("GetItems"), 1);
    }

    #[test]
    fn store_4xx_is_reported() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::status(403));
        r.w.handle(Job::Refresh(Lang::ZhTw, (1..=120).collect()));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 3);
        assert!(Rig::errors_containing(&r.events(), "403") >= 1);
        assert_eq!(
            r.w.cache
                .get(120, Source::StoreItems(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::FailedRecently,
            "1 天內不重試的規則不變"
        );
    }

    #[test]
    fn fallback_source_4xx_is_reported() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            // 樣本裡 12345 是查無的款，會改抓 appdetails。
            r.net.route("api/appdetails", Reply::status(404));
            r.w.process(12345);
            assert_eq!(
                Rig::errors_containing(&r.events(), "抓取商店資料失敗：HTTP 錯誤：404"),
                1
            );
        });
    }

    #[test]
    fn parse_errors_are_reported() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("GetItems", Reply::ok("{壞掉"));
            r.w.process(620);
            assert_eq!(Rig::errors_containing(&r.events(), "解析失敗"), 1);
        });
    }

    /// 快取裡有 620 的完整資料（還新鮮）與舊縮圖，送出強制更新並取出這一款。
    fn force_one_with_old_data(r: &mut Rig) -> PathBuf {
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let body = &items.iter().find(|(id, _)| *id == 620).unwrap().1;
        put(
            &r.w.cache,
            620,
            Source::StoreItems(Lang::ZhTw),
            body,
            now_secs(),
        );
        let thumb = save_thumb(&r.w.thumbs_dir, 620, Picture::Of(Lang::ZhTw), b"old").unwrap();
        r.w.handle(Job::ForceOne(Lang::ZhTw, 620));
        assert_eq!(r.w.queue.pop(), Some(620));
        thumb
    }

    /// 舊的名稱、評價與縮圖都還在。
    fn assert_old_data_kept(r: &Rig, thumb: &Path) {
        let row = row_from_cache(&r.w.cache, 620, Lang::ZhTw, None, None);
        assert_eq!(row.name, "Portal 2");
        assert_eq!(row.review.map(|v| v.total), Some(1290));
        assert_eq!(std::fs::read(thumb).expect("舊縮圖應保留"), b"old");
    }

    #[test]
    fn force_update_offline_keeps_old_data_until_network_recovers() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        let thumb = force_one_with_old_data(&mut r);
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("GetItems"), 1, "新鮮的也要重抓");
        assert_eq!(Rig::errors_containing(&r.events(), "連線失敗"), 1);
        assert_old_data_kept(&r, &thumb);
        // 網路恢復後繼續做完這次強制更新，縮圖下載成功才換掉舊檔。
        let image = include_bytes!("../../assets/icon-16.png");
        r.serve_all_ok();
        r.net
            .route("header_tchinese.jpg", Reply::Status(200, image.to_vec()));
        r.w.probe_network();
        assert_eq!(r.w.queue.pop(), Some(620));
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("GetItems"), 2);
        assert_eq!(std::fs::read(&thumb).unwrap(), image);
        assert!(r.events().contains(&Event::ThumbReady(620, thumb)));
        // 這次強制更新已完成：之後不再重抓。
        r.w.process(620);
        assert_eq!(r.net.calls_to("GetItems"), 2);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
    }

    #[test]
    fn force_update_server_error_keeps_old_data_and_records_failure() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::status(500));
        let thumb = force_one_with_old_data(&mut r);
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(Rig::errors_containing(&r.events(), "500"), 1);
        assert_old_data_kept(&r, &thumb);
        assert_eq!(
            r.w.cache
                .get(620, Source::StoreItems(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::FailedRecently,
            "記下失敗，1 天內不自動重試"
        );
    }

    #[test]
    fn force_update_thumb_failure_keeps_old_thumb() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("steamstatic", Reply::status(500));
            let thumb = force_one_with_old_data(&mut r);
            assert_eq!(r.w.process(620), Outcome::Finished);
            assert_eq!(r.net.calls_to("steamstatic"), 1, "有舊縮圖也要重新下載");
            let evs = r.events();
            assert!(evs.contains(&Event::ThumbFailed(620)));
            assert_eq!(Rig::errors_containing(&evs, "縮圖"), 1);
            assert_old_data_kept(&r, &thumb);
            r.w.process(620);
            assert_eq!(r.net.calls_to("steamstatic"), 1, "失敗後不一直重試");
        });
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("steamstatic", Reply::status(500));
        force_one_with_old_data(&mut r);
        r.w.process(620);
        let want = "Could not update an image: HTTP error: 500 (still using the old one)";
        assert!(r.events().contains(&Event::Error(want.into())));
    }

    #[test]
    fn offline_batch_is_requested_once_then_recovers() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        let ids: Vec<u32> = (1..=120).collect();
        r.w.handle(Job::Refresh(Lang::ZhTw, ids.clone()));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 1, "主機連不上後不再送");
        assert_eq!(r.w.net_failed.len(), 120);
        assert_eq!(
            r.w.cache
                .get(50, Source::StoreItems(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::Missing,
            "斷線不記失敗"
        );
        // 網路恢復：試探成功後其餘的都帶回來。
        r.serve_all_ok();
        r.w.probe_network();
        drain_queue(&mut r);
        assert!(r.w.net_failed.is_empty());
        let mut asked: Vec<u32> = store_calls(&r)[1..].concat();
        asked.sort_unstable();
        assert_eq!(asked, ids, "每款都重抓一次");
    }

    /// GetItems 網址裡依序列出的 appid。
    fn ids_in(url: &str) -> Vec<u32> {
        url.split("%22appid%22%3A")
            .skip(1)
            .map(|s| {
                let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap()
            })
            .collect()
    }

    fn store_calls(r: &Rig) -> Vec<Vec<u32>> {
        r.net
            .calls
            .borrow()
            .iter()
            .filter(|u| u.contains("GetItems"))
            .map(|u| ids_in(u))
            .collect()
    }

    const PRICE_URL: &str = "%22data_request%22%3A%7B%7D";

    fn price_calls(r: &Rig) -> Vec<Vec<u32>> {
        r.net
            .calls
            .borrow()
            .iter()
            .filter(|u| u.contains(PRICE_URL))
            .map(|u| ids_in(u))
            .collect()
    }

    #[test]
    fn prices_only_for_requested_apps_in_one_batch() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net
            .route(PRICE_URL, Reply::ok(fx!("price_items_ok.json")));
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![400, 620, 570, 730]));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400, 620, 570]));
        drain_queue(&mut r);
        assert_eq!(price_calls(&r), [vec![400, 620, 570]], "730 沒要價格");
        let now = now_secs();
        assert!(matches!(
            r.w.cache.get(400, Source::Price(Region::Tw), now).unwrap(),
            Cached::Fresh(_)
        ));
        assert_eq!(
            r.w.cache.get(730, Source::Price(Region::Tw), now).unwrap(),
            Cached::Missing
        );
        assert!(r.events().contains(&Event::AppUpdated(570)));
    }

    #[test]
    fn fresh_prices_are_not_refetched_and_empty_set_fetches_none() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net
            .route(PRICE_URL, Reply::ok(fx!("price_items_ok.json")));
        let now = now_secs();
        put(
            &r.w.cache,
            400,
            Source::Price(Region::Tw),
            "{}",
            now - 3_600,
        );
        put(
            &r.w.cache,
            620,
            Source::Price(Region::Tw),
            "{}",
            now - 7 * 3_600,
        );
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400, 620]));
        drain_queue(&mut r);
        assert_eq!(price_calls(&r), [vec![620]], "6 小時內的不重抓");
        // 改選其他清單：送空的一組，之後不再抓任何價格。
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, Vec::new()));
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![570, 999]));
        drain_queue(&mut r);
        assert_eq!(price_calls(&r).len(), 1);
    }

    #[test]
    fn price_failure_is_not_retried_for_a_day() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(PRICE_URL, Reply::status(500));
        for _ in 0..2 {
            r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400]));
            drain_queue(&mut r);
        }
        assert_eq!(price_calls(&r).len(), 1);
    }

    #[test]
    fn price_rate_limit_defers_app() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(PRICE_URL, Reply::status(429));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400]));
        assert_eq!(r.w.queue.pop(), Some(400));
        assert!(matches!(r.w.process(400), Outcome::Deferred { .. }));
        assert_eq!(
            r.w.cache
                .get(400, Source::Price(Region::Tw), now_secs())
                .unwrap(),
            Cached::Missing,
            "限流不記失敗"
        );
    }

    /// 像主迴圈那樣處理佇列，直到做完或全部延後。
    fn one_round(r: &mut Rig) {
        r.w.queue.reset_stall();
        while !r.w.queue.all_deferred() {
            let Some(id) = r.w.queue.pop() else { return };
            match r.w.process(id) {
                Outcome::Finished => {
                    r.w.queue.finish();
                }
                Outcome::Deferred { progressed } => r.w.queue.defer(id, progressed),
            }
        }
    }

    /// 這些款的商店資料都是新鮮的。
    fn rig_with_fresh_store_items(ids: &[u32]) -> Rig {
        let r = Rig::new();
        for id in ids {
            let body = format!(r#"{{"id":{id},"success":1,"name":"N","type":0}}"#);
            put(
                &r.w.cache,
                *id,
                Source::StoreItems(Lang::ZhTw),
                &body,
                now_secs(),
            );
        }
        r
    }

    /// 價格這一路也一樣：主機連不上時只送一次請求。
    #[test]
    fn prices_ask_down_host_once() {
        let ids: Vec<u32> = (1..=120).collect();
        let mut r = rig_with_fresh_store_items(&ids);
        r.net.route("GetItems", Reply::Network);
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, ids));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 1);
    }

    /// 圖片主機連不上時，被限流延後的價格仍在暫停結束後一次補齊。
    #[test]
    fn deferred_prices_survive_down_image_host() {
        let ids: Vec<u32> = (1..=40).collect();
        let mut r = rig_with_fresh_store_items(&ids);
        r.net.route("steamstatic", Reply::Network);
        r.net.route(PRICE_URL, Reply::status(429));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, ids.clone()));
        one_round(&mut r);
        assert_eq!(price_calls(&r).len(), 1);

        r.clock.advance(std::time::Duration::from_secs(61));
        let items: Vec<String> = ids
            .iter()
            .map(|id| format!(r#"{{"id":{id},"success":1,"is_free":true}}"#))
            .collect();
        let body = format!(r#"{{"response":{{"store_items":[{}]}}}}"#, items.join(","));
        r.net.route(PRICE_URL, Reply::ok(&body));
        one_round(&mut r);
        assert_eq!(price_calls(&r).len(), 2, "一個批次補齊");
        for id in &ids {
            let price =
                r.w.cache
                    .get(*id, Source::Price(Region::Tw), now_secs())
                    .unwrap();
            assert!(matches!(price, Cached::Fresh(_)), "{id}");
        }
        assert_eq!(r.w.net_failed.len(), 40, "縮圖仍等圖片主機恢復");
        assert_eq!(r.net.calls_to("steamstatic"), 1);
    }

    #[test]
    fn store_batch_only_takes_queued_apps_missing_or_stale() {
        let mut r = Rig::new();
        r.serve_all_ok();
        let now = now_secs();
        put(&r.w.cache, 2, Source::StoreItems(Lang::ZhTw), "{}", now);
        put(
            &r.w.cache,
            3,
            Source::StoreItems(Lang::ZhTw),
            "{}",
            now - 8 * 86_400,
        );
        r.w.cache
            .put_failed(4, Source::StoreItems(Lang::ZhTw), now)
            .unwrap();
        r.w.net_failed.insert(6, "x".into());
        r.w.queue.merge(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(r.w.queue.pop(), Some(1));
        r.w.process(1);
        // 2 新鮮、4 一天內失敗過、6 網路錯誤略過：都不放進批次；3 過期、5 沒資料要放。
        assert_eq!(store_calls(&r), [vec![1, 3, 5]]);
    }

    #[test]
    fn store_batch_has_no_duplicates_and_caps_size() {
        let mut r = Rig::new();
        r.serve_all_ok();
        let ids: Vec<u32> = (1..=120).collect();
        r.w.queue.merge(&ids);
        r.w.queue.merge(&[1]);
        r.w.process(1);
        let calls = store_calls(&r);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].len(), STORE_BATCH);
        assert_eq!(
            calls[0],
            (1..=50).collect::<Vec<u32>>(),
            "依佇列順序、不重複"
        );
    }

    #[test]
    fn store_batch_stores_each_app_and_marks_absent_failed() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.w.queue.merge(&[323_180, 777]);
        assert_eq!(r.w.process(620), Outcome::Finished);
        let now = now_secs();
        let get = |id| {
            r.w.cache
                .get(id, Source::StoreItems(Lang::ZhTw), now)
                .unwrap()
        };
        assert!(matches!(get(620), Cached::Fresh(_)));
        assert!(matches!(get(323_180), Cached::Fresh(_)));
        assert_eq!(get(777), Cached::FailedRecently, "回應裡沒有的款記失敗");
        let evs = r.events();
        for id in [620, 323_180, 777] {
            assert!(evs.contains(&Event::AppUpdated(id)), "{id} 要通知 UI");
        }
        // 輪到同批的其他款時不再查 GetItems。
        assert_eq!(r.w.queue.pop(), Some(323_180));
        r.w.process(323_180);
        assert_eq!(r.net.calls_to("GetItems"), 1);
        let row = row_from_cache(&r.w.cache, 323_180, Lang::ZhTw, None, None);
        assert_eq!(row.kind.as_deref(), Some("music"));
    }

    #[test]
    fn store_items_used_without_appdetails_or_reviews_requests() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("api/appdetails"), 0);
        assert_eq!(r.net.calls_to("GetAppReviews"), 0);
        assert_eq!(r.net.calls_to("GetNewsForApp"), 0, "不再抓新聞");
        assert_eq!(r.net.calls_to("steamspy"), 0, "不再抓 SteamSpy");
    }

    #[test]
    fn store_item_not_found_falls_back_to_appdetails_and_reviews() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(12345), Outcome::Finished);
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(r.net.calls_to("GetAppReviews"), 1);
        // appdetails 樣本是 620 的，對 12345 解析不到；重點是備援有送出、有記錄。
        let now = now_secs();
        assert_ne!(
            r.w.cache
                .get(12345, Source::Reviews(Lang::ZhTw), now)
                .unwrap(),
            Cached::Missing
        );
    }

    /// 回應少了某些款時說出款數；整批失敗已經回報過原因，不再多報一則。
    #[test]
    fn batch_reports_how_many_apps_got_no_data() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net
                .route("GetItems", Reply::ok(r#"{"response":{"store_items":[]}}"#));
            r.w.handle(Job::Refresh(Lang::ZhTw, (1..=50).collect()));
            drain_queue(&mut r);
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "商店資料失敗"), 1);
            assert_eq!(Rig::errors_containing(&evs, "50 款"), 1);

            let mut r = Rig::new();
            r.net.route("GetItems", Reply::status(500));
            r.w.process(1);
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "商店資料失敗"), 1);
            assert_eq!(Rig::errors_containing(&evs, "500"), 1);
        });
    }

    /// GetItems 對一款回 success 為 code、沒有其他內容的回應。
    fn only_code(appid: u32, code: u32) -> Reply {
        Reply::ok(&format!(
            r#"{{"response":{{"store_items":[{{"id":{appid},"success":{code}}}]}}}}"#
        ))
    }

    /// 遊戲下架，或商店暫時出錯，都不能蓋掉已有的名稱、評價、標籤與發行日。
    #[test]
    fn store_item_gone_or_failing_keeps_old_data() {
        let items = split_store_items(fx!("store_items_ok.json")).unwrap();
        let old = &items.iter().find(|(id, _)| *id == 620).unwrap().1;
        for (code, gone) in [(8, true), (9, true), (15, true), (2, false), (84, false)] {
            let mut r = Rig::new();
            r.net
                .route("api/appdetails", Reply::ok(r#"{"620":{"success":false}}"#));
            r.net.route("GetItems", only_code(620, code));
            let now = now_secs();
            put(
                &r.w.cache,
                620,
                Source::StoreItems(Lang::ZhTw),
                old,
                now - 8 * 86_400,
            );
            assert_eq!(r.w.process(620), Outcome::Finished);
            let row = row_from_cache(&r.w.cache, 620, Lang::ZhTw, None, None);
            assert_eq!(row.name, "Portal 2", "{code}");
            assert_eq!(row.review.map(|v| v.total), Some(1290), "{code}");
            assert_eq!(row.tags.len(), 3, "{code}");
            assert_eq!(row.release_ts, Some(1_303_186_800), "{code}");
            let want = if gone {
                Cached::Fresh(old.clone())
            } else {
                Cached::FailedRecently
            };
            let got =
                r.w.cache
                    .get(620, Source::StoreItems(Lang::ZhTw), now_secs())
                    .unwrap();
            assert_eq!(got, want, "{code}：查無只更新檢查時間，其他記為失敗");
        }
    }

    #[test]
    fn appdetails_gone_keeps_old_data() {
        let mut r = Rig::new();
        r.net
            .route("api/appdetails", Reply::ok(r#"{"620":{"success":false}}"#));
        let now = now_secs();
        let gone = r#"{"id":620,"success":15}"#;
        put(&r.w.cache, 620, Source::StoreItems(Lang::ZhTw), gone, now);
        let old = fx!("appdetails_ok.json");
        put(
            &r.w.cache,
            620,
            Source::AppDetails(Lang::ZhTw),
            old,
            now - 31 * 86_400,
        );
        r.w.process(620);
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(
            row_from_cache(&r.w.cache, 620, Lang::ZhTw, None, None).name,
            "Portal 2"
        );
        assert_eq!(
            r.w.cache
                .get(620, Source::AppDetails(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::Fresh(old.into())
        );
    }

    /// 舊價格留著；抓取時間會顯示在介面並記進價格紀錄，不能變成現在。
    #[test]
    fn price_gone_or_failing_keeps_old_price_and_its_time() {
        for code in [15, 2] {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route(PRICE_URL, only_code(400, code));
            let at = now_secs() - 7 * 3_600;
            let old = r#"{"id":400,"success":1,"is_free":true}"#;
            put(&r.w.cache, 400, Source::Price(Region::Tw), old, at);
            r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400]));
            drain_queue(&mut r);
            assert_eq!(price_calls(&r).len(), 1);
            let cache = &r.w.cache;
            assert_eq!(
                cache
                    .body(400, Source::Price(Region::Tw))
                    .unwrap()
                    .as_deref(),
                Some(old),
                "{code}"
            );
            assert_eq!(
                cache.fetched_at(400, Source::Price(Region::Tw)).unwrap(),
                Some(at)
            );
            assert_eq!(
                cache
                    .get(400, Source::Price(Region::Tw), now_secs())
                    .unwrap(),
                Cached::FailedRecently,
                "{code}：1 天後再查"
            );
        }
    }

    /// 強制更新沒抓到新價格時，舊價格與它的抓取時間都和更新前相同。
    #[test]
    fn failed_force_update_keeps_price_and_its_time() {
        for fail in [Reply::Network, Reply::status(500)] {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route(PRICE_URL, fail);
            let at = now_secs() - 3_600;
            let old = r#"{"id":7,"success":1,"is_free":true}"#;
            put(&r.w.cache, 7, Source::Price(Region::Tw), old, at);
            r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![7]));
            drain_queue(&mut r);
            assert_eq!(price_calls(&r).len(), 0, "還新鮮");
            r.w.handle(Job::ForceOne(Lang::ZhTw, 7));
            drain_queue(&mut r);
            assert_eq!(price_calls(&r).len(), 1, "強制重抓");
            let cache = &r.w.cache;
            assert_eq!(
                cache.body(7, Source::Price(Region::Tw)).unwrap().as_deref(),
                Some(old)
            );
            assert_eq!(
                cache.fetched_at(7, Source::Price(Region::Tw)).unwrap(),
                Some(at)
            );
        }
    }

    /// 從來沒有商店資料的款，不論代碼是什麼都改抓備援；暫時的錯誤 1 天後會重查 GetItems。
    #[test]
    fn app_without_data_falls_back_for_any_code() {
        for code in [15, 2] {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("GetItems", only_code(620, code));
            r.w.process(620);
            assert_eq!(r.net.calls_to("api/appdetails"), 1, "{code}");
            assert_eq!(r.net.calls_to("GetAppReviews"), 1, "{code}");
            assert_eq!(
                row_from_cache(&r.w.cache, 620, Lang::ZhTw, None, None).name,
                "Portal 2",
                "{code}"
            );
            let tomorrow = now_secs() + 86_401;
            let later =
                r.w.cache
                    .get(620, Source::StoreItems(Lang::ZhTw), tomorrow)
                    .unwrap();
            assert_eq!(matches!(later, Cached::Stale(_)), code == 2, "{later:?}");
        }
    }

    /// 舊版把 success 是 2 之類的回應當成查無存進快取：照樣改抓備援。
    #[test]
    fn cached_failure_code_from_old_version_still_falls_back() {
        let mut r = Rig::new();
        r.serve_all_ok();
        let old = r#"{"id":620,"success":2}"#;
        put(
            &r.w.cache,
            620,
            Source::StoreItems(Lang::ZhTw),
            old,
            now_secs(),
        );
        r.w.process(620);
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(
            row_from_cache(&r.w.cache, 620, Lang::ZhTw, None, None).name,
            "Portal 2"
        );
    }

    #[test]
    fn store_batch_duplicate_ids_use_first_item() {
        let mut r = Rig::new();
        let body = r#"{"response":{"store_items":[
            {"id":5,"success":1,"name":"First","type":0},
            {"id":5,"success":1,"name":"Second","type":4}
        ]}}"#;
        r.net.route("GetItems", Reply::ok(body));
        r.w.process(5);
        let row = row_from_cache(&r.w.cache, 5, Lang::ZhTw, None, None);
        assert_eq!(row.name, "First");
        assert_eq!(row.kind.as_deref(), Some("game"));
        assert_eq!(r.net.calls_to("GetItems"), 1);
    }

    #[test]
    fn store_batch_failure_marks_every_app_failed() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(500));
        r.w.queue.merge(&[2]);
        assert_eq!(r.w.process(1), Outcome::Finished);
        let now = now_secs();
        for id in [1, 2] {
            assert_eq!(
                r.w.cache
                    .get(id, Source::StoreItems(Lang::ZhTw), now)
                    .unwrap(),
                Cached::FailedRecently,
                "{id}"
            );
        }
        // 一天內不再重查，也不改抓備援。
        r.w.process(2);
        assert_eq!(r.net.calls_to("GetItems"), 1);
        assert_eq!(r.net.calls_to("api/appdetails"), 0);
    }

    #[test]
    fn games_without_data_are_counted_in_both_languages() {
        for (lang, count, want) in [
            (
                Lang::En,
                1,
                "Could not fetch the store data: there was no data for 1 game in this batch; \
                 the next try is in a day",
            ),
            (
                Lang::En,
                2,
                "Could not fetch the store data: there was no data for 2 games in this batch; \
                 the next try is in a day",
            ),
            (
                Lang::ZhTw,
                1,
                "抓取商店資料失敗：這一批有 1 款沒有拿到資料，1 天內不重試",
            ),
            (
                Lang::ZhTw,
                2,
                "抓取商店資料失敗：這一批有 2 款沒有拿到資料，1 天內不重試",
            ),
        ] {
            with_lang(lang, || {
                let mut r = Rig::new();
                r.net
                    .route("GetItems", Reply::ok(r#"{"response":{"store_items":[]}}"#));
                r.w.handle(Job::Refresh(Lang::ZhTw, (1..=count).collect()));
                drain_queue(&mut r);
                assert_eq!(Rig::errors_containing(&r.events(), want), 1);
            });
        }
        // Nothing is reported for 0 games.
        let mut r = Rig::new();
        r.serve_all_ok();
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![620]));
        drain_queue(&mut r);
        assert_eq!(Rig::errors_containing(&r.events(), ""), 0);
    }

    fn portal(lang: Lang) -> String {
        let name = lang.code();
        format!(
            r#"{{"response":{{"store_items":[{{"id":620,"success":1,"name":"{name}","assets":
            {{"asset_url_format":"steam/apps/620/${{FILENAME}}?t=1","header":"ab/header.jpg"}}}}]}}}}"#
        )
    }

    fn name_in(r: &Rig, lang: Lang) -> String {
        row_from_cache(&r.w.cache, 620, lang, None, None).name
    }

    #[test]
    fn rate_limited_reviews_do_not_hold_up_the_cover() {
        let mut r = Rig::new();
        let now = now_secs();
        let gone = r#"{"id":620,"success":15}"#;
        put(&r.w.cache, 620, Source::StoreItems(Lang::ZhTw), gone, now);
        let details = fx!("appdetails_ok.json");
        put(
            &r.w.cache,
            620,
            Source::AppDetails(Lang::ZhTw),
            details,
            now,
        );
        r.net.route("GetAppReviews", Reply::status(429));
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.process(620);
        assert_eq!(r.net.calls_to("GetAppReviews"), 1);
        let evs = r.events();
        assert!(
            evs.iter().any(|e| matches!(e, Event::ThumbReady(620, _))),
            "the cover's address is in the store data: {evs:?}"
        );
    }

    #[test]
    fn a_new_language_is_fetched_once_and_the_old_one_is_kept() {
        let mut r = Rig::new();
        for lang in [Lang::ZhTw, Lang::De] {
            r.net.route(lang.steam(), Reply::ok(&portal(lang)));
        }
        r.net
            .route("header.jpg", Reply::Status(200, IMAGE.to_vec()));
        let show = |r: &mut Rig, lang| r.w.handle(Job::Refresh(lang, vec![620]));
        show(&mut r, Lang::ZhTw);
        drain_queue(&mut r);
        show(&mut r, Lang::De);
        assert_eq!(name_in(&r, Lang::De), "zh-TW", "until German is there");
        drain_queue(&mut r);
        assert_eq!(name_in(&r, Lang::De), "de");
        assert_eq!(name_in(&r, Lang::ZhTw), "zh-TW");
        for lang in [Lang::ZhTw, Lang::De] {
            show(&mut r, lang);
            drain_queue(&mut r);
        }
        let calls = r.net.calls.borrow();
        assert_eq!(
            calls.len(),
            3,
            "two store requests and one shared cover: {calls:?}"
        );
    }

    #[test]
    fn a_failure_in_one_language_hides_nothing_of_another() {
        let mut r = Rig::new();
        r.net.route("tchinese", Reply::ok(&portal(Lang::ZhTw)));
        r.net.route("german", Reply::status(500));
        for lang in [Lang::De, Lang::ZhTw, Lang::De] {
            r.w.handle(Job::Refresh(lang, vec![620]));
            drain_queue(&mut r);
        }
        assert_eq!(name_in(&r, Lang::De), "zh-TW");
        assert_eq!(r.net.calls_to("german"), 1, "the next try is a day later");
        assert_eq!(r.net.calls_to("tchinese"), 1);
    }

    /// The store items of a game that GetItems does not have are asked for in each language, the
    /// second sources only when there is something to translate.
    #[test]
    fn second_sources_are_asked_only_for_games_with_texts() {
        for (details, reviews, german) in [
            (
                r#"{"9":{"success":false}}"#,
                r#"{"response":{"query_summary":{"total_reviews":0}}}"#,
                0,
            ),
            (
                r#"{"9":{"success":true,"data":{"name":"N"}}}"#,
                fx!("reviews_ok.json"),
                2,
            ),
        ] {
            let mut r = Rig::new();
            let gone = r#"{"response":{"store_items":[{"id":9,"success":15}]}}"#;
            r.net.route("GetItems", Reply::ok(gone));
            r.net.route("api/appdetails", Reply::ok(details));
            r.net.route("GetAppReviews", Reply::ok(reviews));
            let second = |r: &Rig| r.net.calls_to("appdetails") + r.net.calls_to("GetAppReviews");
            for (lang, want) in [(Lang::ZhTw, 2), (Lang::De, 2 + german)] {
                r.w.handle(Job::Refresh(lang, vec![9]));
                drain_queue(&mut r);
                assert_eq!(second(&r), want, "{lang:?} {details}");
            }
            assert_eq!(r.net.calls_to("GetItems"), 2);
        }
    }

    #[test]
    fn a_change_of_language_drops_what_waits_for_the_old_one() {
        let mut r = Rig::new();
        r.w.handle(Job::Refresh(Lang::ZhTw, (1..=100).collect()));
        r.w.net_failed.insert(5, "host".into());
        r.w.thumb_failed.insert(6);
        r.events();
        r.w.handle(Job::Refresh(Lang::De, vec![7]));
        let evs = r.events();
        assert!(
            evs.contains(&Event::Progress { done: 0, total: 0 }),
            "{evs:?}"
        );
        assert_eq!(r.w.queue.iter().collect::<Vec<_>>(), [7]);
        assert!(r.w.net_failed.is_empty() && r.w.thumb_failed.is_empty());
        // The same language again drops nothing.
        r.w.thumb_failed.insert(6);
        r.w.handle(Job::ForceOne(Lang::De, 8));
        r.w.handle(Job::Prices(Lang::De, Region::Tw, vec![9]));
        assert_eq!(r.w.queue.iter().count(), 3);
        assert!(r.w.thumb_failed.contains(&6));
        r.w.handle(Job::Prices(Lang::Ja, Region::Tw, vec![10]));
        assert_eq!(r.w.queue.iter().collect::<Vec<_>>(), [10]);
        r.w.handle(Job::ForceOne(Lang::En, 11));
        assert_eq!(r.w.queue.iter().collect::<Vec<_>>(), [11]);
        r.w.queue.pop();
        r.w.queue.finish();
        r.events();
        r.w.handle(Job::TagNames(Lang::Ko));
        assert!(r.events().is_empty(), "nothing was waiting");
        assert_eq!(r.w.lang, Lang::Ko);
    }

    /// A price has no language: the same record serves all, and is not asked for again.
    #[test]
    fn prices_are_fetched_once_for_all_languages() {
        let mut r = Rig::new();
        r.net
            .route("GetItems", Reply::ok(fx!("price_items_ok.json")));
        for lang in [Lang::ZhTw, Lang::Ja, Lang::En] {
            r.w.handle(Job::Prices(lang, Region::Tw, vec![400]));
            drain_queue(&mut r);
        }
        assert_eq!(
            r.net.calls_to(&http::price_items_url(&[400], Region::Tw)),
            1
        );
    }

    fn price_calls_in(r: &Rig, region: Region) -> Vec<Vec<u32>> {
        let code = format!("%22country_code%22%3A%22{}%22", region.code());
        let calls = r.net.calls.borrow();
        let urls = calls
            .iter()
            .filter(|u| u.contains(PRICE_URL) && u.contains(&code));
        urls.map(|u| ids_in(u)).collect()
    }

    /// Each region has its own prices: they are asked for in the region of the last job, and
    /// stored under the region that they were asked for in. Going back to a region finds its
    /// prices still fresh.
    #[test]
    fn prices_are_asked_for_and_kept_per_region() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net
            .route(PRICE_URL, Reply::ok(fx!("price_items_ok.json")));
        let fresh = |r: &Rig, id, region| {
            let got =
                r.w.cache
                    .get(id, Source::Price(region), now_secs())
                    .unwrap();
            matches!(got, Cached::Fresh(_))
        };
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Us, vec![400]));
        drain_queue(&mut r);
        assert_eq!(price_calls_in(&r, Region::Us), [vec![400]]);
        assert!(fresh(&r, 400, Region::Us) && !fresh(&r, 400, Region::Tw));
        // Waiting in the queue when another region comes: asked for in the new one.
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Us, vec![620]));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Jp, vec![400, 620]));
        drain_queue(&mut r);
        assert_eq!(price_calls_in(&r, Region::Us), [vec![400]]);
        assert_eq!(price_calls_in(&r, Region::Jp), [vec![620, 400]]);
        assert!(fresh(&r, 400, Region::Jp) && fresh(&r, 620, Region::Jp));
        assert!(
            fresh(&r, 400, Region::Us),
            "the earlier answer stays where it was"
        );
        assert!(!fresh(&r, 620, Region::Us));
        // Back to the United States: only the one it does not have yet.
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Us, vec![400, 620]));
        drain_queue(&mut r);
        assert_eq!(price_calls_in(&r, Region::Us), [vec![400], vec![620]]);
        assert_eq!(price_calls_in(&r, Region::Jp).len(), 1);
        assert!(price_calls_in(&r, Region::Tw).is_empty());
    }
}
