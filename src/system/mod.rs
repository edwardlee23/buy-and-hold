//! What the app asks of the operating system itself, one module per system with the same functions:
//! where Steam and the app's own data are, the user's language and region, opening an address or a
//! folder, the format of a desktop shortcut, and what is safe to do with a database that another
//! program may have open. The rest of the app calls them here and does not know the system; what
//! they mean (which language a tag is, what an error is called) stays with the caller.

/// For tests of a lock that another handle has just let go: tries for two seconds at most. On Linux
/// and macOS a program that another test starts at that moment has the handle too, until it runs.
#[cfg(test)]
pub(crate) fn retry_for_test<T, E>(mut attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    for _ in 0..100 {
        if let Ok(done) = attempt() {
            return Ok(done);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    attempt()
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
compile_error!(
    "Buy and Hold is for Windows; it also builds on Linux, and on macOS as an experiment"
);
