//! Ties a tool's whole process tree to a handle. yt-dlp.exe runs itself a second time, so killing
//! the process we started leaves the one doing the work.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::*;

/// Dropping it, or this program ending in any way, kills every process in it.
pub struct Job(HANDLE);

// SAFETY: a kernel handle is not tied to a thread, and it is only closed once, in `drop`.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// Call right after spawning; processes the child starts from then on belong to the job too.
    pub fn assign(child: &tokio::process::Child) -> std::io::Result<Self> {
        let process = child.raw_handle().ok_or_else(|| std::io::Error::other("process already ended"))?;
        // SAFETY: `info` is a valid, zeroed struct of the size passed; `process` is open while
        // `child` is borrowed.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let job = Self(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&raw const info).cast(), size) == 0
                || AssignProcessToJobObject(handle, process as HANDLE) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    #[test]
    fn dropping_the_job_kills_grandchildren() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            // cmd starts ping, which holds the pipe open: it closes only when ping is gone too.
            let mut cmd = crate::tools::hidden_command(std::path::Path::new("cmd.exe"));
            cmd.args(["/C", "ping -n 30 127.0.0.1"]).stdout(std::process::Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            let job = super::Job::assign(&child).unwrap();
            let mut out = child.stdout.take().unwrap();
            tokio::time::sleep(Duration::from_millis(700)).await;
            drop(job);
            let t = Instant::now();
            let mut all = Vec::new();
            let read = tokio::io::AsyncReadExt::read_to_end(&mut out, &mut all);
            tokio::time::timeout(Duration::from_secs(10), read).await.expect("ping still running").unwrap();
            assert!(!all.is_empty() && t.elapsed() < Duration::from_secs(10));
        });
    }
}
