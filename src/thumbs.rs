//! 縮圖來源解析：只做路徑判斷，不建立、不寫入任何檔案。

use std::cell::LazyCell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n::Lang;

/// Which cover of a game a file is. Steam makes some covers for one language and one that all
/// other languages share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Picture {
    Of(Lang),
    Shared,
}

impl Picture {
    /// What to show in a language: its own cover, the shared one, then those of other languages.
    pub fn order(lang: Lang) -> [Self; 6] {
        let [own, b, c, d, e] = lang.fallbacks().map(Self::Of);
        [own, Self::Shared, b, c, d, e]
    }

    /// Our own file. The one of Traditional Chinese has the name from before there were other
    /// languages; such an old file can also be the shared cover.
    pub fn file_name(self, appid: u32) -> String {
        match self {
            Self::Of(Lang::ZhTw) => format!("{appid}.jpg"),
            Self::Of(lang) => format!("{appid}_{}.jpg", lang.code()),
            Self::Shared => format!("{appid}_shared.jpg"),
        }
    }

    /// The file name in Steam's library cache, for example header_tchinese.jpg.
    fn steam_name(self, kind: &str) -> String {
        match self {
            Self::Of(lang) => format!("{kind}_{}.jpg", lang.steam()),
            Self::Shared => format!("{kind}.jpg"),
        }
    }
}

/// A cover file that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumb {
    pub path: PathBuf,
    /// In Steam's own library cache, which is only read; false for one that this app downloaded.
    pub in_steam: bool,
}

/// 檔案修改時間；讀不到時當成最舊。只讀不寫。
fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// 較新的遊戲在 Steam 圖庫快取放在 `<appid>\<雜湊>\` 底下。遊戲換過美術圖後 Steam 可能
/// 留下舊的雜湊目錄，所以挑最新的一個：比較各雜湊目錄裡 library_header 圖檔最新的修改時間，
/// 同時間取名稱較小的目錄。只讀不寫。
fn newest_hashed_dir(app_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for dir in list_subdirs(app_dir) {
        let newest = Picture::order(Lang::En)
            .iter()
            .map(|p| dir.join(p.steam_name("library_header")))
            .filter(|p| p.is_file())
            .map(|p| modified(&p))
            .max();
        let Some(newest) = newest else {
            continue;
        };
        if best.as_ref().is_none_or(|(t, _)| newest > *t) {
            best = Some((newest, dir));
        }
    }
    best.map(|(_, dir)| dir)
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

/// 這一款第一個找得到的縮圖，依 pictures 的順序；每一種先找 Steam 圖庫快取，再找本程式的
/// 縮圖目錄。都沒有則為 None。找不到 Steam（steam_root 為 None）時只找本程式縮圖目錄。
///
/// Steam 圖庫快取的位置：`<appid>\` 底下的 header 與 library_header，`<appid>_header.jpg`，
/// 以及最新的雜湊目錄裡的 library_header。只讀不寫。
pub fn find_thumb(
    steam_root: Option<&Path>,
    own_thumbs_dir: &Path,
    appid: u32,
    pictures: &[Picture],
) -> Option<Thumb> {
    let library = steam_root.map(|root| root.join("appcache").join("librarycache"));
    let app_dir = library.as_ref().map(|lib| lib.join(appid.to_string()));
    let hashed = LazyCell::new(|| newest_hashed_dir(app_dir.as_deref()?));
    let in_steam = |picture: Picture| {
        let (library, app_dir) = (library.as_ref()?, app_dir.as_ref()?);
        let header = picture.steam_name("library_header");
        let direct = [
            app_dir.join(picture.steam_name("header")),
            app_dir.join(&header),
        ];
        let flat =
            (picture == Picture::Shared).then(|| library.join(format!("{appid}_header.jpg")));
        direct
            .into_iter()
            .chain(flat)
            .find(|p| p.is_file())
            .or_else(|| Some(hashed.as_ref()?.join(header)).filter(|p| p.is_file()))
    };
    pictures.iter().find_map(|&picture| {
        if let Some(path) = in_steam(picture) {
            return Some(Thumb {
                path,
                in_steam: true,
            });
        }
        let path = own_thumbs_dir.join(picture.file_name(appid));
        path.is_file().then_some(Thumb {
            path,
            in_steam: false,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(steam_root: Option<&Path>, own_dir: &Path, appid: u32) -> Option<Thumb> {
        find_thumb(steam_root, own_dir, appid, &Picture::order(Lang::ZhTw))
    }

    fn steam(path: PathBuf) -> Option<Thumb> {
        Some(Thumb {
            path,
            in_steam: true,
        })
    }

    fn own(path: PathBuf) -> Option<Thumb> {
        Some(Thumb {
            path,
            in_steam: false,
        })
    }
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
        touch(&f.own.join("10_shared.jpg"));
        assert_eq!(found(Some(&f.steam), &f.own, 10), steam(nested));
    }

    /// `<appid>\` 底下直接放的四種檔名都認得，依序挑第一個。
    #[test]
    fn direct_header_names_are_found_in_order() {
        let f = fixture();
        let dir = f.steam.join("appcache/librarycache/5");
        touch(&dir.join("aaaa1111/library_header.jpg"));
        touch(&f.own.join("5_shared.jpg"));
        // 從順位最後的開始放：每多放一個，就該換成剛放的那個。
        for name in [
            "library_header.jpg",
            "header.jpg",
            "aaaa1111/library_header_tchinese.jpg",
            "library_header_tchinese.jpg",
            "header_tchinese.jpg",
        ] {
            let path = dir.join(name);
            touch(&path);
            assert_eq!(found(Some(&f.steam), &f.own, 5), steam(path), "{name}");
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
            assert_eq!(found(Some(&f.steam), &f.own, 5), steam(path), "{name}");
        }
    }

    #[test]
    fn flat_steam_cache_second() {
        let f = fixture();
        let flat = f.steam.join("appcache/librarycache/10_header.jpg");
        touch(&flat);
        touch(&f.own.join("10_shared.jpg"));
        assert_eq!(found(Some(&f.steam), &f.own, 10), steam(flat));
    }

    #[test]
    fn own_cache_third() {
        let f = fixture();
        let path = f.own.join("10.jpg");
        touch(&path);
        assert_eq!(found(Some(&f.steam), &f.own, 10), own(path));
    }

    /// The picture of the language wins over one that Steam has for all languages.
    #[test]
    fn pictures_are_found_by_language() {
        let f = fixture();
        let dir = f.steam.join("appcache/librarycache/10");
        // From the last choice to the first, for Japanese.
        for path in [
            f.own.join("10_ko.jpg"),
            f.own.join("10_de.jpg"),
            f.own.join("10.jpg"),
            dir.join("header_tchinese.jpg"),
            f.own.join("10_en.jpg"),
            dir.join("library_header_english.jpg"),
            f.own.join("10_shared.jpg"),
            dir.join("header.jpg"),
            f.own.join("10_ja.jpg"),
            dir.join("bbbb2222/library_header_japanese.jpg"),
            dir.join("header_japanese.jpg"),
        ] {
            touch(&path);
            let got = find_thumb(Some(&f.steam), &f.own, 10, &Picture::order(Lang::Ja));
            let in_steam = path.starts_with(&f.steam);
            assert_eq!(got, Some(Thumb { path, in_steam }));
        }
        let only = |p| find_thumb(None, &f.own, 10, &[p]);
        assert_eq!(only(Picture::Of(Lang::De)), own(f.own.join("10_de.jpg")));
        assert_eq!(only(Picture::Of(Lang::ZhTw)), own(f.own.join("10.jpg")));
    }

    /// A new picture can have come for one language only.
    #[test]
    fn newest_hashed_subdir_counts_every_language() {
        let f = fixture();
        let base = f.steam.join("appcache/librarycache/30");
        let old = base.join("aaaa1111/library_header.jpg");
        let new = base.join("bbbb2222/library_header_koreana.jpg");
        touch(&old);
        touch(&new);
        set_mtime(&old, 1_000);
        set_mtime(&new, 2_000);
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(new));
    }

    #[test]
    fn need_download_when_nothing_exists() {
        let f = fixture();
        assert_eq!(found(Some(&f.steam), &f.own, 10), None);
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
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(tc));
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
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(new));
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
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(new_plain));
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
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(a));
    }

    #[test]
    fn hashed_subdir_plain_header_beats_own_cache() {
        let f = fixture();
        let plain = f
            .steam
            .join("appcache/librarycache/30/cccc3333/library_header.jpg");
        touch(&plain);
        touch(&f.own.join("30_shared.jpg"));
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(plain));
    }

    #[test]
    fn flat_header_beats_hashed_subdir() {
        let f = fixture();
        let flat = f.steam.join("appcache/librarycache/30_header.jpg");
        touch(&flat);
        touch(
            &f.steam
                .join("appcache/librarycache/30/dddd4444/library_header.jpg"),
        );
        assert_eq!(found(Some(&f.steam), &f.own, 30), steam(flat));
    }

    #[test]
    fn directory_named_like_file_is_ignored() {
        let f = fixture();
        fs::create_dir_all(f.steam.join("appcache/librarycache/10/header.jpg")).unwrap();
        assert_eq!(found(Some(&f.steam), &f.own, 10), None);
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
            found(Some(&f.steam), &f.own, id);
        }
        assert_eq!(tree(&f.steam), before);
        assert_eq!(tree(&f.own), own_before);
    }

    #[test]
    fn without_steam_only_own_dir_is_checked() {
        let f = fixture();
        // 找不到 Steam 時不能拿空路徑去查（會變成相對於工作目錄的路徑）。
        touch(&f.steam.join("appcache/librarycache/10/header.jpg"));
        assert_eq!(found(None, &f.own, 10), None);
        touch(&f.own.join("10.jpg"));
        assert_eq!(found(None, &f.own, 10), own(f.own.join("10.jpg")));
    }
}
