//! Audio format description and selection.
//!
//! Preference: 774 (Opus ~256) > 141 (AAC 256) > 251 (Opus ~160) > 140 (AAC 128),
//! then the low-bitrate ones. DRC variants (dynamic-range-compressed = processed audio) are
//! never chosen.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    Opus,
    Aac,
    Other(String),
}

impl Codec {
    /// From a MIME type such as `audio/webm; codecs="opus"` or `audio/mp4; codecs="mp4a.40.2"`.
    pub fn from_mime(mime: &str) -> Self {
        let m = mime.to_ascii_lowercase();
        if m.contains("opus") {
            Codec::Opus
        } else if m.contains("mp4a") {
            Codec::Aac
        } else {
            Codec::Other(mime.split(';').next().unwrap_or(mime).trim().to_string())
        }
    }

    /// From a yt-dlp `acodec` value such as `opus` or `mp4a.40.2`.
    pub fn from_acodec(acodec: &str) -> Self {
        let a = acodec.to_ascii_lowercase();
        if a.starts_with("opus") {
            Codec::Opus
        } else if a.starts_with("mp4a") || a == "aac" {
            Codec::Aac
        } else {
            Codec::Other(acodec.to_string())
        }
    }
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Codec::Opus => f.write_str("Opus"),
            Codec::Aac => f.write_str("AAC"),
            Codec::Other(s) => f.write_str(s),
        }
    }
}

/// Quality tiers used by the quality guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Tier {
    /// Below 251/140 (e.g. 250, 249, 139).
    Low,
    /// 251 (Opus ~130-160) / 140 (AAC 128): the most a free account gets.
    Standard,
    /// 774 (Opus ~256) / 141 (AAC 256): Premium.
    High,
}

pub fn tier_of(itag: u32) -> Tier {
    match itag {
        774 | 141 => Tier::High,
        251 | 140 => Tier::Standard,
        _ => Tier::Low,
    }
}

/// Lower is better.
pub fn preference(itag: u32) -> u32 {
    match itag {
        774 => 0,
        141 => 1,
        251 => 2,
        140 => 3,
        250 => 4,
        249 => 5,
        139 => 6,
        _ => 100,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioFormat {
    pub itag: u32,
    pub codec: Codec,
    pub mime: String,
    /// Average bitrate if known, else peak bitrate, in bits/s.
    pub bitrate_bps: u64,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub content_length: Option<u64>,
    /// Dynamic-range-compressed variant (YouTube's "stable volume" processing).
    pub drc: bool,
    /// Track length if the resolver reported it (WebM files often don't carry one).
    #[serde(default)]
    pub duration_secs: Option<f64>,
}

impl AudioFormat {
    pub fn tier(&self) -> Tier {
        tier_of(self.itag)
    }

    /// e.g. "Opus 268 kbps 48 kHz (itag 774)"
    pub fn describe(&self) -> String {
        let sr = self.sample_rate.map(|r| format!(" {:.1} kHz", r as f64 / 1000.0)).unwrap_or_default();
        format!("{} {} kbps{} (itag {})", self.codec, self.bitrate_bps / 1000, sr, self.itag)
    }

    /// Sort key: lower is better.
    fn key(&self) -> (u32, std::cmp::Reverse<u64>) {
        (preference(self.itag), std::cmp::Reverse(self.bitrate_bps))
    }
}

/// Best non-DRC format by our preference order (ties broken by higher bitrate).
pub fn pick_best(formats: &[AudioFormat]) -> Option<&AudioFormat> {
    formats.iter().filter(|f| !f.drc).min_by_key(|f| f.key())
}

/// Is `a` a better result than `b`?
pub fn better(a: &AudioFormat, b: &AudioFormat) -> bool {
    a.key() < b.key()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(itag: u32, kbps: u64, drc: bool) -> AudioFormat {
        AudioFormat {
            itag,
            codec: if [774, 251, 250, 249].contains(&itag) { Codec::Opus } else { Codec::Aac },
            mime: String::new(),
            bitrate_bps: kbps * 1000,
            sample_rate: None,
            channels: Some(2),
            content_length: None,
            drc,
            duration_secs: None,
        }
    }

    #[test]
    fn premium_picks_774() {
        let v = vec![f(140, 129, false), f(251, 134, false), f(141, 257, false), f(774, 268, false)];
        assert_eq!(pick_best(&v).unwrap().itag, 774);
    }

    #[test]
    fn falls_back_through_order() {
        assert_eq!(pick_best(&[f(140, 129, false), f(141, 257, false)]).unwrap().itag, 141);
        assert_eq!(pick_best(&[f(140, 129, false), f(251, 134, false)]).unwrap().itag, 251);
        assert_eq!(pick_best(&[f(139, 48, false), f(140, 129, false), f(249, 51, false)]).unwrap().itag, 140);
        assert_eq!(pick_best(&[f(139, 48, false), f(249, 51, false)]).unwrap().itag, 249);
    }

    #[test]
    fn never_picks_drc() {
        let v = vec![f(774, 268, true), f(251, 134, false)];
        assert_eq!(pick_best(&v).unwrap().itag, 251);
        assert!(pick_best(&[f(251, 134, true)]).is_none());
    }

    #[test]
    fn unknown_itags_rank_last_by_bitrate() {
        let v = vec![f(600, 34, false), f(599, 30, false), f(9999, 300, false)];
        assert_eq!(pick_best(&v).unwrap().itag, 9999);
    }

    #[test]
    fn tiers() {
        assert_eq!(tier_of(774), Tier::High);
        assert_eq!(tier_of(141), Tier::High);
        assert_eq!(tier_of(251), Tier::Standard);
        assert_eq!(tier_of(140), Tier::Standard);
        assert_eq!(tier_of(249), Tier::Low);
        assert!(Tier::High > Tier::Standard && Tier::Standard > Tier::Low);
    }

    #[test]
    fn codecs() {
        assert_eq!(Codec::from_mime(r#"audio/webm; codecs="opus""#), Codec::Opus);
        assert_eq!(Codec::from_mime(r#"audio/mp4; codecs="mp4a.40.2""#), Codec::Aac);
        assert_eq!(Codec::from_acodec("mp4a.40.5"), Codec::Aac);
        assert_eq!(Codec::from_acodec("opus"), Codec::Opus);
    }
}
