//! Log file in the local data folder (`logs/ytmusic.log`, one rotated copy).

pub fn init_logging() {
    let dir = crate::paths::local_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("ytmusic.log");
    // Keep one previous log; start fresh when the current one is over 5 MB.
    if std::fs::metadata(&path).map(|m| m.len() > 5 << 20).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("ytmusic.old.log"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn,ytmusic=info".into());
    match file {
        Ok(f) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_target(false)
                .with_writer(std::sync::Mutex::new(f))
                .try_init();
        }
        Err(_) => {
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        }
    }
}
