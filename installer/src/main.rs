//! ytmusic-setup.exe: installs ytmusic for the current Windows user (no admin rights).
//!
//! - Copies the embedded ytmusic.exe to `%LOCALAPPDATA%\Programs\ytmusic`.
//! - Start Menu + desktop shortcuts.
//! - An entry in Settings > Apps > Installed apps (HKCU uninstall key) that runs
//!   `uninstall.exe --uninstall` (a copy of this program).
//!
//! Running a newer setup over an existing install updates it in place; the user's sign-in,
//! settings and caches (in `%LOCALAPPDATA%\ytmusic` / `%APPDATA%\ytmusic`) are untouched.
//!
//! `--silent`: no dialogs (install/update without asking, don't start the app; uninstall keeps
//! the user's data). Exit code 1 on failure.
//! `--update --pid <n> [--relaunch]`: used by the app's updater. Silent; waits for process <n> to
//! end, never closes a running copy, and leaves deleted shortcuts deleted. Errors go to
//! `%LOCALAPPDATA%\ytmusic\logs\update.log`.
//! `YTMUSIC_SETUP_TEST_DIR=<dir>` (tests only): the install folder and shortcuts go under
//! `<dir>`, the uninstall entry is written to `<dir>\registry.txt` instead of the registry,
//! running copies of the app are left alone and user data is never deleted.

#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{GUID, HSTRING, Interface};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// The app, embedded at build time (build-installer.ps1 sets YTMUSIC_EXE).
static APP: &[u8] = include_bytes!(env!("YTMUSIC_EXE"));
const VERSION: &str = match option_env!("YTMUSIC_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const TITLE: &str = "ytmusic setup";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ytmusic";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn silent() -> bool {
    std::env::args().any(|a| a == "--silent" || a == "/S" || a == "--update")
}

fn test_dir() -> Option<PathBuf> {
    std::env::var_os("YTMUSIC_SETUP_TEST_DIR").map(PathBuf::from)
}

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn main() {
    if flag("--update") {
        std::process::exit(run_update());
    }
    let uninstall = std::env::args().any(|a| a == "--uninstall");
    let r = if uninstall { run_uninstall() } else { run_install() };
    if let Err(e) = r {
        msg(&format!("Something went wrong:\n\n{e}"), MB_OK | MB_ICONERROR);
        std::process::exit(1);
    }
}

fn msg(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    if silent() {
        return false;
    }
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(TITLE), style) == IDYES }
}

/// Yes/No question. Silent mode answers `default`.
fn ask(text: &str, default: bool) -> bool {
    if silent() {
        return default;
    }
    msg(text, MB_YESNO | MB_ICONQUESTION)
}

fn install_dir() -> PathBuf {
    if let Some(t) = test_dir() {
        return t.join("Programs").join("ytmusic");
    }
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("Programs").join("ytmusic")
}

fn known_folder(id: &GUID) -> Result<PathBuf, String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| format!("folder lookup: {e}"))?;
        let s = p.to_string().map_err(|e| format!("folder path: {e}"));
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn shortcut_paths() -> Result<[PathBuf; 2], String> {
    if let Some(t) = test_dir() {
        return Ok([t.join("StartMenu").join("ytmusic.lnk"), t.join("Desktop").join("ytmusic.lnk")]);
    }
    Ok([known_folder(&FOLDERID_Programs)?.join("ytmusic.lnk"), known_folder(&FOLDERID_Desktop)?.join("ytmusic.lnk")])
}

fn run_update() -> i32 {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::{CreateMutexW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    let pid = std::env::args().skip_while(|a| a != "--pid").nth(1).and_then(|p| p.parse().ok());
    // SAFETY: plain handle calls; each handle is used and closed here.
    let result = unsafe {
        // No such process means it has ended already.
        if let Some(h) = pid.and_then(|p| OpenProcess(PROCESS_SYNCHRONIZE, false, p).ok()) {
            WaitForSingleObject(h, 60_000);
            let _ = CloseHandle(h);
        }
        // The app's own single-instance name: a copy started now waits for us, and if one is
        // already open we leave it alone. The next exit tries again.
        let name = match test_dir() {
            Some(t) => HSTRING::from(format!("Local\\{}", t.file_name().unwrap_or_default().to_string_lossy())),
            None => HSTRING::from("Local\\ytmusic-single-instance"),
        };
        match CreateMutexW(None, false, &name) {
            Ok(h) if GetLastError() == ERROR_ALREADY_EXISTS => {
                let _ = CloseHandle(h);
                return 2;
            }
            Ok(h) => {
                let r = run_install();
                let _ = CloseHandle(h);
                r
            }
            Err(e) => Err(format!("mutex: {e}")),
        }
    };
    if let Err(e) = &result {
        log_error(e);
    }
    let exe = install_dir().join("ytmusic.exe");
    if flag("--relaunch") && test_dir().is_none() {
        let _ = Command::new(&exe).current_dir(install_dir()).spawn();
    }
    result.is_err() as i32
}

fn log_error(e: &str) {
    use std::io::Write;
    let base = test_dir().or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("ytmusic").join("logs")));
    if let Some(dir) = base {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("update.log")) {
            let _ = writeln!(f, "update to {VERSION} failed: {e}");
        }
    }
}

/// Virus scanners hold new files open for a moment.
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..20 {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    std::fs::rename(from, to)
}

/// Is a process called ytmusic.exe running? (tasklist, hidden.)
fn app_running() -> bool {
    if test_dir().is_some() {
        return false;
    }
    Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq ytmusic.exe", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("ytmusic.exe"))
        .unwrap_or(false)
}

fn close_app() {
    let _ = Command::new("taskkill").args(["/F", "/IM", "ytmusic.exe"]).creation_flags(CREATE_NO_WINDOW).status();
    std::thread::sleep(std::time::Duration::from_millis(800));
}

fn make_shortcut(lnk: &Path, target: &Path, workdir: &Path) -> Result<(), String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("shortcut: {e}"))?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| format!("shortcut: {e}"))?;
        link.SetWorkingDirectory(&HSTRING::from(workdir.as_os_str())).map_err(|e| format!("shortcut: {e}"))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(|e| format!("shortcut: {e}"))?;
        link.SetDescription(&HSTRING::from("ytmusic")).map_err(|e| format!("shortcut: {e}"))?;
        let file: IPersistFile = link.cast().map_err(|e| format!("shortcut: {e}"))?;
        if let Some(dir) = lnk.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| format!("saving {}: {e}", lnk.display()))?;
    }
    Ok(())
}

fn run_install() -> Result<(), String> {
    let dir = install_dir();
    let exe = dir.join("ytmusic.exe");
    let updating = exe.exists();
    let q = if updating {
        format!("Update ytmusic to version {VERSION}?\n\nYour sign-in, settings and cached music are kept.")
    } else {
        format!(
            "Install ytmusic {VERSION} for this Windows user?\n\nIt goes to {}\nwith Start Menu and desktop shortcuts. No admin rights are needed.",
            dir.display()
        )
    };
    if !ask(&q, true) {
        return Ok(());
    }
    if !flag("--update") && app_running() {
        if !ask("ytmusic is running. Close it and continue?", true) {
            return Ok(());
        }
        close_app();
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    // Write next to it, then swap in, so a failed write never leaves a broken exe.
    let tmp = dir.join("ytmusic.exe.new");
    std::fs::write(&tmp, APP).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    replace(&tmp, &exe).map_err(|e| format!("replacing {}: {e} (is ytmusic still running?)", exe.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninstaller = dir.join("uninstall.exe");
    if me != uninstaller {
        std::fs::copy(&me, &uninstaller).map_err(|e| format!("writing {}: {e}", uninstaller.display()))?;
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    for lnk in shortcut_paths()? {
        if flag("--update") && !lnk.exists() {
            continue;
        }
        make_shortcut(&lnk, &exe, &dir)?;
    }

    let values = [
        ("DisplayName", "ytmusic".to_string()),
        ("DisplayVersion", VERSION.to_string()),
        ("Publisher", "xAnkhh".to_string()),
        ("DisplayIcon", format!("{},0", exe.display())),
        ("InstallLocation", dir.display().to_string()),
        ("UninstallString", format!("\"{}\" --uninstall", uninstaller.display())),
        ("QuietUninstallString", format!("\"{}\" --uninstall --silent", uninstaller.display())),
    ];
    match test_dir() {
        Some(t) => {
            let text: String = values.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            std::fs::write(t.join("registry.txt"), text).map_err(|e| e.to_string())?;
        }
        None => write_uninstall_key(&values)?,
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };

    let done = if updating { "ytmusic was updated." } else { "ytmusic is installed." };
    if ask(&format!("{done}\n\nStart it now?"), false) {
        Command::new(&exe).current_dir(&dir).spawn().map_err(|e| format!("starting ytmusic: {e}"))?;
    }
    Ok(())
}

fn write_uninstall_key(values: &[(&str, String)]) -> Result<(), String> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(UNINSTALL_KEY).map_err(|e| format!("registry: {e}"))?;
    for (k, v) in values {
        key.set_value(k, v).map_err(|e| format!("registry: {e}"))?;
    }
    key.set_value("NoModify", &1u32).map_err(|e| format!("registry: {e}"))?;
    key.set_value("NoRepair", &1u32).map_err(|e| format!("registry: {e}"))?;
    key.set_value("EstimatedSize", &((APP.len() / 1024) as u32)).map_err(|e| format!("registry: {e}"))?;
    Ok(())
}

fn run_uninstall() -> Result<(), String> {
    if !ask("Remove ytmusic from this PC?", true) {
        return Ok(());
    }
    if app_running() {
        close_app();
    }
    let wipe = ask(
        "Also delete your ytmusic data on this PC?\n\nThat's the saved YouTube sign-in, settings, queue and cached music. \
         Choose No to keep them for a later reinstall.",
        false,
    );
    for lnk in shortcut_paths()? {
        let _ = std::fs::remove_file(lnk);
    }
    match test_dir() {
        Some(t) => {
            let _ = std::fs::remove_file(t.join("registry.txt"));
        }
        None => {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(UNINSTALL_KEY);
        }
    }
    let dir = install_dir();
    let _ = std::fs::remove_file(dir.join("ytmusic.exe"));
    if wipe && test_dir().is_none() {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                let _ = std::fs::remove_dir_all(PathBuf::from(base).join("ytmusic"));
            }
        }
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    msg("ytmusic was removed.", MB_OK | MB_ICONINFORMATION);
    // This program is running from the install folder: delete it after it exits.
    let _ = Command::new("cmd")
        .raw_arg(format!("/C ping -n 3 127.0.0.1 >nul & rmdir /S /Q \"{}\"", dir.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    Ok(())
}
