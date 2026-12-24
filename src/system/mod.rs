//! What the app asks of the operating system itself, one module per system with the same functions:
//! where Steam is, the user's language and region, opening an address or a folder, the format of a
//! desktop shortcut, and deleting a file only when no one uses it. The rest of the app calls them
//! here and does not know the system; what they mean (which language a tag is, what an error is
//! called) stays with the caller. Windows is the only system so far.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(not(windows))]
compile_error!("Buy and Hold runs only on Windows so far");
