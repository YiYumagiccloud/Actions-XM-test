//! EldenRingModLoader —— Rust 零依赖重构版
//!
//! 与 techiew/EldenRingModLoader 行为等价：
//!   - 产物 dinput8.dll，手写转发 6 个 dinput8 导出到系统 System32\dinput8.dll
//!   - DllMain 启动工作线程，等待 load_delay 后按 load order 加载 mods 目录下的 DLL
//!   - 支持 mods\<name>\load.txt 与 mod_loader_config.ini [loadorder] 覆盖
//!   - 日志写入当前目录 mod_loader_log.txt，可选 show_terminal 打开控制台
//!   - 加载失败时弹 MessageBox 并继续加载其余 MOD

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const INVALID_HANDLE_VALUE: isize = -1;

const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const CREATE_ALWAYS: u32 = 2;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
const DLL_PROCESS_ATTACH: u32 = 1;

const MB_OK: u32 = 0x0000_0000;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_SYSTEMMODAL: u32 = 0x0000_1000;

const DEFAULT_LOAD_DELAY: u32 = 5000;
const AUTOMATIC_LOAD_ORDER: i64 = -1;

// ---------------------------------------------------------------------------
// Win32 FFI（零外部依赖）
// ---------------------------------------------------------------------------

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxA(
        h_wnd: *mut c_void,
        lp_text: *const u8,
        lp_caption: *const u8,
        u_type: u32,
    ) -> i32;
    fn AllocConsole() -> i32;
    fn SetWindowTextA(h_wnd: *mut c_void, lp_string: *const u8) -> i32;
    fn GetConsoleWindow() -> *mut c_void;
}

unsafe extern "system" {
    fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    fn CreateThread(
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lp_parameter: *mut c_void,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> *mut c_void;
    fn DisableThreadLibraryCalls(h_module: *mut c_void) -> i32;
    fn Sleep(dw_milliseconds: u32);
    fn CreateFileA(
        lp_file_name: *const u8,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut c_void,
    ) -> *mut c_void;
    fn WriteFile(
        h_file: *mut c_void,
        lp_buffer: *const c_void,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
    fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
}

// ---------------------------------------------------------------------------
// 日志（等价 Logger.h）
// ---------------------------------------------------------------------------

static LOG_FILE: AtomicUsize = AtomicUsize::new(INVALID_HANDLE_VALUE as usize);
static LOG_MUTEX: Mutex<()> = Mutex::new(());

fn open_log() {
    let handle = unsafe {
        CreateFileA(
            b"mod_loader_log.txt\0".as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            ptr::null_mut(),
            CREATE_ALWAYS,
            0,
            ptr::null_mut(),
        )
    };
    LOG_FILE.store(handle as usize, Ordering::SeqCst);
}

fn close_log() {
    let handle = LOG_FILE.swap(INVALID_HANDLE_VALUE as usize, Ordering::SeqCst) as isize;
    if handle != INVALID_HANDLE_VALUE {
        let _guard = match LOG_MUTEX.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        unsafe { CloseHandle(handle as *mut c_void) };
    }
}

fn log_msg(message: &str) {
    let _guard = match LOG_MUTEX.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let line = format!("EldenModLoader > {}\n", message);
    let bytes = line.as_bytes();

    let handle = LOG_FILE.load(Ordering::SeqCst) as isize;
    if handle != INVALID_HANDLE_VALUE {
        let mut written = 0u32;
        unsafe {
            WriteFile(
                handle as *mut c_void,
                bytes.as_ptr() as *const c_void,
                bytes.len() as u32,
                &mut written,
                ptr::null_mut(),
            );
        }
    }

    // 等价原版 vprintf 到 stdout（无控制台时该句柄无效，WriteFile 直接失败忽略）
    unsafe {
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        if !stdout.is_null() && stdout as isize != INVALID_HANDLE_VALUE {
            let mut written = 0u32;
            WriteFile(
                stdout,
                bytes.as_ptr() as *const c_void,
                bytes.len() as u32,
                &mut written,
                ptr::null_mut(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 轻量 INI 解析（等价 mINI 需要的子集）
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Ini {
    sections: HashMap<String, HashMap<String, String>>,
}

impl Ini {
    fn parse(text: &str) -> Self {
        let mut ini = Self::default();
        let mut current = String::new();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                current = line[1..line.len() - 1].trim().to_string();
                ini.sections.entry(current.clone()).or_default();
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                ini.sections
                    .entry(current.clone())
                    .or_default()
                    .insert(key.trim().to_string(), value.trim().to_string());
            }
        }
        ini
    }

    fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.get(section)?.get(key).map(|s| s.as_str())
    }
}

// ---------------------------------------------------------------------------
// 加载器核心（等价 ModLoader.cpp）
// ---------------------------------------------------------------------------

fn read_config() -> (u32, bool, Ini) {
    let mut ini = Ini::default();
    let mut load_delay = DEFAULT_LOAD_DELAY;
    let mut show_terminal = false;

    if let Ok(text) = fs::read_to_string("mod_loader_config.ini") {
        ini = Ini::parse(&text);
        if let Some(v) = ini.get("modloader", "load_delay") {
            if let Ok(v) = v.parse::<u32>() {
                load_delay = v;
            }
        }
        if let Some(v) = ini.get("modloader", "show_terminal") {
            show_terminal = v.parse::<i32>().unwrap_or(0) != 0;
        }
    } else {
        let _ = fs::write(
            "mod_loader_config.ini",
            "[modloader]\r\nload_delay=5000\r\nshow_terminal=0\r\n",
        );
    }

    if show_terminal {
        open_terminal();
    }
    log_msg(&format!("Load delay: {}", load_delay));
    log_msg(&format!("Show terminal: {}", if show_terminal { 1 } else { 0 }));
    (load_delay, show_terminal, ini)
}

fn open_terminal() {
    unsafe {
        if AllocConsole() != 0 {
            let con = CreateFileA(
                b"CONOUT$\0".as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
            SetStdHandle(STD_OUTPUT_HANDLE, con);
            SetWindowTextA(GetConsoleWindow(), b"Elden Mod Loader\0".as_ptr());
        }
    }
}

fn find_mods_and_read_load_orders(ini: &Ini) -> Vec<(i64, String)> {
    log_msg("Finding mods...");
    let mod_folder = "mods";
    let _ = fs::create_dir_all(mod_folder);
    log_msg("Load orders:");

    let mut dll_mods: Vec<(i64, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(mod_folder) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension() != Some(OsStr::new("dll")) {
                continue;
            }
            let stem = match path.file_stem().and_then(|s| s.to_str()) {
                Some(s) => s.to_string(),
                None => continue,
            };
            let mut load_order = AUTOMATIC_LOAD_ORDER;

            // mods\<modName>\load.txt 第一行
            let load_txt = Path::new(mod_folder).join(&stem).join("load.txt");
            if let Ok(content) = fs::read_to_string(&load_txt) {
                if let Some(first_line) = content.lines().next() {
                    if let Ok(v) = first_line.trim().parse::<i64>() {
                        load_order = v;
                    }
                }
            }

            // INI [loadorder] 覆盖（优先 modName，其次 modName.dll）
            if let Some(override_order) = ini
                .get("loadorder", &stem)
                .or_else(|| ini.get("loadorder", &format!("{}.dll", stem)))
            {
                if let Ok(v) = override_order.parse::<i64>() {
                    load_order = v;
                }
            }

            log_msg(&format!("{} = {}", stem, load_order));
            dll_mods.push((load_order, format!("{}.dll", stem)));
        }
    }

    // 自动分配：取当前最大 load order + 1（若为 0 则改为 1）
    for i in 0..dll_mods.len() {
        if dll_mods[i].0 == AUTOMATIC_LOAD_ORDER {
            let mut next = dll_mods.iter().map(|(o, _)| *o).max().unwrap_or(0) + 1;
            if next == 0 {
                next = 1;
            }
            dll_mods[i].0 = next;
        }
    }

    // 等价 std::sort：按 load order，再按文件名排序
    dll_mods.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    dll_mods
}

fn load_dll_mods(load_delay: u32, ini: &Ini) {
    let dll_mods = find_mods_and_read_load_orders(ini);
    log_msg("Loading .dll mods...");

    let mut mod_count = 0usize;
    let mut has_slept = false;
    for i in 0..dll_mods.len() {
        let (load_order, ref dll_name) = dll_mods[i];

        if load_order != 0 && !has_slept {
            unsafe { Sleep(load_delay) };
            has_slept = true;
        }

        log_msg(&format!("Loading {}...", dll_name));
        let path = format!("mods\\{}\0", dll_name);
        let loaded = unsafe { LoadLibraryA(path.as_ptr()) != ptr::null_mut() };
        if loaded {
            let next_mod_has_same_order =
                i + 1 < dll_mods.len() && dll_mods[i + 1].0 == load_order;
            if !next_mod_has_same_order {
                unsafe { Sleep(1000) };
            }
            mod_count += 1;
        } else {
            log_msg(&format!("Failed to load {}", dll_name));
            let text = format!("Failed to load {}\0", dll_name);
            unsafe {
                MessageBoxA(
                    ptr::null_mut(),
                    text.as_ptr(),
                    b"Elden Mod Loader\0".as_ptr(),
                    MB_OK | MB_ICONINFORMATION | MB_SYSTEMMODAL,
                );
            }
        }
    }
    log_msg(&format!("Loaded {} .dll mods", mod_count));
}

fn load_mods() {
    open_log();
    let (load_delay, _show_terminal, ini) = read_config();
    load_dll_mods(load_delay, &ini);
    close_log();
}

// ---------------------------------------------------------------------------
// 入口（等价 DllMain.cpp）
// ---------------------------------------------------------------------------

unsafe extern "system" fn loader_thread(_param: *mut c_void) -> u32 {
    LoadLibraryA(b"psapi.dll\0".as_ptr());
    let _ = catch_unwind(AssertUnwindSafe(load_mods));
    0
}

#[no_mangle]
pub extern "system" fn DllMain(hmodule: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            DisableThreadLibraryCalls(hmodule);
            // 提前加载系统 dinput8.dll，确保导出转发随时可用
            get_system_dinput8();
            CreateThread(
                ptr::null_mut(),
                0,
                Some(loader_thread),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            );
        }
    }
    1
}

// ---------------------------------------------------------------------------
// dinput8 导出转发（等价原版 6 条 #pragma comment(linker, "/export:...")）
// ---------------------------------------------------------------------------

static SYSTEM_DINPUT8: AtomicUsize = AtomicUsize::new(0);

const E_FAIL: i32 = 0x8000_4000u32 as i32;

unsafe fn get_system_dinput8() -> *mut c_void {
    let mut h = SYSTEM_DINPUT8.load(Ordering::Acquire) as isize;
    if h == 0 {
        let loaded = LoadLibraryA(b"C:\\Windows\\System32\\dinput8.dll\0".as_ptr());
        SYSTEM_DINPUT8.store(loaded as usize, Ordering::Release);
        h = loaded as isize;
    }
    h as *mut c_void
}

unsafe fn resolve(name: &[u8]) -> *mut c_void {
    let h = get_system_dinput8();
    if h.is_null() {
        return ptr::null_mut();
    }
    GetProcAddress(h, name.as_ptr())
}

#[no_mangle]
pub unsafe extern "system" fn DirectInput8Create(
    hinst: *mut c_void,
    dw_version: u32,
    riid: *const c_void,
    ppv: *mut *mut c_void,
    punk_outer: *mut c_void,
) -> i32 {
    let p = resolve(b"DirectInput8Create\0");
    if p.is_null() {
        return E_FAIL;
    }
    let f: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const c_void,
        *mut *mut c_void,
        *mut c_void,
    ) -> i32 = std::mem::transmute(p);
    f(hinst, dw_version, riid, ppv, punk_outer)
}

#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> i32 {
    let p = resolve(b"DllCanUnloadNow\0");
    if p.is_null() {
        return E_FAIL;
    }
    let f: unsafe extern "system" fn() -> i32 = std::mem::transmute(p);
    f()
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const c_void,
    riid: *const c_void,
    ppv: *mut *mut c_void,
) -> i32 {
    let p = resolve(b"DllGetClassObject\0");
    if p.is_null() {
        return E_FAIL;
    }
    let f: unsafe extern "system" fn(*const c_void, *const c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(p);
    f(rclsid, riid, ppv)
}

#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> i32 {
    let p = resolve(b"DllRegisterServer\0");
    if p.is_null() {
        return E_FAIL;
    }
    let f: unsafe extern "system" fn() -> i32 = std::mem::transmute(p);
    f()
}

#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> i32 {
    let p = resolve(b"DllUnregisterServer\0");
    if p.is_null() {
        return E_FAIL;
    }
    let f: unsafe extern "system" fn() -> i32 = std::mem::transmute(p);
    f()
}

#[no_mangle]
pub unsafe extern "system" fn GetdfDIJoystick() -> *mut c_void {
    let p = resolve(b"GetdfDIJoystick\0");
    if p.is_null() {
        return ptr::null_mut();
    }
    let f: unsafe extern "system" fn() -> *mut c_void = std::mem::transmute(p);
    f()
}
