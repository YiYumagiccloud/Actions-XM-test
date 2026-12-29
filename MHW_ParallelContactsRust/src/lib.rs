//! MHW_ParallelContacts —— Rust 零依赖重构版
//!
//! 对齐 C++ 版行为，并并入 mhw-cpuopt 0.17.0 / 0.18.0 的关键安全更新：
//!   - 开启引擎自带的并行碰撞检测（sCollision collider 的 +0x3C setup / +0x3D contact 标志）
//!   - 0.17/0.18 的 contact guard：用 4000 次自旋的 CRITICAL_SECTION 串行化命中反应回调
//!     （hitCheckCallback、executeTargetActiveNodeContact 及四个接触回调），几何查询仍保持并行
//!   - 0.18.0 的门控：6 个守卫 Hook 全部安装成功后才允许打开 contact 标志；否则只开 setup，
//!     避免未加保护的并行命中检测在大战斗中崩溃
//!   - 特征码唯一性校验 + sCollision 布局校验 + 持续维持标志
//!   - 日志输出到 DLL 同目录 MHW_ParallelContacts.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Once;
use win32::*;

const NAME: &str = "MHW_ParallelContacts";
const MODULE: &str = "MonsterHunterWorld.exe";

const COLLISION_OFFSET: usize = 0xAF8E8;
const ACTIVE_OFFSET: usize = 0x8528;
const COLLIDER_OFFSET: usize = 0x84E8;
const SETUP_FLAG_OFFSET: usize = 0x3C;
const CONTACT_FLAG_OFFSET: usize = 0x3D;
const FLAG_REGION_SIZE: usize = 0x3E;

const SETUP_PATTERN: &[i32] = &[
    0x48, 0x8B, 0x05, -1, -1, -1, -1, 0x83, 0xB8, 0xCC, 0x00, 0x00, 0x00, 0x01, 0x0F, 0x95, 0xC0,
    0x88, 0x46, 0x3C, 0x88, 0x46, 0x3D, 0x48, 0x8B, 0x5C, 0x24, 0x70, 0x44, 0x88, 0x76, 0x3E,
];

/// 解析 mhw-cpuopt 的十六进制特征码（"??" 为通配）。
fn parse_sig(s: &str) -> Vec<i32> {
    s.split_whitespace()
        .map(|tok| {
            if tok == "??" {
                -1
            } else {
                u8::from_str_radix(tok, 16).unwrap_or(0xFF) as i32
            }
        })
        .collect()
}

/// contact_guard 的 6 个 Hook 点（来自 mhw-cpuopt 0.18.0 contact_guard.hpp）。
/// patch_len 取函数序言中完整指令的边界，且 >= 14 字节（14 字节绝对跳转 + NOP 填充）。
const GUARD_SIGS: [&str; 6] = [
    // sCollision::NodeList::hitCheckCallback (0x14248A080)
    "4C 8B DC 49 89 5B 08 49 89 6B 10 49 89 73 18 57 41 56 41 57 48 83 EC 50 48 8B BC 24 98 00 00 00 41 8B F1 48 8B 84 24 A0 00 00 00 49 8B E8 44 8B B4 24 90 00 00 00 4C 8B FA F3 0F 10 47 20 48 8B 18 0F 57 05 ?? ?? ?? ?? F3 0F 11 47 20 48 8B 4B 10",
    // sCollision::NodeList::executeTargetActiveNodeContact (0x142489810)
    "40 55 53 57 41 55 41 56 48 8D 6C 24 E0 48 81 EC 20 01 00 00 48 8B DA 4C 8B E9 E8 ?? ?? ?? ?? 48 8B 7B 08 44 8B F0 83 7F 20 00",
    // sub_1412D6D20, cpObjCollision's hit callback
    "4C 8B DC 41 57 48 81 EC 80 00 00 00 48 8B 81 A8 01 00 00 44 8B D2 4C 8B F9 48 85 C0 0F 84 02 05 00 00 F6 40 0C 0E 0F 84 F8 04 00 00",
    // sub_142396960, nearest-contact callback
    "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 48 83 EC 50 0F B6 84 24 A8 00 00 00 48 8B D9 48 8B 0D ?? ?? ?? ?? 49 8B E9",
    // sub_1425109C0, contact list callback
    "40 53 48 83 EC 20 80 B9 C9 01 00 00 00 48 8B D9 75 3B 85 D2 75 37 49 8B 01 49 8B C9",
    // sub_1426A16C0, uGeometry2Collider's contact callback
    "48 89 6C 24 18 48 89 74 24 20 57 48 83 EC 40 49 8B F1 49 8B E8 48 8B F9 85 D2 74 42 83 FA 03 0F 85 4B 01 00 00 48 8B 89 38 01 00 00",
];
const GUARD_PATCH_LEN: [usize; 6] = [15, 20, 19, 15, 16, 15];
const VTABLE_SIG: &str = "E8 ?? ?? ?? ?? 33 D2 48 8D 05 ?? ?? ?? ?? 48 89 03 B9 00 01 00 00";

static STARTED: AtomicBool = AtomicBool::new(false);
static GUARD_READY: AtomicBool = AtomicBool::new(false);
static GUARD_LOCKING: AtomicBool = AtomicBool::new(false);
static NEXT_FN: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
static KNOWN_CALLBACKS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

static mut GUARD_CS: std::mem::MaybeUninit<CriticalSection> = std::mem::MaybeUninit::uninit();
static CS_INIT: Once = Once::new();

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

const SPIN_COUNT: u32 = 4000; // 与 Windows 堆锁 / mhw-cpuopt 0.17.0 一致

unsafe fn cs_ptr() -> *mut CriticalSection {
    ptr::addr_of_mut!(GUARD_CS) as *mut CriticalSection
}

fn init_lock() {
    CS_INIT.call_once(|| unsafe {
        InitializeCriticalSectionEx(cs_ptr(), SPIN_COUNT, CRITICAL_SECTION_NO_DEBUG_INFO);
    });
}

/// 嵌套调用在同一线程内直接放行，避免自死锁。
struct Hold {
    took: bool,
}

impl Hold {
    fn new() -> Self {
        let prev = DEPTH.with(|d| d.replace(d.get() + 1));
        if prev > 0 {
            return Self { took: false };
        }
        unsafe {
            let cs = cs_ptr();
            if TryEnterCriticalSection(cs) == 0 {
                EnterCriticalSection(cs);
            }
        }
        Self { took: true }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if self.took {
            unsafe { LeaveCriticalSection(cs_ptr()) };
        }
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

type Fn10 = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
type JobFn = unsafe extern "C" fn(usize, usize) -> usize;

unsafe extern "C" fn hit_check_detour(
    a1: usize, a2: usize, a3: usize, a4: usize, a5: usize,
    a6: usize, a7: usize, a8: usize, a9: usize, a10: usize,
) -> usize {
    let next: Fn10 = std::mem::transmute(NEXT_FN[0].load(Ordering::Acquire));
    if !GUARD_LOCKING.load(Ordering::Acquire) {
        return next(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10);
    }
    let _hold = Hold::new();
    next(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10)
}

unsafe extern "C" fn job_detour(list: usize, info: usize) -> usize {
    let next: JobFn = std::mem::transmute(NEXT_FN[1].load(Ordering::Acquire));
    if !GUARD_LOCKING.load(Ordering::Acquire) {
        return next(list, info);
    }
    // 未知回调的整个 job 需要加保护；四个已知回调由各自的 detour 保护。
    let callback = if info != 0 { read_ptr(info + 0x18).unwrap_or(0) } else { 0 };
    let known = KNOWN_CALLBACKS.iter().any(|k| callback != 0 && k.load(Ordering::Relaxed) == callback);
    if callback != 0 && !known {
        let _hold = Hold::new();
        return next(list, info);
    }
    next(list, info)
}

unsafe extern "C" fn callback_detour<const S: usize>(
    a1: usize, a2: usize, a3: usize, a4: usize, a5: usize,
    a6: usize, a7: usize, a8: usize, a9: usize, a10: usize,
) -> usize {
    let next: Fn10 = std::mem::transmute(NEXT_FN[S].load(Ordering::Acquire));
    if !GUARD_LOCKING.load(Ordering::Acquire) {
        return next(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10);
    }
    let _hold = Hold::new();
    next(a1, a2, a3, a4, a5, a6, a7, a8, a9, a10)
}

fn detour_addr(i: usize) -> usize {
    match i {
        0 => hit_check_detour as *const () as usize,
        1 => job_detour as *const () as usize,
        2 => callback_detour::<2> as *const () as usize,
        3 => callback_detour::<3> as *const () as usize,
        4 => callback_detour::<4> as *const () as usize,
        _ => callback_detour::<5> as *const () as usize,
    }
}

struct GuardInstall {
    patches: Vec<(usize, Vec<u8>)>,
}

impl GuardInstall {
    fn rollback(&self) {
        GUARD_READY.store(false, Ordering::Release);
        GUARD_LOCKING.store(false, Ordering::Release);
        for (addr, backup) in &self.patches {
            unsafe { restore_code(*addr, backup) };
        }
    }
}

/// 安装 contact guard 的 6 个 Hook；任何一步失败即全部回滚。
unsafe fn install_guard() -> Option<GuardInstall> {
    init_lock();
    let mut state = GuardInstall { patches: Vec::new() };
    for i in 0..6 {
        let pattern = parse_sig(GUARD_SIGS[i]);
        let hits = scan_pattern(Some(MODULE), &pattern);
        if hits.len() != 1 {
            log_msg(&format!(
                "[ParallelContacts] Guard site {} matched {} times (expected 1); disabling guard.",
                i,
                hits.len()
            ));
            state.rollback();
            return None;
        }
        let target = hits[0];
        let len = GUARD_PATCH_LEN[i];
        let orig = std::slice::from_raw_parts(target as *const u8, len).to_vec();
        let cave = match make_trampoline(target, &orig, target + len) {
            Some(c) => c,
            None => {
                log_msg(&format!("[ParallelContacts] Guard site {} trampoline failed.", i));
                state.rollback();
                return None;
            }
        };
        NEXT_FN[i].store(cave, Ordering::Release);
        let backup = match hook_abs_jmp(target, detour_addr(i), len) {
            Some(b) => b,
            None => {
                log_msg(&format!("[ParallelContacts] Guard site {} hook failed.", i));
                state.rollback();
                return None;
            }
        };
        state.patches.push((target, backup));
    }
    // 四个已知回调地址，用于 job detour 的判断
    for (i, slot) in KNOWN_CALLBACKS.iter().enumerate() {
        let addr = NEXT_FN[2 + i].load(Ordering::Acquire);
        // 记录原始入口（trampoline 前的地址）即可用于比较
        let pattern = parse_sig(GUARD_SIGS[2 + i]);
        if let Some(&hit) = scan_pattern(Some(MODULE), &pattern).first() {
            slot.store(hit, Ordering::Relaxed);
        } else {
            let _ = addr;
        }
    }
    GUARD_READY.store(true, Ordering::Release);
    log_msg("[ParallelContacts] Contact guard installed (6/6 hooks, 4000-spin lock).");
    Some(state)
}

#[derive(Clone, Copy)]
struct Targets {
    smain_global: usize,
    collider: usize,
    expected_vtable: Option<usize>,
}

unsafe fn locate() -> Option<Targets> {
    let hits = scan_pattern(Some(MODULE), SETUP_PATTERN);
    if hits.len() != 1 {
        log_msg(&format!(
            "[ParallelContacts] Setup pattern matches {} (expected 1).",
            hits.len()
        ));
        return None;
    }
    let smain_global = rip_target(hits[0], 0, 7, 3)?;
    let smain = read_ptr(smain_global)?;
    if smain == 0 {
        return None;
    }
    let collision = read_ptr(smain + COLLISION_OFFSET)?;
    if collision == 0 {
        return None;
    }
    // 原作者 0.16+ 的 sCollision 布局校验
    let active = read_u8(collision + ACTIVE_OFFSET)?;
    if active > 1 {
        log_msg("[ParallelContacts] sCollision layout mismatch (active byte out of range).");
        return None;
    }
    let expected_vtable = {
        let vhits = scan_pattern(Some(MODULE), &parse_sig(VTABLE_SIG));
        if vhits.len() == 1 {
            match rip_target(vhits[0], 7, 7, 3) {
                Some(v) if v > 0x10000 => Some(v),
                _ => None,
            }
        } else {
            None
        }
    };
    if let Some(vt) = expected_vtable {
        if read_ptr(collision)? != vt {
            log_msg("[ParallelContacts] sCollision vtable mismatch; aborting.");
            return None;
        }
    }
    Some(Targets {
        smain_global,
        collider: collision + COLLIDER_OFFSET,
        expected_vtable,
    })
}

unsafe fn set_flags(collider: usize, guard_ready: bool) -> bool {
    let setup_addr = collider + SETUP_FLAG_OFFSET;
    let contact_addr = collider + CONTACT_FLAG_OFFSET;
    let guard = ScopedProtect::new(collider, FLAG_REGION_SIZE, PAGE_READWRITE);
    if !guard.ok {
        return false;
    }
    if read_u8(setup_addr) == Some(0) && !write_u8(setup_addr, 1) {
        return false;
    }
    let mut contact_on = false;
    if guard_ready {
        if read_u8(contact_addr) == Some(0) && !write_u8(contact_addr, 1) {
            return false;
        }
        contact_on = read_u8(contact_addr) == Some(1);
    } else {
        log_msg("[ParallelContacts] Contact guard unavailable: contact pass stays OFF (0.18.0 safety gate).");
    }
    GUARD_LOCKING.store(contact_on, Ordering::Release);
    true
}

fn worker() {
    init_log(NAME);
    log_msg("[ParallelContacts] DLL loaded (Rust build). Waiting 10 seconds...");
    unsafe { Sleep(10_000) };

    let mut _guard: Option<GuardInstall> = None;
    let mut targets: Option<Targets> = None;
    for attempt in 1..=30 {
        let result = catch_unwind(AssertUnwindSafe(|| unsafe {
            let t = locate()?;
            let g = install_guard();
            let ready = g.is_some();
            if !set_flags(t.collider, ready) {
                if let Some(g) = g {
                    g.rollback();
                }
                return None;
            }
            Some((t, g))
        }));
        match result {
            Ok(Some((t, g))) => {
                _guard = g;
                targets = Some(t);
                log_msg(&format!(
                    "[ParallelContacts] Success! Collider at {:#X}, guard={}",
                    t.collider,
                    GUARD_READY.load(Ordering::Acquire)
                ));
                break;
            }
            Ok(None) => {}
            Err(_) => log_msg("[ParallelContacts] Exception caught while applying patches."),
        }
        if attempt < 30 {
            unsafe { Sleep(2_000) };
        }
    }
    let targets = match targets {
        Some(t) => t,
        None => {
            log_msg("[ParallelContacts] Failed after 30 attempts.");
            STARTED.store(false, Ordering::Release);
            return;
        }
    };

    // 持续维持标志（游戏可能在某阶段重置），并校验 sCollision 未漂移
    let guard_ready = GUARD_READY.load(Ordering::Acquire);
    while STARTED.load(Ordering::Acquire) {
        unsafe { Sleep(500) };
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe {
            if let Some(vt) = targets.expected_vtable {
                let smain = read_ptr(targets.smain_global).unwrap_or(0);
                let collision = if smain != 0 {
                    read_ptr(smain + COLLISION_OFFSET).unwrap_or(0)
                } else {
                    0
                };
                if collision == 0 || read_ptr(collision).unwrap_or(0) != vt {
                    return false;
                }
            }
            let want_setup = read_u8(targets.collider + SETUP_FLAG_OFFSET) == Some(0);
            let want_contact = guard_ready && read_u8(targets.collider + CONTACT_FLAG_OFFSET) == Some(0);
            if want_setup || want_contact {
                set_flags(targets.collider, guard_ready)
            } else {
                true
            }
        }))
        .unwrap_or(false);
        if !ok {
            GUARD_LOCKING.store(false, Ordering::Release);
            log_msg("[ParallelContacts] Layout drift detected, stopped monitoring.");
            break;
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
