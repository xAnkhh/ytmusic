//! The window: egui, rasterised on the CPU (vendored egui_software_backend: winit + softbuffer).
//! No GPU driver is loaded; that alone saved ~25 MB of private RAM over eframe/glow.
//!
//! Repaint policy (~0 % CPU idle): egui only repaints on input or when asked. We
//! ask when the player's state changes (`on_change`), when a background request finishes, once
//! a second while playing (progress bar), and for short timers (suggestion debounce, notice
//! fade). Nothing animates continuously; minimized = no periodic repaints at all.
//!
//! The UI thread never does network or decode work: API calls run on the tokio runtime thread
//! and come back through a channel.
//!
//! Layout: top bar (back, search, account), left sidebar (search + library), centre page,
//! right queue, bottom player bar. Pages: search results, album, artist, playlist, liked
//! songs, library playlists/albums/artists, history, sign-in.

mod dusk;
mod pages;
mod features;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod updates;
mod signin;
mod theme;
mod widgets;

use crate::api::{AlbumCard, AlbumPage, Api, ApiError, ArtistCard, ArtistPage, HistoryGroup, Like, PlaylistCard, PlaylistPage, SearchAll, Song};
use crate::auth::{CookieJar, Refresher, check_account};
use crate::cache::images::Images;
use crate::player::{AudioStore, ChainRefresher, Command, Player, PlayerConfig, Snapshot, Status};
use crate::stream::ResolverChain;
use crate::tools::Tools;
use egui_software_backend::{SoftwareBackend, SoftwareBackendAppConfiguration};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tracing::{info, warn};

const SUGGEST_DEBOUNCE: Duration = Duration::from_millis(250);
const NOTICE_SECS: f64 = 8.0;
/// Pages kept loaded for Back (older ones are dropped and reloaded if visited again).
const KEEP_PAGES: usize = 12;

/// Set when the app should start again after the window closes (after sign-in / sign-out,
/// so the resolver chain is rebuilt for the new account state).
static RESTART: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Home,
    Search,
    Album(String),
    Artist(String),
    Playlist(String),
    Liked,
    LibPlaylists,
    LibAlbums,
    LibArtists,
    LibPodcasts,
    History,
    SignIn,
}

impl Page {
    fn needs_sign_in(&self) -> bool {
        matches!(self, Page::Liked | Page::LibPlaylists | Page::LibAlbums | Page::LibArtists | Page::LibPodcasts | Page::History)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum Data {
    Album(AlbumPage),
    Artist(ArtistPage),
    Playlist(PlaylistPage),
    Playlists(Vec<PlaylistCard>),
    Albums(Vec<AlbumCard>),
    Artists(Vec<ArtistCard>),
    Podcasts(Vec<PlaylistCard>),
    History(Vec<HistoryGroup>),
}

impl Data {
    /// The songs a page can play (`None` while a long list is still loading).
    fn songs(&self) -> Option<Vec<Song>> {
        match self {
            Data::Album(a) => Some(a.tracks.clone()),
            Data::Artist(a) => Some(a.songs.clone()),
            Data::Playlist(p) if !p.partial => Some(p.tracks.clone()),
            _ => None,
        }
    }
}

pub enum Load {
    Loading,
    Ready(Box<Data>),
    Failed(String),
}

/// What a click asks for; collected while drawing, applied afterwards.
#[derive(Clone, Debug)]
pub enum Action {
    Go(Page),
    /// Play `songs` from `start` (album / playlist / list order).
    PlayList { songs: Vec<Song>, start: usize, shuffle: bool },
    /// One song now, then its radio appended (search results).
    PlayWithRadio(Song),
    PlayNext(Vec<Song>),
    Queue(Vec<Song>),
    Radio(Song),
    Rate(Song, Like),
    AddToPlaylist { playlist: String, name: String, ids: Vec<String> },
    NewPlaylist(Vec<String>),
    /// Ask which playlist these songs (video ids) go to.
    PickPlaylist(Vec<String>),
    /// Load a page's songs and do something with all of them (card menus).
    Bulk { page: Page, what: Bulk },
    RemoveFromPlaylist { playlist: String, video_id: String },
    SaveToLibrary { playlist_id: String, on: bool, page: Page },
    Subscribe { id: String, on: bool },
    RenamePlaylist { id: String, title: String },
    DeletePlaylist { id: String, title: String },
    Reload(Page),
    SignOut,
    SetTheme(theme::ThemeId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bulk {
    From(usize),
    Play,
    Shuffle,
    PlayNext,
    Queue,
    AddToPlaylist,
}

pub enum Dialog {
    AddTo { ids: Vec<String> },
    NewPlaylist { name: String, ids: Vec<String> },
    Rename { id: String, name: String },
    ConfirmDelete { id: String, title: String },
    ConfirmSignOut,
}

enum Event {
    Search { seq: u64, result: Result<SearchAll, ApiError> },
    Suggestions { query: String, list: Vec<String> },
    /// Radio for a song started with "Play": append the rest if the queue is still just it.
    RadioAppend { intent: u64, video_id: String, result: Result<Vec<Song>, ApiError> },
    /// "Start radio": replace the queue.
    RadioReplace { intent: u64, result: Result<Vec<Song>, ApiError> },
    Account(String),
    /// Songs for `Action::Bulk`.
    Bulk { intent: u64, what: Bulk, result: Result<Vec<Song>, ApiError> },
    /// `cached`: the copy saved on disk from an earlier visit (a fresh one follows).
    Loaded { page: Page, result: Result<Data, ApiError>, cached: bool },
    /// A write finished: show `msg`, reload `reload` (if any).
    Done { msg: String, reload: Vec<Page> },
    SignIn(signin::Progress),
    #[cfg(windows)]
    Update(updates::State),
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct AccountCache {
    premium: bool,
}

fn account_cache_path() -> std::path::PathBuf {
    crate::paths::config_dir().join("account.json")
}

pub struct App {
    rt: Handle,
    api: Arc<Api>,
    jar: Arc<CookieJar>,
    refresher: Arc<Refresher>,
    player: Player,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,
    images: Images,
    media: Option<crate::media_keys::MediaKeys>,
    dusk: dusk::Dusk,
    features: features::Features,
    media_tried: bool,
    /// `YTMUSIC_FRAME_STATS`: log per-frame time (measurements only).
    frame_stats: bool,

    page: Page,
    back: Vec<Page>,
    loads: HashMap<Page, Load>,
    /// Like state changed in this session (overrides what pages said).
    likes: HashMap<String, Like>,
    dialog: Option<Dialog>,
    signin: signin::SignInUi,

    query: String,
    last_edit: Option<Instant>,
    suggest_done_for: String,
    suggestions: Vec<String>,
    results: Option<SearchAll>,
    searched_for: String,
    search_seq: u64,
    searching: bool,
    /// A click on a partial page waits for its existing fetch to finish.
    waiting_bulk: Option<(Page, Bulk)>,
    pending_play: Option<tokio::task::JoinHandle<()>>,
    play_id: u64,
    prefetched: bool,
    /// Pages on screen whose fresh copy is loading (Refresh shows "Refreshing…").
    refreshing: std::collections::HashSet<Page>,
    search_error: Option<String>,
    account: String,
    #[cfg(windows)]
    updates: updates::Updates,

    seek_drag: Option<f64>,
    /// Queue row being dragged by its handle, and the row it would drop on.
    queue_drag: Option<usize>,
    queue_drop: Option<usize>,
    /// Volume to restore when un-muting.
    unmute_volume: f32,
    notice: Option<(String, Instant)>,
    last_notice_seq: u64,
    /// `YTMUSIC_DEMO` test switch: page steps run one every few seconds (UI checks without
    /// clicking, e.g. "search:radiohead;album:<id>;liked").
    demo: Vec<String>,
    demo_next: Instant,
}

/// Start everything and run the window until it is closed.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let Some(instance) = instance::acquire() else { return Ok(()) };
    init_logging();
    info!("ytmusic starting");
    crate::paths::clear_tmp();

    // Network runtime: one thread, current-thread scheduler.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let handle = rt.handle().clone();
    // Ending the runtime drops its tasks, so they clean up (kill yt-dlp, delete cookie files).
    let (stop_net, stopped) = tokio::sync::oneshot::channel::<()>();
    let net = std::thread::Builder::new()
        .name("net".into())
        .spawn(move || {
            let _ = rt.block_on(stopped);
            rt.shutdown_timeout(Duration::from_secs(2));
        })
        .expect("net thread");

    let jar = Arc::new(match CookieJar::load_default() {
        Ok(Some(j)) => j,
        Ok(None) => CookieJar::empty_default(),
        Err(e) => {
            warn!("cookie jar unreadable ({e}); running as guest");
            CookieJar::empty_default()
        }
    });
    let signed_in = jar.signed_in();
    // Last known Premium state (re-checked in the background below); signed in → assume
    // Premium until we know, so the quality guard never accepts less than it should.
    let premium = signed_in
        && std::fs::read(account_cache_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<AccountCache>(&b).ok())
            .map(|a| a.premium)
            .unwrap_or(true);
    let tools = Arc::new(Tools::default_location());
    let chain = Arc::new(ResolverChain::standard(signed_in.then(|| jar.clone()), tools, premium));
    let api = Arc::new(Api::new(jar.clone()));
    let store = AudioStore::new(
        AudioStore::default_dir(),
        handle.clone(),
        Arc::new(ChainRefresher(chain.clone())),
        crate::player::store::DEFAULT_CAP_BYTES,
    );

    let settings = SoftwareBackendAppConfiguration::new()
        .viewport_builder(
            egui::ViewportBuilder::default()
                .with_title("ytmusic")
                .with_icon(Arc::new(egui::IconData {
                    rgba: include_bytes!("../../assets/icon64.rgba").to_vec(),
                    width: 64,
                    height: 64,
                }))
                .with_inner_size([1280.0, 780.0])
                .with_min_inner_size([960.0, 600.0]),
        )
        // Primitive caching keeps a full-window canvas plus a raster per primitive: measured +13 MB
        // (+27 MB maximised) for ~0.1 % less CPU at our 1 repaint/s, so it is off.
        // `YTMUSIC_RENDER_CACHE=1` turns it back on for comparisons.
        .caching(std::env::var("YTMUSIC_RENDER_CACHE").is_ok_and(|v| v == "1"));
    let mut parts = Some((handle, chain, store, api, jar));
    let result = egui_software_backend::run_app_with_software_backend(settings, move |egui_ctx: egui::Context| {
        let (handle, chain, store, api, jar) = parts.take().expect("window created once");
        egui_ctx.set_theme(egui::Theme::Dark);
        theme::apply(&egui_ctx, theme::load_saved());
        // Fallback glyphs (CJK, Arabic, ...) from installed system fonts, loaded on demand.
        egui_ctx.add_font_provider(Arc::new(egui_system_font_provider::SystemFontProvider::new()));
        let ctx = egui_ctx.clone();
        let repaint = ctx.clone();
        let player = Player::start(PlayerConfig {
            rt: handle.clone(),
            chain,
            store,
            session_path: Some(crate::player::default_session_path()),
            on_change: Arc::new(move || repaint.request_repaint()),
        });
        // Test switch: resume the remembered session right away (used for measurements).
        if std::env::var_os("YTMUSIC_AUTOPLAY").is_some() {
            player.send(Command::Play);
        }
        let repaint = ctx.clone();
        let refresher = Arc::new(Refresher::new(jar.clone(), Arc::new(move || repaint.request_repaint())));
        api.set_refresher(refresher.clone());
        let mut app = App::new(handle, ctx, api, jar, refresher, player);
        app.startup_tasks();
        app
    });
    let _ = stop_net.send(());
    let _ = net.join();
    crate::paths::clear_tmp();
    result?;
    info!("ytmusic exiting");
    #[cfg(windows)]
    drop(instance);
    #[cfg(windows)]
    if updates::install_on_exit(RESTART.load(Ordering::SeqCst)) {
        return Ok(());
    }
    if RESTART.load(Ordering::SeqCst) {
        if let Ok(exe) = std::env::current_exe() {
            info!("restarting for the new account state");
            let _ = std::process::Command::new(exe).spawn();
        }
    }
    Ok(())
}

pub use crate::logging::init_logging;

pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn random_index(len: usize) -> usize {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() as usize % len.max(1)
}

async fn fetch_page(api: &Api, p: &Page, on_partial: crate::api::OnPartial<'_>) -> Option<Result<Data, ApiError>> {
    Some(match p {
        Page::Album(id) => api.album(id).await.map(Data::Album),
        Page::Artist(id) => api.artist(id).await.map(Data::Artist),
        Page::Playlist(id) => api.playlist(id, on_partial).await.map(Data::Playlist),
        Page::Liked => api.liked_songs(on_partial).await.map(Data::Playlist),
        Page::LibPlaylists => api.library_playlists().await.map(Data::Playlists),
        Page::LibAlbums => api.library_albums().await.map(Data::Albums),
        Page::LibPodcasts => api.library_podcasts().await.map(Data::Podcasts),
        Page::LibArtists => api.library_artists().await.map(Data::Artists),
        Page::History => api.history().await.map(Data::History),
        Page::Home | Page::Search | Page::SignIn => return None,
    })
}

impl App {
    fn new(rt: Handle, ctx: egui::Context, api: Arc<Api>, jar: Arc<CookieJar>, refresher: Arc<Refresher>, player: Player) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        App {
            images: Images::new(rt.clone(), ctx.clone()),
            rt,
            api,
            jar,
            refresher,
            player,
            tx,
            rx,
            ctx,
            media: None,
            dusk: Default::default(),
            features: Default::default(),
            media_tried: false,
            frame_stats: std::env::var_os("YTMUSIC_FRAME_STATS").is_some(),
            page: Page::Home,
            back: Vec::new(),
            loads: HashMap::new(),
            likes: HashMap::new(),
            dialog: None,
            signin: signin::SignInUi::default(),
            query: String::new(),
            last_edit: None,
            suggest_done_for: String::new(),
            suggestions: vec![],
            results: None,
            searched_for: String::new(),
            search_seq: 0,
            searching: false,
            waiting_bulk: None,
            pending_play: None,
            play_id: 0,
            prefetched: false,
            refreshing: Default::default(),
            search_error: None,
            account: "Checking account…".into(),
            #[cfg(windows)]
            updates: Default::default(),
            seek_drag: None,
            queue_drag: None,
            queue_drop: None,
            unmute_volume: 1.0,
            notice: None,
            last_notice_seq: 0,
            demo: std::env::var("YTMUSIC_DEMO").map(|s| s.split(';').rev().map(str::to_string).collect()).unwrap_or_default(),
            demo_next: Instant::now() + Duration::from_secs(4),
        }
    }

    fn startup_tasks(&mut self) {
        #[cfg(windows)]
        self.watch_for_updates();
        // Account / Premium check in the background (and the account name for the top bar).
        let (tx, ctx, jar) = (self.tx.clone(), self.ctx.clone(), self.jar.clone());
        let refresher = self.refresher.clone();
        self.rt.spawn(async move {
            if !jar.signed_in() {
                let _ = tx.send(Event::Account("Not signed in".into()));
                ctx.request_repaint();
                return;
            }
            // Verify the session before launching a browser, including for older cookies.
            let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(12)).build() else { return };
            let label = match check_account(&http, &jar).await {
                Ok(a) => {
                    let _ = std::fs::create_dir_all(crate::paths::config_dir());
                    let _ = std::fs::write(account_cache_path(), serde_json::to_vec(&AccountCache { premium: a.premium }).unwrap());
                    let name = if a.signed_in { crate::auth::account::account_name(&http, &jar).await } else { None };
                    let who = name.map(|n| format!(" as {n}")).unwrap_or_default();
                    match (a.signed_in, a.premium) {
                        (true, true) => format!("Signed in{who} · Premium"),
                        (true, false) => format!("Signed in{who} · free account"),
                        _ => {
                            // Cookies no longer work: try a refresh before asking the user.
                            if refresher.refresh("account check says signed out", Duration::from_secs(600)).await
                                && check_account(&http, &jar).await.is_ok_and(|a| a.signed_in)
                            {
                                "Signed in".into()
                            } else {
                                refresher.needs_sign_in.store(true, Ordering::Relaxed);
                                "Signed out (sign-in needed)".into()
                            }
                        }
                    }
                }
                Err(e) => {
                    warn!("account check failed: {e}");
                    "Signed in (account check failed)".into()
                }
            };
            let _ = tx.send(Event::Account(label));
            ctx.request_repaint();
        });
        // Library playlists, for "Add to playlist" menus.
        if self.api.signed_in() {
            self.load(Page::LibPlaylists);
            self.load(Page::History);
        }
    }

    fn signed_in(&self) -> bool {
        self.jar.signed_in()
    }

    // ----- navigation + loading -------------------------------------------------------------

    fn go(&mut self, p: Page) {
        self.dusk.drawer = None;
        // A podcast episode's "album" is its show, which opens like a playlist.
        let p = match p {
            Page::Album(id) if id.starts_with("MPSP") => Page::Playlist(id),
            p => p,
        };
        if p == self.page {
            if matches!(self.loads.get(&p), Some(Load::Failed(_))) {
                self.load(p);
            }
            return;
        }
        self.back.push(std::mem::replace(&mut self.page, p.clone()));
        if self.back.len() > 40 {
            self.back.remove(0);
        }
        if !matches!(p, Page::Home | Page::Search | Page::SignIn) && !matches!(self.loads.get(&p), Some(Load::Ready(_) | Load::Loading)) {
            self.load(p);
        }
        self.trim_loads();
    }

    fn go_back(&mut self) {
        self.dusk.drawer = None;
        if let Some(p) = self.back.pop() {
            self.page = p.clone();
            if !matches!(p, Page::Home | Page::Search | Page::SignIn) && !self.loads.contains_key(&p) {
                self.load(p);
            }
        }
    }

    /// Drop loaded pages that are neither current, recent in Back, nor the playlist list.
    fn trim_loads(&mut self) {
        if self.loads.len() <= KEEP_PAGES {
            return;
        }
        let keep: Vec<Page> = std::iter::once(self.page.clone())
            .chain([Page::LibPlaylists, Page::History])
            .chain(self.back.iter().rev().take(KEEP_PAGES).cloned())
            .collect();
        self.loads.retain(|p, _| keep.contains(p) || self.waiting_bulk.as_ref().is_some_and(|(w,_)| p == w));
    }

    fn load(&mut self, p: Page) {
        if p.needs_sign_in() && !self.signed_in() {
            self.loads.insert(p, Load::Failed("Sign in to see your library.".into()));
            return;
        }
        // A page already on screen stays there while the fresh copy loads (no spinner flash).
        let showing = matches!(self.loads.get(&p), Some(Load::Ready(_)));
        self.refreshing.insert(p.clone());
        if !showing {
            self.loads.insert(p.clone(), Load::Loading);
        }
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let key = format!("{p:?}");
            let mut shown = showing;
            if !showing {
                let k = key.clone();
                if let Ok(Some(d)) = tokio::task::spawn_blocking(move || crate::cache::pages::read::<Data>(&k)).await {
                    let _ = tx.send(Event::Loaded { page: p.clone(), result: Ok(d), cached: true });
                    ctx.request_repaint();
                    shown = true;
                }
            }
            let t0 = Instant::now();
            // Nothing on screen yet: show the first page of a long list as soon as it's in.
            let partial = |pp: PlaylistPage| {
                let _ = tx.send(Event::Loaded { page: p.clone(), result: Ok(Data::Playlist(pp)), cached: true });
                ctx.request_repaint();
            };
            let on_partial: crate::api::OnPartial<'_> = if shown { None } else { Some(&partial) };
            let Some(result) = fetch_page(&api, &p, on_partial).await else { return };
            tracing::debug!(page = ?p, ok = result.is_ok(), ms = t0.elapsed().as_millis() as u64, "page fetched");
            if let Ok(d) = &result {
                if let Ok(json) = serde_json::to_vec(d) {
                    let _ = tokio::task::spawn_blocking(move || crate::cache::pages::write_raw(&key, &json)).await;
                }
            }
            let _ = tx.send(Event::Loaded { page: p, result, cached: false });
            ctx.request_repaint();
        });
    }

    /// Fetch pages into the disk cache only (nothing kept in memory), one after another,
    /// preferring recent, stale pages and skipping untouched playlists.
    fn prefetch(&mut self, pages: Vec<Page>) {
        let api = self.api.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let pages = tokio::task::spawn_blocking(move || {
                let mut ranked = pages.into_iter().filter_map(|p| {
                    let age = crate::cache::pages::age(&format!("{p:?}"));
                    (p == Page::Liked || age.is_some()).then_some((age, p))
                }).collect::<Vec<_>>();
                ranked.sort_by_key(|(age, _)| *age);
                ranked.into_iter().take(4).filter(|(age, _)| age.is_none_or(|a| a.as_secs() > 3600))
            }).await;
            let Ok(pages) = pages else { return };
            for (_, p) in pages {
                let t0 = Instant::now();
                if let Some(Ok(d)) = fetch_page(&api, &p, None).await {
                    let key = format!("{p:?}");
                    if let Ok(json) = serde_json::to_vec(&d) {
                        let _ = tokio::task::spawn_blocking(move || crate::cache::pages::write_raw(&key, &json)).await;
                    }
                    tracing::debug!(page = ?p, ms = t0.elapsed().as_millis() as u64, "prefetched");
                }
            }
        });
    }

    // ----- search ---------------------------------------------------------------------------

    fn spawn_search(&mut self) {
        let q = self.query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.search_seq += 1;
        self.searching = true;
        self.search_error = None;
        self.suggestions.clear();
        self.suggest_done_for = self.query.clone();
        self.last_edit = None;
        self.searched_for = q.clone();
        if self.page != Page::Search {
            self.go(Page::Search);
        }
        let (api, tx, ctx, seq) = (self.api.clone(), self.tx.clone(), self.ctx.clone(), self.search_seq);
        self.rt.spawn(async move {
            let result = api.search_all(&q).await;
            let _ = tx.send(Event::Search { seq, result });
            ctx.request_repaint();
        });
    }

    fn spawn_suggestions(&mut self) {
        let q = self.query.trim().to_string();
        self.suggest_done_for = self.query.clone();
        if q.is_empty() {
            self.suggestions.clear();
            return;
        }
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            if let Ok(list) = api.suggestions(&q).await {
                let _ = tx.send(Event::Suggestions { query: q, list });
                ctx.request_repaint();
            }
        });
    }

    // ----- actions --------------------------------------------------------------------------

    /// Run an API write in the background; report `ok` (or the error) and reload pages.
    fn write<F, Fut>(&mut self, ok: String, reload: Vec<Page>, f: F)
    where
        F: FnOnce(Arc<Api>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), ApiError>> + Send + 'static,
    {
        if !self.signed_in() {
            self.set_notice("Sign in first (button at the top right).".into());
            return;
        }
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let ev = match f(api).await {
                Ok(()) => Event::Done { msg: ok, reload },
                Err(e) => Event::Done { msg: format!("{e}"), reload },
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
    }

    fn cancel_pending_play(&mut self) {
        if matches!(self.waiting_bulk, Some((_, Bulk::Play | Bulk::Shuffle | Bulk::From(_)))) {
            self.waiting_bulk = None;
        }
        self.play_id = self.play_id.wrapping_add(1);
        if let Some(job) = self.pending_play.take() { job.abort(); }
    }

    fn apply(&mut self, a: Action) {
        let replaces = matches!(&a, Action::PlayList { .. } | Action::PlayWithRadio(_) | Action::Radio(_)
            | Action::Bulk { what: Bulk::From(_) | Bulk::Play | Bulk::Shuffle, .. });
        if replaces {
            self.cancel_pending_play();
        }
        let intent = self.play_id;
        match a {
            Action::Go(p) => self.go(p),
            Action::PlayList { songs, start, shuffle } => {
                if songs.is_empty() {
                    return;
                }
                let items = songs.iter().map(|s| s.to_queue_item()).collect();
                self.player.send(Command::SetQueue { items, start: start.min(songs.len() - 1) });
                self.player.send(Command::SetShuffle(shuffle));
            }
            Action::PlayWithRadio(song) => {
                self.player.send(Command::SetQueue { items: vec![song.to_queue_item()], start: 0 });
                let (api, tx, ctx, id) = (self.api.clone(), self.tx.clone(), self.ctx.clone(), song.video_id.clone());
                let job = self.rt.spawn(async move {
                    let result = api.radio(&id).await;
                    let _ = tx.send(Event::RadioAppend { intent, video_id: id, result });
                    ctx.request_repaint();
                });
                if replaces { self.pending_play = Some(job); }
            }
            Action::PlayNext(s) => {
                let n = s.len();
                self.player.send(Command::PlayNext(s.iter().map(|s| s.to_queue_item()).collect()));
                self.set_notice(if n == 1 { "Playing next.".into() } else { format!("{n} songs play next.") });
            }
            Action::Queue(s) => {
                let n = s.len();
                self.player.send(Command::Append(s.iter().map(|s| s.to_queue_item()).collect()));
                self.set_notice(if n == 1 { "Added to the queue.".into() } else { format!("{n} songs added to the queue.") });
            }
            Action::Radio(song) => {
                let (api, tx, ctx, id) = (self.api.clone(), self.tx.clone(), self.ctx.clone(), song.video_id.clone());
                self.set_notice(format!("Starting radio from \"{}\"…", song.title));
                let job = self.rt.spawn(async move {
                    let result = api.radio(&id).await;
                    let _ = tx.send(Event::RadioReplace { intent, result });
                    ctx.request_repaint();
                });
                if replaces { self.pending_play = Some(job); }
            }
            Action::Rate(song, like) => {
                let prev = self.likes.insert(song.video_id.clone(), like);
                let id = song.video_id.clone();
                let msg = match like {
                    Like::Liked => "Added to Liked music.",
                    Like::Disliked => "Disliked.",
                    Like::Neutral => {
                        if prev == Some(Like::Disliked) {
                            "Dislike removed."
                        } else {
                            "Removed from Liked music."
                        }
                    }
                };
                self.loads.remove(&Page::Liked);
                self.write(msg.into(), vec![], move |api| async move { api.rate_song(&id, like).await });
            }
            Action::AddToPlaylist { playlist, name, ids } => {
                let n = ids.len();
                let reload = vec![Page::Playlist(playlist.clone())];
                let msg = if n == 1 { format!("Added to \"{name}\".") } else { format!("{n} songs added to \"{name}\".") };
                self.write(msg, reload, move |api| async move { api.add_to_playlist(&playlist, &ids).await });
            }
            Action::NewPlaylist(ids) => self.dialog = Some(Dialog::NewPlaylist { name: String::new(), ids }),
            Action::PickPlaylist(ids) => {
                if !self.signed_in() {
                    self.set_notice("Sign in first (button at the top right).".into());
                } else if !ids.is_empty() {
                    self.dialog = Some(Dialog::AddTo { ids });
                }
            }
            Action::Bulk { page, what } => {
                // What's on screen is the previous mix until the new one arrives.
                if matches!(what, Bulk::Play | Bulk::Shuffle) && self.refreshing.contains(&page)
                    && matches!(&page, Page::Playlist(id) if crate::api::is_personal_mix(id)) {
                    if self.waiting_bulk.is_some() {
                        return self.set_notice("Another list action is waiting for the tracks.".into());
                    }
                    self.waiting_bulk = Some((page, what));
                    return self.set_notice("Getting the new mix…".into());
                }
                if let Some(Load::Ready(d)) = self.loads.get(&page) {
                    if let Some(songs) = d.songs() {
                        return self.bulk(what, songs);
                    }
                }
                if matches!(self.loads.get(&page), Some(Load::Loading)) || matches!(self.loads.get(&page), Some(Load::Ready(d)) if matches!(&**d, Data::Playlist(p) if p.partial)) {
                    if self.waiting_bulk.is_some() {
                        return self.set_notice("Another list action is waiting for the tracks.".into());
                    }
                    self.waiting_bulk = Some((page, what));
                    return self.set_notice("Waiting for the full list…".into());
                }
                self.set_notice("Loading songs…".into());
                let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
                let job = self.rt.spawn(async move {
                    let Some(r) = fetch_page(&api, &page, None).await else { return };
                    let _ = tx.send(Event::Bulk { intent, what, result: r.map(|d| d.songs().unwrap_or_default()) });
                    ctx.request_repaint();
                });
                if replaces { self.pending_play = Some(job); }
            }
            Action::RemoveFromPlaylist { playlist, video_id } => {
                let reload = vec![Page::Playlist(playlist.clone())];
                self.write("Removed from the playlist.".into(), reload, move |api| async move {
                    api.remove_from_playlist(&playlist, &video_id).await.map(|_| ())
                });
            }
            Action::SaveToLibrary { playlist_id, on, page } => {
                let msg = if on { "Saved to your library." } else { "Removed from your library." };
                let reload = vec![page, Page::LibAlbums, Page::LibPlaylists, Page::LibPodcasts];
                self.write(msg.into(), reload, move |api| async move {
                    api.rate_playlist(&playlist_id, if on { Like::Liked } else { Like::Neutral }).await
                });
            }
            Action::Subscribe { id, on } => {
                let reload = vec![Page::Artist(id.clone()), Page::LibArtists];
                let msg = if on { "Subscribed." } else { "Unsubscribed." };
                self.write(msg.into(), reload, move |api| async move { api.subscribe_artist(&id, on).await });
            }
            Action::RenamePlaylist { id, title } => self.dialog = Some(Dialog::Rename { id, name: title }),
            Action::DeletePlaylist { id, title } => self.dialog = Some(Dialog::ConfirmDelete { id, title }),
            Action::Reload(p) => self.load(p),
            Action::SignOut => self.dialog = Some(Dialog::ConfirmSignOut),
            Action::SetTheme(id) => {
                self.dusk = Default::default();
                theme::apply(&self.ctx, id);
                theme::save(id);
            }
        }
    }

    fn bulk(&mut self, what: Bulk, songs: Vec<Song>) {
        if songs.is_empty() {
            return self.set_notice("No songs in there.".into());
        }
        match what {
            Bulk::From(start) => self.apply(Action::PlayList { songs, start, shuffle: false }),
            Bulk::Play | Bulk::Shuffle => {
                self.notice = None;
                let shuffle = what == Bulk::Shuffle;
                // Shuffling keeps the starting song in place, so pick that one at random too.
                let start = if shuffle { random_index(songs.len()) } else { 0 };
                self.apply(Action::PlayList { songs, start, shuffle });
            }
            Bulk::PlayNext => self.apply(Action::PlayNext(songs)),
            Bulk::Queue => self.apply(Action::Queue(songs)),
            Bulk::AddToPlaylist => {
                self.notice = None;
                self.apply(Action::PickPlaylist(songs.into_iter().map(|s| s.video_id).collect()));
            }
        }
    }

    fn set_notice(&mut self, s: String) {
        self.notice = Some((s, Instant::now()));
    }

    fn handle_events(&mut self, snap: &Snapshot) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Search { seq, result } => {
                    if seq == self.search_seq {
                        self.searching = false;
                        match result {
                            Ok(r) => {
                                if r.songs.is_empty() && r.albums.is_empty() && r.artists.is_empty() && r.playlists.is_empty() && r.podcasts.is_empty() && r.episodes.is_empty() {
                                    self.search_error = Some("Nothing found.".into());
                                }
                                self.results = Some(r);
                            }
                            Err(e) => self.search_error = Some(format!("Search failed: {e}")),
                        }
                    }
                }
                Event::Suggestions { query, list } => {
                    if query == self.query.trim() {
                        self.suggestions = list;
                    }
                }
                Event::RadioAppend { intent, .. } | Event::RadioReplace { intent, .. }
                | Event::Bulk { intent, what: Bulk::From(_) | Bulk::Play | Bulk::Shuffle, .. } if intent != self.play_id => continue,
                Event::RadioAppend { video_id, result, .. } => match result {
                    Ok(list) => {
                        let still_single = snap.queue.len() == 1 && snap.queue[0].video_id == video_id;
                        if still_single {
                            let rest: Vec<_> = list.iter().filter(|s| s.video_id != video_id).map(|s| s.to_queue_item()).collect();
                            self.player.send(Command::Append(rest));
                        }
                    }
                    Err(e) => warn!("radio for queue failed: {e}"),
                },
                Event::RadioReplace { result, .. } => match result {
                    Ok(list) if !list.is_empty() => {
                        self.player.send(Command::SetQueue { items: list.iter().map(|s| s.to_queue_item()).collect(), start: 0 });
                        self.notice = None;
                    }
                    Ok(_) => self.set_notice("No radio available for this song.".into()),
                    Err(e) => self.set_notice(format!("Radio failed: {e}")),
                },
                Event::Bulk { what, result, .. } => match result {
                    Ok(songs) => self.bulk(what, songs),
                    Err(e) => self.set_notice(format!("Couldn't load the songs: {e}")),
                },
                Event::Account(label) => self.account = label,
                Event::Loaded { page, result, cached } => {
                    if !cached {
                        self.refreshing.remove(&page);
                    }
                    let current = self.loads.get(&page);
                    if cached && !matches!(current, Some(Load::Loading)) {
                        continue; // the fresh copy (or an error) got here first
                    }
                    let l = match result {
                        Ok(d) => {
                            if !cached && page == Page::LibPlaylists && !self.prefetched {
                                self.prefetched = true;
                                let mut list = vec![Page::Liked];
                                if let Data::Playlists(pl) = &d {
                                    list.extend(pl.iter().filter(|c| !c.id.starts_with("RD")).take(200).map(|c| Page::Playlist(c.id.clone())));
                                }
                                list.retain(|p| !self.loads.contains_key(p));
                                self.prefetch(list);
                            }
                            Load::Ready(Box::new(d))
                        }
                        Err(e) if matches!(current, Some(Load::Ready(d)) if !matches!(&**d, Data::Playlist(p) if p.partial)) => {
                            // Keep showing the saved copy; the refresh can try again next visit.
                            warn!(?page, "page refresh failed, showing the saved copy: {e}");
                            let songs = match current {
                                Some(Load::Ready(d)) => d.songs().unwrap_or_default(),
                                _ => vec![],
                            };
                            let mix = matches!(&page, Page::Playlist(id) if crate::api::is_personal_mix(id));
                            if self.waiting_bulk.as_ref().is_some_and(|(p, _)| p == &page) {
                                let (_, what) = self.waiting_bulk.take().unwrap();
                                self.bulk(what, songs);
                            }
                            if mix {
                                self.set_notice("Couldn't refresh the mix. This is the previous one.".into());
                            }
                            continue;
                        }
                        Err(e) => {
                            warn!(?page, "page load failed: {e}");
                            Load::Failed(e.0)
                        }
                    };
                    if !cached && self.waiting_bulk.as_ref().is_some_and(|(p, _)| p == &page) {
                        let (_, what) = self.waiting_bulk.take().unwrap();
                        match &l {
                            Load::Ready(d) => self.bulk(what, d.songs().unwrap_or_default()),
                            _ => self.set_notice("Could not load the full list. No action taken.".into()),
                        }
                    }
                    self.loads.insert(page, l);
                }
                Event::Done { msg, reload } => {
                    self.set_notice(msg);
                    for p in reload {
                        if p == self.page || p == Page::LibPlaylists || self.loads.contains_key(&p) {
                            self.load(p);
                        }
                    }
                }
                Event::SignIn(p) => self.signin.on_progress(p),
                #[cfg(windows)]
                Event::Update(s) => self.on_update(s),
            }
        }
        if snap.notice_seq != self.last_notice_seq {
            self.last_notice_seq = snap.notice_seq;
            if let Some(n) = &snap.notice {
                self.set_notice(n.clone());
            }
        }
    }
}

impl App {
    /// The whole window.
    fn panels(&mut self, ui: &mut egui::Ui, snap: &Snapshot, pos: f64, out: &mut Vec<Action>) {
        if self.features.mini {
            self.mini_player(ui, snap, pos);
            return;
        }
        if theme::current().id == theme::ThemeId::Dusk {
            self.dusk_panels(ui, snap, pos, out);
            self.dialogs(&ui.ctx().clone(), out);
            return;
        }
        // Layout (top to bottom): bar, now playing, [library | page | up next], transport.
        let t = theme::current();
        ui.ctx().layer_painter(egui::LayerId::background()).rect_filled(ui.ctx().content_rect(), 0.0, t.bg);
        let flat = !t.framed;
        let sep = |p: egui::Panel| p.show_separator_line(flat);
        sep(egui::Panel::top("top"))
            .frame(egui::Frame::new().fill(t.bg).inner_margin(egui::Margin { left: 8, right: 8, top: 6, bottom: 4 }))
            .show(ui, |ui| self.top_bar(ui, out));
        sep(egui::Panel::top("hero")).frame(theme::panel_frame(6.0, 8.0, 8.0, 2.0, 4.0)).show(ui, |ui| self.now_playing(ui, snap, out));
        sep(egui::Panel::bottom("player")).frame(theme::panel_frame(4.0, 8.0, 8.0, 4.0, 8.0)).show(ui, |ui| self.player_bar(ui, snap, pos, out));
        sep(egui::Panel::left("nav"))
            .resizable(false)
            .exact_size(230.0)
            .frame(theme::panel_frame(12.0, 8.0, 0.0, 4.0, 4.0))
            .show(ui, |ui| self.sidebar(ui, out));
        sep(egui::Panel::right("queue"))
            .resizable(true)
            .default_size(380.0)
            .min_size(260.0)
            // In a small window the page in the middle keeps most of the room.
            .max_size((ui.ctx().content_rect().width() - 660.0).max(260.0))
            .frame(theme::panel_frame(14.0, 0.0, 8.0, 4.0, 4.0))
            .show(ui, |ui| self.queue_panel(ui, snap, out));
        egui::CentralPanel::default()
            .frame(theme::panel_frame(18.0, 6.0, 6.0, 4.0, 4.0))
            .show(ui, |ui| self.page_ui(ui, snap, out));
        self.dialogs(&ui.ctx().clone(), out);
    }
}

impl egui_software_backend::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, backend: &mut SoftwareBackend) {
        // Media keys need the window handle, which exists once the first frame runs.
        if !self.media_tried {
            self.media_tried = true;
            let hwnd = backend.window().and_then(window_hwnd);
            #[cfg(windows)]
            if let Some(h) = hwnd { self.features.tray = tray::Tray::attach(h, self.player.remote()); }
            match crate::media_keys::MediaKeys::new(hwnd, self.player.remote(), self.ctx.clone()) {
                Ok(m) => self.media = Some(m),
                Err(e) => warn!("{e}"),
            }
        }

        // Measurement switch: log how long the previous frame took to build + rasterise.
        if self.frame_stats {
            backend.set_capture_frame_time(true);
            if let Some(t) = backend.last_frame_time() {
                let px = ui.ctx().content_rect().size() * ui.ctx().pixels_per_point();
                let vp = ui.input(|i| i.viewport().clone());
                info!(us = t.as_micros() as u64, w = px.x as u32, h = px.y as u32, min = ?vp.minimized, max = ?vp.maximized, focused = ?vp.focused, "frame");
            }
        }

        self.images.begin_frame();
        let snap = self.player.snapshot();
        self.handle_events(&snap);
        let pos = self.player.position();
        if let Some(m) = &mut self.media {
            m.update(&snap, pos);
        }
        #[cfg(windows)]
        if updates::relaunch_requested() {
            if let Some(tray) = &self.features.tray {
                tray.close_to_tray(false);
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.signin.restart_requested() {
            RESTART.store(true, Ordering::SeqCst);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Keyboard: Space = play/pause, Alt+Left / mouse back button = Back (when not typing).
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        if !typing && ui.input(|i| i.key_pressed(egui::Key::Space)) {
            self.player.send(Command::PlayPause);
        }
        if ui.input(|i| (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)) || i.pointer.button_pressed(egui::PointerButton::Extra1)) {
            self.go_back();
        }

        let mut actions: Vec<Action> = Vec::new();
        if !self.demo.is_empty() {
            if Instant::now() >= self.demo_next {
                let step = self.demo.pop().unwrap_or_default();
                info!(step, "demo step");
                let (k, v) = step.split_once(':').unwrap_or((step.as_str(), ""));
                match k {
                    "search" => {
                        self.query = v.to_string();
                        self.spawn_search();
                    }
                    "album" => actions.push(Action::Go(Page::Album(v.into()))),
                    "artist" => actions.push(Action::Go(Page::Artist(v.into()))),
                    "playlist" => actions.push(Action::Go(Page::Playlist(v.into()))),
                    "liked" => actions.push(Action::Go(Page::Liked)),
                    "libpl" => actions.push(Action::Go(Page::LibPlaylists)),
                    "libar" => actions.push(Action::Go(Page::LibArtists)),
                    "history" => actions.push(Action::Go(Page::History)),
                    "signin" => actions.push(Action::Go(Page::SignIn)),
                    "play" => self.player.send(Command::Play),
                    // Screenshots: play the open page's songs with the volume at 0.
                    "playpage" => {
                        if let Some(Load::Ready(d)) = self.loads.get(&self.page) {
                            if let Data::Playlist(p) = &**d {
                                self.player.send(Command::SetVolume(0.0));
                                actions.push(Action::PlayList { songs: p.tracks.clone(), start: 0, shuffle: false });
                            }
                        }
                    }
                    "back" => self.go_back(),
                    "reload" => actions.push(Action::Reload(self.page.clone())),
                    _ => {}
                }
                self.demo_next = Instant::now() + Duration::from_secs(8);
            }
            ui.ctx().request_repaint_after(self.demo_next.saturating_duration_since(Instant::now()));
        }
        let page_before = self.page.clone();
        self.panels(ui, &snap, pos, &mut actions);
        self.player_tools(ui.ctx(), &snap, pos);
        let acted = !actions.is_empty();
        for a in actions {
            self.apply(a);
        }
        // State changed during this pass (navigation, queue edits, a page that was
        // already cached): draw once more so the new state shows without waiting for input.
        if acted || self.page != page_before {
            ui.ctx().request_repaint();
        }

        // ----- schedule the next repaint (nothing continuous) -----
        let minimized = ui.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized {
            return;
        }
        if matches!(snap.status, Status::Playing | Status::Loading) {
            // Progress bar: once a second, aligned to the next whole second of the track.
            let frac = 1.0 - pos.fract();
            ui.ctx().request_repaint_after(Duration::from_secs_f64(frac.clamp(0.05, 1.0)));
        }
        if let Some(t) = self.last_edit {
            if self.query != self.suggest_done_for {
                let left = SUGGEST_DEBOUNCE.saturating_sub(t.elapsed());
                if left.is_zero() {
                    self.last_edit = None;
                    self.spawn_suggestions();
                } else {
                    ui.ctx().request_repaint_after(left);
                }
            }
        }
        if let Some((_, t)) = &self.notice {
            let left = NOTICE_SECS - t.elapsed().as_secs_f64();
            if left > 0.0 {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(left));
            } else {
                self.notice = None;
            }
        }
    }
}

#[cfg(windows)]
fn window_hwnd(window: &winit::window::Window) -> Option<*mut std::ffi::c_void> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
        _ => None,
    }
}

#[cfg(not(windows))]
fn window_hwnd(_window: &winit::window::Window) -> Option<*mut std::ffi::c_void> {
    None
}

#[cfg(test)]
mod offscreen;
