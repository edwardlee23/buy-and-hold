//! 縮圖下載。

use std::path::{Path, PathBuf};

use super::report::{ErrorKind, FetchKind};
use super::source::thumb_download_url;
use super::{Event, Worker, now_secs};
use crate::fetch::FetchError;
use crate::fetch::http::host_of;
use crate::thumbs::{ThumbSource, resolve_thumb};

/// 寫入 `dir/<appid>.jpg`：先寫 `.tmp` 再改名，避免半個檔案。
pub(super) fn save_thumb(dir: &Path, appid: u32, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{appid}.jpg.tmp"));
    let path = dir.join(format!("{appid}.jpg"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// 內容是不是介面顯示得了的圖片（JPEG、PNG）；空的、HTML 或壞掉的圖都不是。
fn is_image(bytes: &[u8]) -> bool {
    image::load_from_memory(bytes).is_ok()
}

pub(super) enum ThumbStep {
    Done,
    /// 延後；帶著造成延後的主機。
    Deferred(String),
    NetworkFailed,
}

impl Worker {
    /// 只在 Steam 圖庫與自己的縮圖目錄都沒有時下載，只寫入 thumbs_dir。
    /// 強制更新時，自己的目錄已有舊檔也下載；失敗就留著舊檔。
    /// 網址取自商店資料，所以商店資料延後時（details_wait 是造成延後的主機）縮圖也延後。
    pub(super) fn fetch_thumb(&mut self, appid: u32, details_wait: Option<String>) -> ThumbStep {
        if self.thumb_failed.contains(&appid) {
            return ThumbStep::Done;
        }
        let has_old = match resolve_thumb(self.steam_root.as_deref(), &self.thumbs_dir, appid) {
            ThumbSource::NeedDownload => false,
            ThumbSource::OwnCache(_) if self.thumb_forced.contains(&appid) => true,
            ThumbSource::OwnCache(_) | ThumbSource::SteamCache(_) => {
                self.thumb_forced.remove(&appid);
                return ThumbStep::Done;
            }
        };
        match self.cache.thumb_failed_recently(appid, now_secs()) {
            Ok(true) => {
                // 先前的執行下載失敗過：不再請求，但讓 UI 顯示「無資料」。
                self.thumb_failed.insert(appid);
                self.send(Event::ThumbFailed(appid));
                return ThumbStep::Done;
            }
            Ok(false) => {}
            Err(e) => self.report(ErrorKind::CacheRead, &format!("讀取快取失敗：{e}")),
        }
        if let Some(host) = details_wait {
            return ThumbStep::Deferred(host);
        }
        let url = thumb_download_url(&self.cache, appid);
        if self.http.is_paused(&url) {
            return ThumbStep::Deferred(host_of(&url));
        }
        if self.skip_down_host(&url, appid) {
            return ThumbStep::NetworkFailed;
        }
        let fetched = self.http.get_bytes(&url);
        self.note_response(&url, &fetched);
        let image = fetched.and_then(|bytes| {
            if is_image(&bytes) {
                Ok(bytes)
            } else {
                Err(FetchError::Parse("縮圖的內容不是圖片".to_string()))
            }
        });
        match image {
            Ok(bytes) => match save_thumb(&self.thumbs_dir, appid, &bytes) {
                Ok(path) => self.send(Event::ThumbReady(appid, path)),
                Err(e) => {
                    self.thumb_failed.insert(appid);
                    self.send(Event::ThumbFailed(appid));
                    self.send(Event::Error(format!("縮圖寫入失敗：{e}")));
                }
            },
            Err(FetchError::RateLimited) => return ThumbStep::Deferred(host_of(&url)),
            Err(e @ FetchError::Network(_)) => {
                self.network_failed(&url, &[appid], &e);
                return ThumbStep::NetworkFailed;
            }
            Err(e) => {
                self.thumb_failed.insert(appid);
                if has_old {
                    let msg = format!("更新縮圖失敗：{e}（沿用舊圖）");
                    self.report(ErrorKind::Fetch(FetchKind::Thumbnail), &msg);
                }
                if let Err(e) = self.cache.put_thumb_failed(appid, now_secs()) {
                    self.report(ErrorKind::CacheWrite, &format!("寫入快取失敗：{e}"));
                }
                self.send(Event::ThumbFailed(appid));
            }
        }
        self.thumb_forced.remove(&appid);
        ThumbStep::Done
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::Job;
    use super::super::batch::Outcome;
    use super::super::test_rig::{IMAGE, RIG_COUNTER, Rig, TempDir};
    use super::*;
    use crate::cache::Cache;
    use crate::fetch::http::testing::Reply;

    #[test]
    fn thumb_waits_for_deferred_store_items() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("GetItems", Reply::status(429));
        // 只有 GetItems 一個來源，被限流時這一款沒有任何進展。
        assert_eq!(r.w.process(620), Outcome::Deferred { progressed: false });
        assert_eq!(r.net.calls_to("steamstatic"), 0, "商店資料延後時縮圖也延後");
        assert!(
            !r.events()
                .iter()
                .any(|e| matches!(e, Event::ThumbFailed(_)))
        );
        // 暫停結束後：先抓 GetItems，再用它的圖片網址下載縮圖。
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
            std::fs::read(ready.expect("縮圖應下載完成")).unwrap(),
            IMAGE
        );
    }

    /// 備援的 appdetails 也可能帶來圖片網址：它被限流時縮圖一起等。
    #[test]
    fn thumb_waits_for_rate_limited_appdetails() {
        let mut r = Rig::new();
        r.serve_all_ok();
        r.net.route("api/appdetails", Reply::status(429));
        r.w.process(12345); // 樣本裡查無的款。
        assert_eq!(r.net.calls_to("api/appdetails"), 1);
        assert_eq!(r.net.calls_to("steamstatic"), 0);
    }

    /// Steam 目錄樹下每個檔案與資料夾的相對路徑與內容（資料夾為 None）。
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

    /// AGENTS.md：不寫入 Steam 目錄。下載縮圖後 Steam 目錄樹不變，檔案只出現在本程式的 thumbs。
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
        let path = ready.expect("縮圖應下載完成");
        assert_eq!(snapshot_tree(&steam), before, "Steam 目錄不得有任何變動");
        assert_eq!(path, r.w.thumbs_dir.join("620.jpg"));
        assert_eq!(std::fs::read(&path).unwrap(), IMAGE);
    }

    #[test]
    fn thumb_404_sends_thumb_failed() {
        let mut r = Rig::new();
        r.serve_all_ok();
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
        assert!(r.events().contains(&Event::ThumbFailed(620)));
        assert!(r.w.cache.thumb_failed_recently(620, now_secs()).unwrap());
    }

    #[test]
    fn thumb_that_is_not_an_image_is_a_failure() {
        for body in ["", "<!DOCTYPE html><html></html>"] {
            let mut r = Rig::new();
            r.serve_all_ok();
            r.net.route("header_tchinese.jpg", Reply::ok(body));
            assert_eq!(r.w.process(620), Outcome::Finished);
            assert_eq!(r.net.calls_to("steamstatic"), 1);
            let evs = r.events();
            assert!(!evs.iter().any(|e| matches!(e, Event::ThumbReady(..))));
            assert!(evs.contains(&Event::ThumbFailed(620)));
            assert!(!r.w.thumbs_dir.join("620.jpg").exists());
            assert!(r.w.cache.thumb_failed_recently(620, now_secs()).unwrap());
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
            assert_eq!(r.net.calls_to("steamstatic"), 1);
            assert!(r.events().contains(&Event::ThumbFailed(620)));
        }
        // 第二次執行：一天內不再下載，但仍告訴 UI 縮圖沒有。
        let mut r = Rig::with_cache(Cache::open(&path).unwrap());
        assert_eq!(r.w.process(620), Outcome::Finished);
        assert_eq!(r.net.calls_to("steamstatic"), 0);
        assert!(r.events().contains(&Event::ThumbFailed(620)));
        // 強制更新這一款：清掉失敗紀錄，會再下載。
        r.serve_all_ok();
        r.w.handle(Job::ForceOne(620));
        assert_eq!(r.w.queue.pop(), Some(620));
        r.w.process(620);
        assert_eq!(r.net.calls_to("steamstatic"), 1);
    }

    #[test]
    fn save_thumb_creates_dir_and_leaves_no_tmp() {
        let root = std::env::temp_dir().join(format!("scs-thumb-test-{}", std::process::id()));
        let _guard = TempDir(root.clone());
        let dir = root.join("thumbs");
        let p = save_thumb(&dir, 42, b"jpeg").unwrap();
        assert_eq!(p, dir.join("42.jpg"));
        assert_eq!(std::fs::read(&p).unwrap(), b"jpeg");
        assert!(!dir.join("42.jpg.tmp").exists());
        save_thumb(&dir, 42, b"new").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
    }
}
