//! The settings of the map for light, fog and colours ("GXParam"). About 500 values are mixed anew in every frame, on all
//! threads and with the main thread waiting: from up to 21 places that fade into each other, for the time of day. It takes
//! a millisecond, and nearly all of them come out as they were.
//!
//! Here a value that changes fast is still mixed in every frame, and the others every few frames, in turns. When a place
//! comes or goes, or the time jumps, all of them are mixed at once.
use std::{
    mem::MaybeUninit,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
};

use elden_common::{
    hook::{self, Registers},
    log,
    pattern::find_function,
};
use ersf_core::pace::{Pace, Paces, difference, interval};

use crate::settings::LIGHT_SETTINGS;

/// Frames that a value can stay as it is: while nothing fades, and while something does.
const LONGEST: u32 = 16;
const FADING: u32 = 3;
/// A jump of a place's weight, or of the time of day in hours, that isn't a slow change any more.
const JUMP: f32 = 0.03;
const TIME_JUMP: f32 = 0.03;

/// A value that some part of the renderer reads.
#[repr(C)]
struct Accessor {
    _0: [u8; 9],
    /// It is on its way from one value to another by itself.
    moving: bool,
    _a: [u8; 2],
    elapsed: f32,
    duration: f32,
    param: u32,
    place: u32,
    group: i32,
    enabled: bool,
    _21: [u8; 3],
    count: u32,
    parts: *const Part,
    /// Not mixed yet since it was made or pointed somewhere else.
    fresh: bool,
    _31: [u8; 0x13],
    /// The last mixing says that another one may give something else.
    needed: bool,
}

#[repr(C)]
struct Part {
    _0: usize,
    now: *const u8,
    _10: [usize; 3],
    size: u32,
    valid: bool,
}

/// One of the places whose settings are mixed.
#[repr(C)]
struct Place {
    id: u64,
    /// Active, over, and what else.
    flags: u32,
    /// 1 comes, 2 goes.
    state: u32,
    elapsed: f32,
    duration: f32,
    speed: f32,
    weight: f32,
    fixed: u32,
    fixed_weight: f32,
    _28: u64,
    color: [u32; 4],
    _40: u32,
    /// Hours.
    time: f32,
    _48: u64,
}

const PLACES: usize = 21;
const NOBODY: u64 = 0xFFFF_FFFF;

/// The places of one part of the map.
#[repr(C)]
struct Region {
    places: [Place; PLACES],
    _690: usize,
    _698: [Leaving; PLACES],
    _938: usize,
    leaving: u64,
}

/// Places that are left while the next one is there already.
#[repr(C)]
struct Leaving {
    _0: usize,
    from: *const Place,
    to: *const Place,
    _18: usize,
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(Accessor, needed) == 0x44 && offset_of!(Accessor, parts) == 0x28);
    assert!(offset_of!(Part, size) == 0x28 && size_of::<Part>() == 0x30);
    assert!(offset_of!(Place, weight) == 0x1C && offset_of!(Place, time) == 0x44 && size_of::<Place>() == 0x50);
    assert!(offset_of!(Region, leaving) == 0x940);
};

/// What a region looked like in the last frame.
#[derive(Clone, PartialEq)]
struct Seen {
    /// Everything that doesn't change bit by bit.
    fixed: u64,
    weights: [f32; PLACES],
    time: f32,
}

struct Manager {
    address: usize,
    regions: Vec<Seen>,
    /// The region whose turn it is.
    next: usize,
}

/// Only the main thread gets here, as with everything that updates the scene.
static MANAGERS: std::sync::Mutex<(Vec<Manager>, usize)> = std::sync::Mutex::new((Vec::new(), 0));
/// How many frames a value may stay as it is, as of this frame. 1: all of them are mixed.
static LONGEST_NOW: AtomicU32 = AtomicU32::new(1);
static PACES: Paces<4096> = Paces::new();

type Update = unsafe extern "system" fn(*mut Accessor, usize, usize, usize, f32);
type Advance = unsafe extern "system" fn(*const Region, f32, usize);
static UPDATE: AtomicUsize = AtomicUsize::new(0);
static ADVANCE: AtomicUsize = AtomicUsize::new(0);

/// The start of the frame's work for one scene.
unsafe extern "system" fn begin(registers: &mut Registers) {
    let address = registers.rcx as usize;
    let Ok(mut managers) = MANAGERS.lock() else { return };
    let (list, current) = &mut *managers;
    let index = list.iter().position(|m| m.address == address).unwrap_or_else(|| {
        // One for the world, one or two for menus. Old ones would only be in the way.
        if list.len() >= 8 {
            list.clear();
        }
        list.push(Manager { address, regions: Vec::new(), next: 0 });
        list.len() - 1
    });
    let manager = &mut list[index];
    // Regions that went away at the end of the list weren't noticed by the last frame.
    let gone = manager.next != manager.regions.len();
    manager.regions.truncate(manager.next);
    manager.next = 0;
    *current = index;
    #[cfg(feature = "rig")]
    {
        crate::stats::PARAMS_FRAMES.add(1);
        crate::stats::PARAMS_GONE.add(gone as u64);
    }
    LONGEST_NOW.store(if gone || !LIGHT_SETTINGS.on() { 1 } else { LONGEST }, Relaxed);
}

impl Place {
    fn fixed(&self) -> u64 {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
        [
            self.id,
            pair(self.flags, self.state),
            pair(self.duration.to_bits(), self.speed.to_bits()),
            pair(self.fixed, self.fixed_weight.to_bits()),
            pair(self.color[0], self.color[1]),
            pair(self.color[2], self.color[3]),
            pair(self._40, 0),
        ]
        .into_iter()
        .fold(K, |h, x| (h ^ x).wrapping_mul(K).rotate_left(29))
    }
}

/// Lets the places of a region fade, then looks what is different from the last frame.
unsafe extern "system" fn advance(region: *const Region, time: f32, more: usize) {
    // SAFETY: the game's function with its own arguments.
    unsafe { std::mem::transmute::<usize, Advance>(ADVANCE.load(Relaxed))(region, time, more) };
    if LONGEST_NOW.load(Relaxed) == 1 && !LIGHT_SETTINGS.on() {
        return;
    }
    // SAFETY: a living region.
    let region = unsafe { &*region };
    let mut now = Seen { fixed: 0, weights: [0.0; PLACES], time: region.places[0].time };
    let add = |fixed: &mut u64, place: &Place, at: usize| *fixed ^= place.fixed().rotate_left(at as u32);
    for (i, place) in region.places.iter().enumerate().filter(|(_, p)| p.id != NOBODY) {
        add(&mut now.fixed, place, i);
        now.weights[i] = place.weight;
    }
    let mut fading = false;
    for leaving in &region._698[..(region.leaving as usize).min(PLACES)] {
        let count = (leaving.to as usize).saturating_sub(leaving.from as usize) / size_of::<Place>();
        // SAFETY: the list of the game, which only the main thread changes.
        for place in unsafe { std::slice::from_raw_parts(if count == 0 { std::ptr::dangling() } else { leaving.from }, count) } {
            add(&mut now.fixed, place, 31);
            fading = true;
        }
    }
    let Ok(mut managers) = MANAGERS.lock() else { return };
    let (list, current) = &mut *managers;
    let Some(manager) = list.get_mut(*current) else { return };
    let longest = match manager.regions.get_mut(manager.next) {
        Some(old) => {
            let jump = now.weights.iter().zip(&old.weights).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            #[cfg(feature = "rig")]
            {
                crate::stats::PARAMS_FIXED.add((now.fixed != old.fixed) as u64);
                crate::stats::PARAMS_JUMP.add((jump > JUMP) as u64);
                crate::stats::PARAMS_TIME.add(((now.time - old.time).abs() > TIME_JUMP) as u64);
                crate::stats::PARAMS_FADE.add((fading || jump != 0.0) as u64);
            }
            let longest = if now.fixed != old.fixed || jump > JUMP || (now.time - old.time).abs() > TIME_JUMP {
                1
            } else if fading || jump != 0.0 {
                FADING
            } else {
                LONGEST
            };
            *old = now;
            longest
        }
        None => {
            #[cfg(feature = "rig")]
            crate::stats::PARAMS_NEW.add(1);
            manager.regions.push(now);
            1
        }
    };
    manager.next += 1;
    LONGEST_NOW.fetch_min(longest, Relaxed);
}

/// Mixes one value. Several threads do this at the same time, each value has one of them.
unsafe extern "system" fn update(accessor: *mut Accessor, places: usize, sets: usize, defaults: usize, time: f32) {
    // SAFETY: the game's function with its own arguments, called for a living accessor.
    let original = || unsafe { std::mem::transmute::<usize, Update>(UPDATE.load(Relaxed))(accessor, places, sets, defaults, time) };
    // SAFETY: as above.
    let a = unsafe { &*accessor };
    if !a.needed || !a.enabled {
        return original();
    }
    #[cfg(feature = "rig")]
    crate::stats::PARAMS.add(1);
    let (key, longest) = (accessor as usize, LONGEST_NOW.load(Relaxed));
    let pace = PACES.get(key).filter(|_| !a.fresh && !a.moving);
    let allowed = pace.map_or(1, |p| p.interval.min(longest));
    if let Some(p) = pace
        && p.since + 1 < allowed
    {
        PACES.set(key, Pace { since: p.since + 1, ..p });
        return;
    }
    #[cfg(feature = "rig")]
    crate::stats::PARAMS_MIXED.add(1);
    // SAFETY: the game fills the parts when it makes the accessor.
    let parts = unsafe { std::slice::from_raw_parts(a.parts, if a.parts.is_null() { 0 } else { a.count as usize }) };
    let parts = || parts.iter().filter(|p| !p.now.is_null()).map(|p| unsafe { std::slice::from_raw_parts(p.now, p.size as usize) });
    let mut before = [const { MaybeUninit::<u8>::uninit() }; 1024];
    // Up to 31 floats, colours and switches. If there was one with more, it would be mixed every time.
    if parts().map(<[u8]>::len).sum::<usize>() > before.len() || longest == 1 && !LIGHT_SETTINGS.on() {
        return original();
    }
    let mut at = 0;
    for p in parts() {
        // SAFETY: it fits, see above.
        unsafe { p.as_ptr().copy_to_nonoverlapping(before[at..].as_mut_ptr().cast(), p.len()) };
        at += p.len();
    }
    original();
    let (mut change, mut at) = (0f32, 0);
    for p in parts() {
        // SAFETY: written above.
        let old = unsafe { std::slice::from_raw_parts(before[at..].as_ptr().cast::<u8>(), p.len()) };
        if old != p {
            change = change.max(difference(old, p));
        }
        at += p.len();
    }
    let frames = pace.map_or(1, |p| p.since + 1);
    #[cfg(feature = "rig")]
    crate::stats::PARAMS_LATE.add((frames > 1 && change > 0.01) as u64);
    let next = interval(change, frames, LONGEST);
    // Its turn came by itself, or together with all others: then they have to spread again.
    let since = if longest == 1 || pace.is_none() { Paces::<4096>::start(key, next) } else { 0 };
    PACES.set(key, Pace { since, interval: next });
}

const MANAGER_CODE: &str = "48 8B C4 44 89 40 18 F3 0F 11 48 10 55";
const REGION_CODE: &str = "48 89 5C 24 20 55 57 41 56 48 83 EC 30 0F 29 74 24 20";
const VALUE_CODE: &str = "48 8B C4 55 56 57 41 54 41 55 41 56 41 57 48 8D A8 98 FE FF FF 48 81 EC 30 02 00 00 48 C7 45 58 FE FF FF FF";

pub fn start() {
    let what = "the light settings";
    let (Some(manager), Some(region), Some(value)) =
        (find_function(what, MANAGER_CODE), find_function(what, REGION_CODE), find_function(what, VALUE_CODE))
    else {
        return;
    };
    // SAFETY: the starts of functions that take what the detours take. Nothing jumps back to the start of the first.
    let done = unsafe {
        hook::place(manager, begin)
            .and_then(|_| hook::function_into(region, advance as *const () as usize, &ADVANCE))
            .and_then(|_| hook::function_into(value, update as *const () as usize, &UPDATE))
    };
    match done {
        Ok(()) => log!("light settings are only mixed again when they change"),
        Err(e) => log!("{what} stay as they are: {e}"),
    }
}
