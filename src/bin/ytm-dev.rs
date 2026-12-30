//! Developer console tool.
//!
//!   ytm-dev resolve <videoId>... [--guest]   resolve through the full chain (shows every attempt)
//!   ytm-dev retest <videoId>                 run the background retest of failed units
//!   ytm-dev health                           show per-unit health
//!   ytm-dev tools [--update]                 install / update-check yt-dlp + Deno
//!   ytm-dev update <version> <folder> [--download]   update check as if this were <version>
//!   ytm-dev api <what> [arg]                 API pages: searchall, album, artist, playlist, liked, libpl, libal, libar, history, name
//!   ytm-dev capture [--save]                 headless cookie refresh with the remembered sign-in profile
//!   ytm-dev play <videoId>... [--guest] [--session] [--exit-at-end] [--script "t:cmd;t:cmd"]
//!       Play through the real player. Keys (type + Enter): p pause/play, n next, b prev,
//!       s <sec> seek, v <0-100> volume, a <id> append, x <i> remove, j <i> jump, z shuffle,
//!       r repeat, l list, q quit. --script runs the same commands at given seconds
//!       (e.g. "20:s 120;30:n;45:q"). --session restores/saves queue+position like the app.
//!       --cache-dir <dir> uses another audio cache folder (tests).
//!
//! Failover testing: set YTMUSIC_DISABLE_RESOLVERS, e.g. `innertube` or `innertube,yt-dlp`.
//! Never prints cookie values.

use std::sync::Arc;
use std::time::Instant;
use ytmusic::auth::{CookieJar, check_account};
use ytmusic::stream::ResolverChain;
use ytmusic::tools::{Tool, Tools};

fn usage() -> ! {
    eprintln!("usage: ytm-dev resolve <videoId>... [--guest] | retest <videoId> | health | tools [--update] | play <videoId>... [--script ...]");
    std::process::exit(2)
}

async fn build_chain(guest: bool) -> ResolverChain {
    let tools = Arc::new(Tools::default_location());
    let jar = if guest {
        None
    } else {
        match CookieJar::load_default() {
            Ok(Some(j)) => Some(Arc::new(j)),
            Ok(None) => {
                eprintln!("(no cookie jar: running as guest)");
                None
            }
            Err(e) => {
                eprintln!("cookie jar unreadable ({e}): running as guest");
                None
            }
        }
    };
    let premium = match &jar {
        Some(j) => {
            let http = reqwest::Client::new();
            match check_account(&http, j).await {
                Ok(a) => {
                    println!("account: signed in = {}, premium = {}", a.signed_in, a.premium);
                    a.premium
                }
                Err(e) => {
                    println!("account check failed ({e}); assuming Premium for the quality guard");
                    true
                }
            }
        }
        None => {
            println!("account: guest");
            false
        }
    };
    let chain = ResolverChain::standard(jar, tools, premium);
    println!("entitled tier: {:?}; units: {}", chain.entitled(), chain.unit_keys().join(", "));
    if let Ok(d) = std::env::var(ytmusic::stream::chain::DISABLE_ENV) {
        println!("disabled via {}: {d}", ytmusic::stream::chain::DISABLE_ENV);
    }
    chain
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn,ytmusic=info".into()))
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { usage() };
    let guest = args.iter().any(|a| a == "--guest");
    // Positional args: skip flags and the value that follows a flag taking one.
    let mut rest: Vec<&String> = vec![];
    let mut skip = false;
    for a in &args[1..] {
        if skip {
            skip = false;
        } else if a == "--script" || a == "--cache-dir" {
            skip = true;
        } else if !a.starts_with("--") {
            rest.push(a);
        }
    }

    match cmd.as_str() {
        #[cfg(windows)]
        "update" => {
            let [version, dir] = rest[..] else { usage() };
            let u = ytmusic::update::Updater::new(dir.into(), ytmusic::update::RELEASES, version);
            match u.check(args.iter().any(|a| a == "--download")).await {
                Ok(Some(r)) => println!("newer: {} staged: {:?}", r.version, u.staged().map(|s| s.1)),
                Ok(None) => println!("up to date"),
                Err(e) => println!("FAILED: {e}"),
            }
        }
        "resolve" => {
            if rest.is_empty() {
                usage()
            }
            let chain = build_chain(guest).await;
            for id in rest {
                println!("\n== {id}");
                let t = Instant::now();
                match chain.resolve(id).await {
                    Ok((s, attempts)) => {
                        for a in &attempts {
                            println!("  {a}");
                        }
                        println!(
                            "  => {} via {}{} in {} ms, expires in {} min",
                            s.format.describe(),
                            s.unit(),
                            if s.degraded { "  [DEGRADED: below entitlement]" } else { "" },
                            t.elapsed().as_millis(),
                            s.expires_at
                                .and_then(|e| e.duration_since(std::time::SystemTime::now()).ok())
                                .map(|d| d.as_secs() / 60)
                                .unwrap_or(0)
                        );
                    }
                    Err(e) => println!("  {e}\n  => FAILED in {} ms (unplayable video: {})", t.elapsed().as_millis(), e.video_unplayable()),
                }
            }
            println!("\nhealth:");
            for (k, st, s) in chain.health_report() {
                println!("  {k:<26} {st:<20} ok={} below={} fail={} consecutive={}", s.successes, s.degraded, s.failures, s.consecutive_failures);
            }
        }
        "retest" => {
            let Some(id) = rest.first() else { usage() };
            let chain = build_chain(guest).await;
            let r = chain.retest(id).await;
            if r.is_empty() {
                println!("no units due for retest");
            }
            for a in r {
                println!("  {a}");
            }
        }
        "health" => {
            let chain = build_chain(guest).await;
            for (k, st, s) in chain.health_report() {
                println!("  {k:<26} {st:<20} {s:?}");
            }
        }
        "cutoff" => {
            // Diagnostic: how does the media server's no-PO-token cut-off behave?
            use ytmusic::stream::StreamResolver;
            let Some(id) = rest.first() else { usage() };
            let client = rest.get(1).map(|s| s.as_str()).unwrap_or("YTMUSIC");
            let r = ytmusic::stream::innertube::InnertubeResolver::new("diag", None, &[client]);
            let s = match r.resolve(id, client).await {
                Ok(s) => s,
                Err(e) => {
                    println!("resolve failed: {e}");
                    return;
                }
            };
            let len = s.format.content_length.unwrap_or(0);
            println!("guest {client} itag {} len {len}", s.format.itag);
            let http = reqwest::Client::new();
            let get = |a: u64, b: u64| {
                let http = http.clone();
                let url = s.url.clone();
                async move { http.get(&url).header("Range", format!("bytes={a}-{b}")).send().await.map(|r| r.status().as_u16()).unwrap_or(0) }
            };
            const M: u64 = 1 << 20;
            println!("A fresh: bytes 1MiB+1..+4K        -> {}", get(M + 1, M + 4096).await);
            println!("B fresh: bytes 3MiB..+4K           -> {}", get(3 * M, 3 * M + 4095).await);
            println!("C fresh: bytes 0..2MiB (one req)   -> {}", get(0, 2 * M - 1).await);
            let mut pos = 0;
            while pos < len {
                let st = get(pos, (pos + M - 1).min(len - 1)).await;
                if st != 206 && st != 200 {
                    println!("D sequential 1 MiB chunks: HTTP {st} at byte {pos}");
                    break;
                }
                pos += M;
            }
            if pos >= len {
                println!("D sequential 1 MiB chunks: all OK");
            }
            println!("E after D: bytes 1MiB+1..+4K       -> {}", get(M + 1, M + 4096).await);
        }
        "play" => {
            if rest.is_empty() && !args.iter().any(|a| a == "--session") {
                usage()
            }
            play(rest.iter().map(|s| s.to_string()).collect(), guest, &args).await;
        }
        "search" | "suggest" | "radio" => {
            let Some(q) = (!rest.is_empty()).then(|| rest.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ")) else { usage() };
            let jar = if guest { CookieJar::empty_default() } else { CookieJar::load_default().ok().flatten().unwrap_or_else(CookieJar::empty_default) };
            let api = ytmusic::api::Api::new(Arc::new(jar));
            let t = Instant::now();
            let r = match cmd.as_str() {
                "search" => api.search_songs(&q).await.map(|v| v.into_iter().map(|s| format!("{}  {} — {}{}  [{}]", s.video_id, s.title, s.artist, s.album.map(|a| format!(" ({a})")).unwrap_or_default(), s.duration)).collect::<Vec<_>>()),
                "suggest" => api.suggestions(&q).await,
                _ => api.radio(&q).await.map(|v| v.into_iter().map(|s| format!("{}  {} — {}  [{}]", s.video_id, s.title, s.artist, s.duration)).collect()),
            };
            match r {
                Ok(lines) => {
                    for l in lines.iter().take(15) {
                        println!("  {l}");
                    }
                    println!("{} results in {} ms (signed in: {})", lines.len(), t.elapsed().as_millis(), api.signed_in());
                }
                Err(e) => println!("FAILED: {e}"),
            }
        }
        "api" => {
            // ytm-dev api searchall <q> | album <id> | artist <id> | playlist <id> | liked | libpl | libal | libar | history | name
            let what = rest.first().map(|s| s.as_str()).unwrap_or_else(|| usage());
            let arg = rest.iter().skip(1).map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
            let jar = Arc::new(if guest { CookieJar::empty_default() } else { CookieJar::load_default().ok().flatten().unwrap_or_else(CookieJar::empty_default) });
            let api = ytmusic::api::Api::new(jar.clone());
            let t = Instant::now();
            let songs = |v: &[ytmusic::api::Song]| {
                for s in v.iter().take(8) {
                    println!("  {}  {} — {} | album {:?} ({:?}) artist_id {:?} [{}] like {:?} thumb {}", s.video_id, s.title, s.artist, s.album, s.album_id, s.artist_id, s.duration, s.like, s.thumb.is_some());
                }
                println!("  ({} songs)", v.len());
            };
            match what {
                "searchall" => match api.search_all(&arg).await {
                    Ok(r) => {
                        songs(&r.songs);
                        println!("albums: {:?}", r.albums.iter().take(4).map(|a| (&a.id, &a.title, &a.subtitle)).collect::<Vec<_>>());
                        println!("artists: {:?}", r.artists.iter().take(4).map(|a| (&a.id, &a.name, &a.subtitle)).collect::<Vec<_>>());
                        println!("playlists: {:?}", r.playlists.iter().take(4).map(|a| (&a.id, &a.title, &a.subtitle)).collect::<Vec<_>>());
                    }
                    Err(e) => println!("FAILED: {e}"),
                },
                "album" => match api.album(&arg).await {
                    Ok(a) => {
                        println!("{} — {} ({:?}) | {} | playlist {:?} in_library {} thumb {}", a.title, a.artist, a.artist_id, a.info, a.playlist_id, a.in_library, a.thumb.is_some());
                        songs(&a.tracks);
                    }
                    Err(e) => println!("FAILED: {e}"),
                },
                "artist" => match api.artist(&arg).await {
                    Ok(a) => {
                        println!("{} | {} | subscribed {} | songs playlist {:?}", a.name, a.info, a.subscribed, a.songs_playlist);
                        songs(&a.songs);
                        println!("albums {} singles {} related {}", a.albums.len(), a.singles.len(), a.related.len());
                    }
                    Err(e) => println!("FAILED: {e}"),
                },
                "playlist" | "liked" => match if what == "liked" { api.liked_songs(None).await } else { api.playlist(&arg, None).await } {
                    Ok(p) => {
                        println!("{} by {} | {} | owned {}", p.title, p.author, p.info, p.owned);
                        songs(&p.tracks);
                    }
                    Err(e) => println!("FAILED: {e}"),
                },
                "libpl" => match api.library_playlists().await {
                    Ok(v) => v.iter().for_each(|p| println!("  {} | {} | thumb {:?}", p.id, p.title, p.thumb.as_deref().map(|t| t.to_string()))),
                    Err(e) => println!("FAILED: {e}"),
                },
                "podcasts" => match api.library_podcasts().await {
                    Ok(v) => println!("  {} entries, {} shows", v.len(), v.iter().filter(|p| p.id.starts_with("MPSP")).count()),
                    Err(e) => println!("FAILED: {e}"),
                },
                "searchpod" => {
                    println!("{:?}", api.search_podcasts(&arg).await.map(|v| v.into_iter().take(3).collect::<Vec<_>>()));
                    println!("{:?}", api.search_episodes(&arg).await.map(|v| v.into_iter().take(3).collect::<Vec<_>>()));
                }
                "libal" => match api.library_albums().await {
                    Ok(v) => println!("  {} albums, first: {:?}", v.len(), v.first().map(|a| (&a.title, &a.subtitle))),
                    Err(e) => println!("FAILED: {e}"),
                },
                "libar" => match api.library_artists().await {
                    Ok(v) => println!("  {} artists, first: {:?}", v.len(), v.first().map(|a| (&a.name, &a.subtitle))),
                    Err(e) => println!("FAILED: {e}"),
                },
                "history" => match api.history().await {
                    Ok(v) => v.iter().for_each(|g| println!("  {}: {} songs", g.period, g.songs.len())),
                    Err(e) => println!("FAILED: {e}"),
                },
                // Saves a raw browse response ("rawbrowse <browse id> <file>"); may hold account data.
                "rawbrowse" => match api.raw_browse(&rest[1]).await {
                    Ok(v) => std::fs::write(&rest[2], v.to_string()).unwrap(),
                    Err(e) => println!("FAILED: {e}"),
                },
                // Same for the up-next list: "rawnext <playlist id> <file> [params]".
                "rawnext" => match api.raw_next(&rest[1], rest.get(3).map(|s| s.as_str())).await {
                    Ok(v) => std::fs::write(&rest[2], v.to_string()).unwrap(),
                    Err(e) => println!("FAILED: {e}"),
                },
                "rawalbums" => {
                    // Shape check only: renderer keys, no values.
                    match api.raw_library_albums_json().await {
                        Ok(j) => {
                            let v: serde_json::Value = serde_json::from_str(&j).unwrap();
                            fn keys(v: &serde_json::Value, depth: usize, out: &mut Vec<String>) {
                                if depth > 9 { return; }
                                match v {
                                    serde_json::Value::Object(m) => for (k, c) in m { if k.ends_with("Renderer") || k == "contents" || k == "tabs" { out.push(format!("{}{k}", "  ".repeat(depth))); } keys(c, depth + 1, out) },
                                    serde_json::Value::Array(a) => for c in a.iter().take(2) { keys(c, depth, out) },
                                    _ => {}
                                }
                            }
                            let mut out = vec![];
                            keys(&v, 0, &mut out);
                            out.iter().take(60).for_each(|l| println!("{l}"));
                        }
                        Err(e) => println!("FAILED: {e}"),
                    }
                }
                "writetest" => {
                    // Net-zero write test: temporary private playlist (deleted at the end) and a
                    // like that is undone.
                    let a = "jNY_wLukVW0".to_string(); // Airbag
                    let b = "YTH8cxXBGBo".to_string(); // Paranoid Android
                    let step = |name: &str, r: Result<(), ytmusic::api::ApiError>| println!("{name}: {}", r.map(|_| "OK".to_string()).unwrap_or_else(|e| format!("FAILED {e}")));
                    let id = match api.create_playlist("ytmusic test (temporary)", std::slice::from_ref(&a)).await {
                        Ok(id) => { println!("create: OK ({} chars id)", id.len()); id }
                        Err(e) => { println!("create: FAILED {e}"); return; }
                    };
                    step("add", api.add_to_playlist(&id, std::slice::from_ref(&b)).await);
                    match api.playlist(&id, None).await {
                        Ok(p) => println!("read back: {} songs, owned {}, title {:?}", p.tracks.len(), p.owned, p.title),
                        Err(e) => println!("read back: FAILED {e}"),
                    }
                    step("remove", api.remove_from_playlist(&id, &a).await.map(|n| println!("  removed {n}")));
                    step("rename", api.rename_playlist(&id, "ytmusic test (renamed)").await);
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    if let Ok(l) = api.library_playlists().await {
                        println!("library list has renamed title: {}", l.iter().any(|p| p.title == "ytmusic test (renamed)"));
                    }
                    match api.playlist(&id, None).await {
                        Ok(p) => println!("read back: {} songs, title {:?}", p.tracks.len(), p.title),
                        Err(e) => println!("read back: FAILED {e}"),
                    }
                    step("delete", api.delete_playlist(&id).await);
                    let liked_before = api.liked_songs(None).await.map(|p| p.tracks.iter().any(|t| t.video_id == a)).unwrap_or(false);
                    if liked_before {
                        println!("like test skipped (already liked)");
                    } else {
                        step("like", api.rate_song(&a, ytmusic::api::Like::Liked).await);
                        let now = api.liked_songs(None).await.map(|p| p.tracks.iter().any(|t| t.video_id == a)).unwrap_or(false);
                        println!("in Liked music after like: {now}");
                        step("unlike", api.rate_song(&a, ytmusic::api::Like::Neutral).await);
                        let after = api.liked_songs(None).await.map(|p| p.tracks.iter().any(|t| t.video_id == a)).unwrap_or(true);
                        println!("in Liked music after unlike: {after}");
                    }
                }
                "name" => println!("account name found: {}", ytmusic::auth::account::account_name(&reqwest::Client::new(), &jar).await.is_some()),
                _ => usage(),
            }
            println!("{} ms", t.elapsed().as_millis());
        }
        "signin-test" => {
            // The app's sign-in path without the UI: open the visible window on the dedicated
            // profile, press "Done" after N seconds (closes it gracefully), wait for the
            // profile, capture, and check the account. Saves nothing.
            use std::sync::atomic::AtomicBool;
            let secs: u64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(8);
            let b = ytmusic::auth::browser::default_browser().ok().or_else(ytmusic::auth::browser::edge).unwrap_or_else(|| usage());
            println!("browser: {} ({:?})", b.name, b.family);
            let t = Instant::now();
            let res = tokio::task::spawn_blocking(move || {
                let mut w = ytmusic::auth::signin::SignInWindow::open(&b).map_err(|e| e.to_string())?;
                let close = Arc::new(AtomicBool::new(false));
                let c2 = close.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                    c2.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                let closed = w.wait_closed(&close, &AtomicBool::new(false));
                println!("window closed: {closed} after {:.1} s", t.elapsed().as_secs_f64());
                ytmusic::auth::signin::capture(&b, &[], false).map_err(|e| e.to_string())
            })
            .await
            .unwrap();
            match res {
                Ok(c) => {
                    let tmp = CookieJar::from_cookies(CookieJar::default_path(), c);
                    println!("captured {} cookies; account: {:?}", tmp.len(), check_account(&reqwest::Client::new(), &tmp).await.ok());
                }
                Err(e) => println!("FAILED: {e}"),
            }
        }
        "img" => {
            let url = rest.first().map(|s| s.to_string()).unwrap_or_else(|| usage());
            let sized = ytmusic::cache::images::sized_url(&url, rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(72));
            println!("sized: {sized}");
            let r = reqwest::get(&sized).await.unwrap();
            println!("HTTP {} {:?}", r.status(), r.headers().get("content-type"));
            let b = r.bytes().await.unwrap();
            println!("{} bytes, magic {:02x?}", b.len(), &b[..b.len().min(4)]);
            match ytmusic::cache::images::decode_square(&b, 210) {
                Some(i) => println!("decoded {:?}", i.resolution()),
                None => println!("decode FAILED"),
            }
        }
        "capture" => {
            // Headless cookie refresh with the remembered sign-in browser (what the app does).
            let jar = Arc::new(CookieJar::load_default().ok().flatten().unwrap_or_else(|| usage()));
            let Some(b) = ytmusic::auth::browser::remembered() else {
                println!("no remembered sign-in browser/profile");
                return;
            };
            let t = Instant::now();
            let old = jar.snapshot();
            match tokio::task::spawn_blocking(move || ytmusic::auth::signin::capture(&b, &old, true)).await.unwrap() {
                Ok(c) => {
                    let changed = jar.merge(&c);
                    println!("captured {} cookies in {} ms; {} new/rotated", c.len(), t.elapsed().as_millis(), changed.len());
                    if !changed.is_empty() && args.iter().any(|a| a == "--save") {
                        jar.save().unwrap();
                        println!("saved");
                    }
                }
                Err(e) => println!("FAILED: {e}"),
            }
        }
        "tools" => {
            let tools = Tools::default_location();
            let force = args.iter().any(|a| a == "--update");
            for t in [Tool::YtDlp, Tool::Deno] {
                let start = Instant::now();
                match tools.ensure(t, force).await {
                    Ok(p) => println!("{t:?}: {} ({:?}) ready in {} ms", p.display(), tools.installed_version(t), start.elapsed().as_millis()),
                    Err(e) => println!("{t:?}: ERROR {e}"),
                }
            }
        }
        _ => usage(),
    }
}

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

/// Returns false to quit.
fn exec(player: &ytmusic::player::Player, line: &str) -> bool {
    use ytmusic::player::{Command, QueueItem};
    let line = line.trim();
    let (cmd, arg) = line.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((line, ""));
    let num = || arg.parse::<f64>().ok();
    println!("> {line}");
    match cmd {
        "p" => player.send(Command::PlayPause),
        "n" => player.send(Command::Next),
        "b" => player.send(Command::Prev),
        "s" => match num() {
            Some(t) => player.send(Command::Seek(t)),
            None => println!("  s <seconds>"),
        },
        "v" => match num() {
            Some(v) => player.send(Command::SetVolume((v / 100.0) as f32)),
            None => println!("  v <0-100>"),
        },
        "a" if !arg.is_empty() => player.send(Command::Append(vec![QueueItem::new(arg)])),
        "x" => match num() {
            Some(i) => player.send(Command::Remove(i as usize)),
            None => println!("  x <index>"),
        },
        "j" => match num() {
            Some(i) => player.send(Command::Jump(i as usize)),
            None => println!("  j <index>"),
        },
        "z" => player.send(Command::SetShuffle(!player.snapshot().shuffle)),
        "r" => player.send(Command::SetRepeat(player.snapshot().repeat.cycle())),
        "l" => {
            let s = player.snapshot();
            for (i, it) in s.queue.iter().enumerate() {
                println!("  {}{i}: {}", if Some(i) == s.current { "*" } else { " " }, it.title);
            }
        }
        "q" => return false,
        "" => {}
        _ => println!("  unknown command"),
    }
    true
}

async fn play(ids: Vec<String>, guest: bool, args: &[String]) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use ytmusic::player::{AudioStore, ChainRefresher, Command, Player, PlayerConfig, QueueItem, Status};

    let chain = Arc::new(build_chain(guest).await);
    let rt = tokio::runtime::Handle::current();
    let store = AudioStore::new(
        arg_value(args, "--cache-dir").map(std::path::PathBuf::from).unwrap_or_else(AudioStore::default_dir),
        rt.clone(),
        Arc::new(ChainRefresher(chain.clone())),
        ytmusic::player::store::DEFAULT_CAP_BYTES,
    );
    let changed = Arc::new(AtomicBool::new(true));
    let c2 = changed.clone();
    let use_session = args.iter().any(|a| a == "--session");
    let player = Player::start(PlayerConfig {
        rt,
        chain,
        store,
        session_path: use_session.then(ytmusic::player::default_session_path),
        on_change: Arc::new(move || c2.store(true, Ordering::Relaxed)),
    });
    if ids.is_empty() {
        // Resume the remembered session.
        player.send(Command::Play);
    } else {
        player.send(Command::SetQueue { items: ids.iter().map(QueueItem::new).collect(), start: 0 });
    }

    let mut script: Vec<(f64, String)> = arg_value(args, "--script")
        .unwrap_or("")
        .split(';')
        .filter_map(|p| {
            let (t, c) = p.split_once(':')?;
            Some((t.trim().parse().ok()?, c.trim().to_string()))
        })
        .collect();
    script.sort_by(|a, b| a.0.total_cmp(&b.0));
    let exit_at_end = args.iter().any(|a| a == "--exit-at-end");

    let (ltx, mut lrx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if ltx.send(line).is_err() {
                break;
            }
        }
    });

    let start = Instant::now();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    let mut last_pos_print = Instant::now();
    let mut last_notice = 0;
    let mut seen_playing = false;
    let mut stdin_open = true;
    'outer: loop {
        tokio::select! {
            _ = tick.tick() => {}
            line = lrx.recv(), if stdin_open => {
                match line {
                    Some(l) => if !exec(&player, &l) { break 'outer; },
                    None => stdin_open = false,
                }
            }
        }
        while script.first().is_some_and(|(t, _)| start.elapsed().as_secs_f64() >= *t) {
            let (_, c) = script.remove(0);
            if !exec(&player, &c) {
                break 'outer;
            }
        }
        let t = start.elapsed().as_secs_f64();
        if changed.swap(false, Ordering::Relaxed) {
            let s = player.snapshot();
            let title = s.current.and_then(|i| s.queue.get(i)).map(|i| i.title.clone()).unwrap_or_default();
            let now = s
                .now
                .as_ref()
                .map(|n| {
                    format!(
                        "{} via {}{}",
                        n.format.describe(),
                        n.unit,
                        if n.degraded { " [DEGRADED]" } else { "" }
                    )
                })
                .unwrap_or_default();
            println!(
                "[{t:6.1}s] {:?} #{:?} {title}  {now}  dur {:.1}s  vol {:.0}%  shuffle {} repeat {:?}",
                s.status,
                s.current,
                s.duration.unwrap_or(0.0),
                s.volume * 100.0,
                s.shuffle,
                s.repeat
            );
            if s.notice_seq != last_notice {
                last_notice = s.notice_seq;
                if let Some(n) = &s.notice {
                    println!("[{t:6.1}s] NOTICE: {n}");
                }
            }
            if s.status == Status::Playing {
                seen_playing = true;
            }
            if exit_at_end && seen_playing && s.status == Status::Stopped {
                break;
            }
        }
        if last_pos_print.elapsed().as_secs() >= 5 {
            last_pos_print = Instant::now();
            let s = player.snapshot();
            if matches!(s.status, Status::Playing | Status::Paused) {
                println!("[{t:6.1}s]   position {:.1}s  underruns {}", player.position(), player.underruns());
            }
        }
    }
    println!("final position {:.1}s, underruns {}", player.position(), player.underruns());
    drop(player);
}
