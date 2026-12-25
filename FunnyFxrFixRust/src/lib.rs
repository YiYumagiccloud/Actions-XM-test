//! FunnyFxrFix (Nexus Mods 11923, Elden Ring) —— Rust 零依赖正式版
//!
//! 与作者 C++ 版及 C# 原版补丁逻辑等价：
//!   - DllMain 同步执行补丁（兼容只做 LoadLibrary 的加载器），
//!     另导出 Load() 与 ermokie() 兼容其他加载器
//!   - 扫描主模块 .text 段中的 _RTC_CheckStackVars 序言（31 字节 AOB，须唯一命中），
//!     首字节改为 0xC3（ret）提前返回
//!   - 扫描 mov eax,0xCCCCCCCC; rep stosd（7 字节 AOB），把每处 rep stosd 改为 66 90（2 字节 NOP），
//!     不设命中数上限（实测当前游戏版本命中 8406 处）
//!   - 失败时弹出 MessageBoxA("Failed to apply patch")

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};

const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const DLL_PROCESS_ATTACH: u32 = 1;

const RTC_AOB: &[i32] = &[
    0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18,
    0x57, 0x48, 0x83, 0xEC, 0x20, 0x33, 0xDB, 0x48, 0x8B, 0xF2, 0x48, 0x8B, 0xE9, 0x39, 0x1A,
    0x7E,
];
const FILL_AOB: &[i32] = &[0xB8, 0xCC, 0xCC, 0xCC, 0xCC, 0xF3, 0xAB];

// ---------------------------------------------------------------------------
// Win32 FFI（零外部依赖）
// ---------------------------------------------------------------------------

#[repr(C)]
struct ImageDosHeader {
    e_magic: u16,
    _pad: [u16; 29],
    e_lfanew: i32,
}

#[repr(C)]
struct ImageFileHeader {
    _machine: u16,
    number_of_sections: u16,
    _time_date_stamp: u32,
    _pointer_to_symbol_table: u32,
    _number_of_symbols: u32,
    size_of_optional_header: u16,
    _characteristics: u16,
}

#[repr(C)]
struct ImageNtHeaders64 {
    signature: u32,
    file_header: ImageFileHeader,
}

#[repr(C)]
struct ImageSectionHeader {
    name: [u8; 8],
    virtual_size: u32,
    virtual_address: u32,
    _size_of_raw_data: u32,
    _pointer_to_raw_data: u32,
    _pointer_to_relocations: u32,
    _pointer_to_linenumbers: u32,
    _number_of_relocations: u16,
    _number_of_linenumbers: u16,
    _characteristics: u32,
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
    fn DisableThreadLibraryCalls(h_module: *mut c_void) -> i32;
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
}

// ---------------------------------------------------------------------------
// 模块与 .text 段
// ---------------------------------------------------------------------------

unsafe fn find_text() -> Option<(*const u8, usize)> {
    let base = GetModuleHandleW(ptr::null()) as usize;
    if base == 0 {
        return None;
    }
    let dos = &*(base as *const ImageDosHeader);
    if dos.e_magic != 0x5A4D || dos.e_lfanew <= 0 {
        return None;
    }
    let nt = &*((base as isize + dos.e_lfanew as isize) as *const ImageNtHeaders64);
    if nt.signature != 0x0000_4550 {
        return None;
    }
    // 原版 C# 固定用 nt + 0x108；此处按 SizeOfOptionalHeader 计算，
    // 对标准 PE32+ (0xF0) 完全等价，且更稳妥。
    let sections = (base as isize
        + dos.e_lfanew as isize
        + 4
        + std::mem::size_of::<ImageFileHeader>() as isize
        + nt.file_header.size_of_optional_header as isize) as *const ImageSectionHeader;

    for i in 0..nt.file_header.number_of_sections as usize {
        let sec = &*sections.add(i);
        if sec.name[..5] == *b".text" {
            return Some((
                (base + sec.virtual_address as usize) as *const u8,
                sec.virtual_size as usize,
            ));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// AOB 扫描（-1 为通配，等价原版 "??"）
// ---------------------------------------------------------------------------

unsafe fn find_all(text: *const u8, text_size: usize, pattern: &[i32]) -> Vec<usize> {
    let mut results = Vec::new();
    if pattern.is_empty() || text_size < pattern.len() {
        return results;
    }
    let haystack = slice::from_raw_parts(text, text_size);
    let first = pattern[0] as u8;

    for pos in 0..=text_size - pattern.len() {
        if haystack[pos] != first {
            continue;
        }
        if pattern[1..]
            .iter()
            .enumerate()
            .all(|(j, &p)| p == -1 || haystack[pos + 1 + j] == p as u8)
        {
            results.push(text as usize + pos);
        }
    }
    results
}

/// 临时 RWX 写入并还原页保护
unsafe fn write_bytes(address: usize, bytes: &[u8]) {
    let mut old = 0u32;
    if VirtualProtect(address as *mut c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        return;
    }
    {
        let dst = slice::from_raw_parts_mut(address as *mut u8, bytes.len());
        dst.copy_from_slice(bytes);
    }
    VirtualProtect(address as *mut c_void, bytes.len(), old, &mut old);
    FlushInstructionCache(GetCurrentProcess(), address as *const c_void, bytes.len());
}

fn apply_patch() -> bool {
    let (text, text_size) = match unsafe { find_text() } {
        Some(v) => v,
        None => return false,
    };
    unsafe {
        let rtc = find_all(text, text_size, RTC_AOB);
        // 与作者 C++ 版一致：AOB1 必须恰好命中 1 处
        if rtc.len() != 1 {
            return false;
        }
        let fills = find_all(text, text_size, FILL_AOB);

        write_bytes(rtc[0], &[0xC3]); // ret：提前返回 _RTC_CheckStackVars
        for f in fills {
            write_bytes(f + 5, &[0x66, 0x90]); // nop 掉 rep stosd
        }
    }
    true
}

fn show_error() {
    unsafe {
        MessageBoxA(
            ptr::null_mut(),
            b"Failed to apply patch\0".as_ptr(),
            b"FunnyFxrFix\0".as_ptr(),
            0x10, // MB_ICONERROR
        );
    }
}

fn run_patch() {
    static CALLED: AtomicBool = AtomicBool::new(false);
    if CALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    match catch_unwind(AssertUnwindSafe(apply_patch)) {
        Ok(true) => {}
        _ => show_error(),
    }
}

// ---------------------------------------------------------------------------
// 入口：与作者 C++ 版对齐（DllMain 同步执行补丁）
//   - DllMain: techiew/EldenRingModLoader（原版与 Rust 版）只 LoadLibrary
//   - Load:    兼容调用 Load() 的加载器
//   - ermokie: 兼容 Mod Engine 2 的 [UnmanagedCallersOnly] 入口
// ---------------------------------------------------------------------------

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
