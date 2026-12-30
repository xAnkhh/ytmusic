//! auth-spike detect | login | capture | check
//!
//! Never prints cookie values.

#[path = "../../common/dpapi.rs"]
mod dpapi;
#[path = "../../common/cookies.rs"]
mod cookies;

use cookies::Cookie;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Chromium,
    Firefox,
}

#[derive(Debug)]
struct Browser {
    prog_id: String,
    exe: PathBuf,
    /// Short id used for the profile folder name, e.g. "brave".
    id: String,
    family: Family,
}

// ---------------------------------------------------------------- detection

fn default_browser() -> Result<Browser, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let base = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https";
    // Newer Windows 11 builds keep the choice in UserChoiceLatest\ProgId (value "ProgId");
    // older ones in UserChoice (value "ProgId").
    let prog_id: String = hkcu
        .open_subkey(format!(r"{base}\UserChoiceLatest\ProgId"))
        .and_then(|k| k.get_value("ProgId"))
        .or_else(|_| hkcu.open_subkey(format!(r"{base}\UserChoice")).and_then(|k| k.get_value("ProgId")))
        .map_err(|e| format!("no https UserChoice: {e}"))?;
    let cmd: String = RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(format!(r"{prog_id}\shell\open\command"))
        .and_then(|k| k.get_value(""))
        .map_err(|e| format!("no open command for {prog_id}: {e}"))?;
    let exe = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else {
        cmd.split_whitespace().next().unwrap_or("").to_string()
    };
    let exe = PathBuf::from(exe);
    let file = exe.file_name().and_then(|f| f.to_str()).unwrap_or("").to_ascii_lowercase();
    let (id, family) = match file.as_str() {
        "chrome.exe" => ("chrome", Family::Chromium),
        "msedge.exe" => ("edge", Family::Chromium),
        "brave.exe" => ("brave", Family::Chromium),
        "vivaldi.exe" => ("vivaldi", Family::Chromium),
        "opera.exe" | "launcher.exe" if prog_id.to_ascii_lowercase().contains("opera") => ("opera", Family::Chromium),
        "chromium.exe" => ("chromium", Family::Chromium),
        "firefox.exe" => ("firefox", Family::Firefox),
        "librewolf.exe" => ("librewolf", Family::Firefox),
        "waterfox.exe" => ("waterfox", Family::Firefox),
        "zen.exe" => ("zen", Family::Firefox),
        _ => return Err(format!("unsupported default browser: {file} ({prog_id})")),
    };
    Ok(Browser { prog_id, exe, id: id.to_string(), family })
}

fn profile_dir(b: &Browser) -> PathBuf {
    cookies::app_dir().join("login-profile").join(&b.id)
}

/// Chromium's major version, from the version-named folder next to the exe
/// (e.g. Application\158.1.100.62). Used to send a normal (non-"Headless") UA.
fn chromium_major(exe: &Path) -> Option<u32> {
    std::fs::read_dir(exe.parent()?)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| {
            let parts: Vec<_> = n.split('.').collect();
            (parts.len() == 4 && parts.iter().all(|p| p.parse::<u32>().is_ok())).then(|| parts[0].parse().unwrap())
        })
        .max()
}

// ---------------------------------------------------------------- login

fn login(b: &Browser) {
    assert_eq!(b.family, Family::Chromium, "spike only implements Chromium-family capture");
    let prof = profile_dir(b);
    std::fs::create_dir_all(&prof).expect("create profile dir");
    println!("opening {} with profile {}", b.exe.display(), prof.display());
    println!("sign in to YouTube Music in that window, then close the window.");
    let mut child = Command::new(&b.exe)
        .arg(format!("--user-data-dir={}", prof.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("https://music.youtube.com/")
        .spawn()
        .expect("launch browser");
    let status = child.wait();
    println!("browser process exited ({status:?}); waiting for the profile to be released…");
    wait_profile_released(&prof, Duration::from_secs(60));
    capture(b);
}

/// Chromium holds `<user-data-dir>\lockfile` open while running (deleted on close).
fn wait_profile_released(prof: &Path, max: Duration) -> bool {
    let lock = prof.join("lockfile");
    let t = Instant::now();
    while t.elapsed() < max {
        if !lock.exists() || std::fs::remove_file(&lock).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

// ---------------------------------------------------------------- capture (headless CDP)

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
        loop {
            let m = self.ws.read().map_err(|e| e.to_string())?;
            let Ok(text) = m.to_text() else { continue };
            let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(v["result"].clone());
            }
        }
    }
}

fn kill_tree(child: &mut Child) {
    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).output();
    let _ = child.wait();
}

fn capture(b: &Browser) {
    let prof = profile_dir(b);
    if !prof.exists() {
        eprintln!("no profile at {} — run `login` first", prof.display());
        std::process::exit(1);
    }
    if !wait_profile_released(&prof, Duration::from_secs(5)) {
        eprintln!("profile is in use (window still open?)");
        std::process::exit(1);
    }
    let port_file = prof.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);
    let ua = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
        chromium_major(&b.exe).unwrap_or(140)
    );
    let t0 = Instant::now();
    let mut child = Command::new(&b.exe)
        .arg("--headless")
        .arg(format!("--user-data-dir={}", prof.display()))
        .arg("--remote-debugging-port=0")
        .arg("--remote-allow-origins=http://127.0.0.1")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(format!("--user-agent={ua}"))
        .arg("about:blank")
        .spawn()
        .expect("launch headless browser");

    let result = (|| -> Result<Vec<Cookie>, String> {
        let t = Instant::now();
        let (port, path) = loop {
            if let Ok(s) = std::fs::read_to_string(&port_file) {
                let mut l = s.lines();
                if let (Some(p), Some(path)) = (l.next(), l.next()) {
                    break (p.trim().to_string(), path.trim().to_string());
                }
            }
            if t.elapsed() > Duration::from_secs(15) {
                return Err("no DevToolsActivePort after 15 s".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let (ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}{path}")).map_err(|e| format!("ws connect: {e}"))?;
        let mut cdp = Cdp { ws, next_id: 0 };
        println!("CDP connected after {} ms", t0.elapsed().as_millis());
        // Load YT Music so the session is exercised and rotated cookies get written.
        cdp.call("Target.createTarget", json!({ "url": "https://music.youtube.com/" }))?;
        std::thread::sleep(Duration::from_secs(6));
        let r = cdp.call("Storage.getCookies", json!({}))?;
        let all: Vec<Cookie> = serde_json::from_value(r["cookies"].clone()).map_err(|e| e.to_string())?;
        let _ = cdp.call("Browser.close", json!({}));
        Ok(all)
    })();

    // Make sure the browser is gone.
    let t = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            _ if t.elapsed() > Duration::from_secs(5) => {
                println!("browser did not exit after Browser.close; killing it");
                kill_tree(&mut child);
                break;
            }
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    let released = wait_profile_released(&prof, Duration::from_secs(10));
    println!("headless browser ran {:.1} s; profile released: {released}", t0.elapsed().as_secs_f64());

    let all = match result {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capture failed: {e}");
            std::process::exit(1);
        }
    };
    let keep: Vec<Cookie> = all
        .into_iter()
        .filter(|c| {
            let d = c.domain.trim_start_matches('.');
            d == "youtube.com" || d.ends_with(".youtube.com") || d == "google.com" || d.ends_with(".google.com")
        })
        .collect();
    let mut names: Vec<String> = keep.iter().map(|c| format!("{}@{}", c.name, c.domain)).collect();
    names.sort();
    println!("{} cookies kept (youtube.com/google.com): {}", keep.len(), names.join(", "));
    let yt_names: Vec<&str> = keep.iter().filter(|c| c.domain.ends_with("youtube.com")).map(|c| c.name.as_str()).collect();
    for must in ["SAPISID", "__Secure-3PAPISID", "SID", "LOGIN_INFO"] {
        println!("  {must} on youtube.com: {}", if yt_names.contains(&must) { "yes" } else { "NO" });
    }
    if let Ok(old) = cookies::load(&cookies::jar_path()) {
        let changed: Vec<String> = keep
            .iter()
            .filter(|c| !old.iter().any(|o| o.name == c.name && o.domain == c.domain && o.value == c.value))
            .map(|c| format!("{}@{}", c.name, c.domain))
            .collect();
        println!("vs saved jar: {} new/rotated cookies: {}", changed.len(), changed.join(", "));
    }
    let p = cookies::save(&keep).expect("save cookie jar");
    println!("saved (DPAPI-encrypted) to {}", p.display());
}

// ---------------------------------------------------------------- check (authed requests)

fn sapisidhash(sapisid: &str, origin: &str) -> String {
    use sha1::{Digest, Sha1};
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut h = Sha1::new();
    h.update(format!("{ts} {sapisid} {origin}"));
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("{ts}_{hex}")
}

/// First string found under any key named `key`, depth-first.
fn find_text(v: &Value, key: &str) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(x) = m.get(key) {
                if let Some(s) = x.as_str() {
                    return Some(s.to_string());
                }
                if let Some(s) = x.pointer("/runs/0/text").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
                if let Some(s) = x.get("simpleText").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
            }
            m.values().find_map(|c| find_text(c, key))
        }
        Value::Array(a) => a.iter().find_map(|c| find_text(c, key)),
        _ => None,
    }
}

async fn check() {
    let jar = cookies::load(&cookies::jar_path()).expect("load cookie jar (run login/capture first)");
    let yt_cookie = cookies::header_for(&jar, "music.youtube.com");
    let sapisid = jar
        .iter()
        .find(|c| c.name == "SAPISID" && c.domain.ends_with("youtube.com"))
        .or_else(|| jar.iter().find(|c| c.name == "__Secure-3PAPISID" && c.domain.ends_with("youtube.com")))
        .map(|c| c.value.clone())
        .expect("no SAPISID cookie — not signed in?");
    let http = reqwest::Client::builder().gzip(true).build().unwrap();
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

    // 1. Account name via account_menu (WEB_REMIX).
    let page = http
        .get("https://music.youtube.com/")
        .header("User-Agent", ua)
        .header("Cookie", &yt_cookie)
        .send()
        .await
        .expect("GET music.youtube.com")
        .text()
        .await
        .unwrap();
    let cver = page
        .split_once("\"INNERTUBE_CLIENT_VERSION\":\"")
        .and_then(|(_, r)| r.split_once('"'))
        .map(|(v, _)| v.to_string())
        .unwrap_or_else(|| "1.20260101.01.00".into());
    let logged_in_flag = page.contains("\"LOGGED_IN\":true");
    println!("music.youtube.com page: LOGGED_IN={logged_in_flag}, client version {cver}");
    let origin = "https://music.youtube.com";
    let r = http
        .post("https://music.youtube.com/youtubei/v1/account/account_menu?prettyPrint=false")
        .header("User-Agent", ua)
        .header("Cookie", &yt_cookie)
        .header("Origin", origin)
        .header("X-Origin", origin)
        .header("X-Goog-AuthUser", "0")
        .header("Authorization", format!("SAPISIDHASH {}", sapisidhash(&sapisid, origin)))
        .json(&json!({ "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": cver, "hl": "en" } } }))
        .send()
        .await
        .expect("account_menu");
    let status = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    println!(
        "account_menu: HTTP {status}, account name: {:?}, handle: {:?}",
        find_text(&v, "accountName"),
        find_text(&v, "channelHandle")
    );

    // 2. Premium? (yt-dlp's method: the youtube.com topbar logo is YOUTUBE_PREMIUM_LOGO.)
    let www_cookie = cookies::header_for(&jar, "www.youtube.com");
    let www = http
        .get("https://www.youtube.com/")
        .header("User-Agent", ua)
        .header("Cookie", &www_cookie)
        .send()
        .await
        .expect("GET www.youtube.com")
        .text()
        .await
        .unwrap();
    println!(
        "Premium (topbar logo): {}",
        if www.contains("YOUTUBE_PREMIUM_LOGO") { "YES" } else if www.contains("\"LOGGED_IN\":true") { "no (logged in, standard logo)" } else { "unknown (not logged in on www?)" }
    );

    // 2b. Raw library playlists browse, to see what ytmapi-rs's parser trips on.
    let r = http
        .post("https://music.youtube.com/youtubei/v1/browse?prettyPrint=false")
        .header("User-Agent", ua)
        .header("Cookie", &yt_cookie)
        .header("Origin", origin)
        .header("X-Origin", origin)
        .header("X-Goog-AuthUser", "0")
        .header("Authorization", format!("SAPISIDHASH {}", sapisidhash(&sapisid, origin)))
        .json(&json!({ "browseId": "FEmusic_liked_playlists", "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": cver, "hl": "en" } } }))
        .send()
        .await
        .expect("browse");
    let v: Value = r.json().await.unwrap_or(Value::Null);
    let items = v
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/gridRenderer/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    println!("raw library grid: {} items", items.len());
    for (i, it) in items.iter().enumerate() {
        let m = &it["musicTwoRowItemRenderer"];
        let title = m.pointer("/title/runs/0/text").and_then(Value::as_str).unwrap_or("<no title / other renderer>");
        let runs: Vec<&str> = m
            .pointer("/subtitle/runs")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|r| r["text"].as_str()).collect())
            .unwrap_or_default();
        println!("  [{i}] {title:?}  subtitle runs ({}): {runs:?}", runs.len());
    }

    // 3. Library playlists via ytmapi-rs (its BrowserToken: Cookie header + SAPISIDHASH).
    let t = Instant::now();
    match ytmapi_rs::YtMusicBuilder::new_rustls_tls().with_browser_token_cookie(yt_cookie.clone()).build().await {
        Ok(yt) => {
            match yt.get_library_playlists().await {
                Ok(pl) => {
                    println!("ytmapi-rs get_library_playlists: {} playlists in {} ms", pl.len(), t.elapsed().as_millis());
                    for p in pl.iter().take(5) {
                        println!("  - {} ({})", p.title, p.tracks);
                    }
                }
                Err(e) => println!("ytmapi-rs get_library_playlists FAILED: {e}"),
            }
            let t = Instant::now();
            match yt.get_library_songs().await {
                Ok(s) => println!("ytmapi-rs get_library_songs: OK, {} songs on first page ({} ms)", s.len(), t.elapsed().as_millis()),
                Err(e) => println!("ytmapi-rs get_library_songs FAILED: {e}"),
            }
            let t = Instant::now();
            match yt.get_history().await {
                Ok(h) => println!(
                    "ytmapi-rs get_history: OK, {} periods, {} items ({} ms)",
                    h.len(),
                    h.iter().map(|p| p.items.len()).sum::<usize>(),
                    t.elapsed().as_millis()
                ),
                Err(e) => println!("ytmapi-rs get_history FAILED: {e}"),
            }
        }
        Err(e) => println!("ytmapi-rs build FAILED: {e}"),
    }
}

// ---------------------------------------------------------------- main

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let b = match default_browser() {
        Ok(b) => b,
        Err(e) => {
            // Fall back to Edge only if the default can't be identified/supported.
            eprintln!("default browser: {e}; falling back to Edge");
            Browser {
                prog_id: "MSEdgeHTM".into(),
                exe: PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
                id: "edge".into(),
                family: Family::Chromium,
            }
        }
    };
    match cmd.as_str() {
        "detect" => println!("{b:#?}\nprofile dir: {}\nchromium major: {:?}", profile_dir(&b).display(), chromium_major(&b.exe)),
        "login" => login(&b),
        "capture" => capture(&b),
        "check" => tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(check()),
        _ => eprintln!("usage: auth-spike detect | login | capture | check"),
    }
}
