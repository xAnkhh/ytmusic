//! Stream probe spike.
//!
//! Usage:
//!   stream-probe "<search query>"            search YT Music, probe the first song
//!   stream-probe --id <videoId>              probe a given video ID
//!   add `--signed-in` to use the DPAPI cookie jar saved by auth-spike (never printed)
//!   add `--itag N` to force a specific itag
//!
//! For every Innertube client type: list audio formats, pick the best by our
//! preference (774 > 141 > 251 > 140 > rest), decipher its URL and fetch the
//! first 64 KiB to see whether Google's video server accepts it.

#[path = "../../common/dpapi.rs"]
mod dpapi;
#[path = "../../common/cookies.rs"]
mod cookies;

use innertube_rs::endpoints::player::resolve_stream_url_full;
use innertube_rs::models::format::StreamingFormat;
use innertube_rs::models::music::MusicSearchFilter;
use innertube_rs::models::video::GetVideoInfoOptions;
use innertube_rs::{Innertube, SessionOptions};
use std::time::Instant;

// Names as innertube-rs 0.14 accepts them (its error message lists them).
const CLIENTS: &[&str] = &[
    "YTMUSIC",
    "YTMUSIC_ANDROID",
    "TV",
    "TV_SIMPLY",
    "TV_EMBEDDED",
    "ANDROID_VR",
    "VISIONOS",
    "IOS",
    "ANDROID",
    "WEB_EMBEDDED",
    "WEB",
    "MWEB",
];

/// Lower = better. Itags outside the list rank after it, by bitrate.
fn rank(f: &StreamingFormat) -> (u32, u64) {
    let pref = match f.itag {
        774 => 0,
        141 => 1,
        251 => 2,
        140 => 3,
        _ => 10,
    };
    (pref, u64::MAX - f.bitrate)
}

fn is_audio(f: &StreamingFormat) -> bool {
    f.mime_type.starts_with("audio/")
}

fn describe(f: &StreamingFormat) -> String {
    format!(
        "itag {:>3}  {:<28} {:>4} kbps  {}Hz  {}{}{}",
        f.itag,
        f.mime_type.split(';').next().unwrap_or("") .to_string()
            + f.mime_type.split("codecs=").nth(1).map(|c| format!(" {c}")).unwrap_or_default().as_str(),
        f.average_bitrate.unwrap_or(f.bitrate) / 1000,
        f.audio_sample_rate.as_deref().unwrap_or("?"),
        if f.url.is_some() { "url" } else if f.signature_cipher.is_some() || f.cipher.is_some() { "cipher" } else { "NO-URL" },
        if f.is_drc == Some(true) { " DRC" } else { "" },
        if f.drm_families.is_some() { " DRM" } else { "" },
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut video_id: Option<String> = None;
    let mut query: Option<String> = None;
    let mut cookie: Option<String> = None;
    let mut force_itag: Option<u32> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--id" => video_id = it.next(),
            "--itag" => force_itag = it.next().and_then(|s| s.parse().ok()),
            "--signed-in" => {
                // DPAPI-encrypted jar written by auth-spike; values are never printed.
                let jar = cookies::load(&cookies::jar_path()).expect("load cookie jar");
                cookie = Some(cookies::header_for(&jar, "www.youtube.com"));
            }
            _ => query = Some(a),
        }
    }
    let authed = cookie.is_some();

    let t = Instant::now();
    let yt = match Innertube::with_options(SessionOptions { cookie, ..Default::default() }).await {
        Ok(y) => y,
        Err(e) => {
            eprintln!("session init failed: {e}");
            std::process::exit(1);
        }
    };
    println!("session + player.js ready in {} ms (player {}, signed in: {authed})", t.elapsed().as_millis(), yt.player.player_id);

    let video_id = match (video_id, query) {
        (Some(id), _) => id,
        (None, Some(q)) => {
            let r = yt.search_music(&q, Some(MusicSearchFilter::Songs)).await.expect("search failed");
            let s = r.songs.first().expect("no songs found");
            let artists: Vec<_> = s.artists.iter().map(|a| a.name.as_str()).collect();
            println!("search hit: {} — {} [{}]", s.title, artists.join(", "), s.video_id);
            s.video_id.clone()
        }
        (None, None) => {
            eprintln!("give a search query or --id <videoId>");
            std::process::exit(2);
        }
    };

    let http = reqwest::Client::builder().build().unwrap();
    // Best fully-downloaded stream: (rank, client, format description, bytes).
    let mut overall: Option<((u32, u64), String, String, Vec<u8>)> = None;
    for client in CLIENTS {
        println!("\n=== {client}");
        let opts = GetVideoInfoOptions { client: Some(client.to_string()), ..Default::default() };
        let t = Instant::now();
        let info = match yt.get_basic_info(&video_id, Some(&opts)).await {
            Ok(i) => i,
            Err(e) => {
                println!("  player request failed: {e}");
                continue;
            }
        };
        let pr = &info.player_response;
        println!(
            "  playability: {} {} ({} ms)",
            pr.playability_status.status,
            pr.playability_status.reason.as_deref().unwrap_or(""),
            t.elapsed().as_millis()
        );
        let Some(sd) = &pr.streaming_data else {
            println!("  no streamingData");
            continue;
        };
        let mut audio: Vec<&StreamingFormat> = sd.adaptive_formats.iter().filter(|f| is_audio(f)).collect();
        if audio.is_empty() {
            println!("  no audio adaptive formats (SABR-only or blocked?); hls={} dash={}",
                sd.hls_manifest_url.is_some(), sd.dash_manifest_url.is_some());
            continue;
        }
        audio.sort_by_key(|f| rank(f));
        for f in &audio {
            println!("  {}", describe(f));
        }
        // Best non-DRC (DRC = dynamic range compressed variant, i.e. processed audio).
        let Some(best) = audio
            .iter()
            .find(|f| f.is_drc != Some(true) && force_itag.is_none_or(|i| f.itag == i))
        else {
            continue;
        };
        let url = match resolve_stream_url_full(best, &yt.player.decipherer, yt.session.po_token.as_deref(), None) {
            Ok(u) => u,
            Err(e) => {
                println!("  -> itag {} decipher FAILED: {e}", best.itag);
                continue;
            }
        };
        let t = Instant::now();
        let _ = t;
        let Some(total) = best.content_length.as_deref().and_then(|s| s.parse::<u64>().ok()) else {
            println!("  -> itag {}: no contentLength, skipped", best.itag);
            continue;
        };
        match full_download(&http, &url, total).await {
            Ok((data, secs)) => {
                println!(
                    "  -> itag {} FULL OK: {} bytes in {:.2} s ({:.1} Mbit/s)",
                    best.itag,
                    data.len(),
                    secs,
                    data.len() as f64 * 8.0 / secs / 1e6
                );
                let r = rank(best);
                if overall.as_ref().is_none_or(|o| r < o.0) {
                    overall = Some((r, client.to_string(), describe(best), data));
                }
            }
            Err(e) => println!("  -> itag {} FULL FAILED: {e}", best.itag),
        }
    }

    let Some((_, client, desc, data)) = overall else {
        println!("\nno client delivered a complete stream");
        std::process::exit(1);
    };
    let ext = if desc.contains("webm") { "webm" } else { "m4a" };
    let out = std::env::temp_dir().join(format!("stream-probe-{video_id}.{ext}"));
    std::fs::write(&out, &data).expect("write");
    println!("\nbest complete stream: {client}  {desc}\nsaved to {}", out.display());
}

/// Download in 1 MiB range requests like a real player would, to catch
/// mid-stream 403s (missing PO token) and throttling (wrong n-token).
async fn full_download(http: &reqwest::Client, url: &str, total: u64) -> Result<(Vec<u8>, f64), String> {
    const CHUNK: u64 = 1 << 20;
    let mut data = Vec::with_capacity(total as usize);
    let t = Instant::now();
    let mut pos = 0u64;
    while pos < total {
        let end = (pos + CHUNK - 1).min(total - 1);
        let r = http
            .get(url)
            .header("Range", format!("bytes={pos}-{end}"))
            .send()
            .await
            .map_err(|e| format!("request error at byte {pos}: {e}"))?;
        let status = r.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status} at byte {pos} of {total}"));
        }
        let b = r.bytes().await.map_err(|e| format!("body error at byte {pos}: {e}"))?;
        if b.is_empty() {
            return Err(format!("empty body at byte {pos} of {total}"));
        }
        data.extend_from_slice(&b);
        pos += b.len() as u64;
    }
    Ok((data, t.elapsed().as_secs_f64()))
}
