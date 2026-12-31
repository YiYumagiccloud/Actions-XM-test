//! 零依赖日志：始终转发到 ReShade 日志，开启 Logging 后同时追加写入
//! `EldenRingContactShadow.log`（与 addon 同目录）。

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::reshade;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static LOGGING: AtomicU64 = AtomicU64::new(0);
static ADDON_MODULE: AtomicUsize = AtomicUsize::new(0);

pub fn init(path: &Path, enabled: bool, module: *mut c_void) {
    let _ = LOG_PATH.set(path.to_path_buf());
    set_enabled(enabled);
    ADDON_MODULE.store(module as usize, Ordering::Relaxed);
}

pub fn set_enabled(enabled: bool) {
    LOGGING.store(u64::from(enabled), Ordering::Relaxed);
}

/// 诊断用：把游戏原始的像素着色器字节码一次性写到 `ECS_dump/<name>.dxbc`，
/// 方便离线反汇编原版 AO / 光照着色器的资源绑定与常量含义。仅在 Logging 开启时生效。
pub fn dump_shader(name: &str, bytes: &[u8]) {
    if LOGGING.load(Ordering::Relaxed) == 0 || name.is_empty() || name == "?" {
        return;
    }
    let interesting = name.starts_with("ScreenSpaceAO2")
        || name.starts_with("GXLightAcc_")
        || name.starts_with("GXLightDeferredAO");
    if !interesting {
        return;
    }
    let Some(path) = LOG_PATH.get() else { return };
    let dir = path.parent().unwrap_or(Path::new(".")).join("ECS_dump");
    let file = dir.join(format!("{}.dxbc", name.replace(['/', '\\', ':'], "_")));
    if file.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, bytes);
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
