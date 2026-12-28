//! COM vtable hook on `ID3D12Device::CreateGraphicsPipelineState`.
//!
//! `D3D12CreateDevice` hands the game an `ID3D12Device*`. We clone its vtable into
//! our own owned memory, swap slot 6 (3 IUnknown + GetNodeCount + CreateCommandQueue
//! + CreateCommandAllocator + CreateGraphicsPipelineState) with our hook, and point
//! the device object at the cloned vtable. System DLL memory is never modified.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config::Config;
use crate::logger;
use crate::twins::{self, Twin};

/// Number of vtable slots copied from the real device vtable.
const VTABLE_LEN: usize = 64;
/// ID3D12Device vtable slot for CreateGraphicsPipelineState (x64 Windows ABI).
const CREATE_GPS_SLOT: usize = 6;
/// sizeof(D3D12_GRAPHICS_PIPELINE_STATE_DESC) on x64.
const GPS_DESC_SIZE: usize = 232;
const PS_BYTECODE_OFFSET: usize = 24;

pub struct RuntimeState {
    pub config: Config,
    pub twins: Vec<Twin>,
}

static STATE: OnceLock<RuntimeState> = OnceLock::new();
static ORIG_CREATE_GPS: AtomicUsize = AtomicUsize::new(0);
static VTABLES: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();

type CreateGpsFn = unsafe extern "system" fn(
    *mut c_void,
    *const c_void,
    *const u8,
    *mut *mut c_void,
) -> i32;

pub fn init(dll_dir: &Path) {
    let _ = STATE.get_or_init(|| {
        let config = Config::load(dll_dir);
        logger::init(&config.log_path, config.logging);
        let twins = twins::load_twins(&config, dll_dir);
        logger::log(&format!(
            "[gtao-rs] init: enabled={} match_by_length={} verify_ao_signature={} variants={}",
            config.enabled,
            config.match_by_length,
            config.verify_ao_signature,
            twins.len()
        ));
        RuntimeState { config, twins }
    });
}

pub unsafe fn install(device: *mut c_void) {
    if device.is_null() {
        return;
    }
    let Some(state) = STATE.get() else {
        return;
    };
    if !state.config.enabled || state.twins.is_empty() {
        logger::log("[gtao-rs] hook not installed (disabled or no twins)");
        return;
    }
    let device_ptr = device as *mut *const usize;
    let orig_vtable = *device_ptr;
    if orig_vtable.is_null() {
        return;
    }
    if ORIG_CREATE_GPS
        .compare_exchange(0, *orig_vtable.add(CREATE_GPS_SLOT), Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        let mut cloned = vec![0usize; VTABLE_LEN];
        for i in 0..VTABLE_LEN {
            cloned[i] = *orig_vtable.add(i);
        }
        cloned[CREATE_GPS_SLOT] = create_gps_hook as *const () as usize;

        let boxed = cloned.into_boxed_slice();
        let raw = Box::into_raw(boxed) as *mut usize;
        VTABLES
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(raw as usize);
        *device_ptr = raw as *const usize;
        logger::log("[gtao-rs] ID3D12Device::CreateGraphicsPipelineState hook installed");
    }
}

unsafe extern "system" fn create_gps_hook(
    this: *mut c_void,
    p_desc: *const c_void,
    riid: *const u8,
    pp_pipeline_state: *mut *mut c_void,
) -> i32 {
    let orig: CreateGpsFn = std::mem::transmute(ORIG_CREATE_GPS.load(Ordering::Acquire));
    if !p_desc.is_null() {
        if let Some(state) = STATE.get() {
            if state.config.enabled {
                let mut desc = [0u8; GPS_DESC_SIZE];
                std::ptr::copy_nonoverlapping(p_desc as *const u8, desc.as_mut_ptr(), GPS_DESC_SIZE);
                let ps_ptr = usize::from_le_bytes(desc[PS_BYTECODE_OFFSET..PS_BYTECODE_OFFSET + 8].try_into().unwrap());
                let ps_len = usize::from_le_bytes(desc[PS_BYTECODE_OFFSET + 8..PS_BYTECODE_OFFSET + 16].try_into().unwrap());
                if ps_ptr != 0 && ps_len >= 32 && ps_len < 4 * 1024 * 1024 {
                    let ps = std::slice::from_raw_parts(ps_ptr as *const u8, ps_len);
                    if let Some((replacement, _)) = twins::find_replacement(ps, &state.twins, &state.config) {
                        desc[PS_BYTECODE_OFFSET..PS_BYTECODE_OFFSET + 8]
                            .copy_from_slice(&(replacement.as_ptr() as usize).to_le_bytes());
                        desc[PS_BYTECODE_OFFSET + 8..PS_BYTECODE_OFFSET + 16]
                            .copy_from_slice(&(replacement.len() as usize).to_le_bytes());
                        return orig(this, desc.as_ptr() as *const c_void, riid, pp_pipeline_state);
                    }
                }
            }
        }
    }
    orig(this, p_desc, riid, pp_pipeline_state)
}
