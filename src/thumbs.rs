//! Thumbnail source lookup: only decides paths, never creates or writes any file.

use std::cell::LazyCell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n::Lang;
use crate::region::Region;

/// Which cover of a game a file is. Steam makes some covers for one language and one that all
/// other languages share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Picture {
    Of(Lang),
    Shared,
}

/// Where the address of a cover comes from: a cover that is not at one address may be at another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverFrom {
    /// The old address, the same for every game but for the appid.
    Fixed,
    /// The store data of this region.
    Store(Region),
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

/// Modification time of a file; when it cannot be read, it counts as the oldest. Read-only.
fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// Newer games are in the Steam library cache under `<appid>\<hash>\`. After a game changes its
/// art, Steam may leave the old hash folder, so the newest one is chosen: the newest modification
/// time of the library_header images in each hash folder is compared, and on equal times the folder
/// with the smaller name wins. Read-only.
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

/// The subfolders of `dir` (sorted by name, so the result is fixed); empty when listing fails.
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

/// The first thumbnail found for this game, in the order of pictures; for each kind the Steam
/// library cache is looked at first, then the thumbnail folder of this program. None when there is
/// none. Without Steam (steam_root is None) only the thumbnail folder of this program is looked at.
///
/// Places in the Steam library cache: header and library_header under `<appid>\`,
/// `<appid>_header.jpg`, and library_header in the newest hash folder. Read-only.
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

    /// Temporary folder for tests, always removed when it leaves scope (also when an assert fails).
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

    /// All four file names placed directly under `<appid>\` are known, and the first in order is
    /// chosen.
    #[test]
    fn direct_header_names_are_found_in_order() {
        let f = fixture();
        let dir = f.steam.join("appcache/librarycache/5");
        touch(&dir.join("aaaa1111/library_header.jpg"));
        touch(&f.own.join("5_shared.jpg"));
        // Placed from the last in order: each one added should become the one chosen.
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

    /// With only one of the file names there is no need to download either.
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

    /// Sets the modification time of a file (Unix seconds).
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
        // The old folder has a Traditional Chinese image, the new folder after the change only an
        // English one: the new folder's image is chosen.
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
        // Without Steam, an empty path must not be looked up (it would become a path relative to
        // the working folder).
        touch(&f.steam.join("appcache/librarycache/10/header.jpg"));
        assert_eq!(found(None, &f.own, 10), None);
        touch(&f.own.join("10.jpg"));
        assert_eq!(found(None, &f.own, 10), own(f.own.join("10.jpg")));
    }
}
