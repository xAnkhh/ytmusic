//! Player: queue + download→decode→output pipeline.
//!
//! The UI talks to it through [`Player`]: it sends [`Command`]s and reads a [`Snapshot`] plus
//! [`Player::position`]. `on_change` is called whenever the snapshot changes (the UI uses it to
//! request a repaint); position changes are not signalled (the UI repaints about once a second
//! while playing).

mod engine;
pub mod output;
pub mod queue;
pub mod store;

pub use queue::{Queue, QueueItem, Repeat};
pub use store::{AudioStore, Refresher};

use crate::stream::{AudioFormat, ResolvedStream, ResolverChain};
use engine::{Ctx, Engine, Msg};
use output::OutShared;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;

#[derive(Debug)]
pub enum Command {
    /// Replace the queue and start playing `items[start]`.
    SetQueue { items: Vec<QueueItem>, start: usize },
    Resume(QueueItem, f64),
    Sleep(Option<std::time::Duration>),
    Append(Vec<QueueItem>),
    PlayNext(Vec<QueueItem>),
    Remove(usize),
    Move { from: usize, to: usize },
    Jump(usize),
    PlayPause,
    Play,
    Pause,
    Next,
    /// Restarts the track if more than 3 s in, else goes to the previous one.
    Prev,
    Seek(f64),
    /// Linear gain 0.0..=1.0 (1.0 = untouched samples).
    SetVolume(f32),
    SetShuffle(bool),
    SetRepeat(Repeat),
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
}

/// What is actually playing, for the now-playing panel.
#[derive(Clone, Debug)]
pub struct NowPlaying {
    pub format: AudioFormat,
    /// Resolver unit that produced the stream ("innertube/YTMUSIC", "yt-dlp/auto", "cache").
    pub unit: String,
    /// Below what the account is entitled to (quality guard fallback).
    pub degraded: bool,
    /// Played from the local cache (no network).
    pub from_cache: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub status: Status,
    pub queue: Vec<QueueItem>,
    pub current: Option<usize>,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub volume: f32,
    pub now: Option<NowPlaying>,
    pub duration: Option<f64>,
    /// Short non-blocking message (e.g. a track was skipped). `notice_seq` changes with it.
    pub notice: Option<String>,
    pub notice_seq: u64,
    pub sleep_until: Option<std::time::Instant>,
    pub episodes: Arc<Vec<(QueueItem, Option<f64>)>>,
    pub output_rate: Option<u32>,
}

#[derive(Default)]
pub(crate) struct PosInfo {
    out: Option<Arc<OutShared>>,
    base_secs: f64,
    base_written: u64,
    samples_per_sec: f64,
    duration: Option<f64>,
    /// Shown when nothing is loaded (restored or stopped position).
    idle_position: f64,
}

pub struct Shared {
    snap: Mutex<Snapshot>,
    pos: Mutex<PosInfo>,
}

impl Shared {
    fn position(&self) -> f64 {
        let p = self.pos.lock().unwrap();
        let Some(out) = &p.out else { return p.idle_position };
        let played = out.played.load(Ordering::Relaxed);
        let secs = p.base_secs + played.saturating_sub(p.base_written) as f64 / p.samples_per_sec.max(1.0);
        match p.duration {
            Some(d) => secs.min(d),
            None => secs,
        }
    }

    fn underruns(&self) -> u64 {
        self.pos.lock().unwrap().out.as_ref().map(|o| o.underruns.load(Ordering::Relaxed)).unwrap_or(0)
    }
}

/// Re-resolves through the chain when a media URL dies mid-track.
pub struct ChainRefresher(pub Arc<ResolverChain>);

#[async_trait::async_trait]
impl Refresher for ChainRefresher {
    async fn refresh(&self, video_id: &str) -> Option<ResolvedStream> {
        match self.0.resolve(video_id).await {
            Ok((s, _)) => Some(s),
            Err(e) => {
                tracing::warn!("re-resolve failed: {e}");
                None
            }
        }
    }
}

pub struct PlayerConfig {
    /// Runtime for network work (resolving, downloading).
    pub rt: Handle,
    pub chain: Arc<ResolverChain>,
    pub store: Arc<AudioStore>,
    /// Where queue/position/volume are remembered (None = don't persist).
    pub session_path: Option<PathBuf>,
    pub on_change: Arc<dyn Fn() + Send + Sync>,
}

pub fn default_session_path() -> PathBuf {
    crate::paths::config_dir().join("session.json")
}

pub struct Player {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Player {
    pub fn start(cfg: PlayerConfig) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared { snap: Mutex::new(Snapshot { volume: 1.0, ..Default::default() }), pos: Mutex::new(PosInfo::default()) });
        let ctx = Arc::new(Ctx {
            rt: cfg.rt,
            chain: cfg.chain,
            store: cfg.store,
            shared: shared.clone(),
            on_change: cfg.on_change,
            tx: tx.clone(),
            session_path: cfg.session_path,
        });
        let thread = std::thread::Builder::new()
            .name("player".into())
            .spawn(move || Engine::new(ctx, rx).run())
            .expect("spawn player thread");
        Self { tx, shared, thread: Some(thread) }
    }

    pub fn send(&self, c: Command) {
        let _ = self.tx.send(Msg::Cmd(c));
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snap.lock().unwrap().clone()
    }

    /// Current position in seconds within the current track.
    pub fn position(&self) -> f64 {
        self.shared.position()
    }

    pub fn buffered_ms(&self) -> u64 {
        let p = self.shared.pos.lock().unwrap();
        p.out.as_ref().map_or(0, |o| {
            (o.queued.load(Ordering::Relaxed) as f64 * 1000.0 / p.samples_per_sec.max(1.0)) as u64
        })
    }

    /// Output underruns (audible gaps) since the current output was opened.
    pub fn underruns(&self) -> u64 {
        self.shared.underruns()
    }
}

impl Player {
    /// A cloneable, thread-safe handle for sending commands (media keys etc.).
    pub fn remote(&self) -> PlayerRemote {
        PlayerRemote { tx: self.tx.clone(), shared: self.shared.clone() }
    }
}

#[derive(Clone)]
pub struct PlayerRemote {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl PlayerRemote {
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(Msg::Cmd(c));
    }
    pub fn position(&self) -> f64 {
        self.shared.position()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Portable handoff contains only the public video ID and elapsed seconds.
pub fn handoff(code: &str) -> Option<(QueueItem, f64)> {
    let (id, pos) = code.trim().strip_prefix("ytm:")?.split_once(':')?;
    if id.len() != 11 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)) { return None; }
    let secs = pos.parse::<u32>().ok()?;
    if secs > 604800 { return None; }
    let mut item = QueueItem::new(id);
    item.title = format!("Transferred track ({id})");
    Some((item, secs as f64))
}

#[test]
fn validates_handoff() {
    assert_eq!(handoff("ytm:abcdefghijk:189").unwrap().1, 189.0);
    for bad in ["ytm:abc:1", "ytm:abcdefghij/:0", "ytm:abcdefghijk:NaN", "ytm:abcdefghijk:999999"] {
        assert!(handoff(bad).is_none());
    }
}
