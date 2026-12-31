//! Minimal, ABI-exact bindings to the ReShade 6 Add-on C API.
//!
//! Verified against crosire/reshade v6.8.0 (RESHADE_API_VERSION 20) and
//! v6.9.1 (RESHADE_API_VERSION 21) headers:
//!   addon_event::create_pipeline            = 27
//!   pipeline_subobject_type::pixel_shader  = 5
//!   sizeof(api::shader_desc)               = 48
//!   sizeof(api::pipeline_subobject)        = 16
//! All functions are resolved via GetProcAddress on the ReShade module.

use std::ffi::{c_char, c_int, c_void};
#[cfg(target_os = "windows")]
use std::ffi::CStr;
use std::sync::OnceLock;

pub const RESHADE_API_VERSION: u32 = 20;
pub const EVENT_INIT_PIPELINE: u32 = 26;
pub const EVENT_CREATE_PIPELINE: u32 = 27;
pub const EVENT_BIND_PIPELINE: u32 = 42;
pub const EVENT_DRAW: u32 = 52;
pub const EVENT_DRAW_INDEXED: u32 = 53;
pub const PIPELINE_SUBOBJECT_PIXEL_SHADER: u32 = 5;

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetProcAddress(h_module: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[repr(C)]
pub struct ShaderDesc {
    pub code: *const u8,
    pub code_size: usize,
    pub entry_point: *const c_char,
    pub spec_constants: u32,
    pub spec_constant_ids: *const u32,
    pub spec_constant_values: *const u32,
}

#[repr(C)]
pub struct PipelineSubobject {
    pub ty: u32,
    pub count: u32,
    pub data: *mut c_void,
}

type RegisterAddonFn = extern "system" fn(*mut c_void, u32) -> bool;
type UnregisterAddonFn = extern "system" fn(*mut c_void);
type RegisterEventForAddonFn = extern "system" fn(*mut c_void, u32, *mut c_void);
type UnregisterEventForAddonFn = extern "system" fn(*mut c_void, u32, *mut c_void);
type LogMessageFn = extern "system" fn(*mut c_void, c_int, *const c_char);
type RegisterOverlayFn = extern "system" fn(*const c_char, *mut c_void);
type UnregisterOverlayFn = extern "system" fn(*const c_char, *mut c_void);
type RegisterOverlayForAddonFn = extern "system" fn(*mut c_void, *const c_char, *mut c_void);
type UnregisterOverlayForAddonFn = extern "system" fn(*mut c_void, *const c_char, *mut c_void);
pub type ImGuiTableFn = extern "system" fn(u32) -> *const c_void;

struct Api {
    register_addon: RegisterAddonFn,
    unregister_addon: UnregisterAddonFn,
    register_event: RegisterEventForAddonFn,
    unregister_event: UnregisterEventForAddonFn,
    log_message: LogMessageFn,
    register_overlay: Option<RegisterOverlayFn>,
    unregister_overlay: Option<UnregisterOverlayFn>,
    register_overlay_for_addon: Option<RegisterOverlayForAddonFn>,
    unregister_overlay_for_addon: Option<UnregisterOverlayForAddonFn>,
    imgui_table: Option<ImGuiTableFn>,
}

static API: OnceLock<Option<Api>> = OnceLock::new();

#[cfg(target_os = "windows")]
fn proc(module: *mut c_void, name: &str) -> Option<*mut c_void> {
    let cname = CStr::from_bytes_with_nul(name.as_bytes()).ok()?;
    let ptr = unsafe { GetProcAddress(module, cname.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
}

#[cfg(not(target_os = "windows"))]
fn proc(_module: *mut c_void, _name: &str) -> Option<*mut c_void> {
    None
}

unsafe fn from_proc<T>(ptr: *mut c_void) -> T {
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    std::mem::transmute_copy(&ptr)
}

fn bind(reshade_module: *mut c_void) -> Option<&'static Api> {
    API.get_or_init(|| {
        if reshade_module.is_null() {
            return None;
        }
        Some(Api {
            register_addon: unsafe {
                from_proc(proc(reshade_module, "ReShadeRegisterAddon\0")?)
            },
            unregister_addon: unsafe {
                from_proc(proc(reshade_module, "ReShadeUnregisterAddon\0")?)
            },
            register_event: unsafe {
                from_proc(proc(reshade_module, "ReShadeRegisterEventForAddon\0")?)
            },
            unregister_event: unsafe {
                from_proc(proc(reshade_module, "ReShadeUnregisterEventForAddon\0")?)
            },
            log_message: unsafe { from_proc(proc(reshade_module, "ReShadeLogMessage\0")?) },
            register_overlay: proc(reshade_module, "ReShadeRegisterOverlay\0")
                .map(|p| unsafe { from_proc(p) }),
            unregister_overlay: proc(reshade_module, "ReShadeUnregisterOverlay\0")
                .map(|p| unsafe { from_proc(p) }),
            register_overlay_for_addon: proc(
                reshade_module,
                "ReShadeRegisterOverlayForAddon\0",
            )
            .map(|p| unsafe { from_proc(p) }),
            unregister_overlay_for_addon: proc(
                reshade_module,
                "ReShadeUnregisterOverlayForAddon\0",
            )
            .map(|p| unsafe { from_proc(p) }),
            imgui_table: proc(reshade_module, "ReShadeGetImGuiFunctionTable\0")
                .map(|p| unsafe { from_proc(p) }),
        })
    })
    .as_ref()
}

pub fn register_addon(module: *mut c_void, reshade_module: *mut c_void) -> bool {
    let Some(api) = bind(reshade_module) else {
        return false;
    };
    (api.register_addon)(module, RESHADE_API_VERSION)
}

pub fn unregister_addon(module: *mut c_void) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        (api.unregister_addon)(module);
    }
}

pub fn register_event(module: *mut c_void, event: u32, callback: *mut c_void) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        (api.register_event)(module, event, callback);
    }
}

pub fn unregister_event(module: *mut c_void, event: u32, callback: *mut c_void) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        (api.unregister_event)(module, event, callback);
    }
}

/// 注册插件设置页；title 为 null 时嵌入 ReShade「插件」标签页的本插件名下，
/// title 非 null 时按 RenoDX 的做法注册一个独立的命名窗口。
pub fn register_overlay(title: *const c_char, callback: *mut c_void) -> bool {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        if let Some(func) = api.register_overlay {
            func(title, callback);
            return true;
        }
    }
    false
}

pub fn unregister_overlay(title: *const c_char, callback: *mut c_void) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        if let Some(func) = api.unregister_overlay {
            func(title, callback);
        }
    }
}

/// 显式携带插件模块句柄注册 overlay（等价 RenoDX 经 SDK 的调用路径）。
pub fn register_overlay_for_addon(
    module: *mut c_void,
    title: *const c_char,
    callback: *mut c_void,
) -> bool {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        if let Some(func) = api.register_overlay_for_addon {
            func(module, title, callback);
            return true;
        }
        return register_overlay(title, callback);
    }
    false
}

pub fn unregister_overlay_for_addon(
    module: *mut c_void,
    title: *const c_char,
    callback: *mut c_void,
) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        if let Some(func) = api.unregister_overlay_for_addon {
            func(module, title, callback);
        } else {
            unregister_overlay(title, callback);
        }
    }
}

pub fn overlay_api_available() -> bool {
    API.get()
        .and_then(|a| a.as_ref())
        .map(|a| a.register_overlay.is_some() || a.register_overlay_for_addon.is_some())
        .unwrap_or(false)
}

pub fn imgui_function_table() -> Option<ImGuiTableFn> {
    API.get().and_then(|a| a.as_ref()).and_then(|a| a.imgui_table)
}

pub fn log_message(module: *mut c_void, msg: &str) {
    if let Some(api) = API.get().and_then(|a| a.as_ref()) {
        if let Ok(cmsg) = std::ffi::CString::new(msg) {
            (api.log_message)(module, 2, cmsg.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn abi_matches_reshade_6_8_and_6_9() {
        assert_eq!(RESHADE_API_VERSION, 20);
        assert_eq!(EVENT_INIT_PIPELINE, 26);
        assert_eq!(EVENT_CREATE_PIPELINE, 27);
        assert_eq!(EVENT_BIND_PIPELINE, 42);
        assert_eq!(EVENT_DRAW, 52);
        assert_eq!(EVENT_DRAW_INDEXED, 53);
        assert_eq!(PIPELINE_SUBOBJECT_PIXEL_SHADER, 5);
        assert_eq!(size_of::<ShaderDesc>(), 48);
        assert_eq!(offset_of!(ShaderDesc, code), 0);
        assert_eq!(offset_of!(ShaderDesc, code_size), 8);
        assert_eq!(size_of::<PipelineSubobject>(), 16);
        assert_eq!(offset_of!(PipelineSubobject, ty), 0);
        assert_eq!(offset_of!(PipelineSubobject, count), 4);
        assert_eq!(offset_of!(PipelineSubobject, data), 8);
    }
}
