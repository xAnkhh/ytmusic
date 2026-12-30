//! Disk cache of loaded pages (playlists, albums, library lists...), so a page opens
//! instantly from the last copy while a fresh one loads in the background.
//! Lives in `%LOCALAPPDATA%\ytmusic\cache\pages`; cleared on sign-out (it holds library data).

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::PathBuf;

/// Total size kept on disk; oldest files go first.
const CAP_BYTES: u64 = 16 * 1024 * 1024;
/// Bump when the stored shape changes, so old files are ignored instead of misread.
const VERSION: u32 = 1;

fn dir() -> PathBuf {
    crate::paths::local_dir().join("cache").join("pages")
}

fn path(key: &str) -> PathBuf {
    dir().join(format!("{:016x}.json", super::fnv(&format!("v{VERSION}:{key}"))))
}

pub fn age(key: &str) -> Option<std::time::Duration> {
    path(key).metadata().ok()?.modified().ok()?.elapsed().ok()
}

pub fn read<T: DeserializeOwned>(key: &str) -> Option<T> {
    let bytes = std::fs::read(path(key)).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::debug!(key, "page cache unreadable, ignored: {e}");
            None
        }
    }
}

pub fn write<T: Serialize>(key: &str, value: &T) {
    if let Ok(json) = serde_json::to_vec(value) {
        write_raw(key, &json);
    }
}

/// Store already-serialized JSON (serialized on the async side, written on a blocking thread).
pub fn write_raw(key: &str, json: &[u8]) {
    let d = dir();
    if std::fs::create_dir_all(&d).is_err() {
        return;
    }
    // Write to a temp file then rename, so a crash never leaves a half-written page.
    let p = path(key);
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &p).is_ok() {
        super::prune_disk(&d, CAP_BYTES);
    }
}

pub fn clear() {
    let _ = std::fs::remove_dir_all(dir());
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_are_stable_and_distinct() {
        assert_eq!(super::path("Liked"), super::path("Liked"));
        assert_ne!(super::path("Liked"), super::path("Playlist(\"PLx\")"));
    }
}
