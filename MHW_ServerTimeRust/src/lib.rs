//! MHW_ServerTime —— Rust 零依赖重构版
//!
//! 与 C++ 版行为一致，并并入 mhw-cpuopt 0.16+ 的更新：
//!   - 双特征唯一性校验 + Steam context/import 操作数交叉验证
//!   - Hook Steam 服务器时间查询与日期格式化两个函数（近址 trampoline）
//!   - 缓存 1 秒内的服务器时间，避免每帧多次进入 Steam 锁等待
//!   - 零依赖实现 UTC (gmtime) 分解，替代 CRT _gmtime64_s
//!   - 日志输出到 DLL 同目录 MHW_ServerTime.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use win32::*;

const NAME: &str = "MHW_ServerTime";
const MODULE: &str = "MonsterHunterWorld.exe";
const STATE_SLOT: usize = 0x60;
const FLAG_OFFSETS: [usize; 3] = [0x260, 0x10, 0xBFF0];
const REUSE_FOR_MS: u32 = 1000;

const QUERY_PATTERN: &[i32] = &[
    0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0xDA, 0x48, 0x8B, 0xF9, 0x48, 0x85, 0xD2, 0x75, 0x0D,
    0x32, 0xC0, 0x48, 0x8B, 0x5C, 0x24, 0x30, 0x48, 0x83, 0xC4, 0x20, 0x5F, 0xC3, 0x48, 0x8D, 0x0D, -1, -1, -1, -1,
    0xFF, 0x15, -1, -1, -1, -1, 0x48, 0x83, 0x38, 0x00, 0x74, 0x3B, 0x48, 0x8B, 0x07, 0x48, 0x8B, 0xCF, 0xFF, 0x50, 0x60, 0x83, 0xF8, 0x02, 0x75, 0x2D,
    0x48, 0x8D, 0x0D, -1, -1, -1, -1, 0x40, 0xB7, 0x01, 0xFF, 0x15, -1, -1, -1, -1, 0x48, 0x8B, 0x08, 0x48, 0x8B, 0x01, 0xFF, 0x50, 0x18, 0x8B, 0xC0, 0x48, 0x89, 0x03,
];

const DATE_PATTERN: &[i32] = &[
    0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x33, 0xC0, 0x48, 0x8D, 0x0D, -1, -1, -1, -1, 0x48, 0x89, 0x02,
    0x48, 0x8B, 0xDA, 0x48, 0x89, 0x42, 0x08, 0x48, 0x89, 0x42, 0x10, 0x48, 0x89, 0x42, 0x18, 0x88, 0x42, 0x20,
    0xFF, 0x15, -1, -1, -1, -1, 0x48, 0x8B, 0x08, 0x48, 0x8B, 0x01, 0xFF, 0x50, 0x18, 0x48, 0x8B, 0x0D, -1, -1, -1, -1,
    0x8B, 0xC0, 0x48, 0x8B, 0x89, 0x60, 0x02, 0x00, 0x00, 0x48, 0x85, 0xC9, 0x74, 0x15, 0x48, 0x8B, 0x49, 0x10,
    0x48, 0x85, 0xC9, 0x74, 0x0C, 0x0F, 0xB6, 0x89, 0xF0, 0xBF, 0x00, 0x00, 0x80, 0xE1, 0x01, 0xEB, 0x02, 0x32, 0xC9,
    0x88, 0x4B, 0x20, 0x48, 0x8D, 0x4B, 0x18, 0x48, 0x89, 0x43, 0x18, 0xE8, -1, -1, -1, -1, 0x8B, 0x48, 0x14, 0x81, 0xC1,
    0x6C, 0x07, 0x00, 0x00, 0x89, 0x0B,
];

static STARTED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static REUSE_MS: AtomicU32 = AtomicU32::new(REUSE_FOR_MS);
static KEPT: AtomicU64 = AtomicU64::new(0); // server_seconds << 32 | ms32()
static FLAG_GLOBAL: AtomicUsize = AtomicUsize::new(0);
static QUERY_ORIG: AtomicUsize = AtomicUsize::new(0);
static DATE_ORIG: AtomicUsize = AtomicUsize::new(0);

type QueryFn = unsafe extern "C" fn(usize, *mut u64) -> i8;
type DateFn = unsafe extern "C" fn(usize, usize) -> usize;

fn fresh(value: &mut u32) -> bool {
    let k = KEPT.load(Ordering::Relaxed);
    if k == 0 {
        return false;
    }
    let age = ms32().wrapping_sub(k as u32);
    if age >= REUSE_MS.load(Ordering::Relaxed) {
        return false;
    }
    *value = (k >> 32) as u32 + age / 1000;
    true
}

fn keep(value: u32) {
    KEPT.store((value as u64) << 32 | ms32() as u64, Ordering::Relaxed);
}

unsafe fn read_flag(flag: &mut u8) -> bool {
    let global = FLAG_GLOBAL.load(Ordering::Relaxed);
    if global == 0 {
        return false;
    }
    let mut p = match read_ptr(global) {
        Some(v) if v != 0 => v,
        _ => return false,
    };
    *flag = 0;
    p = match read_ptr(p + FLAG_OFFSETS[0]) {
        Some(v) if v != 0 => v,
        None => return true,
        _ => return true,
    };
    p = match read_ptr(p + FLAG_OFFSETS[1]) {
        Some(v) if v != 0 => v,
        None => return true,
        _ => return true,
    };
    if let Some(v) = read_u8(p + FLAG_OFFSETS[2]) {
        *flag = v & 1;
    }
    true
}

/// 零依赖 UTC 分解（ Howard Hinnant civil_from_days，等价于 _gmtime64_s）。
fn gmtime_parts(secs: u64) -> [u32; 6] {
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        y += 1;
    }
    [
        y as u32,
        month as u32,
        day as u32,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
    ]
}

unsafe extern "C" fn query_detour(session: usize, out: *mut u64) -> i8 {
    let next: QueryFn = std::mem::transmute(QUERY_ORIG.load(Ordering::Acquire));
    let on = ACTIVE.load(Ordering::Relaxed);
    let mut value = 0u32;
    if out.is_null() || !on || !fresh(&mut value) {
        let r = next(session, out);
        if on && !out.is_null() && r == 1 {
            keep((*out) as u32);
        }
        return r;
    }
    // 仅在 session state == 2 时游戏走 Steam 分支
    let vtable = match read_ptr(session) {
        Some(v) if v != 0 => v,
        _ => return next(session, out),
    };
    let state_fn = match read_ptr(vtable + (STATE_SLOT / 8) * 8) {
        Some(f) if f != 0 => f,
        _ => return next(session, out),
    };
    let state_fn: unsafe extern "C" fn(usize) -> u32 = std::mem::transmute(state_fn);
    if state_fn(session) != 2 {
        return next(session, out);
    }
    *out = value as u64;
    1
}

unsafe extern "C" fn date_detour(self_: usize, out: usize) -> usize {
    let next: DateFn = std::mem::transmute(DATE_ORIG.load(Ordering::Acquire));
    let on = ACTIVE.load(Ordering::Relaxed);
    let mut value = 0u32;
    let mut flag = 0u8;
    if !on || out == 0 || !fresh(&mut value) || !read_flag(&mut flag) {
        let r = next(self_, out);
        if on && out != 0 {
            if let Some(v) = read_u32(out + 0x18) {
                keep(v);
            }
        }
        return r;
    }
    let parts = gmtime_parts(value as u64);
    let d = out as *mut u32;
    for (i, part) in parts.iter().enumerate() {
        ptr::write_volatile(d.add(i), *part);
    }
    let _ = write_u64(out + 0x18, value as u64);
    let _ = write_u8(out + 0x20, flag);
    out
}

unsafe fn write_u64(addr: usize, value: u64) -> bool {
    let prot = ScopedProtect::new(addr, 8, PAGE_READWRITE);
    prot.ok && is_writable(addr, 8) && {
        ptr::write_volatile(addr as *mut u64, value);
        true
    }
}

unsafe fn write_u8(addr: usize, value: u8) -> bool {
    let prot = ScopedProtect::new(addr, 1, PAGE_READWRITE);
    prot.ok && is_writable(addr, 1) && {
        ptr::write_volatile(addr as *mut u8, value);
        true
    }
}

unsafe fn install_one(site: usize, detour: usize) -> Option<usize> {
    let cave = alloc_near(site, 0x100, 0x7FFF_0000)?;
    let tramp = alloc_near(site, 0x100, 0x7FFF_0000)?;

    // 逐字节对齐 C++ 版 trampoline：mov [rsp+8],rbx（重放被覆盖的 5 字节）
    // 然后 mov rax, site+5; jmp rax
    let mut tramp_code = Vec::with_capacity(19);
    tramp_code.extend_from_slice(&[0x48, 0x89, 0x5C, 0x24, 0x08]);
    tramp_code.extend_from_slice(&[0x48, 0xB8]);
    tramp_code.extend_from_slice(&((site + 5) as u64).to_le_bytes());
    tramp_code.extend_from_slice(&[0xFF, 0xE0]);
    if !write_code(tramp, &tramp_code) {
        return None;
    }

    let mut c = [0u8; 12];
    c[..2].copy_from_slice(&[0x48, 0xB8]);
    c[2..10].copy_from_slice(&(detour as u64).to_le_bytes());
    c[10..12].copy_from_slice(&[0xFF, 0xE0]);
    if !write_code(cave, &c) {
        return None;
    }

    let rel = (cave as isize - (site as isize + 5)) as i32;
    let mut patch = [0u8; 5];
    patch[0] = 0xE9;
    patch[1..5].copy_from_slice(&rel.to_le_bytes());
    if !write_code(site, &patch) {
        return None;
    }
    Some(tramp)
}

unsafe fn setup_hooks() -> bool {
    let qhits = scan_pattern(Some(MODULE), QUERY_PATTERN);
    let dhits = scan_pattern(Some(MODULE), DATE_PATTERN);
    if qhits.len() != 1 || dhits.len() != 1 {
        log_msg(&format!(
            "[ServerTime] Pattern counts: query={}, date={} (expected 1 each).",
            qhits.len(),
            dhits.len()
        ));
        return false;
    }
    let query_site = qhits[0];
    let date_site = dhits[0];

    // 0.16+ 交叉校验：两处函数调用的是同一组 Steam 接口
    let context = match rip_target(date_site, 0x0C, 7, 3) {
        Some(v) => v,
        None => return false,
    };
    let import = match rip_target(date_site, 0x28, 6, 2) {
        Some(v) => v,
        None => return false,
    };
    for (at, len, disp_at) in [(0x22usize, 7usize, 3usize), (0x43, 7, 3)] {
        if rip_target(query_site, at, len, disp_at) != Some(context) {
            log_msg("[ServerTime] Steam context operand mismatch.");
            return false;
        }
    }
    for (at, len, disp_at) in [(0x29usize, 6usize, 2usize), (0x4D, 6, 2)] {
        if rip_target(query_site, at, len, disp_at) != Some(import) {
            log_msg("[ServerTime] Steam import operand mismatch.");
            return false;
        }
    }
    let flag_global = match rip_target(date_site, 0x37, 7, 3) {
        Some(v) if v > 0x10000 => v,
        _ => return false,
    };
    FLAG_GLOBAL.store(flag_global, Ordering::Release);

    let qtramp = match install_one(query_site, query_detour as *const () as usize) {
        Some(t) => t,
        None => return false,
    };
    QUERY_ORIG.store(qtramp, Ordering::Release);

    let dtramp = match install_one(date_site, date_detour as *const () as usize) {
        Some(t) => t,
        None => return false,
    };
    DATE_ORIG.store(dtramp, Ordering::Release);

    ACTIVE.store(true, Ordering::Release);
    log_msg(&format!(
        "[ServerTime] Hooks installed: query={:#X}, date={:#X}, flag_global={:#X}",
        query_site, date_site, flag_global
    ));
    true
}

fn worker() {
    init_log(NAME);
    log_msg("[ServerTime] DLL loaded (Rust build). Waiting 10 seconds...");
    unsafe { Sleep(10_000) };

    for attempt in 1..=30 {
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { setup_hooks() })).unwrap_or(false);
        if ok {
            return;
        }
        if attempt < 30 {
            unsafe { Sleep(2_000) };
        }
    }
    log_msg("[ServerTime] Failed after 30 attempts.");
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
