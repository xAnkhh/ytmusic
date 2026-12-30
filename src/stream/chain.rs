//! The resolver chain: walks resolver units automatically, never asks the user anything.
//!
//! For each unit (in the order `Health` gives): resolve, then verify the URL past the 1 MiB
//! PO-token cut-off.
//! - Result at or above the account's entitled tier -> done.
//! - Result below it (quality guard) -> kept as a fallback; keep trying the other units.
//! - Error -> recorded (cooldown), next unit.
//! If nothing reached the entitled tier, the best fallback is returned marked `degraded`.
//! If nothing worked at all, `ChainError` carries every attempt for the log.

use super::format::{Tier, better};
use super::health::{DEFAULT_COOLDOWN, Health, UnitStats};
use super::resolver::{ResolveError, ResolvedStream, StreamResolver};
use super::{innertube::InnertubeResolver, verify, ytdlp::YtDlpResolver};
use crate::auth::CookieJar;
use crate::tools::Tools;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

/// Env var with a comma-separated list of resolver names or unit keys to disable,
/// e.g. `innertube` or `innertube/YTMUSIC,yt-dlp`. For testing failover.
pub const DISABLE_ENV: &str = "YTMUSIC_DISABLE_RESOLVERS";

#[derive(Debug)]
pub enum AttemptOutcome {
    Accepted(super::AudioFormat),
    BelowEntitlement(super::AudioFormat),
    Failed(ResolveError),
}

#[derive(Debug)]
pub struct Attempt {
    pub unit: String,
    pub outcome: AttemptOutcome,
    pub elapsed: Duration,
}

impl std::fmt::Display for Attempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = self.elapsed.as_millis();
        match &self.outcome {
            AttemptOutcome::Accepted(fmt) => write!(f, "{:<26} OK        {} ({ms} ms)", self.unit, fmt.describe()),
            AttemptOutcome::BelowEntitlement(fmt) => write!(f, "{:<26} BELOW     {} ({ms} ms)", self.unit, fmt.describe()),
            AttemptOutcome::Failed(e) => write!(f, "{:<26} FAILED    {e} ({ms} ms)", self.unit),
        }
    }
}

#[derive(Debug)]
pub struct ChainError {
    pub video_id: String,
    pub attempts: Vec<Attempt>,
    /// YouTube couldn't be reached at all, so this says nothing about the video.
    pub offline: bool,
}

impl ChainError {
    /// Every unit said the video itself is unplayable (removed, private, region-locked…).
    pub fn video_unplayable(&self) -> bool {
        !self.attempts.is_empty() && self.attempts.iter().all(|a| matches!(a.outcome, AttemptOutcome::Failed(ResolveError::Unplayable(_))))
    }
}

impl std::fmt::Display for ChainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "all resolvers failed for {}", self.video_id)?;
        for a in &self.attempts {
            write!(f, "\n  {a}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ChainError {}

struct Unit {
    key: String,
    resolver: Arc<dyn StreamResolver>,
    client: String,
}

const REACHABLE_URL: &str = "https://www.youtube.com/generate_204";

pub struct ResolverChain {
    units: Vec<Unit>,
    http: reqwest::Client,
    reachable_url: String,
    health: Mutex<Health>,
    entitled: Tier,
    /// Videos that have no 256 kbps version on any source (podcast episodes): the standard
    /// tier is the best there is, so finding it doesn't send us through every other resolver.
    speech: Mutex<std::collections::HashSet<String>>,
}

impl ResolverChain {
    /// `resolvers` in priority order. `entitled`: Tier::High for Premium, else Standard.
    pub fn new(resolvers: Vec<Arc<dyn StreamResolver>>, entitled: Tier, health: Health, disabled: &[String]) -> Self {
        let mut units = Vec::new();
        for r in resolvers {
            for c in r.clients() {
                let key = format!("{}/{}", r.name(), c);
                if disabled.iter().any(|d| d == r.name() || *d == key) {
                    info!(unit = %key, "resolver unit disabled");
                    continue;
                }
                units.push(Unit { key, resolver: r.clone(), client: c });
            }
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        Self { units, http, reachable_url: REACHABLE_URL.into(), health: Mutex::new(health), entitled, speech: Default::default() }
    }

    /// The standard chain:
    /// 1. innertube/YTMUSIC with cookies (Premium: 774/141, no PO token)
    /// 2. yt-dlp (self-managed, with cookies)
    /// 3. innertube-guest/{VISIONOS, ANDROID_VR, IOS} without cookies (251/140 at best)
    pub fn standard(jar: Option<Arc<CookieJar>>, tools: Arc<Tools>, premium: bool) -> Self {
        let mut rs: Vec<Arc<dyn StreamResolver>> = Vec::new();
        if let Some(j) = &jar {
            rs.push(Arc::new(InnertubeResolver::signed_in(j.clone())));
        }
        // yt-dlp is a desktop program (and our tools manager only fetches the Windows build);
        // Android has no way to run it, so the chain there is the InnerTube units only.
        if cfg!(not(target_os = "android")) {
            rs.push(Arc::new(YtDlpResolver::new(tools, jar)));
        } else {
            let _ = (tools, jar);
        }
        rs.push(Arc::new(InnertubeResolver::guest()));
        let disabled: Vec<String> = std::env::var(DISABLE_ENV)
            .ok()
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let entitled = if premium { Tier::High } else { Tier::Standard };
        Self::new(rs, entitled, Health::load(Health::default_path(), DEFAULT_COOLDOWN), &disabled)
    }

    pub fn entitled(&self) -> Tier {
        self.entitled
    }

    pub fn note_podcast_episode(&self, video_id: &str) {
        self.speech.lock().unwrap().insert(video_id.to_string());
    }

    /// The tier to expect for one video.
    pub fn entitled_for(&self, video_id: &str) -> Tier {
        if self.speech.lock().unwrap().contains(video_id) { Tier::Standard } else { self.entitled }
    }

    pub fn unit_keys(&self) -> Vec<String> {
        self.units.iter().map(|u| u.key.clone()).collect()
    }

    fn unit(&self, key: &str) -> &Unit {
        self.units.iter().find(|u| u.key == key).expect("unit")
    }

    /// Resolve + verify with one unit. On decipher / 403 the resolver's cached state is dropped
    /// and the unit is tried once more (e.g. YouTube rotated player.js under a live session).
    async fn try_unit(&self, u: &Unit, video_id: &str) -> Result<ResolvedStream, ResolveError> {
        let mut retried = false;
        loop {
            let r = match u.resolver.resolve(video_id, &u.client).await {
                Ok(s) => verify::verify(&self.http, &s).await.map(|_| s),
                Err(e) => Err(e),
            };
            match r {
                Err(ResolveError::Decipher(_) | ResolveError::Forbidden { .. }) if !retried && u.resolver.name().starts_with("innertube") => {
                    u.resolver.invalidate().await;
                    retried = true;
                }
                other => return other,
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn with_reachable_url(mut self, url: String) -> Self {
        self.reachable_url = url;
        self
    }

    /// Any answer counts, even an error status. A login page fails TLS and counts as offline.
    async fn reachable(&self) -> bool {
        self.http.get(&self.reachable_url).timeout(Duration::from_secs(6)).send().await.is_ok()
    }

    pub async fn resolve(&self, video_id: &str) -> Result<(ResolvedStream, Vec<Attempt>), ChainError> {
        let entitled = self.entitled_for(video_id);
        let keys = self.unit_keys();
        let order = self.health.lock().unwrap().order(&keys, Instant::now());
        let mut attempts = Vec::new();
        let mut fallback: Option<ResolvedStream> = None;
        let mut online = false;
        let mut offline = false;
        for key in order {
            let u = self.unit(&key);
            let t = Instant::now();
            let r = self.try_unit(u, video_id).await;
            let elapsed = t.elapsed();
            match r {
                Ok(s) if s.format.tier() >= entitled => {
                    self.health.lock().unwrap().record_success(&key);
                    info!(video_id, unit = %key, format = %s.format.describe(), ms = elapsed.as_millis() as u64, "stream resolved");
                    attempts.push(Attempt { unit: key, outcome: AttemptOutcome::Accepted(s.format.clone()), elapsed });
                    return Ok((s, attempts));
                }
                Ok(s) => {
                    self.health.lock().unwrap().record_degraded(&key);
                    info!(video_id, unit = %key, format = %s.format.describe(), "below entitlement; trying other resolvers first");
                    attempts.push(Attempt { unit: key, outcome: AttemptOutcome::BelowEntitlement(s.format.clone()), elapsed });
                    if fallback.as_ref().is_none_or(|f| better(&s.format, &f.format)) {
                        fallback = Some(s);
                    }
                }
                Err(e) => {
                    // Without a connection every unit fails: stop here, and don't blame the units.
                    if !online && matches!(e, ResolveError::Network(_) | ResolveError::Tool(_) | ResolveError::Other(_)) {
                        online = self.reachable().await;
                        if !online {
                            warn!(video_id, unit = %key, error = %e, "YouTube is unreachable; not trying other resolvers");
                            attempts.push(Attempt { unit: key, outcome: AttemptOutcome::Failed(e), elapsed });
                            offline = true;
                            break;
                        }
                    }
                    // A video that is unplayable says nothing about the unit's health.
                    if !matches!(e, ResolveError::Unplayable(_)) {
                        self.health.lock().unwrap().record_failure(&key, &e.to_string(), Instant::now());
                    }
                    warn!(video_id, unit = %key, error = %e, ms = elapsed.as_millis() as u64, "resolver unit failed");
                    attempts.push(Attempt { unit: key, outcome: AttemptOutcome::Failed(e), elapsed });
                }
            }
        }
        if let Some(mut s) = fallback {
            s.degraded = true;
            warn!(video_id, unit = %s.unit(), format = %s.format.describe(), ?entitled, "accepting lower quality: nothing better worked");
            return Ok((s, attempts));
        }
        let err = ChainError { video_id: video_id.to_string(), attempts, offline };
        if !offline {
            error!("{err}");
        }
        Err(err)
    }

    /// Background retest of units that failed earlier (call at startup and about hourly with
    /// any known-good video ID). A passing unit becomes healthy and moves back to the front.
    pub async fn retest(&self, video_id: &str) -> Vec<Attempt> {
        let due = self.health.lock().unwrap().retest_due(&self.unit_keys(), Instant::now());
        let mut out = Vec::new();
        for key in due {
            let u = self.unit(&key);
            let t = Instant::now();
            let r = self.try_unit(u, video_id).await;
            let elapsed = t.elapsed();
            let outcome = match r {
                Ok(s) => {
                    self.health.lock().unwrap().record_success(&key);
                    info!(unit = %key, "retest passed; unit is healthy again");
                    AttemptOutcome::Accepted(s.format)
                }
                Err(e) => {
                    if !self.reachable().await {
                        return out;
                    }
                    self.health.lock().unwrap().record_failure(&key, &e.to_string(), Instant::now());
                    info!(unit = %key, error = %e, "retest failed");
                    AttemptOutcome::Failed(e)
                }
            };
            out.push(Attempt { unit: key, outcome, elapsed });
        }
        out
    }

    pub fn health_report(&self) -> Vec<(String, String, UnitStats)> {
        let h = self.health.lock().unwrap();
        let now = Instant::now();
        let stats: &BTreeMap<String, UnitStats> = h.stats();
        self.unit_keys()
            .into_iter()
            .map(|k| {
                let st = stats.get(&k).cloned().unwrap_or_default();
                (k.clone(), h.describe(&k, now), st)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::format::{AudioFormat, Codec};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Fake resolver: returns a fixed itag (or error) per client. Its URLs point at a tiny
    /// local HTTP server that always answers 206, so the chain's real verify step passes.
    struct Fake {
        name: &'static str,
        results: Vec<(&'static str, Result<u32, ResolveError>)>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl StreamResolver for Fake {
        fn name(&self) -> &'static str {
            self.name
        }
        fn clients(&self) -> Vec<String> {
            self.results.iter().map(|r| r.0.to_string()).collect()
        }
        async fn resolve(&self, video_id: &str, client: &str) -> Result<ResolvedStream, ResolveError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let r = self.results.iter().find(|r| r.0 == client).unwrap();
            match &r.1 {
                Ok(itag) => Ok(ResolvedStream {
                    video_id: video_id.into(),
                    format: AudioFormat {
                        itag: *itag,
                        codec: Codec::Opus,
                        mime: String::new(),
                        bitrate_bps: 0,
                        sample_rate: None,
                        channels: None,
                        content_length: Some(100),
                        drc: false,
                        duration_secs: None,
                    },
                    // Served by the tiny local server in `serve_ok`.
                    url: format!("http://{}/ok", LOCAL.get().unwrap()),
                    headers: vec![],
                    resolver: self.name,
                    client: client.into(),
                    resolved_at: std::time::SystemTime::now(),
                    expires_at: None,
                    degraded: false,
                }),
                Err(e) => Err(e.clone()),
            }
        }
    }

    static LOCAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    /// Minimal HTTP server that answers every request with 206 and 100 bytes.
    fn serve_ok() {
        LOCAL.get_or_init(|| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap().to_string();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                for s in l.incoming() {
                    let Ok(mut s) = s else { continue };
                    let mut buf = [0u8; 2048];
                    let _ = s.read(&mut buf);
                    let body = [0u8; 100];
                    let _ = s.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 100\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(&body);
                }
            });
            addr
        });
    }

    fn fake(name: &'static str, results: Vec<(&'static str, Result<u32, ResolveError>)>) -> Arc<Fake> {
        Arc::new(Fake { name, results, calls: AtomicUsize::new(0) })
    }

    fn chain(rs: Vec<Arc<Fake>>, entitled: Tier, disabled: &[&str]) -> ResolverChain {
        serve_ok();
        let rs: Vec<Arc<dyn StreamResolver>> = rs.into_iter().map(|r| r as Arc<dyn StreamResolver>).collect();
        ResolverChain::new(rs, entitled, Health::in_memory(DEFAULT_COOLDOWN), &disabled.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .with_reachable_url(format!("http://{}/ok", LOCAL.get().unwrap()))
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn primary_wins_when_it_works() {
        let a = fake("a", vec![("1", Ok(774))]);
        let b = fake("b", vec![("1", Ok(141))]);
        let c = chain(vec![a.clone(), b.clone()], Tier::High, &[]);
        let (s, att) = rt().block_on(c.resolve("v")).unwrap();
        assert_eq!((s.resolver, s.format.itag, s.degraded), ("a", 774, false));
        assert_eq!(att.len(), 1);
        assert_eq!(b.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn fails_over_and_remembers() {
        let a = fake("a", vec![("1", Err(ResolveError::Network("down".into())))]);
        let b = fake("b", vec![("1", Ok(141))]);
        let c = chain(vec![a.clone(), b.clone()], Tier::High, &[]);
        let rt = rt();
        let (s, _) = rt.block_on(c.resolve("v1")).unwrap();
        assert_eq!(s.resolver, "b");
        // Second track: the failing unit is now behind the working one → not called again.
        let (s, att) = rt.block_on(c.resolve("v2")).unwrap();
        assert_eq!(s.resolver, "b");
        assert_eq!(att.len(), 1);
        assert_eq!(a.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn offline_stops_early_and_blames_no_unit() {
        let a = fake("a", vec![("1", Err(ResolveError::Network("down".into())))]);
        let b = fake("b", vec![("1", Ok(774))]);
        // Port 1 refuses connections.
        let c = chain(vec![a, b.clone()], Tier::High, &[]).with_reachable_url("http://127.0.0.1:1/".into());
        assert!(rt().block_on(c.resolve("v")).unwrap_err().offline);
        assert_eq!(b.calls.load(Ordering::SeqCst), 0);
        assert!(c.health.lock().unwrap().is_healthy("a/1", Instant::now()));
    }

    #[test]
    fn quality_guard_prefers_entitled_tier() {
        // a gives only Standard; b gives High → b wins although a is first.
        let a = fake("a", vec![("1", Ok(251))]);
        let b = fake("b", vec![("1", Ok(774))]);
        let c = chain(vec![a, b], Tier::High, &[]);
        let (s, att) = rt().block_on(c.resolve("v")).unwrap();
        assert_eq!((s.resolver, s.format.itag, s.degraded), ("b", 774, false));
        assert!(matches!(att[0].outcome, AttemptOutcome::BelowEntitlement(_)));
    }

    #[test]
    fn quality_guard_accepts_best_lower_when_nothing_better() {
        let a = fake("a", vec![("1", Ok(140))]);
        let b = fake("b", vec![("1", Err(ResolveError::Tool("x".into())))]);
        let g = fake("g", vec![("1", Ok(251))]);
        let c = chain(vec![a, b, g], Tier::High, &[]);
        let (s, _) = rt().block_on(c.resolve("v")).unwrap();
        assert_eq!((s.resolver, s.format.itag, s.degraded), ("g", 251, true));
    }

    #[test]
    fn podcast_episode_stops_at_standard() {
        let (a, b) = (fake("a", vec![("1", Ok(251))]), fake("b", vec![("1", Ok(251))]));
        let c = chain(vec![a, b.clone()], Tier::High, &[]);
        c.note_podcast_episode("v");
        let (s, _) = rt().block_on(c.resolve("v")).unwrap();
        assert!(!s.degraded);
        assert_eq!(b.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn standard_entitlement_accepts_251() {
        let a = fake("a", vec![("1", Ok(251))]);
        let c = chain(vec![a], Tier::Standard, &[]);
        let (s, _) = rt().block_on(c.resolve("v")).unwrap();
        assert!(!s.degraded);
    }

    #[test]
    fn disabled_units_are_skipped() {
        let a = fake("a", vec![("1", Ok(774)), ("2", Ok(774))]);
        let b = fake("b", vec![("1", Ok(141))]);
        let c = chain(vec![a.clone(), b], Tier::High, &["a/1"]);
        assert_eq!(c.unit_keys(), vec!["a/2", "b/1"]);
        let c = chain(vec![a, fake("b", vec![("1", Ok(141))])], Tier::High, &["a"]);
        let (s, _) = rt().block_on(c.resolve("v")).unwrap();
        assert_eq!(s.resolver, "b");
    }

    #[test]
    fn all_fail_reports_every_attempt() {
        let a = fake("a", vec![("1", Err(ResolveError::Unplayable("private".into())))]);
        let b = fake("b", vec![("1", Err(ResolveError::Unplayable("private".into())))]);
        let c = chain(vec![a, b], Tier::High, &[]);
        let e = rt().block_on(c.resolve("v")).unwrap_err();
        assert_eq!(e.attempts.len(), 2);
        assert!(e.video_unplayable());
        // Unplayable videos don't put units into cooldown.
        assert!(c.health_report().iter().all(|(_, st, _)| st == "healthy"));
    }

    /// Fails until `healed` is set.
    struct Flaky {
        healed: std::sync::atomic::AtomicBool,
        inner: Arc<Fake>,
    }

    #[async_trait::async_trait]
    impl StreamResolver for Flaky {
        fn name(&self) -> &'static str {
            "flaky"
        }
        fn clients(&self) -> Vec<String> {
            vec!["1".into()]
        }
        async fn resolve(&self, v: &str, c: &str) -> Result<ResolvedStream, ResolveError> {
            if self.healed.load(Ordering::SeqCst) {
                self.inner.resolve(v, c).await.map(|mut s| {
                    s.resolver = "flaky";
                    s
                })
            } else {
                Err(ResolveError::Forbidden { status: 403, detail: "test".into() })
            }
        }
    }

    #[test]
    fn retest_brings_unit_back() {
        serve_ok();
        let flaky = Arc::new(Flaky { healed: false.into(), inner: fake("x", vec![("1", Ok(774))]) });
        let b = fake("b", vec![("1", Ok(141))]);
        let rs: Vec<Arc<dyn StreamResolver>> = vec![flaky.clone(), b];
        let c = ResolverChain::new(rs, Tier::High, Health::in_memory(Duration::from_millis(50)), &[]);
        let rt = rt();
        let (s, _) = rt.block_on(c.resolve("v1")).unwrap();
        assert_eq!(s.resolver, "b");
        // Still cooling → nothing to retest.
        assert!(rt.block_on(c.retest("v")).is_empty());
        std::thread::sleep(Duration::from_millis(80));
        // Due now, but still broken → retest fails, unit stays at the back.
        let r = rt.block_on(c.retest("v"));
        assert_eq!(r.len(), 1);
        assert!(matches!(r[0].outcome, AttemptOutcome::Failed(_)));
        assert_eq!(rt.block_on(c.resolve("v2")).unwrap().0.resolver, "b");
        // Upstream fixed → after the cooldown the retest passes and the unit is first again.
        flaky.healed.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(80));
        let r = rt.block_on(c.retest("v"));
        assert!(matches!(r[0].outcome, AttemptOutcome::Accepted(_)));
        let (s, att) = rt.block_on(c.resolve("v3")).unwrap();
        assert_eq!((s.resolver, att.len()), ("flaky", 1));
    }
}
