//! Album art: fetched at the size it is drawn, kept as small egui textures in a size-capped LRU,
//! with the downloaded JPEG bytes in a disk cache (`%LOCALAPPDATA%\ytmusic\cache\img`).
//!
//! Album art is the easiest way to blow the RAM budget, so:
//! - googleusercontent/ggpht URLs are rewritten to the exact pixel size and JPEG (`-rj`), so the
//!   server does the scaling; i.ytimg.com video thumbnails are centre-cropped and box-scaled.
//! - decoded RGBA lives only in the texture; the LRU holds at most `MEM_CAP` bytes of it.
//! - fetch + decode run on the network runtime / blocking pool, never on the UI thread.

use egui::{ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tracing::debug;

use super::{fnv, prune_disk};

/// RGBA bytes kept as textures (72 px thumbnails are ~20 KB each → ~400 of them).
const MEM_CAP: usize = 8 << 20;
/// Downloaded JPEGs on disk.
const DISK_CAP: u64 = 64 << 20;
const PARALLEL_FETCHES: usize = 4;

struct Entry {
    tex: TextureHandle,
    bytes: usize,
    last_used: u64,
}

pub struct Images {
    rt: Handle,
    ctx: egui::Context,
    http: reqwest::Client,
    dir: PathBuf,
    sem: Arc<Semaphore>,
    tx: Sender<(String, Option<ColorImage>)>,
    rx: Receiver<(String, Option<ColorImage>)>,
    map: HashMap<String, Entry>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    bytes: usize,
    frame: u64,
}

impl Images {
    pub fn new(rt: Handle, ctx: egui::Context) -> Self {
        let dir = crate::paths::local_dir().join("cache").join("img");
        let _ = std::fs::create_dir_all(&dir);
        {
            let dir = dir.clone();
            rt.spawn_blocking(move || prune_disk(&dir, DISK_CAP));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            rt,
            ctx,
            http: reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().unwrap_or_default(),
            dir,
            sem: Arc::new(Semaphore::new(PARALLEL_FETCHES)),
            tx,
            rx,
            map: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            bytes: 0,
            frame: 0,
        }
    }

    /// Call once per frame before drawing: takes finished decodes, evicts over the cap.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        while let Ok((key, img)) = self.rx.try_recv() {
            debug!(key = %key.split('|').next().unwrap_or(""), ok = img.is_some(), "thumbnail ready");
            self.pending.remove(&key);
            match img {
                Some(img) => {
                    let bytes = img.width() * img.height() * 4;
                    let tex = self.ctx.load_texture(&key, img, TextureOptions::LINEAR);
                    self.bytes += bytes;
                    self.map.insert(key, Entry { tex, bytes, last_used: self.frame });
                }
                None => {
                    self.failed.insert(key);
                }
            }
        }
        if self.bytes > MEM_CAP {
            let mut v: Vec<(u64, String)> = self.map.iter().map(|(k, e)| (e.last_used, k.clone())).collect();
            v.sort();
            for (used, k) in v {
                if self.bytes <= MEM_CAP * 3 / 4 || used + 1 >= self.frame {
                    break;
                }
                if let Some(e) = self.map.remove(&k) {
                    self.bytes -= e.bytes;
                }
            }
        }
    }

    /// Texture for `url` drawn at `px` physical pixels square, or None while it loads.
    pub fn get(&mut self, url: &str, px: u32) -> Option<TextureHandle> {
        let px = px.clamp(16, 512);
        let key = format!("{px}|{url}");
        if let Some(e) = self.map.get_mut(&key) {
            e.last_used = self.frame;
            return Some(e.tex.clone());
        }
        if self.pending.contains(&key) || self.failed.contains(&key) {
            return None;
        }
        self.pending.insert(key.clone());
        debug!(px, "thumbnail requested");
        let (http, sem, tx, ctx) = (self.http.clone(), self.sem.clone(), self.tx.clone(), self.ctx.clone());
        let file = self.dir.join(format!("{:016x}.jpg", fnv(&sized_url(url, px))));
        let url = sized_url(url, px);
        self.rt.spawn(async move {
            let _permit = sem.acquire().await;
            let bytes = match tokio::fs::read(&file).await {
                Ok(b) if !b.is_empty() => Some(b),
                _ => match http.get(&url).send().await.and_then(|r| r.error_for_status()) {
                    Ok(r) => match r.bytes().await {
                        Ok(b) => {
                            let _ = tokio::fs::write(&file, &b).await;
                            Some(b.to_vec())
                        }
                        Err(_) => None,
                    },
                    Err(e) => {
                        debug!("thumbnail fetch failed: {e}");
                        None
                    }
                },
            };
            let img = match bytes {
                Some(b) => tokio::task::spawn_blocking(move || decode_square(&b, px as usize)).await.ok().flatten(),
                None => None,
            };
            if img.is_none() {
                let _ = tokio::fs::remove_file(&file).await;
            }
            let _ = tx.send((key, img));
            ctx.request_repaint();
        });
        None
    }
}

/// Ask Google's image servers for exactly `px`×`px` JPEG; map webp video thumbs to jpg.
pub fn sized_url(url: &str, px: u32) -> String {
    let googly = ["googleusercontent.com", "ggpht.com"].iter().any(|h| url.contains(h));
    if googly {
        let base = match url.rfind('=') {
            Some(i) if url[i..].contains('w') || url[i..].contains('s') => &url[..i],
            _ => url,
        };
        return format!("{base}=w{px}-h{px}-l90-rj");
    }
    if url.contains("i.ytimg.com") {
        let u = url.replace("/vi_webp/", "/vi/").replace(".webp", ".jpg");
        // Pick a source just big enough: mqdefault is 320x180, hqdefault 480x360.
        let u = if px <= 180 { u.replace("hqdefault", "mqdefault").replace("sddefault", "mqdefault").replace("maxresdefault", "mqdefault") } else { u };
        return u.split('?').next().unwrap_or(&u).to_string();
    }
    url.to_string()
}

/// Decode a JPEG, centre-crop to a square and box-scale to `px` (never upscales).
pub fn decode_square(data: &[u8], px: usize) -> Option<ColorImage> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(4096).set_max_height(4096);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(data, opts);
    let rgba = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    if rgba.len() < w * h * 4 || w == 0 || h == 0 {
        return None;
    }
    let side = w.min(h);
    let (x0, y0) = ((w - side) / 2, (h - side) / 2);
    let out = px.min(side).max(1);
    let mut pixels = Vec::with_capacity(out * out * 4);
    for oy in 0..out {
        let sy0 = y0 + oy * side / out;
        let sy1 = (y0 + (oy + 1) * side / out).max(sy0 + 1);
        for ox in 0..out {
            let sx0 = x0 + ox * side / out;
            let sx1 = (x0 + (ox + 1) * side / out).max(sx0 + 1);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in sy0..sy1 {
                let row = &rgba[(sy * w + sx0) * 4..(sy * w + sx1) * 4];
                for p in row.chunks_exact(4) {
                    for c in 0..4 {
                        acc[c] += p[c] as u32;
                    }
                    n += 1;
                }
            }
            pixels.extend(acc.iter().map(|a| (a / n.max(1)) as u8));
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([out, out], &pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_google_urls() {
        assert_eq!(
            sized_url("https://lh3.googleusercontent.com/abc=w120-h120-l90-rj", 72),
            "https://lh3.googleusercontent.com/abc=w72-h72-l90-rj"
        );
        assert_eq!(sized_url("https://yt3.ggpht.com/xyz=s88-c-k-c0x00ffffff-no-rj", 64), "https://yt3.ggpht.com/xyz=w64-h64-l90-rj");
        assert_eq!(sized_url("https://lh3.googleusercontent.com/abc", 64), "https://lh3.googleusercontent.com/abc=w64-h64-l90-rj");
    }

    #[test]
    fn sizes_ytimg_urls() {
        assert_eq!(sized_url("https://i.ytimg.com/vi_webp/ID/sddefault.webp?sqp=x", 72), "https://i.ytimg.com/vi/ID/mqdefault.jpg");
        assert_eq!(sized_url("https://i.ytimg.com/vi/ID/hqdefault.jpg", 240), "https://i.ytimg.com/vi/ID/hqdefault.jpg");
    }
}
