//! On-disk locations. Nothing is ever written to the project folder at runtime.
//!
//! - Roaming config (small, user settings, health stats): `%APPDATA%\ytmusic`
//! - Local data (login profile, cookie jar, tools, caches, logs): `%LOCALAPPDATA%\ytmusic`
//!
//! On Android there is no home directory: the app passes its private folders to [`set_roots`]
//! before anything else runs.

use std::path::PathBuf;
use std::sync::OnceLock;

static ROOTS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

/// Use these folders instead of the per-user OS locations (config, local data). First call wins.
pub fn set_roots(config: PathBuf, local: PathBuf) {
    let _ = ROOTS.set((config, local));
}

fn base() -> directories::BaseDirs {
    directories::BaseDirs::new().expect("no home directory")
}

/// `%APPDATA%\ytmusic`
pub fn config_dir() -> PathBuf {
    match ROOTS.get() {
        Some((c, _)) => c.clone(),
        None => base().config_dir().join("ytmusic"),
    }
}

/// `%LOCALAPPDATA%\ytmusic`
pub fn local_dir() -> PathBuf {
    match ROOTS.get() {
        Some((_, l)) => l.clone(),
        None => base().data_local_dir().join("ytmusic"),
    }
}

/// `%LOCALAPPDATA%\ytmusic\tools` (yt-dlp.exe, deno.exe, yt-dlp cache)
pub fn tools_dir() -> PathBuf {
    local_dir().join("tools")
}

/// `%LOCALAPPDATA%\ytmusic\tmp` (short-lived files such as cookie files for yt-dlp)
pub fn tmp_dir() -> PathBuf {
    local_dir().join("tmp")
}

/// Empty [`tmp_dir`]. A run that was cut short leaves readable sign-in cookies there. Only call
/// it when no other copy of the app is running.
pub fn clear_tmp() {
    clear_dir(&tmp_dir());
}

fn clear_dir(dir: &std::path::Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let r = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        if let Err(e) = r {
            tracing::warn!(kind = ?e.kind(), "could not delete a temporary file");
        }
    }
}

#[test]
fn clear_dir_removes_files_and_folders() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("ck-1.txt"), "x").unwrap();
    std::fs::create_dir(d.path().join("ffcookies-1")).unwrap();
    std::fs::write(d.path().join("ffcookies-1").join("cookies.sqlite"), "x").unwrap();
    clear_dir(d.path());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    clear_dir(&d.path().join("missing"));
}

/// `%LOCALAPPDATA%\ytmusic\auth`
pub fn auth_dir() -> PathBuf {
    local_dir().join("auth")
}
