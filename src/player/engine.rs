//! The player engine: one std thread that owns the queue, the decoder and the audio output.
//!
//! - It never waits on the network: resolving and probing a track run on the tokio runtime /
//!   blocking pool and come back as `Msg::Loaded`; before decoding it checks that the bytes are
//!   already on disk (`Download::available_at_reader`).
//! - While playing it wakes every ~40 ms to top up the 0.5 s output buffer; paused or stopped
//!   it blocks on its channel (no CPU).
//! - Track ends: the next track is loaded while the old one's tail is still playing (prefetch
//!   usually makes that instant), and the UI switches to it when its first sample is heard.
//! - Mid-track URL death is handled in the download (same-format re-resolve); if that can't
//!   continue the byte stream, the engine restarts the track at the same position from a new
//!   stream, and only skips the track if that fails too.

use super::output::Output;
use super::queue::{Queue, QueueItem, Repeat};
use super::store::{AudioStore, Download, Failure};
use super::{Command, NowPlaying, Shared, Status};
use crate::stream::{ResolvedStream, ResolverChain};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};
use tokio::runtime::Handle;
use tracing::{info, warn};

/// Decode only when at least this much is downloaded ahead of the reader (symphonia's
/// MediaSourceStream reads up to 64 KiB at a time), so the engine thread never blocks on I/O.
const MIN_AHEAD: u64 = 160 << 10;
const TICK: Duration = Duration::from_millis(40);
const SAVE_EVERY: Duration = Duration::from_secs(15);
const BACKUP_EVERY: Duration = Duration::from_secs(30 * 60);
const RETEST_EVERY: Duration = Duration::from_secs(3600);
/// Prefetched URLs must still be valid for at least this long to be used.
const PREFETCH_MIN_LIFE: Duration = Duration::from_secs(30 * 60);

pub(crate) enum Msg {
    Cmd(Command),
    Loaded { epoch: u64, result: Result<Box<Loaded>, LoadError> },
    Shutdown,
}

pub(crate) enum LoadError {
    /// YouTube can't be reached: keep the song and try again later.
    Offline,
    Failed(String),
}

impl From<String> for LoadError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

pub(crate) struct Loaded {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    rate: u32,
    channels: u16,
    duration: Option<f64>,
    dl: Arc<Download>,
    now: NowPlaying,
    /// Position the first decoded sample corresponds to.
    base_secs: f64,
    /// Samples to drop from the start of the decoded output (accurate seek).
    skip_samples: usize,
}

struct Cur {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    rate: u32,
    channels: u16,
    dl: Arc<Download>,
    uid: u64,
    eof: bool,
    skip_samples: usize,
    /// Restarts after a mid-track failure (to avoid loops).
    recoveries: u32,
}

/// When the UI should switch to the next track (its first sample is queued behind the
/// previous track's tail).
struct PendingSwitch {
    at_played: u64,
    info: TrackInfo,
}

#[derive(Clone)]
struct TrackInfo {
    uid: u64,
    base_secs: f64,
    base_written: u64,
    samples_per_sec: f64,
    duration: Option<f64>,
    now: NowPlaying,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Session {
    #[serde(default)]
    pub episodes: Vec<(QueueItem, Option<f64>)>,
    pub queue: Queue,
    pub position: f64,
    pub volume: f32,
}

pub(crate) struct Ctx {
    pub rt: Handle,
    pub chain: Arc<ResolverChain>,
    pub store: Arc<AudioStore>,
    pub shared: Arc<Shared>,
    pub on_change: Arc<dyn Fn() + Send + Sync>,
    pub tx: Sender<Msg>,
    pub session_path: Option<PathBuf>,
}

pub(crate) struct Engine {
    ctx: Arc<Ctx>,
    rx: Receiver<Msg>,
    queue: Queue,
    out: Option<Output>,
    cur: Option<Cur>,
    epoch: u64,
    paused: bool,
    loading: bool,
    /// Queue ran out; waiting for the last samples to play.
    ending: bool,
    pending: Option<PendingSwitch>,
    waiting: Option<Box<Loaded>>,
    pend: Vec<f32>,
    pend_off: usize,
    volume: f32,
    consecutive_failures: usize,
    /// Offline: when to try the current song again. `loading` stays true meanwhile.
    retry_at: Option<Instant>,
    offline_tries: u32,
    /// Position to start at when playback (re)starts without a loaded track (restored session).
    resume_at: f64,
    episodes: Vec<(QueueItem, Option<f64>)>,
    sleep_until: Option<Instant>,
    prefetch: Arc<Mutex<HashMap<String, ResolvedStream>>>,
    last_save: Instant,
    last_backup: Option<Instant>,
    last_retest: Option<Instant>,
    /// Recovery count carried into the next installed track.
    recoveries_next: u32,
}

fn codecs() -> &'static CodecRegistry {
    static REG: OnceLock<CodecRegistry> = OnceLock::new();
    REG.get_or_init(|| {
        let mut r = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut r);
        r.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
        r
    })
}

impl Engine {
    pub(crate) fn new(ctx: Arc<Ctx>, rx: Receiver<Msg>) -> Self {
        let mut e = Self {
            ctx,
            rx,
            queue: Queue::default(),
            out: None,
            cur: None,
            epoch: 0,
            paused: false,
            loading: false,
            ending: false,
            pending: None,
            waiting: None,
            pend: Vec::new(),
            pend_off: 0,
            volume: 1.0,
            consecutive_failures: 0,
            retry_at: None,
            offline_tries: 0,
            resume_at: 0.0,
            episodes: Vec::new(),
            sleep_until: None,
            prefetch: Arc::new(Mutex::new(HashMap::new())),
            last_save: Instant::now(),
            last_backup: None,
            last_retest: None,
            recoveries_next: 0,
        };
        e.restore();
        e
    }

    // ----- session persistence ----------------------------------------------------------------

    fn restore(&mut self) {
        let Some(p) = &self.ctx.session_path else { return };
        match read_session(p) {
            Some(s) => {
                self.episodes = s.episodes;
                self.episodes.truncate(256);
                self.ctx.shared.snap.lock().unwrap().episodes = Arc::new(self.episodes.clone());
                self.queue = s.queue;
                self.volume = s.volume.clamp(0.0, 1.0);
                self.resume_at = s.position.max(0.0);
                info!(items = self.queue.len(), position = self.resume_at, "restored session");
            }
            None => return,
        }
        let mut s = self.ctx.shared.snap.lock().unwrap();
        s.volume = self.volume;
        drop(s);
        let mut p = self.ctx.shared.pos.lock().unwrap();
        p.idle_position = self.resume_at;
        drop(p);
        self.publish_queue();
    }

    fn bookmark(&mut self, finished: bool) {
        if self.cur.is_none() || self.pending.is_some() { return; }
        let Some(item) = self.queue.current_item().filter(|i| i.is_podcast()) else { return };
        let pos = self.ctx.shared.position();
        if !finished && pos < 1.0 { return; }
        remember(&mut self.episodes, item.clone(), (!finished).then_some(pos));
        self.ctx.shared.snap.lock().unwrap().episodes = Arc::new(self.episodes.clone());
    }

    fn save(&mut self) {
        self.bookmark(false);
        self.last_save = Instant::now();
        let Some(p) = &self.ctx.session_path else { return };
        let position = if self.cur.is_some() || self.pending.is_some() { self.ctx.shared.position() } else { self.resume_at };
        let s = Session { episodes: self.episodes.clone(), queue: self.queue.clone(), position, volume: self.volume };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = p.with_extension("json.tmp");
        let data = match serde_json::to_vec(&s) {
            Ok(d) => d,
            Err(e) => {
                warn!("could not save playback session: {e}");
                return;
            }
        };
        if let Err(e) = std::fs::write(&tmp, &data).and_then(|_| std::fs::rename(&tmp, p)) {
            warn!(kind = ?e.kind(), "could not save playback session");
            return;
        }
        let worth_keeping = !self.queue.is_empty() || !self.episodes.is_empty();
        if worth_keeping && self.last_backup.is_none_or(|t| t.elapsed() >= BACKUP_EVERY) {
            self.last_backup = Some(Instant::now());
            let bak = backup_of(p);
            self.ctx.rt.spawn_blocking(move || {
                if let Err(e) = write_synced(&bak, &data) {
                    warn!(kind = ?e.kind(), "could not back up playback session");
                }
            });
        }
    }

    /// Offline: keep the current song and its position, and try again with growing delays.
    fn hold_offline(&mut self) {
        let delay = Duration::from_secs((2u64 << self.offline_tries.min(5)).min(60));
        if self.offline_tries == 0 {
            self.set_notice("You're offline. Playback continues when the connection is back.".into());
        }
        self.offline_tries += 1;
        self.loading = true;
        self.retry_at = Some(Instant::now() + delay);
        info!(delay_s = delay.as_secs(), "offline; holding the current song");
        self.save();
    }

    fn pump_offline(&mut self, at: Instant) -> Option<Duration> {
        // Once the previous song's tail has played, let go of the audio device: an open one
        // keeps the PC awake.
        if self.pending.is_none() && self.out.as_ref().is_some_and(|o| o.buffered() == 0) {
            self.out = None;
            self.clear_now();
            self.publish_queue();
        }
        let left = at.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.start_current_inner(self.resume_at, false, None, self.recoveries_next, false);
            return Some(TICK);
        }
        Some(if self.out.is_some() { TICK.min(left) } else { left })
    }

    // ----- shared state -----------------------------------------------------------------------

    fn notify(&self) {
        (self.ctx.on_change)();
    }

    fn publish_queue(&self) {
        for it in self.queue.items().iter().filter(|i| i.is_podcast()) {
            self.ctx.chain.note_podcast_episode(&it.video_id);
        }
        let mut s = self.ctx.shared.snap.lock().unwrap();
        s.queue = self.queue.items().to_vec();
        s.shuffle = self.queue.shuffle();
        s.repeat = self.queue.repeat();
        // While a switch is pending, the UI still shows the old track as current.
        if self.pending.is_none() {
            s.current = self.queue.current();
        }
        drop(s);
        self.notify();
    }

    fn set_status(&self, st: Status) {
        let mut s = self.ctx.shared.snap.lock().unwrap();
        if s.status != st {
            s.status = st;
            drop(s);
            self.notify();
        }
    }

    fn set_notice(&self, msg: String) {
        let mut s = self.ctx.shared.snap.lock().unwrap();
        s.notice = Some(msg);
        s.notice_seq += 1;
        drop(s);
        self.notify();
    }

    /// Make `info` the track the UI shows.
    fn show_track(&mut self, info: TrackInfo) {
        let out_sh = self.out.as_ref().map(|o| o.shared.clone());
        {
            let mut p = self.ctx.shared.pos.lock().unwrap();
            p.out = out_sh;
            p.base_secs = info.base_secs;
            p.base_written = info.base_written;
            p.samples_per_sec = info.samples_per_sec;
            p.duration = info.duration;
        }
        let mut s = self.ctx.shared.snap.lock().unwrap();
        s.current = self.queue.items().iter().position(|i| i.uid == info.uid);
        s.output_rate = self.out.as_ref().map(|o| o.rate);
        s.now = Some(info.now);
        s.duration = info.duration;
        drop(s);
        self.notify();
    }

    fn clear_now(&mut self) {
        let mut p = self.ctx.shared.pos.lock().unwrap();
        p.out = None;
        p.idle_position = self.resume_at;
        drop(p);
        let mut s = self.ctx.shared.snap.lock().unwrap();
        s.output_rate = None;
        s.now = None;
        drop(s);
        self.notify();
    }

    // ----- main loop --------------------------------------------------------------------------

    pub(crate) fn run(mut self) {
        loop {
            let mut wait = self.pump();
            if let Some(end) = self.sleep_until {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.command(Command::Sleep(None));
                    self.command(Command::Pause);
                    continue;
                }
                wait = Some(wait.unwrap_or(left).min(left));
            }
            let msg = match wait {
                Some(d) => match self.rx.recv_timeout(d) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match self.rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => break,
                },
            };
            if let Some(m) = msg {
                if !self.handle(m) {
                    break;
                }
                // Handle anything else already queued before decoding again.
                loop {
                    match self.rx.try_recv() {
                        Ok(m) => {
                            if !self.handle(m) {
                                self.shutdown();
                                return;
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            self.shutdown();
                            return;
                        }
                    }
                }
            }
            if !self.paused && self.cur.is_some() && self.last_save.elapsed() >= SAVE_EVERY {
                self.save();
            }
        }
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if self.cur.is_some() {
            self.resume_at = self.ctx.shared.position();
        }
        self.save();
        self.cur = None;
        self.out = None;
        self.ctx.store.retain(&[]);
    }

    /// Returns how long to wait for the next message (None = until one arrives).
    fn pump(&mut self) -> Option<Duration> {
        #[cfg(windows)]
        if !self.paused && self.pending.is_none() && self.cur.is_some()
            && self.out.as_mut().is_some_and(Output::route_changed) {
            let pos = self.ctx.shared.position();
            self.out = None;
            self.start_current_inner(pos, true, None, 0, false);
            return Some(TICK);
        }
        // Device lost (unplugged, driver reset): reopen and continue where we were.
        if self.out.as_ref().is_some_and(|o| o.shared.broken.load(std::sync::atomic::Ordering::Relaxed)) {
            warn!("audio output lost; reopening");
            let pos = self.ctx.shared.position();
            let (rate, ch) = {
                let o = self.out.as_ref().unwrap();
                (o.rate, o.channels)
            };
            self.out = None;
            match Output::new(rate, ch, self.volume) {
                Ok(o) => {
                    self.out = Some(o);
                    if self.cur.is_some() {
                        self.start_current_inner(pos, true, None, 0, false);
                        return Some(TICK);
                    }
                }
                Err(e) => {
                    warn!("{e}");
                    self.set_notice(format!("Audio output unavailable: {e}"));
                    self.stop();
                    return None;
                }
            }
        }

        if let Some(p) = &self.pending {
            if self.out.as_ref().is_some_and(|o| o.played() >= p.at_played) {
                let p = self.pending.take().unwrap();
                self.show_track(p.info);
            }
        }

        if let Some(w) = self.waiting.take() {
            if self.out.as_ref().is_none_or(|o| o.buffered() == 0) {
                self.install(w, true);
            } else {
                self.waiting = Some(w);
                return Some(TICK);
            }
        }

        if self.ending {
            if self.out.as_ref().is_none_or(|o| o.buffered() == 0) {
                self.ending = false;
                if let Some(o) = &mut self.out {
                    o.pause();
                }
                self.set_status(Status::Stopped);
                self.clear_now();
                return None;
            }
            return Some(TICK);
        }

        if let Some(at) = self.retry_at.filter(|_| !self.paused) {
            return self.pump_offline(at);
        }

        if self.paused || self.cur.is_none() {
            return if self.pending.is_some() && !self.paused { Some(TICK) } else { None };
        }

        // Decode until the output buffer is full or data runs short.
        loop {
            let Some(out) = self.out.as_mut() else { return None };
            let cur = self.cur.as_mut().unwrap();
            if self.pend_off < self.pend.len() {
                let mut from = self.pend_off;
                if cur.skip_samples > 0 {
                    let s = cur.skip_samples.min(self.pend.len() - from);
                    cur.skip_samples -= s;
                    from += s;
                    self.pend_off = from;
                    continue;
                }
                let w = out.write(&self.pend[from..]);
                self.pend_off += w;
                if w > 0 {
                    // Count underruns only once real audio has been queued.
                    out.shared.expecting.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if self.pend_off < self.pend.len() {
                    return Some(TICK); // output full
                }
                continue;
            }
            if cur.eof {
                return self.track_ended();
            }
            if cur.dl.available_at_reader() < MIN_AHEAD {
                if cur.dl.failure().is_some() {
                    return self.mid_track_failure(None);
                }
                return Some(TICK); // waiting for the download
            }
            let packet = match cur.reader.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    cur.eof = true;
                    continue;
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof && cur.dl.failure().is_none() => {
                    cur.eof = true;
                    continue;
                }
                Err(e) => return self.mid_track_failure(Some(e.to_string())),
            };
            if packet.track_id != cur.track_id {
                continue;
            }
            match cur.decoder.decode(&packet) {
                Ok(buf) => {
                    buf.copy_to_vec_interleaved(&mut self.pend);
                    self.pend_off = 0;
                }
                Err(SymError::DecodeError(e)) => {
                    warn!("decode error (packet skipped): {e}");
                }
                Err(SymError::ResetRequired) => cur.decoder.reset(),
                Err(e) => return self.mid_track_failure(Some(e.to_string())),
            }
        }
    }

    fn track_ended(&mut self) -> Option<Duration> {
        self.bookmark(true);
        if let Some(o) = &self.out {
            o.shared.expecting.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        self.cur = None;
        self.resume_at = 0.0;
        match self.queue.advance(true) {
            Some(_) => {
                self.start_current(0.0, false, None);
                Some(TICK)
            }
            None => {
                self.ending = true;
                self.save();
                Some(TICK)
            }
        }
    }

    /// The stream broke mid-track and the download couldn't continue it by itself.
    fn mid_track_failure(&mut self, err: Option<String>) -> Option<Duration> {
        let cur = self.cur.as_ref().unwrap();
        let failure = cur.dl.failure();
        // Position just after the audio already handed to the output.
        let written_pos = {
            let p = self.ctx.shared.pos.lock().unwrap();
            let out_written = self.out.as_ref().map(|o| o.written).unwrap_or(0);
            if self.pending.is_none() {
                p.base_secs + (out_written.saturating_sub(p.base_written)) as f64 / p.samples_per_sec.max(1.0)
            } else {
                0.0
            }
        };
        let item_title = self.queue.items().iter().find(|i| i.uid == cur.uid).map(|i| i.title.clone()).unwrap_or_default();
        warn!(video_id = %cur.dl.video_id, error = ?err, failure = ?failure, at = written_pos, "playback interrupted");
        if cur.recoveries >= 2 {
            self.set_notice(format!("Couldn't keep playing \"{item_title}\"; skipped"));
            return self.skip_failed();
        }
        let recoveries = cur.recoveries + 1;
        let forced = match failure {
            Some(Failure::Replaced(s)) => Some(*s),
            _ => None,
        };
        self.cur = None;
        self.start_current_inner(written_pos, false, forced, recoveries, true);
        Some(TICK)
    }

    fn skip_failed(&mut self) -> Option<Duration> {
        self.cur = None;
        self.consecutive_failures += 1;
        if self.consecutive_failures >= self.queue.len().max(1) {
            self.set_notice("Nothing in the queue could be played. Details are in the log.".into());
            self.stop();
            return None;
        }
        match self.queue.advance(false) {
            Some(_) => {
                self.start_current(0.0, false, None);
                Some(TICK)
            }
            None => {
                self.stop();
                None
            }
        }
    }

    // ----- commands ---------------------------------------------------------------------------

    fn handle(&mut self, m: Msg) -> bool {
        match m {
            Msg::Shutdown => return false,
            Msg::Loaded { epoch, result } => {
                if epoch != self.epoch {
                    return true; // superseded
                }
                self.loading = false;
                match result {
                    Ok(l) => {
                        let needs_new_output = self.out.as_ref().is_none_or(|o| o.rate != l.rate || o.channels != l.channels);
                        if needs_new_output && self.out.as_ref().is_some_and(|o| o.buffered() > 0) {
                            // Let the previous track's tail finish before switching sample rate.
                            self.waiting = Some(l);
                        } else {
                            self.install(l, false);
                        }
                    }
                    Err(LoadError::Offline) => self.hold_offline(),
                    Err(LoadError::Failed(e)) => {
                        let title = self.queue.current_item().map(|i| i.title.clone()).unwrap_or_default();
                        warn!(error = %e, "could not start track");
                        self.set_notice(format!("Couldn't play \"{title}\"; skipped"));
                        self.skip_failed();
                    }
                }
            }
            Msg::Cmd(c) => self.command(c),
        }
        true
    }

    fn command(&mut self, c: Command) {
        if matches!(&c, Command::SetQueue { .. } | Command::Resume(..) | Command::Next |
            Command::Prev | Command::Jump(_) | Command::Remove(_) | Command::Stop) {
            self.bookmark(false);
        }
        match c {
            Command::Sleep(duration) => {
                self.sleep_until = duration.and_then(|d| Instant::now().checked_add(d));
                self.ctx.shared.snap.lock().unwrap().sleep_until = self.sleep_until;
                self.notify();
            }
            Command::Resume(item, at) => {
                if !at.is_finite() || !(0.0..=604800.0).contains(&at) { return; }
                self.queue.set(vec![item], 0);
                self.paused = false;
                self.consecutive_failures = 0;
                self.start_current_inner(at, true, None, 0, false);
                self.save();
            }
            Command::SetQueue { items, start } => {
                self.queue.set(items, start);
                self.consecutive_failures = 0;
                self.paused = false;
                self.publish_queue();
                if self.queue.current().is_some() {
                    self.start_current(0.0, true, None);
                } else {
                    self.stop();
                }
                self.save();
            }
            Command::Append(items) => {
                self.queue.append(items);
                self.publish_queue();
                self.refresh_prefetch();
                self.save();
            }
            Command::PlayNext(items) => {
                self.queue.play_next(items);
                self.publish_queue();
                self.refresh_prefetch();
                self.save();
            }
            Command::Remove(i) => {
                let was_current = self.queue.remove(i);
                self.publish_queue();
                if was_current {
                    if self.queue.current().is_some() && (self.cur.is_some() || self.loading) {
                        self.start_current(0.0, true, None);
                    } else {
                        self.stop();
                    }
                }
                self.refresh_prefetch();
                self.save();
            }
            Command::Move { from, to } => {
                self.queue.move_item(from, to);
                self.publish_queue();
                self.refresh_prefetch();
                self.save();
            }
            Command::Jump(i) => {
                if self.queue.jump(i) {
                    self.paused = false;
                    self.consecutive_failures = 0;
                    self.publish_queue();
                    self.start_current(0.0, true, None);
                }
            }
            Command::PlayPause => {
                if self.paused || (self.cur.is_none() && !self.loading) {
                    self.command(Command::Play)
                } else {
                    self.command(Command::Pause)
                }
            }
            Command::Play => {
                if self.cur.is_some() || self.loading {
                    if self.paused {
                        self.paused = false;
                        self.retry_at = self.retry_at.map(|_| Instant::now());
                        if let Some(o) = &mut self.out {
                            o.play();
                        }
                        self.set_status(if self.loading { Status::Loading } else { Status::Playing });
                    }
                } else if self.queue.current().is_some() {
                    self.paused = false;
                    let at = self.resume_at;
                    self.start_current(at, true, None);
                }
            }
            Command::Pause => {
                if (self.cur.is_some() || self.loading) && !self.paused {
                    self.paused = true;
                    if let Some(o) = &mut self.out {
                        o.pause();
                    }
                    self.set_status(Status::Paused);
                    self.save();
                }
            }
            Command::Next => {
                if self.queue.advance(false).is_some() {
                    self.consecutive_failures = 0;
                    self.publish_queue();
                    self.start_current(0.0, true, None);
                }
            }
            Command::Prev => {
                let pos = if self.cur.is_some() { self.ctx.shared.position() } else { self.resume_at };
                if pos > 3.0 || self.queue.current() == Some(0) && self.queue.repeat() != Repeat::All {
                    if self.cur.is_some() {
                        self.seek(0.0);
                    } else {
                        self.resume_at = 0.0;
                        self.start_current(0.0, true, None);
                    }
                } else if self.queue.back().is_some() {
                    self.publish_queue();
                    self.start_current(0.0, true, None);
                }
            }
            Command::Seek(secs) => {
                if self.cur.is_some() {
                    self.seek(secs.max(0.0));
                } else {
                    self.resume_at = secs.max(0.0);
                    self.ctx.shared.pos.lock().unwrap().idle_position = self.resume_at;
                    self.notify();
                }
            }
            Command::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                if let Some(o) = &self.out {
                    o.shared.set_volume(self.volume);
                }
                self.ctx.shared.snap.lock().unwrap().volume = self.volume;
                self.notify();
            }
            Command::SetShuffle(on) => {
                self.queue.set_shuffle(on);
                self.publish_queue();
                self.refresh_prefetch();
                self.save();
            }
            Command::SetRepeat(r) => {
                self.queue.set_repeat(r);
                self.publish_queue();
                self.refresh_prefetch();
                self.save();
            }
            Command::Stop => {
                self.stop();
                self.save();
            }
        }
    }

    fn stop(&mut self) {
        if self.cur.is_some() {
            self.resume_at = self.ctx.shared.position();
        }
        self.epoch += 1;
        self.cur = None;
        self.retry_at = None;
        self.loading = false;
        self.waiting = None;
        self.pending = None;
        self.ending = false;
        self.pend.clear();
        self.pend_off = 0;
        if let Some(o) = &mut self.out {
            o.shared.expecting.store(false, std::sync::atomic::Ordering::Relaxed);
            o.flush();
            o.pause();
        }
        // Release the audio device entirely while stopped.
        self.out = None;
        self.set_status(Status::Stopped);
        self.clear_now();
        self.ctx.store.retain(&[]);
    }

    fn seek(&mut self, secs: f64) {
        let Some(cur) = self.cur.as_mut() else { return };
        let Some(out) = self.out.as_mut() else { return };
        out.flush();
        self.pend.clear();
        self.pend_off = 0;
        let Some(time) = Time::try_from_secs_f64(secs) else { return };
        match cur.reader.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(cur.track_id) }) {
            Ok(to) => {
                cur.decoder.reset();
                cur.eof = false;
                let (actual, required) = match cur.time_base {
                    Some(tb) => (tb.calc_time_saturating(to.actual_ts).as_secs_f64(), tb.calc_time_saturating(to.required_ts).as_secs_f64()),
                    None => (secs, secs),
                };
                cur.skip_samples = (((required - actual).max(0.0)) * cur.rate as f64) as usize * cur.channels as usize;
                let base = required.max(actual);
                self.pending = None;
                let mut p = self.ctx.shared.pos.lock().unwrap();
                p.base_secs = base;
                p.base_written = out.written;
                drop(p);
                self.notify();
            }
            Err(e) => {
                // Past the end (or a broken index): treat as the end of the track.
                warn!(secs, error = %e, "seek failed");
                cur.eof = true;
            }
        }
    }

    // ----- loading ----------------------------------------------------------------------------

    fn start_current(&mut self, at: f64, user: bool, forced: Option<ResolvedStream>) {
        let at = if at == 0.0 && forced.is_none() {
            self.queue.current_item().filter(|item| item.is_podcast())
                .and_then(|item| self.episodes.iter().find(|(q, _)| q.video_id == item.video_id))
                .and_then(|(_, pos)| *pos).unwrap_or_default()
        } else { at };
        self.start_current_inner(at, user, forced, 0, false);
    }

    /// Load the queue's current item. `user`: drop what's buffered (skip/jump) instead of
    /// letting it play out. `refresh`: skip caches and prefetched URLs (recovery).
    fn start_current_inner(&mut self, at: f64, user: bool, forced: Option<ResolvedStream>, recoveries: u32, refresh: bool) {
        let Some(item) = self.queue.current_item().cloned() else {
            self.stop();
            return;
        };
        self.resume_at = at;
        self.epoch += 1;
        let epoch = self.epoch;
        self.cur = None;
        self.waiting = None;
        self.ending = false;
        self.loading = true;
        self.retry_at = None;
        self.pend.clear();
        self.pend_off = 0;
        if user {
            self.offline_tries = 0;
            self.pending = None;
            if let Some(o) = &mut self.out {
                o.shared.expecting.store(false, std::sync::atomic::Ordering::Relaxed);
                o.flush();
            }
            self.publish_queue();
        }
        if !self.paused {
            self.set_status(Status::Loading);
        }
        let ctx = self.ctx.clone();
        let prefetch = self.prefetch.clone();
        self.recoveries_next = recoveries;
        self.ctx.rt.spawn(async move {
            let result = load(&ctx, &prefetch, &item, at, forced, refresh).await;
            let _ = ctx.tx.send(Msg::Loaded { epoch, result: result.map(Box::new) });
        });
    }

    fn install(&mut self, l: Box<Loaded>, drained: bool) {
        let item_uid = self.queue.current_item().map(|i| i.uid).unwrap_or(0);
        let needs_new = self.out.as_ref().is_none_or(|o| o.rate != l.rate || o.channels != l.channels);
        if needs_new {
            self.out = None;
            match Output::new(l.rate, l.channels, self.volume) {
                Ok(o) => self.out = Some(o),
                Err(e) => {
                    warn!("{e}");
                    self.set_notice(format!("Audio output unavailable: {e}"));
                    self.stop();
                    return;
                }
            }
        }
        let out = self.out.as_mut().unwrap();
        let info = TrackInfo {
            uid: item_uid,
            base_secs: l.base_secs,
            base_written: out.written,
            samples_per_sec: l.rate as f64 * l.channels as f64,
            duration: l.duration,
            now: l.now.clone(),
        };
        let at_played = out.written;
        let immediate = needs_new || drained || out.buffered() == 0;
        if !self.paused {
            out.play();
        }
        info!(
            video_id = %l.dl.video_id,
            format = %l.now.format.describe(),
            unit = %l.now.unit,
            degraded = l.now.degraded,
            from_cache = l.now.from_cache,
            at = l.base_secs,
            "playing"
        );
        self.cur = Some(Cur {
            reader: l.reader,
            decoder: l.decoder,
            track_id: l.track_id,
            time_base: l.time_base,
            rate: l.rate,
            channels: l.channels,
            dl: l.dl,
            uid: item_uid,
            eof: false,
            skip_samples: l.skip_samples,
            recoveries: self.recoveries_next,
        });
        self.recoveries_next = 0;
        self.offline_tries = 0;
        self.consecutive_failures = 0;
        self.resume_at = 0.0;
        if immediate {
            self.pending = None;
            self.show_track(info);
        } else {
            self.pending = Some(PendingSwitch { at_played, info });
        }
        self.set_status(if self.paused { Status::Paused } else { Status::Playing });
        self.refresh_prefetch();
        self.maybe_retest();
        self.save();
    }

    /// Resolve (and start downloading) the next tracks so a track change needs no network,
    /// and cancel downloads nobody needs any more.
    fn refresh_prefetch(&mut self) {
        let upcoming: Vec<QueueItem> = self.queue.upcoming(2).into_iter().cloned().collect();
        let mut keep: Vec<String> = self.cur.iter().map(|c| c.dl.key.clone()).collect();
        {
            let mut pf = self.prefetch.lock().unwrap();
            pf.retain(|id, s| upcoming.iter().any(|u| &u.video_id == id) && fresh(s));
            if let Some(first) = upcoming.first() {
                if let Some(s) = pf.get(&first.video_id) {
                    keep.push(AudioStore::key_of(&s.video_id, s.format.itag));
                }
            }
        }
        self.ctx.store.retain(&keep);
        for (i, item) in upcoming.into_iter().enumerate() {
            let entitled = self.ctx.chain.entitled_for(&item.video_id);
            if self.ctx.store.cached(&item.video_id).is_some_and(|c| c.format.tier() >= entitled) {
                continue;
            }
            let ctx = self.ctx.clone();
            let pf = self.prefetch.clone();
            // Episodes are long (150 MB is common): don't fetch one that may never be played.
            let download = i == 0 && !item.is_podcast();
            self.ctx.rt.spawn(async move {
                let have = pf.lock().unwrap().get(&item.video_id).cloned();
                let s = match have {
                    Some(s) => s,
                    None => match ctx.chain.resolve(&item.video_id).await {
                        Ok((s, _)) => {
                            pf.lock().unwrap().insert(item.video_id.clone(), s.clone());
                            s
                        }
                        Err(e) => {
                            warn!(video_id = %item.video_id, "prefetch resolve failed: {e}");
                            return;
                        }
                    },
                };
                if download {
                    if let Err(e) = ctx.store.open(&s).await {
                        warn!(video_id = %item.video_id, "prefetch download: {e}");
                    }
                }
            });
        }
    }

    /// Background retest of resolver units that failed earlier (hourly / at start).
    fn maybe_retest(&mut self) {
        if self.last_retest.is_some_and(|t| t.elapsed() < RETEST_EVERY) {
            return;
        }
        self.last_retest = Some(Instant::now());
        let Some(id) = self.cur.as_ref().map(|c| c.dl.video_id.clone()) else { return };
        let chain = self.ctx.chain.clone();
        self.ctx.rt.spawn(async move {
            let r = chain.retest(&id).await;
            if !r.is_empty() {
                info!("resolver retest: {}", r.iter().map(|a| a.to_string()).collect::<Vec<_>>().join("; "));
            }
        });
    }
}

fn fresh(s: &ResolvedStream) -> bool {
    s.expires_at.is_none_or(|e| e > SystemTime::now() + PREFETCH_MIN_LIFE)
}

/// Resolve + open + probe one track (runs on the tokio runtime; probing on the blocking pool).
async fn load(
    ctx: &Ctx,
    prefetch: &Mutex<HashMap<String, ResolvedStream>>,
    item: &QueueItem,
    at: f64,
    forced: Option<ResolvedStream>,
    refresh: bool,
) -> Result<Loaded, LoadError> {
    let entitled = ctx.chain.entitled_for(&item.video_id);
    let mut forced = forced;
    let mut refreshed = refresh;
    for _attempt in 0..3 {
        let (dl, now) = if let Some(s) = forced.take() {
            let dl = ctx.store.open(&s).await?;
            (dl, NowPlaying { format: s.format.clone(), unit: s.unit(), degraded: s.degraded, from_cache: false })
        } else if let Some(c) = (!refreshed).then(|| ctx.store.cached(&item.video_id)).flatten().filter(|c| c.format.tier() >= entitled) {
            let dl = ctx.store.open_cached(&item.video_id, &c);
            (dl, NowPlaying { format: c.format, unit: "cache".into(), degraded: false, from_cache: true })
        } else {
            let pre = if refreshed { None } else { prefetch.lock().unwrap().remove(&item.video_id).filter(fresh) };
            let s = match pre {
                Some(s) => s,
                None => ctx.chain.resolve(&item.video_id).await.map(|(s, _)| s).map_err(|e| {
                    if e.offline { LoadError::Offline } else { LoadError::Failed(e.to_string()) }
                })?,
            };
            let dl = ctx.store.open(&s).await?;
            let from_cache = dl.is_complete();
            (dl, NowPlaying { format: s.format.clone(), unit: s.unit(), degraded: s.degraded, from_cache })
        };
        let dl2 = dl.clone();
        let probed = tokio::task::spawn_blocking(move || probe(dl2, at)).await.map_err(|e| e.to_string())?;
        match probed {
            Ok(mut l) => {
                l.now = now;
                return Ok(l);
            }
            Err(e) => {
                warn!(video_id = %item.video_id, error = %e, failure = ?dl.failure(), "opening stream failed");
                match dl.failure() {
                    Some(Failure::Replaced(s)) => forced = Some(*s),
                    _ if !refreshed => refreshed = true,
                    _ => return Err(e.into()),
                }
            }
        }
    }
    Err(LoadError::Failed("gave up after 3 attempts".into()))
}

/// Probe the container, make the decoder and seek to `at` (blocking; reads may wait for the
/// download).
fn probe(dl: Arc<Download>, at: f64) -> Result<Loaded, String> {
    let reader = dl.reader().map_err(|e| format!("open cache file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(reader), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(super::store::extension_for(&dl.format));
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| format!("container: {e}"))?;
    let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
    let track_id = track.id;
    let time_base = track.time_base;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("no audio codec parameters")?.clone();
    let rate = params.sample_rate.ok_or("unknown sample rate")?;
    let channels = params.channels.as_ref().map(|c| c.count()).ok_or("unknown channel layout")? as u16;
    let duration = match (track.duration, time_base) {
        (Some(d), Some(tb)) => tb.calc_duration(d).map(|t| t.as_secs_f64()),
        _ => track.num_frames.map(|n| n as f64 / rate as f64),
    }
    .or(dl.format.duration_secs);
    let decoder = codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|e| format!("codec: {e}"))?;
    let mut base_secs = 0.0;
    let mut skip_samples = 0;
    if at > 0.5 {
        let time = Time::try_from_secs_f64(at).ok_or("bad position")?;
        match format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(track_id) }) {
            Ok(to) => {
                let (actual, required) = match time_base {
                    Some(tb) => (tb.calc_time_saturating(to.actual_ts).as_secs_f64(), tb.calc_time_saturating(to.required_ts).as_secs_f64()),
                    None => (at, at),
                };
                skip_samples = (((required - actual).max(0.0)) * rate as f64) as usize * channels as usize;
                base_secs = required.max(actual);
            }
            Err(e) => warn!(at, error = %e, "could not seek to the saved position; starting at 0"),
        }
    }
    let now = NowPlaying { format: dl.format.clone(), unit: String::new(), degraded: false, from_cache: false };
    Ok(Loaded { reader: format, decoder, track_id, time_base, rate, channels, duration, dl, now, base_secs, skip_samples })
}

fn backup_of(p: &Path) -> PathBuf {
    p.with_extension("bak.json")
}

fn write_synced(p: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, p)
}

/// The saved session, or its backup. An unreadable file is set aside, not overwritten.
fn read_session(p: &Path) -> Option<Session> {
    match std::fs::read(p) {
        Ok(b) => match serde_json::from_slice(&b) {
            Ok(s) => return Some(s),
            Err(e) => {
                warn!("session file unreadable ({e}); set aside, trying the backup");
                let _ = std::fs::rename(p, p.with_extension("bad.json"));
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!(kind = ?e.kind(), "could not read the session file; trying the backup"),
    }
    let s = serde_json::from_slice(&std::fs::read(backup_of(p)).ok()?).ok()?;
    info!("session restored from the backup");
    Some(s)
}

fn remember(entries: &mut Vec<(QueueItem, Option<f64>)>, item: QueueItem, position: Option<f64>) {
    entries.retain(|(other, _)| other.video_id != item.video_id);
    entries.insert(0, (item, position));
    entries.truncate(256);
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    #[test]
    fn bookmarks_survive_upgrade_and_completion() {
        let mut session: Session = serde_json::from_value(serde_json::json!({
            "queue": Queue::default(), "position": 0, "volume": 1
        })).unwrap();
        for i in 0..300 {
            remember(&mut session.episodes, QueueItem::new(i.to_string()), Some(25.0));
        }
        remember(&mut session.episodes, QueueItem::new("298"), None);
        let restored: Session = serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
        assert_eq!(restored.episodes.len(), 256);
        assert_eq!(restored.episodes[0].1, None);
        assert_eq!(restored.episodes[1].1, Some(25.0));
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use crate::player::{Player, PlayerConfig, Refresher};
    use crate::stream::{ResolveError, StreamResolver, Tier, health::Health};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct Net {
        down: AtomicBool,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl StreamResolver for Net {
        fn name(&self) -> &'static str {
            "net"
        }
        fn clients(&self) -> Vec<String> {
            vec!["1".into()]
        }
        async fn resolve(&self, _: &str, _: &str) -> Result<ResolvedStream, ResolveError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(if self.down.load(Ordering::SeqCst) { ResolveError::Network("down".into()) } else { ResolveError::Unplayable("gone".into()) })
        }
    }

    struct NoRefresh;
    #[async_trait::async_trait]
    impl Refresher for NoRefresh {
        async fn refresh(&self, _: &str) -> Option<ResolvedStream> {
            None
        }
    }

    fn wait(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(15), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn offline_keeps_the_song_and_retries() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let net = Arc::new(Net { down: AtomicBool::new(true), calls: AtomicUsize::new(0) });
        let chain = ResolverChain::new(vec![net.clone()], Tier::Standard, Health::in_memory(Duration::from_secs(1)), &[])
            .with_reachable_url("http://127.0.0.1:1/".into());
        let path = dir.path().join("session.json");
        let p = Player::start(PlayerConfig {
            rt: rt.handle().clone(),
            chain: Arc::new(chain),
            store: AudioStore::new(dir.path().join("audio"), rt.handle().clone(), Arc::new(NoRefresh), 1 << 20),
            session_path: Some(path.clone()),
            on_change: Arc::new(|| {}),
        });
        p.send(Command::SetQueue { items: ["a", "b", "c", "d"].map(QueueItem::new).to_vec(), start: 1 });
        wait("a retry", || net.calls.load(Ordering::SeqCst) >= 2);
        wait("the offline notice", || p.snapshot().notice.is_some_and(|n| n.contains("offline")));
        assert_eq!((p.snapshot().current, p.snapshot().status), (Some(1), Status::Loading));

        p.send(Command::Pause);
        wait("pause", || p.snapshot().status == Status::Paused);
        let calls = net.calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(4500));
        assert!(net.calls.load(Ordering::SeqCst) <= calls + 1, "no retries while paused");
        assert_eq!(read_session(&path).unwrap().queue.current(), Some(1));

        // Back online: a song that really can't be played is skipped as before.
        net.down.store(false, Ordering::SeqCst);
        p.send(Command::Play);
        wait("the end of the queue", || p.snapshot().status == Status::Stopped);
        assert!(read_session(&backup_of(&path)).is_some());
    }

    #[test]
    fn damaged_session_falls_back_to_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("session.json");
        assert!(read_session(&p).is_none());
        let mut queue = Queue::default();
        queue.set(vec![QueueItem::new("x")], 0);
        let good = serde_json::to_vec(&Session { episodes: vec![], queue, position: 42.0, volume: 0.5 }).unwrap();
        write_synced(&backup_of(&p), &good).unwrap();
        std::fs::write(&p, &good[..good.len() / 2]).unwrap();
        assert_eq!(read_session(&p).unwrap().position, 42.0);
        assert_eq!(std::fs::read(dir.path().join("session.bad.json")).unwrap().len(), good.len() / 2);
        std::fs::write(&p, &good).unwrap();
        assert_eq!(read_session(&p).unwrap().position, 42.0);
    }
}
