//! One running copy per user: two would overwrite each other's session and downloads.

use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const NAME: &str = "Local\\ytmusic-single-instance";
/// A copy that is closing (or restarting after sign-in) gets this long to finish.
const WAIT: Duration = Duration::from_secs(10);

pub struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The name exists for as long as some process holds it open, so a crash releases it.
fn claim(name: &str) -> Result<Option<Instance>, std::io::Error> {
    // SAFETY: a NUL-terminated name; the error is read before any other call.
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, wide(name).as_ptr());
        let err = GetLastError();
        if h.is_null() {
            return Err(std::io::Error::from_raw_os_error(err as i32));
        }
        let mine = Instance(h);
        Ok((err != ERROR_ALREADY_EXISTS).then_some(mine))
    }
}

/// `None`: another copy is running and its window was brought forward.
pub fn acquire() -> Option<Instance> {
    let started = Instant::now();
    loop {
        match claim(NAME) {
            Ok(Some(i)) => return Some(i),
            Ok(None) => {}
            Err(e) => {
                message(&format!("ytmusic could not start: {e}"));
                return None;
            }
        }
        if show_existing() {
            return None;
        }
        if started.elapsed() > WAIT {
            message("ytmusic is already running but isn't responding. End it in Task Manager, then start it again.");
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn message(text: &str) {
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("ytmusic").as_ptr(), MB_OK | MB_ICONINFORMATION) };
}

fn show_existing() -> bool {
    // The class is winit's; without it a folder window called "ytmusic" would match.
    // SAFETY: NUL-terminated strings; a stale window handle only makes the calls fail.
    unsafe {
        let h = FindWindowW(wide("Window Class").as_ptr(), wide("ytmusic").as_ptr());
        if h.is_null() {
            return false;
        }
        if IsIconic(h) != 0 {
            ShowWindowAsync(h, SW_RESTORE);
        } else if IsWindowVisible(h) == 0 {
            ShowWindowAsync(h, SW_SHOW);
        }
        SetForegroundWindow(h);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::claim;

    #[test]
    fn second_claim_fails_until_the_first_is_released() {
        let name = format!("Local\\ytmusic-test-{}", std::process::id());
        let first = claim(&name).unwrap().expect("free");
        assert!(claim(&name).unwrap().is_none());
        drop(first);
        assert!(claim(&name).unwrap().is_some());
    }
}
