//! Stracker's Loader — loader.dll（Rust 重写）
//!
//! 逆向自 Stracker's Loader 1982-4.0 (2024-06)，保留全部外部行为与导出 ABI：
//!   - Initialize()
//!   - ?GameVersion@loader@@3PEBDEB
//!   - ?MinLogLevel@loader@@3W4LogLevel@1@A
//!   - ??0LOG@loader@@QEAA@W4LogLevel@1@@Z
//!   - ??1LOG@loader@@QEAA@XZ
//!
//! 零外部依赖：仅调用 kernel32.dll / user32.dll。

mod json;
mod log;
mod win32;

use std::ffi::{c_char, c_void};

use json::Value;
use log::{log_msg, init_config, LEVEL_DEBUG, LEVEL_ERROR};
use win32::*;

const CONFIG_FILE: &str = "loader-config.json";
const PLUGINS_DIR: &str = "nativePC\\plugins";

/// 原版用于定位 MHW 版本字符串的 9 字节带通配位模式：
/// '0' = 该位必须为 0，'1' = 该位必须为 1，'.' = 通配
const VERSION_BIT_PATTERN: &str =
    "01001... 10001101 01001100 ..100100 00110000 01001... 10001101 01000010 11110101";

static mut GAME_VERSION_BUF: [u8; 256] = [0; 256];

/// 导出：?GameVersion@loader@@3PEBDEB
/// 初始为 "???"，成功识别游戏版本后指向检测到的版本字符串
#[export_name = "?GameVersion@loader@@3PEBDEB"]
pub static mut GAME_VERSION: *const c_char = c"???".as_ptr();

struct Config {
    log_level: String,
    logcmd: bool,
    logfile: bool,
    enable_plugin_loader: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            log_level: "ERROR".to_string(),
            logcmd: false,
            logfile: false,
            enable_plugin_loader: true,
        }
    }
}

fn default_json() -> Value {
    let mut v = Value::Object(std::collections::BTreeMap::new());
    v.insert("logfile", Value::Bool(false));
    v.insert("logcmd", Value::Bool(true));
    v.insert("logLevel", Value::String("ERROR".into()));
    v.insert("outputEveryPath", Value::Bool(false));
    v.insert("enablePluginLoader", Value::Bool(true));
    v
}

fn read_file_utf16(path: &str) -> Option<Vec<u8>> {
    unsafe {
        let h = CreateFileW(
            wide(path).as_ptr(),
            0x8000_0000, // GENERIC_READ
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            core::ptr::null_mut(),
            3, // OPEN_EXISTING
            FILE_ATTRIBUTE_NORMAL,
            core::ptr::null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE as HANDLE {
            return None;
        }
        let mut size = 0i64;
        let ok = crate::win32::GetFileSizeEx(h, &mut size);
        if ok == 0 || size <= 0 || size > 1024 * 1024 {
            CloseHandle(h);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let mut read = 0u32;
        let ret = ReadFile(
            h,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut read,
            core::ptr::null_mut(),
        );
        CloseHandle(h);
        if ret == 0 {
            return None;
        }
        buf.truncate(read as usize);
        Some(buf)
    }
}

fn write_file_utf16(path: &str, data: &[u8]) {
    unsafe {
        let h = CreateFileW(
            wide(path).as_ptr(),
            0x4000_0000, // GENERIC_WRITE
            FILE_SHARE_READ,
            core::ptr::null_mut(),
            2, // CREATE_ALWAYS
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

fn load_config() -> (Config, bool) {
    let mut cfg = Config::default();
    let mut obj = default_json();
    let mut found = false;

    let file_bytes = read_file_utf16(CONFIG_FILE);
    match file_bytes.as_deref() {
        Some(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            let text = text.trim_start_matches('\u{feff}');
            if let Some(parsed) = json::parse(text) {
                if parsed.is_object() {
                    obj = parsed;
                    found = true;
                } else {
                    write_file_utf16(CONFIG_FILE, obj.to_pretty_string().as_bytes());
                }
            } else {
                write_file_utf16(CONFIG_FILE, obj.to_pretty_string().as_bytes());
            }
        }
        None => {
            write_file_utf16(CONFIG_FILE, obj.to_pretty_string().as_bytes());
        }
    }

    if let Some(s) = obj.get("logLevel").and_then(|v| v.as_str()) {
        cfg.log_level = s.to_string();
    }
    if let Some(b) = obj.get("logcmd").and_then(|v| v.as_bool()) {
        cfg.logcmd = b;
    }
    if let Some(b) = obj.get("logfile").and_then(|v| v.as_bool()) {
        cfg.logfile = b;
    }
    if let Some(b) = obj.get("enablePluginLoader").and_then(|v| v.as_bool()) {
        cfg.enable_plugin_loader = b;
    }

    // 原版默认配置文件里 logcmd=true，但 DLL 内部全局默认为 false；
    // 只有配置文件存在时才取配置值。
    if !found {
        cfg.logcmd = false;
    }
    (cfg, found)
}

fn file_exists(path: &str) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
    unsafe { GetFileAttributesW(wide(path).as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

fn check_old_dlls() {
    if file_exists("dtdata.dll") || file_exists("hid.dll") {
        log_msg(LEVEL_ERROR, "Found old dlls in game folder.");
        log_msg(
            LEVEL_ERROR,
            "Please delete hid.dll and/or dtdata.dll from the game folder if they exist.",
        );
        log_msg(
            LEVEL_ERROR,
            "They are obsolete files from previous versions of this mod.",
        );
    }
}

fn parse_bit_pattern(s: &str) -> ([u8; 9], [u8; 9]) {
    let mut mask = [0u8; 9];
    let mut value = [0u8; 9];
    let mut byte = 0usize;
    let mut bits = 0usize;
    let mut m = 0u8;
    let mut v = 0u8;
    for c in s.bytes() {
        if c == b' ' {
            continue;
        }
        if c != b'0' && c != b'1' && c != b'.' {
            continue;
        }
        m = (m << 1) | if c == b'.' { 0 } else { 1 };
        v = (v << 1) | if c == b'1' { 1 } else { 0 };
        bits += 1;
        if bits == 8 {
            if byte < mask.len() {
                mask[byte] = m;
                value[byte] = v;
            }
            byte += 1;
            bits = 0;
            m = 0;
            v = 0;
        }
    }
    (mask, value)
}

fn scan_game_memory(mask: &[u8; 9], value: &[u8; 9]) -> Vec<usize> {
    let mut matches = Vec::new();
    unsafe {
        let game = GetModuleHandleA(c"MonsterHunterWorld.exe".as_ptr());
        if game.is_null() {
            return matches;
        }
        let mut info: MODULEINFO = core::mem::zeroed();
        if K32GetModuleInformation(
            GetCurrentProcess(),
            game,
            &mut info,
            core::mem::size_of::<MODULEINFO>() as u32,
        ) == 0
        {
            return matches;
        }
        let start = info.BaseOfDll as usize;
        let end = start.wrapping_add(info.SizeOfImage as usize);
        let mut cur = start;

        while cur < end {
            let mut mbi: MEMORY_BASIC_INFORMATION = core::mem::zeroed();
            let ret = VirtualQuery(
                cur as *const c_void,
                &mut mbi,
                core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if ret == 0 {
                break;
            }
            let base = mbi.BaseAddress as usize;
            let region_end = base.saturating_add(mbi.RegionSize);
            if mbi.State == MEM_COMMIT && (mbi.Protect & PAGE_GUARD) == 0 {
                let from = base.max(cur);
                let to = region_end.min(end);
                if to >= from + mask.len() {
                    let mut p = from;
                    let last = to - mask.len();
                    while p <= last {
                        let mut ok = true;
                        let ptr = p as *const u8;
                        for j in 0..mask.len() {
                            let got = core::ptr::read_volatile(ptr.add(j));
                            if (got & mask[j]) != (value[j] & mask[j]) {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            matches.push(p);
                        }
                        p += 1;
                    }
                }
            }
            if region_end <= cur {
                break;
            }
            cur = region_end;
        }
    }
    matches
}

fn detect_game_version() {
    let (mask, value) = parse_bit_pattern(VERSION_BIT_PATTERN);
    let matches = scan_game_memory(&mask, &value);
    if matches.len() != 1 {
        log_msg(LEVEL_ERROR, "Build Number check failed.");
        log_msg(LEVEL_ERROR, "Could not find game version");
        log_msg(LEVEL_ERROR, "Loader needs to be updated.");
        return;
    }

    unsafe {
        // 与原版 180015af2~180015af8 一致：matches[0] 本身即基址 p，
        // eax = [p - 0x15]，rdx = [rax + p - 0x11] 指向版本字符串。
        let p = matches[0];
        let off = match read_u32(p.wrapping_sub(0x15)) {
            Some(v) => v as usize,
            None => {
                log_msg(LEVEL_ERROR, "Could not resolve game version offset");
                return;
            }
        };
        let ver_ptr = match read_usize(p.wrapping_sub(0x11).wrapping_add(off)) {
            Some(v) => v,
            None => {
                log_msg(LEVEL_ERROR, "Could not resolve game version pointer");
                return;
            }
        };
        let ver = match read_cstr(ver_ptr, 255) {
            Some(v) => v,
            None => {
                log_msg(LEVEL_ERROR, "Could not read game version string");
                return;
            }
        };
        let buf = std::ptr::addr_of_mut!(GAME_VERSION_BUF);
        let len = ver.len().min(255);
        core::ptr::copy_nonoverlapping(ver.as_ptr(), (*buf).as_mut_ptr(), len);
        (*buf)[len] = 0;
        GAME_VERSION = (*buf).as_ptr() as *const c_char;
        log_msg(
            LEVEL_DEBUG,
            &format!("Game version: {}", String::from_utf8_lossy(&ver)),
        );
    }
}

fn has_dll_suffix(name: &[u16]) -> bool {
    if name.len() < 4 {
        return false;
    }
    let ext = &name[name.len() - 4..];
    let lower = [b'.', b'd', b'l', b'l'];
    ext.iter()
        .zip(lower.iter())
        .all(|(&a, &b)| ((a & 0xff) as u8).to_ascii_lowercase() == b)
}

fn utf16_to_string(w: &[u16]) -> String {
    String::from_utf16_lossy(w)
}

fn last_error_text(err: u32) -> String {
    const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x0000_0100;
    const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;
    const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
    let mut ptr: *mut c_char = core::ptr::null_mut();
    let n = unsafe {
        FormatMessageA(
            FORMAT_MESSAGE_ALLOCATE_BUFFER
                | FORMAT_MESSAGE_IGNORE_INSERTS
                | FORMAT_MESSAGE_FROM_SYSTEM,
            core::ptr::null(),
            err,
            0,
            (&mut ptr as *mut *mut c_char) as *mut c_char,
            0,
            core::ptr::null(),
        )
    };
    if n == 0 || ptr.is_null() {
        return format!("error {}", err);
    }
    let text = unsafe { core::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .trim()
        .to_string();
    unsafe { LocalFree(ptr as *mut c_void) };
    format!("error {}: {}", err, text)
}

fn load_plugins() {
    let pattern = win32::wide(&format!("{}\\*", PLUGINS_DIR));
    let mut data: WIN32_FIND_DATAW = unsafe { core::mem::zeroed() };
    let handle = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE as HANDLE {
        return;
    }

    loop {
        let name_len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..name_len];
        if (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0 && has_dll_suffix(name) {
            let name_str = utf16_to_string(name);
            let full = format!("{}\\{}", PLUGINS_DIR, name_str);

            log_msg(LEVEL_DEBUG, &format!("Loading plugin {}", full));

            let mut full_w: Vec<u16> = win32::wide(&full);
            if full_w.last() == Some(&0) {
                full_w.pop();
            }
            let full_ansi = wide_to_ansi(&full_w);
            let loaded = unsafe { LoadLibraryA(full_ansi.as_ptr() as *const c_char) };
            if loaded.is_null() {
                let err = unsafe { GetLastError() };
                log_msg(
                    LEVEL_ERROR,
                    &format!("Failed to load {} ({})", full, last_error_text(err)),
                );
            }
        }

        if unsafe { FindNextFileW(handle, &mut data) } == 0 {
            break;
        }
    }
    unsafe { FindClose(handle) };
}

/// 导出：Initialize —— 由 dinput8.dll 的 DllMain 调用
#[no_mangle]
pub extern "C" fn Initialize() {
    let (cfg, found_config) = load_config();
    init_config(&cfg.log_level, cfg.logcmd, cfg.logfile);
    if found_config {
        log_msg(LEVEL_DEBUG, "Found config file");
    }
    check_old_dlls();
    detect_game_version();
    if cfg.enable_plugin_loader {
        load_plugins();
    }
}
