//! Elden Ring DLL mod for Mod Engine 3, Elden Mod Loader and EldenRingModLoader: a smoother game. It finds slow parts of the game's engine by the
//! names of their classes and by their code, and does the same work in less time.
//!
//! Adapted for EldenRingModLoader (dinput8.dll proxy) from TheElevatedOne/elden (ERSF):
//!   - keeps the original DllMain synchronous initialization used by me3's `load_early`
//!   - adds the `Load` / `ermokie` exports expected by the ERD / EldenRingModLoader mod ecosystem,
//!     guarded by `Once` so initialization runs exactly once however the DLL is entered
//!   - settings (`ERSF.toml`) and log (`ERSF.log`) live next to the DLL, i.e. beside `ERSF.dll` in `mods\`
#![allow(non_snake_case)]

mod bundles;
mod copies;
mod devices;
mod files;
mod frames;
mod heap;
mod limit;
mod loading;
mod locks;
mod params;
mod pipelines;
mod settings;
mod shelter;
mod shift;
mod solid;
#[cfg(feature = "rig")]
mod stats;
mod tufts;
mod types;
mod uploads;

use std::{ffi::c_void, panic, sync::Once};

use elden_common::{log, log as logging, module, patience};
use windows::Win32::{
    Foundation::HMODULE,
    System::Threading::{ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass},
};

const DLL_PROCESS_ATTACH: u32 = 1;

/// Guards the whole initialization: DllMain, Load and ermokie may all be called for the same DLL.
static STARTED: Once = Once::new();

/// The game before other programs, but not before the system's own work.
fn priority() {
    if settings::PRIORITY.on() {
        // SAFETY: plain calls.
        let _ = unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
    }
}

/// Starts every repair exactly once, in the same order as the upstream mod.
fn start() {
    STARTED.call_once(|| {
        let path = module::own_path();
        logging::init(&path.with_file_name("ERSF.log"));
        panic::set_hook(Box::new(|info| log!("error: {info}")));
        log!("ERSF {}", env!("CARGO_PKG_VERSION"));
        // Before the game's own code runs, so that it finds everything replaced from the start.
        settings::CONFIG.start(path.with_extension("toml"));
        patience::have();
        locks::start();
        heap::start();
        types::start();
        frames::start();
        params::start();
        shift::start();
        solid::start();
        copies::start();
        shelter::start();
        tufts::start();
        files::start();
        bundles::start();
        loading::start();
        limit::start();
        devices::start();
        priority();
        uploads::start();
        pipelines::start();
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
