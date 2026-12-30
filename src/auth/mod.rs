//! Authentication: default-browser sign-in with a dedicated profile, headless cookie capture
//! and refresh, the cookie jar (encrypted at rest with DPAPI), and account checks.

pub mod account;
pub mod browser;
#[cfg(windows)]
pub mod dpapi;
pub mod jar;
pub mod refresh;
pub mod signin;

pub use account::{AccountInfo, check_account};
pub use jar::{Cookie, CookieJar};
pub use refresh::Refresher;
