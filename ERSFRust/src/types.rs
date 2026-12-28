//! An effect (fire, a spell, fog) is a file with thousands of values, and each has a number for its type. For every value the game looks
//! that number up in a sorted table. The library for effects was built without optimisation, so one search goes through some 30 calls.
//! That is two thirds of the time that new effects take when they arrive, all of it on the main thread. This searches directly.
use std::{
    ptr::null_mut,
    sync::atomic::{
        AtomicPtr, AtomicU32, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use elden_common::{
    hook, log, module,
    pattern::{Pattern, find_function, relative},
};
use ersf_core::search::find;

use crate::settings::EFFECTS;

/// `bool find(u32 *index, u16 type)`, once for each of the two tables.
const INDEX_CODE: &str = "66 89 54 24 10 48 89 4C 24 08 57 48 83 EC 30 48 8B FC B9 0C 00 00 00 B8 CC CC CC CC F3 AB 48 8B 4C 24 40 48 6B 05 ?? ?? ?? ?? 28 \
                          48 8B 0D ?? ?? ?? ?? 48 03 C8 48 8B C1 44 0F B6 4C 24 28 4C 8D 44 24 48 48 8B D0 48 8B 0D ?? ?? ?? ?? E8";
/// Where in it the length of the table and its address are given.
const LENGTH: usize = 38;
const START: usize = 46;
const INDEX_STEP: usize = 0x28;

/// `Entry *find(Table *table, u16 type)`
const ENTRY_CODE: &str = "66 89 54 24 10 48 89 4C 24 08 57 48 83 EC 30 48 8B FC B9 0C 00 00 00 B8 CC CC CC CC F3 AB 48 8B 4C 24 40 48 8B 44 24 40 \
                          48 6B 40 10 18";
const ENTRY_STEP: usize = 0x18;

/// Addresses of the pointer to the entries and of their number.
struct Table {
    start: AtomicUsize,
    length: AtomicUsize,
}

static TABLES: [Table; 2] = [const { Table { start: AtomicUsize::new(0), length: AtomicUsize::new(0) } }; 2];
static PLACES: [Places; 3] = [const { Places { known: AtomicPtr::new(null_mut()), asked: AtomicU32::new(0) } }; 3];

/// The place of every type in a table.
struct Known {
    start: usize,
    length: usize,
    of: [u16; 1 << 16],
}

struct Places {
    known: AtomicPtr<Known>,
    /// Searches without it.
    asked: AtomicU32,
}

const NOWHERE: u16 = u16::MAX;

impl Places {
    /// The place of `key` in a table of that length, whose numbers `at` returns.
    fn find(&self, start: *const u8, length: usize, key: u16, at: impl Fn(usize) -> u32) -> Option<usize> {
        /// The game fills the tables bit by bit when it starts. Only a table that stays is worth it.
        const STAYS: u32 = 1000;
        // SAFETY: once there, it is there forever.
        if let Some(known) = unsafe { self.known.load(Acquire).as_ref() }
            && known.start == start as usize
            && known.length == length
        {
            let place = known.of[usize::from(key)];
            return (place != NOWHERE).then_some(place.into());
        }
        let asked = self.asked.fetch_add(1, Relaxed) + 1;
        if asked % STAYS == 0 && asked <= 16 * STAYS && length < NOWHERE.into() {
            let mut known = Box::new(Known { start: start as usize, length, of: [NOWHERE; 1 << 16] });
            for i in (0..length).rev() {
                if let Some(place) = known.of.get_mut(at(i) as usize) {
                    *place = i as u16;
                }
            }
            self.known.store(Box::into_raw(known), Release);
        }
        find(length, key.into(), at)
    }
}

/// Comes before `frames`, which changes the code that this looks for.
pub fn start() {
    if !EFFECTS.on() {
        return;
    }
    let places = Pattern::new(INDEX_CODE).find_all(&module::game());
    let [first, second] = places[..] else { return log!("{} searches for types of effects instead of 2, they stay as they are", places.len()) };
    let Some(entry) = find_function("the search for parts of effects", ENTRY_CODE) else { return };
    for (table, at) in TABLES.iter().zip([first, second]) {
        table.length.store(relative(at + LENGTH, 5), Relaxed);
        table.start.store(relative(at + START, 4), Relaxed);
    }
    let detours = [
        (first, index::<0> as *const () as usize),
        (second, index::<1> as *const () as usize),
        (entry, self::entry as *const () as usize),
    ];
    for (target, detour) in detours {
        // SAFETY: the function with that code, and one that takes and returns the same.
        if let Err(e) = unsafe { hook::function(target, detour) } {
            return log!("a search for effects stays as it is: {e}");
        }
    }
    log!("effects find their types faster");
}

unsafe extern "system" fn index<const N: usize>(out: *mut u32, key: u16) -> bool {
    let table = &TABLES[N];
    // SAFETY: the game's own table, which it fills before it takes any effect in, and the caller's own place for the result.
    unsafe {
        let start = *(table.start.load(Relaxed) as *const *const u8);
        let length = *(table.length.load(Relaxed) as *const usize);
        let place = PLACES[N].find(start, length, key, |i| (*start.add(i * INDEX_STEP).cast::<u16>()).into());
        if let Some(place) = place {
            *out = place as u32;
        }
        place.is_some()
    }
}

#[repr(C)]
struct Entries {
    _0: usize,
    start: *const u8,
    length: usize,
}

unsafe extern "system" fn entry(table: *const Entries, key: u16) -> *const u8 {
    // SAFETY: the game's own table.
    unsafe {
        let Entries { start, length, .. } = *table;
        let place = PLACES[2].find(start, length, key, |i| *start.add(i * ENTRY_STEP).cast::<u32>());
        place.map_or(std::ptr::null(), |i| start.add(i * ENTRY_STEP))
    }
}
