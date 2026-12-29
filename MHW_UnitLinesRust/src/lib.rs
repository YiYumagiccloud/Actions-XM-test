//! MHW_UnitLines (Update Threads) —— Rust 零依赖重构版
//!
//! 对齐 C++ 版行为，并并入 mhw-cpuopt 0.15/0.16 的更新：
//!   - 特征码必须唯一命中，且目标字节为原生阈值 0x3C (60 us)
//!   - 将 sMhUnit 构造函数的阈值改为 0x28 (40 us)，让更多对象更新进入 job 线程
//!   - 持续监控：游戏若重置该字段则重新写回（0.15.0 修复「正常游戏下未生效」的问题）
//!   - 日志输出到 DLL 同目录 MHW_UnitLines.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use win32::*;

const NAME: &str = "MHW_UnitLines";
const NATIVE_THRESHOLD: u8 = 0x3C; // 60 us
const NEW_THRESHOLD: u8 = 0x28; // 40 us
const PATCH_OFFSET: usize = 7;

/// sMhUnit 构造函数中的阈值赋值：mov dword ptr [rbx+0x4A58], 3Ch
const PATTERN: &[i32] = &[
    0x48, 0xC7, 0x83, 0x58, 0x4A, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00,
];

static STARTED: AtomicBool = AtomicBool::new(false);

unsafe fn apply_once() -> Option<usize> {
    let hits = scan_pattern(Some("MonsterHunterWorld.exe"), PATTERN);
    if hits.len() != 1 {
        log_msg(&format!(
            "[UnitLines] Pattern matches {} (expected 1), aborting.",
            hits.len()
        ));
        return None;
    }
    let target = hits[0] + PATCH_OFFSET;
    let current = read_u8(target)?;
    if current != NATIVE_THRESHOLD && current != NEW_THRESHOLD {
        log_msg(&format!(
            "[UnitLines] Byte mismatch at {:#X}: 0x{:02X} (expected 0x{:02X}). Game updated?",
            target, current, NATIVE_THRESHOLD
        ));
        return None;
    }
    if current == NEW_THRESHOLD {
        return Some(target);
    }
    let prot = ScopedProtect::new(target, 1, PAGE_EXECUTE_READWRITE);
    if !prot.ok {
        log_msg("[UnitLines] VirtualProtect failed.");
        return None;
    }
    if !write_u8(target, NEW_THRESHOLD) {
        log_msg("[UnitLines] Write failed.");
        return None;
    }
    log_msg(&format!(
        "[UnitLines] Success! Threshold changed 60 -> 40 us at: {:#X}",
        target
    ));
    Some(target)
}

fn worker() {
    init_log(NAME);
    log_msg("[UnitLines] DLL loaded (Rust build). Waiting 10 seconds for game initialization...");
    unsafe { Sleep(10_000) };

    let mut target: Option<usize> = None;
    for attempt in 1..=30 {
        let result = catch_unwind(AssertUnwindSafe(|| unsafe { apply_once() }));
        match result {
            Ok(Some(addr)) => {
                target = Some(addr);
                break;
            }
            Ok(None) => {}
            Err(_) => log_msg("[UnitLines] Exception caught while patching."),
        }
        if attempt < 30 {
            unsafe { Sleep(2_000) };
        }
    }
    if target.is_none() {
        log_msg("[UnitLines] Failed after 30 attempts.");
        STARTED.store(false, Ordering::Release);
        return;
    }
    let addr = target.unwrap();
    log_msg("[UnitLines] Monitoring threshold to guard against game resets...");
    while STARTED.load(Ordering::Acquire) {
        unsafe { Sleep(500) };
        if unsafe { read_u8(addr) } == Some(NEW_THRESHOLD) {
            continue;
        }
        let result = catch_unwind(AssertUnwindSafe(|| unsafe {
            let prot = ScopedProtect::new(addr, 1, PAGE_EXECUTE_READWRITE);
            if prot.ok && write_u8(addr, NEW_THRESHOLD) {
                log_msg("[UnitLines] Threshold was reset by the game, reapplied.");
            }
        }));
        if result.is_err() {
            log_msg("[UnitLines] Exception caught while monitoring.");
        }
    }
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
