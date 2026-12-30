//! Tolerant parsers over raw Innertube JSON, for the spots where ytmapi-rs's typed parser
//! fails or drops a field we need. They search the tree for the renderer shape instead of
//! following one exact path, so small layout changes don't break them.

use super::{AlbumCard, PlaylistCard, Song, parse_long_duration, pick_thumb, plain_playlist_id};
use serde_json::Value;
use ytmapi_rs::common::Thumbnail;

/// Depth-first visit of every object in the tree.
fn walk<'a>(v: &'a Value, f: &mut dyn FnMut(&'a serde_json::Map<String, Value>)) {
    match v {
        Value::Object(m) => {
            f(m);
            for c in m.values() {
                walk(c, f);
            }
        }
        Value::Array(a) => {
            for c in a {
                walk(c, f);
            }
        }
        _ => {}
    }
}

fn runs_text(v: &Value) -> String {
    v.get("runs")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>())
        .unwrap_or_default()
}

fn thumbs(v: &Value) -> Vec<Thumbnail> {
    let mut out = Vec::new();
    walk(v, &mut |m| {
        if out.is_empty() {
            if let Some(Value::Array(a)) = m.get("thumbnails") {
                out = a.iter().filter_map(|t| serde_json::from_value(t.clone()).ok()).collect();
            }
        }
    });
    out
}

/// Library playlists grid → cards. Also returns whether a continuation (more pages) exists.
/// Skips the "New playlist" button (no browse id) and Liked music (`VLLM`, shown separately).
pub fn library_playlists(v: &Value) -> (Vec<PlaylistCard>, bool) {
    let mut list = Vec::new();
    let mut more = false;
    walk(v, &mut |m| {
        if m.contains_key("nextContinuationData") || m.contains_key("continuationItemRenderer") {
            more = true;
        }
        let Some(r) = m.get("musicTwoRowItemRenderer") else { return };
        let title = r.get("title").map(runs_text).unwrap_or_default();
        let Some(id) = r.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str) else {
            return;
        };
        // VLRDPN = New episodes, VLSE = Episodes for later.
        if id == "VLLM" || !id.starts_with("VL") {
            return;
        }
        let subtitle = r.get("subtitle").map(runs_text).unwrap_or_default();
        list.push(PlaylistCard {
            id: plain_playlist_id(id),
            title,
            subtitle,
            thumb: r.get("thumbnailRenderer").map(thumbs).and_then(|t| pick_thumb(&t)),
        });
    });
    (list, more)
}

/// Album cards (`MPRE…` browse ids) anywhere in a response.
pub fn album_cards(v: &Value) -> Vec<AlbumCard> {
    let mut list = Vec::new();
    walk(v, &mut |m| {
        let Some(r) = m.get("musicTwoRowItemRenderer") else { return };
        let Some(id) = r.pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str) else {
            return;
        };
        if !id.starts_with("MPRE") {
            return;
        }
        list.push(AlbumCard {
            id: id.to_string(),
            title: r.get("title").map(runs_text).unwrap_or_default(),
            subtitle: r.get("subtitle").map(runs_text).unwrap_or_default(),
            thumb: r.get("thumbnailRenderer").map(thumbs).and_then(|t| pick_thumb(&t)),
        });
    });
    list
}

/// The response is an "empty" message (e.g. no saved albums yet).
pub fn has_message(v: &Value) -> bool {
    let mut found = false;
    walk(v, &mut |m| found |= m.contains_key("messageRenderer"));
    found
}

/// Podcast shows (`MPSP…` browse ids) in the library grid.
pub fn podcast_cards(v: &Value) -> Vec<PlaylistCard> {
    let mut list = Vec::new();
    walk(v, &mut |m| {
        let Some(r) = m.get("musicTwoRowItemRenderer") else { return };
        let Some(id) = r.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str) else { return };
        if id.starts_with("MPSP") {
            list.push(PlaylistCard {
                id: id.to_string(),
                title: r.get("title").map(runs_text).unwrap_or_default(),
                subtitle: r.get("subtitle").map(runs_text).unwrap_or_default(),
                thumb: r.get("thumbnailRenderer").map(thumbs).and_then(|t| pick_thumb(&t)),
            });
        }
    });
    list
}

/// Header of a podcast show or episode playlist.
#[derive(Default)]
pub struct PodcastHeader {
    pub title: String,
    pub author: String,
    pub info: String,
    pub thumb: Option<String>,
    /// In the library (only shows can be saved).
    pub saved: Option<bool>,
}

pub fn podcast_header(v: &Value) -> PodcastHeader {
    let mut h = PodcastHeader::default();
    let mut done = false;
    walk(v, &mut |m| {
        let Some(r) = m.get("musicResponsiveHeaderRenderer") else { return };
        if std::mem::replace(&mut done, true) {
            return;
        }
        let text = |k: &str| r.get(k).map(runs_text).unwrap_or_default();
        h.title = text("title");
        h.author = text("straplineTextOne");
        if h.author.is_empty() {
            h.author = text("subtitle");
        }
        h.info = text("secondSubtitle");
        h.thumb = r.get("thumbnail").map(thumbs).and_then(|t| pick_thumb(&t));
        for b in r.get("buttons").and_then(Value::as_array).into_iter().flatten() {
            if let Some(t) = b.get("toggleButtonRenderer") {
                if t.pointer("/defaultServiceEndpoint/likeEndpoint").is_some() {
                    h.saved = t.get("isToggled").and_then(Value::as_bool);
                }
            }
        }
    });
    h
}

/// First browse id starting with `prefix` under `v`, with the text it is on.
fn browse_run(v: &Value, prefix: &str) -> Option<(String, String)> {
    let mut found = None;
    walk(v, &mut |m| {
        if found.is_none() {
            let id = m.get("navigationEndpoint").and_then(|n| n.pointer("/browseEndpoint/browseId")).and_then(Value::as_str);
            if let Some(id) = id.filter(|i| i.starts_with(prefix)) {
                let text = m.get("text").and_then(Value::as_str).unwrap_or_default();
                found = Some((id.to_string(), text.to_string()));
            }
        }
    });
    found
}

/// Podcast episodes in a page (or search results), as songs: artist = show, album = date,
/// album id = the show's page. `show` = (id, title) of the page, for rows that don't name it.
pub fn episodes(v: &Value, show: Option<(&str, &str)>) -> Vec<Song> {
    let mut list: Vec<Song> = Vec::new();
    walk(v, &mut |m| {
        let (id, title, date, duration, named, thumb);
        if let Some(r) = m.get("musicMultiRowListItemRenderer") {
            id = r.pointer("/onTap/watchEndpoint/videoId").and_then(Value::as_str);
            title = r.get("title").map(runs_text).unwrap_or_default();
            date = last_run(r.get("subtitle"));
            duration = last_run(r.pointer("/playbackProgress/musicPlaybackProgressRenderer/durationText"));
            named = r.get("secondTitle").and_then(|t| browse_run(t, "MPSP"));
            thumb = r.get("thumbnail").map(thumbs);
        } else if let Some(r) = m.get("musicResponsiveListItemRenderer") {
            let flex = |i: usize| r.pointer(&format!("/flexColumns/{i}/musicResponsiveListItemFlexColumnRenderer/text"));
            id = r.pointer("/playlistItemData/videoId").and_then(Value::as_str);
            title = flex(0).map(runs_text).unwrap_or_default();
            named = browse_run(r.get("flexColumns").unwrap_or(&Value::Null), "MPSP");
            // Playlist rows have the date in its own column, search rows in front of the show.
            date = flex(2).or(flex(1)).and_then(|t| t.pointer("/runs/0/text")).and_then(Value::as_str).unwrap_or_default().to_string();
            duration = r
                .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text")
                .map(|t| t.get("simpleText").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| runs_text(t)))
                .unwrap_or_default();
            thumb = r.get("thumbnail").map(thumbs);
        } else {
            return;
        }
        let Some(id) = id else { return };
        let (show_id, show_title) = match named {
            Some((i, t)) => (Some(i), t),
            None => (show.map(|s| s.0.to_string()), show.map(|s| s.1.to_string()).unwrap_or_default()),
        };
        let mut s = Song::new(id, title, show_title, parse_long_duration(&duration));
        s.album = Some(if date.is_empty() { "Episode".to_string() } else { date });
        s.album_id = show_id;
        s.thumb = thumb.and_then(|t| pick_thumb(&t));
        list.push(s);
    });
    list
}

fn last_run(v: Option<&Value>) -> String {
    v.and_then(|v| v.get("runs"))
        .and_then(Value::as_array)
        .and_then(|r| r.last())
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Podcast shows in search results.
pub fn podcast_results(v: &Value) -> Vec<PlaylistCard> {
    let mut list = Vec::new();
    walk(v, &mut |m| {
        let Some(r) = m.get("musicResponsiveListItemRenderer") else { return };
        let Some(id) = r.pointer("/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str) else { return };
        if !id.starts_with("MPSP") {
            return;
        }
        let flex = |i: usize| r.pointer(&format!("/flexColumns/{i}/musicResponsiveListItemFlexColumnRenderer/text")).map(runs_text).unwrap_or_default();
        list.push(PlaylistCard { id: id.to_string(), title: flex(0), subtitle: flex(1), thumb: r.get("thumbnail").map(thumbs).and_then(|t| pick_thumb(&t)) });
    });
    list
}

/// Token for the next page of a list.
pub fn continuation(v: &Value) -> Option<String> {
    let mut out = None;
    walk(v, &mut |m| {
        if out.is_none() {
            out = m
                .get("nextContinuationData")
                .and_then(|c| c.get("continuation"))
                .or_else(|| m.get("continuationItemRenderer").and_then(|c| c.pointer("/continuationEndpoint/continuationCommand/token")))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    });
    out
}

/// Every `setVideoId` of `video_id` in a playlist response (needed to remove it).
pub fn set_video_ids(v: &Value, video_id: &str, out: &mut Vec<String>) {
    walk(v, &mut |m| {
        if m.get("videoId").and_then(Value::as_str) == Some(video_id) {
            if let Some(s) = m.get("playlistSetVideoId").and_then(Value::as_str) {
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(title: &str, id: Option<&str>, sub: &[&str]) -> Value {
        let mut t = json!({ "text": title });
        if let Some(id) = id {
            t["navigationEndpoint"] = json!({ "browseEndpoint": { "browseId": id } });
        }
        json!({ "musicTwoRowItemRenderer": {
            "title": { "runs": [t] },
            "subtitle": { "runs": sub.iter().map(|s| json!({ "text": s })).collect::<Vec<_>>() },
            "thumbnailRenderer": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
                { "url": "https://x/a=w120-h120", "width": 120, "height": 120 }
            ]}}}
        }})
    }

    #[test]
    fn library_grid_tolerates_mixes_and_buttons() {
        let v = json!({ "contents": { "gridRenderer": { "items": [
            item("New playlist", None, &[]),
            item("Liked music", Some("VLLM"), &["Auto playlist"]),
            item("New Episodes", Some("VLRDPN"), &["Auto playlist"]),
            item("My Supermix", Some("VLRDTMAK5uy_x"), &["YouTube Music"]),
            item("Road trip", Some("VLPLabc"), &["You", " • ", "12 songs"]),
        ]}}});
        let (list, more) = library_playlists(&v);
        assert!(!more);
        assert_eq!(list.len(), 3);
        let list = &list[1..];
        assert_eq!(list[0].id, "RDTMAK5uy_x");
        assert_eq!(list[0].subtitle, "YouTube Music");
        assert_eq!(list[1].id, "PLabc");
        assert_eq!(list[1].title, "Road trip");
        assert_eq!(list[1].subtitle, "You • 12 songs");
        assert_eq!(list[1].thumb.as_deref(), Some("https://x/a=w120-h120"));
    }

    #[test]
    fn album_cards_and_empty_message() {
        let v = json!({ "a": [item("OK Computer", Some("MPREb_x"), &["Album", " • ", "1997"]), item("PL", Some("VLPLx"), &[])] });
        let c = album_cards(&v);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, "MPREb_x");
        assert_eq!(c[0].subtitle, "Album • 1997");
        assert!(!has_message(&v));
        assert!(has_message(&json!({ "x": [{ "messageRenderer": {} }] })));
    }

    #[test]
    fn podcast_episodes() {
        let row = |id: &str| json!({ "musicMultiRowListItemRenderer": {
            "title": { "runs": [{ "text": "Ep 1" }] },
            "subtitle": { "runs": [{ "text": "5K views" }, { "text": " • " }, { "text": "23h ago" }] },
            "onTap": { "watchEndpoint": { "videoId": id, "playlistSetVideoId": "S1" } },
            "playbackProgress": { "musicPlaybackProgressRenderer": { "durationText": { "runs": [{ "text": " • " }, { "text": "2 hr 5 min" }] } } },
        }});
        let v = json!({ "header": { "musicResponsiveHeaderRenderer": { "title": { "runs": [{ "text": "Show" }] },
            "buttons": [{ "toggleButtonRenderer": { "isToggled": true, "defaultServiceEndpoint": { "likeEndpoint": {} } } }] } },
            "contents": [row("v1")], "continuations": [{ "nextContinuationData": { "continuation": "tok" } }] });
        let e = episodes(&v, Some(("MPSPx", "Show")));
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].video_id.as_str(), e[0].title.as_str(), e[0].artist.as_str(), e[0].duration.as_str()), ("v1", "Ep 1", "Show", "2:05:00"));
        assert_eq!((e[0].album.as_deref(), e[0].album_id.as_deref()), (Some("23h ago"), Some("MPSPx")));
        let h = podcast_header(&v);
        assert_eq!((h.title.as_str(), h.saved), ("Show", Some(true)));
        assert_eq!(continuation(&v).as_deref(), Some("tok"));
        let mut ids = vec![];
        set_video_ids(&v, "v1", &mut ids);
        assert_eq!(ids, vec!["S1"]);
    }

    #[test]
    fn finds_set_video_ids() {
        let v = json!({ "a": [
            { "musicResponsiveListItemRenderer": { "playlistItemData": { "playlistSetVideoId": "S1", "videoId": "v1" } } },
            { "musicResponsiveListItemRenderer": { "playlistItemData": { "playlistSetVideoId": "S2", "videoId": "v2" } } },
            { "musicResponsiveListItemRenderer": { "playlistItemData": { "playlistSetVideoId": "S3", "videoId": "v1" } } },
        ]});
        let mut out = vec![];
        set_video_ids(&v, "v1", &mut out);
        assert_eq!(out, vec!["S1", "S3"]);
    }
}

pub fn timed_lines(v: &Value) -> Vec<(u64, String)> {
    let mut lines = Vec::new();
    walk(v, &mut |m| {
        let Some(rows) = m.get("timedLyricsData").and_then(|v| v.as_array()) else { return };
        for row in rows.iter().take(4096) {
            let Some(start) = row.pointer("/cueRange/startTimeMilliseconds") else { continue };
            if let (Some(t), Some(s)) = (start.as_u64().or_else(|| start.as_str()?.parse().ok()), row["lyricLine"].as_str()) {
                if lines.len() < 4096 { lines.push((t, s.to_owned())); }
            }
        }
    });
    lines.sort_by_key(|l| l.0);
    lines
}

#[test]
fn timed_lines_ignore_missing_timestamps() {
    let v = serde_json::json!({"timedLyricsData":[{"cueRange":{"startTimeMilliseconds":"170"},"lyricLine":"test"},{}]});
    assert_eq!(timed_lines(&v), vec![(170, "test".into())]);
}
