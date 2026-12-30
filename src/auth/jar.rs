//! Cookie jar: the signed-in YouTube / Google cookies, encrypted at rest with DPAPI.
//!
//! Rules: cookie values are never logged or printed; they only leave the process in
//! request headers to YouTube/Google, or in a short-lived file for yt-dlp (see `tools`).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "root_path")]
    pub path: String,
    /// Unix seconds; <= 0 means session cookie.
    #[serde(default)]
    pub expires: f64,
    #[serde(default)]
    pub secure: bool,
    #[serde(default, rename = "httpOnly")]
    pub http_only: bool,
}

fn root_path() -> String {
    "/".into()
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({}@{})", self.name, self.domain)
    }
}

/// Does a cookie for `domain` apply to requests to `host`?
/// (".youtube.com" and "youtube.com" both match "music.youtube.com".)
pub fn domain_matches(domain: &str, host: &str) -> bool {
    let d = domain.trim_start_matches('.');
    host == d || host.ends_with(&format!(".{d}"))
}

pub(crate) fn is_ours(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "youtube.com" || d.ends_with(".youtube.com") || d == "google.com" || d.ends_with(".google.com")
}

pub struct CookieJar {
    path: PathBuf,
    cookies: RwLock<Vec<Cookie>>,
}

#[derive(Debug, thiserror::Error)]
pub enum JarError {
    #[error("cookie jar I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("cookie jar is corrupt: {0}")]
    Corrupt(String),
}

impl CookieJar {
    pub fn default_path() -> PathBuf {
        crate::paths::auth_dir().join("cookies.dpapi")
    }

    /// Load the jar if one exists (None = not signed in).
    pub fn load_default() -> Result<Option<Self>, JarError> {
        let p = Self::default_path();
        if !p.exists() {
            return Ok(None);
        }
        Self::load(&p).map(Some)
    }

    pub fn load(path: &Path) -> Result<Self, JarError> {
        let enc = std::fs::read(path)?;
        let json = decrypt(&enc)?;
        let cookies: Vec<Cookie> = serde_json::from_slice(&json).map_err(|e| JarError::Corrupt(e.to_string()))?;
        Ok(Self { path: path.to_path_buf(), cookies: RwLock::new(cookies) })
    }

    pub fn from_cookies(path: PathBuf, cookies: Vec<Cookie>) -> Self {
        Self { path, cookies: RwLock::new(cookies) }
    }

    pub fn save(&self) -> Result<(), JarError> {
        let json = serde_json::to_vec(&*self.cookies.read().unwrap()).expect("serialize cookies");
        let enc = encrypt(&json)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Write-then-rename so a crash never leaves a half-written jar.
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, enc)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Copy of all cookies (for comparing before/after a refresh).
    pub fn snapshot(&self) -> Vec<Cookie> {
        self.cookies.read().unwrap().clone()
    }

    /// An empty jar at the default path (guest; filled by sign-in).
    pub fn empty_default() -> Self {
        Self::from_cookies(Self::default_path(), Vec::new())
    }

    /// Has the cookies a signed-in session needs (a SAPISID for youtube.com).
    pub fn signed_in(&self) -> bool {
        self.sapisid().is_some()
    }

    /// Replace everything (fresh capture after sign-in). Only our domains are kept.
    pub fn replace(&self, cookies: Vec<Cookie>) {
        *self.cookies.write().unwrap() = cookies.into_iter().filter(|c| is_ours(&c.domain)).collect();
    }

    /// Sign out: forget all cookies and delete the encrypted file.
    pub fn clear_and_delete(&self) -> std::io::Result<()> {
        self.cookies.write().unwrap().clear();
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// When the jar file was last written (for "refresh if older than a few days").
    pub fn saved_at(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()
    }

    pub fn len(&self) -> usize {
        self.cookies.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `Cookie:` header value for a request to `host`.
    pub fn header_for(&self, host: &str) -> String {
        self.cookies
            .read()
            .unwrap()
            .iter()
            .filter(|c| domain_matches(&c.domain, host))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The SAPISID used for `SAPISIDHASH` authorization (youtube.com scope).
    pub fn sapisid(&self) -> Option<String> {
        let c = self.cookies.read().unwrap();
        ["SAPISID", "__Secure-3PAPISID"].iter().find_map(|n| {
            c.iter().find(|k| k.name == *n && domain_matches(&k.domain, "youtube.com")).map(|k| k.value.clone())
        })
    }

    /// Changes whenever any cookie value changes (cheap way to know a session must be rebuilt).
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for c in self.cookies.read().unwrap().iter() {
            c.name.hash(&mut h);
            c.domain.hash(&mut h);
            c.value.hash(&mut h);
        }
        h.finish()
    }

    /// Netscape cookies.txt for yt-dlp (youtube.com / google.com cookies only).
    pub fn to_netscape(&self) -> String {
        let mut out = String::from("# Netscape HTTP Cookie File\n");
        for c in self.cookies.read().unwrap().iter().filter(|c| is_ours(&c.domain)) {
            let domain = if c.http_only { format!("#HttpOnly_{}", c.domain) } else { c.domain.clone() };
            let sub = if c.domain.starts_with('.') { "TRUE" } else { "FALSE" };
            let secure = if c.secure { "TRUE" } else { "FALSE" };
            let expires = if c.expires > 0.0 { c.expires as i64 } else { 0 };
            out.push_str(&format!("{domain}\t{sub}\t{}\t{secure}\t{expires}\t{}\t{}\n", c.path, c.name, c.value));
        }
        out
    }

    /// Parse Netscape cookies.txt (e.g. what yt-dlp writes back after a run).
    pub fn parse_netscape(text: &str) -> Vec<Cookie> {
        text.lines()
            .filter_map(|line| {
                let (line, http_only) = match line.strip_prefix("#HttpOnly_") {
                    Some(rest) => (rest, true),
                    None if line.starts_with('#') || line.trim().is_empty() => return None,
                    None => (line, false),
                };
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() < 7 {
                    return None;
                }
                Some(Cookie {
                    domain: f[0].to_string(),
                    path: f[2].to_string(),
                    secure: f[3].eq_ignore_ascii_case("TRUE"),
                    expires: f[4].parse::<f64>().unwrap_or(0.0),
                    name: f[5].to_string(),
                    value: f[6].to_string(),
                    http_only,
                })
            })
            .collect()
    }

    /// Merge updated cookies (rotated values) for our domains. Returns names that changed.
    /// Cookies are only updated or added, never dropped, so a partial update can't log us out.
    pub fn merge(&self, updates: &[Cookie]) -> Vec<String> {
        let mut changed = Vec::new();
        let mut jar = self.cookies.write().unwrap();
        for u in updates.iter().filter(|u| is_ours(&u.domain) && !u.value.is_empty()) {
            match jar.iter_mut().find(|c| c.name == u.name && c.domain == u.domain && c.path == u.path) {
                Some(c) if c.value != u.value => {
                    c.value = u.value.clone();
                    c.expires = u.expires;
                    changed.push(u.name.clone());
                }
                Some(_) => {}
                None => {
                    jar.push(u.clone());
                    changed.push(u.name.clone());
                }
            }
        }
        changed
    }
}

#[cfg(windows)]
fn encrypt(d: &[u8]) -> std::io::Result<Vec<u8>> {
    super::dpapi::protect(d)
}
#[cfg(windows)]
fn decrypt(d: &[u8]) -> std::io::Result<Vec<u8>> {
    super::dpapi::unprotect(d)
}
/// Encrypts/decrypts the jar at rest on platforms without DPAPI (Android: a Keystore key held
/// by the app). Set once at startup with [`set_cipher`].
#[cfg(not(windows))]
pub trait Cipher: Send + Sync {
    fn encrypt(&self, data: &[u8]) -> std::io::Result<Vec<u8>>;
    fn decrypt(&self, data: &[u8]) -> std::io::Result<Vec<u8>>;
}

#[cfg(not(windows))]
static CIPHER: std::sync::OnceLock<Box<dyn Cipher>> = std::sync::OnceLock::new();

#[cfg(not(windows))]
pub fn set_cipher(c: Box<dyn Cipher>) {
    let _ = CIPHER.set(c);
}

#[cfg(not(windows))]
fn encrypt(d: &[u8]) -> std::io::Result<Vec<u8>> {
    match CIPHER.get() {
        Some(c) => c.encrypt(d),
        None => Err(std::io::Error::other("no cookie cipher set on this platform")),
    }
}
#[cfg(not(windows))]
fn decrypt(d: &[u8]) -> std::io::Result<Vec<u8>> {
    match CIPHER.get() {
        Some(c) => c.decrypt(d),
        None => Err(std::io::Error::other("no cookie cipher set on this platform")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ck(name: &str, value: &str, domain: &str, http_only: bool) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires: 1_900_000_000.0,
            secure: true,
            http_only,
        }
    }

    #[test]
    fn header_filters_by_host() {
        let jar = CookieJar::from_cookies(
            "x".into(),
            vec![ck("A", "1", ".youtube.com", false), ck("B", "2", ".google.com", false), ck("C", "3", "music.youtube.com", false)],
        );
        assert_eq!(jar.header_for("music.youtube.com"), "A=1; C=3");
        assert_eq!(jar.header_for("www.youtube.com"), "A=1");
        assert_eq!(jar.header_for("accounts.google.com"), "B=2");
    }

    #[test]
    fn netscape_roundtrip() {
        let jar = CookieJar::from_cookies(
            "x".into(),
            vec![ck("SID", "abc", ".youtube.com", true), ck("PREF", "f=1", ".youtube.com", false), ck("X", "y", ".example.com", false)],
        );
        let text = jar.to_netscape();
        assert!(text.starts_with("# Netscape HTTP Cookie File\n"));
        assert!(!text.contains("example.com"), "foreign cookies must not be exported");
        let back = CookieJar::parse_netscape(&text);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], ck("SID", "abc", ".youtube.com", true));
        assert_eq!(back[1], ck("PREF", "f=1", ".youtube.com", false));
    }

    #[test]
    fn merge_updates_and_adds_never_drops() {
        let jar = CookieJar::from_cookies("x".into(), vec![ck("SID", "old", ".youtube.com", true), ck("KEEP", "k", ".youtube.com", false)]);
        let changed = jar.merge(&[
            ck("SID", "new", ".youtube.com", true),
            ck("NEW", "n", ".youtube.com", false),
            ck("EVIL", "e", ".example.com", false),
        ]);
        assert_eq!(changed, vec!["SID".to_string(), "NEW".to_string()]);
        assert_eq!(jar.header_for("www.youtube.com"), "SID=new; KEEP=k; NEW=n");
    }

    #[test]
    fn sapisid_prefers_plain() {
        let jar = CookieJar::from_cookies("x".into(), vec![ck("__Secure-3PAPISID", "b", ".youtube.com", false), ck("SAPISID", "a", ".youtube.com", false)]);
        assert_eq!(jar.sapisid().as_deref(), Some("a"));
    }

    #[test]
    fn debug_never_shows_value() {
        let s = format!("{:?}", ck("SID", "secretvalue", ".youtube.com", true));
        assert!(!s.contains("secretvalue"));
    }
}
