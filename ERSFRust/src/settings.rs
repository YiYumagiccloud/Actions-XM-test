//! All settings of the mod.
use elden_common::config::{Config, Setting};

pub static FAST_LOCKS: Setting = Setting::switch("Engine", "FastLocks", true)
    .text(
        "Fast locks",
        "The game asks Windows for every lock and signal, several for each object it loads. With this they live in the \
         game's own memory, which takes a fraction of the time.",
    )
    .after_restart();

pub static GPU_MEMORY: Setting = Setting::switch("Engine", "GpuMemory", true)
    .text(
        "Graphics memory",
        "Gives memory of the graphics card back without searching through all of it, and without waiting for a thread that is \
         loading. It matters most with ray tracing, where the search takes about a millisecond per frame.",
    )
    .after_restart();

pub static EFFECTS: Setting = Setting::switch("Engine", "Effects", true)
    .text(
        "Effects",
        "The part of the game that moves fire, spells, fog and rain was built with checks for programming mistakes, which take \
         half of its time. With this they are left out.",
    )
    .after_restart();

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

pub static GRASS: Setting = Setting::switch("Engine", "Grass", true).text(
    "Grass",
    "For every tuft of grass at the border of the picture the game looks whether you can see it, sorts them by distance and \
     copies their places. With this it needs far fewer steps for that.",
);

pub static FILES: Setting = Setting::switch("Engine", "Files", true).text(
    "Arriving files",
    "When a new part of the world has been read, the game takes over all its models, effects, collision and sounds in one frame. With \
     this it spreads them over the next few.",
);

pub static LOADING: Setting = Setting::switch("Engine", "Loading", true).text(
    "Faster loading",
    "While the game loads, it still waits between frames to keep its limit, and looks only once per frame which files are ready. With \
     this it doesn't wait, and looks more often.",
);

pub static UPLOADS: Setting = Setting::switch("Engine", "Uploads", true).text(
    "Filling textures",
    "For every texture and buffer that it loads, the game makes a new list for the graphics card and waits until the card is done. With \
     this many of them share one, and nothing waits.",
);

pub static RAY_MATERIALS: Setting = Setting::switch("Engine", "RayMaterials", true).text(
    "Ray tracing materials",
    "With ray tracing the game makes the shaders for rays anew whenever something with a new material comes near, and the frame waits \
     for that, 20 to 100 ms. With this it happens in the background.",
);

pub static DEVICES: Setting = Setting::switch("Engine", "Devices", true).text(
    "Search for controllers",
    "Whenever a device is plugged in or falls asleep, a keyboard or a headset too, the game stops and searches for controllers. With this \
     it searches in the background.",
);

pub static PRIORITY: Setting = Setting::switch("Engine", "Priority", true)
    .text("Before other programs", "When all cores of the processor are busy, the game gets its turn before programs in the background.")
    .after_restart();

pub static LIMIT: Setting = Setting::choice(
    "Frames",
    "Limit",
    1,
    &[
        ("game", "The game's own (60)"),
        ("display", "As the display"),
        ("40", "40"),
        ("50", "50"),
        ("72", "72"),
        ("80", "80"),
        ("90", "90"),
        ("100", "100"),
        ("120", "120"),
        ("144", "144"),
        ("165", "165"),
        ("180", "180"),
        ("200", "200"),
        ("240", "240"),
        ("300", "300"),
        ("360", "360"),
        ("500", "500"),
    ],
)
.text(
    "Limit of the frame rate",
    "How many frames per second there are at most. By itself the game stops at 60. As the display is what a display can show, 144 for one \
     with 144 Hz.",
);

pub static CONFIG: Config = Config {
    name: "ERSF",
    about: "ERSF (Elden Ring Simply Fast): makes slow parts of the game's engine fast. Every setting is one repair. Turn one off to see whether it \
            causes a problem.",
    settings: &[&FAST_LOCKS, &GPU_MEMORY, &EFFECTS, &LIGHT_SETTINGS, &WORLD_SHIFTS, &SHADOW_WALLS, &SHADOW_COPIES, &SHELTER_MAP, &GRASS, &FILES, &LOADING, &UPLOADS, &RAY_MATERIALS, &DEVICES, &PRIORITY, &LIMIT],
    sections: &[
        ("Frames", "Frame rate", "How many frames per second there are at most"),
        ("Engine", "Engine", "Repairs of the engine that all parts of the game gain from"),
    ],
    presets: &[],
};

elden_common::export_settings!(crate::settings::CONFIG);
