//! Self-managed external tools for the yt-dlp fallback resolver.
//!
//! Everything lives in `%LOCALAPPDATA%\ytmusic\tools`; nothing is installed system-wide.
//! - `yt-dlp.exe` from the official GitHub release, verified against the release's `SHA2-256SUMS`.
//! - `deno.exe` (yt-dlp's default JS runtime for YouTube's challenges, EJS), from the official
//!   denoland/deno release zip, verified against the release's `.sha256sum` files (zip and exe).
//!
//! Update policy: check the latest release tag at most once a day, or immediately when asked
//! (e.g. after yt-dlp failed). Download only when the tag changed. Network failures during an
//! update check keep the installed copy.
//!
//! The tools are spawned only when needed, hidden (no console window), killed on drop.

mod checksum;
mod github;
#[cfg(windows)]
mod job;
mod manager;

pub use checksum::{parse_powershell_hash, parse_sha256sums, sha256_file};
#[cfg(windows)]
pub use job::Job;
pub use manager::{Tool, ToolError, Tools};

/// A `tokio::process::Command` that shows no console window, gets no stdin,
/// and is killed if the handle is dropped (so nothing outlives a cancelled resolve).
pub fn hidden_command(exe: &std::path::Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(exe);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c.stdin(std::process::Stdio::null()).kill_on_drop(true);
    c
}
