//! Settings of the stable (low-risk) edition of ERSF.
//!
//! Only the repairs that work by changing a number, caching a map, or redirecting one whole function at its entry are kept.
//! Everything that touches frame pacing, device scanning, CPU scheduling, file arrival, texture uploads, the effects library,
//! locks or graphics memory is left out on purpose:
//!   - UnlockTheFps / FPS Unleashed already own the frame-rate limit, so `Frames.Limit` and the loading wait hook are gone.
//!   - FromStutterFix already skips the controller re-scan on device changes, so `Devices` is gone.
//!   - SetCPUAffinity already manages CPU scheduling, so `Priority` is gone.
//!   - `FastLocks`, `GpuMemory`, `Effects`, `Uploads`, `RayMaterials`, `Files` and `Grass` are the high-risk rewrites that
//!     caused the loading hitches and frame drops; none of them are built into this edition.
use elden_common::config::{Config, Setting};

pub static LIGHT_SETTINGS: Setting = Setting::switch("Engine", "LightSettings", true).text(
    "Light settings",
    "The game mixes about 500 values for light, fog and colours anew in each frame, for the time of day and all places \
     around you. With this it does that only for the values that change.",
);

pub static WORLD_SHIFTS: Setting = Setting::switch("Engine", "WorldShifts", true).text(
    "World shifts",
    "Every 32 m the game moves the whole world back to its middle, which makes a frame 5 to 9 ms longer. With this it does \
     that every 128 m, and in less time.",
);

pub static SHADOW_WALLS: Setting = Setting::switch("Engine", "ShadowWalls", true).text(
    "Shadow walls",
    "Dungeons are wrapped in large invisible walls that throw shadows. The graphics card looks for holes in them, pixel by \
     pixel, though they have none. With this it doesn't.",
);

pub static SHADOW_COPIES: Setting = Setting::switch("Engine", "ShadowCopies", true).text(
    "Shadow copies",
    "The far shadows of things that never move are kept, and copied into the shadow maps of every frame. With this only the \
     part that you can see is copied. It matters most with fine shadows.",
);

pub static SHELTER_MAP: Setting = Setting::switch("Engine", "ShelterMap", true).text(
    "Shelter map",
    "So that rain and snow stay outside of buildings, the game draws the world around you once more from above, in every \
     frame. With this it keeps that map for up to 80 ms while the camera hardly moves.",
);

pub static CONFIG: Config = Config {
    name: "ERSF Stable",
    about: "ERSF Stable (Elden Ring Simply Fast, low-risk edition): keeps only the five repairs that change a number, cache a map or \
            redirect one whole function at its entry. Excluded on purpose: Limit and Loading (UnlockTheFps), Devices (FromStutterFix), \
            Priority (SetCPUAffinity), and the high-risk FastLocks, GpuMemory, Effects, Uploads, RayMaterials, Files, Grass rewrites.",
    settings: &[&LIGHT_SETTINGS, &WORLD_SHIFTS, &SHADOW_WALLS, &SHADOW_COPIES, &SHELTER_MAP],
    sections: &[("Engine", "Engine", "Low-risk repairs that only change a number, cache a map or redirect one function entry")],
    presets: &[],
};

elden_common::export_settings!(crate::settings::CONFIG);
