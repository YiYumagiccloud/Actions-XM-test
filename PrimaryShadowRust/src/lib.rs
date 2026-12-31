//! PrimaryShadow —— Rust 零依赖重构版
//!
//! 与 C++ 版行为一致：
//!   - Hook cSystem::Ctor，记录所有构造的单例（最多 8192 个）
//!   - 通过 vtable[4] 获取 DTI 名称，定位 "sVolumeRenderer"
//!   - 按 <DLL同名>.ini 的 [Settings] 控制 sVolumeRenderer + 0x38（VolumeRendering：
//!     -1 不修改 / 0 强制关闭 / 1 强制开启；VolumeRendererAddress 可手填对象地址）
//!   - 支持 INI 热重载（每秒检查文件修改时间）
//!   - 用 VirtualQuery 校验内存替代 C++ SEH，避免访问无效指针崩溃
//!   - 日志输出到 DLL 同目录 <DLL同名>.log，格式 [PrimaryShadow HH:MM:SS] ...
//!   - 导出 Load() 与自定义 DllMain，兼容 Stracker's / ASI 加载器

mod win32;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use win32::*;

const NAME: &str = "PrimaryShadow";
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

const DEFAULT_INI: &str = concat!(
    "; Primary Shadow Tweak (Volume Rendering)\r\n\r\n",
    "[Settings]\r\n",
    "; -1 = 不修改, 0 = 强制关闭, 1 = 强制开启\r\n",
    "VolumeRendering=-1\r\n\r\n",
    "; 如果自动找不到，手填对象地址(0x开头)\r\n",
    "VolumeRendererAddress=0\r\n",
);

static STARTED: AtomicBool = AtomicBool::new(false);
static SINGLETONS: [AtomicUsize; MAX_SINGLETONS] = [const { AtomicUsize::new(0) }; MAX_SINGLETONS];
static SINGLETON_COUNT: AtomicUsize = AtomicUsize::new(0);
static VOLUME_RENDERER: AtomicUsize = AtomicUsize::new(0);
static INI_PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
struct Settings {
    volume_rendering: i32,
    volume_renderer_address: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume_rendering: -1,
            volume_renderer_address: 0,
        }
    }
}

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
        && (mbi.protect & 0xF0) != 0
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
            return Some(read_ascii_cstr(name_ptr));
        }
        if (0x1400_0000_0000..0x1500_0000_0000).contains(&name_ptr) {
            if let Some(first) = read_u8(name_ptr) {
                if (first >= b'a' && first <= b'z') || (first >= b'A' && first <= b'Z') {
                    return Some(read_ascii_cstr(name_ptr));
                }
            }
        }
    }
    None
}

unsafe fn read_ascii_cstr(addr: usize) -> String {
    let mut bytes = Vec::with_capacity(128);
    for i in 0..128 {
        match read_u8(addr + i) {
            Some(0) | None => break,
            Some(ch) if (0x20..=0x7E).contains(&ch) => bytes.push(ch),
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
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
    if !is_readable(ctor_addr, PATCH_LENGTH) {
        return false;
    }
    let entry = std::slice::from_raw_parts(ctor_addr as *const u8, PATCH_LENGTH);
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
    // 32 字节 shadow space + call record_singleton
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
        "[PrimaryShadow] cSystem::Ctor hooked at {:#X} -> cave {:#X}",
        ctor_addr, cave
    ));
    true
}

fn dump_singletons() {
    let count = SINGLETON_COUNT.load(Ordering::Acquire).min(MAX_SINGLETONS);
    let limit = count.min(10);
    log_msg(&format!("dumping {} singletons (showing up to {})", count, limit));
    for i in 0..limit {
        let inst = SINGLETONS[i].load(Ordering::Acquire);
        if inst == 0 {
            continue;
        }
        let dti = unsafe { get_dti_safe(inst) }.unwrap_or(0);
        let name = if dti != 0 {
            unsafe { read_dti_name_safe(dti) }
        } else {
            None
        };
        log_msg(&format!(
            "  [{}] inst=0x{:X} dti=0x{:X} name={}",
            i,
            inst,
            dti,
            name.unwrap_or_else(|| "?".into())
        ));
    }
}

unsafe fn try_find_volume_renderer() -> bool {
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
            log_msg(&format!("found sVolumeRenderer at 0x{:X} (index {})", inst, i));
            return true;
        }
    }
    false
}

fn try_parse_int(s: &str) -> Option<i32> {
    let s = s.trim_matches(|c| c == ' ' || c == '\t');
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = match s.as_bytes()[0] {
        b'+' => (false, &s[1..]),
        b'-' => (true, &s[1..]),
        _ => (false, s),
    };
    if rest.is_empty() {
        return None;
    }
    let mut val: i64 = 0;
    for b in rest.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (b - b'0') as i64;
        if val > i32::MAX as i64 + 1 {
            return None;
        }
    }
    Some(if neg { -val as i32 } else { val as i32 })
}

fn parse_uintptr(s: &str) -> Option<usize> {
    let s = s.trim_matches(|c| c == ' ' || c == '\t');
    let (radix, rest) = if let Some(r) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (16u64, r)
    } else if let Some(r) = s.strip_prefix('0') {
        (8u64, r)
    } else {
        (10u64, s)
    };
    if rest.is_empty() {
        return if radix == 8 { Some(0) } else { None };
    }
    let mut val: u64 = 0;
    for b in rest.bytes() {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u64,
            b'a'..=b'f' => (b - b'a' + 10) as u64,
            b'A'..=b'F' => (b - b'A' + 10) as u64,
            _ => return None,
        };
        if d >= radix {
            return None;
        }
        val = val.checked_mul(radix)?.checked_add(d)?;
    }
    Some(val as usize)
}

fn load_settings(path: &Path) -> Settings {
    let mut s = Settings::default();
    if let Some(v) = get_private_profile_string("Settings", "VolumeRendering", path)
        .and_then(|text| try_parse_int(&text))
    {
        s.volume_rendering = v;
    }
    if let Some(v) = get_private_profile_string("Settings", "VolumeRendererAddress", path)
        .and_then(|text| parse_uintptr(&text))
    {
        s.volume_renderer_address = v;
    }
    s
}

fn apply_volume_rendering(settings: &Settings) {
    let mut vr = VOLUME_RENDERER.load(Ordering::Acquire);
    if vr == 0 && settings.volume_renderer_address != 0 {
        vr = settings.volume_renderer_address;
        VOLUME_RENDERER.store(vr, Ordering::Release);
    }
    if vr == 0 || settings.volume_rendering < 0 {
        return;
    }
    let enabled = settings.volume_rendering != 0;
    if !unsafe { try_write_bool(vr + VOLUME_RENDERER_ENABLED_OFFSET, enabled) } {
        VOLUME_RENDERER.store(0, Ordering::Release);
    }
}

fn create_default_ini(path: &Path) {
    if path.exists() {
        return;
    }
    let _ = std::fs::write(path, DEFAULT_INI.as_bytes());
}

fn dll_paths() -> Option<(PathBuf, String)> {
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
    let cut = full.rfind(['\\', '/'])?;
    let dir = &full[..=cut];
    let file = &full[cut + 1..];
    let stem = match file.rfind('.') {
        Some(p) if p > 0 => &file[..p],
        _ => file,
    };
    Some((PathBuf::from(dir), stem.to_string()))
}

fn worker() {
    let (dir, stem) = match dll_paths() {
        Some(v) => v,
        None => {
            init_log(NAME);
            log_msg("Failed to resolve DLL path");
            STARTED.store(false, Ordering::Release);
            return;
        }
    };
    init_log(&stem);
    let ini_path = dir.join(format!("{}.ini", stem));
    let _ = INI_PATH.set(ini_path.clone());

    log_msg(&format!("PrimaryShadow (Volume) loaded from {}", dir.join(format!("{}.dll", stem)).display()));

    create_default_ini(&ini_path);
    let mut settings = load_settings(&ini_path);
    let mut ini_write_time = get_file_write_time(&ini_path);

    log_msg("Trying to install cSystem::Ctor hook immediately...");
    let mut hook_installed = false;
    let mut attempts = 0;
    while STARTED.load(Ordering::Acquire) && !hook_installed {
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { install_csystem_ctor_hook() }))
            .unwrap_or(false);
        if ok {
            hook_installed = true;
            log_msg("cSystem::Ctor hooked early!");
            break;
        }
        attempts += 1;
        if attempts % 100 == 0 {
            log_msg(&format!("Still trying to hook... (attempt {})", attempts));
        }
        unsafe { Sleep(10) };
    }
    if !hook_installed {
        log_msg("Failed to hook cSystem::Ctor, aborting.");
        STARTED.store(false, Ordering::Release);
        return;
    }

    unsafe { Sleep(8000) };
    log_msg(&format!(
        "recorded {} singletons so far",
        SINGLETON_COUNT.load(Ordering::Acquire).min(MAX_SINGLETONS)
    ));

    let mut found = false;
    for _ in 0..30 {
        if !STARTED.load(Ordering::Acquire) {
            return;
        }
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { try_find_volume_renderer() }))
            .unwrap_or(false);
        if ok {
            found = true;
            log_msg("found sVolumeRenderer during initial search!");
            break;
        }
        unsafe { Sleep(2000) };
    }
    if !found {
        log_msg("sVolumeRenderer not found in initial search, dumping for diagnosis");
        dump_singletons();
        log_msg("patch inactive for now; hook stays installed and will keep retrying");
    }

    let mut last_retry = unsafe { GetTickCount() };
    let mut tick = 0;
    while STARTED.load(Ordering::Acquire) {
        unsafe { Sleep(10) };
        if VOLUME_RENDERER.load(Ordering::Acquire) == 0 {
            let now = unsafe { GetTickCount() };
            if now.wrapping_sub(last_retry) >= 5000 {
                last_retry = now;
                let ok = catch_unwind(AssertUnwindSafe(|| unsafe { try_find_volume_renderer() }))
                    .unwrap_or(false);
                if ok {
                    log_msg("found sVolumeRenderer on retry!");
                }
            }
            continue;
        }

        apply_volume_rendering(&settings);

        tick += 1;
        if tick >= 100 {
            tick = 0;
            let ft = get_file_write_time(&ini_path);
            if ft != ini_write_time {
                ini_write_time = ft;
                let updated = load_settings(&ini_path);
                if updated != settings {
                    settings = updated;
                    if settings.volume_renderer_address != 0 {
                        VOLUME_RENDERER.store(settings.volume_renderer_address, Ordering::Release);
                    }
                    log_msg(&format!("reloaded: VolumeRendering={}", settings.volume_rendering));
                }
            }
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
