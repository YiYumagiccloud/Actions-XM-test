//! D3D12 proxy exports: forward everything to the system d3d12.dll,
//! except D3D12CreateDevice where we install the GTAO PSO vtable hook.

use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::hook;

static HINSTANCE: AtomicUsize = AtomicUsize::new(0);
static SYS_D3D12: OnceLock<usize> = OnceLock::new();

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const i8) -> *mut c_void;
    fn GetModuleFileNameW(hModule: *mut c_void, lpFilename: *mut u16, nSize: u32) -> u32;
}

#[no_mangle]
pub extern "system" fn DllMain(hinst: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == 1 {
        // DLL_PROCESS_ATTACH
        HINSTANCE.store(hinst as usize, Ordering::Relaxed);
    }
    1
}

/// Optional ReShade compatibility: load an extra DLL from our own directory
/// before the system d3d12.dll, so ReShade's D3D12CreateDevice / device-proxy
/// hooks are already installed when we install our vtable hook. This keeps the
/// load order deterministic instead of relying on which proxy loads first.
fn preload_compat_dll(dir: &Path) {
    let Some(name) = crate::config::early_preload(dir) else {
        return;
    };
    // Accept only a plain file name (no path separators) to avoid loading arbitrary paths.
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) {
        return;
    }
    let full = dir.join(&name);
    let wide: Vec<u16> = full.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    crate::logger::log(&format!(
        "[gtao-rs] preload '{}' -> {}",
        name,
        if handle.is_null() { "FAILED" } else { "OK" }
    ));
}

fn sys_d3d12() -> *mut c_void {
    (*SYS_D3D12.get_or_init(|| {
        let dir = dll_dir();
        // Initialize config/logger first so the preload step is visible in gtao_rust.log.
        hook::init(&dir);
        preload_compat_dll(&dir);
        let path: [u16; 30] = [
            b'C' as u16, b':' as u16, b'\\' as u16, b'W' as u16, b'i' as u16, b'n' as u16,
            b'd' as u16, b'o' as u16, b'w' as u16, b's' as u16, b'\\' as u16, b'S' as u16,
            b'y' as u16, b's' as u16, b't' as u16, b'e' as u16, b'm' as u16, b'3' as u16,
            b'2' as u16, b'\\' as u16, b'd' as u16, b'3' as u16, b'd' as u16, b'1' as u16,
            b'2' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
        ];
        unsafe { LoadLibraryW(path.as_ptr()) as usize }
    })) as *mut c_void
}

fn sys_proc(name: &str) -> *mut c_void {
    let module = sys_d3d12();
    let cname = CStr::from_bytes_with_nul(name.as_bytes())
        .expect("export name must be NUL-terminated");
    let proc = unsafe { GetProcAddress(module, cname.as_ptr() as *const i8) };
    assert!(!proc.is_null(), "system d3d12.dll is missing export {}", name);
    proc
}

fn dll_dir() -> PathBuf {
    let hinst = HINSTANCE.load(Ordering::Relaxed) as *mut c_void;
    let mut buf = [0u16; 512];
    let len = unsafe { GetModuleFileNameW(hinst, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    PathBuf::from(path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

macro_rules! forward {
    ($name:ident ( $($arg:ident : $ty:ty),* ) $(-> $ret:ty)?) => {
        #[no_mangle]
        pub extern "system" fn $name( $($arg: $ty),* ) $(-> $ret)? {
            let proc = sys_proc(stringify!($name));
            unsafe {
                let f: extern "system" fn( $($ty),* ) $(-> $ret)? = std::mem::transmute(proc);
                f( $($arg),* )
            }
        }
    };
}

#[no_mangle]
pub extern "system" fn D3D12CreateDevice(
    adapter: *mut c_void,
    minimum_feature_level: i32,
    riid: *const c_void,
    pp_device: *mut *mut c_void,
) -> i32 {
    let proc = sys_proc("D3D12CreateDevice");
    unsafe {
        let f: extern "system" fn(*mut c_void, i32, *const c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(proc);
        let hr = f(adapter, minimum_feature_level, riid, pp_device);
        if hr >= 0 && !pp_device.is_null() && !(*pp_device).is_null() {
            hook::init(&dll_dir());
            hook::install(*pp_device);
        }
        hr
    }
}

forward!(D3D12CoreCreateLayeredDevice(p_unknown: *mut c_void, p_desc: *const c_void, riid: *const c_void, pp_layered_device: *mut *mut c_void) -> i32);
forward!(D3D12CoreGetLayeredDeviceSize(p_desc: *const c_void) -> usize);
forward!(D3D12CoreRegisterLayers(p_layers: *const c_void));
forward!(D3D12CreateRootSignatureDeserializer(p_src_data: *const c_void, src_data_size: usize, riid: *const c_void, pp_deserializer: *mut *mut c_void) -> i32);
forward!(D3D12CreateVersionedRootSignatureDeserializer(p_src_data: *const c_void, src_data_size: usize, riid: *const c_void, pp_deserializer: *mut *mut c_void) -> i32);
forward!(D3D12DeviceRemovedExtendedData(p_device: *mut c_void, riid: *const c_void, pp_dred: *mut *mut c_void) -> i32);
forward!(D3D12EnableExperimentalFeatures(num_features: u32, p_iids: *const c_void, p_config: *const c_void, p_sizes: *const c_void) -> i32);
forward!(D3D12GetDebugInterface(riid: *const c_void, ppv_debug: *mut *mut c_void) -> i32);
forward!(D3D12GetInterface(rclsid: *const c_void, riid: *const c_void, ppv_debug: *mut *mut c_void) -> i32);
forward!(D3D12PIXEventsReplaceBlock(p_events: *const c_void) -> i32);
forward!(D3D12PIXGetThreadInfo() -> *mut c_void);
forward!(D3D12PIXNotifyWakeFromFenceSignal(h_fence: *mut c_void));
forward!(D3D12PIXReportCounter(p_counter_name: *const u16, counter_value: u64));
forward!(D3D12SerializeRootSignature(p_root_signature: *const c_void, version: u32, pp_blob: *mut *mut c_void, pp_error_blob: *mut *mut c_void) -> i32);
forward!(D3D12SerializeVersionedRootSignature(p_root_signature: *const c_void, pp_blob: *mut *mut c_void, pp_error_blob: *mut *mut c_void) -> i32);
forward!(GetBehaviorValue(p_name: *const u8) -> *mut c_void);
forward!(SetAppCompatStringPointer(heap: *mut c_void, p_app_compat_string: *const u8));
