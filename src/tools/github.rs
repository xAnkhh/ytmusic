//! Minimal GitHub release lookups (no token; well under the 60/h unauthenticated limit
//! because we check at most daily, or after a failure).

use super::ToolError;

/// Tag of the latest release, read from the redirect of `/releases/latest`
/// (avoids the REST API's rate limit entirely).
pub async fn latest_tag(http: &reqwest::Client, repo: &str) -> Result<String, ToolError> {
    let url = format!("https://github.com/{repo}/releases/latest");
    let resp = http.get(&url).send().await.map_err(|e| ToolError::Network(format!("{url}: {e}")))?;
    // reqwest follows redirects; the final URL is .../releases/tag/<tag>
    let final_url = resp.url().clone();
    final_url
        .path_segments()
        .and_then(|mut s| {
            let segs: Vec<_> = s.by_ref().collect();
            segs.iter().position(|p| *p == "tag").and_then(|i| segs.get(i + 1)).map(|t| t.to_string())
        })
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ToolError::Network(format!("could not read latest tag from {final_url}")))
}

pub fn asset_url(repo: &str, tag: &str, asset: &str) -> String {
    format!("https://github.com/{repo}/releases/download/{tag}/{asset}")
}

pub async fn get_text(http: &reqwest::Client, url: &str) -> Result<String, ToolError> {
    let r = http.get(url).send().await.map_err(|e| ToolError::Network(format!("{url}: {e}")))?;
    if !r.status().is_success() {
        return Err(ToolError::Network(format!("{url}: HTTP {}", r.status())));
    }
    r.text().await.map_err(|e| ToolError::Network(format!("{url}: {e}")))
}

/// Stream `url` into `dest`, returning the SHA-256 (hex) of what was written.
pub async fn download_to(http: &reqwest::Client, url: &str, dest: &std::path::Path) -> Result<String, ToolError> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    let mut r = http.get(url).send().await.map_err(|e| ToolError::Network(format!("{url}: {e}")))?;
    if !r.status().is_success() {
        return Err(ToolError::Network(format!("{url}: HTTP {}", r.status())));
    }
    let mut f = tokio::fs::File::create(dest).await.map_err(|e| ToolError::Io(format!("{}: {e}", dest.display())))?;
    let mut h = Sha256::new();
    while let Some(chunk) = r.chunk().await.map_err(|e| ToolError::Network(format!("{url}: {e}")))? {
        h.update(&chunk);
        f.write_all(&chunk).await.map_err(|e| ToolError::Io(e.to_string()))?;
    }
    f.flush().await.map_err(|e| ToolError::Io(e.to_string()))?;
    Ok(super::checksum::to_hex(&h.finalize()))
}
