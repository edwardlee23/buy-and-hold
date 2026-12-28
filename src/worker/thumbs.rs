//! Thumbnail downloads.

use std::path::{Path, PathBuf};

use super::report::{ErrorKind, FetchKind};
use super::source::{CoverSource, cover_source, fallback_covers};
use super::{Event, Worker, now_secs};
use crate::fetch::FetchError;
use crate::fetch::http::host_of;
use crate::fetch::parse::BadReply;
use crate::files;
use crate::i18n::Lang;
use crate::t;
use crate::thumbs::{CoverFrom, Picture, Thumb, find_thumb};

/// Writes the file of this picture under dir (Picture::file_name), as a whole: half a picture would stay, as it is only downloaded once.
pub(super) fn save_thumb(
    dir: &Path,
    appid: u32,
    picture: Picture,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = picture.file_name(appid);
    let path = dir.join(name);
    files::replace(&path, bytes)?;
    Ok(path)
}

/// Whether the content is a picture the interface can show (JPEG, PNG); empty content, HTML or a broken picture is not.
fn is_image(bytes: &[u8]) -> bool {
    image::load_from_memory(bytes).is_ok()
}

/// The name of the covers in down_hosts and net_failed after server errors for games in a row (see ServerErrors).
/// One name for all image hosts: they are the same service.
const COVERS: &str = "covers";

/// The name there of one cover with a server error that is not taken for an outage: only this cover waits for the probe,
/// and the others are still asked for.
fn one_cover(appid: u32) -> String {
    format!("{COVERS}/{appid}")
}

pub(super) enum ThumbStep {
    Done,
    /// Deferred; carries the host that caused the delay.
    Deferred(String),
    /// Network or server error: nothing is noted, and the cover is asked for again later.
    NetworkFailed,
}

impl Worker {
    /// Downloads only when neither the Steam library cache nor its own thumbnail folder has the picture lang should use, and writes only to thumbs_dir.
    /// On a forced update it downloads even when its own folder has an old file; on failure the old file stays.
    /// The URL comes from the store data, so when the store data is deferred (details_wait is the host that caused it) the thumbnail is deferred too.
    pub(super) fn fetch_thumb(
        &mut self,
        appid: u32,
        lang: Lang,
        details_wait: Option<String>,
    ) -> ThumbStep {
        if self.thumb_failed.contains(&appid) {
            return ThumbStep::Done;
        }
        let step = self.update_thumb(appid, lang, details_wait);
        if matches!(step, ThumbStep::Done) {
            self.thumb_forced.remove(&appid);
        }
        step
    }

    fn thumb(&self, appid: u32, pictures: &[Picture]) -> Option<Thumb> {
        find_thumb(
            self.steam_root.as_deref(),
            &self.thumbs_dir,
            appid,
            pictures,
        )
    }

    /// An earlier run failed to download this picture from there (within 1 day): no new request, but the UI is told to show "no data".
    fn thumb_failed_before(&mut self, appid: u32, picture: Picture, from: CoverFrom) -> bool {
        let failed = (self.cache).thumb_failed_recently(appid, picture, from, now_secs());
        match failed {
            Ok(true) => {
                self.thumb_failed.insert(appid);
                self.send(Event::ThumbFailed(appid));
                true
            }
            Ok(false) => false,
            Err(e) => {
                self.report_cache_read(&e);
                false
            }
        }
    }

    /// The old file of Traditional Chinese is also the shared cover when the store gives that
    /// language the shared one: then it is copied, not downloaded again.
    fn share_old_thumb(&self, appid: u32) -> bool {
        let source = cover_source(&self.cache, appid, self.region, Lang::ZhTw);
        if source.named_in != Some(Lang::ZhTw) || source.picture != Picture::Shared {
            return false;
        }
        let old = Picture::Of(Lang::ZhTw).file_name(appid);
        let copied = std::fs::read(self.thumbs_dir.join(old))
            .and_then(|bytes| save_thumb(&self.thumbs_dir, appid, Picture::Shared, &bytes));
        match copied {
            Ok(path) => {
                self.send(Event::ThumbReady(appid, path));
                true
            }
            Err(_) => false,
        }
    }

    fn update_thumb(&mut self, appid: u32, lang: Lang, details_wait: Option<String>) -> ThumbStep {
        let own = Picture::Of(lang);
        let forced = self.thumb_forced.contains(&appid);
        let enough = |t: &Thumb| t.in_steam || !forced;
        let old = self.thumb(appid, &[own]);
        if old.as_ref().is_some_and(enough) {
            return ThumbStep::Done;
        }
        let source = cover_source(&self.cache, appid, self.region, lang);
        if source.picture == own && self.thumb_failed_before(appid, own, source.from) {
            return ThumbStep::Done;
        }
        if let Some(host) = details_wait {
            return ThumbStep::Deferred(host);
        }
        // Without store data in lang, the cover of another language is better than none, but not
        // better than any that is there.
        let of_another = matches!(source.picture, Picture::Of(l) if l != lang);
        let picture = if old.is_some() {
            if of_another {
                return ThumbStep::Done;
            }
            own
        } else {
            source.picture
        };
        if picture != own {
            let any = Picture::order(lang);
            let usable = if of_another { &any[..] } else { &[picture] };
            if self.thumb(appid, usable).as_ref().is_some_and(enough)
                || (!forced && !of_another && self.share_old_thumb(appid))
                || self.thumb_failed_before(appid, picture, source.from)
            {
                return ThumbStep::Done;
            }
        }
        self.download_thumb(appid, lang, &source, picture, true)
    }

    /// Downloads one cover and saves it as this picture. When it is not there and no cover is on disk, the first try
    /// (`first`) goes on with the covers that other languages use; a later try only notes that
    /// its cover failed.
    fn download_thumb(
        &mut self,
        appid: u32,
        lang: Lang,
        cover: &CoverSource,
        picture: Picture,
        first: bool,
    ) -> ThumbStep {
        let url = cover.url.as_str();
        if self.http.is_paused(url) {
            return ThumbStep::Deferred(host_of(url));
        }
        if self.skip_down_host(url, appid) || self.skip_down(COVERS, appid) {
            return ThumbStep::NetworkFailed;
        }
        let fetched = self.http.get_bytes(url);
        self.note_response(url, &fetched);
        let image = fetched.and_then(|bytes| {
            if is_image(&bytes) {
                Ok(bytes)
            } else {
                Err(FetchError::Parse(BadReply::NotAnImage))
            }
        });
        match image {
            Ok(bytes) => {
                match save_thumb(&self.thumbs_dir, appid, picture, &bytes) {
                    Ok(path) => self.send(Event::ThumbReady(appid, path)),
                    Err(e) => {
                        self.thumb_failed.insert(appid);
                        self.send(Event::ThumbFailed(appid));
                        self.send(Event::Error(t!("thumbs.not_saved", error = e)));
                    }
                }
                self.cover_server_errors_end();
            }
            Err(FetchError::RateLimited) => return ThumbStep::Deferred(host_of(url)),
            Err(e @ FetchError::Network(_)) => {
                self.network_failed(url, &[appid], &e);
                return ThumbStep::NetworkFailed;
            }
            Err(e @ FetchError::Http(500..)) => {
                if self.thumb(appid, &[picture]).is_some() {
                    self.report(ErrorKind::Thumbnail, &t!("thumbs.not_updated", error = e));
                } else {
                    self.report_fetch(FetchKind::Covers, e);
                }
                self.cover_server_error(appid);
                return ThumbStep::NetworkFailed;
            }
            Err(e) => {
                if !first {
                    self.note_thumb_failed(appid, picture, cover.from);
                    return ThumbStep::Done;
                }
                let any = self.thumb(appid, &Picture::order(lang)).is_some();
                if !any {
                    // Nothing to show instead: a cover that other languages use is better than none.
                    let step = self.download_fallback(appid, lang, url);
                    if !matches!(step, ThumbStep::Done) {
                        return step;
                    }
                } else {
                    if self.thumb(appid, &[picture]).is_some() {
                        self.report(ErrorKind::Thumbnail, &t!("thumbs.not_updated", error = e));
                    }
                    self.send(Event::ThumbFailed(appid));
                }
                self.thumb_failed.insert(appid);
                self.note_thumb_failed(appid, picture, cover.from);
            }
        }
        ThumbStep::Done
    }

    /// A server error says nothing about the cover, so nothing is noted. All of them wait for a probe, and go on
    /// waiting when it fails, as only an answer can end an outage (up to a limit, see ServerErrors). The UI then shows
    /// "no data" for the one that was tried, until it comes. Only one or two covers that fail while the server
    /// answered others are not probed twice: the error is about them. Another cover that comes brings them back.
    fn cover_server_error(&mut self, appid: u32) {
        let errors = self.server_errors.entry(COVERS).or_default();
        let again = errors.contains(appid);
        let outage = errors.add(appid);
        let given_up = errors.given_up();
        if again {
            self.send(Event::ThumbFailed(appid));
        }
        match outage {
            Some(ids) => self.wait_for_probe(COVERS, &ids),
            None if again && (self.covers_answered || given_up) => {}
            None => self.wait_for_probe(&one_cover(appid), &[appid]),
        }
    }

    /// A cover came, or is noted as missing: the server works, so those with a server error are asked for again, after
    /// what is in the queue. Only then, and not at every answer: such a cover is not asked for again itself, so two
    /// games cannot bring each other back without an end.
    fn cover_server_errors_end(&mut self) {
        self.covers_answered = true;
        let missed = self.server_errors.entry(COVERS).or_default().take();
        self.queue.merge(&missed);
        for appid in missed {
            self.requeue_stuck_on(&one_cover(appid));
        }
        self.requeue_stuck_on(COVERS);
    }

    /// Tries the covers of fallback_covers() in turn, except the address that failed and those that
    /// failed within a day, until one is saved. Tells the UI when none is.
    fn download_fallback(&mut self, appid: u32, lang: Lang, failed: &str) -> ThumbStep {
        let now = now_secs();
        for cover in fallback_covers(&self.cache, appid, self.region, lang) {
            let before = (self.cache).thumb_failed_recently(appid, cover.picture, cover.from, now);
            if cover.url == failed || before.unwrap_or(false) {
                continue;
            }
            let step = self.download_thumb(appid, lang, &cover, cover.picture, false);
            if !matches!(step, ThumbStep::Done) {
                return step;
            }
            // Saved, or it could not be saved and the UI was told so already.
            if self.thumb_failed.contains(&appid) || self.thumb(appid, &[cover.picture]).is_some() {
                return ThumbStep::Done;
            }
        }
        self.send(Event::ThumbFailed(appid));
        ThumbStep::Done
    }

    /// Notes for a day that this cover could not be downloaded.
    fn note_thumb_failed(&mut self, appid: u32, picture: Picture, from: CoverFrom) {
        match (self.cache).put_thumb_failed(appid, picture, from, now_secs()) {
            Ok(()) => self.cover_server_errors_end(),
            Err(e) => self.report_cache_write(&e),
        }
    }
}

#[cfg(test)]
mod tests {
    /// Where the covers of most tests come from.
    const TAIWAN: CoverFrom = CoverFrom::Store(Region::Tw);

    use std::time::Duration;

    use super::super::Job;
    use super::super::batch::Outcome;
    use super::super::test_rig::{IMAGE, RIG_COUNTER, Rig, TempDir, drain_queue, put};
    use super::*;
    use crate::cache::{Cache, Source};
    use crate::fetch::http::testing::Reply;
    use crate::region::Region;

    #[test]
    fn thumb_waits_for_deferred_store_items() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(429));
        // GetItems is the only source, so while it is rate limited this game makes no progress at all.
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        assert_eq!(
            r.net.calls_to("steamstatic"),
            0,
            "the thumbnail is deferred when the store data is"
        );
        assert!(
            !r.events()
                .iter()
                .any(|e| matches!(e, Event::ThumbFailed(_)))
        );
        // After the pause: GetItems first, then the thumbnail is downloaded from its image URL.
        r.clock.advance(Duration::from_secs(61));
        r.serve_all_ok();
        r.net
            .route("header_tchinese.jpg", Reply::Status(200, IMAGE.to_vec()));
        assert_eq!(r.w.process(620), Outcome::Finished);
        let evs = r.events();
        let ready = evs.iter().find_map(|e| match e {
            Event::ThumbReady(620, p) => Some(p.clone()),
            _ => None,
        });
        assert_eq!(
            std::fs::read(ready.expect("the thumbnail should be downloaded")).unwrap(),
            IMAGE
        );
    }

    /// The fallback appdetails may also bring an image URL: while it is rate limited the thumbnail waits too.
    #[test]
    fn thumb_waits_for_rate_limited_appdetails() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("api/appdetails", Reply::status(429));
        r.w.process(12345); // A game not found in the sample.
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(r.net.calls_to("steamstatic"), 0);
    }

    /// Relative path and content of every file and folder in the Steam folder tree (None for folders).
    fn snapshot_tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                if path.is_dir() {
                    out.push((rel, None));
                    stack.push(path);
                } else {
                    out.push((rel, Some(std::fs::read(&path).unwrap())));
                }
            }
        }
        out.sort();
        out
    }

    /// Store data of these games without the address of a cover: each is asked for at its fixed address.
    fn without_covers(ids: impl IntoIterator<Item = u32>) -> Rig {
        let r = Rig::new();
        for id in ids {
            let body = format!(r#"{{"id":{id},"success":1,"name":"N"}}"#);
            put(
                &r.w.cache,
                id,
                Source::StoreItems(Lang::En),
                &body,
                now_secs(),
            );
        }
        r
    }

    /// Goes through the queue, which has to come to its end.
    fn refresh(r: &mut Rig, ids: impl IntoIterator<Item = u32>) {
        r.w.handle(Job::Refresh(Lang::En, ids.into_iter().collect()));
        drain_bounded(r);
    }

    fn drain_bounded(r: &mut Rig) {
        for _ in 0..1000 {
            let Some(id) = r.w.queue.pop() else {
                return;
            };
            r.w.process(id);
            r.w.queue.finish();
        }
        panic!("the queue never ends");
    }

    /// A server error says nothing about the cover: it is asked for again when the user asks, after
    /// a restart, after a while, and when another cover comes.
    #[test]
    fn a_cover_is_asked_for_again_after_a_server_error() {
        for status in [500, 503, 599] {
            for how in ["refresh", "restart", "probe", "another cover"] {
                let mut r = without_covers([1, 2]);
                r.net.route("steamstatic", Reply::status(status));
                refresh(&mut r, [1]);
                assert_eq!(r.net.calls_to("steamstatic"), 1);
                let failed = (r.w.cache).thumb_failed_recently(
                    1,
                    Picture::Shared,
                    CoverFrom::Fixed,
                    now_secs(),
                );
                assert!(!failed.unwrap(), "{status}");
                let events = r.events();
                assert!(!events.contains(&Event::ThumbFailed(1)));
                let want = format!("Could not fetch the images: HTTP error: {status}");
                assert!(events.contains(&Event::Error(want)), "{events:?}");
                assert!(r.w.needs_probe());
                serve_covers(&r);
                match how {
                    "refresh" => refresh(&mut r, [1]),
                    "restart" => {
                        let cache =
                            std::mem::replace(&mut r.w.cache, Cache::open_in_memory().unwrap());
                        r = Rig::with_cache(cache);
                        serve_covers(&r);
                        refresh(&mut r, [1]);
                    }
                    "probe" => {
                        r.w.probe_network();
                        drain_bounded(&mut r);
                    }
                    _ => {
                        r.w.queue.merge(&[2]);
                        drain_bounded(&mut r);
                    }
                }
                assert!(files(&r).contains(&"1_shared.jpg".into()), "{status} {how}");
                assert!(!r.w.needs_probe(), "{how}");
            }
        }
    }

    /// The image server is down: it is left alone after a few requests, and every cover comes once
    /// a probe finds it back.
    #[test]
    fn an_outage_of_the_image_server_costs_a_few_requests() {
        let mut r = without_covers(1..=100);
        r.net.route("steamstatic", Reply::status(503));
        refresh(&mut r, 1..=100);
        assert_eq!(r.net.calls_to("steamstatic"), 3);
        for n in 1..=5 {
            assert!(r.w.needs_probe());
            r.w.probe_network();
            drain_bounded(&mut r);
            assert_eq!(r.net.calls_to("steamstatic"), 3 + n, "one for each probe");
        }
        serve_covers(&r);
        r.w.probe_network();
        drain_bounded(&mut r);
        assert_eq!(files(&r).len(), 100);
        assert_eq!(r.net.calls_to("steamstatic"), 108);
        assert!(!r.w.needs_probe());
    }

    /// Goes on for this many probes, and tells how many requests for covers they cost.
    fn probe(r: &mut Rig, times: usize) -> usize {
        let before = r.net.calls_to("steamstatic");
        for _ in 0..times {
            r.w.probe_network();
            drain_bounded(r);
        }
        r.net.calls_to("steamstatic") - before
    }

    /// However long the outage took, and however few covers wait: one request for each probe, and
    /// all covers come after it.
    #[test]
    fn a_long_outage_of_the_image_server_leaves_no_cover_out() {
        for count in [1, 2, 3, 10] {
            let mut r = without_covers(1..=count);
            r.net.route("steamstatic", Reply::status(503));
            refresh(&mut r, 1..=count);
            assert!(!r.events().contains(&Event::ThumbFailed(1)));
            assert_eq!(probe(&mut r, 30), 30, "{count}");
            assert!(r.w.needs_probe(), "{count}");
            let told = r.events().contains(&Event::ThumbFailed(1));
            assert!(told, "not said to be on its way for good");
            serve_covers(&r);
            assert_eq!(probe(&mut r, 1), count as usize);
            assert_eq!(files(&r).len(), count as usize);
            assert!(!r.w.needs_probe());
        }
    }

    /// The other covers were answered: this one is tried by one probe more, and then there is no data.
    #[test]
    fn a_cover_that_alone_gets_server_errors_ends_as_no_data() {
        let mut r = without_covers([1, 2, 3]);
        serve_covers(&r);
        r.net.route("/apps/3/", Reply::status(500));
        refresh(&mut r, [1, 2, 3]);
        assert!(r.w.needs_probe());
        assert!(!r.events().contains(&Event::ThumbFailed(3)));
        assert_eq!(probe(&mut r, 1), 1);
        assert!(r.events().contains(&Event::ThumbFailed(3)));
        assert!(!r.w.needs_probe());
    }

    /// Refresh, and another language, start afresh: a cover that was given up gets its probe again.
    #[test]
    fn a_new_job_forgets_the_server_errors_of_covers() {
        for lang in [Lang::En, Lang::De] {
            let mut r = without_covers([1, 2]);
            serve_covers(&r);
            r.net.route("/apps/2/", Reply::status(500));
            refresh(&mut r, [1, 2]);
            probe(&mut r, 1);
            assert!(!r.w.needs_probe());
            if lang == Lang::En {
                refresh(&mut r, [2]);
            } else {
                r.w.handle(Job::Prices(lang, Region::Tw, vec![]));
                r.w.queue.merge(&[2]);
                drain_bounded(&mut r);
            }
            assert!(r.w.needs_probe(), "{lang:?}");
            serve_covers(&r);
            r.net.route("/apps/2/", Reply::Status(200, IMAGE.to_vec()));
            probe(&mut r, 1);
            assert_eq!(files(&r).len(), 2);
        }
    }

    /// Covers that never get an answer, with no other one to ask for, are not asked for ever.
    #[test]
    fn covers_without_any_answer_are_given_up_after_a_while() {
        for count in [1, 2, 3, 4] {
            let mut r = without_covers(1..=count);
            r.net.route("steamstatic", Reply::status(500));
            refresh(&mut r, 1..=count);
            probe(&mut r, 100);
            assert!(r.w.needs_probe(), "{count}");
            probe(&mut r, 100);
            assert!(!r.w.needs_probe(), "{count}");
            // The limit, and the last turn of each of the others.
            let calls = 120 + count as usize - 1;
            assert_eq!(r.net.calls_to("steamstatic"), calls, "{count}");
        }
    }

    /// Two covers that always get a server error neither hold up the others nor are asked for ever.
    #[test]
    fn covers_that_always_get_a_server_error_do_not_stop_the_rest() {
        let mut r = without_covers(1..=20);
        serve_covers(&r);
        for id in ["/apps/1/", "/apps/2/"] {
            r.net.route(id, Reply::status(500));
        }
        refresh(&mut r, 1..=20);
        for _ in 0..20 {
            r.w.probe_network();
            drain_bounded(&mut r);
        }
        assert_eq!(files(&r).len(), 18);
        assert!(!r.w.needs_probe());
        let calls = r.net.calls_to("steamstatic");
        assert!(calls < 30, "{calls}");
    }

    /// The covers of a language are missing while the shared ones get a server error: the answers
    /// about the first ones do not have the games ask in turn without an end.
    #[test]
    fn a_missing_cover_does_not_bring_back_those_with_a_server_error() {
        let mut r = Rig::new();
        for id in [1, 2] {
            for (lang, file) in [(Lang::En, "header_english.jpg"), (Lang::De, "header.jpg")] {
                let body = format!(
                    r#"{{"id":{id},"success":1,"name":"N","assets":{{"asset_url_format":"steam/apps/{id}/${{FILENAME}}?t=1","header":"ab/{file}"}}}}"#
                );
                put(&r.w.cache, id, Source::StoreItems(lang), &body, now_secs());
            }
        }
        r.net.route("header_english.jpg", Reply::status(404));
        r.net.route("ab/header.jpg", Reply::status(503));
        refresh(&mut r, [1, 2]);
        assert_eq!(r.net.calls_to("ab/header.jpg"), 2);
        r.net
            .route("ab/header.jpg", Reply::Status(200, IMAGE.to_vec()));
        refresh(&mut r, [1, 2]);
        assert_eq!(files(&r), ["1_shared.jpg", "2_shared.jpg"]);
    }

    /// A 4xx is an answer about this cover: not asked for again for a day, also after a restart.
    #[test]
    fn a_cover_that_is_not_there_is_left_for_a_day() {
        for status in [400, 403, 404, 499] {
            let mut r = without_covers([1]);
            r.net.route("steamstatic", Reply::status(status));
            for _ in 0..2 {
                refresh(&mut r, [1]);
                r.w.thumb_failed.clear();
            }
            assert_eq!(r.net.calls_to("steamstatic"), 1, "{status}");
            assert!(r.events().contains(&Event::ThumbFailed(1)));
            assert!(!r.w.needs_probe());
        }
    }

    /// AGENTS.md: never write in the Steam folder. After downloading a thumbnail the Steam folder tree is unchanged, and the file appears only in this program's thumbs.
    #[test]
    fn thumb_download_never_writes_steam_dir() {
        let mut r = Rig::new();
        let steam = r.w.steam_root.clone().unwrap();
        let cache_dir = steam.join("appcache").join("librarycache");
        std::fs::create_dir_all(cache_dir.join("10")).unwrap();
        std::fs::write(cache_dir.join("10").join("header.jpg"), b"other").unwrap();
        std::fs::write(steam.join("steam.exe"), b"exe").unwrap();
        let before = snapshot_tree(&steam);
        r.serve_all_ok();
        r.net
            .route("header_tchinese.jpg", Reply::Status(200, IMAGE.to_vec()));
        assert_eq!(r.w.process(620), Outcome::Finished);
        let evs = r.events();
        let ready = evs.iter().find_map(|e| match e {
            Event::ThumbReady(620, p) => Some(p.clone()),
            _ => None,
        });
        let path = ready.expect("the thumbnail should be downloaded");
        assert_eq!(
            snapshot_tree(&steam),
            before,
            "the Steam folder must not change at all"
        );
        assert_eq!(path, r.w.thumbs_dir.join("620.jpg"));
        assert_eq!(std::fs::read(&path).unwrap(), IMAGE);
    }

    #[test]
    fn thumb_404_sends_thumb_failed() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("header_tchinese.jpg"), 1);
        assert_eq!(r.net.calls_to("steamstatic"), 2, "then the shared cover");
        assert!(r.events().contains(&Event::ThumbFailed(620)));
        for (picture, from) in [
            (Picture::Of(Lang::ZhTw), TAIWAN),
            (Picture::Shared, CoverFrom::Fixed),
        ] {
            let failed =
                r.w.cache
                    .thumb_failed_recently(620, picture, from, now_secs());
            assert!(failed.unwrap(), "{picture:?}");
        }
    }

    #[test]
    fn thumb_that_is_not_an_image_is_a_failure() {
        for body in ["", "<!DOCTYPE html><html></html>"] {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("header_tchinese.jpg", Reply::ok(body));
            assert_eq!(r.w.process(620), Outcome::Finished);
            assert_eq!(r.net.calls_to("header_tchinese.jpg"), 1);
            let evs = r.events();
            assert!(!evs.iter().any(|e| matches!(e, Event::ThumbReady(..))));
            assert!(evs.contains(&Event::ThumbFailed(620)));
            assert!(!r.w.thumbs_dir.join("620.jpg").exists());
            assert!(
                r.w.cache
                    .thumb_failed_recently(620, Picture::Of(Lang::ZhTw), TAIWAN, now_secs())
                    .unwrap()
            );
        }
    }

    #[test]
    fn thumb_failure_survives_restart() {
        let n = RIG_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            TempDir(std::env::temp_dir().join(format!("scs-thumbfail-{}-{n}", std::process::id())));
        let path = dir.0.join("cache.sqlite");
        {
            let mut r = Rig::with_cache(Cache::open(&path).unwrap());
            r.serve_all_ok();
            assert_eq!(r.w.process(620), Outcome::Finished);
            assert_eq!(r.net.calls_to("header_tchinese.jpg"), 1);
            assert!(r.events().contains(&Event::ThumbFailed(620)));
        }
        // Second run: no download again within one day, but the UI is still told there is no thumbnail.
        let mut r = Rig::with_cache(Cache::open(&path).unwrap());
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("steamstatic"), 0);
        assert!(r.events().contains(&Event::ThumbFailed(620)));
        // Force an update of this game: the failure record is cleared, and it is downloaded again.
        r.serve_all_ok();
        r.w.handle(Job::ForceOne(Lang::ZhTw, 620));
        assert_eq!(r.w.queue.pop(), Some(620));
        r.w.process(620);
        assert_eq!(r.net.calls_to("header_tchinese.jpg"), 1);
    }

    #[test]
    fn save_thumb_creates_dir_and_leaves_no_tmp() {
        let root = std::env::temp_dir().join(format!("scs-thumb-test-{}", std::process::id()));
        let _guard = TempDir(root.clone());
        let dir = root.join("thumbs");
        let p = save_thumb(&dir, 42, Picture::Of(Lang::ZhTw), b"jpeg").unwrap();
        assert_eq!(p, dir.join("42.jpg"));
        assert_eq!(std::fs::read(&p).unwrap(), b"jpeg");
        assert!(!dir.join("42.jpg.tmp").exists());
        save_thumb(&dir, 42, Picture::Of(Lang::ZhTw), b"new").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
    }

    const COVER: &str =
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/ab/";

    /// The store's answer in lang: the cover has this file name.
    fn name_cover(r: &Rig, lang: Lang, file: &str) {
        let body = format!(
            r#"{{"id":620,"success":1,"name":"N","assets":{{"asset_url_format":
            "steam/apps/620/${{FILENAME}}?t=1","header":"ab/{file}"}}}}"#
        );
        (r.w.cache)
            .put_ok(620, Source::StoreItems(lang), &body, now_secs())
            .unwrap();
    }

    fn serve_covers(r: &Rig) {
        r.net
            .route("steamstatic", Reply::Status(200, IMAGE.to_vec()));
    }

    fn files(r: &Rig) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&r.w.thumbs_dir)
            .map(|dir| {
                dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn update(r: &mut Rig, lang: Lang) {
        assert!(matches!(r.w.fetch_thumb(620, lang, None), ThumbStep::Done));
    }

    #[test]
    fn a_shared_cover_is_downloaded_once_for_all_languages() {
        let mut r = Rig::new();
        serve_covers(&r);
        for lang in Lang::ALL {
            name_cover(&r, lang, "header.jpg");
            update(&mut r, lang);
        }
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        assert_eq!(files(&r), ["620_shared.jpg"]);
    }

    #[test]
    fn a_cover_made_for_the_language_is_downloaded_beside_the_shared_one() {
        let mut r = Rig::new();
        serve_covers(&r);
        name_cover(&r, Lang::En, "header.jpg");
        name_cover(&r, Lang::ZhTw, "header_tchinese.jpg");
        name_cover(&r, Lang::De, "header_german.jpg");
        for lang in [
            Lang::En,
            Lang::ZhTw,
            Lang::De,
            Lang::En,
            Lang::ZhTw,
            Lang::De,
        ] {
            update(&mut r, lang);
        }
        assert_eq!(files(&r), ["620.jpg", "620_de.jpg", "620_shared.jpg"]);
        assert_eq!(r.net.calls_to("steamstatic"), 3);
        assert_eq!(r.net.calls_to(&format!("{COVER}header_german.jpg")), 1);
    }

    /// A file from before there were languages is the shared cover when the store says so.
    #[test]
    fn an_old_file_is_reused_for_the_shared_cover() {
        for (file, calls, want) in [
            ("header.jpg", 0, &b"old"[..]),
            ("header_tchinese.jpg", 1, IMAGE),
        ] {
            let mut r = Rig::new();
            serve_covers(&r);
            save_thumb(&r.w.thumbs_dir, 620, Picture::Of(Lang::ZhTw), b"old").unwrap();
            name_cover(&r, Lang::ZhTw, file);
            update(&mut r, Lang::ZhTw);
            assert!(r.events().is_empty(), "it is still the one of Chinese");
            name_cover(&r, Lang::En, "header.jpg");
            update(&mut r, Lang::En);
            let path = r.w.thumbs_dir.join("620_shared.jpg");
            assert_eq!(std::fs::read(&path).unwrap(), want, "{file}");
            assert_eq!(r.events(), [Event::ThumbReady(620, path)]);
            assert_eq!(r.net.calls_to("steamstatic"), calls, "{file}");
            assert!(files(&r).contains(&"620.jpg".to_owned()));
        }
    }

    /// Only the store's Chinese data tells which cover the old file is.
    #[test]
    fn an_old_file_is_not_shared_without_the_store_data_of_its_language() {
        let mut r = Rig::new();
        serve_covers(&r);
        save_thumb(&r.w.thumbs_dir, 620, Picture::Of(Lang::ZhTw), b"old").unwrap();
        name_cover(&r, Lang::En, "header.jpg");
        update(&mut r, Lang::En);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
    }

    #[test]
    fn a_missing_localized_cover_falls_back_to_the_shared_one() {
        let mut r = Rig::new();
        serve_covers(&r);
        r.net.route("header_german.jpg", Reply::status(404));
        name_cover(&r, Lang::De, "header_german.jpg");
        update(&mut r, Lang::De);
        let path = r.w.thumbs_dir.join("620_shared.jpg");
        assert_eq!(r.events(), [Event::ThumbReady(620, path)]);
        r.w.thumb_failed.clear();
        update(&mut r, Lang::De);
        assert_eq!(r.net.calls_to("header_german.jpg"), 1, "not for a day");
        assert_eq!(r.net.calls_to("steamstatic"), 2);
        let failed = |p| {
            r.w.cache
                .thumb_failed_recently(620, p, TAIWAN, now_secs())
                .unwrap()
        };
        assert!(failed(Picture::Of(Lang::De)) && !failed(Picture::Shared));
        assert!(!failed(Picture::Of(Lang::ZhTw)), "says nothing of Chinese");
    }

    /// A missing localized cover is replaced by one that the store data of another language
    /// names: the shared one first, then the cover of another language. The fixed address is
    /// not asked for while a language names a shared cover, and a cover that failed within a day
    /// is not asked for again.
    #[test]
    fn a_missing_localized_cover_falls_back_to_one_that_another_language_names() {
        let fixed = crate::fetch::http::thumb_url(620);
        let rig = |failed: &[Picture]| {
            let mut r = Rig::new();
            serve_covers(&r);
            r.net.route("header_german.jpg", Reply::status(404));
            name_cover(&r, Lang::De, "header_german.jpg");
            name_cover(&r, Lang::ZhTw, "header_tchinese.jpg");
            name_cover(&r, Lang::Ko, "header.jpg");
            for &picture in failed {
                (r.w.cache)
                    .put_thumb_failed(620, picture, TAIWAN, now_secs())
                    .unwrap();
            }
            update(&mut r, Lang::De);
            r
        };
        let r = rig(&[]);
        assert_eq!(files(&r), ["620_shared.jpg"]);
        assert_eq!(r.net.calls_to(&format!("{COVER}header.jpg")), 1);
        assert_eq!(r.net.calls_to("steamstatic"), 2);
        let r = rig(&[Picture::Shared]);
        assert_eq!(files(&r), ["620.jpg"]);
        assert_eq!(r.net.calls_to(&format!("{COVER}header_tchinese.jpg")), 1);
        assert_eq!(r.net.calls_to("steamstatic"), 2);
        let r = rig(&[Picture::Shared, Picture::Of(Lang::ZhTw)]);
        assert_eq!(files(&r), Vec::<String>::new());
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        assert_eq!(r.events(), [Event::ThumbFailed(620)]);
        assert_eq!(r.net.calls_to(&fixed), 0);
    }

    /// The shared cover is missing: those of other languages stand in for it, also one that is shared
    /// but at another address.
    #[test]
    fn a_missing_shared_cover_falls_back_to_those_of_other_languages() {
        for (other, want) in [
            ("header_tchinese.jpg", "620.jpg"),
            ("header_alt_assets_1.jpg", "620_shared.jpg"),
        ] {
            let mut r = Rig::new();
            serve_covers(&r);
            r.net.route("ab/header.jpg", Reply::status(404));
            name_cover(&r, Lang::En, "header.jpg");
            name_cover(&r, Lang::ZhTw, other);
            update(&mut r, Lang::En);
            assert_eq!(files(&r), [want]);
            assert_eq!(r.events().len(), 1, "only the cover that was saved");
            r.w.thumb_failed.clear();
            update(&mut r, Lang::En);
            assert_eq!(r.net.calls_to("ab/header.jpg"), 1, "not for a day");
            assert_eq!(r.net.calls_to("steamstatic"), 2);
        }
    }

    /// Game 10 is locked out of Taiwan, so nothing names its cover, and the fixed address has none.
    /// The store of another region names one: it is asked for, once, also after the program was
    /// closed and opened again on the same day.
    #[test]
    fn the_cover_of_another_store_region_is_asked_for_once() {
        for (restarted, there) in [(false, true), (true, true), (true, false)] {
            let mut r = Rig::new();
            let item = |of: &str| {
                Reply::ok(&format!(
                    r#"{{"response":{{"store_items":[{{"id":10,{of}}}]}}}}"#
                ))
            };
            let named = r#""success":1,"name":"G","assets":{"asset_url_format":"steam/apps/10/${FILENAME}?t=1","header":"ab/header.jpg"}"#;
            r.net
                .route("country_code%22%3A%22TW", item(r#""success":15"#));
            r.net.route("country_code%22%3A%22US", item(named));
            if there {
                r.net
                    .route("ab/header.jpg", Reply::Status(200, IMAGE.to_vec()));
            }
            let refresh = |r: &mut Rig, region| {
                r.w.handle(Job::Prices(Lang::En, region, vec![]));
                r.w.handle(Job::Refresh(Lang::En, vec![10]));
                drain_queue(r);
            };
            refresh(&mut r, Region::Tw);
            assert_eq!(r.net.calls_to("steamstatic"), 1);
            if restarted {
                r.w.thumb_failed.clear();
            }
            r.events();
            for _ in 0..2 {
                refresh(&mut r, Region::Us);
                r.w.thumb_failed.clear();
            }
            assert_eq!(r.net.calls_to("ab/header.jpg"), 1);
            assert_eq!(files(&r).len(), usize::from(there));
            // The fixed address is not asked for again either.
            refresh(&mut r, Region::Tw);
            assert_eq!(r.net.calls_to("steamstatic"), 2);
        }
    }

    /// When every cover that is named fails, the fixed address is the last one asked for.
    #[test]
    fn the_fixed_address_is_the_last_resort() {
        let mut r = Rig::new();
        r.net.route("steamstatic", Reply::status(404));
        r.net.route(
            &crate::fetch::http::thumb_url(620),
            Reply::Status(200, IMAGE.to_vec()),
        );
        name_cover(&r, Lang::De, "header_german.jpg");
        name_cover(&r, Lang::Ja, "header_japanese.jpg");
        update(&mut r, Lang::De);
        assert_eq!(files(&r), ["620_shared.jpg"]);
        assert_eq!(r.net.calls_to("steamstatic"), 3);
        let failed = |p| {
            r.w.cache
                .thumb_failed_recently(620, p, TAIWAN, now_secs())
                .unwrap()
        };
        assert!(failed(Picture::Of(Lang::De)) && failed(Picture::Of(Lang::Ja)));
        assert!(!failed(Picture::Shared));
        assert_eq!(r.events().len(), 1, "only the cover that was saved");
    }

    /// When any cover is there already, a failed one is not replaced by another download.
    #[test]
    fn a_missing_localized_cover_leaves_what_is_there() {
        let mut r = Rig::new();
        save_thumb(&r.w.thumbs_dir, 620, Picture::Of(Lang::Ko), b"old").unwrap();
        name_cover(&r, Lang::De, "header_german.jpg");
        update(&mut r, Lang::De);
        assert_eq!(r.events(), [Event::ThumbFailed(620)]);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        assert_eq!(files(&r), ["620_ko.jpg"]);
    }

    /// The shared cover could not be asked for: the localized one is not noted as failed, or the
    /// game would have no cover for a day.
    #[test]
    fn the_fallback_is_tried_again_after_a_pause() {
        let mut r = Rig::new();
        r.net.route("steamstatic", Reply::status(429));
        r.net.route("header_german.jpg", Reply::status(404));
        name_cover(&r, Lang::De, "header_german.jpg");
        assert!(matches!(
            r.w.fetch_thumb(620, Lang::De, None),
            ThumbStep::Deferred(_)
        ));
        let failed =
            (r.w.cache).thumb_failed_recently(620, Picture::Of(Lang::De), TAIWAN, now_secs());
        assert!(!failed.unwrap());
        assert!(r.events().is_empty() && r.w.thumb_failed.is_empty());
    }

    /// Without store data in the language, the cover named in another one is only for games that
    /// have none at all.
    #[test]
    fn the_cover_of_another_language_is_the_last_choice() {
        let mut r = Rig::new();
        serve_covers(&r);
        name_cover(&r, Lang::ZhTw, "header_tchinese.jpg");
        update(&mut r, Lang::De);
        assert_eq!(files(&r), ["620.jpg"], "under its own language");
        update(&mut r, Lang::De);
        update(&mut r, Lang::ZhTw);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        for have in [Picture::Shared, Picture::Of(Lang::Ko)] {
            let mut r = Rig::new();
            serve_covers(&r);
            name_cover(&r, Lang::ZhTw, "header_tchinese.jpg");
            save_thumb(&r.w.thumbs_dir, 620, have, b"x").unwrap();
            update(&mut r, Lang::De);
            assert_eq!(r.net.calls_to("steamstatic"), 0, "{have:?}");
        }
    }

    #[test]
    fn a_forced_update_replaces_the_cover_in_use() {
        for (lang, have, named, want) in [
            (Lang::ZhTw, "620.jpg", "header.jpg", &["620.jpg"][..]),
            (
                Lang::En,
                "620_shared.jpg",
                "header.jpg",
                &["620_shared.jpg"],
            ),
            (Lang::De, "620_de.jpg", "header_german.jpg", &["620_de.jpg"]),
            (
                Lang::En,
                "620.jpg",
                "header.jpg",
                &["620.jpg", "620_shared.jpg"],
            ),
        ] {
            let mut r = Rig::new();
            serve_covers(&r);
            std::fs::create_dir_all(&r.w.thumbs_dir).unwrap();
            std::fs::write(r.w.thumbs_dir.join(have), b"old").unwrap();
            name_cover(&r, Lang::ZhTw, "header.jpg");
            name_cover(&r, lang, named);
            r.w.thumb_forced.insert(620);
            update(&mut r, lang);
            assert_eq!(r.net.calls_to("steamstatic"), 1, "{lang:?} {have}");
            assert_eq!(files(&r), want);
            let new = std::fs::read(r.w.thumbs_dir.join(want[want.len() - 1])).unwrap();
            assert_eq!(new, IMAGE);
            assert!(r.w.thumb_forced.is_empty());
            r.events();
            update(&mut r, lang);
            assert!(r.events().is_empty(), "done");
        }
    }

    /// Forced, but the store has nothing in the language: the old cover stays.
    #[test]
    fn a_forced_update_does_not_take_the_cover_of_another_language() {
        let mut r = Rig::new();
        serve_covers(&r);
        save_thumb(&r.w.thumbs_dir, 620, Picture::Of(Lang::De), b"old").unwrap();
        name_cover(&r, Lang::ZhTw, "header_tchinese.jpg");
        r.w.thumb_forced.insert(620);
        update(&mut r, Lang::De);
        assert_eq!(r.net.calls_to("steamstatic"), 0);
        assert_eq!(files(&r), ["620_de.jpg"]);
    }

    /// Steam's own file of the language is used as it is, also in a forced update.
    #[test]
    fn steams_cover_of_the_language_needs_no_download() {
        for (file, named, calls) in [
            ("header_german.jpg", "header_german.jpg", 0),
            ("header.jpg", "header.jpg", 0),
            ("header.jpg", "header_german.jpg", 1),
        ] {
            let mut r = Rig::new();
            serve_covers(&r);
            let dir = r.w.steam_root.clone().unwrap();
            let dir = dir.join("appcache").join("librarycache").join("620");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), b"steam").unwrap();
            name_cover(&r, Lang::De, named);
            r.w.thumb_forced.insert(620);
            update(&mut r, Lang::De);
            assert_eq!(r.net.calls_to("steamstatic"), calls, "{file} {named}");
        }
    }
}
