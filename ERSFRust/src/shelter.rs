//! Rain, snow and other effects have to stay outside of buildings. For that the engine draws the world around the camera once
//! more, from above: a small and a large area, in every frame, with everything that happens for a shadow of the sun. Only
//! effects look at it. Here the map stays for a moment, together with the matrices that belong to it, while the camera hardly
//! moves.
use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Instant,
};

use crate::{log, settings::SHELTER_MAP};
use elden_common::{hook, pattern};
use ersf_core::keep::{self, Stand};

/// Asks the scene whether it has this map, and which of the two areas are wanted.
const PASS: &str = "80 BF ?? ?? ?? ?? 00 0F 84 ?? ?? ?? ?? 44 0F B6 BF ?? ?? ?? ?? 44 0F B6 B7 ?? ?? ?? ?? 45 84 FF 75 09 45 84 F6 0F 84";

static THEIRS: AtomicUsize = AtomicUsize::new(0);

struct Kept {
    scene: usize,
    stand: Stand,
    since: Instant,
}

/// The game itself, and the small scenes of its menus.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
const MOST: usize = 4;

fn keeps(scene: usize, stand: &Stand) -> bool {
    let now = Instant::now();
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept.iter_mut().find(|k| k.scene == scene) {
        if keep::still_good(&k.stand, stand, (now - k.since).as_secs_f32()) {
            return true;
        }
        (k.stand, k.since) = (*stand, now);
        return false;
    }
    if kept.len() == MOST {
        kept.remove(0);
    }
    kept.push(Kept { scene, stand: *stand, since: now });
    false
}

unsafe extern "system" fn pass(a: usize, commands: usize, camera: *const Stand, d: usize, scene: usize, kind: u32) {
    // SAFETY: the engine's own function and arguments. The camera begins with its matrix.
    unsafe {
        if SHELTER_MAP.on() && keeps(scene, &*camera) {
            #[cfg(feature = "rig")]
            crate::stats::SHELTER_KEPT.add(1);
            return;
        }
        #[cfg(feature = "rig")]
        crate::stats::SHELTER_DRAWN.add(1);
        let theirs: unsafe extern "system" fn(usize, usize, *const Stand, usize, usize, u32) = std::mem::transmute(THEIRS.load(Relaxed));
        theirs(a, commands, camera, d, scene, kind);
    }
}

pub fn start() {
    let install = || -> Result<(), String> {
        let theirs = pattern::find_function("the map from above", PASS).ok_or("it isn't found")?;
        // SAFETY: the function has these arguments and returns nothing.
        unsafe { hook::function_into(theirs, pass as *const () as usize, &THEIRS) }
    };
    match install() {
        Ok(()) => log!("shelter map: ready"),
        Err(e) => log!("the shelter map stays as it is: {e}"),
    }
}
