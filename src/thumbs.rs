//! 縮圖來源解析：只做路徑判斷，不建立、不寫入任何檔案。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 縮圖的來源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbSource {
    /// Steam 自己的圖庫快取（唯讀使用）。
    SteamCache(PathBuf),
    /// 本程式自己下載的縮圖。
    OwnCache(PathBuf),
    /// 兩處都沒有，需要下載。
    NeedDownload,
}

/// Steam 圖庫快取直接放在 `<appid>\` 底下的檔名，依優先順序。
const DIRECT_NAMES: [&str; 4] = [
    "header_tchinese.jpg",
    "header.jpg",
    "library_header_tchinese.jpg",
    "library_header.jpg",
];

/// 較新的遊戲在 Steam 圖庫快取放在 `<appid>\<雜湊>\` 底下的檔名，依優先順序。
const HASHED_NAMES: [&str; 2] = ["library_header_tchinese.jpg", "library_header.jpg"];

/// 檔案修改時間；讀不到時當成最舊。只讀不寫。
fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// 遊戲換過美術圖後 Steam 可能留下舊的雜湊目錄，所以挑最新的一個：
/// 比較各雜湊目錄裡候選圖檔最新的修改時間，同時間取名稱較小的目錄；
/// 選定目錄後依 `HASHED_NAMES` 的順序取檔。只讀不寫。
fn newest_hashed_header(app_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for dir in list_subdirs(app_dir) {
        let files: Vec<PathBuf> = HASHED_NAMES
            .iter()
            .map(|name| dir.join(name))
            .filter(|p| p.is_file())
            .collect();
        let Some(newest) = files.iter().map(|p| modified(p)).max() else {
            continue;
        };
        if best.as_ref().is_none_or(|(t, _)| newest > *t) {
            best = Some((newest, files[0].clone()));
        }
    }
    best.map(|(_, p)| p)
}

/// `dir` 底下的子目錄（依名稱排序，結果固定）；列舉失敗回空。
fn list_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// 依序找 Steam 圖庫快取：`<appid>\` 底下的 `DIRECT_NAMES`、`<appid>_header.jpg`、
/// `<appid>\<雜湊>\library_header_tchinese.jpg`、`<appid>\<雜湊>\library_header.jpg`
/// （有多個雜湊目錄時挑最新的），
/// 再找本程式縮圖目錄，都沒有則回 `NeedDownload`。找不到 Steam（steam_root 為 None）時
/// 只找本程式縮圖目錄。
pub fn resolve_thumb(steam_root: Option<&Path>, own_thumbs_dir: &Path, appid: u32) -> ThumbSource {
    if let Some(p) = steam_root.and_then(|root| find_in_steam(root, appid)) {
        return ThumbSource::SteamCache(p);
    }
    let own = own_thumbs_dir.join(format!("{appid}.jpg"));
    if own.is_file() {
        return ThumbSource::OwnCache(own);
    }
    ThumbSource::NeedDownload
}

/// 在 Steam 圖庫快取依序找縮圖。只讀不寫。
fn find_in_steam(steam_root: &Path, appid: u32) -> Option<PathBuf> {
    let lib = steam_root.join("appcache").join("librarycache");
    let app_dir = lib.join(appid.to_string());
    DIRECT_NAMES
        .iter()
        .map(|name| app_dir.join(name))
        .chain([lib.join(format!("{appid}_header.jpg"))])
        .find(|p| p.is_file())
        .or_else(|| newest_hashed_header(&app_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    /// 測試用暫存目錄，離開作用域（含 assert 失敗）時一定清掉。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir =
                std::env::temp_dir().join(format!("scs-thumbs-test-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    struct Fixture {
        _guard: TempDir,
        steam: PathBuf,
        own: PathBuf,
    }

    fn fixture() -> Fixture {
        let guard = TempDir::new();
        let steam = guard.0.join("steam");
        let own = guard.0.join("thumbs");
        fs::create_dir_all(steam.join("appcache").join("librarycache")).unwrap();
        fs::create_dir_all(&own).unwrap();
        Fixture {
            _guard: guard,
            steam,
            own,
        }
    }

    #[test]
    fn nested_steam_cache_wins() {
        let f = fixture();
        let nested = f.steam.join("appcache/librarycache/10/header.jpg");
        touch(&nested);
        touch(&f.steam.join("appcache/librarycache/10_header.jpg"));
        touch(&f.own.join("10.jpg"));
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 10),
            ThumbSource::SteamCache(nested)
        );
    }

    /// `<appid>\` 底下直接放的四種檔名都認得，依序挑第一個。
    #[test]
    fn direct_header_names_are_found_in_order() {
        let f = fixture();
        let dir = f.steam.join("appcache/librarycache/5");
        touch(&dir.join("aaaa1111/library_header_tchinese.jpg"));
        touch(&f.own.join("5.jpg"));
        // 從順位最後的開始放：每多放一個，就該換成剛放的那個。
        for name in [
            "library_header.jpg",
            "library_header_tchinese.jpg",
            "header.jpg",
            "header_tchinese.jpg",
        ] {
            let path = dir.join(name);
            touch(&path);
            assert_eq!(
                resolve_thumb(Some(&f.steam), &f.own, 5),
                ThumbSource::SteamCache(path),
                "{name}"
            );
        }
    }

    /// 只有其中一種檔名時也不必下載。
    #[test]
    fn each_direct_header_name_alone_is_enough() {
        for name in [
            "header_tchinese.jpg",
            "header.jpg",
            "library_header_tchinese.jpg",
            "library_header.jpg",
        ] {
            let f = fixture();
            let path = f.steam.join("appcache/librarycache/5").join(name);
            touch(&path);
            assert_eq!(
                resolve_thumb(Some(&f.steam), &f.own, 5),
                ThumbSource::SteamCache(path),
                "{name}"
            );
        }
    }

    #[test]
    fn flat_steam_cache_second() {
        let f = fixture();
        let flat = f.steam.join("appcache/librarycache/10_header.jpg");
        touch(&flat);
        touch(&f.own.join("10.jpg"));
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 10),
            ThumbSource::SteamCache(flat)
        );
    }

    #[test]
    fn own_cache_third() {
        let f = fixture();
        let own = f.own.join("10.jpg");
        touch(&own);
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 10),
            ThumbSource::OwnCache(own)
        );
    }

    #[test]
    fn need_download_when_nothing_exists() {
        let f = fixture();
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 10),
            ThumbSource::NeedDownload
        );
    }

    /// 設定檔案修改時間（Unix 秒）。
    fn set_mtime(path: &Path, secs: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn hashed_subdir_prefers_tchinese() {
        let f = fixture();
        let base = f.steam.join("appcache/librarycache/30/aaaa1111");
        let plain = base.join("library_header.jpg");
        let tc = base.join("library_header_tchinese.jpg");
        touch(&plain);
        touch(&tc);
        set_mtime(&plain, 2_000);
        set_mtime(&tc, 1_000);
        touch(&f.own.join("30.jpg"));
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(tc)
        );
    }

    #[test]
    fn newest_hashed_subdir_wins_over_name_order() {
        let f = fixture();
        let base = f.steam.join("appcache/librarycache/30");
        let old = base.join("aaaa1111/library_header_tchinese.jpg");
        let new = base.join("ffff9999/library_header_tchinese.jpg");
        touch(&old);
        touch(&new);
        set_mtime(&old, 1_000);
        set_mtime(&new, 2_000);
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(new)
        );
    }

    #[test]
    fn newest_hashed_subdir_wins_even_without_tchinese() {
        // 舊目錄有繁中圖、換圖後的新目錄只有英文圖：挑新目錄的圖。
        let f = fixture();
        let base = f.steam.join("appcache/librarycache/30");
        let old_tc = base.join("aaaa1111/library_header_tchinese.jpg");
        let new_plain = base.join("bbbb2222/library_header.jpg");
        touch(&old_tc);
        touch(&new_plain);
        set_mtime(&old_tc, 1_000);
        set_mtime(&new_plain, 2_000);
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(new_plain)
        );
    }

    #[test]
    fn hashed_subdirs_with_same_mtime_pick_first_by_name() {
        let f = fixture();
        let base = f.steam.join("appcache/librarycache/30");
        let a = base.join("aaaa1111/library_header.jpg");
        let b = base.join("bbbb2222/library_header.jpg");
        touch(&b);
        touch(&a);
        set_mtime(&a, 1_000);
        set_mtime(&b, 1_000);
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(a)
        );
    }

    #[test]
    fn hashed_subdir_plain_header_beats_own_cache() {
        let f = fixture();
        let plain = f
            .steam
            .join("appcache/librarycache/30/cccc3333/library_header.jpg");
        touch(&plain);
        touch(&f.own.join("30.jpg"));
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(plain)
        );
    }

    #[test]
    fn flat_header_beats_hashed_subdir() {
        let f = fixture();
        let flat = f.steam.join("appcache/librarycache/30_header.jpg");
        touch(&flat);
        touch(
            &f.steam
                .join("appcache/librarycache/30/dddd4444/library_header_tchinese.jpg"),
        );
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 30),
            ThumbSource::SteamCache(flat)
        );
    }

    #[test]
    fn directory_named_like_file_is_ignored() {
        let f = fixture();
        fs::create_dir_all(f.steam.join("appcache/librarycache/10/header.jpg")).unwrap();
        assert_eq!(
            resolve_thumb(Some(&f.steam), &f.own, 10),
            ThumbSource::NeedDownload
        );
    }

    fn tree(root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                out.push(p.clone());
                if p.is_dir() {
                    stack.push(p);
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn resolve_never_creates_files() {
        let f = fixture();
        touch(&f.steam.join("appcache/librarycache/20/header.jpg"));
        touch(
            &f.steam
                .join("appcache/librarycache/30/eeee5555/library_header.jpg"),
        );
        let before = tree(&f.steam);
        let own_before = tree(&f.own);
        for id in [10, 20, 30] {
            resolve_thumb(Some(&f.steam), &f.own, id);
        }
        assert_eq!(tree(&f.steam), before);
        assert_eq!(tree(&f.own), own_before);
    }

    #[test]
    fn without_steam_only_own_dir_is_checked() {
        let f = fixture();
        // 找不到 Steam 時不能拿空路徑去查（會變成相對於工作目錄的路徑）。
        touch(&f.steam.join("appcache/librarycache/10/header.jpg"));
        assert_eq!(resolve_thumb(None, &f.own, 10), ThumbSource::NeedDownload);
        touch(&f.own.join("10.jpg"));
        assert_eq!(
            resolve_thumb(None, &f.own, 10),
            ThumbSource::OwnCache(f.own.join("10.jpg"))
        );
    }
}
