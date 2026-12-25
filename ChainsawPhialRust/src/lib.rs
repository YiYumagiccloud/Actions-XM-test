//! ChainsawPhial (MHW) —— Rust 零依赖重构版
//!
//! 与 C++ 版行为逐字节一致：
//!   - AOB1（20 字节）+ 16 字节绝对跳转 jmp [rip+0]; <addr>，无需代码洞穴
//!   - AOB2（19 字节主 / 12 字节回退）+ 6 字节 NOP
//!   - 严格串行门控：AOB1 成功后才允许写入 AOB2
//!   - 日志输出到 DLL 同目录 ChainsawPhial.log（UTF-8）
//!   - 同时导出 Load() 与自定义 DllMain，兼容不同加载器

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

type HANDLE = *mut c_void;
type HMODULE = *mut c_void;
type LPCWSTR = *const u16;

const INVALID_HANDLE_VALUE: isize = -1;
const MAX_PATH: u32 = 260;

const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

const MEM_COMMIT: u32 = 0x0000_1000;
const MEM_RESERVE: u32 = 0x0000_2000;
const MEM_RELEASE: u32 = 0x0000_8000;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

const DLL_PROCESS_ATTACH: u32 = 1;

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

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: LPCWSTR) -> HMODULE;
    fn GetModuleFileNameW(h_module: HMODULE, lp_filename: *mut u16, n_size: u32) -> u32;
    fn CreateFileW(
        lp_file_name: LPCWSTR,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: HANDLE,
    ) -> HANDLE;
    fn WriteFile(
        h_file: HANDLE,
        lp_buffer: *const c_void,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h_object: HANDLE) -> i32;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
    fn FlushInstructionCache(
        h_process: HANDLE,
        lp_base_address: *const c_void,
        dw_size: usize,
    ) -> i32;
    fn GetCurrentProcess() -> HANDLE;
    fn CreateThread(
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lp_parameter: *mut c_void,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> HANDLE;
    fn Sleep(dw_milliseconds: u32);
    fn DisableThreadLibraryCalls(h_module: HMODULE) -> i32;
    fn GetLocalTime(lp_system_time: *mut SystemTime);
}

// ---------------------------------------------------------------------------
// 全局状态与常量
// ---------------------------------------------------------------------------

static STARTED: AtomicBool = AtomicBool::new(false);
static G_HMODULE: AtomicUsize = AtomicUsize::new(0);
static LOG_FILE: AtomicUsize = AtomicUsize::new(INVALID_HANDLE_VALUE as usize);
static LOG_MUTEX: Mutex<()> = Mutex::new(());

/// AOB1（20 字节）：xorps | cmovns | comiss | mov [rbx+0x2374],ecx | jb
/// 覆盖命中 +3 起的 16 字节（cmovns + comiss + mov），末字节 0x72 仅校验
const AOB1: &[i32] = &[
    0x0F, 0x57, 0xC0, 0x0F, 0x49, 0xC8, 0x0F, 0x2F, 0x83, 0x70,
    0x24, 0x00, 0x00, 0x89, 0x8B, 0x74, 0x23, 0x00, 0x00, 0x72,
];
const PATCH_OFFSET: usize = 3;
const PATCH_LENGTH: usize = 16;
const CAVE_SIZE: usize = 0x1000;

/// AOB2（17 字节）：mov eax,[rsi+0xE20] | mov [rbx+0x2470],eax | mov rsi,[rsp+0x30]
/// 命中 +6 处 NOP 6 字节
const AOB2_MAIN: &[i32] = &[
    0x8B, 0x86, 0x20, 0x0E, 0x00, 0x00, 0x89, 0x83, 0x70, 0x24,
    0x00, 0x00, 0x48, 0x8B, 0x74, 0x24, 0x30,
];
const AOB2_FALLBACK: &[i32] = &[
    0x8B, 0x86, 0x20, 0x0E, 0x00, 0x00, 0x89, 0x83, 0x70, 0x24, 0x00, 0x00,
];
const AOB2_PATCH_OFFSET: usize = 6;
const AOB2_NOP_LEN: usize = 6;

// ---------------------------------------------------------------------------
// 日志
// ---------------------------------------------------------------------------

fn init_log_file() {
    let mut buf = [0u16; MAX_PATH as usize];
    let len = unsafe {
        GetModuleFileNameW(
            G_HMODULE.load(Ordering::Relaxed) as HMODULE,
            buf.as_mut_ptr(),
            MAX_PATH,
        )
    } as usize;
    let len = len.min(buf.len());
    let exe_path = String::from_utf16_lossy(&buf[..len]);

    let dir = match exe_path.rfind(['\\', '/']) {
        Some(pos) => &exe_path[..=pos],
        None => "",
    };
    let full: Vec<u16> = format!("{}ChainsawPhial.log\0", dir).encode_utf16().collect();

    let handle = unsafe {
        CreateFileW(
            full.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    LOG_FILE.store(handle as usize, Ordering::SeqCst);
}

fn log_msg(message: &str) {
    let _guard = match LOG_MUTEX.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let handle = LOG_FILE.load(Ordering::SeqCst) as isize;
    if handle == INVALID_HANDLE_VALUE {
        return;
    }

    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    let line = format!(
        "[ {:02}:{:02}:{:02} ] {}\r\n",
        st.hour, st.minute, st.second, message
    );
    let bytes = line.as_bytes();
    let mut written = 0u32;
    unsafe {
        WriteFile(
            handle as HANDLE,
            bytes.as_ptr() as *const c_void,
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        );
    }
}

// ---------------------------------------------------------------------------
// 页保护 RAII
// ---------------------------------------------------------------------------

struct ScopedProtect {
    addr: *mut c_void,
    size: usize,
    old_protect: u32,
    ok: bool,
}

impl ScopedProtect {
    unsafe fn new(addr: usize, size: usize) -> Self {
        let mut old = 0u32;
        let ok = VirtualProtect(addr as *mut c_void, size, PAGE_EXECUTE_READWRITE, &mut old) != 0;
        Self { addr: addr as *mut c_void, size, old_protect: old, ok }
    }
}

impl Drop for ScopedProtect {
    fn drop(&mut self) {
        if self.ok {
            let mut ignored = 0u32;
            unsafe {
                VirtualProtect(self.addr, self.size, self.old_protect, &mut ignored);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 特征码扫描与补丁
// ---------------------------------------------------------------------------

/// 扫描主模块 .text 段；-1 为通配。返回 (首个命中地址, 命中总数)。
unsafe fn scan_pattern(pattern: &[i32]) -> Option<(usize, usize)> {
    if pattern.is_empty() {
        return None;
    }
    let module = GetModuleHandleW(ptr::null());
    if module.is_null() {
        return None;
    }
    let base = module as usize;
    let dos = &*(base as *const ImageDosHeader);
    if dos.e_magic != 0x5A4D || dos.e_lfanew <= 0 {
        return None;
    }
    let nt = &*((base as isize + dos.e_lfanew as isize) as *const ImageNtHeaders64);
    if nt.signature != 0x0000_4550 {
        return None;
    }

    let sections = (base as isize
        + dos.e_lfanew as isize
        + 4
        + std::mem::size_of::<ImageFileHeader>() as isize
        + nt.file_header.size_of_optional_header as isize) as *const ImageSectionHeader;

    let pat_len = pattern.len();
    let first = pattern[0] as u8;
    let mut matches = 0usize;
    let mut first_hit: Option<usize> = None;

    for i in 0..nt.file_header.number_of_sections as usize {
        let sec = &*sections.add(i);
        if sec.name[..5] != *b".text" {
            continue;
        }
        let text_size = sec.virtual_size as usize;
        if text_size < pat_len {
            continue;
        }
        let text_ptr = (base + sec.virtual_address as usize) as *const u8;
        let text = slice::from_raw_parts(text_ptr, text_size);

        for (offset, &b) in text.iter().enumerate() {
            if b != first || offset + pat_len > text.len() {
                continue;
            }
            if pattern[1..]
                .iter()
                .enumerate()
                .all(|(j, &p)| p == -1 || text[offset + 1 + j] == p as u8)
            {
                matches += 1;
                if first_hit.is_none() {
                    first_hit = Some(text_ptr as usize + offset);
                }
            }
        }
        break;
    }

    first_hit.map(|addr| (addr, matches))
}

/// 在 target 写入 16 字节绝对跳转：FF 25 00 00 00 00 <dest u64> 90 90
unsafe fn write_abs_jmp(target: usize, dest: usize) -> bool {
    let mut patch = [0u8; PATCH_LENGTH];
    patch[..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    patch[6..14].copy_from_slice(&(dest as u64).to_le_bytes());
    patch[14..16].copy_from_slice(&[0x90, 0x90]);

    let dst = slice::from_raw_parts_mut(target as *mut u8, PATCH_LENGTH);
    let mut backup = [0u8; PATCH_LENGTH];
    backup.copy_from_slice(dst);

    {
        let prot = ScopedProtect::new(target, PATCH_LENGTH);
        if !prot.ok {
            log_msg("[Chainsaw Phial] VirtualProtect failed at hook target.");
            return false;
        }
        dst.copy_from_slice(&patch);
    }

    if dst != patch.as_slice() {
        let prot = ScopedProtect::new(target, PATCH_LENGTH);
        if prot.ok {
            dst.copy_from_slice(&backup);
        }
        log_msg("[Chainsaw Phial] Patch verification failed, rolled back.");
        return false;
    }

    FlushInstructionCache(GetCurrentProcess(), target as *const c_void, PATCH_LENGTH);
    true
}

unsafe fn setup_hook() -> bool {
    let (hit_addr, matches) = match scan_pattern(AOB1) {
        Some(v) => v,
        None => {
            log_msg("[Chainsaw Phial] AOB1 not found.");
            return false;
        }
    };
    let scan_addr = hit_addr + PATCH_OFFSET;
    if matches > 1 {
        log_msg(&format!(
            "[Chainsaw Phial] Warning: AOB1 matched {} times, using first.",
            matches
        ));
    }

    let cave = VirtualAlloc(
        ptr::null_mut(),
        CAVE_SIZE,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_EXECUTE_READWRITE,
    );
    if cave.is_null() {
        log_msg("[Chainsaw Phial] VirtualAlloc for cave failed.");
        return false;
    }

    // 逐字节保留 C++ 版 cave 语义，末尾 8 字节填 returnAddr (= scanAddr + 16，即 jb)
    let mut code: [u8; 56] = [
        0x0F, 0x49, 0xC8, // cmovns ecx,eax（重放原指令）
        0x0F, 0x2F, 0x83, 0x70, 0x24, 0x00, 0x00, // comiss xmm0,[rbx+0x2470]（重放原指令，EFLAGS）
        0xF3, 0x0F, 0x10, 0x8B, 0x70, 0x24, 0x00, 0x00, // movss xmm1,[rbx+0x2470]
        0x0F, 0x57, 0xD2, // xorps xmm2,xmm2
        0x0F, 0x2F, 0xCA, // comiss xmm1,xmm2
        0x77, 0x06, // ja +6（[rbx+0x2470] > 0 则跳过写入）
        0x89, 0x8B, 0x74, 0x23, 0x00, 0x00, // mov [rbx+0x2374],ecx
        0x0F, 0x57, 0xC0, // xorps xmm0,xmm0（恢复 EFLAGS 给返回后的 jb）
        0x0F, 0x2F, 0x83, 0x70, 0x24, 0x00, 0x00, // comiss xmm0,[rbx+0x2470]
        0xFF, 0x25, 0x00, 0x00, 0x00, 0x00, // jmp qword ptr [rip+0]
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // returnAddr
    ];
    let return_addr = (scan_addr + PATCH_LENGTH) as u64;
    code[48..56].copy_from_slice(&return_addr.to_le_bytes());

    ptr::copy_nonoverlapping(code.as_ptr(), cave as *mut u8, code.len());
    FlushInstructionCache(GetCurrentProcess(), cave as *const c_void, code.len());

    if !write_abs_jmp(scan_addr, cave as usize) {
        VirtualFree(cave, 0, MEM_RELEASE);
        return false;
    }

    log_msg(&format!(
        "[Chainsaw Phial] 16-byte abs jmp at {:p} -> cave {:p}, return {:p}",
        scan_addr as *const c_void,
        cave,
        (scan_addr + PATCH_LENGTH) as *const c_void
    ));
    true
}

/// 取消一解二解重置电锯时间（NOP 6 字节 mov [rbx+0x2470],eax）
unsafe fn setup_reset_time_patch() -> bool {
    let (base_addr, patch_offset) = match scan_pattern(AOB2_MAIN) {
        Some((addr, _)) => (addr, AOB2_PATCH_OFFSET),
        None => match scan_pattern(AOB2_FALLBACK) {
            Some((addr, _)) => (addr, AOB2_PATCH_OFFSET),
            None => {
                log_msg("[Chainsaw Phial] AOB2 not found (both variants).");
                return false;
            }
        },
    };

    let target = base_addr + patch_offset;
    {
        let prot = ScopedProtect::new(target, AOB2_NOP_LEN);
        if !prot.ok {
            log_msg("[Chainsaw Phial] VirtualProtect failed at reset timer.");
            return false;
        }
        ptr::copy_nonoverlapping(
            [0x90u8; AOB2_NOP_LEN].as_ptr(),
            target as *mut u8,
            AOB2_NOP_LEN,
        );
    }
    FlushInstructionCache(GetCurrentProcess(), target as *const c_void, AOB2_NOP_LEN);

    log_msg(&format!(
        "[Chainsaw Phial] Reset timer patched at: {:p}",
        target as *const c_void
    ));
    true
}

// ---------------------------------------------------------------------------
// 工作线程
// ---------------------------------------------------------------------------

fn thread_loop() {
    init_log_file();
    log_msg("[Chainsaw Phial] DLL loaded; worker thread started. (Rust build)");
    log_msg("[Chainsaw Phial] Scanning for AOB and installing patches...");

    const TOTAL_WAIT_MS: u32 = 60_000;
    const STEP_MS: u32 = 500;

    let mut hook_done = false;
    let mut reset_done = false;

    // 严格串行门控：AOB1 未成功前绝不修改 AOB2
    let mut waited = 0u32;
    while waited < TOTAL_WAIT_MS && !(hook_done && reset_done) {
        let result = catch_unwind(AssertUnwindSafe(|| unsafe {
            if !hook_done {
                hook_done = setup_hook();
            }
            if hook_done && !reset_done {
                reset_done = setup_reset_time_patch();
            }
        }));
        if result.is_err() {
            log_msg("[Chainsaw Phial] Panic caught while installing patches.");
        }

        if hook_done && reset_done {
            break;
        }
        unsafe { Sleep(STEP_MS) };
        waited += STEP_MS;
    }

    if hook_done && reset_done {
        log_msg("[Chainsaw Phial] All patches applied successfully.");
    } else if !hook_done {
        log_msg("[Chainsaw Phial] AOB1 failed; AOB2 skipped, no patches applied.");
    } else {
        log_msg("[Chainsaw Phial] AOB1 applied but AOB2 failed.");
    }

    let handle = LOG_FILE.swap(INVALID_HANDLE_VALUE as usize, Ordering::SeqCst) as isize;
    if handle != INVALID_HANDLE_VALUE {
        let _guard = match LOG_MUTEX.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        unsafe { CloseHandle(handle as HANDLE) };
    }

    STARTED.store(false, Ordering::Release);
}

unsafe extern "system" fn thread_proc(_param: *mut c_void) -> u32 {
    let _ = catch_unwind(AssertUnwindSafe(thread_loop));
    0
}

// ---------------------------------------------------------------------------
// 导出入口
// ---------------------------------------------------------------------------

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
pub extern "system" fn DllMain(hmodule: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        G_HMODULE.store(hmodule as usize, Ordering::Relaxed);
        unsafe { DisableThreadLibraryCalls(hmodule) };
        Load();
    }
    1
}
