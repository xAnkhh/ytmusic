//! Health of each resolver unit (`resolver/client`).
//!
//! States (in memory):
//! - Healthy   : tried in priority order.
//! - Cooling   : failed recently; moved behind all healthy units for `cooldown` (default 1 h).
//! - RetestDue : cooldown over, or it was failing when the app last ran. Still only tried after
//!               healthy units, until a background `retest` (startup / hourly) shows it works.
//!
//! Net effect: whichever unit last worked is tried first, a broken higher-priority unit costs
//! nothing on the hot path, and it moves back to the front automatically once a retest passes.
//! Non-healthy units are still tried as a last resort, so the chain never gives up while
//! something might work.
//!
//! Counters are persisted (diagnostics + "was failing last session").

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(3600);

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct UnitStats {
    pub successes: u64,
    pub degraded: u64,
    pub failures: u64,
    pub consecutive_failures: u32,
    pub last_success_unix: Option<u64>,
    pub last_failure_unix: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Healthy,
    Cooling { until: Instant },
    RetestDue,
}

pub struct Health {
    path: Option<PathBuf>,
    stats: BTreeMap<String, UnitStats>,
    state: HashMap<String, State>,
    cooldown: Duration,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Health {
    pub fn in_memory(cooldown: Duration) -> Self {
        Self { path: None, stats: BTreeMap::new(), state: HashMap::new(), cooldown }
    }

    pub fn default_path() -> PathBuf {
        crate::paths::config_dir().join("resolver-health.json")
    }

    /// Load persisted counters. Units that were failing at the end of the last session start
    /// as RetestDue (they get retested in the background instead of costing the first track).
    pub fn load(path: PathBuf, cooldown: Duration) -> Self {
        let stats: BTreeMap<String, UnitStats> =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let state = stats
            .iter()
            .filter(|(_, s)| s.consecutive_failures > 0)
            .map(|(k, _)| (k.clone(), State::RetestDue))
            .collect();
        Self { path: Some(path), stats, state, cooldown }
    }

    fn save(&self) {
        if let Some(p) = &self.path {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            if let Err(e) = std::fs::write(p, serde_json::to_vec_pretty(&self.stats).unwrap()) {
                tracing::warn!("saving resolver health: {e}");
            }
        }
    }

    fn state_at(&self, unit: &str, now: Instant) -> State {
        match self.state.get(unit).copied().unwrap_or(State::Healthy) {
            State::Cooling { until } if now >= until => State::RetestDue,
            s => s,
        }
    }

    pub fn is_healthy(&self, unit: &str, now: Instant) -> bool {
        self.state_at(unit, now) == State::Healthy
    }

    /// Try order: healthy units in priority order, then the rest (last resort) in priority order.
    pub fn order(&self, units: &[String], now: Instant) -> Vec<String> {
        let (mut healthy, rest): (Vec<_>, Vec<_>) = units.iter().cloned().partition(|u| self.is_healthy(u, now));
        healthy.extend(rest);
        healthy
    }

    /// Units whose retest is due (to be called in the background at startup / hourly).
    pub fn retest_due(&self, units: &[String], now: Instant) -> Vec<String> {
        units.iter().filter(|u| self.state_at(u, now) == State::RetestDue).cloned().collect()
    }

    pub fn record_success(&mut self, unit: &str) {
        let s = self.stats.entry(unit.to_string()).or_default();
        s.successes += 1;
        s.consecutive_failures = 0;
        s.last_success_unix = Some(unix_now());
        self.state.insert(unit.to_string(), State::Healthy);
        self.save();
    }

    /// Worked, but below the account's entitlement. Not a failure: no cooldown.
    pub fn record_degraded(&mut self, unit: &str) {
        let s = self.stats.entry(unit.to_string()).or_default();
        s.degraded += 1;
        s.consecutive_failures = 0;
        s.last_success_unix = Some(unix_now());
        self.state.insert(unit.to_string(), State::Healthy);
        self.save();
    }

    pub fn record_failure(&mut self, unit: &str, err: &str, now: Instant) {
        let s = self.stats.entry(unit.to_string()).or_default();
        s.failures += 1;
        s.consecutive_failures += 1;
        s.last_failure_unix = Some(unix_now());
        s.last_error = Some(err.chars().take(300).collect());
        self.state.insert(unit.to_string(), State::Cooling { until: now + self.cooldown });
        self.save();
    }

    pub fn stats(&self) -> &BTreeMap<String, UnitStats> {
        &self.stats
    }

    /// Human-readable state, for the dev tool / logs.
    pub fn describe(&self, unit: &str, now: Instant) -> String {
        match self.state_at(unit, now) {
            State::Healthy => "healthy".into(),
            State::Cooling { until } => format!("cooling ({} s left)", until.saturating_duration_since(now).as_secs()),
            State::RetestDue => "retest due".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units() -> Vec<String> {
        vec!["a/1".into(), "b/1".into(), "c/1".into()]
    }

    #[test]
    fn fresh_order_is_priority_order() {
        let h = Health::in_memory(DEFAULT_COOLDOWN);
        assert_eq!(h.order(&units(), Instant::now()), units());
    }

    #[test]
    fn failed_unit_moves_to_back_then_becomes_retest_due() {
        let mut h = Health::in_memory(Duration::from_secs(60));
        let t0 = Instant::now();
        h.record_failure("a/1", "boom", t0);
        // Last worker first, failing one last (still tried as last resort).
        assert_eq!(h.order(&units(), t0), vec!["b/1", "c/1", "a/1"]);
        assert!(h.retest_due(&units(), t0).is_empty());
        let later = t0 + Duration::from_secs(61);
        assert_eq!(h.retest_due(&units(), later), vec!["a/1"]);
        // Still not back in front until a retest succeeds.
        assert_eq!(h.order(&units(), later), vec!["b/1", "c/1", "a/1"]);
        h.record_success("a/1");
        assert_eq!(h.order(&units(), later), units());
    }

    #[test]
    fn degraded_is_not_a_failure() {
        let mut h = Health::in_memory(DEFAULT_COOLDOWN);
        h.record_degraded("c/1");
        assert_eq!(h.order(&units(), Instant::now()), units());
        assert_eq!(h.stats()["c/1"].degraded, 1);
    }

    #[test]
    fn persisted_failures_start_as_retest_due() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("h.json");
        {
            let mut h = Health::load(p.clone(), DEFAULT_COOLDOWN);
            h.record_success("b/1");
            h.record_failure("a/1", "403", Instant::now());
        }
        let h = Health::load(p, DEFAULT_COOLDOWN);
        let now = Instant::now();
        assert_eq!(h.retest_due(&units(), now), vec!["a/1"]);
        assert_eq!(h.order(&units(), now), vec!["b/1", "c/1", "a/1"]);
        assert_eq!(h.stats()["a/1"].last_error.as_deref(), Some("403"));
    }
}
