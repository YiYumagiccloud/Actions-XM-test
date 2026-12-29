//! MHW_EffectFix (sPrimitive / PrimStores) —— Rust 零依赖重构版
//!
//! 与 C++ 版行为一致，并并入 mhw-cpuopt 0.16+ 的更新：
//!   - 特征码必须唯一命中；补丁前 56 字节逐字节防呆校验
//!   - 消除特效顶点循环里对显存写合并缓冲区的 8 次回读，改为纯写入
//!   - 只读诊断 sPrimitive 环形缓冲区是否为 PAGE_WRITECOMBINE
//!   - 日志输出到 DLL 同目录 MHW_EffectFix.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use win32::*;

const NAME: &str = "MHW_EffectFix";
const MODULE: &str = "MonsterHunterWorld.exe";
const PATCH_OFFSET: usize = 51;
const PATCH_LENGTH: usize = 56;
const RING_OFFSET: usize = 0x138;

const PATTERN: &[i32] = &[
    0x33, 0xC9, 0x48, 0x8B, 0x05, -1, -1, -1, -1, 0x44, 0x89, 0x44, 0x24, 0x40, 0x2B, 0x98, 0x48, 0x01, 0x00, 0x00,
    0x45, 0x85, 0xC0, 0x74, 0x52, 0x45, 0x8B, 0xCC, 0x48, 0x8D, 0x45, 0x04, 0x41, 0xC1, 0xE1, 0x04, 0x41, 0x83, 0xE6, 0x0F,
    0x45, 0x8B, 0xD5, 0x45, 0x0F, 0xB7, 0xD8, 0x41, 0xC1, 0xE2, 0x04, 0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00, 0x83, 0x60, 0xFC,
    0xF0, 0x09, 0x50, 0xFC, 0x83, 0x20, 0xF0, 0x44, 0x09, 0x30, 0x83, 0x60, 0xFC, 0x0F, 0x44, 0x09, 0x48, 0xFC, 0x83, 0x20,
    0x0F, 0x44, 0x09, 0x10, 0x66, 0x89, 0x48, 0x04, 0xFF, 0xC1, 0x66, 0x44, 0x89, 0x58, 0x06, 0x89, 0x58, 0x08, 0x48, 0x8D,
    0x40, 0x10, 0x41, 0x3B, 0xC8, 0x72, 0xCE,
];

const EXPECTED: [u8; PATCH_LENGTH] = [
    0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00, 0x83, 0x60, 0xFC, 0xF0, 0x09, 0x50, 0xFC, 0x83, 0x20, 0xF0,
    0x44, 0x09, 0x30, 0x83, 0x60, 0xFC, 0x0F, 0x44, 0x09, 0x48, 0xFC, 0x83, 0x20, 0x0F, 0x44, 0x09,
    0x10, 0x66, 0x89, 0x48, 0x04, 0xFF, 0xC1, 0x66, 0x44, 0x89, 0x58, 0x06, 0x89, 0x58, 0x08, 0x48,
    0x8D, 0x40, 0x10, 0x41, 0x3B, 0xC8, 0x72, 0xCE,
];

const REPLACEMENT: [u8; PATCH_LENGTH] = [
    0x41, 0x09, 0xD1, 0x45, 0x09, 0xF2, 0x44, 0x89, 0x48, 0xFC, 0x44, 0x89, 0x10, 0x66, 0x89, 0x48,
    0x04, 0xFF, 0xC1, 0x66, 0x44, 0x89, 0x58, 0x06, 0x89, 0x58, 0x08, 0x48, 0x8D, 0x40, 0x10, 0x41,
    0x3B, 0xC8, 0x72, 0xE2, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x84, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x0F, 0x1F, 0x40, 0x00,
];

static STARTED: AtomicBool = AtomicBool::new(false);

/// 原作者 0.16+ 的只读探针：检查 sPrimitive 环形缓冲区是否为写合并显存。
unsafe fn probe_write_combined(base: usize) {
    let global = match rip_target(base, 2, 7, 3) {
        Some(g) => g,
        None => return,
    };
    let object = match read_ptr(global) {
        Some(o) if o != 0 => o,
        _ => return,
    };
    let ring = match read_ptr(object + RING_OFFSET) {
        Some(r) if r != 0 => r,
        _ => return,
    };
    let mut mbi = MemoryBasicInformation::default();
    if VirtualQuery(
        ring as LPCVOID,
        &mut mbi,
        std::mem::size_of::<MemoryBasicInformation>(),
    ) != 0
    {
        log_msg(&format!(
            "[EffectFix] Prim ring {:#X}: protect={:#X}, write_combined={}",
            ring,
            mbi.protect,
            (mbi.protect & PAGE_WRITECOMBINE) != 0
        ));
    }
}

unsafe fn apply_patch() -> bool {
    let hits = scan_pattern(Some(MODULE), PATTERN);
    if hits.len() != 1 {
        log_msg(&format!(
            "[EffectFix] Pattern matches {} (expected 1).",
            hits.len()
        ));
        return false;
    }
    let base = hits[0];
    let target = base + PATCH_OFFSET;
    let original = std::slice::from_raw_parts(target as *const u8, PATCH_LENGTH);
    if original != EXPECTED.as_slice() {
        log_msg("[EffectFix] Bytes mismatch. Game updated?");
        return false;
    }
    probe_write_combined(base);
    if !write_code(target, &REPLACEMENT) {
        log_msg("[EffectFix] VirtualProtect / write failed.");
        return false;
    }
    log_msg(&format!("[EffectFix] Success! Patched at: {:#X}", target));
    true
}

fn worker() {
    init_log(NAME);
    log_msg("[EffectFix] DLL loaded (Rust build). Waiting 10 seconds for game initialization...");
    unsafe { Sleep(10_000) };

    for attempt in 1..=30 {
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { apply_patch() })).unwrap_or(false);
        if ok {
            return;
        }
        if attempt < 30 {
            unsafe { Sleep(2_000) };
        }
    }
    log_msg("[EffectFix] Failed after 30 attempts.");
    STARTED.store(false, Ordering::Release);
}

unsafe extern "system" fn thread_proc(_param: *mut std::ffi::c_void) -> u32 {
    let _ = catch_unwind(AssertUnwindSafe(worker));
    0
}

#[no_mangle]
pub extern "C" fn Load() -> bool {
    if STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }
    let thread = unsafe {
        CreateThread(
            ptr::null_mut(),
            0,
            Some(thread_proc),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
        )
    };
    if thread.is_null() {
        STARTED.store(false, Ordering::Release);
        return false;
    }
    unsafe { CloseHandle(thread) };
    true
}

#[no_mangle]
pub extern "system" fn DllMain(hmodule: HMODULE, reason: u32, _reserved: *mut std::ffi::c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        set_hmodule(hmodule);
        unsafe { DisableThreadLibraryCalls(hmodule) };
        Load();
    }
    1
}
