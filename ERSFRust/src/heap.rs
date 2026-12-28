//! The list with which the engine shares out memory of the graphics card, see `ersf_core::blocks`. Each frame it gives
//! back what the card is done with, on the main thread: for each block it asked Direct3D how far the card is, then walked
//! past thousands of blocks in use to the next free one.
use std::{
    ptr::null_mut,
    sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering::*},
    time::{Duration, Instant},
};

use elden_common::{hook, log, module, pattern::Pattern};
use ersf_core::blocks::{Block, give_back};
use windows::Win32::System::Threading::{CRITICAL_SECTION, EnterCriticalSection, LeaveCriticalSection, TryEnterCriticalSection};

use crate::settings::GPU_MEMORY;

/// What the engine keeps about one Direct3D queue.
#[repr(C)]
struct Queue {
    _0: usize,
    /// ID3D12Fence
    fence: *mut *const [usize; 9],
    _10: usize,
}

#[repr(C)]
struct Heap {
    _0: usize,
    /// Where the `Block`s come from. It starts at the first multiple of 8, which is right here.
    pool: [u8; 0x68],
    end: Block,
    waiting: [AtomicPtr<Block>; 2],
    from: u64,
    to: u64,
    count: i64,
    free: u64,
    grain: u64,
    _d8: usize,
    lock: CRITICAL_SECTION,
    queues: *const Queue,
    queue_count: u32,
}

const _: () = assert!(std::mem::offset_of!(Heap, end) == 0x70 && std::mem::offset_of!(Heap, queues) == 0x108);

static POOL_TAKE_BACK: AtomicUsize = AtomicUsize::new(0);
/// The game's own function that takes a block.
static TAKE: AtomicUsize = AtomicUsize::new(0);
static TOLD: AtomicUsize = AtomicUsize::new(0);
static DROP_EMPTY: AtomicUsize = AtomicUsize::new(0);

impl Heap {
    /// SAFETY of both: the heap's lock is held, and the block belongs to it and is in use.
    unsafe fn give_back(&mut self, block: *mut Block) {
        // SAFETY: the game's function, which `start` found.
        let drop: unsafe extern "system" fn(*mut u8, *mut Block) = unsafe { std::mem::transmute(POOL_TAKE_BACK.load(Relaxed)) };
        let pool = self.pool.as_mut_ptr();
        let given = unsafe { give_back(&mut self.end, block, |b| drop(pool, b)) };
        self.count -= 1;
        self.free = self.free.wrapping_add(given.size);
        #[cfg(feature = "rig")]
        {
            crate::stats::BLOCKS.add(1);
            crate::stats::BLOCK_STEPS.add(given.steps as u64);
        }
    }

    unsafe fn collect(&mut self) {
        // How far the card is, asked once for each queue.
        let mut done = [None::<u64>; 256];
        for list in 0..self.waiting.len() {
            let first = self.waiting[list].swap(null_mut(), AcqRel);
            let (mut block, mut kept, mut last) = (first, null_mut::<Block>(), null_mut::<Block>());
            while !block.is_null() {
                // SAFETY: blocks in the list belong to us now, and stay valid until they are given back.
                unsafe {
                    let next = (*block).free_after;
                    let (queue, work) = (((*block).tag >> 56) as usize, (*block).tag & 0xFF_FFFF_FFFF_FFFF);
                    let done = *done[queue].get_or_insert_with(|| {
                        let fence = (*self.queues.add(queue)).fence;
                        // ID3D12Fence::GetCompletedValue
                        std::mem::transmute::<usize, unsafe extern "system" fn(*mut *const [usize; 9]) -> u64>((**fence)[8])(fence)
                    });
                    if done < work {
                        if last.is_null() {
                            kept = block;
                        } else {
                            (*last).free_after = block;
                        }
                        last = block;
                        #[cfg(feature = "rig")]
                        crate::stats::BLOCKS_WAIT.add(1);
                    } else {
                        self.give_back(block);
                    }
                    block = next;
                }
            }
            if !kept.is_null() {
                let mut now = self.waiting[list].load(Relaxed);
                loop {
                    // SAFETY: still ours until the exchange.
                    unsafe { (*last).free_after = now };
                    match self.waiting[list].compare_exchange_weak(now, kept, AcqRel, Relaxed) {
                        Ok(_) => break,
                        Err(other) => now = other,
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn collect(heap: *mut Heap) {
    // SAFETY: the game calls this with a living heap.
    unsafe {
        // Nobody else takes from these lists, so nothing can be missed.
        if (*heap).waiting.iter().all(|w| w.load(Relaxed).is_null()) {
            return;
        }
        EnterCriticalSection(&raw mut (*heap).lock);
        (*heap).collect();
        LeaveCriticalSection(&raw mut (*heap).lock);
    }
}

unsafe extern "system" fn free_now(heap: *mut Heap, block: *mut Block) {
    // SAFETY: as above, with a block that is in use.
    unsafe {
        EnterCriticalSection(&raw mut (*heap).lock);
        (*heap).give_back(block);
        LeaveCriticalSection(&raw mut (*heap).lock);
    }
}

/// The game's own way to take a block, null when there is no room.
unsafe fn try_take(heap: *mut Heap, size: u64, grain: u64) -> *mut Block {
    // SAFETY: the game's function with its own arguments.
    unsafe {
        // For tests: the large heap counts as full early.
        #[cfg(feature = "rig")]
        {
            static MOST: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
                std::env::var("ELDEN_SMALL_POOL").ok().and_then(|v| v.parse::<u64>().ok()).map_or(u64::MAX, |mb| mb << 20)
            });
            let all = (*heap).to - (*heap).from;
            if all > 64 << 20 && all.wrapping_sub((*heap).free) > *MOST {
                return null_mut();
            }
        }
        let original: unsafe extern "system" fn(*mut Heap, u64, u64) -> *mut Block = std::mem::transmute(TAKE.load(Relaxed));
        original(heap, size, grain)
    }
}

/// How long the game may stand still for room.
const PATIENCE: Duration = Duration::from_secs(2);

/// Takes a block, with the heap's lock held. The game gives back what the card is done with only once per frame, and when there
/// is no room it goes on without memory and crashes. Two large frames in a row are enough for that.
unsafe extern "system" fn take(heap: *mut Heap, size: u64, grain: u64) -> *mut Block {
    // SAFETY: a living heap whose lock is held.
    unsafe {
        let block = try_take(heap, size, grain);
        if !block.is_null() {
            return block;
        }
        let begin = Instant::now();
        loop {
            (*heap).collect();
            let block = try_take(heap, size, grain);
            let waits = (*heap).waiting.iter().any(|w| !w.load(Relaxed).is_null());
            if !block.is_null() || !waits || begin.elapsed() > PATIENCE {
                if TOLD.fetch_add(1, Relaxed) < 10 {
                    let took = begin.elapsed().as_secs_f64() * 1000.0;
                    let how = if block.is_null() { "found none" } else { "made some" };
                    log!("no room left in {} MB of memory for a frame, {how} in {took:.1} ms", ((*heap).to - (*heap).from) >> 20);
                }
                return block;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

const TAKE_CODE: &str = "48 89 5C 24 18 55 56 41 55 41 56 41 57 48 83 EC 20 48 8B 81 D0 00 00 00 4C 8D 72 FF";
/// The game's lists of whole heaps, for each of four kinds of memory.
#[repr(C)]
struct Lists {
    lists: [*mut u8; 2],
    _10: [usize; 3],
    /// A `CRITICAL_SECTION` begins 8 bytes in.
    mutex: *mut u8,
}
const LISTS: usize = 0x70;
/// Frames that may go by without tidying while somebody else is at a list.
const LEFT_ALONE: u32 = 120;

/// Gives heaps that have become empty back to the system, all but one of each. The game does it on the main thread in every frame,
/// and waits for whoever is at a list: often a loading thread that gets a new heap from the system just then, which takes long.
/// It isn't urgent, so the next frame will do.
unsafe extern "system" fn tidy(manager: *mut u8) {
    static SKIPPED: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
    // Once per frame, by the main thread: a good place to notice this too.
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    if FRAMES.fetch_add(1, Relaxed) % 64 == 0 {
        crate::uploads::if_lost();
    }
    // SAFETY: the game's living object with its four kinds of memory, and the game's function that does the work for one list.
    unsafe {
        let drop_empty: unsafe extern "system" fn(*mut [usize; 2], *mut u8, u32, u8) = std::mem::transmute(DROP_EMPTY.load(Relaxed));
        for (kind, skipped) in SKIPPED.iter().enumerate() {
            let entry = &*manager.add(LISTS).cast::<Lists>().add(kind);
            let lock = entry.mutex.add(8).cast::<CRITICAL_SECTION>();
            if !TryEnterCriticalSection(lock).as_bool() {
                if skipped.fetch_add(1, Relaxed) < LEFT_ALONE {
                    #[cfg(feature = "rig")]
                    crate::stats::HEAPS_LEFT.add(1);
                    continue;
                }
                EnterCriticalSection(lock);
            }
            skipped.store(0, Relaxed);
            for (i, list) in entry.lists.into_iter().enumerate() {
                drop_empty(&mut [0; 2], list, kind as u32, u8::from(i == 0));
            }
            LeaveCriticalSection(lock);
        }
    }
}

const TIDY: &str = "40 57 48 83 EC 40 48 C7 44 24 20 FE FF FF FF 48 89 5C 24 50 48 89 74 24 60 33 F6 48 8D 59 78 90 48 8B 7B 20 48 89 7C 24 28 \
    83 CA FF 48 8B CF E8 ?? ?? ?? ?? C6 44 24 30 01 41 B1 01 44 8B C6 48 8B 53 F8 48 8D 4C 24 58 E8";
/// Behind it: the address of the function for one list.
const TIDY_LEN: usize = 73;

const COLLECT: &str = "4C 8B DC 57 41 54 41 55 41 56 41 57 48 81 EC 80 00 00 00 48 C7 44 24 20 FE FF FF FF 49 89 5B 10";
/// There twice with the same code.
const FREE_NOW: &str = "41 56 48 83 EC 40 48 C7 44 24 20 FE FF FF FF 48 89 5C 24 50 48 89 6C 24 58 48 89 74 24 60 48 89 7C 24 68 \
    48 8B DA 48 8B F1 4C 8D B1 D8 00 00 00 4C 89 74 24 28 83 CA FF 49 8B CE E8 ?? ?? ?? ?? C6 44 24 30 01 48 FF 8E C0 00 00 00";
/// In it: the pool is at heap + 8, rounded up to a multiple of 8, and takes back a block.
const POOL_CALL: &str = "48 8D 46 08 48 8B C8 48 F7 D9 83 E1 07 48 03 C8 E8";

fn replace() -> Result<(), String> {
    let game = module::game();
    let collect_at = elden_common::pattern::find_function("the memory list", COLLECT).ok_or("not found")?;
    // SAFETY: inside of the game's code.
    let near = unsafe { std::slice::from_raw_parts((collect_at - 0x1000) as *const u8, 0x2000) };
    let free: Vec<usize> = Pattern::new(FREE_NOW).find_in(near).into_iter().map(|at| collect_at - 0x1000 + at).collect();
    if free.is_empty() || free.len() > 2 {
        return Err(format!("{} functions that free a block", free.len()));
    }
    let mut pools: Vec<usize> = Pattern::new(POOL_CALL)
        .find_in(near)
        .into_iter()
        .map(|at| elden_common::pattern::relative(collect_at - 0x1000 + at + 17, 4))
        .collect();
    pools.dedup();
    let [pool] = pools[..] else { return Err(format!("{} pools", pools.len())) };
    if !game.is_code(pool) {
        return Err("no pool".into());
    }
    POOL_TAKE_BACK.store(pool, Relaxed);
    // SAFETY: the starts of functions that take what the detours take.
    unsafe {
        hook::function(collect_at, collect as *const () as usize)?;
        for at in free {
            hook::function(at, free_now as *const () as usize)?;
        }
    }
    let take_at = elden_common::pattern::find_function("taking a block", TAKE_CODE).ok_or("no function that takes a block")?;
    // SAFETY: as above.
    unsafe { hook::function_into(take_at, take as *const () as usize, &TAKE) }?;
    let tidy_at = elden_common::pattern::find_function("throwing away heaps", TIDY).ok_or("no function that throws heaps away")?;
    DROP_EMPTY.store(elden_common::pattern::relative(tidy_at + TIDY_LEN, 4), Relaxed);
    // SAFETY: as above; the whole function is replaced.
    unsafe { hook::function(tidy_at, tidy as *const () as usize) }.map(drop)
}

pub fn start() {
    if !GPU_MEMORY.on() {
        return;
    }
    match replace() {
        Ok(()) => log!("memory of the graphics card is given back quickly"),
        Err(e) => log!("the memory list stays as it is: {e}"),
    }
}
