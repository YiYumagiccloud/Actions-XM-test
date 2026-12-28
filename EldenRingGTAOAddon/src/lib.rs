//! ReShade 6 add-on (gtao.addon64) that replaces Elden Ring's raster SSAO
//! pixel shader with the visibility-bitmask GTAO shader from FSS v0.25.
//!
//! Uses the official `addon_event::create_pipeline` interception point:
//! no DLL proxy, no COM vtable hooks, no system DLL patching.

mod config;
mod logger;
mod reshade;
mod twins;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

use config::Config;
use reshade::{PipelineSubobject, ShaderDesc, PIPELINE_SUBOBJECT_PIXEL_SHADER};
use twins::Twin;

struct State {
    config: Config,
    twins: Vec<Twin>,
}

static STATE: OnceLock<State> = OnceLock::new();
static ADDON_MODULE: OnceLock<usize> = OnceLock::new();

#[cfg(target_os = "windows")]
fn module_dir(module: *mut c_void) -> PathBuf {
    let mut buf = [0u16; 512];
    let len = unsafe { kernel32::GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) }
        as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    PathBuf::from(path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(not(target_os = "windows"))]
fn module_dir(_module: *mut c_void) -> PathBuf {
    PathBuf::from(".")
}

#[cfg(target_os = "windows")]
mod kernel32 {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    }
}

/// ReShade add-on entry point: bool AddonInit(HMODULE addon, HMODULE reshade).
#[no_mangle]
pub extern "system" fn AddonInit(addon: *mut c_void, reshade: *mut c_void) -> bool {
    if !reshade::register_addon(addon, reshade) {
        return false;
    }
    let _ = ADDON_MODULE.set(addon as usize);
    let dir = module_dir(addon);
    let config = Config::load(&dir);
    logger::init(&config.log_path, config.logging, addon);
    let twins = twins::load_twins(&config, &dir);

    logger::log(&format!(
        "[gtao-addon] init: enabled={} verify_ao_signature={} variants={} (ReShade create_pipeline={})",
        config.enabled,
        config.verify_ao_signature,
        twins.len(),
        reshade::EVENT_CREATE_PIPELINE
    ));

    let _ = STATE.set(State { config, twins });
    reshade::register_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    true
}

/// ReShade add-on unload entry point: void AddonUninit(HMODULE addon, HMODULE reshade).
#[no_mangle]
pub extern "system" fn AddonUninit(addon: *mut c_void, _reshade: *mut c_void) {
    reshade::unregister_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    reshade::unregister_addon(addon);
    logger::log("[gtao-addon] unloaded");
}

/// bool (api::device *device, api::pipeline_layout layout,
///       uint32_t subobject_count, const api::pipeline_subobject *subobjects)
unsafe extern "system" fn on_create_pipeline(
    _device: *mut c_void,
    _layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    let Some(state) = STATE.get() else {
        return false;
    };
    replace_ps(subobject_count, subobjects, &state.config, &state.twins)
}

unsafe fn replace_ps(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
    cfg: &Config,
    twin_list: &[Twin],
) -> bool {
    if !cfg.enabled || twin_list.is_empty() || subobjects.is_null() {
        return false;
    }

    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.ty != PIPELINE_SUBOBJECT_PIXEL_SHADER || obj.count < 1 || obj.data.is_null() {
            continue;
        }
        // `data` is a non-const void* pointing to a stack-local `api::shader_desc`.
        let desc = &mut *(obj.data as *mut ShaderDesc);
        if desc.code.is_null() || desc.code_size < 32 || desc.code_size > 4 * 1024 * 1024 {
            continue;
        }
        let ps = std::slice::from_raw_parts(desc.code, desc.code_size);
        if let Some((replacement, _)) = twins::find_replacement(ps, twin_list, cfg) {
            desc.code = replacement.as_ptr();
            desc.code_size = replacement.len();
            logger::log(&format!(
                "[gtao-addon] replaced PS ({} -> {} bytes) via create_pipeline",
                ps.len(),
                replacement.len()
            ));
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_ao_subobject_only() {
        let cfg = Config::default();
        let twins = twins::load_twins(&cfg, std::path::Path::new("."));
        assert_eq!(twins.len(), 4);
        let vanilla = b"DXBC\x01\0\0\0".repeat(8);

        let mut ps_desc = ShaderDesc {
            code: vanilla.as_ptr(),
            code_size: vanilla.len(),
            entry_point: std::ptr::null(),
            spec_constants: 0,
            spec_constant_ids: std::ptr::null(),
            spec_constant_values: std::ptr::null(),
        };
        let mut subobjects = [PipelineSubobject {
            ty: PIPELINE_SUBOBJECT_PIXEL_SHADER,
            count: 1,
            data: &mut ps_desc as *mut ShaderDesc as *mut c_void,
        }];

        // Non-AO shader: callback declines, ReShade proceeds normally.
        assert!(!unsafe {
            replace_ps(1, subobjects.as_ptr(), &cfg, &twins)
        });

        // AO twin bytecode: callback replaces the PS pointer and size.
        let ao = &twins[0].replacement;
        ps_desc.code = ao.as_ptr();
        ps_desc.code_size = ao.len();
        assert!(unsafe { replace_ps(1, subobjects.as_ptr(), &cfg, &twins) });
        assert_eq!(ps_desc.code, twins[0].replacement.as_ptr());
        assert_eq!(ps_desc.code_size, twins[0].replacement.len());
    }
}
