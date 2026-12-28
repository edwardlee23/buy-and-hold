//! Reads the local Steam files on a background thread (read-only throughout) and sends the results back to the UI.
//!
//! A file may be locked while Steam writes it, and `read_bytes_with_retry` retries for about 1 second;
//! on a background thread the UI does not freeze. After an account has been read, the background thread also compares the files' modification times regularly
//! and rereads when they change. appcache\appinfo.vdf is the same for every account and is reread only the first time and when the file changes;
//! installed games (libraryfolders.vdf and appmanifest) are rescanned on every read, and both are watched:
//! after a game is installed or removed, Steam often rewrites libraryfolders.vdf only hours later.
//! Achievements (appcache\stats) are per account: always read when switching accounts, then reread only when the stats files change.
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

/// What this read is for; decides what happens when it fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    /// Start or account switch: no data when the read fails.
    Initial,
    /// Rereading the same account ("fetch again" or a file changed): the last data is kept when the read fails.
    Reload,
}

/// One account's collections and play data.
#[derive(Debug)]
pub struct LocalLoad {
    /// Number the UI gave with the request; the UI uses it to drop old results from before an account switch.
    pub generation: u64,
    pub kind: LoadKind,
    pub collections: Result<Vec<Collection>, SteamError>,
    pub local: Result<HashMap<u32, LocalPlay>, SteamError>,
    /// Locally fully installed appids (the same for every account).
    pub installed: Result<HashSet<u32>, SteamError>,
    /// The games whose appmanifest exists but cannot be read; installed has what was known of them before, if anything.
    pub unread_manifests: UnreadManifests,
    /// Data of appinfo.vdf; None means the same as the last result sent (the file has not changed), so keep that.
    pub app_meta: Option<Result<AppMetaLoad, SteamError>>,
    /// This account's achievement progress; None means the same as the last result sent (the stats files have not changed), so keep that.
    pub achievements: Option<Result<AchievementLoad, SteamError>>,
    /// Whether the results for the collections file, localconfig.vdf and libraryfolders.vdf (in Stamps order) are the same error as last time.
    /// Counts only when the file has not changed and the read was not asked for by the user or the UI; it was already shown, so need not be shown again.
    pub repeated: [bool; 3],
}

/// Appmanifests that exist but cannot be read, such as ones Steam has locked.
#[derive(Debug, Default)]
pub struct UnreadManifests {
    pub appids: Vec<u32>,
    /// None of them could be read last time either, and the read was not asked for by the user or the UI: already shown, so need not be shown again.
    pub repeated: bool,
}

/// Events the background reader sends back to the UI.
#[derive(Debug)]
pub enum LoaderEvent {
    Accounts(Result<Vec<Account>, SteamError>),
    /// A read result is large, so it is boxed to keep every event from being that large.
    Loaded(Box<LocalLoad>),
}

enum Cmd {
    Accounts,
    Load {
        generation: u64,
        account_id: u32,
        kind: LoadKind,
    },
    /// Rereads the current account; does nothing when no account has been read yet.
    Reload,
}

/// Modification times of the collections file, localconfig.vdf and libraryfolders.vdf; None when not available.
type Stamps = [Option<SystemTime>; 3];

fn stamps(root: &Path, account_id: u32) -> Stamps {
    [
        modified_time(&collections_path(root, account_id)),
        modified_time(&localconfig_path(root, account_id)),
        modified_time(&library_folders_path(root)),
    ]
}

/// The account being watched.
struct Watched {
    generation: u64,
    account_id: u32,
    stamps: Stamps,
    /// The errors of the last reading of these files (SteamError::identity); None when read.
    errors: [Option<String>; 3],
}

/// Handle of the background reader thread; the thread ends when it is dropped.
pub struct Loader {
    tx: Sender<Cmd>,
    rx: Receiver<LoaderEvent>,
}

fn read_account(
    root: &Path,
    generation: u64,
    account_id: u32,
    kind: LoadKind,
    state: &mut InstalledState,
    explicit: bool,
) -> LocalLoad {
    let known = state.scan.unreadable_appids();
    let installed = state.read(root);
    let appids = state.scan.unreadable_appids();
    LocalLoad {
        generation,
        kind,
        collections: load_collections(root, account_id),
        local: load_localconfig(root, account_id),
        installed,
        unread_manifests: UnreadManifests {
            repeated: !explicit && appids.iter().all(|id| known.contains(id)),
            appids,
        },
        app_meta: None,
        achievements: None,
        repeated: [false; 3],
    }
}

/// Read state of the installed games (kept by the background thread itself, the same for every account).
#[derive(Default)]
struct InstalledState {
    /// Library folders read last time; kept when libraryfolders.vdf cannot be read, so the appmanifests in them are still watched.
    folders: Vec<PathBuf>,
    /// State of the appmanifests measured before the last read.
    seen: ManifestStamp,
    /// Last scan result; appmanifests that cannot be read this time keep it.
    scan: InstalledScan,
    /// Last time libraryfolders.vdf existed but could not be read (such as when locked). Releasing a lock does not change the modification time, so the watch tries a read.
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
        // A missing file does not count: its modification time changes when it appears.
        self.library_unread = matches!(&result, Err(SteamError::Io(_, e))
            if e.kind() != std::io::ErrorKind::NotFound);
        match result {
            Ok(()) => {
                self.scan = InstalledScan::read(&self.folders, &self.scan);
                Ok(self.scan.appids())
            }
            Err(e) => {
                // No scan this time: without clearing it, the watch would trigger rereads again and again once the file can be read.
                self.scan.forget_unreadable();
                Err(e)
            }
        }
    }
}

/// Read state of the achievement stats files (kept by the background thread itself).
#[derive(Default)]
struct StatsState {
    /// The account read last time and the state of the stats folder measured before the read.
    seen: Option<(u32, Option<StatsStamp>)>,
    /// Last time a file existed but could not be read (such as when locked); try again on a manual reread (as AppInfoState does).
    io_failed: bool,
    /// Appids that could not be read last time; when all that cannot be read this time are in it, there is no need to show it again.
    unreadable: Vec<u32>,
}

impl StatsState {
    fn changed(&self, root: &Path, account_id: u32) -> bool {
        self.seen != Some((account_id, stats_stamp(root, account_id)))
    }

    /// Reads on force (account switch, first read) or when the stats files changed; with retry_failed, also when a file could not be read last time.
    /// Otherwise returns None (keep the last one).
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

/// Read state of appinfo.vdf (kept by the background thread itself, the same for every account).
#[derive(Default)]
struct AppInfoState {
    /// A result has been sent already.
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

    /// Reads the first time or when the file changed; with retry_failed, also when the last read failed. Otherwise returns None (keep the last one).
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
    /// Starts the background reader thread; every watch_interval it compares the modification times of the current account's files.
    /// notify is called after every event sent (the UI uses it to ask for a redraw). Returns an error, without a panic, when the thread cannot be created.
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
                    // explicit: a read the user or the UI asked for (not a watched file change);
                    // then appinfo.vdf and achievement stats files that could not be read last time are tried again too.
                    if let Some((generation, account_id, kind, explicit)) = job {
                        let before = stamps(&root, account_id);
                        let mut load = read_account(
                            &root,
                            generation,
                            account_id,
                            kind,
                            &mut installed,
                            explicit,
                        );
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
                        // Record the real modification time even when the read fails: when the file is locked or access is denied,
                        // read it again only once it really changes, instead of rereading everything and repeating errors on every watch.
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

    /// Asks the background thread to list the accounts.
    pub fn list_accounts(&self) {
        let _ = self.tx.send(Cmd::Accounts);
    }

    /// Asks the background thread to read the given account's collections and play data, then watch this account's files.
    pub fn load(&self, generation: u64, account_id: u32, kind: LoadKind) {
        let _ = self.tx.send(Cmd::Load {
            generation,
            account_id,
            kind,
        });
    }

    /// Asks the background thread to reread the current account's files (whatever their modification times).
    pub fn reload(&self) {
        let _ = self.tx.send(Cmd::Reload);
    }

    /// Waits for the next result; None when the background thread has stopped.
    pub fn recv(&self) -> Option<LoaderEvent> {
        self.rx.recv().ok()
    }

    /// Takes one finished result; returns None without waiting when there is none.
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

    /// Temporary folder for tests (a fake Steam root folder); removed when it leaves scope (panics included).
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
        /// Sets the modification time secs seconds later, so it differs from last time. Written first and then swapped in, so the watch never reads a half-written file.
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

    /// Interval for tests that do not want automatic rereads.
    const NO_WATCH: Duration = Duration::from_secs(3600);

    /// Waits for the next event, at most 10 seconds.
    fn next(loader: &Loader) -> LoaderEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = loader.try_recv() {
                return ev;
            }
            assert!(
                Instant::now() < deadline,
                "no result from the background reader"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn loaded(ev: LoaderEvent) -> LocalLoad {
        match ev {
            LoaderEvent::Loaded(l) => *l,
            LoaderEvent::Accounts(_) => panic!("expected Loaded"),
        }
    }

    #[test]
    fn load_does_not_block_caller() {
        // The collections file exists but cannot be read (it is a folder): the background thread retries for about 1 second before giving up, but the caller should return at once.
        let root = TempRoot::new("loader-slow");
        let rel = "userdata/7/config/cloudstorage/cloud-storage-namespace-1.json";
        std::fs::create_dir_all(root.0.join(rel)).unwrap();
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        let t = Instant::now();
        loader.load(1, 7, LoadKind::Initial);
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "load should not wait for the read"
        );
        assert!(
            loader.try_recv().is_none(),
            "the result should come back later"
        );
        let l = loaded(next(&loader));
        assert!(
            t.elapsed() >= Duration::from_millis(900),
            "the read really retries for about 1 second"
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
                assert_eq!(a.len(), 1, "only accounts whose userdata exists are listed");
                assert_eq!(a[0].account_id, 1);
            }
            _ => panic!("expected Accounts(Ok)"),
        }
    }

    /// Collections file of account 7.
    const COLLECTIONS_PATH: &str = "userdata/7/config/cloudstorage/cloud-storage-namespace-1.json";

    /// Writes a fake collections file and sets its modification time secs seconds later, so it differs from last time.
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
        // No change, no reread.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            loader.try_recv().is_none(),
            "an unchanged file should not be reread"
        );
        write_collections(&root, &one_collection("uc-b"), 10);
        let l = loaded(next(&loader));
        assert_eq!(l.generation, 5);
        assert_eq!(l.kind, LoadKind::Reload);
        assert_eq!(ids(l), ["uc-b"]);
    }

    /// An unchanged broken file reread along with another file is marked as repeated; when it changes itself or the user asks for a reread it is shown as usual.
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
            assert!(!repeated(), "{broken}: first time");
            touch(&root, other);
            assert!(repeated(), "{broken}: another file changed");
            root.write_later(broken, b"{{{", 20);
            assert!(!repeated(), "{broken}: it changed itself");
            touch(&root, other);
            assert!(repeated(), "{broken}: another file changed again");
            loader.reload();
            assert!(!repeated(), "{broken}: the user asked for a reread");
        }
    }

    /// Changes only the modification time (not the content), as if Steam updated this file.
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

    /// Installing or removing a game touches only appmanifest; libraryfolders.vdf is often rewritten only hours later.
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
        assert_eq!(installed(), HashSet::from([10, 20]), "download finished");
        write_manifest(&root, "steamapps", 30, 4);
        assert_eq!(installed(), HashSet::from([10, 20, 30]), "one more");
        std::fs::remove_file(root.0.join("steamapps/appmanifest_10.acf")).unwrap();
        assert_eq!(installed(), HashSet::from([20, 30]), "one removed");
        // No change, no reread; files unrelated to installs do not count either.
        root.write("steamapps/other.txt", "x");
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// When libraryfolders.vdf cannot be read for a while (here it is broken), the libraries known before are still watched, but not reread again and again.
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

    /// A locked appmanifest keeps the last result; once released it is read again automatically, even though the modification time does not change.
    #[test]
    fn locked_manifest_keeps_last_result_and_recovers() {
        let root = TempRoot::new("loader-locked-manifest");
        let manifest = "steamapps/appmanifest_10.acf";
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        write_manifest(&root, "steamapps", 10, 4);
        write_manifest(&root, "steamapps", 20, 1026);
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(50), || {}).unwrap();
        let installed = || loaded(next(&loader)).installed.unwrap();
        // Locked on the first read: there is no last result, so it is added once released.
        let locked = lock(&root, manifest);
        loader.load(1, 7, LoadKind::Initial);
        assert_eq!(installed(), HashSet::new());
        drop(locked);
        assert_eq!(
            installed(),
            HashSet::from([10]),
            "added automatically once released"
        );
        // Locked after it was read: when another appmanifest changes and causes a reread, 10 must not vanish.
        let locked = lock(&root, manifest);
        touch(&root, "steamapps/appmanifest_20.acf");
        assert_eq!(installed(), HashSet::from([10]), "keeps the last result");
        drop(locked);
        assert_eq!(installed(), HashSet::from([10]), "read again once released");
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// An appmanifest that can never be read is marked as repeated when reread along with another one; not when one more cannot be read or the user asks.
    #[test]
    fn still_unread_manifests_are_marked_repeated() {
        let root = TempRoot::new("loader-manifests-repeated");
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        for id in [10, 20, 30] {
            write_manifest(&root, "steamapps", id, 4);
        }
        let path = |id: u32| format!("steamapps/appmanifest_{id}.acf");
        let locked = lock(&root, &path(10));
        let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
        let read = || {
            let mut unread = loaded(next(&loader)).unread_manifests;
            unread.appids.sort_unstable();
            (unread.appids, unread.repeated)
        };
        loader.load(1, 7, LoadKind::Initial);
        assert_eq!(read(), (vec![10], false), "first time");
        touch(&root, &path(30));
        assert_eq!(read(), (vec![10], true), "another one changed");
        let more = lock(&root, &path(20));
        touch(&root, &path(30));
        assert_eq!(read(), (vec![10, 20], false), "one more");
        loader.reload();
        assert_eq!(read(), (vec![10, 20], false), "the user asked");
        drop((locked, more));
        assert_eq!(read().0, Vec::<u32>::new(), "released");
    }

    /// Games installed while libraryfolders.vdf was locked are added once it is released; releasing does not change the modification time.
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
        assert_eq!(extra, 0, "no rereads while it cannot be read");
        drop(locked);
        assert_eq!(installed().unwrap(), HashSet::from([10, 20]));
        assert_eq!(count_events(&loader, Duration::from_millis(500)), 0);
    }

    /// When libraryfolders.vdf is broken, appmanifests are not scanned: those that could not be read before must not trigger rereads again and again once released.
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

    /// An appmanifest that can never be read must not make the watch reread everything every time.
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

    /// Writes an appmanifest in the library folder dir; 4 in flags means fully installed.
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
        assert!(
            loaded(next(&loader)).app_meta.is_none(),
            "an unchanged file need not be read again"
        );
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
        // Account switch: appinfo has not changed, no reread.
        loader.load(2, 8, LoadKind::Initial);
        assert!(loaded(next(&loader)).app_meta.is_none());
        // The file changed: reread automatically and send the new result (a parse error here).
        root.write_later(rel, b"garbage", 10);
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (2, LoadKind::Reload));
        assert!(matches!(l.app_meta, Some(Err(SteamError::Parse(..)))));
    }

    /// Stats file of account 7, appid 10.
    const STATS_PATH: &str = "appcache/stats/UserGameStats_7_10.bin";

    /// Writes an invented achievement file (account 7, appid 10) and sets its modification time secs seconds later.
    /// The schema file is written only once: writing it again while watched would trigger one more reread.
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
            got.map[&10].done,
            Achievements {
                unlocked: 2,
                total: 5
            }
        );
        // No change, no reread; a manual reread keeps the result too.
        loader.reload();
        assert!(loaded(next(&loader)).achievements.is_none());
        // An account switch always reads (this account has no stats file).
        loader.load(2, 8, LoadKind::Initial);
        assert!(
            loaded(next(&loader))
                .achievements
                .unwrap()
                .unwrap()
                .map
                .is_empty()
        );
        // Switching back: read again, without keeping account 8's result.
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
        // The stats file is rewritten in place: reread automatically.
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
        assert_eq!(l.achievements.unwrap().unwrap().map[&10].done.unlocked, 5);
    }

    /// When another game's file has a modification time in the future (such as after correcting the system clock), a change in this game is still reread.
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
            load.unwrap().unwrap().map[&10].done.unlocked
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

    /// Opens a file exclusively, as if another program locked it; dropping the handle releases it.
    #[cfg(windows)]
    fn lock(root: &TempRoot, rel: &str) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(root.0.join(rel))
            .unwrap()
    }
    #[cfg(not(windows))]
    fn lock(root: &TempRoot, rel: &str) -> crate::system::Held {
        crate::system::hold_for_test(&root.0.join(rel), 0)
    }

    /// The stats file is locked on the first read; a manual reread after it is released reads it.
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
        let again = l
            .achievements
            .expect("a manual reread after release should read again")
            .unwrap();
        assert_eq!(again.map[&10].done.unlocked, 2);
        // Once read, an unchanged file is not reread.
        loader.reload();
        assert!(loaded(next(&loader)).achievements.is_none());
    }

    /// Locked just when the file changes: report this game as unreadable (so the interface can keep the old value), and read it again once released.
    #[test]
    fn stats_locked_while_changing_are_reported_and_retried() {
        use crate::steam::achievements::tests::{Kv, encode, sample_user};
        let root = TempRoot::new("loader-stats-change");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        let first = loaded(next(&loader)).achievements.unwrap().unwrap();
        assert_eq!(first.map[&10].done.unlocked, 2);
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
        let again = l
            .achievements
            .expect("a manual reread after release should read again")
            .unwrap();
        assert_eq!(again.map[&10].done.unlocked, 1);
    }

    /// When the same account starts over, achievements are sent even if the files have not changed, since the interface has cleared the earlier ones.
    #[test]
    fn initial_load_of_same_account_sends_achievements_again() {
        use crate::steam::achievements::tests::sample_user;
        let root = TempRoot::new("loader-stats-again");
        write_stats(&root, &sample_user(), 0);
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        for generation in [1, 2] {
            loader.load(generation, 7, LoadKind::Initial);
            let load = loaded(next(&loader)).achievements.expect("must be sent");
            assert_eq!(load.unwrap().map[&10].done.unlocked, 2);
        }
    }

    /// When the whole stats folder cannot be read, a manual reread tries again too.
    #[test]
    fn manual_reload_retries_unreadable_stats_dir() {
        let root = TempRoot::new("loader-stats-dir");
        // A file with the same name takes the place: it exists but cannot be read as a folder.
        root.write("appcache/stats", "x");
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(matches!(loaded(next(&loader)).achievements, Some(Err(_))));
        loader.reload();
        assert!(matches!(loaded(next(&loader)).achievements, Some(Err(_))));
    }

    /// When a file changes again during a read, it is read once more afterwards; the modification time is measured before the read.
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
            // Locked, so this read retries for about 1 second; the modification time keeps changing meanwhile, so there is no need to guess when the background read starts.
            let locked = lock(&root, rel);
            let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
            loader.load(1, 7, LoadKind::Initial);
            let mut secs = 10;
            let first = loop {
                if let Some(ev) = loader.try_recv() {
                    break loaded(ev);
                }
                assert!(secs < 110, "{rel}: no result from the background reader");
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

    /// A stats file that can never be read is marked as repeated when reread along with another game; not when one more game cannot be read or the user asks.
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
        assert_eq!(read(), (vec![10], false), "first time");
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], true), "another game changed");
        let also_locked = lock(&root, &user(20));
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10, 20], false), "one more game");
        drop(also_locked);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], true), "one game fewer");
        loader.reload();
        assert_eq!(read(), (vec![10], false), "the user asked for a reread");
        drop(locked);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![], false), "all read");
        let _locked = lock(&root, STATS_PATH);
        touch(&root, &user(30));
        assert_eq!(read(), (vec![10], false), "read before, unreadable again");
    }

    /// While a stats file stays locked, the watch must not reread everything every time.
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
        assert_eq!(
            extra, 0,
            "an unchanged file should not be reread again and again"
        );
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
        assert!(
            loader.try_recv().is_none(),
            "no account chosen yet: nothing to reread"
        );
        loader.load(2, 7, LoadKind::Initial);
        assert_eq!(ids(loaded(next(&loader))), ["uc-a"]);
        write_collections(&root, &one_collection("uc-c"), 10);
        loader.reload();
        let l = loaded(next(&loader));
        assert_eq!((l.generation, l.kind), (2, LoadKind::Reload));
        assert_eq!(ids(l), ["uc-c"]);
    }

    /// Takes events every 10 ms for dur and counts them.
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
            // Exists but cannot be read (it is a folder).
            std::fs::create_dir_all(root.0.join(rel)).unwrap();
            let loader = Loader::spawn(root.0.clone(), Duration::from_millis(30), || {}).unwrap();
            loader.load(1, 7, LoadKind::Initial);
            assert!(matches!(
                loaded(next(&loader)).app_meta,
                Some(Err(SteamError::Io(..)))
            ));
            let extra = count_events(&loader, Duration::from_secs(4));
            assert_eq!(
                extra, 0,
                "{rel}: an unchanged file should not be reread again and again"
            );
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
        // The file has not changed: no reread (one reread retries for about 1 second, so wait a little longer).
        std::thread::sleep(Duration::from_millis(2500));
        assert!(
            loader.try_recv().is_none(),
            "an unreadable file that has not changed should not be reread"
        );
        // Releasing does not change the modification time and does not trigger a reread; only swapping in a new file does.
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
            "a manual fetch again retries the appinfo that could not be read"
        );
    }

    /// The file does not change, so only asking again tells that it is still damaged, each time.
    #[test]
    fn manual_reload_reports_a_damaged_appinfo_again() {
        let root = TempRoot::new("loader-damaged-reload");
        let rel = "appcache/appinfo.vdf";
        root.write_bytes(rel, &crate::steam::appinfo::tests::sample_file());
        let loader = Loader::spawn(root.0.clone(), NO_WATCH, || {}).unwrap();
        loader.load(1, 7, LoadKind::Initial);
        assert!(matches!(loaded(next(&loader)).app_meta, Some(Ok(_))));
        root.write_later(rel, b"garbage", 10);
        for n in 1..=3 {
            loader.reload();
            let meta = loaded(next(&loader)).app_meta;
            assert!(
                matches!(meta, Some(Err(SteamError::Parse(..)))),
                "refresh {n}"
            );
        }
        root.write_later(rel, &crate::steam::appinfo::tests::sample_file(), 20);
        loader.reload();
        assert!(matches!(loaded(next(&loader)).app_meta, Some(Ok(_))));
        loader.reload();
        assert!(loaded(next(&loader)).app_meta.is_none(), "read again well");
    }
}
