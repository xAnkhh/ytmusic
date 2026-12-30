//! Stored cookie jar (DPAPI-encrypted JSON) shared by the spikes via #[path].
//! Never print cookie values.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub expires: f64,
    #[serde(default)]
    pub secure: bool,
    #[serde(default, rename = "httpOnly")]
    pub http_only: bool,
}

pub fn app_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA not set")).join("ytmusic")
}

pub fn jar_path() -> PathBuf {
    app_dir().join("auth").join("cookies.dpapi")
}

pub fn save(cookies: &[Cookie]) -> std::io::Result<PathBuf> {
    let json = serde_json::to_vec(cookies).expect("serialize");
    let enc = super::dpapi::protect(&json)?;
    let p = jar_path();
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, enc)?;
    Ok(p)
}

pub fn load(path: &std::path::Path) -> std::io::Result<Vec<Cookie>> {
    let enc = std::fs::read(path)?;
    let json = super::dpapi::unprotect(&enc)?;
    Ok(serde_json::from_slice(&json).expect("cookie jar json"))
}

/// Does cookie `domain` apply to `host`? (".youtube.com" matches "music.youtube.com".)
fn domain_matches(domain: &str, host: &str) -> bool {
    let d = domain.trim_start_matches('.');
    host == d || host.ends_with(&format!(".{d}"))
}

/// `Cookie:` header value for requests to `host`.
pub fn header_for(cookies: &[Cookie], host: &str) -> String {
    cookies
        .iter()
        .filter(|c| domain_matches(&c.domain, host))
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ")
}
