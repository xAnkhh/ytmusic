//! YouTube Music API layer (search, pages, library, likes, playlist edits). The only place that
//! talks to the Innertube *browse/search* endpoints; stream resolution lives in `stream/`.
//!
//! Built on ytmapi-rs 0.3.4. The client is built from our cookie jar's
//! music.youtube.com Cookie header (signed in) or without cookies (guest), cached, and rebuilt
//! when the jar changes (rotated cookies) or after 6 h. A failing call is retried once with a
//! fresh client; if it fails again while signed in, the cookies are refreshed headlessly
//! (`auth::Refresher`, rate-limited) and the call is tried a last time.
//!
//! Where ytmapi-rs's typed parser is known to break or lacks a field we need, we parse the raw
//! JSON ourselves (`raw` module): library playlists (auto-generated mixes break its parser) and
//! the `setVideoId` needed to remove a song from a playlist.

mod raw;

use crate::auth::CookieJar;
use futures_util::TryStreamExt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tracing::{info, warn};
use ytmapi_rs::auth::BrowserToken;
use ytmapi_rs::auth::noauth::NoAuthToken;
use ytmapi_rs::common::{AlbumID, ArtistChannelID, LikeStatus, PlaylistID, SetVideoID, Thumbnail, VideoID, YoutubeID};
use ytmapi_rs::parse::{ParsedSongAlbum, ParsedSongArtist, PlaylistItem};
use ytmapi_rs::query::{GetLibraryPlaylistsQuery, GetPlaylistTracksQuery};
use ytmapi_rs::{YtMusic, YtMusicBuilder};

/// ytmapi-rs client builder. On Android, reqwest's default rustls verifier
/// (rustls-platform-verifier) needs Java-side setup we don't do, so the client there checks
/// certificates against the bundled Mozilla roots instead (as our own reqwest 0.12 does everywhere).
fn ytm_builder() -> YtMusicBuilder<ytmapi_rs::builder::NoToken> {
    #[cfg(target_os = "android")]
    {
        let certs = webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|c| reqwest13::Certificate::from_der(c.as_ref()).ok());
        match reqwest13::Client::builder()
            .use_rustls_tls()
            .tls_certs_only(certs)
            // music.youtube.com headers can exceed reqwest's 16 KiB HTTP/2 default (ytmapi-rs).
            .http2_max_header_list_size(64 * 1024)
            .build()
        {
            Ok(c) => return YtMusicBuilder::new().with_client(ytmapi_rs::Client::new_from_reqwest_client(c)),
            Err(e) => warn!("API TLS client: {e}"),
        }
    }
    // ytmapi-rs's own client never times out.
    #[cfg(not(target_os = "android"))]
    match reqwest13::Client::builder()
        .use_rustls_tls()
        .http2_max_header_list_size(64 * 1024)
        .connect_timeout(Duration::from_secs(10))
        .timeout(REQUEST_TIMEOUT)
        .build()
    {
        Ok(c) => return YtMusicBuilder::new().with_client(ytmapi_rs::Client::new_from_reqwest_client(c)),
        Err(e) => warn!("API client: {e}"),
    }
    YtMusicBuilder::new_rustls_tls()
}

/// For one request; a long playlist is many of them.
#[cfg(not(target_os = "android"))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const CLIENT_MAX_AGE: Duration = Duration::from_secs(6 * 3600);
/// Upper bound on continuation pages fetched for one list (a page is ~100 songs).
const MAX_PAGES: usize = 50;
/// Auto-generated mixes ("My Supermix", radio lists, ids starting with "RD") never end:
/// 50 pages measured ~5000 songs in 45 s. The web app also only shows the start.
const MIX_PAGES: usize = 2;

/// Called with the first page of a long list while the rest is still loading.
pub type OnPartial<'a> = Option<&'a (dyn Fn(PlaylistPage) + Send + Sync)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Like {
    Liked,
    Disliked,
    Neutral,
}

impl Like {
    fn from_status(s: &LikeStatus) -> Self {
        match s {
            LikeStatus::Liked => Like::Liked,
            LikeStatus::Disliked => Like::Disliked,
            LikeStatus::Indifferent => Like::Neutral,
        }
    }
    fn to_status(self) -> LikeStatus {
        match self {
            Like::Liked => LikeStatus::Liked,
            Like::Disliked => LikeStatus::Disliked,
            Like::Neutral => LikeStatus::Indifferent,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Song {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    /// As YouTube shows it, e.g. "3:45".
    pub duration: String,
    pub thumb: Option<String>,
    pub like: Option<Like>,
}

impl Song {
    fn new(video_id: &str, title: String, artist: String, duration: String) -> Self {
        Self {
            video_id: video_id.to_string(),
            title,
            artist,
            artist_id: None,
            album: None,
            album_id: None,
            duration,
            thumb: None,
            like: None,
        }
    }

    fn with_artists(mut self, a: &[ParsedSongArtist]) -> Self {
        if !a.is_empty() {
            self.artist = a.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            self.artist_id = a.iter().find_map(|a| a.id.as_ref().map(|i| i.get_raw().to_string()));
        }
        self
    }

    fn with_album(mut self, a: &ParsedSongAlbum) -> Self {
        self.album = Some(a.name.clone());
        self.album_id = Some(a.id.get_raw().to_string());
        self
    }

    pub fn duration_secs(&self) -> Option<u32> {
        parse_duration(&self.duration)
    }

    pub fn to_queue_item(&self) -> crate::player::QueueItem {
        crate::player::QueueItem {
            video_id: self.video_id.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration_secs: self.duration_secs(),
            thumb: self.thumb.clone(),
            artist_id: self.artist_id.clone(),
            album_id: self.album_id.clone(),
            uid: 0,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AlbumCard {
    pub id: String,
    pub title: String,
    /// "Album · Artist · 2020" or similar.
    pub subtitle: String,
    pub thumb: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ArtistCard {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub thumb: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct PlaylistCard {
    /// Plain playlist id (no "VL" prefix).
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumb: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SearchAll {
    pub songs: Vec<Song>,
    pub albums: Vec<AlbumCard>,
    pub artists: Vec<ArtistCard>,
    pub playlists: Vec<PlaylistCard>,
    #[serde(default)]
    pub podcasts: Vec<PlaylistCard>,
    #[serde(default)]
    pub episodes: Vec<Song>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AlbumPage {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub info: String,
    pub thumb: Option<String>,
    pub tracks: Vec<Song>,
    /// Playlist id used to save the album to the library.
    pub playlist_id: Option<String>,
    pub in_library: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ArtistPage {
    pub id: String,
    pub name: String,
    pub info: String,
    pub subscribed: bool,
    pub thumb: Option<String>,
    pub songs: Vec<Song>,
    /// Playlist with all of the artist's songs ("Show all").
    pub songs_playlist: Option<String>,
    pub albums: Vec<AlbumCard>,
    pub singles: Vec<AlbumCard>,
    pub related: Vec<ArtistCard>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlaylistPage {
    pub id: String,
    pub title: String,
    pub author: String,
    pub info: String,
    pub thumb: Option<String>,
    pub tracks: Vec<Song>,
    /// The signed-in user owns it (can rename, delete, remove songs).
    pub owned: bool,
    /// Only the first page so far; the rest is loading.
    #[serde(default)]
    pub partial: bool,
    /// Podcast shows: whether it's in the library.
    #[serde(default)]
    pub saved: Option<bool>,
}

/// Playlist header (from the details request).
#[derive(Clone, Debug)]
struct PlHeader {
    title: String,
    author: String,
    info: String,
    thumb: Option<String>,
    owned: bool,
}

fn playlist_page(plain: &str, h: &Option<PlHeader>, tracks: Vec<Song>, partial: bool) -> PlaylistPage {
    match h {
        Some(h) => PlaylistPage {
            id: plain.to_string(),
            title: h.title.clone(),
            author: h.author.clone(),
            info: h.info.clone(),
            thumb: h.thumb.clone(),
            tracks,
            owned: h.owned,
            partial,
            saved: None,
        },
        // Some auto-generated lists have no details header in the shape ytmapi-rs expects;
        // the tracks are what matter.
        None => PlaylistPage {
            id: plain.to_string(),
            title: if plain == "LM" { "Liked music".into() } else { "Playlist".into() },
            author: String::new(),
            info: if partial { String::new() } else { format!("{} songs", tracks.len()) },
            thumb: tracks.first().and_then(|t| t.thumb.clone()),
            tracks,
            owned: false,
            partial,
            saved: None,
        },
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct HistoryGroup {
    pub period: String,
    pub songs: Vec<Song>,
}

/// "3:45" / "1:02:03" → seconds.
pub fn parse_duration(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut parts = 0;
    for p in s.trim().split(':') {
        total = total.checked_mul(60)?.checked_add(p.trim().parse::<u32>().ok()?)?;
        parts += 1;
    }
    (parts > 0 && parts <= 3).then_some(total)
}

/// Pick a thumbnail for a ~60–120 px display: the smallest that is at least 96 px wide, else
/// the largest. (`cache::images` rewrites googleusercontent URLs to the exact size anyway.)
/// Video thumbnail for songs the API gives no art for (artist top songs, old queue items).
/// The image cache centre-crops it to a square.
pub fn video_thumb(video_id: &str) -> Option<String> {
    let ok = video_id.len() == 11 && video_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| format!("https://i.ytimg.com/vi/{video_id}/mqdefault.jpg"))
}

pub fn pick_thumb(t: &[Thumbnail]) -> Option<String> {
    t.iter()
        .filter(|t| t.width >= 96)
        .min_by_key(|t| t.width)
        .or_else(|| t.iter().max_by_key(|t| t.width))
        .map(|t| t.url.clone())
}

/// Playlist ids come both as browse ids ("VLPL…") and plain ids ("PL…"); keep plain ones.
pub fn plain_playlist_id(id: &str) -> String {
    id.strip_prefix("VL").unwrap_or(id).to_string()
}

/// Built-in podcast playlists (plain ids).
pub const NEW_EPISODES: &str = "RDPN";
pub const EPISODES_FOR_LATER: &str = "SE";
const PODCAST_PAGES: usize = 10;

/// Opens as a podcast page: a show, or one of the built-in episode lists.
pub fn is_podcast_page(id: &str) -> bool {
    id.starts_with("MPSP") || id == NEW_EPISODES || id == EPISODES_FOR_LATER
}

/// "2 hr 50 min" → "2:50:00". Anything else (other languages, "3:45") stays as it is.
pub fn parse_long_duration(s: &str) -> String {
    let w: Vec<&str> = s.split_whitespace().collect();
    if w.is_empty() || w.len() % 2 != 0 {
        return s.to_string();
    }
    let mut secs = 0u32;
    for p in w.chunks(2) {
        let Ok(n) = p[0].parse::<u32>() else { return s.to_string() };
        secs += n * match p[1] {
            "hr" | "hrs" | "hour" | "hours" => 3600,
            "min" | "mins" | "minute" | "minutes" => 60,
            "sec" | "secs" | "second" | "seconds" => 1,
            _ => return s.to_string(),
        };
    }
    if secs >= 3600 { format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60) } else { format!("{}:{:02}", secs / 60, secs % 60) }
}

// Search filters (ytmapi-rs/ytmusicapi: prefix "EgWKAQ" + type + suffix).
const SEARCH_PODCASTS: &str = "EgWKAQJQAWoMEA4QChADEAQQCRAF";
const SEARCH_EPISODES: &str = "EgWKAQJIAWoMEA4QChADEAQQCRAF";

/// Requests whose reply we parse ourselves (`raw`).
#[derive(Clone, Debug)]
enum RawQuery {
    Browse(String),
    Continue(String),
    Search(String, &'static str),
    /// Start a playlist or mix: its up-next list.
    Next { playlist: String, params: Option<String> },
}

#[derive(Debug)]
struct Unparsed;
impl ytmapi_rs::parse::ParseFrom<RawQuery> for Unparsed {
    fn parse_from(_: ytmapi_rs::ProcessedResult<RawQuery>) -> ytmapi_rs::Result<Self> {
        Ok(Unparsed)
    }
}
impl<A: ytmapi_rs::auth::AuthToken> ytmapi_rs::query::Query<A> for RawQuery {
    type Output = Unparsed;
    type Method = ytmapi_rs::query::PostMethod;
}
impl ytmapi_rs::query::PostQuery for RawQuery {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        match self {
            RawQuery::Browse(id) => {
                m.insert("browseId".into(), id.as_str().into());
            }
            RawQuery::Continue(_) => {}
            RawQuery::Search(q, f) => {
                m.insert("query".into(), q.as_str().into());
                m.insert("params".into(), (*f).into());
            }
            RawQuery::Next { playlist, params } => {
                m.insert("enablePersistentPlaylistPanel".into(), true.into());
                m.insert("isAudioOnly".into(), true.into());
                m.insert("tunerSettingValue".into(), "AUTOMIX_SETTING_NORMAL".into());
                m.insert("playlistId".into(), playlist.as_str().into());
                if let Some(p) = params {
                    m.insert("params".into(), p.as_str().into());
                }
            }
        }
        m
    }
    fn params(&self) -> Vec<(&str, std::borrow::Cow<'_, str>)> {
        match self {
            RawQuery::Continue(t) => vec![("ctoken", t.as_str().into()), ("continuation", t.as_str().into())],
            _ => vec![],
        }
    }
    fn path(&self) -> &str {
        match self {
            RawQuery::Search(..) => "search",
            RawQuery::Next { .. } => "next",
            _ => "browse",
        }
    }
}

/// Mixes made for this account (My Supermix, My Mix 1...). Not the curated `RDCLAK` lists
/// or New Episodes (`RDPN`), whose order means something.
pub fn is_personal_mix(id: &str) -> bool {
    id.starts_with("RDTMAK")
}

/// How many earlier versions of a mix are remembered.
const MIX_HISTORY: usize = 3;

/// YouTube regenerates a mix on every request but keeps putting the same favourites at the
/// top. Songs not in the last few versions go first, then the ones
/// seen longest ago. `past` is oldest first and gets this version added.
fn rotate_mix(tracks: &mut [Song], past: &mut Vec<Vec<String>>) {
    let ids = tracks.iter().map(|s| s.video_id.clone()).collect();
    let mut seen = std::collections::HashMap::new();
    for (i, version) in past.iter().enumerate() {
        seen.extend(version.iter().map(|id| (id.as_str(), i + 1)));
    }
    tracks.sort_by_key(|s| seen.get(s.video_id.as_str()).copied().unwrap_or(0));
    drop(seen);
    past.push(ids);
    let extra = past.len().saturating_sub(MIX_HISTORY);
    past.drain(..extra);
}

fn browse_playlist_id(id: &str) -> String {
    if id.starts_with("VL") { id.to_string() } else { format!("VL{id}") }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct ApiError(pub String);

enum Client {
    Auth(YtMusic<BrowserToken>),
    Guest(YtMusic<NoAuthToken>),
}

/// Run the same expression against either client type.
macro_rules! with_client {
    ($c:expr, $y:ident => $body:expr) => {
        match $c {
            Client::Auth($y) => $body,
            Client::Guest($y) => $body,
        }
    };
}

/// Signed-in only operations (library, likes, playlist edits).
macro_rules! with_auth {
    ($c:expr, $y:ident => $body:expr) => {
        match $c {
            Client::Auth($y) => $body,
            Client::Guest(_) => Err(ytmapi_rs::Error::from(std::io::Error::other("sign in first"))),
        }
    };
}

struct Cached {
    client: Arc<Client>,
    fingerprint: u64,
    signed_in: bool,
    built: Instant,
}

/// Called when an authed call keeps failing: refresh the cookies (headless) and report
/// whether anything changed. Implemented by `auth::Refresher`.
#[async_trait::async_trait]
pub trait AuthRefresh: Send + Sync {
    async fn refresh_after_failure(&self) -> bool;
}

async fn submit_once<T, E>(what: &str, work: impl std::future::Future<Output = Result<T, E>>) -> Result<T, ApiError> {
    match tokio::time::timeout(Duration::from_secs(30), work).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(ApiError(format!("{what} could not be confirmed. Check your library before trying again."))),
    }
}

#[tokio::test]
async fn lost_reply_is_not_replayed() {
    let mut commits = 0;
    let result = submit_once("test", async {
        commits += 1;
        Err::<(), _>("reply lost")
    }).await;
    assert_eq!(commits, 1);
    assert!(result.unwrap_err().0.contains("could not be confirmed"));
}

pub struct Api {
    jar: Arc<CookieJar>,
    cached: Mutex<Option<Cached>>,
    playlist_write: Mutex<()>,
    refresh: std::sync::OnceLock<Arc<dyn AuthRefresh>>,
}

impl Api {
    pub fn new(jar: Arc<CookieJar>) -> Self {
        Self { jar, playlist_write: Mutex::new(()), cached: Mutex::new(None), refresh: std::sync::OnceLock::new() }
    }

    pub fn set_refresher(&self, r: Arc<dyn AuthRefresh>) {
        let _ = self.refresh.set(r);
    }

    pub fn signed_in(&self) -> bool {
        self.jar.signed_in()
    }

    async fn client(&self, force_new: bool) -> Result<Arc<Client>, ApiError> {
        let signed_in = self.jar.signed_in();
        let fp = self.jar.fingerprint();
        let mut g = self.cached.lock().await;
        if let Some(c) = g.as_ref() {
            if !force_new && c.fingerprint == fp && c.signed_in == signed_in && c.built.elapsed() < CLIENT_MAX_AGE {
                return Ok(c.client.clone());
            }
        }
        let t = Instant::now();
        let client = if signed_in {
            let mut cookie = self.jar.header_for("music.youtube.com");
            // ytmapi-rs reads SAPISID up to the next ';'.
            if !cookie.trim_end().ends_with(';') {
                cookie.push(';');
            }
            let yt = ytm_builder()
                .with_browser_token_cookie(cookie)
                .build()
                .await
                .map_err(|e| ApiError(format!("API sign-in: {e}")))?;
            Client::Auth(yt)
        } else {
            Client::Guest(ytm_builder().build().await.map_err(|e| ApiError(format!("API: {e}")))?)
        };
        info!(signed_in, ms = t.elapsed().as_millis() as u64, "API client ready");
        let client = Arc::new(client);
        *g = Some(Cached { client: client.clone(), fingerprint: fp, signed_in, built: Instant::now() });
        Ok(client)
    }

    // The server may have committed a mutation even when the reply is lost.
    async fn mutate<T, F, Fut>(&self, what: &str, f: F) -> Result<T, ApiError>
    where
        F: FnOnce(Arc<Client>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ytmapi_rs::Error>>,
    {
        let client = self.client(false).await?;
        submit_once(what, f(client)).await
    }

    pub async fn lyrics(&self, id: &str) -> Result<Vec<(u64, String)>, ApiError> {
        let key = self.call("lyrics id", |c| {
            let id = id.to_owned();
            async move { with_client!(&*c, y => y.get_lyrics_id(VideoID::from_raw(id.as_str())).await) }
        }).await?;
        if let Ok(page) = self.raw_browse(key.get_raw()).await {
            let lines = raw::timed_lines(&page);
            if !lines.is_empty() { return Ok(lines); }
        }
        self.call("lyrics", |c| {
            let key = key.clone();
            async move { with_client!(&*c, y => y.get_lyrics(key).await.map(|l| vec![(0, l.lyrics)])) }
        }).await
    }

    /// Run `f`. On a network/HTTP error, rebuild the client once and retry. A response that
    /// doesn't parse is not retried the same way (it would fail identically). If it still
    /// fails while signed in, the refresher checks whether the cookies still work (one cheap
    /// request) and refreshes them headlessly only if they don't; then a last try.
    async fn call<T, F, Fut>(&self, what: &str, f: F) -> Result<T, ApiError>
    where
        F: Fn(Arc<Client>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ytmapi_rs::Error>>,
    {
        let c = self.client(false).await?;
        let mut err = match f(c).await {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let parse_error = |e: ytmapi_rs::Error| {
            let msg = e.to_string();
            (matches!(e.into_kind(), ytmapi_rs::error::ErrorKind::JsonParsing(_)), msg)
        };
        let (mut parse, mut msg) = parse_error(err);
        if !parse {
            warn!(what, error = %msg, "API call failed; rebuilding client and retrying once");
            let c = self.client(true).await?;
            err = match f(c).await {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };
            (parse, msg) = parse_error(err);
        }
        if self.jar.signed_in() {
            if let Some(r) = self.refresh.get() {
                warn!(what, parse, error = %msg, "API call failed; checking the sign-in");
                if r.refresh_after_failure().await {
                    let c = self.client(true).await?;
                    return f(c).await.map_err(|e| ApiError(format!("{what}: {e}")));
                }
            }
        }
        Err(ApiError(format!("{what}: {msg}")))
    }

    // ----- search -------------------------------------------------------------------------

    pub async fn search_songs(&self, query: &str) -> Result<Vec<Song>, ApiError> {
        let q = query.to_string();
        let res = self
            .call("search", |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.search_songs(q.as_str()).await) }
            })
            .await?;
        Ok(res
            .into_iter()
            .map(|s| {
                let mut song = Song::new(s.video_id.get_raw(), s.title, s.artist, s.duration);
                if let Some(a) = &s.album {
                    song = song.with_album(a);
                }
                song.thumb = pick_thumb(&s.thumbnails);
                song
            })
            .collect())
    }

    /// Songs, albums, artists and playlists. Four filtered searches run concurrently (the
    /// all-in-one `search` is deprecated in ytmapi-rs, issue #353); a failing category is
    /// left empty instead of failing the whole search.
    pub async fn search_all(&self, query: &str) -> Result<SearchAll, ApiError> {
        let (songs, albums, artists, playlists, podcasts, episodes) = tokio::join!(
            self.search_songs(query),
            self.search_albums(query),
            self.search_artists(query),
            self.search_playlists(query),
            self.search_podcasts(query),
            self.search_episodes(query),
        );
        if let (Err(e), Err(_), Err(_), Err(_)) = (&songs, &albums, &artists, &playlists) {
            return Err(e.clone());
        }
        for e in [songs.as_ref().err(), albums.as_ref().err(), artists.as_ref().err(), playlists.as_ref().err(), podcasts.as_ref().err(), episodes.as_ref().err()].into_iter().flatten() {
            warn!("search category failed: {e}");
        }
        Ok(SearchAll {
            songs: songs.unwrap_or_default(),
            albums: albums.unwrap_or_default(),
            artists: artists.unwrap_or_default(),
            playlists: playlists.unwrap_or_default(),
            podcasts: podcasts.unwrap_or_default(),
            episodes: episodes.unwrap_or_default(),
        })
    }

    pub async fn search_albums(&self, query: &str) -> Result<Vec<AlbumCard>, ApiError> {
        let q = query.to_string();
        let r = self
            .call("search albums", |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.search_albums(q.as_str()).await) }
            })
            .await?;
        Ok(r.into_iter()
            .map(|a| AlbumCard {
                id: a.album_id.get_raw().to_string(),
                subtitle: join_nonempty(&[&format!("{:?}", a.album_type), &a.artist, &a.year]),
                title: a.title,
                thumb: pick_thumb(&a.thumbnails),
            })
            .collect())
    }

    pub async fn search_artists(&self, query: &str) -> Result<Vec<ArtistCard>, ApiError> {
        let q = query.to_string();
        let r = self
            .call("search artists", |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.search_artists(q.as_str()).await) }
            })
            .await?;
        Ok(r.into_iter()
            .map(|a| ArtistCard {
                id: a.browse_id.get_raw().to_string(),
                name: a.artist,
                subtitle: a.subscribers.unwrap_or_default(),
                thumb: pick_thumb(&a.thumbnails),
            })
            .collect())
    }

    pub async fn search_playlists(&self, query: &str) -> Result<Vec<PlaylistCard>, ApiError> {
        use ytmapi_rs::parse::SearchResultPlaylist as P;
        let q = query.to_string();
        let r = self
            .call("search playlists", |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.search_playlists(q.as_str()).await) }
            })
            .await?;
        Ok(r.into_iter()
            .filter_map(|p| match p {
                P::Featured(p) => Some(PlaylistCard {
                    id: plain_playlist_id(p.playlist_id.get_raw()),
                    subtitle: join_nonempty(&[&p.author, &p.songs]),
                    title: p.title,
                    thumb: pick_thumb(&p.thumbnails),
                }),
                P::Community(p) => Some(PlaylistCard {
                    id: plain_playlist_id(p.playlist_id.get_raw()),
                    subtitle: join_nonempty(&[&p.author, &p.views]),
                    title: p.title,
                    thumb: pick_thumb(&p.thumbnails),
                }),
                _ => None,
            })
            .collect())
    }

    pub async fn suggestions(&self, query: &str) -> Result<Vec<String>, ApiError> {
        let q = query.to_string();
        let res = self
            .call("suggestions", |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.get_search_suggestions(q.as_str()).await) }
            })
            .await?;
        Ok(res
            .into_iter()
            .map(|s| s.runs.into_iter().map(|r| r.take_text()).collect::<String>())
            .collect())
    }

    /// "Start radio" / up-next mix for a song (first item is the song itself).
    pub async fn radio(&self, video_id: &str) -> Result<Vec<Song>, ApiError> {
        let id = video_id.to_string();
        let res = self
            .call("radio", |c| {
                let id = id.clone();
                async move { with_client!(&*c, y => y.get_watch_playlist_from_video_id(VideoID::from_raw(id.as_str())).await) }
            })
            .await?;
        Ok(res
            .into_iter()
            .map(|t| {
                let mut s = Song::new(t.video_id.get_raw(), t.title, t.author, t.duration);
                s.thumb = pick_thumb(&t.thumbnails);
                s
            })
            .collect())
    }

    // ----- pages --------------------------------------------------------------------------

    pub async fn album(&self, id: &str) -> Result<AlbumPage, ApiError> {
        let aid = id.to_string();
        let a = self
            .call("album", |c| {
                let aid = aid.clone();
                async move { with_client!(&*c, y => y.get_album(AlbumID::from_raw(aid.as_str())).await) }
            })
            .await?;
        let artist = a.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        let artist_id = a.artists.iter().find_map(|a| a.id.as_ref().map(|i| i.get_raw().to_string()));
        let thumb = pick_thumb(&a.thumbnails);
        let tracks = a
            .tracks
            .iter()
            .map(|t| {
                let mut s = Song::new(t.video_id.get_raw(), t.title.clone(), artist.clone(), t.duration.clone());
                s.artist_id = artist_id.clone();
                s.album = Some(a.title.clone());
                s.album_id = Some(id.to_string());
                s.thumb = thumb.clone();
                s.like = Some(Like::from_status(&t.like_status));
                s
            })
            .collect();
        Ok(AlbumPage {
            id: id.to_string(),
            info: join_nonempty(&[&format!("{:?}", a.category), &a.year, a.track_count_text.as_deref().unwrap_or(""), &a.duration]),
            title: a.title,
            artist,
            artist_id,
            thumb,
            tracks,
            playlist_id: a.audio_playlist_id.map(|p| plain_playlist_id(p.get_raw())),
            in_library: matches!(a.library_status, ytmapi_rs::common::LibraryStatus::InLibrary),
        })
    }

    pub async fn artist(&self, id: &str) -> Result<ArtistPage, ApiError> {
        let cid = id.to_string();
        let a = self
            .call("artist", |c| {
                let cid = cid.clone();
                async move { with_client!(&*c, y => y.get_artist(ArtistChannelID::from_raw(cid.as_str())).await) }
            })
            .await?;
        let tr = a.top_releases;
        let thumb = pick_thumb(&a.thumbnails);
        let songs_playlist = tr.songs.as_ref().map(|s| plain_playlist_id(s.browse_id.get_raw()));
        let songs = tr
            .songs
            .map(|s| {
                s.results
                    .into_iter()
                    .map(|t| {
                        let mut s = Song::new(t.video_id.get_raw(), t.title, a.name.clone(), String::new())
                            .with_artists(&t.artists)
                            .with_album(&t.album);
                        s.like = Some(Like::from_status(&t.like_status));
                        s
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cards = |x: Option<ytmapi_rs::parse::GetArtistAlbums>| -> Vec<AlbumCard> {
            x.map(|x| {
                x.results
                    .into_iter()
                    .map(|r| AlbumCard {
                        id: r.album_id.get_raw().to_string(),
                        subtitle: r.year.clone(),
                        title: r.title,
                        thumb: pick_thumb(&r.thumbnails),
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        Ok(ArtistPage {
            id: a.channel_id.get_raw().to_string(),
            info: join_nonempty(&[a.subscribers.as_deref().unwrap_or(""), a.views.as_deref().unwrap_or("")]),
            subscribed: a.subscribed,
            thumb,
            songs,
            songs_playlist,
            albums: cards(tr.albums),
            singles: cards(tr.singles),
            related: tr
                .related
                .map(|r| {
                    r.results
                        .into_iter()
                        .map(|r| ArtistCard { id: r.browse_id.get_raw().to_string(), name: r.title, subtitle: r.subscribers, thumb: None })
                        .collect()
                })
                .unwrap_or_default(),
            name: a.name,
        })
    }

    pub async fn playlist(&self, id: &str, on_partial: OnPartial<'_>) -> Result<PlaylistPage, ApiError> {
        use futures_util::FutureExt;
        if is_podcast_page(&plain_playlist_id(id)) {
            return self.podcast_page(&plain_playlist_id(id), on_partial).await;
        }
        let bid = browse_playlist_id(id);
        let plain = plain_playlist_id(id);
        let max = if plain.starts_with("RD") { MIX_PAGES } else { MAX_PAGES };
        // Header and tracks are independent requests: run them at the same time.
        let header = async {
            let d = self
                .call("playlist", |c| {
                    let bid = bid.clone();
                    async move { with_client!(&*c, y => y.get_playlist_details(PlaylistID::from_raw(bid.as_str())).await) }
                })
                .await;
            match d {
                Ok(d) => Some(PlHeader {
                    info: join_nonempty(&[&d.track_count_text, &d.duration, &d.year]),
                    title: d.title,
                    author: d.author,
                    thumb: pick_thumb(&d.thumbnails),
                    // Only the owner's view has a privacy setting (a guess that held in live checks).
                    owned: d.privacy.is_some(),
                }),
                Err(e) => {
                    warn!("playlist details: {e}");
                    None
                }
            }
        }
        .shared();
        let (first_tx, first_rx) = tokio::sync::oneshot::channel::<Vec<Song>>();
        let early = async {
            if let (Ok(first), Some(cb)) = (first_rx.await, on_partial) {
                cb(playlist_page(&plain, &header.clone().await, first, true));
            }
        };
        let (tracks, h, ()) = tokio::join!(self.playlist_tracks(&bid, max, Some(first_tx)), header.clone(), early);
        let mut page = playlist_page(&plain, &h, tracks?, false);
        if is_personal_mix(&plain) && !page.tracks.is_empty() {
            page = tokio::task::spawn_blocking(move || {
                let key = format!("mix-history/{plain}");
                let mut past: Vec<Vec<String>> = crate::cache::pages::read(&key).unwrap_or_default();
                rotate_mix(&mut page.tracks, &mut past);
                crate::cache::pages::write(&key, &past);
                page
            })
            .await
            .map_err(|e| ApiError(format!("playlist: {e}")))?;
        }
        Ok(page)
    }

    /// All pages of a playlist (up to `max`). Once a second page exists, the first page's
    /// songs go to `first` so the page can show while the rest loads.
    async fn playlist_tracks(
        &self,
        browse_id: &str,
        max: usize,
        first: Option<tokio::sync::oneshot::Sender<Vec<Song>>>,
    ) -> Result<Vec<Song>, ApiError> {
        let bid = browse_id.to_string();
        let first = Arc::new(std::sync::Mutex::new(first));
        let pages: Vec<Vec<PlaylistItem>> = self
            .call("playlist tracks", |c| {
                let (bid, first) = (bid.clone(), first.clone());
                async move {
                    with_client!(&*c, y => {
                        let q = GetPlaylistTracksQuery::new(PlaylistID::from_raw(bid.as_str()));
                        let mut st = std::pin::pin!(y.stream(&q).take_n(if max == MIX_PAGES { max } else { max + 1 }));
                        let mut pages: Vec<Vec<PlaylistItem>> = Vec::new();
                        while let Some(page) = futures_util::TryStreamExt::try_next(&mut st).await? {
                            if pages.len() == 1 {
                                let tx = first.lock().unwrap().take();
                                if let Some(tx) = tx {
                                    let songs: Vec<Song> = pages[0].iter().cloned().filter_map(playlist_item_song).collect();
                                    let _ = tx.send(songs);
                                }
                            }
                            pages.push(page);
                        }
                        Ok::<_, ytmapi_rs::Error>(pages)
                    })
                }
            })
            .await?;
        if pages.len() > max {
            return Err(ApiError("Playlist is too large to load completely. No bulk action was taken.".into()));
        }
        Ok(pages.into_iter().flatten().filter_map(playlist_item_song).collect())
    }

    pub async fn liked_songs(&self, on_partial: OnPartial<'_>) -> Result<PlaylistPage, ApiError> {
        let (first_tx, first_rx) = tokio::sync::oneshot::channel::<Vec<Song>>();
        let early = async {
            if let (Ok(first), Some(cb)) = (first_rx.await, on_partial) {
                cb(playlist_page("LM", &None, first, true));
            }
        };
        let (tracks, ()) = tokio::join!(self.playlist_tracks("VLLM", MAX_PAGES, Some(first_tx)), early);
        let mut page = playlist_page("LM", &None, tracks?, false);
        page.thumb = None;
        Ok(page)
    }

    // ----- library ------------------------------------------------------------------------

    /// Library playlists. Parsed from the raw response: ytmapi-rs 0.3.4's parser fails on
    /// auto-generated mixes ("My Supermix").
    pub async fn library_playlists(&self) -> Result<Vec<PlaylistCard>, ApiError> {
        let json = self
            .call("library playlists", |c| async move {
                with_auth!(&*c, y => y.raw_json_query(GetLibraryPlaylistsQuery).await)
            })
            .await?;
        let v: serde_json::Value = serde_json::from_str(&json).map_err(|e| ApiError(format!("library playlists: {e}")))?;
        let (mut list, _) = raw::library_playlists(&v);
        let mut ids: std::collections::HashSet<_> = list.iter().map(|p| p.id.clone()).collect();
        let mut tokens = std::collections::HashSet::new();
        let mut next = raw::continuation(&v);
        while let Some(token) = next {
            if tokens.len() >= MAX_PAGES - 1 || !tokens.insert(token.clone()) {
                return Err(ApiError("Playlist library pagination did not finish".into()));
            }
            let page = self.raw_json("library playlists", RawQuery::Continue(token)).await?;
            list.extend(raw::library_playlists(&page).0.into_iter().filter(|p| ids.insert(p.id.clone())));
            next = raw::continuation(&page);
        }
        Ok(list)
    }

    /// Raw response of `q`.
    async fn raw_json(&self, what: &str, q: RawQuery) -> Result<serde_json::Value, ApiError> {
        let json = self
            .call(what, |c| {
                let q = q.clone();
                async move { with_client!(&*c, y => y.raw_json_query(q).await) }
            })
            .await?;
        serde_json::from_str(&json).map_err(|e| ApiError(format!("{what}: {e}")))
    }

    /// Raw browse response for any browse id.
    pub async fn raw_browse(&self, browse_id: &str) -> Result<serde_json::Value, ApiError> {
        self.raw_json("browse", RawQuery::Browse(browse_id.to_string())).await
    }

    /// Raw response to starting a playlist or mix.
    pub async fn raw_next(&self, playlist: &str, params: Option<&str>) -> Result<serde_json::Value, ApiError> {
        self.raw_json("next", RawQuery::Next { playlist: playlist.into(), params: params.map(Into::into) }).await
    }

    // ----- podcasts -----------------------------------------------------------------------

    /// New Episodes, Episodes for Later, then the saved shows. All open as playlists.
    pub async fn library_podcasts(&self) -> Result<Vec<PlaylistCard>, ApiError> {
        if !self.signed_in() {
            return Err(ApiError("sign in first".into()));
        }
        let v = self.raw_browse("FEmusic_library_non_music_audio_list").await?;
        let shows = raw::podcast_cards(&v);
        let (auto, _) = raw::library_playlists(&v);
        let mut list: Vec<PlaylistCard> = Vec::new();
        for (id, title, subtitle) in [
            (NEW_EPISODES, "New Episodes", "The latest from your saved podcasts"),
            (EPISODES_FOR_LATER, "Episodes for Later", "Episodes you saved"),
        ] {
            list.push(auto.iter().find(|c| c.id == id).cloned().unwrap_or_else(|| PlaylistCard {
                id: id.into(),
                title: title.into(),
                subtitle: subtitle.into(),
                thumb: None,
            }));
        }
        list.extend(shows);
        Ok(list)
    }

    /// A podcast show (`MPSP…`), New Episodes or Episodes for Later.
    async fn podcast_page(&self, id: &str, on_partial: OnPartial<'_>) -> Result<PlaylistPage, ApiError> {
        let is_show = id.starts_with("MPSP");
        let bid = if is_show { id.to_string() } else { browse_playlist_id(id) };
        let first = self.raw_browse(&bid).await?;
        let h = raw::podcast_header(&first);
        let show = is_show.then_some((id, h.title.as_str()));
        let mut page = PlaylistPage {
            id: id.to_string(),
            title: if h.title.is_empty() { "Podcast".into() } else { h.title.clone() },
            author: h.author.clone(),
            info: h.info.clone(),
            thumb: h.thumb.clone(),
            tracks: raw::episodes(&first, show),
            owned: false,
            partial: false,
            saved: if is_show { h.saved } else { None },
        };
        let mut next = raw::continuation(&first);
        if next.is_some() {
            if let Some(cb) = on_partial {
                cb(PlaylistPage { partial: true, ..page.clone() });
            }
        }
        // 20 episodes a page; long-running shows have thousands.
        for _ in 1..PODCAST_PAGES {
            let Some(token) = next.take() else { break };
            let v = match self.raw_json("podcast page", RawQuery::Continue(token)).await {
                Ok(v) => v,
                Err(e) => {
                    warn!("{e}");
                    break;
                }
            };
            let more = raw::episodes(&v, show);
            if more.is_empty() {
                break;
            }
            page.tracks.extend(more);
            next = raw::continuation(&v);
        }
        if is_show && page.info.is_empty() {
            page.info = if next.is_some() { format!("Latest {} episodes", page.tracks.len()) } else { format!("{} episodes", page.tracks.len()) };
        }
        Ok(page)
    }

    pub async fn search_podcasts(&self, query: &str) -> Result<Vec<PlaylistCard>, ApiError> {
        Ok(raw::podcast_results(&self.raw_json("search podcasts", RawQuery::Search(query.to_string(), SEARCH_PODCASTS)).await?))
    }

    pub async fn search_episodes(&self, query: &str) -> Result<Vec<Song>, ApiError> {
        Ok(raw::episodes(&self.raw_json("search episodes", RawQuery::Search(query.to_string(), SEARCH_EPISODES)).await?, None))
    }

    /// Raw library albums response (diagnostics in ytm-dev).
    pub async fn raw_library_albums_json(&self) -> Result<String, ApiError> {
        self.call("library albums (raw)", |c| async move {
            with_auth!(&*c, y => y.raw_json_query(ytmapi_rs::query::GetLibraryAlbumsQuery::default()).await)
        })
        .await
    }

    /// Saved albums. ytmapi-rs's parser errors when the library has none (the response then
    /// holds a messageRenderer instead of a grid), so on a parse error the raw response is
    /// parsed tolerantly (first page).
    pub async fn library_albums(&self) -> Result<Vec<AlbumCard>, ApiError> {
        let typed = self
            .call("library albums", |c| async move {
                with_auth!(&*c, y => {
                    let q = ytmapi_rs::query::GetLibraryAlbumsQuery::default();
                    y.stream(&q).take_n(MAX_PAGES).try_collect::<Vec<_>>().await
                })
            })
            .await;
        match typed {
            Ok(r) => Ok(r
                .into_iter()
                .flatten()
                .map(|a| AlbumCard {
                    id: a.album_id.get_raw().to_string(),
                    subtitle: join_nonempty(&[&format!("{:?}", a.album_type), &a.artist, &a.year]),
                    title: a.title,
                    thumb: pick_thumb(&a.thumbnails),
                })
                .collect()),
            Err(e) => {
                let json = self.raw_library_albums_json().await?;
                let v: serde_json::Value = serde_json::from_str(&json).map_err(|e| ApiError(format!("library albums: {e}")))?;
                let list = raw::album_cards(&v);
                if list.is_empty() && !raw::has_message(&v) {
                    return Err(e);
                }
                Ok(list)
            }
        }
    }

    pub async fn library_artists(&self) -> Result<Vec<ArtistCard>, ApiError> {
        let r = self
            .call("library artists", |c| async move {
                with_auth!(&*c, y => {
                    let q = ytmapi_rs::query::GetLibraryArtistSubscriptionsQuery::default();
                    y.stream(&q).take_n(MAX_PAGES).try_collect::<Vec<_>>().await
                })
            })
            .await?;
        Ok(r.into_iter()
            .flatten()
            .map(|a| ArtistCard {
                id: a.channel_id.get_raw().to_string(),
                name: a.name,
                subtitle: a.subscribers,
                thumb: pick_thumb(&a.thumbnails),
            })
            .collect())
    }

    pub async fn history(&self) -> Result<Vec<HistoryGroup>, ApiError> {
        let r = self.call("history", |c| async move { with_auth!(&*c, y => y.get_history().await) }).await?;
        Ok(r.into_iter()
            .map(|p| HistoryGroup {
                period: p.period_name,
                songs: p
                    .items
                    .into_iter()
                    .filter_map(|i| match i {
                        ytmapi_rs::parse::HistoryItem::Song(t) => {
                            let mut s = Song::new(t.video_id.get_raw(), t.title, String::new(), t.duration)
                                .with_artists(&t.artists)
                                .with_album(&t.album);
                            s.thumb = pick_thumb(&t.thumbnails);
                            s.like = Some(Like::from_status(&t.like_status));
                            Some(s)
                        }
                        ytmapi_rs::parse::HistoryItem::Video(v) => {
                            let mut s = Song::new(v.video_id.get_raw(), v.title, v.channel_name, v.duration);
                            s.thumb = pick_thumb(&v.thumbnails);
                            Some(s)
                        }
                        _ => None,
                    })
                    .collect(),
            })
            .collect())
    }

    // ----- writes (signed in) -------------------------------------------------------------

    pub async fn rate_song(&self, video_id: &str, like: Like) -> Result<(), ApiError> {
        let id = video_id.to_string();
        self.mutate("rate song", |c| {
            let id = id.clone();
            async move { with_auth!(&*c, y => y.rate_song(VideoID::from_raw(id.as_str()), like.to_status()).await) }
        })
        .await
    }

    /// Save (Liked) or remove (Neutral) an album/playlist from the library.
    pub async fn rate_playlist(&self, playlist_id: &str, like: Like) -> Result<(), ApiError> {
        // A podcast show is saved through the playlist behind it ("MPSP" + playlist id).
        let id = plain_playlist_id(playlist_id);
        let id = id.strip_prefix("MPSP").map(str::to_string).unwrap_or(id);
        self.mutate("save to library", |c| {
            let id = id.clone();
            async move { with_auth!(&*c, y => y.rate_playlist(PlaylistID::from_raw(id.as_str()), like.to_status()).await) }
        })
        .await
    }

    pub async fn subscribe_artist(&self, channel_id: &str, on: bool) -> Result<(), ApiError> {
        let id = channel_id.to_string();
        self.mutate("subscribe", |c| {
            let id = id.clone();
            async move {
                with_auth!(&*c, y => {
                    if on {
                        y.subscribe_artist(ArtistChannelID::from_raw(id.as_str())).await
                    } else {
                        y.unsubscribe_artists([ArtistChannelID::from_raw(id.as_str())]).await
                    }
                })
            }
        })
        .await
    }

    /// Returns the new playlist's id.
    pub async fn create_playlist(&self, title: &str, video_ids: &[String]) -> Result<String, ApiError> {
        let _permit = self.playlist_write.try_lock().map_err(|_| ApiError("Another playlist edit is in progress. This edit was not sent.".into()))?;
        let (t, ids) = (title.to_string(), video_ids.to_vec());
        let id = self
            .mutate("create playlist", |c| {
                let (t, ids) = (t.clone(), ids.clone());
                async move {
                    with_auth!(&*c, y => {
                        let q = ytmapi_rs::query::CreatePlaylistQuery::new(t.as_str(), None, ytmapi_rs::query::playlist::PrivacyStatus::Private);
                        if ids.is_empty() {
                            y.create_playlist(q).await
                        } else {
                            y.create_playlist(q.with_video_ids(ids.iter().map(|i| VideoID::from_raw(i.as_str())))).await
                        }
                    })
                }
            })
            .await?;
        Ok(plain_playlist_id(id.get_raw()))
    }

    pub async fn rename_playlist(&self, playlist_id: &str, title: &str) -> Result<(), ApiError> {
        let _permit = self.playlist_write.try_lock().map_err(|_| ApiError("Another playlist edit is in progress. This edit was not sent.".into()))?;
        let (id, t) = (plain_playlist_id(playlist_id), title.to_string());
        self.mutate("rename playlist", |c| {
            let (id, t) = (id.clone(), t.clone());
            async move {
                with_auth!(&*c, y => y
                    .edit_playlist(ytmapi_rs::query::EditPlaylistQuery::new_title(PlaylistID::from_raw(id.as_str()), t.as_str()))
                    .await
                    .map(|_| ()))
            }
        })
        .await
    }

    pub async fn delete_playlist(&self, playlist_id: &str) -> Result<(), ApiError> {
        let _permit = self.playlist_write.try_lock().map_err(|_| ApiError("Another playlist edit is in progress. This edit was not sent.".into()))?;
        let id = plain_playlist_id(playlist_id);
        self.mutate("delete playlist", |c| {
            let id = id.clone();
            async move { with_auth!(&*c, y => y.delete_playlist(PlaylistID::from_raw(id.as_str())).await) }
        })
        .await
    }

    pub async fn add_to_playlist(&self, playlist_id: &str, video_ids: &[String]) -> Result<(), ApiError> {
        let _permit = self.playlist_write.try_lock().map_err(|_| ApiError("Another playlist edit is in progress. This edit was not sent.".into()))?;
        let (id, ids) = (plain_playlist_id(playlist_id), video_ids.to_vec());
        self.mutate("add to playlist", |c| {
            let (id, ids) = (id.clone(), ids.clone());
            async move {
                with_auth!(&*c, y => y
                    .add_video_items_to_playlist(PlaylistID::from_raw(id.as_str()), ids.iter().map(|i| VideoID::from_raw(i.as_str())))
                    .await
                    .map(|_| ()))
            }
        })
        .await
    }

    /// Remove every occurrence of `video_id` from a playlist the user owns. The `setVideoId`
    /// it needs is read from the raw playlist response (ytmapi-rs doesn't expose it).
    pub async fn remove_from_playlist(&self, playlist_id: &str, video_id: &str) -> Result<usize, ApiError> {
        let _permit = self.playlist_write.try_lock().map_err(|_| ApiError("Another playlist edit is in progress. This edit was not sent.".into()))?;
        let bid = browse_playlist_id(playlist_id);
        let pages: Vec<String> = self
            .call("playlist (raw)", |c| {
                let bid = bid.clone();
                async move {
                    with_client!(&*c, y => {
                        let q = GetPlaylistTracksQuery::new(PlaylistID::from_raw(bid.as_str()));
                        y.raw_json_stream(&q).take_n(MAX_PAGES).try_collect::<Vec<_>>().await
                    })
                }
            })
            .await?;
        let mut set_ids = Vec::new();
        for p in &pages {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(p) {
                raw::set_video_ids(&v, video_id, &mut set_ids);
            }
        }
        if set_ids.is_empty() {
            return Err(ApiError("remove from playlist: song not found in the playlist".into()));
        }
        let n = set_ids.len();
        let id = plain_playlist_id(playlist_id);
        self.mutate("remove from playlist", |c| {
            let (id, set_ids) = (id.clone(), set_ids.clone());
            async move {
                with_auth!(&*c, y => y
                    .remove_playlist_items(PlaylistID::from_raw(id.as_str()), set_ids.iter().map(|s| SetVideoID::from_raw(s.as_str())))
                    .await)
            }
        })
        .await?;
        Ok(n)
    }
}

fn playlist_item_song(i: PlaylistItem) -> Option<Song> {
    match i {
        PlaylistItem::Song(t) => {
            if !t.is_available {
                return None;
            }
            let mut s = Song::new(t.video_id.get_raw(), t.title, String::new(), t.duration)
                .with_artists(&t.artists)
                .with_album(&t.album);
            s.thumb = pick_thumb(&t.thumbnails);
            s.like = Some(Like::from_status(&t.like_status));
            Some(s)
        }
        PlaylistItem::Video(v) => {
            if !v.is_available {
                return None;
            }
            let mut s = Song::new(v.video_id.get_raw(), v.title, v.channel_name, v.duration);
            s.artist_id = Some(v.channel_id.get_raw().to_string());
            s.thumb = pick_thumb(&v.thumbnails);
            s.like = Some(Like::from_status(&v.like_status));
            Some(s)
        }
        PlaylistItem::UploadSong(u) => {
            let mut s = Song::new(u.video_id.get_raw(), u.title, String::new(), u.duration);
            s.artist = u.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            s.thumb = pick_thumb(&u.thumbnails);
            Some(s)
        }
        PlaylistItem::Episode(e) => {
            if !e.is_available {
                return None;
            }
            use ytmapi_rs::parse::{EpisodeDate, EpisodeDuration};
            let EpisodeDuration::Recorded { duration } = e.duration else { return None };
            let mut s = Song::new(e.episode_id.get_raw(), e.title, e.podcast_name, parse_long_duration(&duration));
            s.album = Some(match e.date {
                EpisodeDate::Recorded { date } => date,
                _ => "Episode".into(),
            });
            s.album_id = Some(e.podcast_id.get_raw().to_string()).filter(|i| i.starts_with("MPSP"));
            s.thumb = pick_thumb(&e.thumbnails);
            Some(s)
        }
    }
}

fn join_nonempty(parts: &[&str]) -> String {
    parts.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// `take(n)` for the continuation streams (keeps the futures-util feature set minimal).
trait TakeN: futures_util::Stream + Sized {
    fn take_n(self, n: usize) -> futures_util::stream::Take<Self> {
        futures_util::StreamExt::take(self, n)
    }
}
impl<S: futures_util::Stream> TakeN for S {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durations() {
        assert_eq!(parse_duration("3:45"), Some(225));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("45"), Some(45));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("abc"), None);
    }

    #[test]
    fn playlist_ids() {
        assert_eq!(plain_playlist_id("VLPLabc"), "PLabc");
        assert_eq!(plain_playlist_id("PLabc"), "PLabc");
        assert_eq!(browse_playlist_id("PLabc"), "VLPLabc");
        assert_eq!(browse_playlist_id("VLLM"), "VLLM");
    }

    #[test]
    fn refreshed_mix_starts_with_songs_not_heard_lately() {
        let list = |ids: &[&str]| ids.iter().map(|i| Song::new(i, i.to_string(), String::new(), String::new())).collect::<Vec<_>>();
        let ids = |t: &[Song]| t.iter().map(|s| s.video_id.clone()).collect::<Vec<_>>();
        let mut past = vec![];
        let mut first = list(&["hit", "a", "b"]);
        rotate_mix(&mut first, &mut past);
        assert_eq!(ids(&first), ["hit", "a", "b"], "nothing known yet: YouTube's order");
        let mut second = list(&["hit", "c", "a", "d"]);
        rotate_mix(&mut second, &mut past);
        assert_eq!(ids(&second), ["c", "d", "hit", "a"]);
        let mut third = list(&["hit", "b", "e", "c"]);
        rotate_mix(&mut third, &mut past);
        assert_eq!(ids(&third), ["e", "b", "hit", "c"], "new, then oldest, then latest");
        for _ in 0..5 {
            rotate_mix(&mut list(&["x"]), &mut past);
        }
        assert_eq!(past.len(), MIX_HISTORY);
        assert!(is_personal_mix("RDTMAK5uy_x") && !is_personal_mix("RDCLAK5uy_x") && !is_personal_mix(NEW_EPISODES));
    }

    #[test]
    fn video_thumbs() {
        assert_eq!(video_thumb("dQw4w9WgXcQ").as_deref(), Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"));
        assert_eq!(video_thumb("short"), None);
        assert_eq!(video_thumb("bad/char..x"), None);
    }

    #[test]
    fn thumbs() {
        let t = |w| Thumbnail { width: w, height: w, url: format!("u{w}") };
        assert_eq!(pick_thumb(&[t(60), t(120), t(544)]).as_deref(), Some("u120"));
        assert_eq!(pick_thumb(&[t(60), t(48)]).as_deref(), Some("u60"));
        assert_eq!(pick_thumb(&[]), None);
    }
}
