//! MHW_DisableVolumeFog —— Rust 零依赖重构版
//!
//! 与 C++ 版行为一致：
//!   - Hook cSystem::Ctor，记录所有构造的单例（最多 8192 个）
//!   - 通过 vtable[4] 获取 DTI 名称，定位 "sVolumeRenderer"
//!   - 持续将 sVolumeRenderer + 0x38 的 bool 写为 false，关闭体积雾
//!   - 用 VirtualQuery 校验内存替代 C++ SEH，避免访问无效指针崩溃
//!   - 日志输出到 DLL 同目录 MHW_DisableVolumeFog.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use win32::*;

const NAME: &str = "MHW_DisableVolumeFog";
const MODULE: &str = "MonsterHunterWorld.exe";
const CTOR_PATTERN: &[i32] = &[
    0x48, 0x83, 0xC1, 0x08, 0xFF, 0x15, -1, -1, -1, -1,
    0x48, 0x8B, 0xC3, 0xC6, 0x43, 0x30, 0x01,
    0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3,
];
const CTOR_OFFSET: isize = -19;
const PATCH_LENGTH: usize = 6;
const CAVE_SIZE: usize = 0x100;
const VOLUME_RENDERER_ENABLED_OFFSET: usize = 0x38;
const MAX_SINGLETONS: usize = 8192;

static STARTED: AtomicBool = AtomicBool::new(false);
static SINGLETONS: [AtomicUsize; MAX_SINGLETONS] = [const { AtomicUsize::new(0) }; MAX_SINGLETONS];
static SINGLETON_COUNT: AtomicUsize = AtomicUsize::new(0);
static VOLUME_RENDERER: AtomicUsize = AtomicUsize::new(0);

extern "C" fn record_singleton(this_ptr: usize) {
    let idx = SINGLETON_COUNT.fetch_add(1, Ordering::AcqRel);
    if idx < MAX_SINGLETONS {
        SINGLETONS[idx].store(this_ptr, Ordering::Release);
    }
}

unsafe fn is_executable(addr: usize) -> bool {
    let mut mbi = MemoryBasicInformation::default();
    if VirtualQuery(addr as LPCVOID, &mut mbi, std::mem::size_of::<MemoryBasicInformation>()) == 0 {
        return false;
    }
    mbi.state == MEM_COMMIT
        && mbi.protect != PAGE_NOACCESS
        && (mbi.protect & PAGE_GUARD) == 0
        && (mbi.protect & 0xF0) != 0 // PAGE_EXECUTE / _READ / _READWRITE / _WRITECOPY
}

unsafe fn get_dti_safe(inst: usize) -> Option<usize> {
    let vtable = read_ptr(inst)?;
    if vtable == 0 {
        return None;
    }
    let fn_addr = read_ptr(vtable + 4 * std::mem::size_of::<usize>())?;
    if fn_addr == 0 || !is_executable(fn_addr) {
        return None;
    }
    let get_dti: extern "C" fn(usize) -> usize = std::mem::transmute(fn_addr);
    Some(get_dti(inst))
}

unsafe fn is_readable_string(addr: usize) -> bool {
    let Some(first) = read_u8(addr) else { return false };
    if !((first >= b'a' && first <= b'z') || (first >= b'A' && first <= b'Z') || first == b'_') {
        return false;
    }
    for i in 1..128 {
        match read_u8(addr + i) {
            Some(0) => return true,
            Some(ch) if (0x20..=0x7E).contains(&ch) => continue,
            _ => return false,
        }
    }
    false
}

unsafe fn read_dti_name_safe(dti: usize) -> Option<String> {
    const CANDIDATES: [usize; 5] = [0x20, 0x28, 0x08, 0x10, 0x18];
    for &off in &CANDIDATES {
        let name_ptr = match read_u64(dti + off) {
            Some(p) if p >= 0x10000 => p as usize,
            _ => continue,
        };
        if is_readable_string(name_ptr) {
            let mut bytes = Vec::with_capacity(128);
            for i in 0..128 {
                match read_u8(name_ptr + i) {
                    Some(0) => break,
                    Some(ch) => bytes.push(ch),
                    None => break,
                }
            }
            if let Ok(name) = String::from_utf8(bytes) {
                return Some(name);
            }
        }
        if (0x1400_0000_0000..0x1500_0000_0000).contains(&name_ptr) {
            if let Some(first) = read_u8(name_ptr) {
                if (first >= b'a' && first <= b'z') || (first >= b'A' && first <= b'Z') {
                    let mut bytes = Vec::with_capacity(128);
                    for i in 0..128 {
                        match read_u8(name_ptr + i) {
                            Some(0) => break,
                            Some(ch) if (0x20..=0x7E).contains(&ch) => bytes.push(ch),
                            _ => break,
                        }
                    }
                    if let Ok(name) = String::from_utf8(bytes) {
                        return Some(name);
                    }
                }
            }
        }
    }
    None
}

unsafe fn try_write_bool(addr: usize, value: bool) -> bool {
    let prot = ScopedProtect::new(addr, 1, PAGE_READWRITE);
    if !prot.ok {
        return false;
    }
    write_u8(addr, if value { 1 } else { 0 })
}

unsafe fn install_csystem_ctor_hook() -> bool {
    let hits = scan_pattern(Some(MODULE), CTOR_PATTERN);
    if hits.len() != 1 {
        return false;
    }
    let ctor_addr = (hits[0] as isize + CTOR_OFFSET) as usize;
    let entry = std::slice::from_raw_parts(ctor_addr as *const u8, 6);
    if entry[0] != 0x40 || entry[1] != 0x53 || entry[2] != 0x48 || entry[3] != 0x83 || entry[4] != 0xEC {
        return false;
    }
    let stack_sub = entry[5];
    let return_addr = ctor_addr + PATCH_LENGTH;
    let cave = match alloc_near(ctor_addr, CAVE_SIZE, 0x1000_0000) {
        Some(c) => c,
        None => return false,
    };

    let mut code: Vec<u8> = Vec::with_capacity(0x80);
    // 重放被覆盖的序言：push rbx; sub rsp, stackSub
    code.extend_from_slice(&[0x40, 0x53, 0x48, 0x83, 0xEC, stack_sub]);
    // 保存易失寄存器（含 rcx = thisPtr）
    code.extend_from_slice(&[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
    // 32 字节 shadow space + call RecordSingleton
    code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x20]);
    code.extend_from_slice(&[0x48, 0xB8]);
    code.extend_from_slice(&(record_singleton as *const () as usize as u64).to_le_bytes());
    code.extend_from_slice(&[0xFF, 0xD0]);
    code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x20]);
    // 恢复寄存器
    code.extend_from_slice(&[0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58]);
    // jmp rel32 回 ctorAddr + 6
    code.push(0xE9);
    let rel = (return_addr as isize - (cave as isize + code.len() as isize + 4)) as i32;
    code.extend_from_slice(&rel.to_le_bytes());

    if !write_code(cave, &code) {
        return false;
    }
    let jmp_rel = (cave as isize - (ctor_addr as isize + 5)) as i32;
    let mut patch = [0u8; PATCH_LENGTH];
    patch[0] = 0xE9;
    patch[1..5].copy_from_slice(&jmp_rel.to_le_bytes());
    patch[5] = 0x90;
    if !write_code(ctor_addr, &patch) {
        return false;
    }
    log_msg(&format!(
        "[DisableVolumeFog] cSystem::Ctor hooked at {:#X} -> cave {:#X}",
        ctor_addr, cave
    ));
    true
}

unsafe fn try_find_and_disable_volume_renderer() -> bool {
    let count = SINGLETON_COUNT.load(Ordering::Acquire).min(MAX_SINGLETONS);
    for i in 0..count {
        let inst = SINGLETONS[i].load(Ordering::Acquire);
        if inst == 0 {
            continue;
        }
        let dti = match get_dti_safe(inst) {
            Some(d) => d,
            None => continue,
        };
        if read_dti_name_safe(dti).as_deref() == Some("sVolumeRenderer") {
            VOLUME_RENDERER.store(inst, Ordering::Release);
            try_write_bool(inst + VOLUME_RENDERER_ENABLED_OFFSET, false);
            return true;
        }
    }
    false
}

fn worker() {
    init_log(NAME);
    log_msg("[DisableVolumeFog] Worker started (Rust build).");

    let mut hook_installed = false;
    for _ in 0..6000 {
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { install_csystem_ctor_hook() })).unwrap_or(false);
        if ok {
            hook_installed = true;
            break;
        }
        unsafe { Sleep(10) };
    }
    if !hook_installed {
        log_msg("[DisableVolumeFog] Failed to hook cSystem::Ctor, aborting.");
        STARTED.store(false, Ordering::Release);
        return;
    }

    unsafe { Sleep(8_000) };

    let mut found = false;
    for _ in 0..30 {
        if !STARTED.load(Ordering::Acquire) {
            return;
        }
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { try_find_and_disable_volume_renderer() }))
            .unwrap_or(false);
        if ok {
            found = true;
            log_msg("[DisableVolumeFog] Found sVolumeRenderer, forced OFF.");
            break;
        }
        unsafe { Sleep(2_000) };
    }
    if !found {
        log_msg("[DisableVolumeFog] sVolumeRenderer not found yet; will keep retrying.");
    }

    let mut last_retry = unsafe { GetTickCount() };
    while STARTED.load(Ordering::Acquire) {
        unsafe { Sleep(10) };
        let vr = VOLUME_RENDERER.load(Ordering::Acquire);
        if vr == 0 {
            let now = unsafe { GetTickCount() };
            if now.wrapping_sub(last_retry) >= 5000 {
                last_retry = now;
                let ok = catch_unwind(AssertUnwindSafe(|| unsafe { try_find_and_disable_volume_renderer() }))
                    .unwrap_or(false);
                if ok {
                    log_msg("[DisableVolumeFog] Found sVolumeRenderer on retry.");
                }
            }
            continue;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            try_write_bool(vr + VOLUME_RENDERER_ENABLED_OFFSET, false);
        }));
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
