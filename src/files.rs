//! Writing a whole file: whatever goes wrong, a power cut included, no half-written file has its
//! name.
//!
//! The content goes to a temporary file in the same folder, which is renamed only once the content
//! is on the disk: a file system may write a rename before the content of the file it renames, and
//! a power cut in between leaves an empty or damaged file. Waiting for the disk takes some
//! milliseconds, so this is for files that are written seldom.

use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::Path;

use crate::system::sync_folder;
use crate::userdb::with_suffix;

/// Writes target, over the file that is there: after an error or a power cut it has the old
/// content or the new one, whole.
pub(crate) fn replace(target: &Path, content: &[u8]) -> Result<()> {
    let tmp = with_suffix(target, ".tmp");
    // Always the same name, so a file that a crash left behind is written over.
    let file = File::create(&tmp)?;
    finish(file, &tmp, target, true, |f| f.write_all(content))
}

/// Creates the new file target, with what fill writes. Returns AlreadyExists without overwriting
/// when target exists.
pub(crate) fn create(target: &Path, fill: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let tmp = with_suffix(target, &format!(".{}.tmp", std::process::id()));
    // create_new: never touch someone else's file of the same name; when creating fails there is
    // no temporary file to delete.
    let file = File::create_new(&tmp)?;
    finish(file, &tmp, target, false, fill)
}

/// Whether something is already at the path (a link to a missing target too).
pub(crate) fn is_taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Fills the temporary file and renames it to target; deletes it on failure.
fn finish(
    mut file: File,
    tmp: &Path,
    target: &Path,
    overwrite: bool,
    fill: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let written = fill(&mut file).and_then(|()| file.sync_all());
    // On Windows a file must be closed before it can be renamed or deleted.
    drop(file);
    let result = written.and_then(|()| {
        // rename overwrites an existing file, so look again before renaming.
        if !overwrite && is_taken(target) {
            return Err(Error::from(ErrorKind::AlreadyExists));
        }
        std::fs::rename(tmp, target)
    });
    match result {
        Ok(()) => sync_folder(target.parent().unwrap_or(target)),
        Err(_) => {
            let _ = std::fs::remove_file(tmp);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Temporary folder for tests; removed when it leaves scope (also on panic).
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("scs-files-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replacing_writes_over_the_old_file_and_what_a_crash_left() {
        let dir = TempDir::new("replace");
        let file = dir.0.join("a.json");
        replace(&file, b"first").unwrap();
        std::fs::write(dir.0.join("a.json.tmp"), "a longer rest of a crash").unwrap();
        replace(&file, b"second").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        assert_eq!(dir.names(), ["a.json"]);
    }

    #[test]
    fn a_failed_replacement_leaves_what_was_there() {
        let dir = TempDir::new("failed");
        // No system renames a file over a folder that is not empty.
        let taken = dir.0.join("a.json");
        std::fs::create_dir_all(taken.join("inside")).unwrap();
        assert!(replace(&taken, b"new").is_err());
        assert!(taken.join("inside").exists());
        assert_eq!(dir.names(), ["a.json"], "no temporary file is left");
    }

    #[test]
    fn failed_write_leaves_no_file() {
        let dir = TempDir::new("partial");
        let file = dir.0.join("notes.json");
        let r = create(&file, |f| {
            f.write_all(b"{\"notes\":")?;
            Err(Error::other("disk full"))
        });
        assert_eq!(r.unwrap_err().to_string(), "disk full");
        assert!(dir.names().is_empty(), "{:?}", dir.names());
    }

    #[test]
    fn file_created_while_writing_is_kept() {
        let dir = TempDir::new("race");
        let file = dir.0.join("notes.json");
        let r = create(&file, |f| {
            std::fs::write(&file, "someone else's")?;
            f.write_all(b"new")
        });
        assert_eq!(r.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "someone else's");
        assert_eq!(dir.names(), ["notes.json"]);
    }
}
