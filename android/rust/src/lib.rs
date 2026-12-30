//! JNI bridge between the Android app (Kotlin, `app.ytmusic.Core` / `app.ytmusic.Bridge`) and
//! the ytmusic Rust core (API, resolver chain, player).
//!
//! Everything crosses as JSON strings (plus raw bytes for the Keystore cipher), so the JNI
//! surface stays small:
//!
//! Kotlin → Rust (static natives on `app.ytmusic.Core`):
//! - `init(configDir, localDir, bridge)`: start once per process.
//! - `call(id, method, argsJson)`: async API call; answers arrive via `Bridge.onResult`.
//! - `player(cmdJson)`, `snapshot(): String`, `position(): Double`.
//! - `signIn(cookiesJson): Boolean`, `signOut()`.
//!
//! Rust → Kotlin (instance methods on the `Bridge` object given to `init`):
//! - `onResult(id, json)`: `{"cached":…}` / `{"partial":…}` (0..n times) then `{"ok":…}` or `{"err":"…"}`.
//! - `onPlayer()`: the player snapshot changed.
//! - `encrypt(bytes)`, `decrypt(bytes)`: cookie jar at rest, with an Android Keystore key.
//! - `refreshCookies(): String?`: reload music.youtube.com in an invisible WebView, return its cookies.
//!
//! Cookie values never appear in logs.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::refs::Global;
use jni::sys::jdouble;
use jni::{Env, EnvUnowned, JValue, JavaVM, jni_mangle, jni_sig, jni_str};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tracing::{info, warn};
use ytmusic::api::{Api, AuthRefresh, Like, Song};
use ytmusic::auth::{Cookie, CookieJar, check_account};
use ytmusic::player::{AudioStore, ChainRefresher, Command, Player, PlayerConfig, Repeat, Status};
use ytmusic::stream::ResolverChain;
use ytmusic::tools::Tools;

static BRIDGE: OnceLock<Global<JObject<'static>>> = OnceLock::new();
static RT: OnceLock<Handle> = OnceLock::new();
static CORE: RwLock<Option<Arc<Core>>> = RwLock::new(None);

struct Core {
    api: Arc<Api>,
    jar: Arc<CookieJar>,
    player: Player,
}

fn core() -> Option<Arc<Core>> {
    CORE.read().unwrap().clone()
}

// ---------------------------------------------------------------- Rust → Kotlin

/// Run `f` with the Bridge object on this thread (attached to the JVM if needed).
fn upcall<T>(f: impl FnOnce(&mut Env, &JObject) -> jni::errors::Result<T>) -> Option<T> {
    let cb = BRIDGE.get()?;
    let vm = JavaVM::singleton().ok()?;
    match vm.attach_current_thread(|env| f(env, cb)) {
        Ok(v) => Some(v),
        Err(e) => {
            warn!("JNI upcall failed: {e}");
            None
        }
    }
}

fn send_result(id: i64, v: &Value) {
    let text = v.to_string();
    upcall(|env, cb| {
        let s = env.new_string(&text)?;
        env.call_method(cb, jni_str!("onResult"), jni_sig!("(JLjava/lang/String;)V"), &[JValue::Long(id), JValue::Object(&s)])?;
        Ok(())
    });
}

fn notify_player() {
    upcall(|env, cb| {
        env.call_method(cb, jni_str!("onPlayer"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

fn bytes_upcall(method: &'static str, data: &[u8]) -> std::io::Result<Vec<u8>> {
    upcall(|env, cb| {
        let arr = env.byte_array_from_slice(data)?;
        let name = if method == "encrypt" { jni_str!("encrypt") } else { jni_str!("decrypt") };
        let out = env.call_method(cb, name, jni_sig!("([B)[B"), &[JValue::Object(&arr)])?.l()?;
        if out.is_null() {
            return Ok(None);
        }
        let out = JByteArray::cast_local(env, out)?;
        Ok(Some(env.convert_byte_array(&out)?))
    })
    .flatten()
    .ok_or_else(|| std::io::Error::other(format!("Keystore {method} failed")))
}

struct KeystoreCipher;

impl ytmusic::auth::jar::Cipher for KeystoreCipher {
    fn encrypt(&self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        bytes_upcall("encrypt", data)
    }
    fn decrypt(&self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        bytes_upcall("decrypt", data)
    }
}

/// Blocking: Kotlin loads music.youtube.com in an invisible WebView and returns its cookies.
fn webview_cookies() -> Option<Vec<Cookie>> {
    let text = upcall(|env, cb| {
        let v = env.call_method(cb, jni_str!("refreshCookies"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        if v.is_null() {
            return Ok(None);
        }
        let s = JString::cast_local(env, v)?;
        Ok(Some(s.try_to_string(env)?))
    })??;
    serde_json::from_str(&text).ok()
}

/// Auth failure → is the jar still signed in? If not, take fresh cookies from the WebView.
struct WebViewRefresh {
    jar: Arc<CookieJar>,
    last_ok_check: Mutex<Option<Instant>>,
}

#[async_trait::async_trait]
impl AuthRefresh for WebViewRefresh {
    async fn refresh_after_failure(&self) -> bool {
        if self.last_ok_check.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(300)) {
            return false;
        }
        if let Ok(a) = check_account(&reqwest::Client::new(), &self.jar).await {
            if a.signed_in {
                *self.last_ok_check.lock().unwrap() = Some(Instant::now());
                return false;
            }
        }
        info!("cookies no longer sign in; refreshing from the WebView");
        let Ok(Some(cookies)) = tokio::task::spawn_blocking(webview_cookies).await else { return false };
        if !cookies.iter().any(|c| c.name == "SAPISID") {
            warn!("WebView refresh returned no SAPISID (signed out?)");
            return false;
        }
        self.jar.replace(cookies);
        if let Err(e) = self.jar.save() {
            warn!("saving refreshed cookies: {e}");
        }
        true
    }
}

// ---------------------------------------------------------------- core lifecycle

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct AccountCache {
    premium: bool,
}

fn account_cache_path() -> std::path::PathBuf {
    ytmusic::paths::config_dir().join("account.json")
}

fn start_core(rt: &Handle) -> Core {
    let jar = Arc::new(match CookieJar::load_default() {
        Ok(Some(j)) => j,
        Ok(None) => CookieJar::empty_default(),
        Err(e) => {
            warn!("cookie jar unreadable ({e}); running as guest");
            CookieJar::empty_default()
        }
    });
    let signed_in = jar.signed_in();
    let premium = signed_in
        && std::fs::read(account_cache_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<AccountCache>(&b).ok())
            .map(|a| a.premium)
            .unwrap_or(true);
    let chain = Arc::new(ResolverChain::standard(signed_in.then(|| jar.clone()), Arc::new(Tools::default_location()), premium));
    let api = Arc::new(Api::new(jar.clone()));
    api.set_refresher(Arc::new(WebViewRefresh { jar: jar.clone(), last_ok_check: Mutex::new(None) }));
    let store = AudioStore::new(
        AudioStore::default_dir(),
        rt.clone(),
        Arc::new(ChainRefresher(chain.clone())),
        ytmusic::player::store::DEFAULT_CAP_BYTES,
    );
    let player = Player::start(PlayerConfig {
        rt: rt.clone(),
        chain,
        store,
        session_path: Some(ytmusic::player::default_session_path()),
        on_change: Arc::new(notify_player),
    });
    info!(signed_in, "core started");
    Core { api, jar, player }
}

/// Rebuild everything (after sign-in / sign-out), like the desktop app's restart.
fn reload_core() {
    let Some(rt) = RT.get() else { return };
    let mut g = CORE.write().unwrap();
    if let Some(old) = g.take() {
        old.player.send(Command::Stop);
    }
    *g = Some(Arc::new(start_core(rt)));
}

// ---------------------------------------------------------------- API calls

fn arg<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing argument {k}"))
}

fn ids(a: &Value, k: &str) -> Vec<String> {
    a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Pages that are kept on disk and shown instantly next time (stale-while-revalidate).
fn cache_key(method: &str, a: &Value) -> Option<String> {
    match method {
        "album" | "artist" | "playlist" => Some(format!("android/{method}/{}", a.get("id")?.as_str()?)),
        "liked" | "library_playlists" | "library_podcasts" | "library_albums" | "library_artists" => Some(format!("android/{method}")),
        _ => None,
    }
}

async fn dispatch(core: &Core, id: i64, method: &str, a: &Value) -> Result<Value, String> {
    let api = &core.api;
    let e = |e: ytmusic::api::ApiError| e.0;
    let partial = move |p: ytmusic::api::PlaylistPage| {
        if let Ok(v) = serde_json::to_value(&p) {
            send_result(id, &json!({ "partial": v }));
        }
    };
    match method {
        "search_all" => to_json(api.search_all(arg(a, "q")?).await.map_err(e)?),
        "suggestions" => to_json(api.suggestions(arg(a, "q")?).await.map_err(e)?),
        "album" => to_json(api.album(arg(a, "id")?).await.map_err(e)?),
        "artist" => to_json(api.artist(arg(a, "id")?).await.map_err(e)?),
        "playlist" => to_json(api.playlist(arg(a, "id")?, Some(&partial)).await.map_err(e)?),
        "liked" => to_json(api.liked_songs(Some(&partial)).await.map_err(e)?),
        "library_playlists" => to_json(api.library_playlists().await.map_err(e)?),
        "library_podcasts" => to_json(api.library_podcasts().await.map_err(e)?),
        "library_albums" => to_json(api.library_albums().await.map_err(e)?),
        "library_artists" => to_json(api.library_artists().await.map_err(e)?),
        "handoff" => {
            let (mut item, at) = ytmusic::player::handoff(arg(a, "code")?).ok_or("Invalid resume code")?;
            let snap = core.player.snapshot();
            if let Some(q) = snap.queue.iter().chain(snap.episodes.iter().map(|e| &e.0)).find(|q| q.video_id == item.video_id) {
                item = q.clone();
            }
            core.player.send(Command::Resume(item, at));
            Ok(json!(true))
        }
        "lyrics" => to_json(tokio::time::timeout(std::time::Duration::from_secs(15),
            api.lyrics(arg(a, "video_id")?)).await.map_err(|_| "Lyrics timed out")?.map_err(e)?),
        "history" => to_json(api.history().await.map_err(e)?),
        "radio" => to_json(api.radio(arg(a, "video_id")?).await.map_err(e)?),
        "rate_song" => {
            let like: Like = serde_json::from_value(a.get("like").cloned().unwrap_or(Value::Null)).map_err(|e| e.to_string())?;
            api.rate_song(arg(a, "video_id")?, like).await.map_err(e)?;
            Ok(Value::Null)
        }
        "rate_playlist" => {
            let like: Like = serde_json::from_value(a.get("like").cloned().unwrap_or(Value::Null)).map_err(|e| e.to_string())?;
            api.rate_playlist(arg(a, "id")?, like).await.map_err(e)?;
            Ok(Value::Null)
        }
        "subscribe_artist" => {
            api.subscribe_artist(arg(a, "id")?, a.get("on").and_then(Value::as_bool).unwrap_or(true)).await.map_err(e)?;
            Ok(Value::Null)
        }
        "create_playlist" => to_json(api.create_playlist(arg(a, "title")?, &ids(a, "video_ids")).await.map_err(e)?),
        "rename_playlist" => {
            api.rename_playlist(arg(a, "id")?, arg(a, "title")?).await.map_err(e)?;
            Ok(Value::Null)
        }
        "delete_playlist" => {
            api.delete_playlist(arg(a, "id")?).await.map_err(e)?;
            Ok(Value::Null)
        }
        "add_to_playlist" => {
            api.add_to_playlist(arg(a, "id")?, &ids(a, "video_ids")).await.map_err(e)?;
            Ok(Value::Null)
        }
        "remove_from_playlist" => to_json(api.remove_from_playlist(arg(a, "id")?, arg(a, "video_id")?).await.map_err(e)?),
        "account" => {
            if !core.jar.signed_in() {
                return Ok(json!({ "signed_in": false, "premium": false, "name": null }));
            }
            let http = reqwest::Client::new();
            let info = check_account(&http, &core.jar).await.map_err(|e| e.to_string())?;
            let _ = std::fs::write(account_cache_path(), serde_json::to_vec(&AccountCache { premium: info.premium }).unwrap());
            // The account name is only shown in the UI; never logged or saved.
            let name = if info.signed_in { ytmusic::auth::account::account_name(&http, &core.jar).await } else { None };
            Ok(json!({ "signed_in": info.signed_in, "premium": info.premium, "name": name }))
        }
        _ => Err(format!("unknown method {method}")),
    }
}

// ---------------------------------------------------------------- player

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum PlayerCmd {
    Sleep { minutes: u64 },
    SetQueue { items: Vec<Song>, start: usize },
    Append { items: Vec<Song> },
    PlayNext { items: Vec<Song> },
    Remove { index: usize },
    Move { from: usize, to: usize },
    Jump { index: usize },
    PlayPause,
    Play,
    Pause,
    Next,
    Prev,
    Seek { secs: f64 },
    SetVolume { volume: f32 },
    SetShuffle { on: bool },
    SetRepeat { repeat: Repeat },
    Stop,
}

fn items(v: Vec<Song>) -> Vec<ytmusic::player::QueueItem> {
    v.iter().map(Song::to_queue_item).collect()
}

impl From<PlayerCmd> for Command {
    fn from(c: PlayerCmd) -> Self {
        match c {
            PlayerCmd::Sleep { minutes } => Command::Sleep((minutes > 0).then(|| std::time::Duration::from_secs(minutes.min(180) * 60))),
            PlayerCmd::SetQueue { items: i, start } => Command::SetQueue { items: items(i), start },
            PlayerCmd::Append { items: i } => Command::Append(items(i)),
            PlayerCmd::PlayNext { items: i } => Command::PlayNext(items(i)),
            PlayerCmd::Remove { index } => Command::Remove(index),
            PlayerCmd::Move { from, to } => Command::Move { from, to },
            PlayerCmd::Jump { index } => Command::Jump(index),
            PlayerCmd::PlayPause => Command::PlayPause,
            PlayerCmd::Play => Command::Play,
            PlayerCmd::Pause => Command::Pause,
            PlayerCmd::Next => Command::Next,
            PlayerCmd::Prev => Command::Prev,
            PlayerCmd::Seek { secs } => Command::Seek(secs),
            PlayerCmd::SetVolume { volume } => Command::SetVolume(volume),
            PlayerCmd::SetShuffle { on } => Command::SetShuffle(on),
            PlayerCmd::SetRepeat { repeat } => Command::SetRepeat(repeat),
            PlayerCmd::Stop => Command::Stop,
        }
    }
}

fn snapshot_json(core: &Core) -> Value {
    let s = core.player.snapshot();
    let status = match s.status {
        Status::Stopped => "stopped",
        Status::Loading => "loading",
        Status::Playing => "playing",
        Status::Paused => "paused",
    };
    let now = s.now.as_ref().map(|n| {
        json!({
            "codec": n.format.codec.to_string(),
            "kbps": n.format.bitrate_bps / 1000,
            "sample_rate": n.format.sample_rate,
            "itag": n.format.itag,
            "unit": n.unit,
            "degraded": n.degraded,
            "from_cache": n.from_cache,
        })
    });
    json!({
        "status": status,
        "queue": s.queue,
        "current": s.current,
        "shuffle": s.shuffle,
        "repeat": s.repeat,
        "volume": s.volume,
        "duration": s.duration,
        "position": core.player.position(),
        "now": now,
        "notice": s.notice,
        "notice_seq": s.notice_seq,
        "sleep": s.sleep_until.is_some(),
        "underruns": core.player.underruns(),
        "output_rate": s.output_rate,
        "episodes": s.episodes.iter().take(12).collect::<Vec<_>>(),
        "signed_in": core.jar.signed_in(),
    })
}

// ---------------------------------------------------------------- natives

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn init<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    config_dir: JString<'caller>,
    local_dir: JString<'caller>,
    bridge: JObject<'caller>,
    context: JObject<'caller>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            if RT.get().is_some() {
                return Ok(()); // already running in this process
            }
            let config = config_dir.try_to_string(env)?;
            let local = local_dir.try_to_string(env)?;
            ytmusic::paths::set_roots(config.into(), local.into());
            ytmusic::logging::init_logging();
            let _ = BRIDGE.set(env.new_global_ref(&bridge)?);
            // cpal's AAudio backend asks Android's AudioManager about output devices through
            // ndk-context, which a plain (non-NativeActivity) app must fill in itself. The global
            // ref to the Application context is kept for the life of the process on purpose.
            let vm = env.get_java_vm()?.get_raw();
            let ctx = env.new_global_ref(&context)?.into_raw();
            unsafe { ndk_context::initialize_android_context(vm.cast(), ctx.cast()) };
            ytmusic::auth::jar::set_cipher(Box::new(KeystoreCipher));

            // Network runtime: one thread, current-thread scheduler (as on the desktop).
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            let handle = rt.handle().clone();
            std::thread::Builder::new()
                .name("net".into())
                .spawn(move || rt.block_on(std::future::pending::<()>()))
                .expect("net thread");
            let _ = RT.set(handle.clone());
            // Starting the core decrypts the jar (an upcall into Kotlin): do it off this thread
            // so init returns at once.
            std::thread::spawn(|| {
                let Some(rt) = RT.get() else { return };
                *CORE.write().unwrap() = Some(Arc::new(start_core(rt)));
                notify_player();
            });
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn call<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    id: i64,
    method: JString<'caller>,
    args: JString<'caller>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let method = method.try_to_string(env)?;
            let args: Value = serde_json::from_str(&args.try_to_string(env)?).unwrap_or(Value::Null);
            let Some(rt) = RT.get() else { return Ok(()) };
            rt.spawn(async move {
                let Some(core) = core() else {
                    send_result(id, &json!({ "err": "still starting" }));
                    return;
                };
                let key = cache_key(&method, &args);
                if let Some(k) = &key {
                    if let Some(v) = ytmusic::cache::pages::read::<Value>(k) {
                        send_result(id, &json!({ "cached": v }));
                    }
                }
                let t = Instant::now();
                match dispatch(&core, id, &method, &args).await {
                    Ok(v) => {
                        if let Some(k) = &key {
                            if let Ok(b) = serde_json::to_vec(&v) {
                                ytmusic::cache::pages::write_raw(k, &b);
                            }
                        }
                        info!(method, ms = t.elapsed().as_millis() as u64, "call ok");
                        send_result(id, &json!({ "ok": v }));
                    }
                    Err(e) => {
                        warn!(method, "call failed: {e}");
                        send_result(id, &json!({ "err": e }));
                    }
                }
            });
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn player<'caller>(mut unowned_env: EnvUnowned<'caller>, _class: JClass<'caller>, cmd: JString<'caller>) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let text = cmd.try_to_string(env)?;
            match serde_json::from_str::<PlayerCmd>(&text) {
                Ok(c) => {
                    if let Some(core) = core() {
                        core.player.send(c.into());
                    }
                }
                Err(e) => warn!("bad player command: {e}"),
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn snapshot<'caller>(mut unowned_env: EnvUnowned<'caller>, _class: JClass<'caller>) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JString<'caller>> {
            let v = match core() {
                Some(c) => snapshot_json(&c),
                None => json!({ "status": "starting" }),
            };
            env.new_string(v.to_string())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn position<'caller>(_unowned_env: EnvUnowned<'caller>, _class: JClass<'caller>) -> jdouble {
    core().map(|c| c.player.position()).unwrap_or(0.0)
}

/// Cookies captured by the sign-in WebView (JSON list of `Cookie`). Saves them and restarts
/// the core so the resolvers use the account. False if they don't look signed in.
#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn signIn<'caller>(mut unowned_env: EnvUnowned<'caller>, _class: JClass<'caller>, cookies: JString<'caller>) -> bool {
    unowned_env
        .with_env(|env| -> jni::errors::Result<bool> {
            let text = cookies.try_to_string(env)?;
            let Ok(list) = serde_json::from_str::<Vec<Cookie>>(&text) else { return Ok(false) };
            if !list.iter().any(|c| c.name == "SAPISID") {
                return Ok(false);
            }
            let jar = CookieJar::from_cookies(CookieJar::default_path(), list);
            if let Err(e) = jar.save() {
                warn!("saving sign-in cookies: {e}");
                return Ok(false);
            }
            std::thread::spawn(|| {
                reload_core();
                notify_player();
            });
            Ok(true)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[jni_mangle("app.ytmusic.Core")]
pub extern "system" fn signOut<'caller>(_unowned_env: EnvUnowned<'caller>, _class: JClass<'caller>) {
    if let Some(c) = core() {
        let _ = c.jar.clear_and_delete();
    }
    let _ = std::fs::remove_file(account_cache_path());
    ytmusic::cache::pages::clear();
    std::thread::spawn(|| {
        reload_core();
        notify_player();
    });
}
