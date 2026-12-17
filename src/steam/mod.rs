//! 唯讀存取 Steam 本機資料。

pub mod achievements;
pub mod appinfo;
pub mod collections;
pub mod installed;
pub mod loader;
pub mod localconfig;
pub mod paths;

pub use paths::{ParseProblem, SteamError};
