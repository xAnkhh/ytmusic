//! The `StreamResolver` trait.
//!
//! A resolver offers one or more *clients* (e.g. innertube's YTMUSIC / VISIONOS). The chain
//! treats each `(resolver, client)` pair as a unit with its own health record, so a resolver
//! does not loop over its clients itself.

use super::format::AudioFormat;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct ResolvedStream {
    pub video_id: String,
    pub format: AudioFormat,
    pub url: String,
    /// Extra headers the media request must carry (e.g. yt-dlp's `http_headers`).
    pub headers: Vec<(String, String)>,
    pub resolver: &'static str,
    pub client: String,
    pub resolved_at: SystemTime,
    /// From the URL's `expire=` parameter, if present.
    pub expires_at: Option<SystemTime>,
    /// Set by the chain when this is below what the account is entitled to.
    pub degraded: bool,
}

impl ResolvedStream {
    pub fn unit(&self) -> String {
        format!("{}/{}", self.resolver, self.client)
    }
}

/// Read `expire=<unix seconds>` from a googlevideo URL.
pub fn url_expiry(url: &str) -> Option<SystemTime> {
    let q = url.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "expire").then(|| v.parse::<u64>().ok()).flatten()
    })
    .map(|s| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s))
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ResolveError {
    /// The player response said the video can't be played with this client
    /// (status + reason as YouTube gave them).
    #[error("not playable: {0}")]
    Unplayable(String),
    /// The media server refused the URL (e.g. 403 past 1 MiB = missing PO token).
    #[error("media URL refused: HTTP {status} {detail}")]
    Forbidden { status: u16, detail: String },
    #[error("no usable audio formats: {0}")]
    NoFormats(String),
    #[error("decipher failed: {0}")]
    Decipher(String),
    #[error("network: {0}")]
    Network(String),
    #[error("tool: {0}")]
    Tool(String),
    #[error("{0}")]
    Other(String),
}

#[async_trait::async_trait]
pub trait StreamResolver: Send + Sync {
    /// Stable short name used in logs, health keys and the disable list.
    fn name(&self) -> &'static str;
    /// Client variants this resolver can try, in priority order.
    fn clients(&self) -> Vec<String>;
    /// Resolve `video_id` with one client. Must not do the URL verification itself
    /// (the chain does that uniformly).
    async fn resolve(&self, video_id: &str, client: &str) -> Result<ResolvedStream, ResolveError>;
    /// Called by the chain when a stream from this resolver failed verification, so the
    /// resolver can drop cached state (sessions, player JS) before the next try.
    async fn invalidate(&self) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn expiry_from_url() {
        let t = super::url_expiry("https://rr1---sn.googlevideo.com/videoplayback?expire=1765100000&ei=x&itag=251").unwrap();
        assert_eq!(t.duration_since(std::time::SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_765_100_000);
        assert!(super::url_expiry("https://x/y?a=1").is_none());
    }
}
