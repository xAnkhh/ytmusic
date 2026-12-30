//! Native resolver on innertube-rs (InnerTube player request + sig/n decipher in QuickJS).
//!
//! Two instances are used by the chain:
//! - `innertube` (signed in): client YTMUSIC with the account cookies. Premium accounts get
//!   774/141 here without a PO token. (Other clients reject cookies: spike 2026-12-07.)
//! - `innertube-guest` (never sends cookies): VISIONOS and friends; 251/140 only.

use super::format::{AudioFormat, Codec, pick_best};
use super::resolver::{ResolveError, ResolvedStream, StreamResolver, url_expiry};
use crate::auth::CookieJar;
use innertube_rs::endpoints::player::resolve_stream_url_full;
use innertube_rs::models::format::StreamingFormat;
use innertube_rs::models::video::GetVideoInfoOptions;
use innertube_rs::utils::decipher::PlayerDecipherer;
use innertube_rs::{Innertube, Player, SessionOptions};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tracing::{debug, info};

/// For one resolve, including a new session.
const TIMEOUT: Duration = Duration::from_secs(45);
/// Rebuild the session (and re-fetch player.js) at least this often.
const SESSION_MAX_AGE: Duration = Duration::from_secs(6 * 3600);

/// Drop the session after this long without a resolve. The session holds a QuickJS runtime
/// with YouTube's whole player.js evaluated in it (tens of MB); with prefetch there is about
/// one burst of resolves per track, so keeping it between tracks costs RAM for little gain.
/// `YTMUSIC_SESSION_IDLE_SECS` overrides it (testing).
const SESSION_IDLE_DEFAULT: Duration = Duration::from_secs(20);

fn session_idle() -> Duration {
    std::env::var("YTMUSIC_SESSION_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(SESSION_IDLE_DEFAULT)
}

pub const SIGNED_IN_CLIENTS: &[&str] = &["YTMUSIC"];
pub const GUEST_CLIENTS: &[&str] = &["VISIONOS", "ANDROID_VR", "IOS"];

/// The cheap, long-lived half: HTTP client + InnerTube context, and which player.js is current.
struct Warm {
    session: Arc<innertube_rs::Session>,
    player_id: String,
    cookie_fp: Option<u64>,
    created: Instant,
}

/// The expensive half: QuickJS with player.js evaluated. Dropped when idle.
struct Hot {
    player: Arc<Player>,
    last_used: Instant,
}

#[derive(Default)]
struct State {
    warm: Option<Warm>,
    hot: Option<Hot>,
}

type Slot = Arc<tokio::sync::Mutex<State>>;

pub struct InnertubeResolver {
    name: &'static str,
    jar: Option<Arc<CookieJar>>,
    clients: Vec<String>,
    state: Slot,
}

impl InnertubeResolver {
    /// Signed-in resolver (YTMUSIC + cookies).
    pub fn signed_in(jar: Arc<CookieJar>) -> Self {
        Self::new("innertube", Some(jar), SIGNED_IN_CLIENTS)
    }

    /// Guest resolver; never sends cookies.
    pub fn guest() -> Self {
        Self::new("innertube-guest", None, GUEST_CLIENTS)
    }

    pub fn new(name: &'static str, jar: Option<Arc<CookieJar>>, clients: &[&str]) -> Self {
        Self {
            name,
            jar,
            clients: clients.iter().map(|s| s.to_string()).collect(),
            state: Arc::new(tokio::sync::Mutex::new(State::default())),
        }
    }

    async fn session(&self) -> Result<Innertube, ResolveError> {
        let mut g = self.state.lock().await;
        let fp = self.jar.as_ref().map(|j| j.fingerprint());
        let stale = match g.warm.as_ref() {
            None => true,
            Some(w) => w.cookie_fp != fp || w.created.elapsed() > SESSION_MAX_AGE,
        };
        if stale {
            // Full bootstrap: session data + current player id + player.js.
            let t = Instant::now();
            g.hot = None;
            let cookie = self.jar.as_ref().map(|j| j.header_for("www.youtube.com"));
            let yt = Innertube::with_options(SessionOptions { cookie, ..Default::default() })
                .await
                .map_err(|e| ResolveError::Network(format!("session init: {e}")))?;
            info!(resolver = self.name, player = %yt.player.player_id, ms = t.elapsed().as_millis() as u64, "innertube session ready");
            g.warm = Some(Warm {
                session: yt.session.clone(),
                player_id: yt.player.player_id.clone(),
                cookie_fp: fp,
                created: Instant::now(),
            });
            g.hot = Some(Hot { player: yt.player.clone(), last_used: Instant::now() });
            spawn_reaper(self.name, Arc::downgrade(&self.state));
        } else if g.hot.is_none() {
            // Warm restart: re-evaluate player.js (from the disk cache when possible).
            let t = Instant::now();
            let w = g.warm.as_ref().unwrap();
            let (js, from_disk) = player_js(&w.session.http_client, &w.player_id).await?;
            let dec = PlayerDecipherer::new(&js).map_err(|e| ResolveError::Decipher(format!("player.js: {e}")))?;
            drop(js);
            let player = Arc::new(Player { player_id: w.player_id.clone(), decipherer: Arc::new(dec) });
            info!(resolver = self.name, player = %w.player_id, from_disk, ms = t.elapsed().as_millis() as u64, "innertube player re-armed");
            g.hot = Some(Hot { player, last_used: Instant::now() });
            spawn_reaper(self.name, Arc::downgrade(&self.state));
        }
        let session = g.warm.as_ref().unwrap().session.clone();
        let hot = g.hot.as_mut().unwrap();
        hot.last_used = Instant::now();
        Ok(Innertube { session, player: hot.player.clone() })
    }
}

/// player.js for `player_id`: from `%LOCALAPPDATA%\ytmusic\cache\player\<id>.js`, else
/// downloaded (same URL innertube-rs uses) and saved there. Older versions are deleted.
async fn player_js(http: &reqwest::Client, player_id: &str) -> Result<(String, bool), ResolveError> {
    let valid = !player_id.is_empty() && player_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let dir = crate::paths::local_dir().join("cache").join("player");
    let path = dir.join(format!("{player_id}.js"));
    if valid {
        if let Ok(js) = tokio::fs::read_to_string(&path).await {
            return Ok((js, true));
        }
    }
    let url = format!("{}/s/player/{player_id}/player_es6.vflset/en_US/base.js", innertube_rs::constants::YOUTUBE_BASE_URL);
    let resp = http.get(&url).send().await.map_err(|e| ResolveError::Network(format!("player.js: {e}")))?;
    if !resp.status().is_success() {
        return Err(ResolveError::Network(format!("player.js: HTTP {}", resp.status())));
    }
    let js = resp.text().await.map_err(|e| ResolveError::Network(format!("player.js: {e}")))?;
    if valid {
        let _ = tokio::fs::create_dir_all(&dir).await;
        if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                if e.path().extension().is_some_and(|x| x == "js") {
                    let _ = tokio::fs::remove_file(e.path()).await;
                }
            }
        }
        if let Err(e) = tokio::fs::write(&path, &js).await {
            debug!("player.js cache write failed: {e}");
        }
    }
    Ok((js, false))
}

/// Frees the QuickJS half once it has been idle for `session_idle()`. It exits when the hot
/// half is dropped or the resolver goes away; a duplicate reaper is harmless.
fn spawn_reaper(name: &'static str, slot: std::sync::Weak<tokio::sync::Mutex<State>>) {
    let idle = session_idle();
    tokio::spawn(async move {
        let mut wait = idle;
        loop {
            tokio::time::sleep(wait).await;
            let Some(slot) = slot.upgrade() else { return };
            let mut g = slot.lock().await;
            let Some(h) = g.hot.as_ref() else { return };
            let since = h.last_used.elapsed();
            if since >= idle {
                g.hot = None;
                info!(resolver = name, "innertube player released (idle)");
                return;
            }
            wait = idle - since;
        }
    });
}

fn to_audio_format(f: &StreamingFormat) -> AudioFormat {
    let drc = f.is_drc == Some(true) || f.xtags.as_deref().is_some_and(|x| x.contains("drc"));
    AudioFormat {
        itag: f.itag,
        codec: Codec::from_mime(&f.mime_type),
        mime: f.mime_type.clone(),
        bitrate_bps: f.average_bitrate.unwrap_or(f.bitrate),
        sample_rate: f.audio_sample_rate.as_deref().and_then(|s| s.parse().ok()),
        channels: f.audio_channels,
        content_length: f.content_length.as_deref().and_then(|s| s.parse().ok()),
        drc,
        duration_secs: f.approx_duration_ms.as_deref().and_then(|s| s.parse::<f64>().ok()).map(|ms| ms / 1000.0),
    }
}

fn classify(e: innertube_rs::InnertubeError) -> ResolveError {
    let s = e.to_string();
    if s.contains("not playable") || s.contains("restricted") || s.contains("unavailable") {
        ResolveError::Unplayable(s)
    } else if s.contains("Network request failed") {
        ResolveError::Network(s)
    } else {
        ResolveError::Other(s)
    }
}

impl InnertubeResolver {
    async fn resolve_now(&self, video_id: &str, client: &str) -> Result<ResolvedStream, ResolveError> {
        let yt = self.session().await?;
        let opts = GetVideoInfoOptions { client: Some(client.to_string()), ..Default::default() };
        let info = yt.get_basic_info(video_id, Some(&opts)).await.map_err(classify)?;
        let pr = &info.player_response;
        if pr.playability_status.status != "OK" {
            return Err(ResolveError::Unplayable(format!(
                "{} {}",
                pr.playability_status.status,
                pr.playability_status.reason.as_deref().unwrap_or("")
            )));
        }
        let sd = pr.streaming_data.as_ref().ok_or_else(|| ResolveError::NoFormats("no streamingData".into()))?;
        // Only formats with a direct URL or a signature cipher; SABR-only formats have neither.
        let usable: Vec<&StreamingFormat> = sd
            .adaptive_formats
            .iter()
            .filter(|f| f.mime_type.starts_with("audio/") && (f.url.is_some() || f.signature_cipher.is_some() || f.cipher.is_some()))
            .collect();
        if usable.is_empty() {
            let listed = sd.adaptive_formats.iter().filter(|f| f.mime_type.starts_with("audio/")).count();
            return Err(ResolveError::NoFormats(if listed > 0 {
                format!("{listed} audio formats listed but none has a URL (SABR-only)")
            } else {
                "no audio formats".into()
            }));
        }
        let formats: Vec<AudioFormat> = usable.iter().map(|f| to_audio_format(f)).collect();
        let best = pick_best(&formats).ok_or_else(|| ResolveError::NoFormats("only DRC formats".into()))?.clone();
        let raw = usable.iter().find(|f| f.itag == best.itag && !to_audio_format(f).drc).unwrap();
        let url = resolve_stream_url_full(raw, &yt.player.decipherer, yt.session.po_token.as_deref(), None)
            .map_err(|e| ResolveError::Decipher(e.to_string()))?;
        debug!(resolver = self.name, client, itag = best.itag, "resolved");
        Ok(ResolvedStream {
            video_id: video_id.to_string(),
            expires_at: url_expiry(&url),
            format: best,
            url,
            headers: Vec::new(),
            resolver: self.name,
            client: client.to_string(),
            resolved_at: SystemTime::now(),
            degraded: false,
        })
    }
}

#[async_trait::async_trait]
impl StreamResolver for InnertubeResolver {
    fn name(&self) -> &'static str {
        self.name
    }

    fn clients(&self) -> Vec<String> {
        self.clients.clone()
    }

    async fn resolve(&self, video_id: &str, client: &str) -> Result<ResolvedStream, ResolveError> {
        // innertube-rs sets no timeouts, and `session` holds a lock while it downloads.
        tokio::time::timeout(TIMEOUT, self.resolve_now(video_id, client))
            .await
            .unwrap_or_else(|_| Err(ResolveError::Network(format!("no answer in {} s", TIMEOUT.as_secs()))))
    }

    async fn invalidate(&self) {
        *self.state.lock().await = State::default();
    }
}
