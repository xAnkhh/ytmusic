//! Checksum file parsing and SHA-256 helpers.

use sha2::{Digest, Sha256};

/// yt-dlp's `SHA2-256SUMS`: lines of `<hex>  <filename>`.
pub fn parse_sha256sums(text: &str, file: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hash = it.next()?;
        let name = it.next()?.trim_start_matches('*');
        (name == file && hash.len() == 64).then(|| hash.to_ascii_lowercase())
    })
}

/// Deno's `*.sha256sum` files are PowerShell `Get-FileHash` output:
/// `Algorithm : SHA256` / `Hash      : <HEX>` / `Path      : ...`.
pub fn parse_powershell_hash(text: &str) -> Option<String> {
    let algo_ok = text.lines().any(|l| {
        let mut p = l.splitn(2, ':');
        p.next().map(str::trim) == Some("Algorithm") && p.next().map(str::trim) == Some("SHA256")
    });
    if !algo_ok {
        return None;
    }
    text.lines().find_map(|l| {
        let mut p = l.splitn(2, ':');
        if p.next()?.trim() != "Hash" {
            return None;
        }
        let h = p.next()?.trim();
        (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
    })
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(to_hex(&h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_file() {
        let t = "ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5  yt-dlp.exe\n\
                 f5b1b60670e58b85079603c2c86e4a55ca71f50247061322ed7eec193dd65ea5  yt-dlp_win.zip\n";
        assert_eq!(parse_sha256sums(t, "yt-dlp.exe").unwrap(), "ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5");
        assert!(parse_sha256sums(t, "yt-dlp").is_none());
    }

    #[test]
    fn powershell_hash() {
        let t = "\r\nAlgorithm : SHA256\r\nHash      : CBA84B26E0DF5AE7F74FC66B86A95B866872A86292EBD84FA1E959927EDD93BF\r\nPath      : C:\\a\\deno\\deno\\target\\release\\deno-x86_64-pc-windows-msvc.zip\r\n";
        assert_eq!(parse_powershell_hash(t).unwrap(), "cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf");
        assert!(parse_powershell_hash("Algorithm : MD5\nHash : ABC").is_none());
    }

    #[test]
    fn hashes_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
