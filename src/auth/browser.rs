//! Which browser to sign in with: the Windows default browser, classified as Chromium- or
//! Firefox-family. Edge is used only when the default
//! can't be identified or isn't supported.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Family {
    Chromium,
    Firefox,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    pub exe: PathBuf,
    /// Short id, also the profile folder name ("brave", "firefox", ...).
    pub id: String,
    /// Display name ("Brave").
    pub name: String,
    pub family: Family,
}

impl Browser {
    /// `%LOCALAPPDATA%\ytmusic\login-profile\<id>`: the dedicated profile that *is* the login.
    pub fn profile_dir(&self) -> PathBuf {
        profiles_root().join(&self.id)
    }

    /// File the browser holds while it runs with that profile.
    pub fn lock_file(&self) -> PathBuf {
        match self.family {
            Family::Chromium => self.profile_dir().join("lockfile"),
            Family::Firefox => self.profile_dir().join("parent.lock"),
        }
    }
}

pub fn profiles_root() -> PathBuf {
    crate::paths::local_dir().join("login-profile")
}

/// Classify a browser by executable name (and ProgId for Opera's launcher).
pub fn classify(exe: &Path, prog_id: &str) -> Option<(&'static str, &'static str, Family)> {
    let file = exe.file_name()?.to_str()?.to_ascii_lowercase();
    let pid = prog_id.to_ascii_lowercase();
    Some(match file.as_str() {
        "chrome.exe" => ("chrome", "Chrome", Family::Chromium),
        "msedge.exe" => ("edge", "Edge", Family::Chromium),
        "brave.exe" => ("brave", "Brave", Family::Chromium),
        "vivaldi.exe" => ("vivaldi", "Vivaldi", Family::Chromium),
        "opera.exe" | "launcher.exe" if pid.contains("opera") => {
            if pid.contains("gx") { ("operagx", "Opera GX", Family::Chromium) } else { ("opera", "Opera", Family::Chromium) }
        }
        "chromium.exe" => ("chromium", "Chromium", Family::Chromium),
        "thorium.exe" => ("thorium", "Thorium", Family::Chromium),
        "firefox.exe" => ("firefox", "Firefox", Family::Firefox),
        "librewolf.exe" => ("librewolf", "LibreWolf", Family::Firefox),
        "waterfox.exe" => ("waterfox", "Waterfox", Family::Firefox),
        "zen.exe" => ("zen", "Zen", Family::Firefox),
        "floorp.exe" => ("floorp", "Floorp", Family::Firefox),
        _ => return None,
    })
}

/// Executable path from a shell `open` command line.
pub fn exe_from_command(cmd: &str) -> PathBuf {
    let cmd = cmd.trim();
    let exe = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        // Unquoted: take up to ".exe" so paths with spaces still work.
        match cmd.to_ascii_lowercase().find(".exe") {
            Some(i) => &cmd[..i + 4],
            None => cmd.split_whitespace().next().unwrap_or(""),
        }
    };
    PathBuf::from(exe)
}

#[cfg(windows)]
pub fn default_browser() -> Result<Browser, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let base = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https";
    // Newer Windows 11 builds keep the choice in UserChoiceLatest\ProgId (value "ProgId");
    // older ones in UserChoice (value "ProgId").
    let prog_id: String = hkcu
        .open_subkey(format!(r"{base}\UserChoiceLatest\ProgId"))
        .and_then(|k| k.get_value("ProgId"))
        .or_else(|_| hkcu.open_subkey(format!(r"{base}\UserChoice")).and_then(|k| k.get_value("ProgId")))
        .map_err(|e| format!("no https UserChoice: {e}"))?;
    let cmd: String = RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(format!(r"{prog_id}\shell\open\command"))
        .and_then(|k| k.get_value(""))
        .map_err(|e| format!("no open command for {prog_id}: {e}"))?;
    let exe = exe_from_command(&cmd);
    let (id, name, family) = classify(&exe, &prog_id).ok_or_else(|| format!("unsupported default browser: {} ({prog_id})", exe.display()))?;
    if !exe.exists() {
        return Err(format!("default browser not found at {}", exe.display()));
    }
    Ok(Browser { exe, id: id.into(), name: name.into(), family })
}

#[cfg(not(windows))]
pub fn default_browser() -> Result<Browser, String> {
    Err("default-browser detection is only implemented on Windows".into())
}

/// Edge: always installed on Windows 11. Used only when the default isn't usable.
pub fn edge() -> Option<Browser> {
    let candidates = [
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        std::env::var_os("ProgramFiles").map(PathBuf::from),
    ];
    candidates.into_iter().flatten().map(|p| p.join(r"Microsoft\Edge\Application\msedge.exe")).find(|p| p.exists()).map(|exe| Browser {
        exe,
        id: "edge".into(),
        name: "Edge".into(),
        family: Family::Chromium,
    })
}

/// The browser remembered from the last sign-in (refreshes must use the same profile).
/// Without a record (signed in by an older build), the default browser is used if its
/// dedicated profile exists.
pub fn remembered() -> Option<Browser> {
    if let Some(b) = std::fs::read(remembered_path()).ok().and_then(|d| serde_json::from_slice::<Browser>(&d).ok()) {
        return (b.exe.exists() && b.profile_dir().exists()).then_some(b);
    }
    let b = default_browser().ok().or_else(edge)?;
    if b.profile_dir().exists() {
        remember(&b);
        Some(b)
    } else {
        None
    }
}

pub fn remember(b: &Browser) {
    let _ = std::fs::create_dir_all(crate::paths::auth_dir());
    let _ = std::fs::write(remembered_path(), serde_json::to_vec(b).unwrap_or_default());
}

pub fn forget() {
    let _ = std::fs::remove_file(remembered_path());
}

fn remembered_path() -> PathBuf {
    crate::paths::auth_dir().join("browser.json")
}

/// Chromium's major version, from the version-named folder next to the exe
/// (e.g. Application\158.1.100.62). Used to send a normal (non-"Headless") UA.
pub fn chromium_major(exe: &Path) -> Option<u32> {
    std::fs::read_dir(exe.parent()?)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| {
            let parts: Vec<_> = n.split('.').collect();
            (parts.len() == 4 && parts.iter().all(|p| p.parse::<u32>().is_ok())).then(|| parts[0].parse().ok()).flatten()
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_paths() {
        assert_eq!(
            exe_from_command(r#""C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe" --single-argument %1"#),
            PathBuf::from(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe")
        );
        assert_eq!(
            exe_from_command(r#"C:\Program Files\Mozilla Firefox\firefox.exe -osint -url "%1""#),
            PathBuf::from(r"C:\Program Files\Mozilla Firefox\firefox.exe")
        );
    }

    #[test]
    fn classifies() {
        assert_eq!(classify(Path::new(r"C:\x\brave.exe"), "BraveHTML.ABC").map(|c| c.2), Some(Family::Chromium));
        assert_eq!(classify(Path::new(r"C:\x\firefox.exe"), "FirefoxURL-308046B0AF4A39CB").map(|c| c.0), Some("firefox"));
        assert_eq!(classify(Path::new(r"C:\x\launcher.exe"), "OperaGXStable").map(|c| c.0), Some("operagx"));
        assert_eq!(classify(Path::new(r"C:\x\launcher.exe"), "Something"), None);
        assert_eq!(classify(Path::new(r"C:\x\iexplore.exe"), "IE.HTTP"), None);
    }
}
