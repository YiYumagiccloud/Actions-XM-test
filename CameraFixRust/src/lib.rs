//! CameraFix (Nexus Mods 118, Elden Ring) —— Rust 零依赖重写版
//!
//! 移植自 techiew/EldenRingMods/CameraFix/DllMain.cpp，保留两项原版补丁：
//!   1) 禁用移动时镜头自动回正（AOB1 前 7 字节 -> 90×7）
//!   2) 禁用「无目标范围内尝试锁定（按右摇杆）时镜头重置」（AOB2 +7: 74 -> EB）
//!
//! 本版本新增开关：
//!   `enable_camera_reset_on_no_target`（默认 0）
//!   - 0 = 关闭「无目标锁定重置视角」功能（打 AOB2 补丁，等价于原版 disable_camera_reset=1）
//!   - 1 = 开启该功能（不打 AOB2 补丁，保留游戏原生的右摇杆重置视角）
//!
//! 配置文件：DLL 同目录 CameraFix.ini（首次运行自动生成）；
//! 兼容原版路径 mods\CameraFix\config.ini（当 DLL 同目录没有 CameraFix.ini 时读取）。

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};

const DLL_PROCESS_ATTACH: u32 = 1;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const CREATE_ALWAYS: u32 = 2;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const MEM_COMMIT: u32 = 0x0000_1000;
const PAGE_EXECUTE: u32 = 0x10;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
const MAX_REGIONS: usize = 10000;

// 原版 AOB1（61 B）：禁用镜头自动回正，命中处前 7 字节写 90×7
const AUTO_ROTATE_AOB: &[i32] = &[
    0x0f, 0x29, -1, -1, -1, -1, -1, -1, 0x0f, 0x28, -1, -1, 0x8b, -1, 0xe8, -1, -1, -1, -1,
    -1, 0x0f, 0xb6, -1, -1, -1, -1, 0x0f, 0x28, -1, -1, 0x8b, -1, 0xe8, -1, -1, -1, -1, -1,
    0x8b, -1, -1, 0x0f, 0x28, -1, -1, 0x8b, -1, 0xe8, -1, -1, -1, -1, -1, 0x8d, -1, -1, -1,
    0x8b, -1, -1, 0x8d,
];

// 原版 AOB2（28 B）：命中处 +7 的 74 (je) -> EB (jmp)，禁用无目标锁定时镜头重置
const RESET_AOB: &[i32] = &[
    0x80, -1, -1, -1, -1, -1, 0x00, 0x74, -1, -1, 0x8b, -1, 0xe8, -1, -1, -1, -1, 0xeb, -1,
    0x0f, 0x28, -1, -1, -1, -1, -1, -1, 0x8d,
];

const DEFAULT_CONFIG: &str = "\
[fix_the_camera]
; Disable camera auto-rotate (auto-centering behind the character).
; 1 = disable auto-rotate (default), 0 = keep vanilla auto-rotate
disable_camera_auto_rotate = 1

; Camera reset when pressing lock-on (right stick) with no target in range.
; 0 = disable this camera reset (default), 1 = enable it (vanilla behavior)
enable_camera_reset_on_no_target = 0
";

// ---------------------------------------------------------------------------
// Win32 FFI（零外部依赖）
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    _alignment1: u32,
    region_size: usize,
    state: u32,
    protect: u32,
    _type: u32,
    _alignment2: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxA(
        h_wnd: *mut c_void,
        lp_text: *const u8,
        lp_caption: *const u8,
        u_type: u32,
    ) -> i32;
}

unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn GetModuleHandleExW(
        dw_flags: u32,
        lp_module_name: *const c_void,
        ph_module: *mut *mut c_void,
    ) -> i32;
    fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    fn DisableThreadLibraryCalls(h_module: *mut c_void) -> i32;
    fn VirtualQuery(
        lp_address: *const c_void,
        lp_buffer: *mut MemoryBasicInformation,
        dw_length: usize,
    ) -> usize;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn FlushInstructionCache(
        h_process: *mut c_void,
        lp_base_address: *const c_void,
        dw_size: usize,
    ) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut c_void,
    ) -> *mut c_void;
    fn ReadFile(
        h_file: *mut c_void,
        lp_buffer: *mut c_void,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        h_file: *mut c_void,
        lp_buffer: *const c_void,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

// ---------------------------------------------------------------------------
// 配置文件：DLL 同目录 CameraFix.ini，回退 mods\CameraFix\config.ini
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Config {
    disable_camera_auto_rotate: bool,
    enable_camera_reset_on_no_target: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            disable_camera_auto_rotate: true,
            enable_camera_reset_on_no_target: false,
        }
    }
}

fn self_module_path() -> Option<Vec<u16>> {
    let mut hmod = ptr::null_mut();
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            ermokie as *const () as *const c_void,
            &mut hmod,
        )
    };
    if ok == 0 || hmod.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let mut end = len;
    for i in (0..len).rev() {
        if buf[i] == b'\\' as u16 || buf[i] == b'/' as u16 {
            end = i + 1;
            break;
        }
    }
    Some(buf[..end].to_vec())
}

fn read_utf16_file(path: &[u16]) -> Option<String> {
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if h.is_null() || h == usize::MAX as *mut c_void {
        return None;
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                h,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
                ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read as usize]);
    }
    unsafe { CloseHandle(h) };
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        bytes.drain(..3); // UTF-8 BOM
    }
    String::from_utf8(bytes).ok()
}

fn write_utf8_file(path: &[u16], text: &str) {
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if h.is_null() || h == usize::MAX as *mut c_void {
        return;
    }
    let bytes = text.as_bytes();
    let mut written = 0u32;
    unsafe {
        WriteFile(
            h,
            bytes.as_ptr() as *const c_void,
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        );
        CloseHandle(h);
    }
}

fn parse_bool_value(value: &str) -> Option<bool> {
    let v = value.trim().to_ascii_lowercase();
    if v == "1" || v == "true" || v == "yes" || v == "on" {
        Some(true)
    } else if v == "0" || v == "false" || v == "no" || v == "off" {
        Some(false)
    } else {
        None
    }
}

fn parse_config(text: &str, cfg: &mut Config) {
    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[')
        {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.split(';').next().unwrap_or("").split('#').next().unwrap_or("");
            if let Some(b) = parse_bool_value(value) {
                match key.as_str() {
                    "disable_camera_auto_rotate" => cfg.disable_camera_auto_rotate = b,
                    "enable_camera_reset_on_no_target" => cfg.enable_camera_reset_on_no_target = b,
                    _ => {}
                }
            }
        }
    }
}

fn load_config() -> Config {
    let mut cfg = Config::default();
    let local_ini = self_module_path().map(|mut dir| {
        let suffix: Vec<u16> = "CameraFix.ini\0".encode_utf16().collect();
        dir.extend_from_slice(&suffix);
        dir
    });

    // 1) 优先 DLL 同目录 CameraFix.ini（与用户其它 MOD 一致）
    if let Some(ref path) = local_ini {
        if let Some(text) = read_utf16_file(path) {
            parse_config(&text, &mut cfg);
            return cfg;
        }
    }

    // 2) 回退原版 mods\CameraFix\config.ini
    let legacy: Vec<u16> = "mods\\CameraFix\\config.ini\0".encode_utf16().collect();
    if let Some(text) = read_utf16_file(&legacy) {
        parse_config(&text, &mut cfg);
        return cfg;
    }

    // 3) 都不存在：在 DLL 同目录生成默认配置
    if let Some(ref path) = local_ini {
        write_utf8_file(path, DEFAULT_CONFIG);
    }
    cfg
}

// ---------------------------------------------------------------------------
// AOB 扫描（复刻 ModUtils::AobScan，'?'/ -1 为通配；先扫可执行区域再扫其它可读区域）
// ---------------------------------------------------------------------------

unsafe fn scan_region(region: &MemoryBasicInformation, pattern: &[i32]) -> Option<usize> {
    let start = region.base_address as usize;
    let size = region.region_size;
    if size < pattern.len() {
        return None;
    }
    let hay = slice::from_raw_parts(start as *const u8, size);
    for pos in 0..=size - pattern.len() {
        if pattern
            .iter()
            .enumerate()
            .all(|(j, &p)| p == -1 || hay[pos + j] == p as u8)
        {
            return Some(start + pos);
        }
    }
    None
}

fn is_readable(protect: u32) -> bool {
    matches!(
        protect,
        0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80 // READONLY, READWRITE, WRITECOPY, EXECUTE_READ, EXECUTE_READWRITE, EXECUTE_WRITECOPY
    )
}

unsafe fn aob_scan(pattern: &[i32]) -> Option<usize> {
    let addr = GetModuleHandleW(ptr::null()) as usize;
    if addr == 0 {
        return None;
    }
    for executable_only in [true, false] {
        let mut cursor = addr;
        for _ in 0..MAX_REGIONS {
            let mut mbi = MemoryBasicInformation::default();
            if VirtualQuery(
                cursor as *const c_void,
                &mut mbi,
                std::mem::size_of::<MemoryBasicInformation>(),
            ) == 0
            {
                break;
            }
            let start = mbi.base_address as usize;
            let size = mbi.region_size;
            let next = start + size;
            if next <= cursor || size == 0 {
                break;
            }
            if mbi.state == MEM_COMMIT
                && is_readable(mbi.protect)
                && (!executable_only || (mbi.protect & PAGE_EXECUTE) != 0)
            {
                if let Some(hit) = scan_region(&mbi, pattern) {
                    return Some(hit);
                }
            }
            cursor = next;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 补丁写入
// ---------------------------------------------------------------------------

unsafe fn write_bytes(address: usize, bytes: &[u8]) -> bool {
    let mut old = 0u32;
    if VirtualProtect(address as *mut c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        return false;
    }
    slice::from_raw_parts_mut(address as *mut u8, bytes.len()).copy_from_slice(bytes);
    let mut restore_old = 0u32;
    let ok = VirtualProtect(address as *mut c_void, bytes.len(), old, &mut restore_old) != 0;
    FlushInstructionCache(GetCurrentProcess(), address as *const c_void, bytes.len());
    ok
}

fn show_error(msg: &[u8]) {
    unsafe {
        MessageBoxA(
            ptr::null_mut(),
            msg.as_ptr(),
            b"CameraFix\0".as_ptr(),
            0x10, // MB_ICONERROR
        );
    }
}

fn apply_patch() {
    let cfg = load_config();

    if cfg.disable_camera_auto_rotate {
        match unsafe { aob_scan(AUTO_ROTATE_AOB) } {
            Some(addr) => {
                let cur = unsafe { slice::from_raw_parts(addr as *const u8, 2) };
                if cur != [0x90, 0x90] {
                    unsafe { write_bytes(addr, &[0x90; 7]) };
                }
            }
            None => show_error(b"CameraFix: auto-rotate AOB not found\0"),
        }
    }

    // 开关默认 0：禁用「无目标锁定重置视角」（打原版 74 -> EB 补丁）
    // 设为 1：开启原生重置视角，跳过补丁
    if !cfg.enable_camera_reset_on_no_target {
        match unsafe { aob_scan(RESET_AOB) } {
            Some(addr) => {
                let patch_addr = addr + 7;
                let cur = unsafe { *(patch_addr as *const u8) };
                if cur == 0x74 {
                    unsafe { write_bytes(patch_addr, &[0xEB]) };
                }
            }
            None => show_error(b"CameraFix: camera-reset AOB not found\0"),
        }
    }
}

// ---------------------------------------------------------------------------
// 入口：与 techiew loader / Mod Engine 2 兼容
// ---------------------------------------------------------------------------

fn run_patch() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    if CALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(apply_patch));
}

#[no_mangle]
pub extern "system" fn DllMain(hmodule: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { DisableThreadLibraryCalls(hmodule) };
        run_patch();
    }
    1
}

#[no_mangle]
pub extern "C" fn Load() {
    run_patch();
}

#[no_mangle]
pub extern "C" fn ermokie() {
    run_patch();
}
