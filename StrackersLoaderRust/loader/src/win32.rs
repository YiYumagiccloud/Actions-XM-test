//! 最小 Win32 FFI（零外部依赖，全部直接调用 kernel32 / user32）

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_void};

pub const MEM_COMMIT: u32 = 0x1000;
pub const PAGE_GUARD: u32 = 0x100;
pub const MB_OK: u32 = 0;
pub const STD_OUTPUT_HANDLE: usize = (-11i32) as usize;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub const FILE_SHARE_READ: u32 = 0x1;
pub const FILE_SHARE_WRITE: u32 = 0x2;
pub const OPEN_ALWAYS: u32 = 4;
pub const FILE_APPEND_DATA: u32 = 0x4;
pub const INVALID_HANDLE_VALUE: isize = -1;

pub type HANDLE = *mut c_void;

#[repr(C)]
pub struct MEMORY_BASIC_INFORMATION {
    pub BaseAddress: *mut c_void,
    pub AllocationBase: *mut c_void,
    pub AllocationProtect: u32,
    pub PartitionId: u16,
    pub _pad: u16,
    pub RegionSize: usize,
    pub State: u32,
    pub Protect: u32,
    pub Type: u32,
}

#[repr(C)]
pub struct MODULEINFO {
    pub BaseOfDll: *mut c_void,
    pub SizeOfImage: u32,
    pub EntryPoint: *mut c_void,
}

#[repr(C)]
pub struct WIN32_FIND_DATAW {
    pub dwFileAttributes: u32,
    pub ftCreationTime: [u8; 8],
    pub ftLastAccessTime: [u8; 8],
    pub ftLastWriteTime: [u8; 8],
    pub nFileSizeHigh: u32,
    pub nFileSizeLow: u32,
    pub dwReserved0: u32,
    pub dwReserved1: u32,
    pub cFileName: [u16; 260],
    pub cAlternateFileName: [u16; 14],
}

#[repr(C)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[link(name = "kernel32")]
#[link(name = "user32")]
extern "system" {
    pub fn GetModuleHandleA(lpModuleName: *const c_char) -> HANDLE;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn K32GetModuleInformation(
        hProcess: HANDLE,
        hModule: HANDLE,
        lpmodinfo: *mut MODULEINFO,
        cb: u32,
    ) -> c_int;
    pub fn VirtualQuery(
        lpAddress: *const c_void,
        lpBuffer: *mut MEMORY_BASIC_INFORMATION,
        dwLength: usize,
    ) -> usize;
    pub fn LoadLibraryA(lpLibFileName: *const c_char) -> HANDLE;
    pub fn GetProcAddress(hModule: HANDLE, lpProcName: *const c_char) -> *mut c_void;
    pub fn AllocConsole() -> c_int;
    pub fn SetConsoleTitleA(lpConsoleTitle: *const c_char) -> c_int;
    pub fn GetStdHandle(nStdHandle: u32) -> HANDLE;
    pub fn SetConsoleTextAttribute(hConsoleOutput: HANDLE, wAttributes: u16) -> c_int;
    pub fn WriteConsoleA(
        hConsoleOutput: HANDLE,
        lpBuffer: *const c_void,
        nNumberOfCharsToWrite: u32,
        lpNumberOfCharsWritten: *mut u32,
        lpReserved: *mut c_void,
    ) -> c_int;
    pub fn MessageBoxA(
        hWnd: HANDLE,
        lpText: *const c_char,
        lpCaption: *const c_char,
        uType: u32,
    ) -> c_int;
    pub fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *mut c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: HANDLE,
    ) -> HANDLE;
    pub fn WriteFile(
        hFile: HANDLE,
        lpBuffer: *const c_void,
        nNumberOfBytesToWrite: u32,
        lpNumberOfBytesWritten: *mut u32,
        lpOverlapped: *mut c_void,
    ) -> c_int;
    pub fn CloseHandle(hObject: HANDLE) -> c_int;
    pub fn GetFileAttributesW(lpFileName: *const u16) -> u32;
    pub fn FindFirstFileW(
        lpFileName: *const u16,
        lpFindFileData: *mut WIN32_FIND_DATAW,
    ) -> HANDLE;
    pub fn FindNextFileW(
        hFindFile: HANDLE,
        lpFindFileData: *mut WIN32_FIND_DATAW,
    ) -> c_int;
    pub fn FindClose(hFindFile: HANDLE) -> c_int;
    pub fn GetFileSizeEx(hFile: HANDLE, lpFileSize: *mut i64) -> c_int;
    pub fn ReadFile(
        hFile: HANDLE,
        lpBuffer: *mut c_void,
        nNumberOfBytesToRead: u32,
        lpNumberOfBytesRead: *mut u32,
        lpOverlapped: *mut c_void,
    ) -> c_int;
    pub fn GetLocalTime(lpSystemTime: *mut SYSTEMTIME);
    pub fn GetLastError() -> u32;
    pub fn FormatMessageA(
        dwFlags: u32,
        lpSource: *const c_void,
        dwMessageId: u32,
        dwLanguageId: u32,
        lpBuffer: *mut c_char,
        nSize: u32,
        Arguments: *const c_void,
    ) -> u32;
    pub fn LocalFree(hMem: *mut c_void) -> *mut c_void;
    pub fn WideCharToMultiByte(
        code_page: u32,
        flags: u32,
        lp_wide_str: *const u16,
        cb_multi_byte: c_int,
        lp_multi_byte_str: *mut c_char,
        cb_multi_byte_buff: c_int,
        lp_default_char: *const c_char,
        lp_used_default_char: *mut c_int,
    ) -> c_int;
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

pub fn ansi(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

/// 将 UTF-16 文件名转换为系统 ANSI 代码页字符串（与原版 LoadLibraryA 行为一致）
pub fn wide_to_ansi(w: &[u16]) -> Vec<u8> {
    let len = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    if len == 0 {
        return vec![0];
    }
    let needed = unsafe {
        WideCharToMultiByte(0, 0, w.as_ptr(), len as c_int, core::ptr::null_mut(), 0, core::ptr::null(), core::ptr::null_mut())
    };
    if needed <= 0 {
        return vec![0];
    }
    let mut buf = vec![0u8; needed as usize + 1];
    let written = unsafe {
        WideCharToMultiByte(
            0,
            0,
            w.as_ptr(),
            len as c_int,
            buf.as_mut_ptr() as *mut c_char,
            needed,
            core::ptr::null(),
            core::ptr::null_mut(),
        )
    };
    buf[written as usize] = 0;
    buf
}

/// 安全读取进程内存：确保整个区间位于已提交且非 guard 的页内
pub unsafe fn is_range_committed(addr: usize, len: usize) -> bool {
    let mut cur = addr;
    let end = match addr.checked_add(len) {
        Some(e) => e,
        None => return false,
    };
    while cur < end {
        let mut mbi: MEMORY_BASIC_INFORMATION = core::mem::zeroed();
        let ret = VirtualQuery(cur as *const c_void, &mut mbi, core::mem::size_of::<MEMORY_BASIC_INFORMATION>());
        if ret == 0 {
            return false;
        }
        if mbi.State != MEM_COMMIT || (mbi.Protect & PAGE_GUARD) != 0 {
            return false;
        }
        let base = mbi.BaseAddress as usize;
        let region_end = base.saturating_add(mbi.RegionSize);
        if cur < base || cur >= region_end {
            return false;
        }
        let next = region_end.min(end);
        if next <= cur {
            return false;
        }
        cur = next;
    }
    true
}

pub unsafe fn read_u8(addr: usize) -> Option<u8> {
    if !is_range_committed(addr, 1) {
        return None;
    }
    Some(core::ptr::read_volatile(addr as *const u8))
}

pub unsafe fn read_u32(addr: usize) -> Option<u32> {
    if !is_range_committed(addr, 4) {
        return None;
    }
    Some(core::ptr::read_volatile(addr as *const u32))
}

pub unsafe fn read_usize(addr: usize) -> Option<usize> {
    if !is_range_committed(addr, core::mem::size_of::<usize>()) {
        return None;
    }
    Some(core::ptr::read_volatile(addr as *const usize))
}

/// 读取以 NUL 结尾的 ASCII 字符串（最多 max_len 字节），逐字节做 VirtualQuery 检查
pub unsafe fn read_cstr(addr: usize, max_len: usize) -> Option<Vec<u8>> {
    if addr == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(64);
    for i in 0..max_len {
        // 每 64 字节批量检查一次，兼顾安全与性能
        if i % 64 == 0 && !is_range_committed(addr + i, 64.min(max_len - i)) {
            return None;
        }
        let b = read_u8(addr + i)?;
        if b == 0 {
            return Some(out);
        }
        out.push(b);
    }
    None
}
