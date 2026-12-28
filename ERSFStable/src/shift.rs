//! The game keeps the middle of the world close to the player, because numbers lose precision far away from 0. Every 32 m it
//! moves everything there is back by that distance within one frame, which takes 5 to 9 ms. Half of that is grass: the
//! matrices of up to 200,000 tufts are computed again, also of those behind the player.
use crate::{log, settings::WORLD_SHIFTS};
use elden_common::{
    hook::{self, Registers},
    pattern::find_function,
    rtti,
};
use std::sync::{
    Mutex,
    atomic::{
        AtomicU32, AtomicU64, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
};

/// The largest distance of the player from the middle, in metres, for each direction.
const THEIRS: [f32; 3] = [32.0; 3];
/// Still precise to a hundredth of a millimetre.
const OURS: [f32; 3] = [128.0; 3];
/// Where the engine's `FieldArea` keeps it.
const LIMIT: u64 = 0x260;
/// The world only moves by multiples of this.
const GRID: f32 = 8.0;

/// Before the game looks whether the player is too far away, once per frame.
unsafe extern "system" fn look(r: &mut Registers) {
    let limit = (r.rcx + LIMIT) as *mut [f32; 3];
    let (now, want) = (unsafe { *limit }, if WORLD_SHIFTS.on() { OURS } else { THEIRS });
    // Another mod may have set something else.
    if now != want && (now == THEIRS || now == OURS) {
        unsafe { *limit = want };
    }
}

/// Some thousand tufts of the same kind.
const CLUSTER: &str = "CS::CSGrassRenderClusterModel";
const DRAW: usize = 3;
const MOVE: usize = 5;
const LOADED: usize = 7;
static DRAW_THEIRS: AtomicUsize = AtomicUsize::new(0);
static MOVE_THEIRS: AtomicUsize = AtomicUsize::new(0);

/// What the engine passes along: x, y, z, 0.
#[repr(C, align(16))]
struct Distance([f32; 4]);

/// # Safety
/// `cluster` must be alive. It is only looked at when it is loaded.
unsafe fn loaded(cluster: usize) -> bool {
    unsafe {
        let table = *(cluster as *const *const usize);
        std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> bool>(*table.add(LOADED))(cluster)
    }
}

/// How far the tufts still have to move: from where the first one is to where it belongs, its place within the cluster's
/// area plus the middle of the area, which the engine always keeps up to date. None when that doesn't look like a move.
///
/// # Safety
/// The cluster must be loaded.
unsafe fn behind(cluster: usize) -> Option<[f32; 3]> {
    let follow = |at: usize, offsets: &[usize]| {
        offsets.iter().try_fold(at, |at, o| {
            // SAFETY: the engine follows the same pointers when it draws the cluster.
            let next = unsafe { *((at + o) as *const usize) };
            (next != 0).then_some(next)
        })
    };
    let three = |at: usize| unsafe { *(at as *const [f32; 3]) };
    let within = three(follow(cluster, &[0x20, 0x18])?);
    let middle = three(follow(cluster, &[0x408])? + 0x90);
    let now = three(follow(cluster, &[0x40, 0x28, 8])? + 0x30);
    let left: [f32; 3] = std::array::from_fn(|i| within[i] + middle[i] - now[i]);
    let whole: [f32; 3] = left.map(|d| (d / GRID).round() * GRID);
    left.iter().zip(whole).all(|(a, b)| (a - b).abs() < 0.02).then_some(whole)
}

/// Counts moves, so that a cluster is only looked at once after each.
static MOVES: AtomicU32 = AtomicU32::new(1);
/// The clusters that are where they belong: address and number of the last move.
static SETTLED: [AtomicU64; 4096] = [const { AtomicU64::new(0) }; 4096];
static LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

/// The world has moved. The tufts of the cluster follow when they are drawn the next time.
unsafe extern "system" fn move_later(cluster: usize, distance: *const Distance) {
    // SAFETY: the game's object, and the original function with its own arguments.
    unsafe {
        if WORLD_SHIFTS.on() && loaded(cluster) && behind(cluster).is_some() {
            MOVES.fetch_add(1, Release);
            return;
        }
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const Distance)>(MOVE_THEIRS.load(Relaxed))(cluster, distance);
    }
}

/// Several threads draw, and two of them can have the same cluster: one for the picture, one for a shadow.
unsafe fn settle(cluster: usize) {
    let hash = ((cluster as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize;
    let mark = (cluster as u64 >> 4) << 20 | (MOVES.load(Acquire) & 0xF_FFFF) as u64;
    let settled = &SETTLED[hash % SETTLED.len()];
    // SAFETY: the game's object.
    unsafe {
        if settled.load(Acquire) == mark || !loaded(cluster) {
            return;
        }
        let _one = LOCKS[hash % LOCKS.len()].lock();
        if let Some([x, y, z]) = behind(cluster)
            && [x, y, z] != [0.0; 3]
        {
            #[cfg(feature = "rig")]
            crate::stats::GRASS_MOVED.add(*((cluster + 0x4C) as *const u32) as u64);
            let distance = Distance([x, y, z, 0.0]);
            std::mem::transmute::<usize, unsafe extern "system" fn(usize, *const Distance)>(MOVE_THEIRS.load(Relaxed))(cluster, &distance);
        }
        settled.store(mark, Release);
    }
}

unsafe extern "system" fn draw(cluster: usize, context: usize, size: usize) {
    unsafe {
        settle(cluster);
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, usize, usize)>(DRAW_THEIRS.load(Relaxed))(cluster, context, size);
    }
}

const LOOK_CODE: &str = "40 53 48 81 EC A0 00 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 44 24 50";

pub fn start() {
    if let Some(at) = find_function("the distance between world shifts", LOOK_CODE) {
        // SAFETY: the start of a function that takes the `FieldArea`. Nothing jumps back there.
        match unsafe { hook::place(at, look) } {
            Ok(()) => log!("the world moves every {} m", OURS[0]),
            Err(e) => log!("the world still moves every {} m: {e}", THEIRS[0]),
        }
    }
    let Some(table) = rtti::vtable(CLUSTER) else { return log!("the grass moves as before") };
    // SAFETY: the function table of that class. Drawing comes first: it also works when nothing is behind.
    unsafe {
        let read = |i: usize| *((table + i * 8) as *const usize);
        DRAW_THEIRS.store(read(DRAW), Relaxed);
        MOVE_THEIRS.store(read(MOVE), Relaxed);
        let done = hook::table_entry(table, DRAW, draw as *const () as usize).is_some()
            && hook::table_entry(table, MOVE, move_later as *const () as usize).is_some();
        log!("{}", if done { "grass moves when it is drawn" } else { "the grass moves as before" });
    }
}
