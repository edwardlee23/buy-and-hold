//! 背景抓取測試共用的 worker：假網路、記憶體快取與暫存資料夾。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use super::{Event, Worker, now_secs};
use crate::cache::{Cache, Source};
use crate::fetch::http::testing::{FakeClock, FakeTransport, Reply, fake_http};
use crate::i18n::Lang;

macro_rules! fx {
    ($n:literal) => {
        include_str!(concat!("../../tests/fixtures/api/", $n))
    };
}
pub(super) use fx;

/// 當成下載到的縮圖：要真的是圖片才會存檔。
pub(super) const IMAGE: &[u8] = include_bytes!("../../assets/icon-16.png");

pub(super) fn put(cache: &Cache, appid: u32, src: Source, body: &str, at: i64) {
    cache.put_ok(appid, src, body, at).unwrap();
}

pub(super) fn portal_cache() -> Cache {
    let c = Cache::open_in_memory().unwrap();
    let now = now_secs();
    put(
        &c,
        620,
        Source::AppDetails(Lang::ZhTw),
        fx!("appdetails_ok.json"),
        now,
    );
    put(
        &c,
        620,
        Source::Reviews(Lang::ZhTw),
        fx!("reviews_ok.json"),
        now,
    );
    c
}

/// 測試用暫存資料夾；離開作用域（含 panic）時清除。
pub(super) struct TempDir(pub(super) PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) static RIG_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 以假網路、記憶體快取與暫存資料夾組成的 worker。
pub(super) struct Rig {
    pub(super) w: Worker,
    pub(super) net: FakeTransport,
    pub(super) clock: FakeClock,
    pub(super) rx: Receiver<Event>,
    _dir: TempDir,
}

impl Rig {
    pub(super) fn new() -> Self {
        Self::with_cache(Cache::open_in_memory().unwrap())
    }

    pub(super) fn with_cache(cache: Cache) -> Self {
        let n = RIG_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("scs-rig-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let net = FakeTransport::default();
        let clock = FakeClock::new();
        let (tx, rx) = mpsc::channel();
        let mut w = Worker::new(
            fake_http(&net, &clock),
            cache,
            root.join("thumbs"),
            Some(root.join("steam")),
            Arc::new(|| {}),
            tx,
            Arc::default(),
        );
        w.lang = Lang::ZhTw;
        Self {
            w,
            net,
            clock,
            rx,
            _dir: TempDir(root),
        }
    }

    /// 每個來源都回正常內容（以 Portal 2 的樣本）。
    pub(super) fn serve_all_ok(&self) {
        self.net
            .route("GetItems", Reply::ok(fx!("store_items_ok.json")));
        self.net
            .route("api/appdetails", Reply::ok(fx!("appdetails_ok.json")));
        self.net
            .route("GetAppReviews", Reply::ok(fx!("reviews_ok.json")));
    }

    pub(super) fn events(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }

    pub(super) fn errors_containing(evs: &[Event], needle: &str) -> usize {
        evs.iter()
            .filter(|e| matches!(e, Event::Error(m) if m.contains(needle)))
            .count()
    }
}

/// 自編的好友 accountid（不是真實帳號）。
pub(super) const FRIEND: u32 = 111;

pub(super) const ME: u64 = 76_561_197_960_265_729;

/// 佇列跑完（不含縮圖下載以外的等待）。
pub(super) fn drain_queue(r: &mut Rig) {
    while let Some(id) = r.w.queue.pop() {
        r.w.process(id);
        r.w.queue.finish();
    }
}
