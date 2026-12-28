//! Grass is drawn in clusters. For each one, the engine's function goes through all tufts: it tests them against the six
//! planes around the picture, one after the other, with a call for each plane, sorts what is left by distance and copies the
//! places for the card with a call for each matrix. Here the loops of that function are done in fewer steps, everything
//! before and after them stays.
use std::{
    arch::x86_64::__m128,
    mem::transmute,
    slice,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use crate::{log, settings::GRASS};
use elden_common::{
    hook::{self, Registers},
    pattern::{self, Pattern},
    rtti,
};
use ersf_core::tufts::{self, Row, Seen, Tuft};

/// From the point where the memory for the card is there to the end of the loop with the test. The numbers in it are the
/// places on the stack that are used below.
const PICK: &str = "8B 85 30 01 00 00 41 89 43 30 0F 57 C0 F3 0F 10 8D 50 02 00 00 0F 2F C8 0F 86 FE 00 00 00 44 38 3D ?? ?? ?? ?? 0F 84 F1 \
                    00 00 00 41 8B FF 45 85 C9 0F 84 B5 03 00 00 0F 28 F9 0F C6 FF 00 F3 44 0F 10 8D 48 02 00 00 F3 44 0F 10 05 ?? ?? ?? ?? \
                    48 8B 74 24 60 4C 8B 64 24 78 4C 8B 6D 98 48 63 C7 48 6B C8 58 48 89 8D 30 01 00 00 48 03 4C 24 58 E8 ?? ?? ?? ?? F3 0F \
                    10 40 2C 0F 28 C8 F3 0F 10 50 1C 0F 28 C2 F3 0F 10 60 0C 0F 28 F4 0F 14 F1 41 0F 14 C0 0F 14 F0 0F 28 CE 0F C6 CF E8 0F \
                    28 C6 0F C6 C1 D4 0F 29 85 40 01 00 00 49 8B 8D 40 04 00 00 48 85 C9 74 50 48 8B 01 48 8D 95 40 01 00 00 FF 50 20 85 C0 \
                    74 3F 41 8B DF 48 8B 8D 30 01 00 00 48 03 4C 24 58 48 89 0C DE 66 0F 7F B5 30 01 00 00 41 0F 28 D9 4C 8D 85 30 01 00 00 \
                    BA 06 00 00 00 49 8B CD E8 ?? ?? ?? ?? 41 89 04 DC 45 89 7C DC 04 41 FF C7 FF C7 3B BD 10 02 00 00 0F 82 47 FF FF FF";
/// In it: behind what is still needed, whether there is a test for each tuft, where to go without any, the key for sorting.
const START: usize = 10;
const TESTS: usize = 33;
const NONE: usize = 51;
const KEY: usize = 0xF9;

/// Behind the loops: sorting, copying, and the beginning of the end.
const COPY: &str = "4C 8B 6D 88 4C 8B 64 24 68 48 8B 75 80 4C 89 BD 30 01 00 00 45 85 FF 0F 84 09 02 00 00 48 8B 5C 24 78 80 3D ?? ?? ?? ?? 00 \
                    74 1A 33 C0 88 44 24 50 45 8B C7 4A 8D 14 C3 4C 8D 4C 24 50 48 8B CB E8 ?? ?? ?? ?? 45 85 FF 0F 84 1C 01 00 00 48 8D 43 \
                    04 48 89 45 80 41 8B CF 48 89 4C 24 68 4C 8B 7D A8 48 8B 4C 24 60 48 63 00 48 8B 1C C1 4D 85 E4 0F 84 D4 00 00 00 48 8B \
                    CB E8 ?? ?? ?? ?? 4C 8B C6 48 8B D0 49 8B CC E8 ?? ?? ?? ?? 4C 03 E6 48 8B 7D B0 48 85 FF 74 1D 48 8B CB E8 ?? ?? ?? ?? \
                    4C 8B C6 48 8B D0 48 8B CF E8 ?? ?? ?? ?? 48 03 FE 48 89 7D B0 48 8B 7D 90 48 85 FF 74 1D 48 8B CB E8 ?? ?? ?? ?? 4C 8B \
                    C6 48 8B D0 48 8B CF E8 ?? ?? ?? ?? 48 03 FE 48 89 7D 90 80 BD 11 01 00 00 00 74 61 83 7C 24 70 02 75 5A 4D 85 F6 74 19 \
                    48 8B CB E8 ?? ?? ?? ?? 4C 8B C6 48 8B D0 49 8B CE E8 ?? ?? ?? ?? 4C 03 F6 4D 85 ED 74 19 48 8B CB E8 ?? ?? ?? ?? 4C 8B \
                    C6 48 8B D0 49 8B CD E8 ?? ?? ?? ?? 4C 03 EE 4D 85 FF 74 19 48 8B CB E8 ?? ?? ?? ?? 4C 8B C6 48 8B D0 49 8B CF E8 ?? ?? \
                    ?? ?? 4C 03 FE 48 8B 4C 24 60 48 8B 45 80 48 83 C0 08 48 89 45 80 48 83 6C 24 68 01 0F 85 04 FF FF FF 4C 8B BD 30 01 00 \
                    00 48 8B 5D B8 48 8B 03 48 8B 54 24 78 48 8B CB FF 50 68 48 8B 03 48 8B 54 24 60 48 8B CB FF 50 68 48 8B 45 C0 44 89 78 \
                    38";
/// In it: whether they are sorted, and where the loop has ended.
const SORTS: usize = 0x24;
const END: usize = 0x16A;
/// The calls for the places in it, and what they have to be.
const PLACES: [(usize, &str); 6] = [
    (0x7A, "48 63 41 30 48 8B 04 C1 C3"),
    (0x9C, "48 63 41 30 48 8B 44 C1 10 C3"),
    (0xC2, "48 63 41 30 48 8B 44 C1 20 C3"),
    (0xF4, "80 79 3E 00 8B 41 30 77 02 FF C8 85 C0 79 03 03 41 34 48 98 48 8B 04 C1 C3"),
    (0x112, "80 79 3E 00 8B 41 30 77 02 FF C8 85 C0 79 03 03 41 34 48 98 48 8B 44 C1 10 C3"),
    (0x130, "80 79 3E 00 8B 41 30 77 02 FF C8 85 C0 79 03 03 41 34 48 98 48 8B 44 C1 20 C3"),
];
/// Where it goes when none is left: only gives the lists back.
const EMPTY: &str = "48 8B 7D B8 48 8B 07 48 8B 54 24 78 48 8B CF FF 50 68 48 8B 54 24 60";

/// What the camera sees, as a class of the engine, and its test for a ball: first the box, then the planes.
const VOLUME: &str = "GXBS::GXViewVolume";
const TEST: usize = 4;
const BALL: &str = "0F 28 12 0F 28 CA 0F 28 DA 0F C6 CA FF 0F C6 C9 00 0F 58 D9 0F 5C D1 0F 57 C9 0F 28 C2 0F C6 05 ?? ?? ?? ?? E8 0F C6 D0 D4 0F \
                    28 C3 0F C6 05 ?? ?? ?? ?? E8 0F C6 D8 D4 0F C2 99 20 02 00 00 01 0F 28 81 30 02 00 00 0F C2 C2 01 66 0F EB D8 0F 28 C3 \
                    0F C6 C1 E8 0F C6 D8 D4 0F C2 D9 00 0F 50 C3 83 F8 0F 74 03 33 C0 C3 48 81 C1 60 01 00 00 E9";
const PLANES: usize = 0x160;
const LEAST: usize = 0x220;
const MOST: usize = 0x230;

static ENDS: AtomicUsize = AtomicUsize::new(0);
static NOTHING: AtomicUsize = AtomicUsize::new(0);
static TESTING: AtomicUsize = AtomicUsize::new(0);
static SORTING: AtomicUsize = AtomicUsize::new(0);
static KEYS: AtomicUsize = AtomicUsize::new(0);
static VOLUMES: AtomicUsize = AtomicUsize::new(0);

type Key = unsafe extern "system" fn(usize, u32, *const __m128, f32) -> u32;

unsafe extern "system" fn drawing(r: &mut Registers) -> usize {
    if !GRASS.on() {
        return 0;
    }
    let (stack, frame) = (r.stack(), r.rbp as usize);
    // SAFETY: the places on the stack are those of the code that was compared, and it has just filled them.
    unsafe {
        let at = |a: usize| *(a as *const usize);
        let context = at(frame - 0x68);
        let count = *((frame + 0x210) as *const u32) as usize;
        let bias = *((frame + 0x248) as *const f32);
        let radius = *((frame + 0x250) as *const f32);
        let tufts = at(stack + 0x58) as *const Tuft;
        let list = at(stack + 0x78) as *mut u64;
        if count == 0 {
            return 0;
        }
        let seen = if radius > 0.0 && *(TESTING.load(Relaxed) as *const u8) != 0 {
            let volume = at(context + 0x440);
            if volume == 0 || at(volume) != VOLUMES.load(Relaxed) {
                return 0;
            }
            let row = |o: usize| *((volume + o) as *const Row);
            Some(Seen::new(&*((volume + PLANES) as *const [Row; 6]), row(LEAST), row(MOST), radius))
        } else {
            None
        };
        let key: Key = transmute(KEYS.load(Relaxed));
        let n = tufts::pick(tufts, count, seen.as_ref(), |place| key(context, 6, place, bias), list);
        let order = slice::from_raw_parts_mut(list, n);
        if *(SORTING.load(Relaxed) as *const u8) != 0 {
            order.sort_unstable();
        }
        let to = |a: usize| at(a) as *mut Row;
        let now = [to(stack + 0x68), to(frame - 0x50), to(frame - 0x70)];
        let two = *((frame + 0x111) as *const u8) != 0 && *((stack + 0x70) as *const i32) == 2;
        let before = if two { [r.r14 as *mut Row, to(frame - 0x78), to(frame - 0x58)] } else { [std::ptr::null_mut(); 3] };
        tufts::copy(tufts, order, at(frame - 0x80) / size_of::<Row>(), now, before);
        #[cfg(feature = "rig")]
        {
            crate::stats::CLUSTERS.add(1);
            crate::stats::TUFTS.add(count as u64);
            crate::stats::TUFTS_SEEN.add(n as u64);
        }
        r.r15 = n as u64;
        *((frame + 0x130) as *mut u64) = n as u64;
        r.xmm[9] = [bias, 0.0, 0.0, 0.0];
        if n == 0 { NOTHING.load(Relaxed) } else { ENDS.load(Relaxed) }
    }
}

/// Whether the code at an address is what the pattern says.
fn is(address: usize, text: &str) -> bool {
    // SAFETY: in the middle of the game's code, which is longer than any pattern here.
    let code = unsafe { slice::from_raw_parts(address as *const u8, text.split_whitespace().count()) };
    Pattern::new(text).find_in(code) == [0]
}

pub fn start() {
    let install = || -> Result<(), String> {
        let pick = pattern::find("where tufts are picked", PICK).ok_or("the loop isn't found")?;
        let copy = pattern::find("where tufts are copied", COPY).ok_or("the end of the loop isn't found")?;
        if !(pick..pick + 0x300).contains(&copy) {
            return Err("its parts aren't where they should be".into());
        }
        let target = |call: usize| pattern::relative(call + 1, 4);
        if !PLACES.iter().all(|&(call, code)| is(target(copy + call), code)) {
            return Err("the places are kept in another way".into());
        }
        let nothing = pattern::relative(pick + NONE, 4);
        if !is(nothing, EMPTY) {
            return Err("its end is another one".into());
        }
        let volume = rtti::vtable(VOLUME).ok_or("the class of the view isn't found")?;
        // SAFETY: a table of functions of the game. The test is a jump to where it really is.
        let test = unsafe { *((volume + TEST * 8) as *const usize) };
        // SAFETY: as above.
        if unsafe { *(test as *const u8) } != 0xE9 || !is(target(test), BALL) {
            return Err("the view is tested in another way".into());
        }
        VOLUMES.store(volume, Relaxed);
        NOTHING.store(nothing, Relaxed);
        ENDS.store(copy + END, Relaxed);
        TESTING.store(pattern::relative(pick + TESTS, 4), Relaxed);
        SORTING.store(pattern::relative(copy + SORTS, 5), Relaxed);
        KEYS.store(pattern::relative(pick + KEY, 4), Relaxed);
        // SAFETY: nothing jumps behind it, and at both ends the code finds what the loops would have left.
        unsafe { hook::branch(pick + START, drawing) }
    };
    match install() {
        Ok(()) => log!("grass: ready"),
        Err(e) => log!("grass is drawn as before: {e}"),
    }
}
