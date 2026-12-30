//! Install / update / locate yt-dlp.exe and deno.exe.

use super::checksum::{parse_powershell_hash, parse_sha256sums, sha256_file};
use super::github;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
/// Playback may be waiting for the tool: an update can wait for another day, a first install can't.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(120);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
const UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tool {
    YtDlp,
    Deno,
}

impl Tool {
    fn key(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Deno => "deno",
        }
    }
    fn repo(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp/yt-dlp",
            Tool::Deno => "denoland/deno",
        }
    }
    fn exe_name(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp.exe",
            Tool::Deno => "deno.exe",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("network: {0}")]
    Network(String),
    #[error("I/O: {0}")]
    Io(String),
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    Checksum { file: String, expected: String, actual: String },
    #[error("checksum not published for {0}")]
    NoChecksum(String),
    #[error("unsupported platform for {0}")]
    Unsupported(&'static str),
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct ToolState {
    version: String,
    sha256: String,
    checked_unix: u64,
}

pub struct Tools {
    http: reqwest::Client,
    dir: PathBuf,
    // One install/update at a time.
    lock: tokio::sync::Mutex<()>,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Tools {
    pub fn new(dir: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .user_agent("ytmusic-tools")
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        Self { http, dir, lock: tokio::sync::Mutex::new(()) }
    }

    pub fn default_location() -> Self {
        Self::new(crate::paths::tools_dir())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// yt-dlp's cache (player JS, signatures) — kept inside our tools dir.
    pub fn ytdlp_cache_dir(&self) -> PathBuf {
        self.dir.join("yt-dlp-cache")
    }

    pub fn exe_path(&self, tool: Tool) -> PathBuf {
        self.dir.join(tool.exe_name())
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("tools-state.json")
    }

    fn load_state(&self) -> BTreeMap<String, ToolState> {
        std::fs::read(self.state_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save_state(&self, s: &BTreeMap<String, ToolState>) {
        if let Err(e) = std::fs::write(self.state_path(), serde_json::to_vec_pretty(s).unwrap()) {
            warn!("could not save tools state: {e}");
        }
    }

    pub fn installed_version(&self, tool: Tool) -> Option<String> {
        self.exe_path(tool).exists().then(|| self.load_state().get(tool.key()).map(|s| s.version.clone())).flatten()
    }

    /// Path to a ready-to-run tool. Installs it if missing; checks for an update if the last
    /// check is older than a day or `force_update_check` is set (e.g. after a failure).
    pub async fn ensure(&self, tool: Tool, force_update_check: bool) -> Result<PathBuf, ToolError> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(ToolError::Unsupported(tool.key()));
        }
        let _g = self.lock.lock().await;
        std::fs::create_dir_all(&self.dir).map_err(|e| ToolError::Io(e.to_string()))?;
        let exe = self.exe_path(tool);
        let mut state = self.load_state();
        let cur = state.get(tool.key()).cloned();
        let installed = exe.exists() && cur.is_some();
        let due = force_update_check || cur.as_ref().is_none_or(|s| now_unix().saturating_sub(s.checked_unix) > UPDATE_INTERVAL.as_secs());
        if installed && !due {
            return Ok(exe);
        }
        let latest = tokio::time::timeout(CHECK_TIMEOUT, github::latest_tag(&self.http, tool.repo()))
            .await
            .unwrap_or_else(|_| Err(ToolError::Network("update check timed out".into())));
        let tag = match latest {
            Ok(t) => t,
            Err(e) if installed => {
                warn!("{}: update check failed ({e}); keeping installed {}", tool.key(), cur.as_ref().unwrap().version);
                return Ok(exe);
            }
            Err(e) => return Err(e),
        };
        if installed && cur.as_ref().is_some_and(|s| s.version == tag) {
            // Up to date; also make sure the file on disk is still the one we verified.
            let ok = sha256_file(&exe).map(|h| h == cur.as_ref().unwrap().sha256).unwrap_or(false);
            if ok {
                state.get_mut(tool.key()).unwrap().checked_unix = now_unix();
                self.save_state(&state);
                return Ok(exe);
            }
            warn!("{}: installed file does not match its recorded checksum; reinstalling", tool.key());
        }
        info!("{}: installing {tag} (was {:?})", tool.key(), cur.as_ref().map(|s| &s.version));
        let install = async {
            match tool {
                Tool::YtDlp => self.install_ytdlp(&tag).await,
                Tool::Deno => self.install_deno(&tag).await,
            }
        };
        let sha = tokio::time::timeout(if installed { UPDATE_TIMEOUT } else { INSTALL_TIMEOUT }, install)
            .await
            .unwrap_or_else(|_| Err(ToolError::Network("download timed out".into())));
        let sha = match sha {
            Ok(s) => s,
            Err(e) if installed => {
                warn!("{}: update to {tag} failed ({e}); keeping installed version", tool.key());
                return Ok(exe);
            }
            Err(e) => return Err(e),
        };
        state.insert(tool.key().into(), ToolState { version: tag, sha256: sha, checked_unix: now_unix() });
        self.save_state(&state);
        Ok(exe)
    }

    /// Replace `final_path` with the verified `part` file.
    fn install_file(part: &Path, final_path: &Path) -> Result<(), ToolError> {
        // rename over an existing file works on Windows unless the old exe is running;
        // we only run the tools briefly, so retry a few times.
        let mut last = None;
        for _ in 0..10 {
            match std::fs::rename(part, final_path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
        }
        let _ = std::fs::remove_file(part);
        Err(ToolError::Io(format!("install {}: {}", final_path.display(), last.unwrap())))
    }

    async fn install_ytdlp(&self, tag: &str) -> Result<String, ToolError> {
        let repo = Tool::YtDlp.repo();
        let sums = github::get_text(&self.http, &github::asset_url(repo, tag, "SHA2-256SUMS")).await?;
        let expected = parse_sha256sums(&sums, "yt-dlp.exe").ok_or_else(|| ToolError::NoChecksum("yt-dlp.exe".into()))?;
        let part = self.dir.join("yt-dlp.exe.part");
        let actual = github::download_to(&self.http, &github::asset_url(repo, tag, "yt-dlp.exe"), &part).await?;
        if actual != expected {
            let _ = std::fs::remove_file(&part);
            return Err(ToolError::Checksum { file: "yt-dlp.exe".into(), expected, actual });
        }
        Self::install_file(&part, &self.exe_path(Tool::YtDlp))?;
        info!("yt-dlp {tag} installed, sha256 {actual}");
        Ok(actual)
    }

    async fn install_deno(&self, tag: &str) -> Result<String, ToolError> {
        let repo = Tool::Deno.repo();
        // Full `deno` build, NOT `denort` (yt-dlp's EJS guide).
        let zip_name = "deno-x86_64-pc-windows-msvc.zip";
        let zip_sum = github::get_text(&self.http, &github::asset_url(repo, tag, &format!("{zip_name}.sha256sum"))).await?;
        let exe_sum = github::get_text(&self.http, &github::asset_url(repo, tag, "deno-x86_64-pc-windows-msvc.sha256sum")).await?;
        let zip_expected = parse_powershell_hash(&zip_sum).ok_or_else(|| ToolError::NoChecksum(zip_name.into()))?;
        let exe_expected = parse_powershell_hash(&exe_sum).ok_or_else(|| ToolError::NoChecksum("deno.exe".into()))?;

        let zip_part = self.dir.join("deno.zip.part");
        let zip_actual = github::download_to(&self.http, &github::asset_url(repo, tag, zip_name), &zip_part).await?;
        if zip_actual != zip_expected {
            let _ = std::fs::remove_file(&zip_part);
            return Err(ToolError::Checksum { file: zip_name.into(), expected: zip_expected, actual: zip_actual });
        }
        let exe_part = self.dir.join("deno.exe.part");
        let extract = {
            let zip_part = zip_part.clone();
            let exe_part = exe_part.clone();
            tokio::task::spawn_blocking(move || -> Result<(), ToolError> {
                let f = std::fs::File::open(&zip_part).map_err(|e| ToolError::Io(e.to_string()))?;
                let mut z = zip::ZipArchive::new(f).map_err(|e| ToolError::Io(format!("deno zip: {e}")))?;
                let mut entry = z.by_name("deno.exe").map_err(|e| ToolError::Io(format!("deno.exe not in zip: {e}")))?;
                let mut out = std::fs::File::create(&exe_part).map_err(|e| ToolError::Io(e.to_string()))?;
                std::io::copy(&mut entry, &mut out).map_err(|e| ToolError::Io(e.to_string()))?;
                Ok(())
            })
        };
        let res = extract.await.map_err(|e| ToolError::Io(e.to_string()))?;
        let _ = std::fs::remove_file(&zip_part);
        res?;
        let exe_actual = sha256_file(&exe_part).map_err(|e| ToolError::Io(e.to_string()))?;
        if exe_actual != exe_expected {
            let _ = std::fs::remove_file(&exe_part);
            return Err(ToolError::Checksum { file: "deno.exe".into(), expected: exe_expected, actual: exe_actual });
        }
        Self::install_file(&exe_part, &self.exe_path(Tool::Deno))?;
        info!("deno {tag} installed, sha256 {exe_actual}");
        Ok(exe_actual)
    }
}
