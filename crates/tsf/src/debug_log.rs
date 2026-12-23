use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 512 * 1024;

static ENABLED: OnceLock<bool> = OnceLock::new();

pub fn is_enabled() -> bool {
    enabled()
}

pub fn log(message: &str) {
    if !enabled() {
        return;
    }
    let Some(local) = env::var_os("LOCALAPPDATA") else {
        return;
    };
    let directory = PathBuf::from(local).join("rime-shift-ime");
    let _ = fs::create_dir_all(&directory);
    let path = directory.join("tsf-debug.log");
    if let Ok(metadata) = fs::metadata(&path) {
        if metadata.len() > MAX_LOG_BYTES {
            let _ = fs::remove_file(&path);
        }
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let _ = writeln!(file, "{millis} pid={} {message}", std::process::id());
}

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        let Some(local) = env::var_os("LOCALAPPDATA") else {
            return false;
        };
        PathBuf::from(local)
            .join("rime-shift-ime")
            .join("tsf-debug.enabled")
            .is_file()
    })
}
