//! Account checks: signed in? Premium?

use super::CookieJar;

pub const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountInfo {
    pub signed_in: bool,
    pub premium: bool,
}

/// Loads www.youtube.com with the jar's cookies. Premium detection follows yt-dlp:
/// the topbar logo is `YOUTUBE_PREMIUM_LOGO` for Premium subscribers.
pub async fn check_account(http: &reqwest::Client, jar: &CookieJar) -> Result<AccountInfo, reqwest::Error> {
    let page = http
        .get("https://www.youtube.com/")
        .header("User-Agent", BROWSER_UA)
        .header("Cookie", jar.header_for("www.youtube.com"))
        .send()
        .await?
        .text()
        .await?;
    Ok(parse_account_page(&page))
}

pub fn parse_account_page(page: &str) -> AccountInfo {
    let signed_in = page.contains("\"LOGGED_IN\":true");
    AccountInfo { signed_in, premium: signed_in && page.contains("YOUTUBE_PREMIUM_LOGO") }
}

/// The account's display name (account_menu, WEB_REMIX). Only shown in the UI; never logged
/// or written to disk.
pub async fn account_name(http: &reqwest::Client, jar: &CookieJar) -> Option<String> {
    use serde_json::{Value, json};
    let sapisid = jar.sapisid()?;
    let cookie = jar.header_for("music.youtube.com");
    let page = http.get("https://music.youtube.com/").header("User-Agent", BROWSER_UA).header("Cookie", &cookie).send().await.ok()?.text().await.ok()?;
    let cver = page
        .split_once("\"INNERTUBE_CLIENT_VERSION\":\"")
        .and_then(|(_, r)| r.split_once('"'))
        .map(|(v, _)| v.to_string())
        .unwrap_or_else(|| "1.20261130.07.00".into());
    let origin = "https://music.youtube.com";
    let v: Value = http
        .post("https://music.youtube.com/youtubei/v1/account/account_menu?prettyPrint=false")
        .header("User-Agent", BROWSER_UA)
        .header("Cookie", &cookie)
        .header("Origin", origin)
        .header("X-Origin", origin)
        .header("X-Goog-AuthUser", "0")
        .header("Authorization", format!("SAPISIDHASH {}", sapisidhash(&sapisid, origin)))
        .json(&json!({ "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": cver, "hl": "en" } } }))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    find_text(&v, "accountName")
}

pub fn sapisidhash(sapisid: &str, origin: &str) -> String {
    use sha1::{Digest, Sha1};
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut h = Sha1::new();
    h.update(format!("{ts} {sapisid} {origin}"));
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("{ts}_{hex}")
}

/// First string found under any key named `key`, depth-first.
fn find_text(v: &serde_json::Value, key: &str) -> Option<String> {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            if let Some(x) = m.get(key) {
                if let Some(s) = x.as_str() {
                    return Some(s.to_string());
                }
                if let Some(s) = x.pointer("/runs/0/text").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
                if let Some(s) = x.get("simpleText").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
            }
            m.values().find_map(|c| find_text(c, key))
        }
        Value::Array(a) => a.iter().find_map(|c| find_text(c, key)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_flags() {
        assert_eq!(parse_account_page(r#"x "LOGGED_IN":true y "iconType":"YOUTUBE_PREMIUM_LOGO""#), AccountInfo { signed_in: true, premium: true });
        assert_eq!(parse_account_page(r#""LOGGED_IN":true "iconType":"YOUTUBE_LOGO""#), AccountInfo { signed_in: true, premium: false });
        assert_eq!(parse_account_page(r#""LOGGED_IN":false"#), AccountInfo { signed_in: false, premium: false });
    }
}
