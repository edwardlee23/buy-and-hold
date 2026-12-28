//! Per-game processing: store data, ratings and prices (GetItems batches).

use super::report::is_answer;
use super::source::{
    Step, is_details, known_empty, mark_gone, other_region_asked, source_kind, source_step,
    source_url, store_item_missing, validate,
};
use super::thumbs::ThumbStep;
use super::{Event, Worker, now_secs};
use crate::cache::{Cached, Source};
use crate::fetch::FetchError;
use crate::fetch::http::{self, host_of};
use crate::fetch::parse::split_store_items;
use crate::region::Region;
use crate::t;

/// Most games one GetItems request asks for.
pub(super) const STORE_BATCH: usize = 50;
/// The name of GetItems in down_hosts and net_failed after a server error: such an outage may be of GetItems
/// alone, so it does not hold up what else its host is asked for. Network errors go under the host.
const GET_ITEMS: &str = "GetItems";
/// The names of appdetails and GetAppReviews there, for the same reason. They are asked for one game at a time, so a server
/// error may be about the game: only several in a row are taken for an outage (see ServerErrors).
const APP_DETAILS: &str = "appdetails";
const APP_REVIEWS: &str = "GetAppReviews";

/// Result of processing one appid.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Counts as done for this batch (including skipped in this run because of a network error).
    Finished,
    /// A source was deferred because its host is paused; progressed means something was still fetched or written.
    Deferred { progressed: bool },
}

/// Result of one GetItems batch request.
#[derive(Debug, PartialEq, Eq)]
enum BatchStep {
    /// Written (or the failure recorded); progressed means at least one record was written.
    Done { progressed: bool },
    /// The host is rate limited: this game is deferred.
    RateLimited,
    /// Network or server error: this batch is skipped for now and tried again once Steam can be reached.
    NetworkFailed,
}

/// Records the host that something waits for (without duplicates).
pub(super) fn block_on(hosts: &mut Vec<String>, host: &str) {
    if !hosts.iter().any(|h| h == host) {
        hosts.push(host.to_string());
    }
}

impl Worker {
    /// Processes one appid: sources whose host is paused or answered 429 wait for the next round; after a network error the sources of other hosts are still asked, and the rest of this appid is skipped for now.
    /// Everything is asked for, and stored, in the language of the queue at the start.
    pub(super) fn process(&mut self, appid: u32) -> Outcome {
        let lang = self.lang;
        self.net_failed.remove(&appid);
        // When only unreachable hosts are left, it does not stay in the queue: processed as usual it goes into net_failed, so it does not wake up every second.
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
        // When the store data is deferred the thumbnail waits for it too (the URL comes from the store data): record the host that caused the delay.
        let mut details_wait: Option<String> = None;
        // The host of the store data cannot be reached: the thumbnail waits as well.
        let mut details_failed = false;
        let mut progressed = false;
        let region = self.region;
        for src in [
            Source::StoreItems(lang),
            Source::RegionItems(region, lang),
            Source::AppDetails(lang),
            Source::Reviews(lang),
        ] {
            // The fallbacks, each only when those before it do not have this game.
            let cache = &self.cache;
            let missing = || store_item_missing(cache, appid, region, lang);
            let wanted = match src {
                Source::RegionItems(..) => other_region_asked(cache, appid, region, lang),
                Source::AppDetails(_) => {
                    missing() && !known_empty(cache, appid, Source::AppDetails, lang)
                }
                Source::Reviews(_) => {
                    missing() && !known_empty(cache, appid, Source::Reviews, lang)
                }
                _ => true,
            };
            if !wanted {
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
                details_failed |= is_details(src);
                continue;
            }
            if matches!(src, Source::StoreItems(_) | Source::RegionItems(..)) {
                match self.fetch_batch(src, appid) {
                    BatchStep::Done { progressed: p } => progressed |= p,
                    BatchStep::RateLimited => {
                        block_on(&mut blocked_hosts, &host_of(&url));
                        details_wait.get_or_insert_with(|| host_of(&url));
                    }
                    BatchStep::NetworkFailed => details_failed = true,
                }
                continue;
            }
            let api = if is_details(src) {
                APP_DETAILS
            } else {
                APP_REVIEWS
            };
            if self.skip_down(api, appid) {
                details_failed |= is_details(src);
                continue;
            }
            let fetched = self.http.get_text(&url);
            self.note_response(&url, &fetched);
            if is_answer(&fetched) {
                self.server_errors_end(api);
            }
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
                    details_failed |= is_details(src);
                    continue;
                }
                // Nothing is noted, so the next Refresh asks again; after several in a row a probe does.
                Err(e @ FetchError::Http(500..)) => {
                    self.report_fetch(source_kind(src), e);
                    let errors = self.server_errors.entry(api).or_default();
                    if let Some(again) = errors.add(appid) {
                        self.wait_for_probe(api, &again);
                        details_failed |= is_details(src);
                    }
                    continue;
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
                        &host_of(&source_url(Source::Price(self.region), appid)),
                    );
                }
                BatchStep::NetworkFailed => {}
            }
        }
        if !details_failed {
            match self.fetch_thumb(appid, lang, details_wait) {
                ThumbStep::Done | ThumbStep::NetworkFailed => {}
                ThumbStep::Deferred(host) => block_on(&mut blocked_hosts, &host),
            }
        }
        if blocked_hosts.is_empty() {
            return Outcome::Finished;
        }
        // Sources still deferred: stays in the queue, not in net_failed; record the unreachable hosts so they are probed regularly.
        for host in self.net_failed.remove(&appid).unwrap_or_default() {
            block_on(&mut blocked_hosts, &host);
        }
        self.blocked.insert(appid, blocked_hosts);
        Outcome::Deferred { progressed }
    }

    /// This source answers again: the games that its outage kept back are asked for.
    fn server_errors_end(&mut self, api: &'static str) {
        let missed = self.server_errors.entry(api).or_default().end();
        self.queue.merge(&missed);
        self.requeue_stuck_on(api);
    }

    /// This game plus the games in the queue that also lack src data (missing or stale), at most STORE_BATCH games.
    /// Fresh ones, recent failures, ones skipped for a network error or whose cache cannot be read are left out; for prices only those in price_ids, for the user's region only those that Taiwan's store does not have.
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
            let due = matches!(
                self.cache.get(id, src, now),
                Ok(Cached::Missing | Cached::Stale(_))
            );
            let wanted = match src {
                Source::RegionItems(region, lang) => {
                    due && other_region_asked(&self.cache, id, region, lang)
                }
                _ => due,
            };
            if wanted {
                batch.push(id);
            }
        }
        batch
    }

    /// Price: fetched only when missing from the cache or stale (in a batch with other games); deferred while the host is paused.
    fn price_step(&mut self, appid: u32) -> BatchStep {
        let src = Source::Price(self.region);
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

    /// Stores the reply fetched for one game; found is whether the reply has this game (see validate). When not found but the cache already has data,
    /// the old data stays and only the check time is updated (Taiwan's store data also with a mark, so the user's region is asked too). A price's fetch time is shown in the interface and recorded in the price history, so it must not become now;
    /// instead the failure time is recorded (checked again after 6 hours, see Source::failure_secs).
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
            Some(old) if matches!(src, Source::StoreItems(_)) => {
                self.cache.put_ok(appid, src, &mark_gone(&old), now)
            }
            Some(old) => self.cache.put_ok(appid, src, &old, now),
            None => self.cache.put_ok(appid, src, body, now),
        }
    }

    /// One GetItems request for a batch (src is StoreItems, RegionItems or Price); each game is stored in the cache on its own. Games missing from the reply
    /// or that cannot be parsed record a failure (retried after Source::failure_secs); when the whole batch fails (HTTP error 4xx, reply not understood) every game records a failure.
    /// On a network error the whole batch is skipped for now, so the other games of the batch do not each send it again. So it is on a server error (5xx), which
    /// says nothing about the games: all others are skipped too, until a probe gets an answer.
    fn fetch_batch(&mut self, src: Source, appid: u32) -> BatchStep {
        if self.skip_down(GET_ITEMS, appid) {
            return BatchStep::NetworkFailed;
        }
        let batch = self.batch_for(src, appid);
        let url = match src {
            Source::StoreItems(lang) => http::store_items_url(&batch, Region::Tw, lang),
            Source::RegionItems(region, lang) => http::store_items_url(&batch, region, lang),
            Source::Price(region) => http::price_items_url(&batch, region),
            // Only the ones above are asked for in batches.
            _ => return BatchStep::Done { progressed: false },
        };
        let items = match self.ask_items(&url) {
            Ok(items) => items,
            Err(FetchError::RateLimited) => return BatchStep::RateLimited,
            Err(e @ FetchError::Network(_)) => {
                self.network_failed(&url, &batch, &e);
                return BatchStep::NetworkFailed;
            }
            Err(e @ FetchError::Http(500..)) => {
                self.wait_for_probe(GET_ITEMS, &batch);
                self.report_fetch(source_kind(src), e);
                return BatchStep::NetworkFailed;
            }
            Err(e) => {
                self.report_fetch(source_kind(src), e);
                Vec::new()
            }
        };
        let progressed = self.store_items(src, &batch, &items);
        BatchStep::Done { progressed }
    }

    /// One GetItems request: the JSON of each item, by the appid asked for.
    pub(super) fn ask_items(&mut self, url: &str) -> Result<Vec<(u32, String)>, FetchError> {
        let fetched = self.http.get_text(url);
        self.note_response(url, &fetched);
        if is_answer(&fetched) {
            self.requeue_stuck_on(GET_ITEMS);
        }
        fetched.and_then(|body| split_store_items(&body))
    }

    /// Stores what a reply has for each game of the batch, as fetch_batch says; returns whether any
    /// record was written.
    pub(super) fn store_items(
        &mut self,
        src: Source,
        batch: &[u32],
        items: &[(u32, String)],
    ) -> bool {
        let now = now_secs();
        let mut progressed = false;
        let mut no_data = 0;
        for &id in batch {
            let body = items
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, b)| (b.as_str(), validate(src, id, b)));
            if !matches!(body, Some((_, Ok(_)))) {
                no_data += 1;
            }
            let stored = match body {
                Some((b, Ok(found))) => self.store(id, src, b, found, now),
                // A game that never had data keeps this reply, so it switches to the fallback; the fetch time is 0, so it is still checked again after 1 day.
                Some((b, Err(_)))
                    if matches!(src, Source::StoreItems(_) | Source::RegionItems(..))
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
            // When the whole batch failed, the reason was just reported above, and the same source's cooldown holds this one back.
            let hours = src.failure_secs() / 3_600;
            self.report_fetch(
                source_kind(src),
                t!("fetch.batch_no_data", count = no_data, hours = hours),
            );
        }
        progressed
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
    use crate::i18n::{Lang, with_lang};
    use crate::thumbs::Picture;

    #[test]
    fn failed_cache_write_is_not_progress() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            // An expired "no such game": GetItems is fetched again, and appdetails is fetched too.
            put(
                &r.w.cache,
                620,
                Source::StoreItems(Lang::ZhTw),
                r#"{"id":620,"success":0}"#,
                0,
            );
            // Reviews are rate limited, so this game is deferred and progressed can be seen.
            r.net.route("GetAppReviews", Reply::status(429));
            r.w.cache.fail_writes_for_test();
            assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
            // Both write points really tried to write (the GetItems batch and appdetails).
            assert_eq!(r.net.calls_to("GetItems"), 1);
            assert_eq!(r.net.calls_to("api/appdetails"), 1);
            let evs = r.events();
            assert_eq!(
                Rig::errors_containing(&evs, "寫入快取失敗"), // cjk-ok: zh-TW wording
                1,
                "the same kind of error is reported only once"
            );
            assert!(
                !evs.contains(&Event::AppUpdated(620)),
                "not written means not updated"
            );
        });
    }

    #[test]
    fn app_blocked_on_paused_host_skips_cache_reads() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(429));
        // GetItems is the only source, so while it is rate limited this game makes no progress at all.
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        r.events();
        // Its turn comes again during the pause: it should not read the cache again (a read would report an error).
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
            "the rule of no retry within 1 day stays"
        );
    }

    #[test]
    fn fallback_source_4xx_is_reported() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            // In the sample 12345 is not found, so appdetails is fetched instead.
            r.net.route("api/appdetails", Reply::status(404));
            r.w.process(12345);
            assert_eq!(
                Rig::errors_containing(&r.events(), "抓取商店資料失敗：HTTP 錯誤：404"), // cjk-ok: zh-TW wording
                1
            );
        });
    }

    /// Games 1 to n, which GetItems does not have.
    fn rig_with_delisted_games(n: u32) -> Rig {
        let r = Rig::new();
        for id in 1..=n {
            let gone = format!(r#"{{"id":{id},"success":15}}"#);
            let src = Source::StoreItems(Lang::ZhTw);
            put(&r.w.cache, id, src, &gone, now_secs());
        }
        r
    }

    /// appdetails and GetAppReviews have an answer for these games.
    fn serve_fallbacks(r: &Rig, ids: std::ops::RangeInclusive<u32>) {
        for id in ids {
            let data = r#"{"success":true,"data":{"type":"game","name":"G"}}"#;
            let url = format!("api/appdetails?appids={id}&");
            r.net
                .route(&url, Reply::ok(&format!(r#"{{"{id}":{data}}}"#)));
        }
        r.net
            .route("GetAppReviews", Reply::ok(fx!("reviews_ok.json")));
    }

    fn details_calls(r: &Rig) -> usize {
        r.net.calls_to("api/appdetails")
    }

    /// The name and the reviews are there for each of the games.
    fn assert_filled(r: &Rig, ids: std::ops::RangeInclusive<u32>) {
        for id in ids {
            let row = row_from_cache(&r.w.cache, id, Lang::ZhTw, Region::Tw, None, None);
            assert_eq!(
                (row.name.as_str(), row.review.is_some()),
                ("G", true),
                "{id}"
            );
        }
    }

    /// One server error may be about the game alone: nothing is noted, and the next Refresh asks
    /// again, but no probe does.
    #[test]
    fn a_server_error_of_the_fallbacks_is_asked_again_at_the_next_refresh() {
        let mut r = rig_with_delisted_games(1);
        r.net.route("api/appdetails", Reply::status(503));
        r.net.route("GetAppReviews", Reply::status(503));
        for n in 1..=4 {
            r.w.handle(Job::Refresh(Lang::ZhTw, vec![1]));
            drain_queue(&mut r);
            assert_eq!(details_calls(&r), n);
            assert_eq!(r.net.calls_to("GetAppReviews"), n);
            assert!(!r.w.net_failed.contains_key(&1), "always the same game");
        }
        assert_eq!(Rig::errors_containing(&r.events(), "503"), 2);
        serve_fallbacks(&r, 1..=1);
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![1]));
        drain_queue(&mut r);
        assert_filled(&r, 1..=1);
    }

    /// An outage of the fallbacks: a few requests, and all games are filled in once it is over,
    /// after a probe or when the user asks, however long it took.
    #[test]
    fn an_outage_of_the_fallbacks_leaves_no_game_empty() {
        for (by_user, probes) in [(false, 1), (false, 7), (false, 40), (true, 1), (true, 30)] {
            let mut r = rig_with_delisted_games(10);
            r.net.route("api/appdetails", Reply::status(503));
            r.net.route("GetAppReviews", Reply::status(503));
            r.net.route("header.jpg", Reply::status(404));
            r.w.handle(Job::Refresh(Lang::ZhTw, (1..=10).collect()));
            drain_queue(&mut r);
            assert_eq!(details_calls(&r), 3);
            assert_eq!(r.net.calls_to("GetAppReviews"), 3);
            let covers = r.net.calls_to("header.jpg");
            assert_eq!(
                covers, 2,
                "from the third game on they wait for the store data"
            );
            assert!(r.w.needs_probe());
            for n in 1..=probes {
                r.w.probe_network();
                drain_queue(&mut r);
                assert!(details_calls(&r) <= 3 + n, "one for each probe");
            }
            serve_fallbacks(&r, 1..=10);
            if by_user {
                r.w.handle(Job::Refresh(Lang::ZhTw, (1..=10).collect()));
            } else {
                r.w.probe_network();
            }
            drain_queue(&mut r);
            assert_filled(&r, 1..=10);
            assert!(!r.w.needs_probe());
        }
    }

    /// Games in a row that always get a server error do not keep the others from their data.
    #[test]
    fn server_errors_for_a_few_games_do_not_stop_the_rest() {
        let mut r = rig_with_delisted_games(5);
        r.net.route("api/appdetails", Reply::status(500));
        serve_fallbacks(&r, 4..=5);
        r.w.handle(Job::Refresh(Lang::ZhTw, (1..=5).collect()));
        drain_queue(&mut r);
        for _ in 0..200 {
            r.w.probe_network();
            drain_queue(&mut r);
        }
        assert_filled(&r, 4..=5);
        assert!(!r.w.needs_probe(), "not asked for ever");
        assert!(details_calls(&r) < 135, "{}", details_calls(&r));
    }

    #[test]
    fn parse_errors_are_reported() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("GetItems", Reply::ok("{broken"));
            r.w.process(620);
            assert_eq!(Rig::errors_containing(&r.events(), "解析失敗"), 1); // cjk-ok: zh-TW wording
        });
    }

    /// The cache holds complete data for 620 (still fresh) and an old thumbnail; sends a forced update and takes this game.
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

    /// The old name, rating and thumbnail are all still there.
    fn assert_old_data_kept(r: &Rig, thumb: &Path) {
        let row = row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(row.name, "Portal 2");
        assert_eq!(row.review.map(|v| v.total), Some(1290));
        assert_eq!(
            std::fs::read(thumb).expect("the old thumbnail should stay"),
            b"old"
        );
    }

    #[test]
    fn force_update_offline_keeps_old_data_until_network_recovers() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        let thumb = force_one_with_old_data(&mut r);
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(
            r.net.calls_to("GetItems"),
            1,
            "fresh ones are fetched again too"
        );
        assert_eq!(Rig::errors_containing(&r.events(), "connection failed"), 1);
        assert_old_data_kept(&r, &thumb);
        // Once the network recovers this forced update is finished, and the old file is replaced only when the thumbnail download succeeds.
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
        // This forced update is done: no more refetches after it.
        r.w.process(620);
        assert_eq!(r.net.calls_to("GetItems"), 2);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
    }

    #[test]
    fn force_update_http_error_keeps_old_data_and_records_failure() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::status(403));
        let thumb = force_one_with_old_data(&mut r);
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(Rig::errors_containing(&r.events(), "403"), 1);
        assert_old_data_kept(&r, &thumb);
        assert_eq!(
            r.w.cache
                .get(620, Source::StoreItems(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::FailedRecently,
            "the failure is recorded, no automatic retry within 1 day"
        );
    }

    #[test]
    fn force_update_thumb_failure_keeps_old_thumb() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("steamstatic", Reply::status(403));
            let thumb = force_one_with_old_data(&mut r);
            assert_eq!(r.w.process(620), Outcome::Finished);
            assert_eq!(
                r.net.calls_to("steamstatic"),
                1,
                "downloaded again even with an old thumbnail"
            );
            let evs = r.events();
            assert!(evs.contains(&Event::ThumbFailed(620)));
            assert_eq!(Rig::errors_containing(&evs, "縮圖"), 1); // cjk-ok: zh-TW wording
            assert_old_data_kept(&r, &thumb);
            r.w.process(620);
            assert_eq!(
                r.net.calls_to("steamstatic"),
                1,
                "no endless retries after a failure"
            );
        });
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("steamstatic", Reply::status(500));
        let thumb = force_one_with_old_data(&mut r);
        r.w.process(620);
        let want = "Could not update an image: HTTP error: 500 (still using the old one)";
        assert!(r.events().contains(&Event::Error(want.into())));
        assert_old_data_kept(&r, &thumb);
        // A server error is not the last word: the update is finished later.
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![620]));
        drain_queue(&mut r);
        assert_eq!(std::fs::read(&thumb).unwrap(), IMAGE);
    }

    #[test]
    fn offline_batch_is_requested_once_then_recovers() {
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::Network);
        let ids: Vec<u32> = (1..=120).collect();
        r.w.handle(Job::Refresh(Lang::ZhTw, ids.clone()));
        drain_queue(&mut r);
        assert_eq!(
            r.net.calls_to("GetItems"),
            1,
            "no more sends once the host is unreachable"
        );
        assert_eq!(r.w.net_failed.len(), 120);
        assert_eq!(
            r.w.cache
                .get(50, Source::StoreItems(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::Missing,
            "a lost connection records no failure"
        );
        // The network recovers: once a probe succeeds, all the rest are brought back.
        r.serve_all_ok();
        r.w.probe_network();
        drain_queue(&mut r);
        assert!(r.w.net_failed.is_empty());
        let mut asked: Vec<u32> = store_calls(&r)[1..].concat();
        asked.sort_unstable();
        assert_eq!(asked, ids, "each game fetched again once");
    }

    /// GetItems has all of these.
    fn all_items(ids: &[u32]) -> Reply {
        let item = |id| format!(r#"{{"id":{id},"success":1,"name":"N","type":0}}"#);
        let items: Vec<String> = ids.iter().map(item).collect();
        let items = items.join(",");
        Reply::ok(&format!(r#"{{"response":{{"store_items":[{items}]}}}}"#))
    }

    /// An outage at Steam is no answer about any game: one request, no failure recorded, and all
    /// games are fetched once a probe gets an answer, or when the user asks.
    #[test]
    fn server_error_batch_is_requested_once_then_recovers() {
        let src = Source::StoreItems(Lang::ZhTw);
        let ids: Vec<u32> = (1..=120).collect();
        for by_user in [false, true] {
            let mut r = Rig::new();
            r.net.route("GetItems", Reply::status(503));
            r.w.handle(Job::Refresh(Lang::ZhTw, ids.clone()));
            drain_queue(&mut r);
            assert_eq!(r.net.calls_to("GetItems"), 1);
            assert_eq!(Rig::errors_containing(&r.events(), "503"), 1);
            for id in [1, 120] {
                let cached = r.w.cache.get(id, src, now_secs()).unwrap();
                assert_eq!(cached, Cached::Missing, "{id}");
            }
            assert!(r.w.needs_probe());
            r.w.probe_network();
            drain_queue(&mut r);
            assert_eq!(r.net.calls_to("GetItems"), 2, "one for each probe");
            r.net.route("GetItems", all_items(&ids));
            if by_user {
                r.w.handle(Job::Refresh(Lang::ZhTw, ids.clone()));
            } else {
                r.w.probe_network();
            }
            drain_queue(&mut r);
            let mut asked: Vec<u32> = store_calls(&r)[2..].concat();
            asked.sort_unstable();
            assert_eq!(asked, ids, "each game fetched once");
            assert!(!r.w.needs_probe());
        }
    }

    /// GetItems may fail alone: the rest of its host goes on, and an answer there is no sign that
    /// GetItems is back. The prices come from it too.
    #[test]
    fn server_error_of_get_items_leaves_its_host_usable() {
        const PLAYERS: &str = "GetNumberOfCurrentPlayers";
        let mut r = Rig::new();
        r.net.route("GetItems", Reply::status(503));
        let one = r#"{"response":{"player_count":1,"result":1}}"#;
        r.net.route(PLAYERS, Reply::ok(one));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![1, 2]));
        put(
            &r.w.cache,
            1,
            Source::StoreItems(Lang::ZhTw),
            r#"{"id":1,"success":1,"name":"One","type":0}"#,
            now_secs(),
        );
        drain_queue(&mut r);
        assert_eq!(price_calls(&r), [vec![1, 2]]);
        r.work_lists([Job::Players(vec![1])]);
        assert_eq!(r.net.calls_to(PLAYERS), 1);
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 1);
        assert_eq!(r.w.net_failed.len(), 2);
    }

    /// Appids listed in order in a GetItems URL.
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
        assert_eq!(price_calls(&r), [vec![400, 620, 570]], "730 needs no price");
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
        assert_eq!(
            price_calls(&r),
            [vec![620]],
            "not fetched again within 6 hours"
        );
        // Another list chosen: an empty set is sent, and no more prices are fetched after it.
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, Vec::new()));
        r.w.handle(Job::Refresh(Lang::ZhTw, vec![570, 999]));
        drain_queue(&mut r);
        assert_eq!(price_calls(&r).len(), 1);
    }

    #[test]
    fn price_failure_is_retried_after_6_hours() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route(PRICE_URL, Reply::status(404));
        // A minute before the 6 hours, so a slow run does not reach them.
        for (older, calls) in [(0, 1), (6 * 3_600 - 60, 1), (60, 2)] {
            r.w.cache.age_for_test(Source::Price(Region::Tw), older);
            r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![400]));
            drain_queue(&mut r);
            assert_eq!(price_calls(&r).len(), calls, "{older} s older");
        }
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
            "rate limiting records no failure"
        );
    }

    /// Processes the queue as the main loop does, until it is done or everything is deferred.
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

    /// The store data of these games is all fresh.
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

    /// The price path too: only one request is sent while the host is unreachable.
    #[test]
    fn prices_ask_down_host_once() {
        let ids: Vec<u32> = (1..=120).collect();
        let mut r = rig_with_fresh_store_items(&ids);
        r.net.route("GetItems", Reply::Network);
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, ids));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 1);
    }

    /// These games wait for a price after a 429, and the image server answers their covers like this.
    fn rig_with_paused_prices(ids: &[u32], cover: Reply) -> Rig {
        let mut r = rig_with_fresh_store_items(ids);
        r.net.route(PRICE_URL, Reply::status(429));
        r.net.route("steamstatic", cover);
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, ids.to_vec()));
        r
    }

    /// The main loop starts a new round every second while all that is left waits.
    fn rounds(r: &mut Rig, seconds: u32) {
        for _ in 0..seconds {
            one_round(r);
            r.clock.advance(std::time::Duration::from_secs(1));
        }
    }

    fn covers_there(r: &Rig, ids: &[u32]) -> bool {
        let file = |id: &u32| r.w.thumbs_dir.join(Picture::Shared.file_name(*id));
        ids.iter().all(|id| file(id).exists())
    }

    /// A cover that got no proper answer is asked for once in a pause of another host, not every second,
    /// however few the games are. A probe asks again, also before the pause is over.
    #[test]
    fn a_failed_cover_is_asked_for_once_in_a_pause() {
        for (cover, name) in [(Reply::status(503), "503"), (Reply::Network, "network")] {
            for n in [1, 2, 3] {
                let ids: Vec<u32> = (1..=n).collect();
                let mut r = rig_with_paused_prices(&ids, cover.clone());
                rounds(&mut r, 30);
                // An unreachable host is known after one request.
                let once = if name == "503" { ids.len() } else { 1 };
                assert_eq!(r.net.calls_to("steamstatic"), once, "{name}, {n}");
                assert!(r.w.needs_probe(), "{name}, {n}");

                r.w.probe_network();
                rounds(&mut r, 20);
                // In an outage the probe finds out with one request.
                let again = if n < 3 { once } else { 1 };
                let calls = r.net.calls_to("steamstatic");
                assert_eq!(calls, once + again, "{name}, {n}: after a probe");

                r.net
                    .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
                r.w.probe_network();
                rounds(&mut r, 5);
                assert!(covers_there(&r, &ids), "{name}, {n}");
                assert!(!r.w.needs_probe(), "{name}, {n}: only the pause is left");
                assert_eq!(r.net.calls_to("GetItems"), 1, "{name}, {n}");
            }
        }
    }

    /// The end of the pause asks for the cover again too, without a probe.
    #[test]
    fn a_cover_with_a_server_error_is_asked_for_again_after_the_pause() {
        for ids in [&[1][..], &[1, 2]] {
            let mut r = rig_with_paused_prices(ids, Reply::status(503));
            rounds(&mut r, 59);
            assert_eq!(r.net.calls_to("steamstatic"), ids.len());
            r.clock.advance(std::time::Duration::from_secs(2));
            r.net
                .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
            one_round(&mut r);
            assert!(covers_there(&r, ids), "{ids:?}");
        }
    }

    /// The cover of another game comes during the pause: the image server works again, so there is no wait for a probe.
    #[test]
    fn a_cover_that_comes_in_a_pause_brings_back_those_with_a_server_error() {
        let mut r = rig_with_paused_prices(&[1, 2], Reply::status(503));
        rounds(&mut r, 5);
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![1, 2, 3]));
        put(
            &r.w.cache,
            3,
            Source::StoreItems(Lang::ZhTw),
            r#"{"id":3,"success":1,"name":"N","type":0}"#,
            now_secs(),
        );
        rounds(&mut r, 2);
        assert!(covers_there(&r, &[1, 2, 3]));
        assert_eq!(r.net.calls_to("steamstatic"), 5);
        assert!(!r.w.needs_probe());
    }

    /// While the store is paused the address of the cover is not known: it is asked for after the pause, once.
    #[test]
    fn a_pause_of_the_store_does_not_repeat_a_failed_cover() {
        for cover in [Reply::status(503), Reply::Network] {
            let mut r = rig_with_delisted_game();
            r.net.route("api/appdetails", Reply::status(429));
            r.net.route("steamstatic", cover);
            r.w.handle(Job::Refresh(Lang::ZhTw, vec![620]));
            rounds(&mut r, 59);
            assert_eq!(calls(&r), [1, 1, 0, 0]);
            r.clock.advance(std::time::Duration::from_secs(2));
            r.serve_all_ok();
            rounds(&mut r, 59);
            assert_eq!(calls(&r), [2, 1, 0, 1]);
            assert!(r.w.needs_probe());
        }
    }

    /// When the image host is unreachable, prices deferred by rate limiting are still all filled in at once after the pause.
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
        assert_eq!(price_calls(&r).len(), 2, "filled in by one batch");
        for id in &ids {
            let price =
                r.w.cache
                    .get(*id, Source::Price(Region::Tw), now_secs())
                    .unwrap();
            assert!(matches!(price, Cached::Fresh(_)), "{id}");
        }
        assert_eq!(
            r.w.net_failed.len(),
            40,
            "thumbnails still wait for the image host to recover"
        );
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
        r.w.stuck_on("x", 6);
        r.w.queue.merge(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(r.w.queue.pop(), Some(1));
        r.w.process(1);
        // 2 fresh, 4 failed within a day, 6 skipped for a network error: none goes into the batch; 3 stale and 5 without data do.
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
            "in queue order, without duplicates"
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
        assert_eq!(
            get(777),
            Cached::FailedRecently,
            "a game missing from the reply records a failure"
        );
        let evs = r.events();
        for id in [620, 323_180, 777] {
            assert!(
                evs.contains(&Event::AppUpdated(id)),
                "{id} must notify the UI"
            );
        }
        // When other games of the same batch get their turn, GetItems is not asked again.
        assert_eq!(r.w.queue.pop(), Some(323_180));
        r.w.process(323_180);
        assert_eq!(r.net.calls_to("GetItems"), 1);
        let row = row_from_cache(&r.w.cache, 323_180, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(row.kind.as_deref(), Some("music"));
    }

    #[test]
    fn store_items_used_without_appdetails_or_reviews_requests() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("api/appdetails"), 0);
        assert_eq!(r.net.calls_to("GetAppReviews"), 0);
        assert_eq!(
            r.net.calls_to("GetNewsForApp"),
            0,
            "news is no longer fetched"
        );
        assert_eq!(
            r.net.calls_to("steamspy"),
            0,
            "SteamSpy is no longer fetched"
        );
    }

    #[test]
    fn store_item_not_found_falls_back_to_appdetails_and_reviews() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(12345), Outcome::Finished);
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(r.net.calls_to("GetAppReviews"), 1);
        // The appdetails sample is for 620 and parses to nothing for 12345; what matters is that the fallback was sent and recorded.
        let now = now_secs();
        assert_ne!(
            r.w.cache
                .get(12345, Source::Reviews(Lang::ZhTw), now)
                .unwrap(),
            Cached::Missing
        );
    }

    fn store_calls_in(r: &Rig, region: Region) -> Vec<Vec<u32>> {
        let code = format!("%22country_code%22%3A%22{}%22", region.code());
        let calls = r.net.calls.borrow();
        let urls = (calls.iter())
            .filter(|u| u.contains("GetItems") && !u.contains(PRICE_URL) && u.contains(&code));
        urls.map(|u| ids_in(u)).collect()
    }

    /// Steam locks games 10 and 20 out of Taiwan and has 10 in the United States; 30 is everywhere.
    fn locked_out_of_taiwan() -> Rig {
        let r = Rig::new();
        let item = |id: u32| {
            format!(
                r#"{{"id":{id},"success":1,"name":"Game {id}","type":0,"tagids":[19],
                "assets":{{"asset_url_format":"steam/apps/{id}/${{FILENAME}}?t=1","header":"ab/header.jpg"}},
                "reviews":{{"summary_filtered":{{"review_count":100,"percent_positive":90}}}}}}"#
            )
        };
        let locked = |id: u32| {
            format!(
                r#"{{"id":{id},"success":15,"visible":false,"unvailable_for_country_restriction":true,"name":"Game {id}"}}"#
            )
        };
        let reply = |items: [String; 3]| {
            let items = items.join(",");
            Reply::ok(&format!(r#"{{"response":{{"store_items":[{items}]}}}}"#))
        };
        r.net.route(
            "country_code%22%3A%22TW",
            reply([locked(10), locked(20), item(30)]),
        );
        r.net.route(
            "country_code%22%3A%22US",
            reply([item(10), locked(20), item(30)]),
        );
        r
    }

    /// Only the games that Taiwan's store does not have are asked for again, together, in the user's
    /// region; the fallbacks are for those that it does not have there either.
    #[test]
    fn games_locked_out_of_taiwan_are_asked_for_in_the_users_region() {
        let mut r = locked_out_of_taiwan();
        let refresh = |r: &mut Rig, region| {
            r.w.handle(Job::Prices(Lang::En, region, vec![]));
            r.w.handle(Job::Refresh(Lang::En, vec![10, 20, 30]));
            drain_queue(r);
        };
        let row =
            |r: &Rig, id, region| row_from_cache(&r.w.cache, id, Lang::En, region, None, None);
        refresh(&mut r, Region::Us);
        assert_eq!(store_calls_in(&r, Region::Tw), [vec![10, 20, 30]]);
        assert_eq!(store_calls_in(&r, Region::Us), [vec![10, 20]]);
        for api in ["api/appdetails?appids=", "GetAppReviews"] {
            assert_eq!(r.net.calls_to(api), 1, "{api}: only for 20");
        }
        assert_eq!(r.net.calls_to("appdetails?appids=20&"), 1);
        assert_eq!(r.net.calls_to("/10/ab/header.jpg"), 1, "its own cover");
        let us = row(&r, 10, Region::Us);
        assert_eq!((us.name.as_str(), us.tags.len()), ("Game 10", 1));
        assert_eq!(us.review.unwrap().total, 100);
        assert_eq!(row(&r, 20, Region::Us).name, "Game 20", "all it gives");

        // The answers are kept apart: Taiwan's own answer is still that it has no such game.
        for region in [Region::Tw, Region::Jp] {
            let there = row(&r, 10, region);
            assert_eq!((there.name.as_str(), there.kind), ("Game 10", None));
            assert!(there.tags.is_empty() && there.review.is_none());
        }
        refresh(&mut r, Region::Us);
        assert_eq!(store_calls_in(&r, Region::Tw).len(), 1, "still fresh");
        assert_eq!(store_calls_in(&r, Region::Us).len(), 1, "still fresh");
    }

    /// Taiwan's store locks a game out that it had: the data from before stays, and the user's
    /// region is asked too. What that one has is used there, whatever the language of the old data.
    #[test]
    fn a_game_locked_out_of_taiwan_later_is_asked_for_in_the_users_region() {
        let item = |total: u32| {
            format!(
                r#"{{"id":10,"success":1,"name":"G","reviews":{{"summary_filtered":{{"review_count":{total},"percent_positive":90}}}},
                "assets":{{"asset_url_format":"steam/apps/10/${{FILENAME}}?t=1","header":"{total}/header.jpg"}}}}"#
            )
        };
        let reply =
            |item: &str| Reply::ok(&format!(r#"{{"response":{{"store_items":[{item}]}}}}"#));
        let locked = r#"{"id":10,"success":15,"name":"G"}"#;
        for (old_lang, in_us, want) in [
            (Lang::En, true, 5000),
            (Lang::De, true, 5000),
            (Lang::En, false, 100),
        ] {
            let mut r = Rig::new();
            let old = now_secs() - 8 * 86_400;
            put(
                &r.w.cache,
                10,
                Source::StoreItems(old_lang),
                &item(100),
                old,
            );
            r.net.route("country_code%22%3A%22TW", reply(locked));
            let there = item(5000);
            let us = if in_us { there.as_str() } else { locked };
            r.net.route("country_code%22%3A%22US", reply(us));
            r.net
                .route("header.jpg", Reply::Status(200, IMAGE.to_vec()));
            let refresh = |r: &mut Rig, region| {
                r.w.handle(Job::Prices(Lang::En, region, vec![]));
                r.w.handle(Job::Refresh(Lang::En, vec![10]));
                drain_queue(r);
            };
            let total = |r: &Rig, region| {
                let row = row_from_cache(&r.w.cache, 10, Lang::En, region, None, None);
                row.review.unwrap().total
            };
            // Also at the next expiry, when the old data was kept once already.
            for n in 1..=2 {
                refresh(&mut r, Region::Us);
                refresh(&mut r, Region::Us);
                assert_eq!(store_calls_in(&r, Region::Tw).len(), n);
                assert_eq!(store_calls_in(&r, Region::Us).len(), n);
                assert_eq!(total(&r, Region::Us), want, "{old_lang:?}");
                assert_eq!(total(&r, Region::Tw), 100, "the last that Taiwan had");
                for src in [
                    Source::StoreItems(Lang::En),
                    Source::RegionItems(Region::Us, Lang::En),
                ] {
                    r.w.cache.age_for_test(src, 8 * 86_400);
                }
            }
            assert_eq!(r.net.calls_to("GetAppReviews"), 0, "GetItems had it");
            let cover = format!("/{want}/header.jpg");
            assert_eq!(r.net.calls_to(&cover), 1, "{old_lang:?}");
            assert_eq!(r.net.calls_to("header.jpg"), 1);
        }
    }

    #[test]
    fn with_taiwan_as_the_region_no_other_is_asked() {
        let mut r = locked_out_of_taiwan();
        r.w.handle(Job::Refresh(Lang::En, vec![10, 20, 30]));
        drain_queue(&mut r);
        assert_eq!(r.net.calls_to("GetItems"), 1);
        assert_eq!(r.net.calls_to("GetAppReviews"), 2);
    }

    /// The answer for the user's region is still to come: neither the cover nor the fallbacks are
    /// asked for before it.
    #[test]
    fn everything_waits_for_the_users_region() {
        let mut r = locked_out_of_taiwan();
        r.net.route("country_code%22%3A%22US", Reply::status(429));
        r.w.handle(Job::Prices(Lang::En, Region::Us, vec![]));
        assert_eq!(r.w.process(10), Outcome::Deferred { progressed: true });
        assert_eq!(r.net.calls.borrow().len(), 2);
    }

    /// When the reply lacks some games it says how many; when the whole batch failed the reason was already reported, so no extra report.
    #[test]
    fn batch_reports_how_many_apps_got_no_data() {
        with_lang(Lang::ZhTw, || {
            let mut r = Rig::new();
            r.net
                .route("GetItems", Reply::ok(r#"{"response":{"store_items":[]}}"#));
            r.w.handle(Job::Refresh(Lang::ZhTw, (1..=50).collect()));
            drain_queue(&mut r);
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "商店資料失敗"), 1); // cjk-ok: zh-TW wording
            assert_eq!(Rig::errors_containing(&evs, "50 款"), 1); // cjk-ok: zh-TW wording

            let mut r = Rig::new();
            r.net.route("GetItems", Reply::status(500));
            r.w.process(1);
            let evs = r.events();
            assert_eq!(Rig::errors_containing(&evs, "商店資料失敗"), 1); // cjk-ok: zh-TW wording
            assert_eq!(Rig::errors_containing(&evs, "500"), 1);
        });
    }

    /// A GetItems reply for one game with success as code and nothing else.
    fn only_code(appid: u32, code: u32) -> Reply {
        Reply::ok(&format!(
            r#"{{"response":{{"store_items":[{{"id":{appid},"success":{code}}}]}}}}"#
        ))
    }

    /// Neither a delisted game nor a temporary store error may overwrite the existing name, rating, tags and release date.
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
            let row = row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None);
            assert_eq!(row.name, "Portal 2", "{code}");
            assert_eq!(row.review.map(|v| v.total), Some(1290), "{code}");
            assert_eq!(row.tags.len(), 3, "{code}");
            assert_eq!(row.release_ts, Some(1_303_186_800), "{code}");
            let want = if gone {
                Cached::Fresh(mark_gone(old))
            } else {
                Cached::FailedRecently
            };
            let got =
                r.w.cache
                    .get(620, Source::StoreItems(Lang::ZhTw), now_secs())
                    .unwrap();
            assert_eq!(
                got, want,
                "{code}: not found only updates the check time, anything else records a failure"
            );
        }
    }

    /// Steam has no review data any more: the last rating stays. That a game has no reviews is an
    /// answer, and replaces it.
    #[test]
    fn a_reply_without_review_data_keeps_the_old_rating() {
        for (reply, want) in [
            (r#"{"response":{}}"#, Some(1290)),
            (
                r#"{"response":{"query_summary":{"total_reviews":0}}}"#,
                None,
            ),
        ] {
            let mut r = Rig::new();
            let gone = r#"{"id":620,"success":15}"#;
            let store = Source::StoreItems(Lang::ZhTw);
            put(&r.w.cache, 620, store, gone, now_secs());
            let reviews = Source::Reviews(Lang::ZhTw);
            let old = now_secs() - 8 * 86_400;
            put(&r.w.cache, 620, reviews, fx!("reviews_ok.json"), old);
            r.net.route("GetAppReviews", Reply::ok(reply));
            r.w.process(620);
            r.w.process(620);
            assert_eq!(r.net.calls_to("GetAppReviews"), 1);
            let row = row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None);
            assert_eq!(row.review.map(|v| v.total), want, "{reply}");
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
            row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None).name,
            "Portal 2"
        );
        assert_eq!(
            r.w.cache
                .get(620, Source::AppDetails(Lang::ZhTw), now_secs())
                .unwrap(),
            Cached::Fresh(old.into())
        );
    }

    /// The old price stays; the fetch time is shown in the interface and recorded in the price history, so it must not become now.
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
                "{code}: checked again after 6 hours"
            );
        }
    }

    /// When a forced update gets no new price, the old price and its fetch time are the same as before the update.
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
            assert_eq!(price_calls(&r).len(), 0, "still fresh");
            r.w.handle(Job::ForceOne(Lang::ZhTw, 7));
            drain_queue(&mut r);
            assert_eq!(price_calls(&r).len(), 1, "forced refetch");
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

    /// A game that never had store data switches to the fallback whatever the code; temporary errors check GetItems again after 1 day.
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
                row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None).name,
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

    /// Old versions stored replies such as success 2 in the cache as not found: they switch to the fallback all the same.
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
            row_from_cache(&r.w.cache, 620, Lang::ZhTw, Region::Tw, None, None).name,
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
        let row = row_from_cache(&r.w.cache, 5, Lang::ZhTw, Region::Tw, None, None);
        assert_eq!(row.name, "First");
        assert_eq!(row.kind.as_deref(), Some("game"));
        assert_eq!(r.net.calls_to("GetItems"), 1);
    }

    #[test]
    fn store_batch_failure_marks_every_app_failed() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(404));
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
        // Not checked again within a day, and no switch to the fallback.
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
                 the next try is in 24 h",
            ),
            (
                Lang::En,
                2,
                "Could not fetch the store data: there was no data for 2 games in this batch; \
                 the next try is in 24 h",
            ),
            (
                Lang::ZhTw,
                1,
                "抓取商店資料失敗：這一批有 1 款沒有拿到資料，24 小時內不重試", // cjk-ok: zh-TW wording
            ),
            (
                Lang::ZhTw,
                2,
                "抓取商店資料失敗：這一批有 2 款沒有拿到資料，24 小時內不重試", // cjk-ok: zh-TW wording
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

    #[test]
    fn games_without_data_name_the_next_try_of_their_source() {
        for (src, want) in [
            (Source::StoreItems(Lang::En), "the next try is in 24 h"),
            (Source::Price(Region::Tw), "the next try is in 6 h"),
            (Source::DlcNames(Lang::En), "the next try is in 1 h"),
        ] {
            with_lang(Lang::En, || {
                let mut r = Rig::new();
                r.w.store_items(src, &[1], &[]);
                assert_eq!(Rig::errors_containing(&r.events(), want), 1, "{want}");
            });
        }
    }

    fn portal(lang: Lang) -> String {
        let name = lang.code();
        format!(
            r#"{{"response":{{"store_items":[{{"id":620,"success":1,"name":"{name}","assets":
            {{"asset_url_format":"steam/apps/620/${{FILENAME}}?t=1","header":"ab/header.jpg"}}}}]}}}}"#
        )
    }

    fn name_in(r: &Rig, lang: Lang) -> String {
        row_from_cache(&r.w.cache, 620, lang, Region::Tw, None, None).name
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

    /// A game that GetItems does not have, and whose reviews, price and cover can all be had.
    fn rig_with_delisted_game() -> Rig {
        let r = Rig::new();
        let gone = r#"{"id":620,"success":15}"#;
        let store = Source::StoreItems(Lang::ZhTw);
        put(&r.w.cache, 620, store, gone, now_secs());
        r.serve_all_ok();
        r.net
            .route(PRICE_URL, Reply::ok(fx!("price_items_ok.json")));
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
        r
    }

    fn calls(r: &Rig) -> [usize; 4] {
        ["api/appdetails", "GetAppReviews", PRICE_URL, "steamstatic"].map(|u| r.net.calls_to(u))
    }

    fn ask_price(r: &mut Rig) {
        r.w.handle(Job::Prices(Lang::ZhTw, Region::Tw, vec![620]));
        drain_queue(r);
    }

    /// Only the store is unreachable: the reviews and the price come from another host. The cover
    /// waits, as its address is in the store data.
    #[test]
    fn down_store_does_not_hold_up_what_other_hosts_have() {
        let mut r = rig_with_delisted_game();
        r.net.route("api/appdetails", Reply::Network);
        ask_price(&mut r);
        for _ in 0..5 {
            r.w.probe_network();
            drain_queue(&mut r);
        }
        assert_eq!(calls(&r), [6, 1, 1, 0]);
        // Known to be down before its turn: not asked, and the same for the others.
        let mut r = rig_with_delisted_game();
        r.w.down_hosts.insert("store.steampowered.com".into());
        ask_price(&mut r);
        assert_eq!(calls(&r), [0, 1, 1, 0]);
        assert!(r.w.needs_probe());
        r.w.probe_network();
        drain_queue(&mut r);
        assert_eq!(calls(&r), [1, 1, 1, 1]);
        assert!(!r.w.needs_probe());
    }

    /// The other way round: without the API there is still the store data, and the cover it names.
    #[test]
    fn down_api_does_not_hold_up_store_data_and_cover() {
        let mut r = rig_with_delisted_game();
        r.net.route("api.steampowered.com", Reply::Network);
        ask_price(&mut r);
        assert_eq!(calls(&r), [1, 1, 0, 1], "one request finds the API down");
        assert!(r.w.net_failed.contains_key(&620));
    }

    /// Both hosts are down: as soon as one of them answers, what it has is asked for, in whichever
    /// order they come back.
    #[test]
    fn a_game_waits_for_each_of_its_down_hosts() {
        let store = "store.steampowered.com";
        let api = "api.steampowered.com";
        for (back, asked) in [(store, [2, 1, 0, 1]), (api, [1, 2, 1, 0])] {
            let mut r = rig_with_delisted_game();
            r.net.route("api/appdetails", Reply::Network);
            r.net.route("GetAppReviews", Reply::Network);
            ask_price(&mut r);
            assert_eq!(calls(&r), [1, 1, 0, 0]);
            r.serve_all_ok();
            r.net
                .route(PRICE_URL, Reply::ok(fx!("price_items_ok.json")));
            r.w.note_response(&format!("https://{back}/"), &Ok(()));
            drain_queue(&mut r);
            assert_eq!(calls(&r), asked, "{back} is back");
            assert!(r.w.needs_probe(), "for the other one");
        }
    }

    /// One host is paused and another down: the game stays in the queue for the first, and the
    /// probe knows of the second.
    #[test]
    fn a_game_can_wait_for_a_pause_and_a_down_host() {
        let mut r = rig_with_delisted_game();
        r.net.route("api/appdetails", Reply::Network);
        r.net.route("GetAppReviews", Reply::status(429));
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        assert!(r.w.net_failed.is_empty());
        assert!(r.w.needs_probe());
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        assert_eq!(calls(&r), [1, 1, 0, 0], "neither is asked again meanwhile");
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
        r.net.route("german", Reply::status(404));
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
        r.w.stuck_on("host", 5);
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
