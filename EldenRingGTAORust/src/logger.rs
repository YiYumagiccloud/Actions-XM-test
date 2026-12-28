//! Dependency-free append-only logger.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

static LOG_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
static LOGGING: AtomicU64 = AtomicU64::new(0);

pub fn init(path: &Path, enabled: bool) {
    let _ = LOG_PATH.set(path.to_path_buf());
    LOGGING.store(u64::from(enabled), Ordering::Relaxed);
}

pub fn log(msg: &str) {
    if LOGGING.load(Ordering::Relaxed) == 0 {
        return;
    }
    let Some(path) = LOG_PATH.get() else { return };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "{}", msg);
}
