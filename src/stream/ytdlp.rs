//! Fallback resolver: the self-managed yt-dlp.exe, used ONLY to resolve a stream URL
//! (never for downloading or playback).
//!
//! - Runs hidden, with `--ignore-config` and its cache inside our tools dir.
//! - JS runtime: our own deno.exe (`--js-runtimes deno:<path>`); the official yt-dlp.exe
//!   bundles the EJS challenge scripts.
//! - Cookies: written to a short-lived Netscape file in `%LOCALAPPDATA%\ytmusic\tmp`, never on the
//!   command line. yt-dlp writes rotated cookies back into that file; we merge them into the jar,
//!   then delete the file.
//! - Uses a music.youtube.com URL so yt-dlp adds its `web_music` client when cookies are present.

use super::format::{AudioFormat, Codec, pick_best};
use super::resolver::{ResolveError, ResolvedStream, StreamResolver, url_expiry};
use crate::auth::CookieJar;
use crate::tools::{Tool, Tools, hidden_command};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tracing::{info, warn};

const TIMEOUT: Duration = Duration::from_secs(90);

pub struct YtDlpResolver {
    tools: Arc<Tools>,
    jar: Option<Arc<CookieJar>>,
}

impl YtDlpResolver {
    pub fn new(tools: Arc<Tools>, jar: Option<Arc<CookieJar>>) -> Self {
        Self { tools, jar }
    }
}

/// Deletes the temporary cookie file however we leave the function.
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn temp_cookie_path() -> PathBuf {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    crate::paths::tmp_dir().join(format!("ck-{}-{nanos:x}.txt", std::process::id()))
}

#[derive(Deserialize)]
struct YtdlpInfo {
    #[serde(default)]
    formats: Vec<YtdlpFormat>,
    #[serde(default)]
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct YtdlpFormat {
    format_id: String,
    url: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    acodec: Option<String>,
    #[serde(default)]
    vcodec: Option<String>,
    #[serde(default)]
    abr: Option<f64>,
    #[serde(default)]
    tbr: Option<f64>,
    #[serde(default)]
    asr: Option<u32>,
    #[serde(default)]
    audio_channels: Option<u32>,
    #[serde(default)]
    filesize: Option<u64>,
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    http_headers: std::collections::BTreeMap<String, String>,
}

/// Turn yt-dlp's `-J` output into our formats (+ URL and headers). Only plain HTTPS
/// audio-only formats; format ids look like `251`, `251-drc`, `140-1`.
pub(crate) fn parse_formats(json: &str) -> Result<Vec<(AudioFormat, String, Vec<(String, String)>)>, ResolveError> {
    let info: YtdlpInfo = serde_json::from_str(json).map_err(|e| ResolveError::Other(format!("yt-dlp JSON: {e}")))?;
    let duration = info.duration;
    Ok(info
        .formats
        .into_iter()
        .filter_map(|f| {
            let url = f.url?;
            if f.protocol.as_deref().is_some_and(|p| p != "https") {
                return None;
            }
            if f.vcodec.as_deref().is_some_and(|v| v != "none") {
                return None;
            }
            let acodec = f.acodec.as_deref().filter(|a| *a != "none")?;
            let itag: u32 = f.format_id.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
            let drc = f.format_id.contains("drc");
            let codec = Codec::from_acodec(acodec);
            let mime = format!("audio/{}; codecs=\"{acodec}\"", if f.ext.as_deref() == Some("m4a") { "mp4" } else { f.ext.as_deref().unwrap_or("?") });
            let kbps = f.abr.or(f.tbr).unwrap_or(0.0);
            Some((
                AudioFormat {
                    itag,
                    codec,
                    mime,
                    bitrate_bps: (kbps * 1000.0) as u64,
                    sample_rate: f.asr,
                    channels: f.audio_channels,
                    content_length: f.filesize,
                    drc,
                    duration_secs: duration,
                },
                url,
                f.http_headers.into_iter().collect(),
            ))
        })
        .collect())
}

impl YtDlpResolver {
    async fn run_once(&self, video_id: &str, force_update: bool) -> Result<ResolvedStream, ResolveError> {
        let ytdlp = self.tools.ensure(Tool::YtDlp, force_update).await.map_err(|e| ResolveError::Tool(format!("yt-dlp: {e}")))?;
        let deno = self.tools.ensure(Tool::Deno, force_update).await.map_err(|e| ResolveError::Tool(format!("deno: {e}")))?;

        let mut cmd = hidden_command(&ytdlp);
        cmd.args(["--ignore-config", "--no-warnings", "--no-progress", "--no-playlist", "-J"])
            .arg("--cache-dir")
            .arg(self.tools.ytdlp_cache_dir())
            .arg("--js-runtimes")
            .arg(format!("deno:{}", deno.display()));
        let cookie_file = match &self.jar {
            Some(jar) => {
                let p = temp_cookie_path();
                std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| ResolveError::Tool(e.to_string()))?;
                std::fs::write(&p, jar.to_netscape()).map_err(|e| ResolveError::Tool(e.to_string()))?;
                cmd.arg("--cookies").arg(&p);
                Some(TempFile(p))
            }
            None => None,
        };
        // TODO(non-Premium): pass a botguard-minted GVS token: --extractor-args "youtube:po_token=web_music.gvs+<token>"
        cmd.arg("--").arg(format!("https://music.youtube.com/watch?v={video_id}"));
        // yt-dlp unpacks ~29 MB here and can't clean up when killed; `paths::clear_tmp` does.
        let tmp = crate::paths::tmp_dir();
        std::fs::create_dir_all(&tmp).map_err(|e| ResolveError::Tool(e.to_string()))?;
        cmd.env("TEMP", &tmp).env("TMP", &tmp);
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());

        let t = Instant::now();
        let child = cmd.spawn().map_err(|e| ResolveError::Tool(format!("spawn yt-dlp: {e}")))?;
        #[cfg(windows)]
        let _job = crate::tools::Job::assign(&child).map_err(|e| warn!("yt-dlp job: {e}")).ok();
        let out = match tokio::time::timeout(TIMEOUT, child.wait_with_output()).await {
            Ok(r) => r.map_err(|e| ResolveError::Tool(format!("yt-dlp: {e}")))?,
            Err(_) => return Err(ResolveError::Tool(format!("yt-dlp timed out after {}s (killed)", TIMEOUT.as_secs()))),
        };
        let elapsed = t.elapsed();

        // Rotated cookies written back by yt-dlp -> jar (even if the run failed).
        if let (Some(jar), Some(cf)) = (&self.jar, &cookie_file) {
            if let Ok(text) = std::fs::read_to_string(&cf.0) {
                let changed = jar.merge(&CookieJar::parse_netscape(&text));
                if !changed.is_empty() {
                    info!(count = changed.len(), "yt-dlp rotated cookies; saving jar");
                    if let Err(e) = jar.save() {
                        warn!("saving cookie jar: {e}");
                    }
                }
            }
        }
        drop(cookie_file);

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").to_string();
            return Err(classify_stderr(&last, out.status.code()));
        }
        let formats = parse_formats(&String::from_utf8_lossy(&out.stdout))?;
        let only: Vec<AudioFormat> = formats.iter().map(|f| f.0.clone()).collect();
        let best = pick_best(&only).ok_or_else(|| ResolveError::NoFormats(format!("yt-dlp listed {} usable audio formats, none non-DRC", formats.len())))?;
        let (fmt, url, headers) = formats.into_iter().find(|f| f.0.itag == best.itag && !f.0.drc).unwrap();
        info!(itag = fmt.itag, ms = elapsed.as_millis() as u64, "yt-dlp resolved");
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            expires_at: url_expiry(&url),
            format: fmt,
            url,
            headers,
            resolver: "yt-dlp",
            client: "auto".into(),
            resolved_at: SystemTime::now(),
            degraded: false,
        })
    }
}

fn classify_stderr(last: &str, code: Option<i32>) -> ResolveError {
    let l = last.to_ascii_lowercase();
    if l.contains("video unavailable") || l.contains("private video") || l.contains("not available") {
        ResolveError::Unplayable(last.to_string())
    } else if l.contains("http error 403") {
        ResolveError::Forbidden { status: 403, detail: last.to_string() }
    } else {
        ResolveError::Tool(format!("yt-dlp exit {code:?}: {last}"))
    }
}

#[async_trait::async_trait]
impl StreamResolver for YtDlpResolver {
    fn name(&self) -> &'static str {
        "yt-dlp"
    }

    fn clients(&self) -> Vec<String> {
        vec!["auto".into()]
    }

    async fn resolve(&self, video_id: &str, _client: &str) -> Result<ResolvedStream, ResolveError> {
        match self.run_once(video_id, false).await {
            Err(e @ ResolveError::Unplayable(_)) => Err(e),
            Err(e) => {
                // When yt-dlp fails, check for an update immediately, then retry once.
                warn!("yt-dlp failed ({e}); checking for a newer yt-dlp and retrying once");
                let before = self.tools.installed_version(Tool::YtDlp);
                let _ = self.tools.ensure(Tool::YtDlp, true).await;
                if self.tools.installed_version(Tool::YtDlp) != before {
                    self.run_once(video_id, false).await
                } else {
                    Err(e)
                }
            }
            ok => ok,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_audio_formats_only() {
        let json = r#"{"id":"x","formats":[
          {"format_id":"sb0","url":"https://i.ytimg.com/sb","protocol":"mhtml","acodec":"none","vcodec":"none"},
          {"format_id":"251-drc","url":"https://a/drc","protocol":"https","acodec":"opus","vcodec":"none","abr":130.1,"asr":48000,"audio_channels":2,"ext":"webm"},
          {"format_id":"774","url":"https://a/774?expire=1765100000","protocol":"https","acodec":"opus","vcodec":"none","abr":268.4,"asr":48000,"audio_channels":2,"filesize":12404398,"ext":"webm","http_headers":{"User-Agent":"UA"}},
          {"format_id":"141","url":"https://a/141","protocol":"https","acodec":"mp4a.40.2","vcodec":"none","abr":257.0,"asr":44100,"ext":"m4a"},
          {"format_id":"140","url":"https://a/140.m3u8","protocol":"m3u8_native","acodec":"mp4a.40.2","vcodec":"none","abr":129.0},
          {"format_id":"137","url":"https://a/v","protocol":"https","acodec":"none","vcodec":"avc1.640028"},
          {"format_id":"18","url":"https://a/m","protocol":"https","acodec":"mp4a.40.2","vcodec":"avc1.42001E"}
        ]}"#;
        let f = parse_formats(json).unwrap();
        let itags: Vec<(u32, bool)> = f.iter().map(|x| (x.0.itag, x.0.drc)).collect();
        assert_eq!(itags, vec![(251, true), (774, false), (141, false)]);
        let best = pick_best(&f.iter().map(|x| x.0.clone()).collect::<Vec<_>>()).unwrap().itag;
        assert_eq!(best, 774);
        let f774 = f.iter().find(|x| x.0.itag == 774).unwrap();
        assert_eq!(f774.0.content_length, Some(12404398));
        assert_eq!(f774.0.codec, Codec::Opus);
        assert_eq!(f774.0.bitrate_bps, 268_400);
        assert_eq!(f774.2, vec![("User-Agent".to_string(), "UA".to_string())]);
        assert_eq!(f.iter().find(|x| x.0.itag == 141).unwrap().0.mime, "audio/mp4; codecs=\"mp4a.40.2\"");
    }

    #[test]
    fn stderr_classes() {
        assert!(matches!(classify_stderr("ERROR: [youtube] x: Video unavailable", Some(1)), ResolveError::Unplayable(_)));
        assert!(matches!(classify_stderr("ERROR: unable to download video data: HTTP Error 403: Forbidden", Some(1)), ResolveError::Forbidden { .. }));
        assert!(matches!(classify_stderr("ERROR: something new", Some(1)), ResolveError::Tool(_)));
    }
}
