//! MHW_SleepLimiter —— Rust 零依赖重构版
//!
//! 与 C++ 版行为逐字节一致：
//!   - 扫描 sMain 时间限制器函数，入口 5 字节 rel32 JMP 到近址代码洞穴
//!   - 洞穴保存易失寄存器，调用 SleepLogic(rcx = sMain)，重放原 5 字节后跳回
//!   - SleepLogic 按游戏的 QPC 计时公式计算剩余时间，用高分辨率可等待定时器
//!     睡到距下一帧约 1ms 处（最多 100ms），把 CPU 核心还给系统
//!   - 日志输出到 DLL 同目录 MHW_SleepLimiter.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use win32::*;

const NAME: &str = "MHW_SleepLimiter";
const MODULE: &str = "MonsterHunterWorld.exe";

const TIMING_PATTERN: &[i32] = &[
    0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x48, 0x89, 0x7C, 0x24, 0x20, 0x41,
    0x56, 0x48, 0x83, 0xEC, 0x60, 0x80, 0xB9, 0x8C, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8B, 0xD9, 0x8B,
    0x81, 0xD0, 0x00, 0x00, 0x00, 0x89, 0x81, 0xCC, 0x00, 0x00, 0x00,
];

static STARTED: AtomicBool = AtomicBool::new(false);
static TIMER_HANDLE: AtomicUsize = AtomicUsize::new(0);
static TIMER_FAILED: AtomicBool = AtomicBool::new(false);

extern "C" fn sleep_logic(smain: usize) {
    if smain == 0 || TIMER_FAILED.load(Ordering::Acquire) {
        return;
    }
    let timer = TIMER_HANDLE.load(Ordering::Acquire);
    let timer = if timer == 0 {
        let h = unsafe {
            CreateWaitableTimerExW(
                ptr::null_mut(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        if h.is_null() {
            TIMER_FAILED.store(true, Ordering::Release);
            log_msg("[SleepLimiter] High-resolution waitable timer unavailable; game spin stays.");
            return;
        }
        TIMER_HANDLE.store(h as usize, Ordering::Release);
        h
    } else {
        timer as HANDLE
    };

    let scale = unsafe { read_f32(smain + 0x58) };
    let max_fps = unsafe { read_f32(smain + 0x5C) };
    let mode = unsafe { read_u8(smain + 0x60) };
    let scaled = unsafe { read_u64(smain + 0x70) };
    let reference = unsafe { read_u64(smain + 0x78) };
    let last = unsafe { read_i64(smain + 0x80) };
    let (Some(scale), Some(max_fps), Some(mode), Some(scaled), Some(reference), Some(last)) =
        (scale, max_fps, mode, scaled, reference, last)
    else {
        return;
    };
    if mode != 0 || !(1.0..=1000.0).contains(&scale) || !(10.0..=1000.0).contains(&max_fps) {
        return;
    }
    let freq = qpc_freq();
    if freq <= 0 {
        return;
    }
    let now = qpc_now();
    let last = if last == 0 || last > now { now } else { last };
    let delta = (now - last) as i32;
    let add = (delta as f64 * scale as f64) as i32 as u32;
    let sum = scaled.wrapping_add(add as u64);
    let elapsed = sum.wrapping_sub(reference) as u32 as i32;
    let seconds = (scale as f64 / max_fps as f64 - elapsed as f64 / freq as f64) / scale as f64;
    if !seconds.is_finite() {
        return;
    }
    const MARGIN: f64 = 1000.0 * 1e-6; // 预留 1ms 给游戏自旋
    let sleep_sec = seconds - MARGIN;
    if sleep_sec < 100e-6 {
        return;
    }
    let max_sleep = if sleep_sec < 0.1 { sleep_sec } else { 0.1 };
    let due = -(max_sleep * 1e7) as i64; // 相对时间，100ns 单位
    unsafe {
        if SetWaitableTimer(timer, &due, 0, None, ptr::null_mut(), 0) != 0 {
            WaitForSingleObject(timer, 200);
        }
    }
}

unsafe fn setup_hook() -> bool {
    let hits = scan_pattern(Some(MODULE), TIMING_PATTERN);
    if hits.len() != 1 {
        log_msg(&format!(
            "[SleepLimiter] Pattern matches {} (expected 1).",
            hits.len()
        ));
        return false;
    }
    let timing_addr = hits[0];
    let cave = match alloc_near(timing_addr, 0x100, 0x7FFF_0000) {
        Some(c) => c,
        None => {
            log_msg("[SleepLimiter] AllocNear failed.");
            return false;
        }
    };

    let mut p: Vec<u8> = Vec::with_capacity(0x60);
    // 保存易失寄存器（rcx = sMain 参数，必须第一个 push）
    p.extend_from_slice(&[0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x50, 0x41, 0x52, 0x41, 0x53]);
    // Shadow space & call sleep_logic
    p.extend_from_slice(&[0x48, 0x83, 0xEC, 0x20]);
    p.extend_from_slice(&[0x48, 0xB8]);
    p.extend_from_slice(&(sleep_logic as *const () as usize as u64).to_le_bytes());
    p.extend_from_slice(&[0xFF, 0xD0]);
    p.extend_from_slice(&[0x48, 0x83, 0xC4, 0x20]);
    // 恢复易失寄存器
    p.extend_from_slice(&[0x41, 0x5B, 0x41, 0x5A, 0x58, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59]);
    // 重放被覆盖的 5 字节：mov [rsp+10h], rbx
    p.extend_from_slice(&[0x48, 0x89, 0x5C, 0x24, 0x10]);
    // mov rax, ret; jmp rax
    p.extend_from_slice(&[0x48, 0xB8]);
    p.extend_from_slice(&((timing_addr + 5) as u64).to_le_bytes());
    p.extend_from_slice(&[0xFF, 0xE0]);

    if !write_code(cave, &p) {
        return false;
    }
    let rel = (cave as isize - (timing_addr as isize + 5)) as i32;
    let mut patch = [0u8; 5];
    patch[0] = 0xE9;
    patch[1..5].copy_from_slice(&rel.to_le_bytes());
    if !write_code(timing_addr, &patch) {
        return false;
    }
    log_msg(&format!(
        "[SleepLimiter] Hook installed at {:#X} -> cave {:#X}",
        timing_addr, cave
    ));
    true
}

fn worker() {
    init_log(NAME);
    log_msg("[SleepLimiter] DLL loaded (Rust build). Waiting 10 seconds...");
    unsafe { Sleep(10_000) };

    for attempt in 1..=30 {
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { setup_hook() })).unwrap_or(false);
        if ok {
            return;
        }
        if attempt < 30 {
            unsafe { Sleep(2_000) };
        }
    }
    log_msg("[SleepLimiter] Failed after 30 attempts.");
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
