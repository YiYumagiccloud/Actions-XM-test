//! 零依赖 Win32 基础设施：FFI、日志、AOB 扫描、安全内存读写、近址跳板与 Hook。
#![allow(dead_code, non_snake_case, non_camel_case_types)]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub type HANDLE = *mut c_void;
pub type HMODULE = *mut c_void;
pub type LPCSTR = *const i8;
pub type LPCWSTR = *const u16;
pub type LPVOID = *mut c_void;
pub type LPCVOID = *const c_void;

pub const MAX_PATH: u32 = 260;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_SHARE_READ: u32 = 0x0000_0001;
pub const FILE_SHARE_WRITE: u32 = 0x0000_0002;

pub const MEM_COMMIT: u32 = 0x0000_1000;
pub const MEM_RESERVE: u32 = 0x0000_2000;
pub const MEM_RELEASE: u32 = 0x0000_8000;
pub const MEM_FREE: u32 = 0x0001_0000;
pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_GUARD: u32 = 0x100;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_WRITECOMBINE: u32 = 0x400;

pub const DLL_PROCESS_ATTACH: u32 = 1;
pub const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
pub const TIMER_ALL_ACCESS: u32 = 0x001F_0000;
pub const CRITICAL_SECTION_NO_DEBUG_INFO: u32 = 0x0100_0000;

#[repr(C)]
pub struct ImageDosHeader {
    pub e_magic: u16,
    _pad: [u16; 29],
    pub e_lfanew: i32,
}

#[repr(C)]
pub struct ImageFileHeader {
    _machine: u16,
    pub number_of_sections: u16,
    _time_date_stamp: u32,
    _pointer_to_symbol_table: u32,
    _number_of_symbols: u32,
    pub size_of_optional_header: u16,
    _characteristics: u16,
}

#[repr(C)]
pub struct ImageNtHeaders64 {
    pub signature: u32,
    pub file_header: ImageFileHeader,
}

#[repr(C)]
pub struct ImageSectionHeader {
    pub name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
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
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

#[repr(C)]
pub struct SystemInfo {
    _arch: u16,
    _pad1: u16,
    _page_size: u32,
    _min_app_addr: *mut c_void,
    _max_app_addr: *mut c_void,
    _active_mask: usize,
    _num_procs: u32,
    _proc_type: u32,
    pub allocation_granularity: u32,
    _level: u16,
    _revision: u16,
}

#[repr(C)]
pub struct MemoryBasicInformation {
    pub base_address: *mut c_void,
    pub allocation_base: *mut c_void,
    pub allocation_protect: u32,
    _alignment1: u32,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub type_: u32,
    _alignment2: u32,
}

impl Default for MemoryBasicInformation {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct CriticalSection {
    _debug_info: *mut c_void,
    _lock_count: i32,
    _recursion_count: i32,
    _owning_thread: HANDLE,
    _lock_semaphore: HANDLE,
    _spin_count: usize,
}

impl Default for CriticalSection {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

unsafe extern "system" {
    pub fn GetModuleHandleA(lp_module_name: LPCSTR) -> HMODULE;
    pub fn GetModuleFileNameW(h_module: HMODULE, lp_filename: *mut u16, n_size: u32) -> u32;
    pub fn OutputDebugStringA(lp_output_string: LPCSTR);
    pub fn GetSystemInfo(lp_system_info: *mut SystemInfo);
    pub fn VirtualQuery(
        lp_address: LPCVOID,
        lp_buffer: *mut MemoryBasicInformation,
        dw_length: usize,
    ) -> usize;
    pub fn VirtualAlloc(
        lp_address: LPVOID,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> LPVOID;
    pub fn VirtualFree(lp_address: LPVOID, dw_size: usize, dw_free_type: u32) -> i32;
    pub fn VirtualProtect(
        lp_address: LPVOID,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    pub fn FlushInstructionCache(
        h_process: HANDLE,
        lp_base_address: LPCVOID,
        dw_size: usize,
    ) -> i32;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn CreateThread(
        lp_thread_attributes: LPVOID,
        dw_stack_size: usize,
        lp_start_address: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lp_parameter: LPVOID,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> HANDLE;
    pub fn Sleep(dw_milliseconds: u32);
    pub fn DisableThreadLibraryCalls(h_module: HMODULE) -> i32;
    pub fn GetLocalTime(lp_system_time: *mut SystemTime);
    pub fn GetTickCount() -> u32;
    pub fn QueryPerformanceFrequency(lp_frequency: *mut i64) -> i32;
    pub fn QueryPerformanceCounter(lp_performance_count: *mut i64) -> i32;
    pub fn CreateWaitableTimerExW(
        lp_timer_attributes: LPVOID,
        lp_name: LPCWSTR,
        dw_flags: u32,
        dw_desired_access: u32,
    ) -> HANDLE;
    pub fn SetWaitableTimer(
        h_timer: HANDLE,
        lp_due_time: *const i64,
        l_period: i32,
        lp_completion_routine: Option<unsafe extern "system" fn(LPVOID, u32)>,
        lp_arg: LPVOID,
        f_resume: i32,
    ) -> i32;
    pub fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: u32) -> u32;
    pub fn InitializeCriticalSectionEx(
        lp_critical_section: *mut CriticalSection,
        dw_spin_count: u32,
        dw_flags: u32,
    ) -> i32;
    pub fn TryEnterCriticalSection(lp_critical_section: *mut CriticalSection) -> i32;
    pub fn EnterCriticalSection(lp_critical_section: *mut CriticalSection);
    pub fn LeaveCriticalSection(lp_critical_section: *mut CriticalSection);
    pub fn DeleteCriticalSection(lp_critical_section: *mut CriticalSection);
    pub fn GetLastError() -> u32;
    pub fn CloseHandle(h_object: HANDLE) -> i32;
    pub fn GetModuleHandleExW(
        dw_flags: u32,
        lp_module_name: LPCWSTR,
        lph_module: *mut HMODULE,
    ) -> i32;
    pub fn GetPrivateProfileStringW(
        lp_app_name: LPCWSTR,
        lp_key_name: LPCWSTR,
        lp_default: LPCWSTR,
        lp_returned_string: *mut u16,
        n_size: u32,
        lp_file_name: LPCWSTR,
    ) -> u32;
    pub fn GetFileAttributesExW(
        lp_file_name: LPCWSTR,
        f_info_level: u32,
        lp_file_information: LPVOID,
    ) -> i32;
}

pub const GET_FILEEX_INFO_LEVELS_STANDARD: u32 = 0;
pub const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
pub const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct FileTime {
    pub low_date_time: u32,
    pub high_date_time: u32,
}

#[repr(C)]
pub struct Win32FileAttributeData {
    pub file_attributes: u32,
    pub creation_time: FileTime,
    pub last_access_time: FileTime,
    pub last_write_time: FileTime,
    pub file_size_high: u32,
    pub file_size_low: u32,
}

/// 将 PathBuf 转为以 NUL 结尾的 UTF-16 字符串（用于 Win32W API）。
pub fn path_to_wide(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

pub fn get_private_profile_string(section: &str, key: &str, file: &std::path::Path) -> Option<String> {
    let section_w: Vec<u16> = section.encode_utf16().chain(std::iter::once(0)).collect();
    let key_w: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let file_w = path_to_wide(file);
    let mut buf = [0u16; 64];
    let n = unsafe {
        GetPrivateProfileStringW(
            section_w.as_ptr(),
            key_w.as_ptr(),
            ptr::null(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            file_w.as_ptr(),
        )
    };
    if n == 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

pub fn get_file_write_time(path: &std::path::Path) -> FileTime {
    let mut data: Win32FileAttributeData = unsafe { std::mem::zeroed() };
    let w = path_to_wide(path);
    if unsafe {
        GetFileAttributesExW(
            w.as_ptr(),
            GET_FILEEX_INFO_LEVELS_STANDARD,
            &mut data as *mut _ as LPVOID,
        )
    } == 0
    {
        return FileTime::default();
    }
    data.last_write_time
}

// ---------------------------------------------------------------------------
// 日志（DLL 同目录 <插件名>.log，UTF-8，同时输出到调试器）
// ---------------------------------------------------------------------------

pub static G_HMODULE: AtomicUsize = AtomicUsize::new(0);
static LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static LOG_MUTEX: Mutex<()> = Mutex::new(());

pub fn set_hmodule(h: HMODULE) {
    G_HMODULE.store(h as usize, Ordering::Relaxed);
}

pub fn init_log(name: &str) {
    let cached = LOG_PATH.get_or_init(|| {
        let mut buf = [0u16; MAX_PATH as usize];
        let len = unsafe {
            GetModuleFileNameW(
                G_HMODULE.load(Ordering::Relaxed) as HMODULE,
                buf.as_mut_ptr(),
                MAX_PATH,
            )
        } as usize;
        let len = len.min(buf.len());
        let full = String::from_utf16_lossy(&buf[..len]);
        let dir = match full.rfind(['\\', '/']) {
            Some(pos) => &full[..=pos],
            None => "",
        };
        let mut path = PathBuf::from(dir);
        path.push(format!("{}.log", name));
        Some(path)
    });
    if let Some(path) = cached {
        let _ = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path);
    }
}

pub fn log_msg(message: &str) {
    let _guard = match LOG_MUTEX.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    let line = format!(
        "[PrimaryShadow {:02}:{:02}:{:02}] {}\r\n",
        st.hour, st.minute, st.second, message
    );
    if let Some(path) = LOG_PATH.get().and_then(|p| p.as_ref()) {
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
    let cstr = format!("{}\0", line);
    unsafe { OutputDebugStringA(cstr.as_ptr() as LPCSTR) };
}

// ---------------------------------------------------------------------------
// AOB 扫描（.text 段，-1 为通配符，返回全部命中地址）
// ---------------------------------------------------------------------------

pub unsafe fn scan_pattern(module_name: Option<&str>, pattern: &[i32]) -> Vec<usize> {
    if pattern.is_empty() {
        return Vec::new();
    }
    let module = match module_name {
        Some(name) => {
            let ascii = format!("{}\0", name);
            GetModuleHandleA(ascii.as_ptr() as LPCSTR)
        }
        None => GetModuleHandleA(ptr::null()),
    };
    if module.is_null() {
        return Vec::new();
    }
    let base = module as usize;
    let dos = &*(base as *const ImageDosHeader);
    if dos.e_magic != 0x5A4D || dos.e_lfanew <= 0 {
        return Vec::new();
    }
    let nt = &*((base as isize + dos.e_lfanew as isize) as *const ImageNtHeaders64);
    if nt.signature != 0x0000_4550 {
        return Vec::new();
    }
    let sections = (base as isize
        + dos.e_lfanew as isize
        + 4
        + std::mem::size_of::<ImageFileHeader>() as isize
        + nt.file_header.size_of_optional_header as isize)
        as *const ImageSectionHeader;

    let pat_len = pattern.len();
    let first = pattern[0] as u8;
    let mut hits = Vec::new();

    for i in 0..nt.file_header.number_of_sections as usize {
        let sec = &*sections.add(i);
        if sec.name[..5] != *b".text" {
            continue;
        }
        let text_size = sec.virtual_size as usize;
        if text_size < pat_len {
            return hits;
        }
        let text_ptr = (base + sec.virtual_address as usize) as *const u8;
        let text = slice::from_raw_parts(text_ptr, text_size);
        let end = text.len() - pat_len + 1;
        let mut pos = 0usize;
        while pos < end {
            match text[pos..end].iter().position(|&b| b == first) {
                Some(off) => pos += off,
                None => break,
            }
            if pattern[1..]
                .iter()
                .enumerate()
                .all(|(j, &p)| p == -1 || text[pos + 1 + j] == p as u8)
            {
                hits.push(text_ptr as usize + pos);
            }
            pos += 1;
        }
        break;
    }
    hits
}

// ---------------------------------------------------------------------------
// 安全内存读写（替代 C++ SEH：先以 VirtualQuery 校验页状态与保护）
// ---------------------------------------------------------------------------

pub unsafe fn is_readable(addr: usize, len: usize) -> bool {
    if addr < 0x10000 {
        return false;
    }
    let mut mbi = MemoryBasicInformation::default();
    if VirtualQuery(addr as LPCVOID, &mut mbi, std::mem::size_of::<MemoryBasicInformation>()) == 0 {
        return false;
    }
    if mbi.state != MEM_COMMIT || mbi.protect == PAGE_NOACCESS || (mbi.protect & PAGE_GUARD) != 0 {
        return false;
    }
    let end = (mbi.base_address as usize).saturating_add(mbi.region_size);
    addr.checked_add(len).is_some_and(|v| v <= end)
}

pub unsafe fn is_writable(addr: usize, len: usize) -> bool {
    if !is_readable(addr, len) {
        return false;
    }
    let mut mbi = MemoryBasicInformation::default();
    if VirtualQuery(addr as LPCVOID, &mut mbi, std::mem::size_of::<MemoryBasicInformation>()) == 0 {
        return false;
    }
    matches!(mbi.protect, PAGE_READWRITE | 0x08 | PAGE_EXECUTE_READWRITE | 0x80)
}

pub unsafe fn read_u8(addr: usize) -> Option<u8> {
    if !is_readable(addr, 1) {
        return None;
    }
    Some(ptr::read_volatile(addr as *const u8))
}

pub unsafe fn read_u32(addr: usize) -> Option<u32> {
    if !is_readable(addr, 4) {
        return None;
    }
    Some(ptr::read_volatile(addr as *const u32))
}

pub unsafe fn read_u64(addr: usize) -> Option<u64> {
    if !is_readable(addr, 8) {
        return None;
    }
    Some(ptr::read_volatile(addr as *const u64))
}

pub unsafe fn read_f32(addr: usize) -> Option<f32> {
    if !is_readable(addr, 4) {
        return None;
    }
    Some(ptr::read_volatile(addr as *const f32))
}

pub unsafe fn read_i64(addr: usize) -> Option<i64> {
    read_u64(addr).map(|v| v as i64)
}

pub unsafe fn read_ptr(addr: usize) -> Option<usize> {
    read_u64(addr).map(|v| v as usize)
}

pub unsafe fn write_u8(addr: usize, value: u8) -> bool {
    if !is_writable(addr, 1) {
        return false;
    }
    ptr::write_volatile(addr as *mut u8, value);
    true
}

pub unsafe fn write_u32(addr: usize, value: u32) -> bool {
    if !is_writable(addr, 4) {
        return false;
    }
    ptr::write_volatile(addr as *mut u32, value);
    true
}

// ---------------------------------------------------------------------------
// 页保护 RAII 与代码补丁
// ---------------------------------------------------------------------------

pub struct ScopedProtect {
    addr: usize,
    size: usize,
    old_protect: u32,
    pub ok: bool,
}

impl ScopedProtect {
    pub unsafe fn new(addr: usize, size: usize, protect: u32) -> Self {
        let mut old = 0u32;
        let ok = VirtualProtect(addr as LPVOID, size, protect, &mut old) != 0;
        Self { addr, size, old_protect: old, ok }
    }
}

impl Drop for ScopedProtect {
    fn drop(&mut self) {
        if self.ok {
            let mut ignored = 0u32;
            unsafe { VirtualProtect(self.addr as LPVOID, self.size, self.old_protect, &mut ignored) };
        }
    }
}

/// 写入字节并回读校验，自动切换页保护并刷新指令缓存。
pub unsafe fn write_code(addr: usize, bytes: &[u8]) -> bool {
    if !is_readable(addr, bytes.len()) {
        return false;
    }
    let prot = ScopedProtect::new(addr, bytes.len(), PAGE_EXECUTE_READWRITE);
    if !prot.ok {
        return false;
    }
    let dst = slice::from_raw_parts_mut(addr as *mut u8, bytes.len());
    dst.copy_from_slice(bytes);
    FlushInstructionCache(GetCurrentProcess(), addr as LPCVOID, bytes.len());
    dst == bytes
}

/// 在 target ±max_distance 内分配可执行的近址代码洞穴（支持 rel32 回跳）。
pub unsafe fn alloc_near(target: usize, size: usize, max_distance: usize) -> Option<usize> {
    let mut si = SystemInfo {
        _arch: 0,
        _pad1: 0,
        _page_size: 0,
        _min_app_addr: ptr::null_mut(),
        _max_app_addr: ptr::null_mut(),
        _active_mask: 0,
        _num_procs: 0,
        _proc_type: 0,
        allocation_granularity: 0,
        _level: 0,
        _revision: 0,
    };
    GetSystemInfo(&mut si);
    let granularity = si.allocation_granularity as usize;
    if granularity == 0 {
        return None;
    }
    let lower_bound = target.saturating_sub(max_distance).max(granularity);
    let upper_bound = target.saturating_add(max_distance);

    // 先向下找
    let mut addr = target & !(granularity - 1);
    while addr > lower_bound {
        let mut mbi = MemoryBasicInformation::default();
        if VirtualQuery(addr as LPCVOID, &mut mbi, std::mem::size_of::<MemoryBasicInformation>()) == 0 {
            break;
        }
        let region_base = mbi.base_address as usize;
        if mbi.state == MEM_FREE {
            let region_end = region_base.saturating_add(mbi.region_size);
            let mut alloc_addr = region_end.saturating_sub(size) & !(granularity - 1);
            while alloc_addr >= region_base && alloc_addr >= lower_bound {
                let p = VirtualAlloc(
                    alloc_addr as LPVOID,
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                );
                if !p.is_null() {
                    return Some(p as usize);
                }
                if alloc_addr < granularity {
                    break;
                }
                alloc_addr -= granularity;
            }
        }
        if region_base >= granularity && region_base - granularity > lower_bound {
            addr = region_base - granularity;
        } else {
            break;
        }
    }

    // 再向上找
    let mut addr = (target & !(granularity - 1)) + granularity;
    while addr < upper_bound {
        let mut mbi = MemoryBasicInformation::default();
        if VirtualQuery(addr as LPCVOID, &mut mbi, std::mem::size_of::<MemoryBasicInformation>()) == 0 {
            break;
        }
        let region_base = mbi.base_address as usize;
        let region_end = region_base.saturating_add(mbi.region_size);
        if mbi.state == MEM_FREE {
            let mut alloc_addr = region_base.max(addr);
            alloc_addr = (alloc_addr + granularity - 1) & !(granularity - 1);
            while alloc_addr + size <= region_end && alloc_addr < upper_bound {
                let p = VirtualAlloc(
                    alloc_addr as LPVOID,
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                );
                if !p.is_null() {
                    return Some(p as usize);
                }
                alloc_addr += granularity;
            }
        }
        if region_end < upper_bound && region_end > addr {
            addr = region_end;
        } else {
            break;
        }
    }
    None
}

/// 14 字节绝对跳转：FF 25 00 00 00 00 <dest u64>，其余用 NOP 填充至 patch_len。
pub unsafe fn hook_abs_jmp(from: usize, dest: usize, patch_len: usize) -> Option<Vec<u8>> {
    if patch_len < 14 || !is_readable(from, patch_len) {
        return None;
    }
    let mut patch = vec![0x90u8; patch_len];
    patch[..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    patch[6..14].copy_from_slice(&(dest as u64).to_le_bytes());
    let backup = slice::from_raw_parts(from as *const u8, patch_len).to_vec();
    if !write_code(from, &patch) {
        return None;
    }
    Some(backup)
}

/// 撤销 hook_abs_jmp。
pub unsafe fn restore_code(from: usize, backup: &[u8]) {
    write_code(from, backup);
}

/// 分配近址跳板：原字节 + 14 字节绝对跳转回 ret_addr。
pub unsafe fn make_trampoline(target: usize, orig_bytes: &[u8], ret_addr: usize) -> Option<usize> {
    let cave = alloc_near(target, 0x100, 0x7FFF_0000)?;
    let mut code = Vec::with_capacity(orig_bytes.len() + 14);
    code.extend_from_slice(orig_bytes);
    code.extend_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    code.extend_from_slice(&(ret_addr as u64).to_le_bytes());
    if !write_code(cave, &code) {
        return None;
    }
    Some(cave)
}

/// 读 RIP 相对操作数（x86-64：指令在 match+at，disp 在 +disp_at，长度 len）。
pub unsafe fn rip_target(match_addr: usize, at: usize, len: usize, disp_at: usize) -> Option<usize> {
    let disp = read_u32(match_addr + at + disp_at)? as i32;
    Some(((match_addr + at + len) as isize).wrapping_add(disp as isize) as usize)
}

pub fn qpc_now() -> i64 {
    let mut v = 0i64;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

pub fn qpc_freq() -> i64 {
    let mut v = 0i64;
    unsafe { QueryPerformanceFrequency(&mut v) };
    v
}

pub fn ms32() -> u32 {
    let freq = qpc_freq();
    if freq <= 0 {
        return unsafe { GetTickCount() };
    }
    (qpc_now() as u64 * 1000 / freq as u64) as u32
}
