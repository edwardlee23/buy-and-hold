//! 縮圖的版本與下載狀態，以及依 appid 讀出圖檔。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::App;
use crate::i18n::lang;
use crate::thumbs::{Picture, find_thumb};

/// 找縮圖的兩個位置；圖檔在畫面要顯示時才找、才讀（唯讀）。
#[derive(Clone)]
pub struct ThumbDirs {
    /// 找不到 Steam 時為 None，只找自己的縮圖目錄。
    pub steam_root: Option<PathBuf>,
    pub own_dir: PathBuf,
}

impl ThumbDirs {
    /// 這一款的縮圖內容，目前語言的優先；兩處都沒有或讀不到時為 None。
    pub fn read(&self, appid: u32) -> Option<Vec<u8>> {
        let pictures = Picture::order(lang());
        let thumb = find_thumb(self.steam_root.as_deref(), &self.own_dir, appid, &pictures)?;
        std::fs::read(thumb.path).ok()
    }
}

/// 各縮圖的版本與失敗紀錄；前端靠版本知道要重新載入圖片。
#[derive(Default)]
pub(super) struct Thumbs {
    /// 下載過幾次；沒有下載過的不在裡面（版本 0）。
    versions: HashMap<u32, u32>,
    /// How often the language changed: each time, all covers can be others.
    languages: u32,
    /// worker 回報下載失敗的 appid：載入不到圖時顯示「無資料」而不是「…」。
    failed: HashSet<u32>,
}

impl Thumbs {
    pub(super) fn version(&self, appid: u32) -> u32 {
        self.languages + self.versions.get(&appid).copied().unwrap_or_default()
    }

    /// The worker tells again which covers of the new language failed.
    pub(super) fn language_changed(&mut self) {
        self.languages += 1;
        self.failed.clear();
    }

    pub(super) fn is_failed(&self, appid: u32) -> bool {
        self.failed.contains(&appid)
    }

    /// worker 下載好縮圖：強制更新後檔名不變，要換版本才會重新載入。
    pub(super) fn ready(&mut self, appid: u32) {
        self.failed.remove(&appid);
        *self.versions.entry(appid).or_default() += 1;
    }

    /// worker 下載縮圖失敗；已經顯示的舊圖不受影響。
    pub(super) fn failed(&mut self, appid: u32) {
        self.failed.insert(appid);
    }

    /// 強制更新：忘掉失敗紀錄，重新等待下載。
    pub(super) fn retry(&mut self, appid: u32) {
        self.failed.remove(&appid);
    }
}

impl App {
    /// No picture will arrive for this game: the download failed, or there is no worker.
    pub(super) fn no_thumb_coming(&self, appid: u32) -> bool {
        self.jobs.is_none() || self.thumbs.is_failed(appid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_changes_only_after_download() {
        let mut th = Thumbs::default();
        assert_eq!((th.version(7), th.is_failed(7)), (0, false));
        th.failed(7);
        assert_eq!((th.version(7), th.is_failed(7)), (0, true));
        assert!(!th.is_failed(8));
        th.retry(7);
        assert_eq!((th.version(7), th.is_failed(7)), (0, false), "重新等待下載");
        th.failed(7);
        th.ready(7);
        assert_eq!((th.version(7), th.is_failed(7)), (1, false));
    }

    /// Every picture may be another one, and what failed may exist in the new language.
    #[test]
    fn a_new_language_loads_every_picture_again() {
        let mut th = Thumbs::default();
        th.ready(7);
        th.failed(8);
        th.language_changed();
        assert_eq!((th.version(7), th.version(8)), (2, 1));
        assert!(!th.is_failed(8));
        th.ready(8);
        th.language_changed();
        assert_eq!((th.version(7), th.version(8)), (3, 3), "never an old one");
    }

    #[test]
    fn picture_may_still_come_until_the_download_fails() {
        let (mut app, _jobs, _ev) = super::super::test_app::app();
        assert!(!app.no_thumb_coming(7));
        app.thumbs.failed(7);
        assert!(app.no_thumb_coming(7));
        assert!(!app.no_thumb_coming(8));
    }

    #[test]
    fn read_returns_file_or_none() {
        let dir = std::env::temp_dir().join(format!("scs-app-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("7.jpg"), b"old").unwrap();
        let dirs = ThumbDirs {
            steam_root: None,
            own_dir: dir.clone(),
        };
        std::fs::write(dir.join("7_ja.jpg"), b"new").unwrap();
        let japanese = crate::i18n::with_lang(crate::i18n::Lang::Ja, || dirs.read(7));
        assert_eq!(japanese, Some(b"new".to_vec()));
        let got = (dirs.read(7), dirs.read(8));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, (Some(b"old".to_vec()), None));
        assert_eq!(dirs.read(7), None, "檔案已經不在");
    }
}
