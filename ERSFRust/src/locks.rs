//! The engine's signals and locks, five classes that each hold a handle of Windows. Every map object has one of the signals,
//! so loading and unloading a piece of the map made and closed hundreds of handles in one frame, each with a call into
//! the operating system. Here they are numbers in memory, in the place where the handle was.
//!
//! What was made before the mod came keeps its handle and goes on through the game's own functions.
use std::{
    mem::transmute,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
};

use elden_common::{hook, log, module, pattern::Pattern, rtti};
use ersf_core::{
    signal::{Gate, Mutex, ReadWrite, Semaphore, Signal},
    sleep::Until,
};

use crate::settings::FAST_LOCKS;

macro_rules! count {
    ($name:ident) => {
        #[cfg(feature = "rig")]
        crate::stats::$name.add(1);
    };
}

/// What the engine's functions return.
const DONE: u32 = 0;
const NOT_NOW: u32 = 0xFFFF_FFFE;
const TIME_OVER: u32 = 0xFFFF_FFFD;
const FAILED: u32 = 0xFFFF_FFFC;

/// All five classes: the function table, then the handle.
#[repr(C)]
struct Object {
    table: usize,
    /// The lower half of the handle, or the state if the upper half says so.
    state: AtomicU32,
    mark: AtomicU32,
}

/// A handle has nothing in its upper half.
const OURS: u32 = 0x53_494C_4B;
/// The mutex needs both halves: the upper one counts how often its owner took it, on top of this.
const OUR_MUTEX: u32 = 0x5300_0000;

impl Object {
    fn is_ours(&self) -> bool {
        let ours = self.mark.load(Relaxed) == OURS;
        #[cfg(feature = "rig")]
        if !ours {
            crate::stats::old(self as *const Self as usize);
        }
        ours
    }

    /// SAFETY of the casts: each of the types is one AtomicU32.
    fn signal(&self) -> &Signal {
        unsafe { &*(&raw const self.state).cast() }
    }

    fn gate(&self) -> &Gate {
        unsafe { &*(&raw const self.state).cast() }
    }

    fn semaphore(&self) -> &Semaphore {
        unsafe { &*(&raw const self.state).cast() }
    }

    fn lock(&self) -> &ReadWrite {
        unsafe { &*(&raw const self.state).cast() }
    }
}

type This = *mut Object;

/// The game's own functions, for objects from before.
macro_rules! originals {
    ($($name:ident)*) => { $(static $name: AtomicUsize = AtomicUsize::new(0);)* };
}
originals! {
    SIGNAL_NEW SIGNAL_DELETE SIGNAL_SET SIGNAL_SET2 SIGNAL_WAIT SIGNAL_TRY SIGNAL_FREE
    GATE_NEW GATE_DELETE GATE_SET GATE_WAIT GATE_TRY GATE_FREE
    SEMAPHORE_NEW SEMAPHORE_DELETE SEMAPHORE_WAIT SEMAPHORE_TRY SEMAPHORE_GIVE SEMAPHORE_GIVE_MANY SEMAPHORE_FREE
    LOCK_NEW LOCK_DELETE LOCK_FREE LOCK_WRITE LOCK_TRY_WRITE LOCK_TRY_WRITE2 LOCK_END_WRITE LOCK_END_WRITE2 LOCK_READ LOCK_TRY_READ LOCK_END_READ
    MUTEX_NEW MUTEX_DELETE MUTEX_FREE MUTEX_LOCK MUTEX_TRY MUTEX_UNLOCK
}

macro_rules! original {
    ($name:ident ($($arg:expr),*) : $type:ty) => {
        // SAFETY: the game's function, with the arguments it was called with.
        unsafe { transmute::<usize, $type>($name.load(Relaxed))($($arg),*) }
    };
}

type Plain = unsafe extern "system" fn(This) -> u32;
type Timed = unsafe extern "system" fn(This, i32) -> u32;
type Flag = unsafe extern "system" fn(This, u8) -> u32;
type Free = unsafe extern "system" fn(This, u64) -> This;

/// The deleting destructors close the handle and give the memory back. Closing -1 does nothing.
macro_rules! free {
    ($detour:ident, $original:ident, $places:expr) => {
        unsafe extern "system" fn $detour(this: This, flags: u64) -> This {
            // SAFETY: the object is alive until the original is through, and as large as $places handles.
            unsafe {
                if (*this).is_ours() {
                    for i in 0..$places {
                        (&raw mut (*this).state).cast::<u64>().add(i).write(u64::MAX);
                    }
                }
            }
            original!($original(this, flags): Free)
        }
    };
}

/// The others leave an object behind that is never used again.
macro_rules! delete {
    ($detour:ident, $original:ident) => {
        unsafe extern "system" fn $detour(this: This) {
            // SAFETY: the object is alive.
            if unsafe { !(*this).is_ours() } {
                return original!($original(this): unsafe extern "system" fn(This));
            }
            // SAFETY: as above.
            unsafe { (&raw mut (*this).state).cast::<u64>().write(0) };
        }
    };
}

/// Puts a new object's state where the handle was.
unsafe fn made(this: This, table: &AtomicUsize, state: u32) -> This {
    // SAFETY: the memory of the new object, as promised by the caller.
    unsafe {
        (&raw mut (*this).table).write(table.load(Relaxed));
        (&raw mut (*this).state).write(AtomicU32::new(state));
        (&raw mut (*this).mark).write(AtomicU32::new(OURS));
    }
    this
}

static SIGNAL_TABLE: AtomicUsize = AtomicUsize::new(0);
static GATE_TABLE: AtomicUsize = AtomicUsize::new(0);
static SEMAPHORE_TABLE: AtomicUsize = AtomicUsize::new(0);
static LOCK_TABLE: AtomicUsize = AtomicUsize::new(0);
static MUTEX_TABLE: AtomicUsize = AtomicUsize::new(0);

/// SAFETY of all detours: the game calls them with a living object of the class.
unsafe extern "system" fn signal_new(this: This, on: u8) -> This {
    count!(SIGNAL_NEW);
    unsafe { made(this, &SIGNAL_TABLE, transmute::<Signal, u32>(Signal::new(on != 0))) }
}

delete!(signal_delete, SIGNAL_DELETE);
free!(signal_free, SIGNAL_FREE, 1);

fn set(this: &Object, on: u8) -> u32 {
    count!(SIGNAL_SET);
    if on != 0 {
        this.signal().turn_on();
    } else {
        this.signal().turn_off();
    }
    DONE
}

unsafe extern "system" fn signal_set(this: This, on: u8) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { set(object, on) } else { original!(SIGNAL_SET(this, on): Flag) }
}

unsafe extern "system" fn signal_set2(this: This, on: u8) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { set(object, on) } else { original!(SIGNAL_SET2(this, on): Flag) }
}

unsafe extern "system" fn signal_wait(this: This, time: i32) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(SIGNAL_WAIT(this, time): Timed);
    }
    count!(SIGNAL_WAIT);
    if object.signal().is_on() {
        return DONE;
    }
    count!(SIGNAL_SLEPT);
    if object.signal().wait(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

unsafe extern "system" fn signal_try(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(SIGNAL_TRY(this): Plain);
    }
    if object.signal().is_on() { DONE } else { NOT_NOW }
}

unsafe extern "system" fn gate_new(this: This, on: u8) -> This {
    unsafe { made(this, &GATE_TABLE, transmute::<Gate, u32>(Gate::new(on != 0))) }
}

delete!(gate_delete, GATE_DELETE);
free!(gate_free, GATE_FREE, 1);

unsafe extern "system" fn gate_set(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(GATE_SET(this): Plain);
    }
    count!(GATE);
    object.gate().turn_on();
    DONE
}

unsafe extern "system" fn gate_wait(this: This, time: i32) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(GATE_WAIT(this, time): Timed);
    }
    if object.gate().wait(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

unsafe extern "system" fn gate_try(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(GATE_TRY(this): Plain);
    }
    if object.gate().try_pass() { DONE } else { NOT_NOW }
}

/// Behind the handle: how many at first, how many at most.
unsafe extern "system" fn semaphore_new(this: This, count: u32, most: u32, rest: usize) -> This {
    let _ = rest;
    unsafe {
        this.add(1).cast::<[u32; 2]>().write([count, most]);
        made(this, &SEMAPHORE_TABLE, transmute::<Semaphore, u32>(Semaphore::new(count)))
    }
}

delete!(semaphore_delete, SEMAPHORE_DELETE);
free!(semaphore_free, SEMAPHORE_FREE, 1);

unsafe extern "system" fn semaphore_wait(this: This, time: i32) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(SEMAPHORE_WAIT(this, time): Timed);
    }
    count!(SEMAPHORE);
    if object.semaphore().take(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

unsafe extern "system" fn semaphore_try(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(SEMAPHORE_TRY(this): Plain);
    }
    if object.semaphore().try_take() { DONE } else { NOT_NOW }
}

fn give(this: This, count: u32) -> u32 {
    count!(SEMAPHORE);
    // SAFETY: a semaphore of ours, see `semaphore_new`.
    let given = unsafe { (*this).semaphore().give(count, this.add(1).cast::<[u32; 2]>().read()[1]) };
    if given { DONE } else { FAILED }
}

unsafe extern "system" fn semaphore_give(this: This) -> u32 {
    if unsafe { (*this).is_ours() } { give(this, 1) } else { original!(SEMAPHORE_GIVE(this): Plain) }
}

unsafe extern "system" fn semaphore_give_many(this: This, count: i32) -> u32 {
    if unsafe { (*this).is_ours() } { give(this, count as u32) } else { original!(SEMAPHORE_GIVE_MANY(this, count): Timed) }
}

/// An event, two mutexes and the number of readers.
unsafe extern "system" fn lock_new(this: This) -> This {
    unsafe {
        this.add(1).cast::<[u64; 2]>().write([0; 2]);
        this.add(2).cast::<i32>().write(-1);
        made(this, &LOCK_TABLE, transmute::<ReadWrite, u32>(ReadWrite::new()))
    }
}

delete!(lock_delete, LOCK_DELETE);
free!(lock_free, LOCK_FREE, 3);

unsafe extern "system" fn lock_write(this: This, time: i32) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(LOCK_WRITE(this, time): Timed);
    }
    count!(WRITE);
    if object.lock().write(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

fn try_write(this: &Object) -> u32 {
    if this.lock().try_write() { DONE } else { NOT_NOW }
}

unsafe extern "system" fn lock_try_write(this: This) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { try_write(object) } else { original!(LOCK_TRY_WRITE(this): Plain) }
}

unsafe extern "system" fn lock_try_write2(this: This) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { try_write(object) } else { original!(LOCK_TRY_WRITE2(this): Plain) }
}

fn end_write(this: &Object) -> u32 {
    this.lock().end_write();
    DONE
}

unsafe extern "system" fn lock_end_write(this: This) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { end_write(object) } else { original!(LOCK_END_WRITE(this): Plain) }
}

unsafe extern "system" fn lock_end_write2(this: This) -> u32 {
    let object = unsafe { &*this };
    if object.is_ours() { end_write(object) } else { original!(LOCK_END_WRITE2(this): Plain) }
}

unsafe extern "system" fn lock_read(this: This, time: i32) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(LOCK_READ(this, time): Timed);
    }
    count!(READ);
    if object.lock().read(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

unsafe extern "system" fn lock_try_read(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(LOCK_TRY_READ(this): Plain);
    }
    if object.lock().try_read() { DONE } else { NOT_NOW }
}

unsafe extern "system" fn lock_end_read(this: This) -> u32 {
    let object = unsafe { &*this };
    if !object.is_ours() {
        return original!(LOCK_END_READ(this): Plain);
    }
    object.lock().end_read();
    DONE
}

/// The mutex, if it is one of ours.
fn mutex<'a>(this: This) -> Option<&'a Mutex> {
    // SAFETY: a living object; the state and the mark behind it are what `Mutex` consists of.
    unsafe {
        let ours = (*this).mark.load(Relaxed) & 0xFFFF_0000 == OUR_MUTEX;
        #[cfg(feature = "rig")]
        if !ours {
            crate::stats::old(this as usize);
        }
        ours.then(|| &*(&raw const (*this).state).cast())
    }
}

unsafe extern "system" fn mutex_new(this: This) -> This {
    unsafe {
        (&raw mut (*this).table).write(MUTEX_TABLE.load(Relaxed));
        (&raw mut (*this).state).cast::<Mutex>().write(Mutex::new(OUR_MUTEX));
    }
    this
}

unsafe extern "system" fn mutex_delete(this: This) {
    if mutex(this).is_none() {
        return original!(MUTEX_DELETE(this): unsafe extern "system" fn(This));
    }
    unsafe { (&raw mut (*this).state).cast::<u64>().write(0) };
}

unsafe extern "system" fn mutex_free(this: This, flags: u64) -> This {
    if mutex(this).is_some() {
        unsafe { (&raw mut (*this).state).cast::<u64>().write(u64::MAX) };
    }
    original!(MUTEX_FREE(this, flags): Free)
}

unsafe extern "system" fn mutex_lock(this: This, time: i32) -> u32 {
    let Some(mutex) = mutex(this) else { return original!(MUTEX_LOCK(this, time): Timed) };
    count!(MUTEX);
    if mutex.lock(Until::from_micros(time)) { DONE } else { TIME_OVER }
}

unsafe extern "system" fn mutex_try(this: This) -> u32 {
    let Some(mutex) = mutex(this) else { return original!(MUTEX_TRY(this): Plain) };
    if mutex.try_lock() { DONE } else { NOT_NOW }
}

unsafe extern "system" fn mutex_unlock(this: This) -> u32 {
    let Some(mutex) = mutex(this) else { return original!(MUTEX_UNLOCK(this): Plain) };
    if mutex.unlock() { DONE } else { FAILED }
}

/// The address of one of the functions above.
#[derive(Clone, Copy)]
struct Detour(*const ());
// SAFETY: code can be shared.
unsafe impl Sync for Detour {}

/// One function of a class. Its code lies close to that of the others.
struct Function {
    pattern: &'static str,
    /// Where the pattern refers to the class's function table. Only needed if other classes have the same code.
    table: usize,
    /// The same code can be there more than once.
    detours: &'static [(Detour, &'static AtomicUsize)],
}

struct Class {
    name: &'static str,
    table: &'static AtomicUsize,
    /// The deleting destructor, the only entry of the function table.
    free: (Detour, &'static AtomicUsize),
    /// The constructor comes last: from then on there are objects of ours.
    functions: &'static [Function],
}

macro_rules! function {
    ($pattern:expr, $table:expr, $($detour:ident $original:ident),*) => {
        Function { pattern: $pattern, table: $table, detours: &[$((Detour($detour as *const ()), &$original)),*] }
    };
}

/// "Has a handle, or complain", which most functions begin with; then the line in the engine's source.
macro_rules! checked {
    ("plain", $line:expr) => {
        concat!("40 53 48 83 EC 20 48 83 79 08 00 48 8B D9 75 18 4C 8D 05 ?? ?? ?? ?? BA ", $line, " 00 00")
    };
    ("dx in bx", $line:expr) => {
        concat!("48 89 5C 24 08 57 48 83 EC 20 48 83 79 08 00 8B DA 48 8B F9 75 18 4C 8D 05 ?? ?? ?? ?? BA ", $line, " 00 00")
    };
    ("dx in di", $line:expr) => {
        concat!("48 89 5C 24 08 57 48 83 EC 20 48 83 79 08 00 8B FA 48 8B D9 75 18 4C 8D 05 ?? ?? ?? ?? BA ", $line, " 00 00")
    };
}

const DELETE: &str = "40 53 48 83 EC 20 48 8D 05 ?? ?? ?? ?? 48 8B D9 48 89 01 48 8B 49 ?? FF 15";

static CLASSES: [Class; 5] = [
    Class {
        name: "DLKR::DLPlainConditionSignal",
        table: &SIGNAL_TABLE,
        free: (Detour(signal_free as *const ()), &SIGNAL_FREE),
        functions: &[
            function!(DELETE, 9, signal_delete SIGNAL_DELETE),
            function!("48 89 5C 24 08 57 48 83 EC 20 48 83 79 08 00 0F B6 FA 48 8B D9 75 18 4C 8D 05 ?? ?? ?? ?? BA 6D 00 00 00", 0,
                signal_set SIGNAL_SET, signal_set2 SIGNAL_SET2),
            function!(checked!("dx in bx", "8B 00"), 0, signal_wait SIGNAL_WAIT),
            function!(checked!("plain", "AF 00"), 0, signal_try SIGNAL_TRY),
            function!(concat!("48 89 4C 24 08 53 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 8B D9 48 8D 05 ?? ?? ?? ?? 48 89 01",
                " 48 C7 41 08 00 00 00 00 44 0F B6 C2 45 33 C9 41 8D 51 01"), 25, signal_new SIGNAL_NEW),
        ],
    },
    Class {
        name: "DLKR::DLPlainSingleSignal",
        table: &GATE_TABLE,
        free: (Detour(gate_free as *const ()), &GATE_FREE),
        functions: &[
            function!(DELETE, 9, gate_delete GATE_DELETE),
            function!("48 83 EC 28 48 8B 49 08 FF 15 ?? ?? ?? ?? 33 C0 48 83 C4 28 C3", 0, gate_set GATE_SET),
            function!("48 89 5C 24 08 57 48 83 EC 20 8B DA 48 8B F9 85 D2 75 18", 0, gate_wait GATE_WAIT),
            function!("48 83 EC 28 48 8B 49 08 33 D2 FF 15", 0, gate_try GATE_TRY),
            function!(concat!("48 89 4C 24 08 53 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 8B D9 48 8D 05 ?? ?? ?? ?? 48 89 01",
                " 48 C7 41 08 00 00 00 00 44 0F B6 C2 45 33 C9 33 D2"), 25, gate_new GATE_NEW),
        ],
    },
    Class {
        name: "DLKR::DLPlainSemaphore",
        table: &SEMAPHORE_TABLE,
        free: (Detour(semaphore_free as *const ()), &SEMAPHORE_FREE),
        functions: &[
            function!(DELETE, 9, semaphore_delete SEMAPHORE_DELETE),
            function!(checked!("dx in bx", "84 00"), 0, semaphore_wait SEMAPHORE_WAIT),
            function!(checked!("plain", "AA 00"), 0, semaphore_try SEMAPHORE_TRY),
            function!(checked!("plain", "CA 00"), 0, semaphore_give SEMAPHORE_GIVE),
            function!(checked!("dx in di", "E1 00"), 0, semaphore_give_many SEMAPHORE_GIVE_MANY),
            function!("48 89 4C 24 08 57 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 89 5C 24 48 48 89 74 24 50 41 8B F8 8B F2", 0,
                semaphore_new SEMAPHORE_NEW),
        ],
    },
    Class {
        name: "DLKR::DLPlainReadWriteLock",
        table: &LOCK_TABLE,
        free: (Detour(lock_free as *const ()), &LOCK_FREE),
        functions: &[
            function!(DELETE, 9, lock_delete LOCK_DELETE),
            function!(checked!("plain", "E3 00"), 0, lock_try_write LOCK_TRY_WRITE, lock_try_write2 LOCK_TRY_WRITE2),
            function!(checked!("plain", "0B 01"), 0, lock_end_write LOCK_END_WRITE, lock_end_write2 LOCK_END_WRITE2),
            function!(checked!("dx in di", "A2 00"), 0, lock_write LOCK_WRITE),
            function!("48 89 5C 24 10 57 48 83 EC 20 48 83 79 08 00 8B FA", 0, lock_read LOCK_READ),
            function!("48 89 5C 24 08 57 48 83 EC 20 48 83 79 08 00 48 8B D9", 0, lock_try_read LOCK_TRY_READ),
            function!(checked!("plain", "A6 01"), 0, lock_end_read LOCK_END_READ),
            function!(concat!("48 89 4C 24 08 53 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 8B D9 48 8D 05 ?? ?? ?? ?? 48 89 01",
                " 33 C0 48 89 41 08 48 89 41 10 48 89 41 18 C7 41 20 FF FF FF FF"), 25, lock_new LOCK_NEW),
        ],
    },
    Class {
        name: "DLKR::DLPlainMutex",
        table: &MUTEX_TABLE,
        free: (Detour(mutex_free as *const ()), &MUTEX_FREE),
        functions: &[
            function!(DELETE, 9, mutex_delete MUTEX_DELETE),
            function!(checked!("dx in di", "79 00"), 0, mutex_lock MUTEX_LOCK),
            function!(checked!("plain", "9D 00"), 0, mutex_try MUTEX_TRY),
            function!(checked!("plain", "BA 00"), 0, mutex_unlock MUTEX_UNLOCK),
            function!(concat!("48 89 4C 24 08 53 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 8B D9 48 8D 05 ?? ?? ?? ?? 48 89 01",
                " 48 C7 41 08 00 00 00 00 45 33 C0"), 25, mutex_new MUTEX_NEW),
        ],
    },
];

/// How far the functions of a class are from each other at most.
const AROUND: usize = 0x1000;

impl Class {
    /// Finds everything first, so that a class is replaced as a whole or not at all.
    fn replace(&self) -> Result<(), String> {
        let game = module::game();
        let table = rtti::vtable(self.name).ok_or("no such class")?;
        // SAFETY: the function table of a class with at least one function.
        let free = unsafe { (table as *const usize).read() };
        if !game.is_code(free) {
            return Err("no destructor".into());
        }
        // SAFETY: inside of the game's code, which is much larger than this.
        let near = unsafe { std::slice::from_raw_parts((free - AROUND) as *const u8, 2 * AROUND) };
        let mut all = vec![(free, self.free)];
        for f in self.functions {
            let found: Vec<usize> = Pattern::new(f.pattern)
                .find_in(near)
                .into_iter()
                .map(|at| free - AROUND + at)
                .filter(|at| f.table == 0 || elden_common::pattern::relative(at + f.table, 4) == table)
                .collect();
            if found.len() != f.detours.len() {
                return Err(format!("the code {} is there {} times instead of {}", &f.pattern[..23], found.len(), f.detours.len()));
            }
            all.extend(found.into_iter().zip(f.detours.iter().copied()));
        }
        self.table.store(table, Relaxed);
        for (at, (detour, original)) in all {
            // SAFETY: the start of a function that takes what the detour takes.
            unsafe { hook::function_into(at, detour.0 as usize, original) }.map_err(|e| format!("{:x}: {e}", game.rva(at)))?;
        }
        Ok(())
    }
}

pub fn start() {
    if !FAST_LOCKS.on() {
        return;
    }
    let mut done = Vec::new();
    for class in &CLASSES {
        match class.replace() {
            Ok(()) => done.push(class.name.trim_start_matches("DLKR::DLPlain")),
            Err(e) => log!("{} stays as it is: {e}", class.name),
        }
    }
    log!("fast locks: {}", done.join(", "));
}
