//! Start a quiet browser refresh only after the account check indicates sign-out.
//! Rate-limited so a broken endpoint can't make us launch the browser in a loop.

use super::browser::{self, Browser};
use super::jar::CookieJar;
use super::signin::{self, SignInError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// At most one failure-triggered refresh per this long.
const MIN_INTERVAL: Duration = Duration::from_secs(10 * 60);

pub struct Refresher {
    jar: Arc<CookieJar>,
    /// Last time a failing call made us check the cookies and they were fine.
    last_ok_check: Mutex<Option<Instant>>,
    last: Mutex<Option<Instant>>,
    running: tokio::sync::Mutex<()>,
    /// Set when a refresh found the profile signed out (password changed, session revoked):
    /// the UI shows the sign-in prompt again.
    pub needs_sign_in: AtomicBool,
    on_change: Arc<dyn Fn() + Send + Sync>,
}

impl Refresher {
    pub fn new(jar: Arc<CookieJar>, on_change: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { jar, last_ok_check: Mutex::new(None), last: Mutex::new(None), running: tokio::sync::Mutex::new(()), needs_sign_in: AtomicBool::new(false), on_change }
    }

    fn browser() -> Option<Browser> {
        browser::remembered()
    }

    /// Headless refresh now (unless one ran within `min_interval`). Returns true if any
    /// cookie changed.
    pub async fn refresh(&self, why: &str, min_interval: Duration) -> bool {
        if !self.jar.signed_in() {
            return false;
        }
        let _g = self.running.lock().await;
        {
            let mut last = self.last.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < min_interval) {
                return false;
            }
            *last = Some(Instant::now());
        }
        let Some(b) = Self::browser() else {
            warn!("cookie refresh ({why}): no remembered sign-in browser/profile");
            return false;
        };
        info!(why, browser = %b.name, "refreshing cookies (headless)");
        let started = Instant::now();
        let old = self.jar.snapshot();
        let res = tokio::task::spawn_blocking(move || signin::capture(&b, &old, true)).await;
        info!(ms = started.elapsed().as_millis() as u64, "browser refresh finished");
        match res {
            Ok(Ok(cookies)) => {
                let changed = self.jar.merge(&cookies);
                if !changed.is_empty() {
                    if let Err(e) = self.jar.save() {
                        warn!("saving cookie jar: {e}");
                    }
                }
                info!(changed = changed.len(), "cookie refresh done");
                (self.on_change)();
                !changed.is_empty()
            }
            Ok(Err(SignInError::NotSignedIn)) => {
                warn!("cookie refresh: the sign-in profile is signed out; sign-in needed");
                self.needs_sign_in.store(true, Ordering::Relaxed);
                (self.on_change)();
                false
            }
            Ok(Err(e)) => {
                warn!("cookie refresh failed: {e}");
                false
            }
            Err(e) => {
                warn!("cookie refresh task: {e}");
                false
            }
        }
    }
}

#[async_trait::async_trait]
impl crate::api::AuthRefresh for Refresher {
    /// A call failed: first check (one request) whether the cookies still sign us in; only if
    /// they don't, refresh them headlessly. The check itself runs at most every 5 minutes.
    async fn refresh_after_failure(&self) -> bool {
        if self.last_ok_check.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(300)) {
            return false;
        }
        let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(12)).build() else { return false };
        match super::check_account(&http, &self.jar).await {
            Ok(a) if a.signed_in => {
                *self.last_ok_check.lock().unwrap() = Some(Instant::now());
                false
            }
            Ok(_) => self.refresh("API calls failing and the account check says signed out", MIN_INTERVAL).await,
            Err(e) => {
                warn!("account check after API failure: {e}");
                false
            }
        }
    }
}
