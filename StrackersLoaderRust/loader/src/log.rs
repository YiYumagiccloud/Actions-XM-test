//! 日志系统 + 与 Stracker's Loader 原版兼容的导出符号

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::win32::*;

/// 导出：?MinLogLevel@loader@@3W4LogLevel@1@A
/// 原版 loader.h 枚举：DEBUG = 0, INFO = 1, WARN = 2, ERR = 3
/// 默认 3（ERR），即只输出 ERROR
#[export_name = "?MinLogLevel@loader@@3W4LogLevel@1@A"]
pub static mut MIN_LOG_LEVEL: i32 = 3;

pub const LEVEL_DEBUG: i32 = 0;
pub const LEVEL_INFO: i32 = 1;
pub const LEVEL_WARNING: i32 = 2;
pub const LEVEL_ERROR: i32 = 3;

#[cfg(not(target_env = "msvc"))]
const LOG_OBJECT_SIZE: usize = 0x100;

pub struct LogConfig {
    pub logcmd: bool,
    pub logfile: bool,
}

static CONFIG: OnceLock<LogConfig> = OnceLock::new();
static CONSOLE: OnceLock<usize> = OnceLock::new();

pub fn log_level_from_str(s: &str) -> i32 {
    match s.to_ascii_uppercase().as_str() {
        "DEBUG" | "TRACE" | "ALL" => LEVEL_DEBUG,
        "INFO" => LEVEL_INFO,
        "WARNING" | "WARN" => LEVEL_WARNING,
        "ERROR" => LEVEL_ERROR,
        "NONE" | "OFF" | "FATAL" => 4,
        "0" => LEVEL_DEBUG,
        "1" => LEVEL_INFO,
        "2" => LEVEL_WARNING,
        "3" => LEVEL_ERROR,
        _ => LEVEL_ERROR,
    }
}

pub fn init_config(level_str: &str, logcmd: bool, logfile: bool) {
    let min_level = log_level_from_str(level_str);
    unsafe {
        MIN_LOG_LEVEL = min_level;
    }
    let _ = CONFIG.set(LogConfig { logcmd, logfile });
}

fn config() -> Option<&'static LogConfig> {
    CONFIG.get()
}

fn get_console() -> HANDLE {
    let h = *CONSOLE.get_or_init(|| unsafe {
        AllocConsole();
        SetConsoleTitleA(c"Stracker's Loader".as_ptr());
        GetStdHandle(STD_OUTPUT_HANDLE as u32) as usize
    });
    h as HANDLE
}

fn write_console(handle: HANDLE, data: &[u8]) {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE as HANDLE {
        return;
    }
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(
            handle,
            data.as_ptr() as *const c_void,
            data.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
    }
}

fn write_log_file(data: &[u8]) {
    unsafe {
        let h = CreateFileW(
            wide("loader.log").as_ptr(),
            FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            core::ptr::null_mut(),
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE as HANDLE {
            return;
        }
        let mut written = 0u32;
        WriteFile(
            h,
            data.as_ptr() as *const c_void,
            data.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
        CloseHandle(h);
    }
}

fn timestamp() -> [u8; 8] {
    let mut st: SYSTEMTIME = unsafe { core::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    // "HH:MM:SS"
    [
        b'0' + (st.wHour / 10) as u8,
        b'0' + (st.wHour % 10) as u8,
        b':',
        b'0' + (st.wMinute / 10) as u8,
        b'0' + (st.wMinute % 10) as u8,
        b':',
        b'0' + (st.wSecond / 10) as u8,
        b'0' + (st.wSecond % 10) as u8,
    ]
}

/// 输出一条日志，格式与颜色与原版一致：
///   "[ HH:MM:SS ] <msg>"
pub fn log_msg(level: i32, msg: &str) {
    let min_level = unsafe { MIN_LOG_LEVEL };
    if level < min_level {
        return;
    }
    let cfg = config();
    let logcmd = cfg.map(|c| c.logcmd).unwrap_or(false);
    let logfile = cfg.map(|c| c.logfile).unwrap_or(false);
    if !logcmd && !logfile {
        return;
    }

    let time = timestamp();
    let mut prefix = [0u8; 12];
    prefix[0] = b'[';
    prefix[1] = b' ';
    prefix[2..10].copy_from_slice(&time);
    prefix[10] = b' ';
    prefix[11] = b']';

    if logfile {
        let mut line = Vec::with_capacity(14 + msg.len() + 2);
        line.extend_from_slice(&prefix);
        line.extend_from_slice(b" ");
        line.extend_from_slice(msg.as_bytes());
        line.extend_from_slice(b"\r\n");
        write_log_file(&line);
    }

    if logcmd {
        let h = get_console();
        if !h.is_null() && h != INVALID_HANDLE_VALUE as HANDLE {
            unsafe { SetConsoleTextAttribute(h, 2) }; // 绿色
            write_console(h, &prefix);
            write_console(h, b" ");
            let color = match level {
                LEVEL_DEBUG | LEVEL_INFO => 2,
                LEVEL_WARNING => 15,
                LEVEL_ERROR => 12,
                _ => 2,
            };
            unsafe { SetConsoleTextAttribute(h, color) };
            write_console(h, msg.as_bytes());
            write_console(h, b"\r\n");
            unsafe { SetConsoleTextAttribute(h, 0) };
        }
    }
}

/// 由 logabi.cpp 的 LOG::~LOG() 调用，把插件的流输出交给 Rust 日志系统。
#[no_mangle]
pub unsafe extern "C" fn loader_rust_log(level: i32, message: *const std::ffi::c_char) {
    if message.is_null() {
        return;
    }
    let text = std::ffi::CStr::from_ptr(message).to_string_lossy();
    log_msg(level, &text);
}

/// 非 MSVC 目标（本地 GNU 交叉编译校验用）的安全桩。
/// 真正的 MSVC 构建由 loader/logabi.cpp 导出这两个符号，以保证插件的
/// std::stringstream ABI 完全兼容。
#[cfg(not(target_env = "msvc"))]
#[export_name = "??0LOG@loader@@QEAA@W4LogLevel@1@@Z"]
pub unsafe extern "C" fn log_ctor(this: *mut u8, level: i32) {
    if this.is_null() {
        return;
    }
    core::ptr::write_bytes(this, 0, LOG_OBJECT_SIZE);
    core::ptr::write(this.add(0xF8) as *mut i32, level);
}

#[cfg(not(target_env = "msvc"))]
#[export_name = "??1LOG@loader@@QEAA@XZ"]
pub unsafe extern "C" fn log_dtor(_this: *mut u8) {}
