//! What the app asks of the operating system itself, one module per system with the same functions:
//! where Steam and the app's own data are, the user's language and region, opening an address or a
//! folder, the format of a desktop shortcut, and what is safe to do with a database that another
//! program may have open. The rest of the app calls them here and does not know the system; what
//! they mean (which language a tag is, what an error is called) stays with the caller.
//!
//! On Linux only the library and bnh are built and tested so far; there is no app for it yet.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("Buy and Hold runs only on Windows so far; its library also builds on Linux");
