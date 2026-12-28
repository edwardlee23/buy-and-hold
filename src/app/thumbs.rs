//! Thumbnail versions and download state, and reading an image file by appid.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::App;
use crate::i18n::lang;
use crate::thumbs::{Picture, find_thumb};

/// The two places to look for thumbnails; an image is found and read (read-only) only when it is shown.
#[derive(Clone)]
pub struct ThumbDirs {
    /// None when Steam is not found; then only our own thumbnail folder is searched.
    pub steam_root: Option<PathBuf>,
    pub own_dir: PathBuf,
}

impl ThumbDirs {
    /// The thumbnail of this game, the current language first; None when neither place has it or it cannot be read.
    pub fn read(&self, appid: u32) -> Option<Vec<u8>> {
        let pictures = Picture::order(lang());
        let thumb = find_thumb(self.steam_root.as_deref(), &self.own_dir, appid, &pictures)?;
        std::fs::read(thumb.path).ok()
    }
}

/// Version and failure record of each thumbnail; the front end reloads an image when its version changes.
#[derive(Default)]
pub(super) struct Thumbs {
    /// How many times it was downloaded; one never downloaded is not in here (version 0).
    versions: HashMap<u32, u32>,
    /// How often the language changed: each time, all covers can be others.
    languages: u32,
    /// Appids whose download the worker reported as failed: an image that cannot load shows "no data" instead of "…".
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

    /// The worker downloaded a thumbnail: after a forced refresh the file name stays, so only a new version reloads it.
    pub(super) fn ready(&mut self, appid: u32) {
        self.failed.remove(&appid);
        *self.versions.entry(appid).or_default() += 1;
    }

    /// The worker failed to download a thumbnail; an old image already shown is not affected.
    pub(super) fn failed(&mut self, appid: u32) {
        self.failed.insert(appid);
    }

    /// Forced refresh: forget the failures and wait for the download again.
    pub(super) fn retry(&mut self, appid: u32) {
        self.failed.remove(&appid);
    }
}

impl App {
    /// No picture is expected for this game for now: the download failed, or there is no worker. After a server error one
    /// can still come.
    pub(super) fn no_thumb_coming(&self, appid: u32) -> bool {
        !self.worker_runs() || self.thumbs.is_failed(appid)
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
        assert_eq!(
            (th.version(7), th.is_failed(7)),
            (0, false),
            "waits for the download again"
        );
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
        assert_eq!(dirs.read(7), None, "the file is gone");
    }
}
