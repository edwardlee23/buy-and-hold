//! 在背景執行緒讀取本機 Steam 檔案（全程唯讀），讀完再把結果送回 UI。
//!
//! Steam 正在寫入時檔案可能被鎖住，`read_bytes_with_retry` 會重試約 1 秒；
//! 放在背景執行緒，UI 才不會卡住。讀過一個帳號後，背景也會定期比對檔案的修改時間，
//! 變了就自動重讀。appcache\appinfo.vdf 不分帳號，只在第一次與檔案有變時才重讀；
//! 已安裝的遊戲（libraryfolders.vdf 與 appmanifest）每次讀取都重新掃描，兩者都監看：
//! 安裝或移除遊戲後，Steam 常常好幾個小時才改寫 libraryfolders.vdf。
//! 成就（appcache\stats）分帳號，切換帳號時一定讀，之後只在統計檔有變時才重讀。
//! Since format 42 the appinfo data is in up to 256 shard files in appcache\appinfo: the watch
//! compares the folder listing (names, sizes, times) and a change rereads only changed shards.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime};

use super::SteamError;
use super::achievements::{AchievementLoad, StatsStamp, load_achievements, stats_stamp};
use super::appinfo::{AppInfoReader, AppInfoStamp, AppMetaLoad, appinfo_stamp};
use super::collections::{Collection, collections_path, load_collections};
use super::installed::{
    InstalledScan, ManifestStamp, library_folders, library_folders_path, manifest_stamp,
};
use super::localconfig::{LocalPlay, load_localconfig, localconfig_path};
use super::paths::{Account, list_accounts, modified_time};

/// 這次讀取的用途，決定讀不到時怎麼處理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    /// 啟動或切換帳號：讀不到就沒有資料。
    Initial,
    /// 重讀同一個帳號（「重新抓取」或檔案有變）：讀不到時沿用上次的資料。
    Reload,
}

/// 一個帳號的收藏與遊玩資料。
#[derive(Debug)]
pub struct LocalLoad {
    /// UI 送出請求時給的編號；UI 據此丟掉切換帳號前的舊結果。
    pub generation: u64,
    pub kind: LoadKind,
    pub collections: Result<Vec<Collection>, SteamError>,
    pub local: Result<HashMap<u32, LocalPlay>, SteamError>,
    /// 本機已完整安裝的 appid（不分帳號）。
    pub installed: Result<HashSet<u32>, SteamError>,
    /// appinfo.vdf 的資料；None 表示和上次送出的結果相同（檔案沒變），沿用即可。
    pub app_meta: Option<Result<AppMetaLoad, SteamError>>,
    /// 這個帳號的成就完成度；None 表示和上次送出的結果相同（統計檔沒變），沿用即可。
    pub achievements: Option<Result<AchievementLoad, SteamError>>,
    /// 收藏檔、localconfig.vdf、libraryfolders.vdf（順序同 Stamps）的結果是不是和上次一樣的錯誤。
    /// 只有檔案沒變、又不是使用者或 UI 要求的讀取才算；已經提示過，不必再提示。
    pub repeated: [bool; 3],
}

/// 背景讀取送回 UI 的事件。
#[derive(Debug)]
pub enum LoaderEvent {
    Accounts(Result<Vec<Account>, SteamError>),
    /// 讀取結果較大，裝箱以免每個事件都佔那麼大。
    Loaded(Box<LocalLoad>),
}

enum Cmd {
    Accounts,
    Load {
        generation: u64,
        account_id: u32,
        kind: LoadKind,
    },
    /// 重讀目前的帳號；還沒讀過任何帳號就不做事。
    Reload,
}

/// 收藏檔、localconfig.vdf 與 libraryfolders.vdf 的修改時間；取不到為 None。
type Stamps = [Option<SystemTime>; 3];

fn stamps(root: &Path, account_id: u32) -> Stamps {
    [
        modified_time(&collections_path(root, account_id)),
        modified_time(&localconfig_path(root, account_id)),
        modified_time(&library_folders_path(root)),
    ]
}

/// 目前監看的帳號。
struct Watched {
    generation: u64,
    account_id: u32,
    stamps: Stamps,
    /// The errors of the last reading of these files (SteamError::identity); None when read.
    errors: [Option<String>; 3],
}

/// 背景讀取執行緒的把手；丟掉時執行緒隨之結束。
pub struct Loader {
    tx: Sender<Cmd>,
    rx: Receiver<LoaderEvent>,
}

fn read_account(
    root: &Path,
    generation: u64,
    account_id: u32,
    kind: LoadKind,
    installed: &mut InstalledState,
) -> LocalLoad {
    LocalLoad {
        generation,
        kind,
        collections: load_collections(root, account_id),
        local: load_localconfig(root, account_id),
        installed: installed.read(root),
        app_meta: None,
        achievements: None,
        repeated: [false; 3],
    }
}

/// 已安裝遊戲的讀取狀態（背景執行緒自己記，不分帳號）。
#[derive(Default)]
struct InstalledState {
    /// 上次讀到的收藏庫資料夾；libraryfolders.vdf 讀不到時沿用，繼續監看裡面的 appmanifest。
    folders: Vec<PathBuf>,
    /// 上次讀檔前量到的 appmanifest 狀態。
    seen: ManifestStamp,
    /// 上次的掃描結果；這次讀不到的 appmanifest 沿用它。
    scan: InstalledScan,
    /// 上次 libraryfolders.vdf 存在卻讀不到（例如被鎖住）。放開鎖不會改修改時間，監看時要試讀。
    library_unread: bool,
}

impl InstalledState {
    fn changed(&self, root: &Path) -> bool {
        manifest_stamp(&self.folders) != self.seen
            || self.scan.any_readable_again()
            || (self.library_unread && std::fs::read(library_folders_path(root)).is_ok())
    }

    fn read(&mut self, root: &Path) -> Result<HashSet<u32>, SteamError> {
        let result = library_folders(root).map(|folders| self.folders = folders);
        self.seen = manifest_stamp(&self.folders);
        // 檔案不存在不算：它出現時修改時間就會變。
        self.library_unread = matches!(&result, Err(SteamError::Io(_, e))
            if e.kind() != std::io::ErrorKind::NotFound);
        match result {
            Ok(()) => {
                self.scan = InstalledScan::read(&self.folders, &self.scan);
                Ok(self.scan.appids())
            }
            Err(e) => {
                // 這次沒有掃描：不清掉的話，檔案讀得到了監看也會一再觸發重讀。
                self.scan.forget_unreadable();
                Err(e)
            }
        }
    }
}

/// 成就統計檔的讀取狀態（背景執行緒自己記）。
#[derive(Default)]
struct StatsState {
    /// 上次讀的帳號與讀檔前量到的統計目錄狀態。
    seen: Option<(u32, Option<StatsStamp>)>,
    /// 上次有檔案存在卻讀不到（例如被鎖住）；手動重讀時再試一次（同 AppInfoState）。
    io_failed: bool,
    /// 上次讀不到的 appid；這次讀不到的都在裡面就不必再提示。
    unreadable: Vec<u32>,
}

impl StatsState {
    fn changed(&self, root: &Path, account_id: u32) -> bool {
        self.seen != Some((account_id, stats_stamp(root, account_id)))
    }

    /// force（切換帳號、第一次讀）或統計檔有變才讀；retry_failed 時上次有檔案讀不到也再試。
    /// 否則回 None（沿用上次）。
    fn read_if_changed(
        &mut self,
        root: &Path,
        account_id: u32,
        force: bool,
        retry_failed: bool,
    ) -> Option<Result<AchievementLoad, SteamError>> {
        if !force && !self.changed(root, account_id) && !(retry_failed && self.io_failed) {
            return None;
        }
        self.seen = Some((account_id, stats_stamp(root, account_id)));
        let mut result = load_achievements(root, account_id);
        self.io_failed = match &mut result {
            Ok(load) => {
                let known = load
                    .unreadable
                    .iter()
                    .all(|id| self.unreadable.contains(id));
                load.repeated = known && !retry_failed && !load.unreadable.is_empty();
                self.unreadable.clone_from(&load.unreadable);
                !load.unreadable.is_empty()
            }
            Err(_) => true,
        };
        Some(result)
    }
}

/// appinfo.vdf 的讀取狀態（背景執行緒自己記，不分帳號）。
#[derive(Default)]
struct AppInfoState {
    /// 已經送出過結果。
    sent: bool,
    /// The appinfo.vdf and shard folder metadata measured before the last reading; kept also
    /// when the reading failed, so that only a real change reads again.
    seen: AppInfoStamp,
    /// Keeps each shard's data, so that a change rereads only the shards that changed.
    reader: AppInfoReader,
}

impl AppInfoState {
    /// Compares metadata only: no shard is opened while nothing changed.
    fn changed(&self, root: &Path) -> bool {
        appinfo_stamp(root) != self.seen || self.reader.vanished()
    }

    /// 第一次或檔案有變才讀；retry_failed 時上次讀檔失敗也再試。否則回 None（沿用上次）。
    fn read_if_changed(
        &mut self,
        root: &Path,
        retry_failed: bool,
    ) -> Option<Result<AppMetaLoad, SteamError>> {
        if self.sent && !self.changed(root) && !(retry_failed && self.reader.failed()) {
            return None;
        }
        let before = appinfo_stamp(root);
        let result = self.reader.load(root, &before, retry_failed);
        self.sent = true;
        self.seen = before;
        Some(result)
    }
}

impl Loader {
    /// 啟動背景讀取執行緒；每隔 watch_interval 比對一次目前帳號檔案的修改時間。
    /// notify 在每次送出事件後呼叫（UI 用來要求重畫）。執行緒建不起來時回傳錯誤，不 panic。
    pub fn spawn(
        root: PathBuf,
        watch_interval: Duration,
        notify: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (ev_tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("steam-loader".into())
            .spawn(move || {
                let send = |ev| {
                    if ev_tx.send(ev).is_ok() {
                        notify();
                    }
                };
                let mut current: Option<Watched> = None;
                let mut appinfo = AppInfoState::default();
                let mut stats = StatsState::default();
                let mut installed = InstalledState::default();
                loop {
                    let job = match cmd_rx.recv_timeout(watch_interval) {
                        Ok(Cmd::Accounts) => {
                            send(LoaderEvent::Accounts(list_accounts(&root)));
                            None
                        }
                        Ok(Cmd::Load {
                            generation,
                            account_id,
                            kind,
                        }) => Some((generation, account_id, kind, true)),
                        Ok(Cmd::Reload) => current
                            .as_ref()
                            .map(|w| (w.generation, w.account_id, LoadKind::Reload, true)),
                        Err(RecvTimeoutError::Timeout) => current
                            .as_ref()
                            .filter(|w| {
                                w.stamps != stamps(&root, w.account_id)
                                    || installed.changed(&root)
                                    || appinfo.changed(&root)
                                    || stats.changed(&root, w.account_id)
                            })
                            .map(|w| (w.generation, w.account_id, LoadKind::Reload, false)),
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    // explicit：使用者或 UI 明確要求的讀取（不是監看到檔案變更），
                    // 這時也再試上次讀不到的 appinfo.vdf 與成就統計檔。
                    if let Some((generation, account_id, kind, explicit)) = job {
                        let before = stamps(&root, account_id);
                        let mut load =
                            read_account(&root, generation, account_id, kind, &mut installed);
                        load.app_meta = appinfo.read_if_changed(&root, explicit);
                        load.achievements = stats.read_if_changed(
                            &root,
                            account_id,
                            kind == LoadKind::Initial,
                            explicit,
                        );
                        let errors = [
                            load.collections.as_ref().err().map(SteamError::identity),
                            load.local.as_ref().err().map(SteamError::identity),
                            load.installed.as_ref().err().map(SteamError::identity),
                        ];
                        if let Some(last) = current.as_ref().filter(|_| !explicit) {
                            load.repeated = std::array::from_fn(|i| {
                                errors[i].is_some()
                                    && errors[i] == last.errors[i]
                                    && before[i] == last.stamps[i]
                            });
                        }
                        // 讀檔失敗也記下實際的修改時間：檔案被鎖住或沒有權限時，
                        // 等它真的變了才再讀，不必每次監看都整批重讀、重複報錯。
                        current = Some(Watched {
                            generation,
                            account_id,
                            stamps: before,
                            errors,
                        });
                        send(LoaderEvent::Loaded(Box::new(load)));
                    }
                }
            })?;
        Ok(Self { tx, rx })
    }

    /// 請背景列出帳號。
    pub fn list_accounts(&self) {
        let _ = self.tx.send(Cmd::Accounts);
    }

    /// 請背景讀取指定帳號的收藏與遊玩資料，之後監看這個帳號的檔案。
    pub fn load(&self, generation: u64, account_id: u32, kind: LoadKind) {
        let _ = self.tx.send(Cmd::Load {
            generation,
            account_id,
            kind,
        });
    }

    /// 請背景重讀目前帳號的檔案（不論修改時間）。
    pub fn reload(&self) {
        let _ = self.tx.send(Cmd::Reload);
    }

    /// 取出一個已完成的結果；沒有就回 None，不等待。
    pub fn try_recv(&self) -> Option<LoaderEvent> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const COLLECTIONS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cloud-storage-namespace-1.json"
    ));
    const LOCALCONFIG: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/localconfig.vdf"
    ));
    const LOGINUSERS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/loginusers.vdf"
    ));

    /// 測試用暫存資料夾（假的 Steam 根目錄）；離開作用域（含 panic）時清除。
    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("scs-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn write(&self, rel: &str, text: &str) {
            self.write_bytes(rel, text.as_bytes());
        }
        fn write_bytes(&self, rel: &str, bytes: &[u8]) {
            self.write_later(rel, bytes, 0);
        }
        /// 修改時間設成 secs 秒後，確保和上次不同。先寫好再換上去，監看才不會讀到寫一半的檔案。
        fn write_later(&self, rel: &str, bytes: &[u8], secs: u64) {
            let pending = self.0.join("pending");
            std::fs::write(&pending, bytes).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&pending)
                .unwrap()
                .set_modified(SystemTime::now() + Duration::from_secs(secs))
                .unwrap();
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::rename(pending, p).unwrap();
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 測試中不想觸發自動重讀時用的間隔。
    const NO_WATCH: Duration = Duration::from_secs(3600);

    /// 等下一個事件，最多 10 秒。
    fn next(loader: &Loader) -> LoaderEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = loader.try_recv() {
                return ev;
            }
            assert!(Instant::now() < deadline, "等不到背景讀取的結果");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn loaded(ev: LoaderEvent) -> LocalLoad {
        match ev {
            LoaderEvent::Loaded(l) => *l,
            LoaderEvent::Accounts(_) => panic!("預期 Loaded"),
        }
    }

    #[test]
    fn load_does_not_block_caller() {
        // 收藏檔存在但讀不到（是資料夾）：背景要重試約 1 秒才放棄，呼叫端卻應該馬上返回。
        let root = TempRoot::new("loader-slow");
        let rel = "userdata/7/config/cloudstorage/cloud-storage-namespace-1.json";
        std::fs::create_dir_all(root.0.join(rel)).unwrap();
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        let t = Instant::now();
        loader.load(1, 7, LoadKind::Initial);
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "load 不應等待讀檔"
        );
        assert!(loader.try_recv().is_none(), "結果應稍後才送回");
        let l = loaded(next(&loader));
        assert!(
            t.elapsed() >= Duration::from_millis(900),
            "讀取確實要重試約 1 秒"
        );
        assert_eq!(l.generation, 1);
        assert_eq!(l.kind, LoadKind::Initial);
        assert!(matches!(l.collections, Err(SteamError::Io(..))));
        assert!(matches!(l.local, Err(SteamError::Io(..))));
    }

    #[test]
    fn load_reads_collections_and_playtime() {
        let root = TempRoot::new("loader-ok");
        root.write(
            "userdata/7/config/cloudstorage/cloud-storage-namespace-1.json",
            COLLECTIONS,
        );
        root.write("userdata/7/config/localconfig.vdf", LOCALCONFIG);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(3, 7, LoadKind::Initial);
        let l = loaded(next(&loader));
        assert_eq!(l.generation, 3);
        let ids: Vec<String> = l.collections.unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "favorite",
                "hidden",
                "uc-act",
                "uc-dyn",
                "uc-unplayed",
                "uc-tagged"
            ]
        );
        assert_eq!(l.local.unwrap().len(), 3);
    }

    #[test]
    fn accounts_listed_in_background() {
        let root = TempRoot::new("loader-accounts");
        root.write("config/loginusers.vdf", LOGINUSERS);
        std::fs::create_dir_all(root.0.join("userdata/1")).unwrap();
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.list_accounts();
        match next(&loader) {
            LoaderEvent::Accounts(Ok(a)) => {
                assert_eq!(a.len(), 1, "只列 userdata 存在的帳號");
                assert_eq!(a[0].account_id, 1);
            }
            _ => panic!("預期 Accounts(Ok)"),
        }
    }

    /// 帳號 7 的收藏檔。
    const COLLECTIONS_PATH: &str = "userdata/7/config/cloudstorage/cloud-storage-namespace-1.json";

    /// 寫入假的收藏檔，並把修改時間設成 secs 秒後，確保和上次不同。
    fn write_collections(root: &TempRoot, json: &str, secs: u64) {
        root.write_later(COLLECTIONS_PATH, json.as_bytes(), secs);
    }

    fn one_collection(id: &str) -> String {
        format!(
            r#"[["user-collections.{id}", {{"value": "{{\"id\":\"{id}\",\"name\":\"N\",\"added\":[1]}}"}}]]"#
        )
    }

    fn ids(l: LocalLoad) -> Vec<String> {
        l.collections.unwrap().into_iter().map(|c| c.id).collect()
    }

    #[test]
    fn changed_file_is_reloaded_automatically() {
        let root = TempRoot::new("loader-watch");
        write_collections(&root, &one_collection("uc-a"), 0);
        root.write("userdata/7/config/localconfig.vdf", LOCALCONFIG);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(5, 7, LoadKind::Initial);
        assert_eq!(ids(loaded(next(&loader))), ["uc-a"]);
        // 沒變就不重讀。
        std::thread::sleep(Duration::from_millis(200));
        assert!(loader.try_recv().is_none(), "檔案沒變不應重讀");
        write_collections(&root, &one_collection("uc-b"), 10);
        let l = loaded(next(&loader));
        assert_eq!(l.generation, 5);
        assert_eq!(l.kind, LoadKind::Reload);
        assert_eq!(ids(l), ["uc-b"]);
    }

    /// 沒變的壞檔跟著別的檔案重讀時標成重複；它自己變了或使用者要求重讀時照樣提示。
    #[test]
    fn unchanged_broken_file_is_marked_repeated() {
        let playtime = "userdata/7/config/localconfig.vdf";
        let library = "steamapps/libraryfolders.vdf";
        for (i, broken) in [COLLECTIONS_PATH, playtime, library]
            .into_iter()
            .enumerate()
        {
            let root = TempRoot::new("loader-repeated");
            write_collections(&root, &one_collection("uc-a"), 0);
            root.write(playtime, LOCALCONFIG);
            root.write(library, "\"libraryfolders\" { }");
            root.write(broken, "{{{");
            let other = if broken == playtime {
                library
            } else {
                playtime
            };
            let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
            let repeated = || {
                let l = loaded(next(&loader));
                let failed = [
                    l.collections.is_err(),
                    l.local.is_err(),
                    l.installed.is_err(),
                ];
                assert!(failed[i], "{broken}");
                l.repeated[i]
            };
            loader.load(1, 7, LoadKind::Initial);
            assert!(!repeated(), "{broken}：第一次");
            touch(&root, other);
            assert!(repeated(), "{broken}：別的檔案有變");
            root.write_later(broken, b"{{{", 20);
            assert!(!repeated(), "{broken}：它自己變了");
            touch(&root, other);
            assert!(repeated(), "{broken}：別的檔案又變");
            loader.reload();
            assert!(!repeated(), "{broken}：使用者要求重讀");
        }
    }

    /// 只改修改時間（內容不動），模擬 Steam 更新了這個檔案。
    fn touch(root: &TempRoot, rel: &str) {
        let f = std::fs::File::options()
            .write(true)
            .open(root.0.join(rel))
            .unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(10))
            .unwrap();
    }

    #[test]
    fn changed_playtime_or_library_is_reloaded_automatically() {
        let root = TempRoot::new("loader-watch-others");
        let playtime = "userdata/7/config/localconfig.vdf";
        let library = "steamapps/libraryfolders.vdf";
        root.write(playtime, LOCALCONFIG);
        root.write(library, "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert_eq!(
            loaded(next(&loader)).installed.unwrap(),
            HashSet::from([10])
        );
        for rel in [playtime, library] {
            touch(&root, rel);
            let l = loaded(next(&loader));
            assert_eq!((l.generation, l.kind), (1, LoadKind::Reload), "{rel}");
            assert_eq!(l.local.unwrap().len(), 3, "{rel}");
            assert_eq!(l.installed.unwrap(), HashSet::from([10]), "{rel}");
        }
    }

    /// 安裝、移除遊戲只動 appmanifest，libraryfolders.vdf 常要好幾個小時後才改寫。
    #[test]
    fn changed_manifests_are_reloaded_automatically() {
        let root = TempRoot::new("loader-watch-manifests");
        let second = root.0.join("lib2").display().to_string();
        root.write(
            "steamapps/libraryfolders.vdf",
            &format!(
                r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
                second.replace('\\', "\\\\")
            ),
        );
        write_manifest(&root, "steamapps", 10, 4);
        write_manifest(&root, "lib2/steamapps", 20, 1026);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let installed = || loaded(next(&loader)).installed.unwrap();
        assert_eq!(installed(), HashSet::from([10]));
        write_manifest(&root, "lib2/steamapps", 20, 4);
        assert_eq!(installed(), HashSet::from([10, 20]), "下載完成");
        write_manifest(&root, "steamapps", 30, 4);
        assert_eq!(installed(), HashSet::from([10, 20, 30]), "多一款");
        std::fs::remove_file(root.0.join("steamapps/appmanifest_10.acf")).unwrap();
        assert_eq!(installed(), HashSet::from([20, 30]), "移除一款");
        // 沒有變動就不重讀；和安裝無關的檔案也不算。
        root.write("steamapps/other.txt", "x");
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// libraryfolders.vdf 一時讀不到（這裡是壞掉）時，仍監看先前知道的收藏庫，但不一再重讀。
    #[test]
    fn broken_library_file_keeps_watching_known_manifests() {
        let root = TempRoot::new("loader-watch-broken-library");
        let library = "steamapps/libraryfolders.vdf";
        root.write(library, "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(loaded(next(&loader)).installed.is_ok());
        root.write_later(library, b"{{{", 10);
        assert!(loaded(next(&loader)).installed.is_err());
        write_manifest(&root, "steamapps", 20, 4);
        assert!(loaded(next(&loader)).installed.is_err());
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// appmanifest 被鎖住時沿用上次的結果；放開後不改修改時間也要自動再讀。
    #[test]
    fn locked_manifest_keeps_last_result_and_recovers() {
        let root = TempRoot::new("loader-locked-manifest");
        let manifest = "steamapps/appmanifest_10.acf";
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        write_manifest(&root, "steamapps", 20, 1026);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(50), || {}).unwrap();
        let installed = || loaded(next(&loader)).installed.unwrap();
        // 第一次讀就被鎖住：沒有上次的結果，放開後補上。
        let locked = lock(&root, manifest);
        loader.load(1, 7, LoadKind::Initial);
        assert_eq!(installed(), HashSet::new());
        drop(locked);
        assert_eq!(installed(), HashSet::from([10]), "放開後自動補上");
        // 讀到過再被鎖住：別的 appmanifest 有變而重讀時，10 不能消失。
        let locked = lock(&root, manifest);
        touch(&root, "steamapps/appmanifest_20.acf");
        assert_eq!(installed(), HashSet::from([10]), "沿用上次的結果");
        drop(locked);
        assert_eq!(installed(), HashSet::from([10]), "放開後再讀一次");
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// libraryfolders.vdf 被鎖住期間裝好的遊戲，放開後要補上；放開不會改修改時間。
    #[test]
    fn locked_library_file_is_reread_once_after_release() {
        let root = TempRoot::new("loader-locked-library");
        let library = "steamapps/libraryfolders.vdf";
        root.write(library, "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let installed = || loaded(next(&loader)).installed;
        assert_eq!(installed().unwrap(), HashSet::from([10]));
        let locked = lock(&root, library);
        write_manifest(&root, "steamapps", 20, 4);
        assert!(installed().is_err());
        let extra = count_events(&loader, Duration::from_millis(2500));
        assert_eq!(extra, 0, "一直讀不到時不重讀");
        drop(locked);
        assert_eq!(installed().unwrap(), HashSet::from([10, 20]));
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// libraryfolders.vdf 壞掉時不掃描 appmanifest：先前讀不到的放開後也不能一再觸發重讀。
    #[test]
    fn released_manifest_does_not_loop_while_library_file_is_broken() {
        let root = TempRoot::new("loader-locked-broken-library");
        let library = "steamapps/libraryfolders.vdf";
        root.write(library, "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        let locked = lock(&root, "steamapps/appmanifest_10.acf");
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(loaded(next(&loader)).installed.is_ok());
        root.write_later(library, b"{{{", 10);
        assert!(loaded(next(&loader)).installed.is_err());
        drop(locked);
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// 一直讀不到的 appmanifest 不能讓監看每次都整批重讀。
    #[test]
    fn unreadable_manifest_is_not_reread_every_tick() {
        let root = TempRoot::new("loader-locked-manifest-loop");
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        let _locked = lock(&root, "steamapps/appmanifest_10.acf");
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        loaded(next(&loader));
        assert_eq!(count_events(&loader, Duration::from_secs(3)), 0);
    }

    /// 寫入收藏庫資料夾 dir 的 appmanifest；flags 的 4 是已完整安裝。
    fn write_manifest(root: &TempRoot, dir: &str, id: u32, flags: u32) {
        root.write(
            &format!("{dir}/appmanifest_{id}.acf"),
            &format!(r#""AppState" {{ "appid" "{id}" "StateFlags" "{flags}" }}"#),
        );
    }

    #[test]
    fn missing_appinfo_is_reported_once() {
        let root = TempRoot::new("loader-noappinfo");
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let l = loaded(next(&loader));
        assert!(matches!(l.app_meta, Some(Err(SteamError::Io(..)))));
        assert!(matches!(l.installed, Err(SteamError::Io(..))));
        loader.reload();
        assert!(loaded(next(&loader)).app_meta.is_none(), "檔案沒變不必再讀");
    }

    #[test]
    fn appinfo_read_first_time_and_when_changed() {
        let root = TempRoot::new("loader-appinfo");
        let rel = "appcache/appinfo.vdf";
        root.write_bytes(rel, &crate::steam::appinfo::tests::sample_file());
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let meta = loaded(next(&loader)).app_meta.unwrap().unwrap();
        assert_eq!(meta.map[&10].store_tags, [19, 12095]);
        // 切換帳號：appinfo 沒變，不重讀。
        loader.load(2, 8, LoadKind::Initial);
        assert!(loaded(next(&loader)).app_meta.is_none());
        // 檔案變了：自動重讀並送回新的結果（這裡是解析錯誤）。
        root.write_later(rel, b"garbage", 10);
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (2, LoadKind::Reload));
        assert!(matches!(l.app_meta, Some(Err(SteamError::Parse(..)))));
    }

    /// 帳號 7、appid 10 的統計檔。
    const STATS_PATH: &str = "appcache/stats/UserGameStats_7_10.bin";

    /// 寫入自編的成就檔（帳號 7、appid 10），並把修改時間設成 secs 秒後。
    /// 定義檔只寫一次：監看中再寫會多觸發一次重讀。
    fn write_stats(root: &TempRoot, user: &[u8], secs: u64) {
        use crate::steam::achievements::tests::sample_schema;
        let schema = "appcache/stats/UserGameStatsSchema_10.bin";
        if !root.0.join(schema).exists() {
            root.write_bytes(schema, &sample_schema());
        }
        root.write_later(STATS_PATH, user, secs);
    }

    #[test]
    fn achievements_read_per_account_and_when_changed() {
        use crate::steam::achievements::Achievements;
        use crate::steam::achievements::tests::{Kv, encode, sample_user};
        let root = TempRoot::new("loader-stats");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let got = loaded(next(&loader)).achievements.unwrap().unwrap();
        assert_eq!(
            got.map[&10],
            Achievements {
                unlocked: 2,
                total: 5
            }
        );
        // 沒變就不重讀；手動重讀也沿用。
        loader.reload();
        assert!(loaded(next(&loader)).achievements.is_none());
        // 切換帳號一定讀（這個帳號沒有統計檔）。
        loader.load(2, 8, LoadKind::Initial);
        assert!(
            loaded(next(&loader))
                .achievements
                .unwrap()
                .unwrap()
                .map
                .is_empty()
        );
        // 再切回來：重新讀，不沿用帳號 8 的結果。
        loader.load(3, 7, LoadKind::Initial);
        assert_eq!(
            loaded(next(&loader))
                .achievements
                .unwrap()
                .unwrap()
                .map
                .len(),
            1
        );
        // 統計檔就地改寫：自動重讀。
        let all = encode(&Kv::Obj(
            "cache",
            vec![
                Kv::Obj("1", vec![Kv::Int("data", 0b10_0011)]),
                Kv::Obj("2", vec![Kv::Int("data", 3)]),
            ],
        ));
        write_stats(&root, &all, 10);
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (3, LoadKind::Reload));
        assert_eq!(l.achievements.unwrap().unwrap().map[&10].unlocked, 5);
    }

    /// 別款的檔案修改時間在未來（例如校正過系統時鐘）時，這一款有變仍要重讀。
    #[test]
    fn stats_change_is_seen_despite_a_file_from_the_future() {
        use crate::steam::achievements::tests::{Kv, encode, sample_schema, sample_user};
        let root = TempRoot::new("loader-stats-future");
        write_stats(&root, &sample_user(), 0);
        let month = 30 * 24 * 3600;
        let future = "appcache/stats/UserGameStatsSchema_20.bin";
        root.write_later(future, &sample_schema(), month);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let unlocked = || {
            let load = loaded(next(&loader)).achievements;
            load.unwrap().unwrap().map[&10].unlocked
        };
        assert_eq!(unlocked(), 2);
        let all = encode(&Kv::Obj(
            "cache",
            vec![
                Kv::Obj("1", vec![Kv::Int("data", 0b10_0011)]),
                Kv::Obj("2", vec![Kv::Int("data", 3)]),
            ],
        ));
        write_stats(&root, &all, 0);
        assert_eq!(unlocked(), 5);
    }

    /// 獨占開啟檔案，模擬被其他程式鎖住；丟掉把手就放開。
    fn lock(root: &TempRoot, rel: &str) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(root.0.join(rel))
            .unwrap()
    }

    /// 第一次讀時統計檔被鎖住，放開後手動重讀要讀到。
    #[test]
    fn manual_reload_retries_locked_stats() {
        use crate::steam::achievements::tests::sample_user;
        let root = TempRoot::new("loader-stats-locked");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        let locked_file = lock(&root, STATS_PATH);
        loader.load(1, 7, LoadKind::Initial);
        let first = loaded(next(&loader)).achievements.unwrap().unwrap();
        drop(locked_file);
        assert!(first.map.is_empty());
        loader.reload();
        let l = loaded(next(&loader));
        let again = l.achievements.expect("放開後手動重讀應再讀").unwrap();
        assert_eq!(again.map[&10].unlocked, 2);
        // 讀到之後，檔案沒變就不再重讀。
        loader.reload();
        assert!(loaded(next(&loader)).achievements.is_none());
    }

    /// 檔案變更時剛好被鎖住，要回報這一款讀不到（介面才能沿用舊值），放開後再讀。
    #[test]
    fn stats_locked_while_changing_are_reported_and_retried() {
        use crate::steam::achievements::tests::{Kv, encode, sample_user};
        let root = TempRoot::new("loader-stats-change");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let first = loaded(next(&loader)).achievements.unwrap().unwrap();
        assert_eq!(first.map[&10].unlocked, 2);
        let one = encode(&Kv::Obj(
            "cache",
            vec![Kv::Obj("1", vec![Kv::Int("data", 1)])],
        ));
        write_stats(&root, &one, 10);
        let locked_file = lock(&root, STATS_PATH);
        loader.reload();
        let locked = loaded(next(&loader)).achievements.unwrap().unwrap();
        drop(locked_file);
        assert_eq!(locked.unreadable, [10]);
        assert!(locked.map.is_empty());
        loader.reload();
        let l = loaded(next(&loader));
        let again = l.achievements.expect("放開後手動重讀應再讀").unwrap();
        assert_eq!(again.map[&10].unlocked, 1);
    }

    /// 同一個帳號重新開始時，檔案沒變也要送成就，介面已經清掉先前的。
    #[test]
    fn initial_load_of_same_account_sends_achievements_again() {
        use crate::steam::achievements::tests::sample_user;
        let root = TempRoot::new("loader-stats-again");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        for generation in [1, 2] {
            loader.load(generation, 7, LoadKind::Initial);
            let load = loaded(next(&loader)).achievements.expect("一定要送");
            assert_eq!(load.unwrap().map[&10].unlocked, 2);
        }
    }

    /// 整個統計目錄讀不到時，手動重讀也要再試。
    #[test]
    fn manual_reload_retries_unreadable_stats_dir() {
        let root = TempRoot::new("loader-stats-dir");
        // 同名的檔案占住位置：存在但不能當資料夾讀。
        root.write("appcache/stats", "x");
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(matches!(loaded(next(&loader)).achievements, Some(Err(_))));
        loader.reload();
        assert!(matches!(loaded(next(&loader)).achievements, Some(Err(_))));
    }

    /// 讀取途中檔案又變了，讀完要再讀一次；修改時間要在讀檔前量。
    /// A shard is read with one try, so a lock does not make its reading last long enough for
    /// this test; the reader test reader_does_not_report_a_shard_that_changed_after_the_listing
    /// covers a shard that changes during a reading.
    #[test]
    fn change_during_read_is_reread() {
        let manifest = "steamapps/appmanifest_10.acf";
        for rel in [
            COLLECTIONS_PATH,
            "appcache/appinfo.vdf",
            STATS_PATH,
            manifest,
        ] {
            let root = TempRoot::new("loader-change-during-read");
            root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
            root.write(rel, "x");
            root.write("appcache/stats/UserGameStatsSchema_10.bin", "x");
            // 鎖住讓這次讀取重試約 1 秒；期間一直改修改時間，不必猜背景何時開始讀。
            let locked = lock(&root, rel);
            let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
            loader.load(1, 7, LoadKind::Initial);
            let mut secs = 10;
            let first = loop {
                if let Some(ev) = loader.try_recv() {
                    break loaded(ev);
                }
                assert!(secs < 110, "{rel}：等不到背景讀取的結果");
                let modified = SystemTime::now() + Duration::from_secs(secs);
                locked.set_modified(modified).unwrap();
                secs += 1;
                std::thread::sleep(Duration::from_millis(100));
            };
            assert_eq!(first.kind, LoadKind::Initial);
            drop(locked);
            assert_eq!(loaded(next(&loader)).kind, LoadKind::Reload, "{rel}");
        }
    }

    /// 一直讀不到的統計檔跟著別款重讀時標成重複；多了一款讀不到或使用者要求時不算。
    #[test]
    fn still_unreadable_stats_are_marked_repeated() {
        use crate::steam::achievements::tests::{sample_schema, sample_user};
        let root = TempRoot::new("loader-stats-repeated");
        write_stats(&root, &sample_user(), 0);
        let user = |id: u32| format!("appcache/stats/UserGameStats_7_{id}.bin");
        for id in [20, 30] {
            let schema = format!("appcache/stats/UserGameStatsSchema_{id}.bin");
            root.write_bytes(&schema, &sample_schema());
            root.write_bytes(&user(id), &sample_user());
        }
        let locked = lock(&root, STATS_PATH);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        let read = || {
            let mut load = loaded(next(&loader)).achievements.unwrap().unwrap();
            load.unreadable.sort_unstable();
            (load.unreadable, load.repeated)
        };
        loader.load(1, 7, LoadKind::Initial);
        assert_eq!(read(), (vec![10], false), "第一次");
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], true), "別款有變");
        let also_locked = lock(&root, &user(20));
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10, 20], false), "多了一款");
        drop(also_locked);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], true), "少了一款");
        loader.reload();
        assert_eq!(read(), (vec![10], false), "使用者要求重讀");
        drop(locked);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![], false), "都讀到了");
        let _locked = lock(&root, STATS_PATH);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], false), "讀到過又讀不到");
    }

    /// 統計檔一直被鎖住時，監看不能每次都整批重讀。
    #[test]
    fn locked_stats_are_not_reread_every_tick() {
        use crate::steam::achievements::tests::sample_user;
        let root = TempRoot::new("loader-stats-loop");
        write_stats(&root, &sample_user(), 0);
        let _locked = lock(&root, STATS_PATH);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        loaded(next(&loader));
        let extra = count_events(&loader, Duration::from_secs(3));
        assert_eq!(extra, 0, "檔案沒變不應一再重讀");
    }

    #[test]
    fn installed_games_are_read_with_account() {
        let root = TempRoot::new("loader-installed");
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        root.write(
            "steamapps/appmanifest_10.acf",
            "\"AppState\" { \"appid\" \"10\" \"StateFlags\" \"4\" }",
        );
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let l = loaded(next(&loader));
        assert_eq!(l.installed.unwrap(), HashSet::from([10]));
    }

    #[test]
    fn reload_rereads_current_account() {
        let root = TempRoot::new("loader-reload");
        write_collections(&root, &one_collection("uc-a"), 0);
        root.write("userdata/7/config/localconfig.vdf", LOCALCONFIG);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.reload();
        std::thread::sleep(Duration::from_millis(100));
        assert!(loader.try_recv().is_none(), "還沒選帳號：沒有東西可重讀");
        loader.load(2, 7, LoadKind::Initial);
        assert_eq!(ids(loaded(next(&loader))), ["uc-a"]);
        write_collections(&root, &one_collection("uc-c"), 10);
        loader.reload();
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (2, LoadKind::Reload));
        assert_eq!(ids(l), ["uc-c"]);
    }

    /// 在 dur 內每 10 ms 取一次事件並計數。
    fn count_events(loader: &Loader, dur: Duration) -> usize {
        let deadline = Instant::now() + dur;
        let mut n = 0;
        while Instant::now() < deadline {
            if loader.try_recv().is_some() {
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        n
    }

    #[test]
    fn unreadable_appinfo_is_not_reread_every_tick() {
        for rel in ["appcache/appinfo.vdf", "appcache/appinfo/appinfo_00.vdf"] {
            let root = TempRoot::new("loader-loop");
            // 存在但讀不到（是資料夾）。
            std::fs::create_dir_all(root.0.join(rel)).unwrap();
            let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
            loader.load(1, 7, LoadKind::Initial);
            assert!(matches!(
                loaded(next(&loader)).app_meta,
                Some(Err(SteamError::Io(..)))
            ));
            let extra = count_events(&loader, Duration::from_secs(4));
            assert_eq!(extra, 0, "{rel}：檔案沒變不應一再重讀");
        }
    }

    /// A change to any shard reads the data again; with no change, no shard is read.
    #[test]
    fn changed_shard_is_reloaded_automatically() {
        use crate::steam::appinfo::tests::tagged_shard;
        let root = TempRoot::new("loader-shards");
        let rel = |n: u8| format!("appcache/appinfo/appinfo_{n:02x}.vdf");
        root.write_bytes(&rel(1), &tagged_shard(1, 100, 1));
        root.write_bytes(&rel(0xfe), &tagged_shard(0xfe, 200, 2));
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let tags = |l: LocalLoad| {
            let map = l.app_meta.expect("read").unwrap().map;
            let mut tags: Vec<_> = map
                .iter()
                .map(|(id, m)| (*id, m.store_tags.clone()))
                .collect();
            tags.sort_unstable();
            tags
        };
        assert_eq!(
            tags(loaded(next(&loader))),
            [(100, vec![1]), (200, vec![2])]
        );
        assert_eq!(
            count_events(&loader, Duration::from_millis(500)),
            0,
            "nothing changed"
        );
        root.write_later(&rel(0xfe), &tagged_shard(0xfe, 200, 3), 10);
        let l = loaded(next(&loader));
        assert_eq!(l.kind, LoadKind::Reload);
        assert_eq!(tags(l), [(100, vec![1]), (200, vec![3])]);
        // A shard that is half written keeps the data from before.
        let half = tagged_shard(0xfe, 200, 4);
        root.write_later(&rel(0xfe), &half[..half.len() - 3], 20);
        assert_eq!(
            tags(loaded(next(&loader))),
            [(100, vec![1]), (200, vec![3])]
        );
        root.write_later(&rel(0xfe), &half, 30);
        assert_eq!(
            tags(loaded(next(&loader))),
            [(100, vec![1]), (200, vec![4])]
        );
        // A removed shard keeps its apps for one more check, which follows by itself.
        std::fs::remove_file(root.0.join(rel(0xfe))).unwrap();
        assert_eq!(
            tags(loaded(next(&loader))),
            [(100, vec![1]), (200, vec![4])]
        );
        assert_eq!(tags(loaded(next(&loader))), [(100, vec![1])]);
        assert_eq!(
            count_events(&loader, Duration::from_millis(500)),
            0,
            "nothing changed since"
        );
    }

    #[test]
    fn unreadable_file_is_reread_after_it_changes() {
        let root = TempRoot::new("loader-io-change");
        write_collections(&root, &one_collection("uc-old"), 0);
        root.write("userdata/7/config/localconfig.vdf", LOCALCONFIG);
        let locked = lock(&root, COLLECTIONS_PATH);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let l = loaded(next(&loader));
        assert!(matches!(l.collections, Err(SteamError::Io(..))));
        // 檔案沒變：不重讀（重讀一次要重試約 1 秒，所以多等一些）。
        std::thread::sleep(Duration::from_millis(2500));
        assert!(loader.try_recv().is_none(), "讀不到的檔案沒變不應重讀");
        // 放開不改修改時間，不會觸發重讀；換上新檔才會。
        drop(locked);
        write_collections(&root, &one_collection("uc-a"), 10);
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (1, LoadKind::Reload));
        assert_eq!(ids(l), ["uc-a"]);
    }

    #[test]
    fn manual_reload_retries_unreadable_appinfo() {
        let root = TempRoot::new("loader-io-reload");
        std::fs::create_dir_all(root.0.join("appcache/appinfo.vdf")).unwrap();
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(matches!(
            loaded(next(&loader)).app_meta,
            Some(Err(SteamError::Io(..)))
        ));
        loader.reload();
        assert!(
            matches!(
                loaded(next(&loader)).app_meta,
                Some(Err(SteamError::Io(..)))
            ),
            "手動重新抓取時再試讀不到的 appinfo"
        );
    }
}
