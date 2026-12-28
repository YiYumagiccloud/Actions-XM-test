//! ERSF Stable: the low-risk edition of Elden Ring Simply Fast, for EldenRingModLoader (dinput8.dll proxy).
//!
//! Keeps only the five repairs that work by changing a number, caching a map, or redirecting one whole function at its entry:
//!   - LightSettings  (GXParam mixed only when values change)
//!   - WorldShifts    (world moved every 128 m instead of 32 m, grass follows when drawn)
//!   - ShadowWalls    (invisible shadow walls without the per-pixel hole search)
//!   - ShadowCopies   (far shadows copied only where the camera sees them)
//!   - ShelterMap     (map from above kept for up to 80 ms while the camera hardly moves)
//! plus `patience::have()` (GPU resources kept 6 frames instead of 2, a crash fix with no switch).
//!
//! Deliberately left out:
//!   - `Frames.Limit` and the loading wait hook: UnlockTheFps / FPS Unleashed already own frame pacing.
//!   - `Devices`: FromStutterFix already skips the controller re-scan on device changes.
//!   - `Priority`: SetCPUAffinity already manages CPU scheduling.
//!   - `FastLocks`, `GpuMemory`, `Effects`, `Uploads`, `RayMaterials`, `Files`, `Grass`: the high-risk rewrites that caused
//!     loading hitches and frame drops.
#![allow(non_snake_case)]

mod copies;
mod params;
mod settings;
mod shelter;
mod shift;
mod solid;
#[cfg(feature = "rig")]
mod stats;

use std::{ffi::c_void, panic, sync::Once};

use elden_common::{log, log as logging, module, patience};
use windows::Win32::Foundation::HMODULE;

const DLL_PROCESS_ATTACH: u32 = 1;

/// Guards the whole initialization: DllMain, Load and ermokie may all be called for the same DLL.
static STARTED: Once = Once::new();

/// Starts the five low-risk repairs exactly once.
fn start() {
    STARTED.call_once(|| {
        let path = module::own_path();
        logging::init(&path.with_file_name("ERSF.log"));
        panic::set_hook(Box::new(|info| log!("error: {info}")));
        log!("ERSF Stable {}", env!("CARGO_PKG_VERSION"));
        settings::CONFIG.start(path.with_extension("toml"));
        patience::have();
        params::start();
        shift::start();
        solid::start();
        copies::start();
        shelter::start();
        #[cfg(feature = "rig")]
        std::thread::spawn(stats::follow);
    });
}

/// # Safety
/// Only the Windows loader calls this.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(_module: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        start();
    }
    1
}

/// Entry point for EldenRingModLoader / Mod Engine 2 style loaders that call an exported initializer.
#[unsafe(no_mangle)]
pub extern "C" fn Load() {
    start();
}

/// Entry point expected by the ERD tools / techiew mod family (`ermokie`).
#[unsafe(no_mangle)]
pub extern "C" fn ermokie() {
    start();
}
