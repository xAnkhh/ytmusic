//! One-time sign-in in the user's default browser (dedicated profile, nothing attached), then
//! automatic cookie capture, and quiet headless refreshes later.
//!
//! - Chromium family: capture = relaunch the same profile headless with a DevTools port on
//!   127.0.0.1, open music.youtube.com, read cookies over CDP (`Storage.getCookies`), close.
//! - Firefox family: capture = copy `cookies.sqlite` (+ `-wal`) from the profile and read it;
//!   refresh = run the profile headless on music.youtube.com for a few seconds first.
//!
//! Everything here blocks (processes, sockets, files); callers run it on the blocking pool.
//! Cookie values are never logged.

use super::browser::{Browser, Family, chromium_major};
use super::jar::Cookie;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use tracing::{info, warn};

const START_URL: &str = "https://music.youtube.com/";
/// Cookies that rotate on a normal page visit (seen in the spike).
const ROTATING: &[&str] = &["SIDCC", "__Secure-1PSIDTS", "__Secure-3PSIDTS", "__Secure-3PSIDCC", "__Secure-1PSIDCC"];

#[derive(Debug, thiserror::Error)]
pub enum SignInError {
    #[error("{0}")]
    Browser(String),
    #[error("the browser profile is still in use (is the sign-in window still open?)")]
    ProfileBusy,
    #[error("not signed in to YouTube in that browser window")]
    NotSignedIn,
    #[error("cookie capture failed: {0}")]
    Capture(String),
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
fn hide_console(cmd: &mut Command) {
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
}

// ---------------------------------------------------------------- sign-in window

/// The visible sign-in window. The user signs in there (2FA included) and closes it.
pub struct SignInWindow {
    pub browser: Browser,
    child: Child,
}

impl SignInWindow {
    /// Launch the browser as a normal window on the dedicated profile. No debugging port, no
    /// automation flags: Google blocks sign-in in automated browsers.
    pub fn open(b: &Browser) -> Result<Self, SignInError> {
        let prof = b.profile_dir();
        std::fs::create_dir_all(&prof).map_err(|e| SignInError::Browser(format!("create profile folder: {e}")))?;
        let mut cmd = Command::new(&b.exe);
        match b.family {
            Family::Chromium => {
                cmd.arg(format!("--user-data-dir={}", prof.display())).arg("--no-first-run").arg("--no-default-browser-check").arg(START_URL);
            }
            Family::Firefox => {
                cmd.arg("-profile").arg(&prof).arg("-no-remote").arg(START_URL);
            }
        }
        let child = cmd.spawn().map_err(|e| SignInError::Browser(format!("could not start {}: {e}", b.name)))?;
        info!(browser = %b.name, "sign-in window opened");
        Ok(Self { browser: b.clone(), child })
    }

    /// Ask the browser to close (WM_CLOSE via `taskkill` without /F, so it saves its cookies
    /// like a normal close). Used by the app's "Done" button.
    pub fn request_close(&mut self) {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/T", "/PID", &self.child.id().to_string()]);
        hide_console(&mut cmd);
        let _ = cmd.output();
    }

    /// Wait until the window was closed and the profile is free. Every 250 ms it checks
    /// `cancel` (give up) and `close_req` (the app's "Done" button: close the window for the
    /// user). Waits on the profile lock, not the PID, because some browsers hand off to
    /// another process (Firefox's launcher, Opera's launcher.exe).
    pub fn wait_closed(&mut self, close_req: &std::sync::atomic::AtomicBool, cancel: &std::sync::atomic::AtomicBool) -> bool {
        use std::sync::atomic::Ordering;
        let lock = self.browser.lock_file();
        let t = Instant::now();
        // Give the browser time to take the lock.
        while !lock.exists() && t.elapsed() < Duration::from_secs(30) {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if close_req.swap(false, Ordering::Relaxed) {
                self.request_close();
            }
            if let Ok(Some(_)) = self.child.try_wait() {
                if !lock.exists() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if close_req.swap(false, Ordering::Relaxed) {
                self.request_close();
            }
            if profile_free(&lock) {
                let _ = self.child.try_wait();
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// The lock file is gone, or can be deleted (Windows refuses while the browser holds it).
fn profile_free(lock: &Path) -> bool {
    !lock.exists() || std::fs::remove_file(lock).is_ok()
}

fn wait_profile_free(lock: &Path, max: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < max {
        if profile_free(lock) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

// ---------------------------------------------------------------- capture

/// Read the profile's YouTube/Google cookies. For Chromium this runs the profile headless for
/// a few seconds (which also rotates short-lived cookies); for Firefox it reads the database,
/// after a headless visit when `refresh` is set. `old` (the saved jar) lets the Chromium path
/// stop as soon as the rotation has happened instead of waiting a fixed time.
pub fn capture(b: &Browser, old: &[Cookie], refresh: bool) -> Result<Vec<Cookie>, SignInError> {
    if !b.profile_dir().exists() {
        return Err(SignInError::NotSignedIn);
    }
    if !wait_profile_free(&b.lock_file(), Duration::from_secs(5)) {
        return Err(SignInError::ProfileBusy);
    }
    let t = Instant::now();
    let all = match b.family {
        Family::Chromium => capture_chromium(b, old)?,
        Family::Firefox => {
            if refresh {
                firefox_headless_visit(b);
            }
            read_firefox_cookies(&b.profile_dir())?
        }
    };
    let keep: Vec<Cookie> = all.into_iter().filter(|c| super::jar::is_ours(&c.domain)).collect();
    info!(browser = %b.name, cookies = keep.len(), ms = t.elapsed().as_millis() as u64, "cookies captured");
    if !keep.iter().any(|c| (c.name == "SAPISID" || c.name == "__Secure-3PAPISID") && c.domain.ends_with("youtube.com")) {
        return Err(SignInError::NotSignedIn);
    }
    Ok(keep)
}

const CDP_TIMEOUT: Duration = Duration::from_secs(10);

struct Cdp {
    ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    next_id: u64,
}

impl Cdp {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.ws.send(tungstenite::Message::Text(msg.into())).map_err(|e| e.to_string())?;
        let started = Instant::now();
        loop {
            if started.elapsed() > CDP_TIMEOUT {
                return Err(format!("{method}: no answer"));
            }
            let m = self.ws.read().map_err(|e| e.to_string())?;
            let Ok(text) = m.to_text() else { continue };
            let Ok(v) = serde_json::from_str::<Value>(text) else { continue };
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(v["result"].clone());
            }
        }
    }

    fn cookies(&mut self) -> Result<Vec<Cookie>, String> {
        let r = self.call("Storage.getCookies", json!({}))?;
        serde_json::from_value(r["cookies"].clone()).map_err(|e| e.to_string())
    }
}

fn kill_tree(child: &mut Child) {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/T", "/F", "/PID", &child.id().to_string()]);
    hide_console(&mut cmd);
    let _ = cmd.output();
    let _ = child.wait();
}

fn capture_chromium(b: &Browser, old: &[Cookie]) -> Result<Vec<Cookie>, SignInError> {
    let prof = b.profile_dir();
    let port_file = prof.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);
    // Headless sends "HeadlessChrome" in its UA unless overridden; use the normal one.
    let ua = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
        chromium_major(&b.exe).unwrap_or(140)
    );
    let mut cmd = Command::new(&b.exe);
    cmd.arg("--headless")
        .arg(format!("--user-data-dir={}", prof.display()))
        .arg("--remote-debugging-port=0")
        .arg("--remote-allow-origins=http://127.0.0.1")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        // Keep the few seconds this runs as light as possible (~1.1 GB peak without).
        .arg("--disable-gpu")
        .arg("--disable-extensions")
        .arg("--mute-audio")
        .arg("--blink-settings=imagesEnabled=false")
        .arg("--renderer-process-limit=1")
        .arg(format!("--user-agent={ua}"))
        .arg("about:blank");
    hide_console(&mut cmd);
    let t0 = Instant::now();
    let mut child = cmd.spawn().map_err(|e| SignInError::Browser(format!("could not start {} headless: {e}", b.name)))?;

    let result = (|| -> Result<Vec<Cookie>, String> {
        let (port, path) = loop {
            if let Ok(s) = std::fs::read_to_string(&port_file) {
                let mut l = s.lines();
                if let (Some(p), Some(path)) = (l.next(), l.next()) {
                    break (p.trim().to_string(), path.trim().to_string());
                }
            }
            if t0.elapsed() > Duration::from_secs(15) {
                return Err("no DevToolsActivePort after 15 s".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let (ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}{path}")).map_err(|e| format!("ws connect: {e}"))?;
        if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(CDP_TIMEOUT)).map_err(|e| e.to_string())?;
        }
        let mut cdp = Cdp { ws, next_id: 0 };
        // Load YT Music so the session is exercised and rotated cookies get written.
        cdp.call("Target.createTarget", json!({ "url": START_URL }))?;
        let old_rot: Vec<(&str, &str)> =
            old.iter().filter(|c| ROTATING.contains(&c.name.as_str())).map(|c| (c.name.as_str(), c.value.as_str())).collect();
        let started = Instant::now();
        let mut cookies = Vec::new();
        // At least 2.5 s (page load + first requests); stop as soon as a rotating cookie
        // changed versus the saved jar; never more than 8 s.
        std::thread::sleep(Duration::from_millis(2500));
        while started.elapsed() < Duration::from_secs(8) {
            cookies = cdp.cookies()?;
            let rotated = old_rot.is_empty()
                || cookies.iter().any(|c| old_rot.iter().any(|(n, v)| *n == c.name && *v != c.value));
            if rotated && started.elapsed() >= Duration::from_millis(2500) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let _ = cdp.call("Browser.close", json!({}));
        Ok(cookies)
    })();

    let t = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            _ if t.elapsed() > Duration::from_secs(5) => {
                warn!("headless browser did not exit after Browser.close; killing it");
                kill_tree(&mut child);
                break;
            }
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    let released = wait_profile_free(&b.lock_file(), Duration::from_secs(10));
    info!(secs = format!("{:.1}", t0.elapsed().as_secs_f64()), released, "headless capture finished");
    result.map_err(SignInError::Capture)
}

/// Run the Firefox profile headless on YT Music for a few seconds so it rotates cookies.
fn firefox_headless_visit(b: &Browser) {
    let mut cmd = Command::new(&b.exe);
    cmd.arg("--headless").arg("-profile").arg(b.profile_dir()).arg("-no-remote").arg(START_URL);
    hide_console(&mut cmd);
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::sleep(Duration::from_secs(8));
            kill_tree(&mut child);
            wait_profile_free(&b.lock_file(), Duration::from_secs(10));
        }
        Err(e) => warn!("firefox headless refresh: {e}"),
    }
}

/// Read cookies from a Firefox profile. The database is copied first (with its WAL) because
/// the browser may hold it.
pub fn read_firefox_cookies(profile: &Path) -> Result<Vec<Cookie>, SignInError> {
    let src = profile.join("cookies.sqlite");
    if !src.exists() {
        return Err(SignInError::NotSignedIn);
    }
    let tmp = crate::paths::tmp_dir().join(format!("ffcookies-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| SignInError::Capture(e.to_string()))?;
    let db = tmp.join("cookies.sqlite");
    let result = (|| {
        std::fs::copy(&src, &db).map_err(|e| e.to_string())?;
        for ext in ["-wal", "-shm"] {
            let s = PathBuf::from(format!("{}{ext}", src.display()));
            if s.exists() {
                let _ = std::fs::copy(&s, format!("{}{ext}", db.display()));
            }
        }
        let conn = rusqlite::Connection::open(&db).map_err(|e| e.to_string())?;
        let mut st = conn
            .prepare("SELECT name, value, host, path, expiry, isSecure, isHttpOnly FROM moz_cookies WHERE host LIKE '%youtube.com' OR host LIKE '%google.com'")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| {
                let expiry: i64 = r.get(4)?;
                Ok(Cookie {
                    name: r.get(0)?,
                    value: r.get(1)?,
                    domain: r.get(2)?,
                    path: r.get(3)?,
                    expires: firefox_expiry_secs(expiry),
                    secure: r.get::<_, i64>(5)? != 0,
                    http_only: r.get::<_, i64>(6)? != 0,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result.map_err(SignInError::Capture)
}

/// `moz_cookies.expiry` has been seconds; newer builds have been reported to store
/// milliseconds. Values past year ~5000 in seconds are treated as milliseconds.
fn firefox_expiry_secs(v: i64) -> f64 {
    if v > 100_000_000_000 { v as f64 / 1000.0 } else { v as f64 }
}

/// Delete the dedicated profile (sign out). The profile folder *is* the Google login.
pub fn delete_profile(b: &Browser) -> std::io::Result<()> {
    let _ = wait_profile_free(&b.lock_file(), Duration::from_secs(5));
    match std::fs::remove_dir_all(b.profile_dir()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn firefox_expiry_units() {
        assert_eq!(firefox_expiry_secs(1_900_000_000), 1_900_000_000.0);
        assert_eq!(firefox_expiry_secs(1_900_000_000_000), 1_900_000_000.0);
    }

    #[test]
    fn reads_firefox_db() {
        let dir = tempfile::tempdir().unwrap();
        let conn = rusqlite::Connection::open(dir.path().join("cookies.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT, name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER, lastAccessed INTEGER, creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER);
             INSERT INTO moz_cookies VALUES (1,'','SAPISID','v1','.youtube.com','/',1900000000,0,0,1,0);
             INSERT INTO moz_cookies VALUES (2,'','SID','v2','.google.com','/',1900000000000,0,0,1,1);
             INSERT INTO moz_cookies VALUES (3,'','X','v3','.example.com','/',1900000000,0,0,0,0);",
        )
        .unwrap();
        drop(conn);
        let mut c = read_firefox_cookies(dir.path()).unwrap();
        c.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "SAPISID");
        assert_eq!(c[1].name, "SID");
        assert!(c[1].http_only);
        assert_eq!(c[1].expires, 1_900_000_000.0);
    }
}
