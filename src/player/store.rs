//! Audio store: streams tracks to a small disk cache and lets the decoder read them while they
//! download.
//!
//! - One `Download` per (video, itag). It fetches the file in Range requests of `CHUNK` bytes
//!   into `<cache>\<video>.<itag>.<ext>.part`, starting wherever the reader currently needs data
//!   (so seeking far ahead works before the download reaches it), and keeps going until the
//!   whole file is on disk. Nothing is held in RAM apart from small I/O buffers.
//! - A `Reader` is a `symphonia` `MediaSource` over that file. It only blocks when the bytes it
//!   needs aren't there yet; the engine avoids even that by checking `available_from` first.
//! - If the media URL dies (403/410, e.g. expired) the download asks the `Refresher` for a new
//!   URL and carries on at the same byte offset. If the new URL is a different format (other
//!   itag/length), the byte stream can't continue: the download fails with `Replaced(stream)` and
//!   the engine restarts the new stream at the same time position.
//! - Finished files are renamed to `<video>.<itag>.<ext>` with a JSON sidecar describing the
//!   format, so replaying a recent track needs no network at all. The cache is pruned (oldest
//!   first) to `cap_bytes`.

use crate::stream::{AudioFormat, ResolvedStream};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;
use tracing::{debug, info, warn};

const CHUNK: u64 = 4 << 20;
/// If the reader jumps further than this ahead of the running request, the request is dropped
/// and a new one starts at the reader's position.
const LOOKAHEAD: u64 = 512 << 10;
pub const DEFAULT_CAP_BYTES: u64 = 256 << 20;
/// Dev/test switch: break the first media URL of each download to exercise mid-track re-resolve.
pub const TEST_BREAK_ENV: &str = "YTMUSIC_TEST_BREAK_URL";

#[async_trait::async_trait]
pub trait Refresher: Send + Sync {
    /// A fresh stream for `video_id` (the old URL stopped working).
    async fn refresh(&self, video_id: &str) -> Option<ResolvedStream>;
}

// ---------------------------------------------------------------------------------------------
// Downloaded byte ranges

/// Sorted, non-overlapping, non-adjacent half-open ranges.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Ranges(Vec<(u64, u64)>);

impl Ranges {
    pub fn insert(&mut self, a: u64, b: u64) {
        if a >= b {
            return;
        }
        let (mut a, mut b) = (a, b);
        let mut out = Vec::with_capacity(self.0.len() + 1);
        let mut placed = false;
        for &(x, y) in &self.0 {
            if y < a {
                out.push((x, y));
            } else if x > b {
                if !placed {
                    out.push((a, b));
                    placed = true;
                }
                out.push((x, y));
            } else {
                a = a.min(x);
                b = b.max(y);
            }
        }
        if !placed {
            out.push((a, b));
        }
        self.0 = out;
    }

    /// Bytes available contiguously from `pos`.
    pub fn available_from(&self, pos: u64) -> u64 {
        self.0.iter().find(|&&(a, b)| a <= pos && pos < b).map(|&(_, b)| b - pos).unwrap_or(0)
    }

    /// First byte >= `from` that is missing (below `len`).
    pub fn next_missing(&self, from: u64, len: u64) -> Option<u64> {
        let mut p = from;
        for &(a, b) in &self.0 {
            if b <= p {
                continue;
            }
            if a > p {
                break;
            }
            p = b;
        }
        (p < len).then_some(p)
    }

    /// Start of the first downloaded range after `pos` (end of the gap at `pos`).
    pub fn next_start_after(&self, pos: u64) -> Option<u64> {
        self.0.iter().map(|&(a, _)| a).find(|&a| a > pos)
    }

    pub fn total(&self) -> u64 {
        self.0.iter().map(|&(a, b)| b - a).sum()
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Failure {
    /// The media URL died and no working replacement was found.
    Gone(String),
    /// A replacement was found but it's a different file (other format); restart with it.
    Replaced(Box<ResolvedStream>),
    /// Local disk problem.
    Io(String),
}

struct State {
    have: Ranges,
    /// Where the reader wants data (priority for the downloader).
    want: u64,
    want_seq: u64,
    done: bool,
    cancelled: bool,
    failure: Option<Failure>,
}

pub struct Download {
    pub key: String,
    pub video_id: String,
    pub format: AudioFormat,
    pub len: u64,
    path: Mutex<PathBuf>,
    st: Mutex<State>,
    cv: Condvar,
    /// The reader's current byte position (shared so the engine can check data availability).
    read_pos: Arc<AtomicU64>,
    /// Which resolver unit produced the URL in use (diagnostics).
    pub unit: Mutex<String>,
}

impl Download {
    pub fn is_complete(&self) -> bool {
        self.st.lock().unwrap().done
    }

    pub fn failure(&self) -> Option<Failure> {
        self.st.lock().unwrap().failure.clone()
    }

    pub fn downloaded(&self) -> u64 {
        self.st.lock().unwrap().have.total()
    }

    /// Bytes available at the reader's position; also tells the downloader where to go.
    /// `u64::MAX` when the reader is at/after the end or the file is complete.
    pub fn available_at_reader(&self) -> u64 {
        let pos = self.read_pos.load(Ordering::Relaxed);
        let mut st = self.st.lock().unwrap();
        if st.done || pos >= self.len {
            return u64::MAX;
        }
        let n = st.have.available_from(pos);
        if pos + n >= self.len {
            return u64::MAX;
        }
        if n == 0 && st.want != pos {
            st.want = pos;
            st.want_seq += 1;
            self.cv.notify_all();
        }
        n
    }

    /// Open a reader at byte 0.
    pub fn reader(self: &Arc<Self>) -> std::io::Result<Reader> {
        let path = self.path.lock().unwrap().clone();
        let file = std::fs::File::open(path)?;
        self.read_pos.store(0, Ordering::Relaxed);
        Ok(Reader { dl: self.clone(), file, pos: 0 })
    }

    fn cancel(&self) {
        let mut st = self.st.lock().unwrap();
        st.cancelled = true;
        self.cv.notify_all();
    }

    fn fail(&self, f: Failure) {
        let mut st = self.st.lock().unwrap();
        st.failure = Some(f);
        self.cv.notify_all();
    }
}

pub struct Reader {
    dl: Arc<Download>,
    file: std::fs::File,
    pos: u64,
}

impl Reader {
    pub fn download(&self) -> &Arc<Download> {
        &self.dl
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = self.dl.len;
        if self.pos >= len || buf.is_empty() {
            return Ok(0);
        }
        let n = {
            let mut st = self.dl.st.lock().unwrap();
            loop {
                let n = st.have.available_from(self.pos);
                if n > 0 {
                    break n;
                }
                if let Some(f) = &st.failure {
                    return Err(std::io::Error::other(format!("download failed: {f:?}")));
                }
                if st.cancelled {
                    return Err(std::io::Error::other("download cancelled"));
                }
                if st.want != self.pos {
                    st.want = self.pos;
                    st.want_seq += 1;
                    self.dl.cv.notify_all();
                }
                st = self.dl.cv.wait_timeout(st, Duration::from_millis(500)).unwrap().0;
            }
        };
        let want = (n.min(buf.len() as u64)) as usize;
        self.file.seek(SeekFrom::Start(self.pos))?;
        let got = self.file.read(&mut buf[..want])?;
        self.pos += got as u64;
        self.dl.read_pos.store(self.pos, Ordering::Relaxed);
        Ok(got)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let len = self.dl.len as i128;
        let p = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => len + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if p < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = p as u64;
        self.dl.read_pos.store(self.pos, Ordering::Relaxed);
        Ok(self.pos)
    }
}

impl symphonia::core::io::MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.dl.len)
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(serde::Serialize, serde::Deserialize)]
struct Sidecar {
    format: AudioFormat,
    len: u64,
}

pub struct CachedTrack {
    pub format: AudioFormat,
    pub path: PathBuf,
}

pub fn extension_for(format: &AudioFormat) -> &'static str {
    let m = format.mime.to_ascii_lowercase();
    if m.contains("webm") {
        "webm"
    } else if m.contains("mp4") {
        "m4a"
    } else {
        match format.codec {
            crate::stream::Codec::Opus => "webm",
            crate::stream::Codec::Aac => "m4a",
            _ => "bin",
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub struct AudioStore {
    dir: PathBuf,
    rt: Handle,
    http: reqwest::Client,
    refresher: Arc<dyn Refresher>,
    active: Mutex<HashMap<String, Arc<Download>>>,
    cap_bytes: u64,
}

impl AudioStore {
    pub fn default_dir() -> PathBuf {
        crate::paths::local_dir().join("cache").join("audio")
    }

    pub fn new(dir: PathBuf, rt: Handle, refresher: Arc<dyn Refresher>, cap_bytes: u64) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        // Leftover partial downloads from an earlier run are useless (we don't keep their maps).
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x == "part") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        Arc::new(Self { dir, rt, http, refresher, active: Mutex::new(HashMap::new()), cap_bytes })
    }

    fn key(video_id: &str, itag: u32) -> String {
        format!("{video_id}.{itag}")
    }

    /// Best complete cached file for this video, if any.
    pub fn cached(&self, video_id: &str) -> Option<CachedTrack> {
        if !valid_id(video_id) {
            return None;
        }
        let prefix = format!("{video_id}.");
        let mut best: Option<CachedTrack> = None;
        for e in std::fs::read_dir(&self.dir).ok()?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.starts_with(&prefix) && name.ends_with(".json")) {
                continue;
            }
            let Ok(sc) = std::fs::read(e.path()).map_err(|_| ()).and_then(|b| serde_json::from_slice::<Sidecar>(&b).map_err(|_| ()))
            else {
                continue;
            };
            let path = self.dir.join(format!("{}.{}", Self::key(video_id, sc.format.itag), extension_for(&sc.format)));
            if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(sc.len) {
                continue;
            }
            if best.as_ref().is_none_or(|b| crate::stream::format::better(&sc.format, &b.format)) {
                best = Some(CachedTrack { format: sc.format, path });
            }
        }
        if let Some(b) = &best {
            // Mark as recently used for pruning.
            if let Ok(f) = std::fs::File::options().write(true).open(&b.path) {
                let _ = f.set_modified(std::time::SystemTime::now());
            }
        }
        best
    }

    /// Open a complete cached file.
    pub fn open_cached(&self, video_id: &str, c: &CachedTrack) -> Arc<Download> {
        let len = std::fs::metadata(&c.path).map(|m| m.len()).unwrap_or(0);
        let mut have = Ranges::default();
        have.insert(0, len);
        Arc::new(Download {
            key: Self::key(video_id, c.format.itag),
            video_id: video_id.to_string(),
            format: c.format.clone(),
            len,
            path: Mutex::new(c.path.clone()),
            st: Mutex::new(State { have, want: 0, want_seq: 0, done: true, cancelled: false, failure: None }),
            cv: Condvar::new(),
            read_pos: Arc::new(AtomicU64::new(0)),
            unit: Mutex::new("cache".into()),
        })
    }

    /// Start (or join) the download of a resolved stream.
    pub async fn open(self: &Arc<Self>, stream: &ResolvedStream) -> Result<Arc<Download>, String> {
        if !valid_id(&stream.video_id) {
            return Err("invalid video id".into());
        }
        let key = Self::key(&stream.video_id, stream.format.itag);
        if let Some(d) = self.active.lock().unwrap().get(&key) {
            if d.failure().is_none() {
                return Ok(d.clone());
            }
        }
        let len = match stream.format.content_length {
            Some(l) if l > 0 => l,
            _ => self.probe_len(stream).await?,
        };
        let mut active = self.active.lock().unwrap();
        if let Some(d) = active.get(&key).filter(|d| d.failure().is_none()) {
            return Ok(d.clone());
        }
        let ext = extension_for(&stream.format);
        let part = self.dir.join(format!("{key}.{ext}.part"));
        {
            let f = std::fs::File::create(&part).map_err(|e| format!("cache file: {e}"))?;
            f.set_len(len).map_err(|e| format!("cache file: {e}"))?;
        }
        let dl = Arc::new(Download {
            key: key.clone(),
            video_id: stream.video_id.clone(),
            format: stream.format.clone(),
            len,
            path: Mutex::new(part),
            st: Mutex::new(State {
                have: Ranges::default(),
                want: 0,
                want_seq: 0,
                done: false,
                cancelled: false,
                failure: None,
            }),
            cv: Condvar::new(),
            read_pos: Arc::new(AtomicU64::new(0)),
            unit: Mutex::new(stream.unit()),
        });
        active.insert(key, dl.clone());
        drop(active);
        let this = self.clone();
        let (d2, s2) = (dl.clone(), stream.clone());
        self.rt.spawn(async move { this.run(d2, s2).await });
        Ok(dl)
    }

    /// Cancel running downloads whose key isn't in `keep` (e.g. tracks the user skipped past).
    pub fn retain(&self, keep: &[String]) {
        let mut active = self.active.lock().unwrap();
        active.retain(|k, d| {
            let keep_it = keep.contains(k);
            if !keep_it {
                debug!(key = %k, "cancelling download");
                d.cancel();
            }
            keep_it
        });
    }

    pub fn key_of(video_id: &str, itag: u32) -> String {
        Self::key(video_id, itag)
    }

    async fn probe_len(&self, s: &ResolvedStream) -> Result<u64, String> {
        let mut req = self.http.get(&s.url).header("Range", "bytes=0-0");
        for (k, v) in &s.headers {
            req = req.header(k, v);
        }
        let r = req.send().await.map_err(|e| format!("length probe: {e}"))?;
        r.headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| format!("length probe: HTTP {} without Content-Range", r.status().as_u16()))
    }

    async fn run(self: Arc<Self>, dl: Arc<Download>, mut stream: ResolvedStream) {
        let path = dl.path.lock().unwrap().clone();
        let mut file = match std::fs::OpenOptions::new().write(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                dl.fail(Failure::Io(e.to_string()));
                return;
            }
        };
        if std::env::var_os(TEST_BREAK_ENV).is_some() {
            stream.url = break_url(&stream.url);
            warn!(video_id = %dl.video_id, "{TEST_BREAK_ENV} set: first media URL deliberately broken");
        }
        let mut refreshes = 0u32;
        let mut net_errors = 0u32;
        let started = std::time::Instant::now();
        loop {
            // Pick the next range: first missing byte at/after the reader, else anywhere.
            let (start, seq) = {
                let st = dl.st.lock().unwrap();
                if st.cancelled {
                    drop(st);
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return;
                }
                let s = st.have.next_missing(st.want, dl.len).or_else(|| st.have.next_missing(0, dl.len));
                match s {
                    Some(s) => (s, st.want_seq),
                    None => break,
                }
            };
            let end = {
                let st = dl.st.lock().unwrap();
                (start + CHUNK).min(st.have.next_start_after(start).unwrap_or(dl.len)).min(dl.len)
            };
            match self.fetch(&dl, &stream, &mut file, start, end, seq).await {
                Ok(()) => net_errors = 0,
                Err(FetchError::Dead(status)) => {
                    refreshes += 1;
                    warn!(video_id = %dl.video_id, status, unit = %stream.unit(), offset = start, "media URL refused mid-track; re-resolving");
                    if refreshes > 3 {
                        dl.fail(Failure::Gone(format!("HTTP {status} after {} re-resolves", refreshes - 1)));
                        return;
                    }
                    match self.refresher.refresh(&dl.video_id).await {
                        Some(new) if new.format.itag == dl.format.itag && new.format.content_length.is_none_or(|l| l == dl.len) => {
                            info!(video_id = %dl.video_id, unit = %new.unit(), "re-resolved; continuing at byte {start}");
                            *dl.unit.lock().unwrap() = new.unit();
                            stream = new;
                        }
                        Some(new) => {
                            info!(video_id = %dl.video_id, old = dl.format.itag, new = new.format.itag, "re-resolved to a different format");
                            dl.fail(Failure::Replaced(Box::new(new)));
                            return;
                        }
                        None => {
                            dl.fail(Failure::Gone(format!("HTTP {status}; no resolver could replace the URL")));
                            return;
                        }
                    }
                }
                Err(FetchError::Net(e)) => {
                    net_errors += 1;
                    warn!(video_id = %dl.video_id, error = %e, attempt = net_errors, "media download error");
                    if net_errors >= 6 {
                        // Treat a URL that keeps failing like a dead one.
                        net_errors = 0;
                        refreshes += 1;
                        if refreshes > 3 {
                            dl.fail(Failure::Gone(e));
                            return;
                        }
                        if let Some(new) = self.refresher.refresh(&dl.video_id).await {
                            if new.format.itag == dl.format.itag {
                                stream = new;
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(250 << net_errors.min(5))).await;
                }
                Err(FetchError::Io(e)) => {
                    dl.fail(Failure::Io(e));
                    return;
                }
                Err(FetchError::Cancelled) => continue,
            }
        }
        // Complete.
        let _ = file.flush();
        drop(file);
        let final_path = path.with_extension(""); // strip ".part"
        let renamed = std::fs::rename(&path, &final_path).is_ok();
        if renamed {
            *dl.path.lock().unwrap() = final_path.clone();
            let sc = Sidecar { format: dl.format.clone(), len: dl.len };
            let _ = std::fs::write(self.dir.join(format!("{}.json", dl.key)), serde_json::to_vec(&sc).unwrap());
        }
        {
            let mut st = dl.st.lock().unwrap();
            st.done = true;
            dl.cv.notify_all();
        }
        info!(video_id = %dl.video_id, bytes = dl.len, ms = started.elapsed().as_millis() as u64, "track downloaded");
        self.active.lock().unwrap().remove(&dl.key);
        self.prune();
    }

    async fn fetch(&self, dl: &Download, s: &ResolvedStream, file: &mut std::fs::File, start: u64, end: u64, seq: u64) -> Result<(), FetchError> {
        let mut req = self.http.get(&s.url).header("Range", format!("bytes={}-{}", start, end - 1));
        for (k, v) in &s.headers {
            req = req.header(k, v);
        }
        let mut r = req.send().await.map_err(|e| FetchError::Net(e.to_string()))?;
        let status = r.status().as_u16();
        match status {
            206 => {}
            200 if start == 0 => {}
            401 | 403 | 404 | 410 => return Err(FetchError::Dead(status)),
            _ => return Err(FetchError::Net(format!("HTTP {status}"))),
        }
        let mut off = start;
        while off < end {
            let chunk = match r.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => return Err(FetchError::Net(e.to_string())),
            };
            let take = (chunk.len() as u64).min(end - off) as usize;
            file.seek(SeekFrom::Start(off)).and_then(|_| file.write_all(&chunk[..take])).map_err(|e| FetchError::Io(e.to_string()))?;
            let mut st = dl.st.lock().unwrap();
            st.have.insert(off, off + take as u64);
            off += take as u64;
            dl.cv.notify_all();
            if st.cancelled {
                return Err(FetchError::Cancelled);
            }
            // Reader jumped somewhere this request won't reach soon: start over there.
            if st.want_seq != seq && (st.want < off || st.want > off + LOOKAHEAD) && st.have.available_from(st.want) == 0 {
                return Err(FetchError::Cancelled);
            }
        }
        if off < end {
            return Err(FetchError::Net(format!("short body: got {} of {} bytes", off - start, end - start)));
        }
        Ok(())
    }

    /// Delete the oldest complete files until the cache fits in `cap_bytes`.
    fn prune(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let active: Vec<String> = self.active.lock().unwrap().keys().cloned().collect();
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let ext = p.extension()?.to_str()?;
                if ext == "json" || ext == "part" {
                    return None;
                }
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), p))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.cap_bytes {
            return;
        }
        // Keep up to one third for normal tracks. Long episodes can borrow unused space.
        let reserve = self.cap_bytes / 3;
        let mut protected = 0;
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        let mut music = std::collections::HashSet::new();
        for (_, len, path) in &files {
            if *len < 32 * 1024 * 1024 && protected + len <= reserve {
                protected += len;
                music.insert(path.clone());
            }
        }
        files.sort_by_key(|f| (music.contains(&f.2), f.0));
        for (_, len, p) in files {
            if total <= self.cap_bytes {
                break;
            }
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if active.contains(&stem) {
                continue;
            }
            if std::fs::remove_file(&p).is_ok() {
                let _ = std::fs::remove_file(sidecar_of(&p));
                total -= len;
                debug!(file = %p.display(), "pruned from audio cache");
            }
        }
    }
}

fn sidecar_of(media: &Path) -> PathBuf {
    media.with_extension("json")
}

enum FetchError {
    /// The URL is refused (403/410/...): needs a re-resolve.
    Dead(u16),
    Net(String),
    Io(String),
    /// Re-pick the range (reader moved) or stop (download cancelled).
    Cancelled,
}

/// For the re-resolve test: make the URL's signature invalid by changing `expire`.
fn break_url(url: &str) -> String {
    match url.find("expire=") {
        Some(i) => {
            let rest = &url[i + 7..];
            let end = rest.find('&').map(|e| i + 7 + e).unwrap_or(url.len());
            format!("{}expire=1{}", &url[..i], &url[end..])
        }
        None => format!("{url}&expire=1"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge_and_query() {
        let mut r = Ranges::default();
        r.insert(10, 20);
        r.insert(30, 40);
        r.insert(20, 25); // adjacent merges
        assert_eq!(r, Ranges(vec![(10, 25), (30, 40)]));
        r.insert(24, 31);
        assert_eq!(r, Ranges(vec![(10, 40)]));
        r.insert(0, 5);
        assert_eq!(r.available_from(12), 28);
        assert_eq!(r.available_from(5), 0);
        assert_eq!(r.next_missing(0, 100), Some(5));
        assert_eq!(r.next_missing(12, 100), Some(40));
        assert_eq!(r.next_start_after(5), Some(10));
        assert_eq!(r.total(), 35);
        r.insert(40, 100);
        r.insert(5, 10);
        assert_eq!(r.next_missing(0, 100), None);
    }

    #[test]
    fn break_url_changes_expire_only() {
        assert_eq!(break_url("https://x/v?a=1&expire=123&b=2"), "https://x/v?a=1&expire=1&b=2");
        assert_eq!(break_url("https://x/v?expire=9"), "https://x/v?expire=1");
    }

    #[test]
    fn ids_are_validated_for_file_names() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(!valid_id("..\\evil"));
        assert!(!valid_id(""));
    }
}
