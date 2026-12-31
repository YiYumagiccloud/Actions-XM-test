//! Stracker's Loader — dinput8.dll 代理层（Rust 重写）
//!
//! 行为与原版逐项对齐：
//!   - DllMain(DLL_PROCESS_ATTACH):
//!       1. GetSystemDirectoryA + "\\dinput8.dll" -> LoadLibraryA
//!       2. GetProcAddress("DirectInput8Create") 保存为转发目标
//!       3. LoadLibraryA("./loader.dll")，失败则 MessageBoxA 提示
//!       4. GetProcAddress("Initialize") 并调用
//!   - 导出 DirectInput8Create：转发到系统 dinput8.dll；尚未初始化时返回 1

use std::ffi::{c_char, c_int, c_void};

const DLL_PROCESS_ATTACH: u32 = 1;
const MB_OK: u32 = 0;

#[link(name = "kernel32")]
#[link(name = "user32")]
extern "system" {
    fn GetSystemDirectoryA(lp_buffer: *mut c_char, u_size: u32) -> u32;
    fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn MessageBoxA(
        h_wnd: *mut c_void,
        lp_text: *const c_char,
        lp_caption: *const c_char,
        u_type: u32,
    ) -> c_int;
}

static mut REAL_DIRECT_INPUT8_CREATE: usize = 0;

type DirectInput8CreateFn = unsafe extern "system" fn(
    hinst: usize,
    version: u32,
    riid: usize,
    out: usize,
    outer: usize,
) -> i32;

unsafe fn str_append(dst: &mut [u8; 260], suffix: &[u8]) {
    let mut pos = 0;
    while pos < dst.len() && dst[pos] != 0 {
        pos += 1;
    }
    for (i, &b) in suffix.iter().enumerate() {
        if pos + i + 1 < dst.len() {
            dst[pos + i] = b;
        }
    }
    let end = (pos + suffix.len()).min(dst.len() - 1);
    dst[end] = 0;
}

unsafe fn attach() {
    let mut path = [0u8; 260];
    let len = GetSystemDirectoryA(path.as_mut_ptr() as *mut c_char, path.len() as u32) as usize;
    if len >= path.len() {
        path[path.len() - 1] = 0;
    } else {
        path[len] = 0;
    }
    str_append(&mut path, b"\\dinput8.dll");

    let real = LoadLibraryA(path.as_ptr() as *const c_char);
    if real as usize > 0x1f {
        let proc = GetProcAddress(real, c"DirectInput8Create".as_ptr());
        REAL_DIRECT_INPUT8_CREATE = proc as usize;
    }

    let loader = LoadLibraryA(c"./loader.dll".as_ptr());
    if loader.is_null() {
        MessageBoxA(
            core::ptr::null_mut(),
            c"loader.dll not found".as_ptr(),
            c"Stracker's loader error".as_ptr(),
            MB_OK,
        );
    } else {
        let init = GetProcAddress(loader, c"Initialize".as_ptr());
        if !init.is_null() {
            let f: extern "C" fn() = core::mem::transmute(init);
            f();
        }
    }
}

#[no_mangle]
pub extern "system" fn DllMain(
    _hmodule: usize,
    reason: u32,
    _reserved: usize,
) -> c_int {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { attach() };
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn DirectInput8Create(
    hinst: usize,
    version: u32,
    riid: usize,
    out: usize,
    outer: usize,
) -> i32 {
    let f = REAL_DIRECT_INPUT8_CREATE;
    if f != 0 {
        let target: DirectInput8CreateFn = core::mem::transmute(f);
        target(hinst, version, riid, out, outer)
    } else {
        1
    }
}
