//! FunnyFxrFix (Nexus Mods 11923, Elden Ring) —— Rust 零依赖重构版（带诊断日志）
//!
//! 与 C# (.NET 8 NativeAOT) 原版补丁逻辑等价，并补齐加载器兼容性：
//!   - 导出入口 ermokie()（对应 [UnmanagedCallersOnly(EntryPoint = "ermokie")]）
//!   - 额外提供 DllMain 与 Load()，兼容只做 LoadLibrary 的加载器
//!   - 扫描主模块 .text 段中的 _RTC_CheckStackVars 序言（31 字节 AOB，须唯一命中），
//!     首字节改为 0xC3（ret）提前返回
//!   - 扫描 mov eax,0xCCCCCCCC; rep stosd（7 字节 AOB），把每处 rep stosd 改为 66 90（2 字节 NOP）
//!   - 异常时弹出 MessageBoxA("Failed to apply patch")
//!   - 与作者 C++ 版一致：AOB2 不设命中数上限，逐处全部改写
//!
//! 本版本新增：
//!   - 在 DLL 同目录写 FunnyFxrFix.log（CREATE_ALWAYS，每次启动覆盖）
//!   - 记录入口调用、PE/.text 定位、两条 AOB 的全部命中地址、每次写入前后字节与页保护
//!   - 3 秒后后台复查所有补丁点，判断是否被游戏或其他 MOD 覆盖回去

#![allow(non_snake_case)]

use std::any::Any;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const CREATE_ALWAYS: u32 = 2;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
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

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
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
    fn GetModuleHandleExW(
        dw_flags: u32,
        lp_module_name: *const c_void,
        ph_module: *mut *mut c_void,
    ) -> i32;
    fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    fn DisableThreadLibraryCalls(h_module: *mut c_void) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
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
    fn GetLocalTime(lp_system_time: *mut SystemTime);
    fn GetLastError() -> u32;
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
    fn CreateThread(
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lp_parameter: *mut c_void,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> *mut c_void;
    fn Sleep(dw_milliseconds: u32);
}

// ---------------------------------------------------------------------------
// 线程安全的日志（纯 ASCII 行，UTF-16 路径）
// ---------------------------------------------------------------------------

static LOG_LOCK: AtomicBool = AtomicBool::new(false);
static mut LOG_HANDLES: [*mut c_void; 2] = [ptr::null_mut(); 2];
static DLL_MODULE: AtomicUsize = AtomicUsize::new(0);

struct LogGuard;
impl LogGuard {
    fn lock() -> Self {
        while LOG_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            std::hint::spin_loop();
        }
        LogGuard
    }
}
impl Drop for LogGuard {
    fn drop(&mut self) {
        LOG_LOCK.store(false, Ordering::Release);
    }
}

unsafe fn create_log_at(path: Vec<u16>) -> *mut c_void {
    CreateFileW(
        path.as_ptr(),
        GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        ptr::null_mut(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        ptr::null_mut(),
    )
}

unsafe fn self_module() -> *mut c_void {
    let saved = DLL_MODULE.load(Ordering::SeqCst) as *mut c_void;
    if !saved.is_null() {
        return saved;
    }
    let mut h = ptr::null_mut();
    GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        ermokie as *const () as *const c_void,
        &mut h,
    );
    h
}

unsafe fn init_log() {
    let _guard = LogGuard::lock();
    if !LOG_HANDLES[0].is_null() || !LOG_HANDLES[1].is_null() {
        return;
    }

    let suffix: Vec<u16> = "FunnyFxrFix.log\0".encode_utf16().collect();

    // 1) DLL 自身所在目录（通常是 mods\）
    let hmod = self_module();
    if !hmod.is_null() {
        let mut buf = [0u16; 1024];
        let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
        if len > 0 && len < buf.len() {
            let mut dir_end = len;
            for i in (0..len).rev() {
                if buf[i] == b'\\' as u16 || buf[i] == b'/' as u16 {
                    dir_end = i + 1;
                    break;
                }
            }
            let mut path = buf[..dir_end].to_vec();
            path.extend_from_slice(&suffix);
            LOG_HANDLES[0] = create_log_at(path);
        }
    }

    // 2) 当前工作目录（游戏根目录，和 mod_loader_log.txt 放一起）
    LOG_HANDLES[1] = create_log_at(suffix);
}

unsafe fn log_line(msg: &str) {
    let _guard = LogGuard::lock();
    let mut st = SystemTime::default();
    GetLocalTime(&mut st);
    let line = format!(
        "[{:02}:{:02}:{:02}.{:03}] {}\r\n",
        st.w_hour, st.w_minute, st.w_second, st.w_milliseconds, msg
    );
    let bytes = line.as_bytes();
    let h0 = LOG_HANDLES[0];
    let h1 = LOG_HANDLES[1];
    for handle in [h0, h1] {
        if handle.is_null() {
            continue;
        }
        let mut written = 0u32;
        WriteFile(
            handle,
            bytes.as_ptr() as *const c_void,
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        );
    }
}

fn hex_bytes(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic".to_string()
    }
}

// ---------------------------------------------------------------------------
// 模块与 .text 段
// ---------------------------------------------------------------------------

unsafe fn find_text() -> Option<(*const u8, usize, usize, usize, u16, u16, u32, u32)> {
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
                base,
                dos.e_lfanew as usize,
                nt.file_header.number_of_sections,
                nt.file_header.size_of_optional_header,
                sec.virtual_address,
                sec.virtual_size,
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

// ---------------------------------------------------------------------------
// 带回读校验的写入
// ---------------------------------------------------------------------------

unsafe fn write_bytes_checked(
    address: usize,
    bytes: &[u8],
) -> Result<(u32, Vec<u8>, Vec<u8>, i32, i32), u32> {
    let before = slice::from_raw_parts(address as *const u8, bytes.len()).to_vec();
    let mut old = 0u32;
    if VirtualProtect(address as *mut c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        return Err(GetLastError());
    }
    {
        let dst = slice::from_raw_parts_mut(address as *mut u8, bytes.len());
        dst.copy_from_slice(bytes);
    }
    let mut restore_old = 0u32;
    let restored = VirtualProtect(address as *mut c_void, bytes.len(), old, &mut restore_old);
    let flushed = FlushInstructionCache(GetCurrentProcess(), address as *const c_void, bytes.len());
    let after = slice::from_raw_parts(address as *const u8, bytes.len()).to_vec();
    Ok((old, before, after, restored, flushed))
}

#[repr(C)]
struct PatchRecord {
    addr: usize,
    expected: [u8; 2],
    len: usize,
    label: u8, // 0 = RTC, 1 = FILL
    index: usize,
}

unsafe extern "system" fn verify_thread(param: *mut c_void) -> u32 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let records = Box::from_raw(param as *mut Vec<PatchRecord>);
        Sleep(3000);
        log_line("=== delayed verify (+3s) ===");
        let mut still = 0usize;
        let mut reverted = 0usize;
        let mut shown_still = 0usize;
        let mut shown_reverted = 0usize;
        for r in records.iter() {
            let cur = slice::from_raw_parts(r.addr as *const u8, r.len);
            let ok = cur == &r.expected[..r.len];
            if ok {
                still += 1;
                if shown_still < 5 {
                    shown_still += 1;
                    log_line(&format!(
                        "  {} #{} @0x{:016X}: expected=[{}] actual=[{}] -> STILL APPLIED",
                        if r.label == 0 { "RTC " } else { "FILL" },
                        r.index,
                        r.addr,
                        hex_bytes(&r.expected[..r.len]),
                        hex_bytes(cur)
                    ));
                }
            } else {
                reverted += 1;
                if shown_reverted < 20 {
                    shown_reverted += 1;
                    log_line(&format!(
                        "  {} #{} @0x{:016X}: expected=[{}] actual=[{}] -> REVERTED!",
                        if r.label == 0 { "RTC " } else { "FILL" },
                        r.index,
                        r.addr,
                        hex_bytes(&r.expected[..r.len]),
                        hex_bytes(cur)
                    ));
                }
            }
        }
        log_line(&format!(
            "[verify] total={} STILL APPLIED={} REVERTED={}",
            records.len(),
            still,
            reverted
        ));
        log_line("=== delayed verify done ===");
    }));
    0
}

unsafe fn apply_patch() {
    log_line("=== FunnyFxrFix Rust (LOG build) ===");

    let (text, text_size, base, lfanew, num_sections, size_opt, text_rva, text_vsize) =
        match find_text() {
            Some(v) => v,
            None => {
                log_line("[FAIL] find_text: cannot locate main module / PE header / .text section");
                return;
            }
        };

    log_line(&format!(
        "[PE] base=0x{:016X} e_lfanew=0x{:X} sections={} size_of_optional_header=0x{:X}",
        base, lfanew, num_sections, size_opt
    ));
    log_line(&format!(
        "[.text] RVA=0x{:X} size=0x{:X} range=[0x{:016X}, 0x{:016X})",
        text_rva,
        text_vsize,
        text as usize,
        text as usize + text_size
    ));

    let rtc = find_all(text, text_size, RTC_AOB);
    log_line(&format!(
        "[scan] RTC_AOB ({} B) matches = {}",
        RTC_AOB.len(),
        rtc.len()
    ));
    for (i, &a) in rtc.iter().enumerate() {
        log_line(&format!("  RTC #{} @0x{:016X} (RVA +0x{:X})", i, a, a - base));
    }

    if rtc.len() != 1 {
        log_line("[FAIL] RTC_AOB must match exactly 1 time; aborting, NO patches applied.");
        show_error();
        return;
    }

    let fills = find_all(text, text_size, FILL_AOB);
    log_line(&format!(
        "[scan] FILL_AOB ({} B) matches = {}",
        FILL_AOB.len(),
        fills.len()
    ));
    // 作者 C++ 版与 C# 原版均无命中数上限：逐处全部改写。
    // 实测本机 .text 命中 8406 处，日志只列前 20 条明细以免刷屏。
    for (i, &a) in fills.iter().take(20).enumerate() {
        log_line(&format!(
            "  FILL #{} @0x{:016X} (RVA +0x{:X}, patch@0x{:016X})",
            i,
            a,
            a - base,
            a + 5
        ));
    }
    if fills.len() > 20 {
        log_line(&format!("  ... ({} more FILL matches, omitted)", fills.len() - 20));
    }

    let mut records: Vec<PatchRecord> = Vec::new();

    // 补丁 1：_RTC_CheckStackVars 序言首字节 -> 0xC3 (ret)
    let rtc_addr = rtc[0];
    match write_bytes_checked(rtc_addr, &[0xC3]) {
        Ok((old, before, after, restored, flushed)) => {
            let verified = after == [0xC3];
            log_line(&format!(
                "[patch] RTC @0x{:016X}: old_protect=0x{:X} before=[{}] write=[C3] after=[{}] restore={} flush={} verify={}",
                rtc_addr,
                old,
                hex_bytes(&before),
                hex_bytes(&after),
                restored,
                flushed,
                if verified { "OK" } else { "MISMATCH" }
            ));
            records.push(PatchRecord {
                addr: rtc_addr,
                expected: [0xC3, 0],
                len: 1,
                label: 0,
                index: 0,
            });
        }
        Err(err) => {
            log_line(&format!(
                "[FAIL] RTC @0x{:016X}: VirtualProtect failed, GetLastError={}",
                rtc_addr, err
            ));
        }
    }

    // 补丁 2：每处 rep stosd (F3 AB) -> 66 90 (2 字节 NOP)
    let mut fill_ok = 0usize;
    let mut fill_fail = 0usize;
    for (i, &f) in fills.iter().enumerate() {
        let addr = f + 5;
        match write_bytes_checked(addr, &[0x66, 0x90]) {
            Ok((old, before, after, restored, flushed)) => {
                let verified = after == [0x66, 0x90];
                if verified {
                    fill_ok += 1;
                } else {
                    fill_fail += 1;
                }
                if i < 20 {
                    log_line(&format!(
                        "[patch] FILL #{} @0x{:016X}: old_protect=0x{:X} before=[{}] write=[66 90] after=[{}] restore={} flush={} verify={}",
                        i,
                        addr,
                        old,
                        hex_bytes(&before),
                        hex_bytes(&after),
                        restored,
                        flushed,
                        if verified { "OK" } else { "MISMATCH" }
                    ));
                }
                records.push(PatchRecord {
                    addr,
                    expected: [0x66, 0x90],
                    len: 2,
                    label: 1,
                    index: i,
                });
            }
            Err(err) => {
                fill_fail += 1;
                log_line(&format!(
                    "[FAIL] FILL #{} @0x{:016X}: VirtualProtect failed, GetLastError={}",
                    i, addr, err
                ));
            }
        }
        if i > 0 && i % 2000 == 0 {
            log_line(&format!("[progress] FILL {}/{} ok={} fail={}", i, fills.len(), fill_ok, fill_fail));
        }
    }

    log_line(&format!(
        "[done] RTC patched=1, FILL patched={}/{} failed={}",
        fill_ok,
        fills.len(),
        fill_fail
    ));

    if !records.is_empty() {
        let boxed = Box::into_raw(Box::new(records));
        let handle = CreateThread(
            ptr::null_mut(),
            0,
            Some(verify_thread),
            boxed as *mut c_void,
            0,
            ptr::null_mut(),
        );
        if handle.is_null() {
            log_line("[warn] cannot create verify thread");
            drop(Box::from_raw(boxed));
        } else {
            CloseHandle(handle);
        }
    }
}

// ---------------------------------------------------------------------------
// 入口：兼容所有加载方式（与作者 C++ 版对齐：DllMain 同步执行补丁）
//   - DllMain: techiew/EldenRingModLoader（原版与 Rust 版）只 LoadLibrary，
//      不调用任何自定义导出，因此必须在 DllMain 里直接执行补丁
//   - Load:    兼容调用 Load() 的加载器
//   - ermokie: 兼容 Mod Engine 2 的 [UnmanagedCallersOnly] 入口
// ---------------------------------------------------------------------------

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

    unsafe {
        init_log();
        log_line("[entry] patch entry called (LOG build)");
    }

    let result = catch_unwind(AssertUnwindSafe(|| unsafe { apply_patch() }));
    match result {
        Ok(()) => unsafe { log_line("[entry] finished without panic") },
        Err(e) => {
            unsafe { log_line(&format!("[PANIC] {}", panic_message(&*e))) };
            show_error();
        }
    }
}

#[no_mangle]
pub extern "system" fn DllMain(hmodule: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        DLL_MODULE.store(hmodule as usize, Ordering::SeqCst);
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
