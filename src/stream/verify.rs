//! URL verification.
//!
//! Without a required PO token, Google's media servers answer 403 to any Range request whose
//! END lies beyond a limit somewhere between 1 MiB + 4 KiB and 2 MiB, while requests ending
//! below it succeed (measured 2026-12-07 with `ytm-dev cutoff`: a fresh request for
//! 1 MiB+1..1 MiB+4 KiB → 206; for 0..2 MiB, 1..2 MiB, 3 MiB..3 MiB+4 KiB → 403; VISIONOS: all 206).
//! So we probe the LAST 4 KiB of the file: that range ends past the limit for any track long
//! enough for the limit to matter.

use super::resolver::{ResolveError, ResolvedStream};

const PROBE_LEN: u64 = 4096;
/// Used when the length is unknown: well past the limit (a 416 means the file is shorter
/// than this, in which case the limit cannot bite either).
const BLIND_PROBE_START: u64 = 3 << 20;

/// Byte range to probe for a stream of `len` bytes (None if unknown).
pub fn probe_range(len: Option<u64>) -> (u64, u64) {
    match len {
        Some(l) if l > PROBE_LEN => (l - PROBE_LEN, l - 1),
        Some(l) => (0, l.saturating_sub(1)),
        None => (BLIND_PROBE_START, BLIND_PROBE_START + PROBE_LEN - 1),
    }
}

pub async fn verify(http: &reqwest::Client, s: &ResolvedStream) -> Result<(), ResolveError> {
    let len = s.format.content_length;
    let (a, b) = probe_range(len);
    let mut req = http.get(&s.url).header("Range", format!("bytes={a}-{b}"));
    for (k, v) in &s.headers {
        req = req.header(k, v);
    }
    let r = req.send().await.map_err(|e| ResolveError::Network(format!("verify: {e}")))?;
    let status = r.status().as_u16();
    let ok = status == 206 || status == 200 || (status == 416 && len.is_none());
    if ok {
        // Drain the small body so the connection can be reused.
        let _ = r.bytes().await;
        Ok(())
    } else {
        Err(ResolveError::Forbidden { status, detail: format!("probing bytes {a}-{b}") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges() {
        assert_eq!(probe_range(Some(6_000_000)), (6_000_000 - 4096, 5_999_999));
        assert_eq!(probe_range(Some(500_000)), (500_000 - 4096, 499_999));
        assert_eq!(probe_range(Some(100)), (0, 99));
        assert_eq!(probe_range(None), (3 << 20, (3 << 20) + 4095));
    }
}
