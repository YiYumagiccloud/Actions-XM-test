//! Dependency-free append-only logger: writes to ERRE.log and forwards
//! to ReShade's own log so hits are visible in ReShade.log as well.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::reshade;

static LOG_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
static LOGGING: AtomicU64 = AtomicU64::new(0);
static ADDON_MODULE: AtomicUsize = AtomicUsize::new(0);
/// 插件（addon）所在目录；原版 AO 着色器转储直接写在这里，不依赖子目录创建权限。
static ADDON_DIR: OnceLock<std::sync::Mutex<PathBuf>> = OnceLock::new();

pub fn init(path: &Path, enabled: bool, module: *mut c_void) {
    let _ = LOG_PATH.set(path.to_path_buf());
    if let Some(parent) = path.parent() {
        let dir = ADDON_DIR.get_or_init(|| std::sync::Mutex::new(parent.to_path_buf()));
        if let Ok(mut guard) = dir.lock() {
            *guard = parent.to_path_buf();
        }
    }
    LOGGING.store(u64::from(enabled), Ordering::Relaxed);
    ADDON_MODULE.store(module as usize, Ordering::Relaxed);
}

pub fn addon_dir() -> Option<PathBuf> {
    ADDON_DIR
        .get()
        .and_then(|d| d.lock().ok().map(|g| g.clone()))
}

/// 诊断用：把游戏**原始的** AO 像素着色器字节码一次性写到插件目录的
/// `ERRE_AO_<name>.dxbc`。不受 Logging 开关影响（文件很小），无论成功失败
/// 都会记一条日志，方便确认是否真的写出。
pub fn dump_shader(name: &str, bytes: &[u8]) {
    if name.is_empty() {
        return;
    }
    let Some(dir) = addon_dir() else { return };
    let dir = dir.as_path();
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file = dir.join(format!("ERRE_AO_{}.dxbc", safe));
    if file.exists() {
        return;
    }
    match std::fs::write(&file, bytes) {
        Ok(_) => log(&format!(
            "[ERRE] dumped original shader {} ({} bytes) -> {}",
            name,
            bytes.len(),
            file.display()
        )),
        Err(e) => log(&format!(
            "[ERRE] DUMP FAILED {} -> {}: {}",
            name,
            file.display(),
            e
        )),
    }
}

pub fn log(msg: &str) {
    reshade::log_message(ADDON_MODULE.load(Ordering::Relaxed) as *mut c_void, msg);
    if LOGGING.load(Ordering::Relaxed) == 0 {
        return;
    }
    let Some(path) = LOG_PATH.get() else { return };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "{}", msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_writes_original_shader_next_to_addon() {
        let dir = std::env::temp_dir().join("erre_dump_test");
        let _ = std::fs::create_dir_all(&dir);
        let log = dir.join("ERRE.log");
        let out = dir.join("ERRE_AO_ScreenSpaceAO2_WithNormal.dxbc");
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&out);
        init(&log, true, std::ptr::null_mut());
        dump_shader("ScreenSpaceAO2_WithNormal", b"DXBCtest");
        assert_eq!(std::fs::read(&out).unwrap(), b"DXBCtest");
        assert!(std::fs::read_to_string(&log)
            .unwrap()
            .contains("dumped original shader ScreenSpaceAO2_WithNormal"));
    }
}
