//! Buy and Hold: a read-only tool to sort, filter and annotate a Steam library.

pub mod app;
pub mod backup;
pub mod cache;
pub mod cli;
mod days;
/// Only in builds with the `demo` feature, never in the installer.
#[cfg(feature = "demo")]
pub mod demo;
pub mod env;
pub mod fetch;
mod files;
pub mod filter;
pub mod history;
pub mod i18n;
pub mod model;
pub mod my_tags;
pub mod notes;
pub mod queue;
pub mod region;
pub mod score;
pub mod secrets;
pub mod settings;
pub mod state;
pub mod steam;
mod system;
pub mod tag_names;
pub mod targets;
pub mod thumbs;
pub mod undo;
pub mod update;
pub mod userdb;
pub mod worker;
