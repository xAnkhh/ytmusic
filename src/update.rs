//! Self-update from this project's GitHub releases.
//!
//! Each release carries `ytmusic.json`: version, size and SHA-256 of `ytmusic-setup.exe`, signed
//! with a key that never leaves the maintainer's PC (release.ps1). A newer version is downloaded
//! to `%LOCALAPPDATA%\ytmusic\update`, checked, and installed by the setup program after the app
//! has closed. Nothing is replaced while the app runs. The portable exe only gets told.

use crate::tools::sha256_file;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tracing::{info, warn};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES: &str = "https://github.com/xAnkhh/ytmusic/releases";
pub const FIRST_CHECK: Duration = Duration::from_secs(45);
pub const CHECK_EVERY: Duration = Duration::from_secs(4 * 3600);

const PRODUCT: &str = "ytmusic-setup-x64";
const SETUP: &str = "ytmusic-setup.exe";
const MANIFEST: &str = "ytmusic.json";
const MAX_MANIFEST: u64 = 16 << 10;
const MAX_SETUP: u64 = 200 << 20;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Public half (RSA-3072 modulus, big-endian) of the release key.
const KEY: &str = "6PkgN3cT2mPkA4Ok54w8ucNzjld40W13NGEQ6qfF5K5A76lm7WWGSyc/DzH0V6c8yteF3qXeaxeKEBaWR0tlIeko2DQqq1mUEC5sLO20q7y17OH9jV/OS+Z+tIZthDditTR/95KEbCSJp+TuVDC+KQVuBKe9iO85AjTrn5wqNb3kcgoXOde74upz5mxlO8Y4M6uO9sAHwqf3r9V6tAKANWnhh6YIE0VCUP27PnMf0G9clYjgZ8yfvn+lyXoVjb20Q/qnLmO81a2d/VzLe8HgGWT4Wy3U/knuL9TiLuxz4dP+bB9ggL0sH0di0AAyWa315c0hfBMf1fTZzfR+I1k//uiyT9p5cmPWF3WqlCzFCKBdK+zqUEd5x/hQ/XfwoAF0MvYUOuyBI0lOaFxREo1Tim8LhwbtXEBVFB+YTGqx0R0J66fV48Y4fZmng7ENABbD/nKYNNkMPzTyPLS4vXDAL8g/NyOC1gy0IyLnzSrpAY8zZuHldhCzc7uxhPZwF0ZJ";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("network: {0}")]
    Network(String),
    #[error("file: {0}")]
    Io(#[from] std::io::Error),
    #[error("the update could not be verified ({0})")]
    Untrusted(&'static str),
}

fn net(e: reqwest::Error) -> UpdateError {
    UpdateError::Network(e.without_url().to_string())
}

#[derive(serde::Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Release {
    product: String,
    pub version: String,
    size: u64,
    sha256: String,
}

fn parse_version(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.').map(|p| p.parse().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit())));
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

fn newer(a: &str, b: &str) -> bool {
    matches!((parse_version(a), parse_version(b)), (Some(a), Some(b)) if a > b)
}

/// Read a manifest, trusting nothing in it before the signature has been checked.
fn verify(manifest: &[u8]) -> Result<Release, UpdateError> {
    let bad = |_| UpdateError::Untrusted("unreadable manifest");
    let e: Envelope = serde_json::from_slice(manifest).map_err(|_| UpdateError::Untrusted("unreadable manifest"))?;
    let payload = STANDARD.decode(e.payload).map_err(bad)?;
    let signature = STANDARD.decode(e.signature).map_err(bad)?;
    let n = STANDARD.decode(KEY).map_err(bad)?;
    ring::signature::RsaPublicKeyComponents { n: &n[..], e: &[1u8, 0, 1][..] }
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, &payload, &signature)
        .map_err(|_| UpdateError::Untrusted("wrong signature"))?;
    let r: Release = serde_json::from_slice(&payload).map_err(|_| UpdateError::Untrusted("unreadable release"))?;
    let hex = r.sha256.len() == 64 && r.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    if r.product != PRODUCT || parse_version(&r.version).is_none() || !hex || r.size == 0 || r.size > MAX_SETUP {
        return Err(UpdateError::Untrusted("unexpected release"));
    }
    Ok(r)
}

/// Is this the copy the installer put in place (and not the portable exe)?
pub fn installed() -> bool {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { return false };
    let ours = PathBuf::from(base).join("Programs").join("ytmusic").join("ytmusic.exe");
    match (std::env::current_exe().and_then(|p| p.canonicalize()), ours.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn setting() -> PathBuf {
    crate::paths::config_dir().join("update.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Setting {
    auto: bool,
}

/// Automatic updates are on unless switched off in the account menu.
pub fn auto_enabled() -> bool {
    std::fs::read(setting()).ok().and_then(|b| serde_json::from_slice::<Setting>(&b).ok()).is_none_or(|s| s.auto)
}

pub fn set_auto(auto: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(crate::paths::config_dir())?;
    std::fs::write(setting(), serde_json::to_vec(&Setting { auto })?)
}

pub struct Updater {
    http: reqwest::Client,
    dir: PathBuf,
    releases: String,
    current: String,
    /// One check or download at a time.
    lock: tokio::sync::Mutex<()>,
}

impl Default for Updater {
    fn default() -> Self {
        Self::new(crate::paths::local_dir().join("update"), RELEASES, VERSION)
    }
}

impl Updater {
    pub fn new(dir: PathBuf, releases: &str, current: &str) -> Self {
        let http = reqwest::Client::builder()
            .user_agent("ytmusic-updater")
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self { http, dir, releases: releases.into(), current: current.into(), lock: Default::default() }
    }

    fn setup_path(&self, version: &str) -> PathBuf {
        self.dir.join(format!("ytmusic-setup-{version}.exe"))
    }

    /// The newest release if it is newer than this app. Downloads it when `download` is set.
    pub async fn check(&self, download: bool) -> Result<Option<Release>, UpdateError> {
        let _g = self.lock.lock().await;
        let fetch = async {
            let mut r = self.http.get(format!("{}/latest/download/{MANIFEST}", self.releases)).send().await.map_err(net)?;
            if !r.status().is_success() {
                return Err(UpdateError::Network(format!("HTTP {}", r.status())));
            }
            let mut body = Vec::new();
            while let Some(c) = r.chunk().await.map_err(net)? {
                body.extend_from_slice(&c);
                if body.len() as u64 > MAX_MANIFEST {
                    return Err(UpdateError::Untrusted("manifest too large"));
                }
            }
            Ok(body)
        };
        let manifest = tokio::time::timeout(CHECK_TIMEOUT, fetch).await.map_err(|_| UpdateError::Network("timed out".into()))??;
        let release = verify(&manifest)?;
        if !newer(&release.version, &self.current) {
            self.keep_only(None);
            return Ok(None);
        }
        if download {
            tokio::time::timeout(DOWNLOAD_TIMEOUT, self.stage(&release, &manifest))
                .await
                .map_err(|_| UpdateError::Network("download timed out".into()))??;
        }
        Ok(Some(release))
    }

    async fn stage(&self, r: &Release, manifest: &[u8]) -> Result<(), UpdateError> {
        std::fs::create_dir_all(&self.dir)?;
        let setup = self.setup_path(&r.version);
        self.keep_only(Some(&setup));
        if !matches_release(&setup, r) {
            info!(version = %r.version, "downloading update");
            let part = self.dir.join("setup.part");
            let result = self.download(r, &part).await;
            if let Err(e) = result.and_then(|()| Ok(std::fs::rename(&part, &setup)?)) {
                let _ = std::fs::remove_file(&part);
                return Err(e);
            }
        }
        // Written last: its presence means the setup next to it is complete.
        let tmp = self.dir.join("manifest.part");
        std::fs::write(&tmp, manifest)?;
        std::fs::rename(&tmp, self.dir.join(MANIFEST))?;
        info!(version = %r.version, "update ready");
        Ok(())
    }

    async fn download(&self, r: &Release, part: &Path) -> Result<(), UpdateError> {
        let url = format!("{}/download/v{}/{SETUP}", self.releases, r.version);
        let mut resp = self.http.get(url).send().await.map_err(net)?;
        if !resp.status().is_success() {
            return Err(UpdateError::Network(format!("HTTP {}", resp.status())));
        }
        let mut f = tokio::fs::File::create(part).await?;
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        while let Some(c) = resp.chunk().await.map_err(net)? {
            size += c.len() as u64;
            if size > r.size {
                return Err(UpdateError::Untrusted("wrong size"));
            }
            hash.update(&c);
            f.write_all(&c).await?;
        }
        f.sync_all().await?;
        let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if size != r.size || !hash.eq_ignore_ascii_case(&r.sha256) {
            return Err(UpdateError::Untrusted("wrong checksum"));
        }
        Ok(())
    }

    /// Delete everything else in the update folder (older downloads, interrupted ones).
    fn keep_only(&self, keep: Option<&Path>) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if Some(e.path().as_path()) != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// The downloaded update, checked again from scratch: the files may be weeks old.
    pub fn staged(&self) -> Option<(Release, PathBuf)> {
        let r = verify(&std::fs::read(self.dir.join(MANIFEST)).ok()?).ok()?;
        let setup = self.setup_path(&r.version);
        (newer(&r.version, &self.current) && matches_release(&setup, &r)).then_some((r, setup))
    }

    /// Hand over to the setup program, which waits for this process to end. Call it last.
    /// `relaunch`: start the app again afterwards, also if the update fails.
    pub fn install_after_exit(&self, relaunch: bool) -> bool {
        let Some((r, setup)) = self.staged() else { return false };
        let mut c = std::process::Command::new(&setup);
        c.args(["--update", "--pid", &std::process::id().to_string()]);
        if relaunch {
            c.arg("--relaunch");
        }
        match c.spawn() {
            Ok(_) => info!(version = %r.version, "installing update"),
            Err(e) => {
                warn!("could not start the update: {e}");
                return false;
            }
        }
        true
    }
}

fn matches_release(setup: &Path, r: &Release) -> bool {
    std::fs::metadata(setup).is_ok_and(|m| m.len() == r.size) && sha256_file(setup).is_ok_and(|h| h.eq_ignore_ascii_case(&r.sha256))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    // A manifest signed with the real key for a made-up version 0.0.1 whose setup is "hello".
    const PAYLOAD: &str = "eyJwcm9kdWN0IjoieXRtdXNpYy1zZXR1cC14NjQiLCJ2ZXJzaW9uIjoiMC4wLjEiLCJzaXplIjo1LCJzaGEyNTYiOiIyY2YyNGRiYTVmYjBhMzBlMjZlODNiMmFjNWI5ZTI5ZTFiMTYxZTVjMWZhNzQyNWU3MzA0MzM2MjkzOGI5ODI0In0=";
    const SIGNATURE: &str = "GYC0++3Hg30zJNzIedp2x39jRUiR7y3W8NZGt1X422jJByGlbfq+VL1SZBaquegu1eny1zNwQ7bCnD3V1Mdc+3+ot6vnTZAQ0lmcR2vofZ0u9940H2AyY7lIhOHQCV2sGAqQqO4zOslPPmSd5csn1GlwMOPhBfBD73TM+8g3sIoMkqVafWwFrqntVqB/hQZGxQoMaAJtVJrWHTmM6mPPBrMMvkapnIgQis3f/K6/qCTwwKYgsbzJJyd9uV2CDUfS//l5ZuetLl7uF4tffCSp/bu9UNuKsR5hGpUM9aETU5gktjGkWh1i0YilyvoPXrDaWC6PLVpSWc1+U19d9Rs1v4xvmxO8QFYWi0BxFvig8D6hr0vEOMH/jDOeiz53sIwiKTZd5oFWWRrVRXrI8VUn3EamVNHi/zi3lPWIWfNSovDflxqiUOhhp0IwJLdAqFmo29+OFk0fs3wEgvQ+VdP8C2KToHmkqPiTAZcPKnXoxgnEHB5JN0MDZKmHNzyeiF99";

    fn manifest(payload: &str) -> Vec<u8> {
        format!(r#"{{"about":"x","payload":"{payload}","signature":"{SIGNATURE}"}}"#).into_bytes()
    }

    /// Serves `(path suffix, body)`; anything else is a 404. `cut` drops the last byte.
    fn serve(files: Vec<(&'static str, Vec<u8>)>, cut: bool) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut req = Vec::new();
                let mut b = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut b).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&b[..n]);
                }
                let line = String::from_utf8_lossy(&req).lines().next().unwrap_or_default().to_string();
                let path = line.split(' ').nth(1).unwrap_or_default();
                let _ = match files.iter().find(|(p, _)| path.ends_with(p)) {
                    Some((p, body)) => {
                        let end = body.len() - usize::from(cut && *p == SETUP);
                        write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).and_then(|()| s.write_all(&body[..end]))
                    }
                    None => write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
            }
        });
        url
    }

    #[test]
    fn versions() {
        assert!(newer("0.2.0", "0.1.9") && newer("0.10.0", "0.9.9") && newer("1.0.0", "0.99.99"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("0.1.0", "0.2.0"));
        for bad in ["", "1.2", "1.2.3.4", "1.2.x", "+1.2.3", "../1.2.3", "1.2.3-beta"] {
            assert!(parse_version(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_the_release_key_is_trusted() {
        let r = verify(&manifest(PAYLOAD)).unwrap();
        assert_eq!((r.version.as_str(), r.size), ("0.0.1", 5));
        let forged = String::from_utf8(STANDARD.decode(PAYLOAD).unwrap()).unwrap().replace("0.0.1", "9.0.1");
        assert!(matches!(verify(&manifest(&STANDARD.encode(forged))), Err(UpdateError::Untrusted("wrong signature"))));
        assert!(verify(b"<html>").is_err() && verify(b"{}").is_err());
    }

    #[tokio::test]
    async fn downloads_checks_and_cleans_up() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("update");
        let files = |setup: &[u8]| vec![(MANIFEST, manifest(PAYLOAD)), (SETUP, setup.to_vec())];

        // Damaged, oversized and cut-off downloads leave nothing to install.
        for (body, cut) in [(&b"jello"[..], false), (b"hello, longer", false), (b"hello", true)] {
            let u = Updater::new(dir.clone(), &serve(files(body), cut), "0.0.0");
            assert!(u.check(true).await.is_err());
            assert!(u.staged().is_none() && !dir.join("setup.part").exists());
        }

        let url = serve(files(b"hello"), false);
        let u = Updater::new(dir.clone(), &url, "0.0.0");
        assert_eq!(u.check(false).await.unwrap().unwrap().version, "0.0.1");
        assert!(u.staged().is_none());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ytmusic-setup-0.0.0.exe"), "old").unwrap();
        u.check(true).await.unwrap().unwrap();
        let (_, setup) = u.staged().unwrap();
        assert!(!dir.join("ytmusic-setup-0.0.0.exe").exists());

        // Changed on disk after the download.
        std::fs::write(&setup, "hullo").unwrap();
        assert!(u.staged().is_none());
        u.check(true).await.unwrap();
        assert!(u.staged().is_some());

        // Same or older versions are never installed, and the finished download is removed.
        let same = Updater::new(dir.clone(), &url, "0.0.1");
        assert!(same.staged().is_none());
        assert!(same.check(true).await.unwrap().is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_missing_release_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let u = Updater::new(d.path().into(), &serve(vec![], false), "0.0.0");
        assert!(matches!(u.check(true).await, Err(UpdateError::Network(_))));
    }
}
