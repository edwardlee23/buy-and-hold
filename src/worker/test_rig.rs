//! Worker shared by the background fetch tests: fake network, in-memory cache and a temporary folder.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use super::{Event, Job, Worker, now_secs};
use crate::cache::{Cache, Source};
use crate::fetch::http::testing::{FakeClock, FakeTransport, Reply, fake_http};
use crate::i18n::Lang;

macro_rules! fx {
    ($n:literal) => {
        include_str!(concat!("../../tests/fixtures/api/", $n))
    };
}
pub(super) use fx;

/// Stands in for a downloaded thumbnail: it is saved only when it really is an image.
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

/// Temporary folder for tests; removed when it leaves scope (panics included).
pub(super) struct TempDir(pub(super) PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) static RIG_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A worker made of a fake network, an in-memory cache and a temporary folder.
pub(crate) struct Rig {
    pub(super) w: Worker,
    pub(crate) net: FakeTransport,
    pub(super) clock: FakeClock,
    pub(super) rx: Receiver<Event>,
    _dir: TempDir,
    /// Of a cache file; after w, so it is deleted once the file is closed.
    _cache_dir: Option<TempDir>,
}

impl Rig {
    pub(super) fn new() -> Self {
        Self::with_cache(Cache::open_in_memory().unwrap())
    }

    pub(crate) fn with_cache(cache: Cache) -> Self {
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
            _cache_dir: None,
        }
    }

    /// A worker with a cache file. The App replaces the key at the last moment: when the worker
    /// writes for the first time, after all it checked before.
    pub(super) fn with_key_replaced_before_the_write() -> Self {
        let n = RIG_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bnh-key-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || Cache::open(&dir.join("cache.sqlite")).unwrap();
        let mut r = Self::with_cache(open());
        r._cache_dir = Some(TempDir(dir.clone()));
        let version = r.w.key_version.clone();
        // As App::use_key: first the version, then the cache.
        r.w.cache.delay_write_for_test(open(), move |cache| {
            version.store(1, std::sync::atomic::Ordering::Relaxed);
            cache.remove_friends().unwrap();
        });
        r
    }

    /// Every source returns normal content (from the Portal 2 sample).
    pub(super) fn serve_all_ok(&self) {
        self.net
            .route("GetItems", Reply::ok(fx!("store_items_ok.json")));
        self.net
            .route("api/appdetails", Reply::ok(fx!("appdetails_ok.json")));
        self.net
            .route("GetAppReviews", Reply::ok(fx!("reviews_ok.json")));
    }

    pub(crate) fn events(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }

    /// Does the jobs, then asks for what the table's lists have as long as it can.
    pub(crate) fn work_lists(&mut self, jobs: impl IntoIterator<Item = Job>) {
        for job in jobs {
            self.w.handle(job);
        }
        while let Some(list) = self.w.list_ready() {
            self.w.next_in_list(list);
        }
    }

    pub(super) fn errors_containing(evs: &[Event], needle: &str) -> usize {
        evs.iter()
            .filter(|e| matches!(e, Event::Error(m) if m.contains(needle)))
            .count()
    }
}

/// Invented friend accountid (not a real account).
pub(super) const FRIEND: u32 = 111;

pub(super) const ME: u64 = 76_561_197_960_265_729;

/// The queue has run to its end (not counting waits other than thumbnail downloads).
pub(super) fn drain_queue(r: &mut Rig) {
    while let Some(id) = r.w.queue.pop() {
        r.w.process(id);
        r.w.queue.finish();
    }
}
