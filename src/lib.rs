//! ytmusic — library crate. The binaries (`ytmusic` UI, `ytm-dev` console tool) sit on top.
//!
//! Module map (see ARCHITECTURE.md):
//! - `paths`  : where things live on disk (%APPDATA% / %LOCALAPPDATA%)
//! - `auth`   : cookie jar (DPAPI at rest), account info (Premium)
//! - `tools`  : self-managed yt-dlp.exe + Deno (download, checksum, update, hidden spawn)
//! - `update` : signed updates from this project's GitHub releases
//! - `stream` : StreamResolver chain, health tracking, quality guard, itag selection

pub mod api;
#[cfg(not(target_os = "android"))]
pub mod app;
pub mod auth;
pub mod cache;
pub mod logging;
#[cfg(not(target_os = "android"))]
pub mod media_keys;
pub mod paths;
pub mod player;
pub mod stream;
pub mod tools;
#[cfg(windows)]
pub mod update;
