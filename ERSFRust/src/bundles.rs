//! The effects of a part of the world come in one file with up to several hundred of them, and the game takes all of them over in one
//! frame, which costs up to 5 ms. The engine asks each file whether it needs another frame, but in this game none ever says so. With
//! this, the files with effects do: they stop when the time for arriving files is over, and go on from there in the next frame.
use std::{
    cell::RefCell,
    mem::transmute,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use elden_common::{
    hook::{self, Registers},
    log, module,
    pattern::{Pattern, relative},
    rtti,
};

use crate::files;

/// Places in the function table of a file.
const DELETE: usize = 1;
const TAKE: usize = 10;
const NEEDS_MORE: usize = 13;
const SIZE: usize = 0x1000;

/// `take` goes through the contents twice: first the pictures, models and animations, then the effects that use them.
const FIRST_CODE: &str = "44 8B E7 85 C0 0F 8E ?? ?? ?? ?? 45 33 C0 33 D2 48 8D 4C 24 40 E8";
const SECOND_CODE: &str = "8B F7 85 DB 0F 8E ?? ?? ?? ?? 0F 1F 84 00 00 00 00 00 45 33 C0 33 D2 48 8D 4C 24 40 E8";
/// Then it closes the file and connects all effects with what they need.
const THIRD_CODE: &str = "4C 8B 6C 24 60 48 8D 4C 24 70 E8 ?? ?? ?? ?? 49 8B 85 E0 00 00 00 49 2B 85 D8 00 00 00 48 C1 F8 03 48 85 C0 0F 84";
/// The file itself, among the variables of `take`.
const FILE: usize = 0x60;

/// Where to go on in a file.
struct Stop {
    file: usize,
    second: bool,
    index: u32,
}

thread_local! {
    static STOPS: RefCell<Vec<Stop>> = const { RefCell::new(Vec::new()) };
}

static AFTER_FIRST: AtomicUsize = AtomicUsize::new(0);
static AFTER_SECOND: AtomicUsize = AtomicUsize::new(0);
static AFTER_THIRD: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_DELETE: AtomicUsize = AtomicUsize::new(0);

pub fn start() {
    let Some(table) = rtti::vtable("CS::FfxbndFileCap") else { return };
    // SAFETY: the function table of that class, which is longer than that.
    let [take, delete] = [TAKE, DELETE].map(|i| unsafe { *(table as *const usize).add(i) });
    let game = module::game();
    let find = |code: &str| match Pattern::new(code).find_all(&game).into_iter().filter(|at| (take..take + SIZE).contains(at)).collect::<Vec<_>>()[..] {
        [at] => Some(at),
        _ => None,
    };
    let (Some(first), Some(second), Some(third)) = (find(FIRST_CODE), find(SECOND_CODE), find(THIRD_CODE)) else {
        return log!("files with effects look different, they are taken over in one go");
    };
    if relative(first + 7, 4) != second {
        return log!("files with effects are read differently, they are taken over in one go");
    }
    AFTER_FIRST.store(second, Relaxed);
    AFTER_SECOND.store(third, Relaxed);
    AFTER_THIRD.store(relative(third + 38, 4), Relaxed);
    ORIGINAL_DELETE.store(delete, Relaxed);
    // SAFETY: the beginnings of both loops and what comes after them, in the function with that code. The ends of the loops are where
    // the game itself goes on after the last file. The new functions take and return what the old ones do.
    let done = unsafe {
        hook::branch(first + 11, on_first)
            .and_then(|()| hook::branch(second + 18, on_second))
            .and_then(|()| hook::branch(third + 15, on_third))
            .and_then(|()| hook::table_entry(table, DELETE, on_delete as *const () as usize).ok_or("no access".into()))
            .and_then(|_| hook::table_entry(table, NEEDS_MORE, needs_more as *const () as usize).ok_or("no access".into()))
    };
    match done {
        Ok(_) => log!("files with effects are taken over bit by bit"),
        Err(e) => log!("files with effects are taken over in one go: {e}"),
    }
}

fn is_stopped(file: usize) -> bool {
    STOPS.with_borrow(|s| s.iter().any(|s| s.file == file))
}

/// Where the file has stopped in one of the two loops, only once.
fn resume(file: usize, second: bool) -> Option<u32> {
    STOPS.with_borrow_mut(|s| s.iter().position(|s| s.file == file && s.second == second).map(|i| s.swap_remove(i).index))
}

/// # Safety
/// At one of the places within `take`.
unsafe fn file(registers: &Registers) -> usize {
    // SAFETY: the function keeps it there from its beginning on.
    unsafe { *((registers.stack() + FILE) as *const usize) }
}

unsafe extern "system" fn on_first(registers: &mut Registers) -> usize {
    // SAFETY: we are there.
    let file = unsafe { file(registers) };
    let index = registers.r12 as u32;
    if index == 0 {
        if let Some(index) = resume(file, false) {
            registers.r12 = index.into();
        } else if is_stopped(file) {
            return AFTER_FIRST.load(Relaxed);
        }
    } else if files::enough() {
        STOPS.with_borrow_mut(|s| s.push(Stop { file, second: false, index }));
        return AFTER_FIRST.load(Relaxed);
    }
    0
}

unsafe extern "system" fn on_second(registers: &mut Registers) -> usize {
    // SAFETY: we are there.
    let file = unsafe { file(registers) };
    let index = registers.rsi as u32;
    if index == 0 {
        if let Some(index) = resume(file, true) {
            registers.rsi = index.into();
            return 0;
        }
        // The first loop has just stopped.
        if is_stopped(file) {
            return AFTER_SECOND.load(Relaxed);
        }
    }
    if files::enough() {
        STOPS.with_borrow_mut(|s| s.push(Stop { file, second: true, index }));
        return AFTER_SECOND.load(Relaxed);
    }
    0
}

unsafe extern "system" fn on_third(registers: &mut Registers) -> usize {
    if is_stopped(registers.r13 as usize) { AFTER_THIRD.load(Relaxed) } else { 0 }
}

unsafe extern "system" fn needs_more(file: usize) -> bool {
    is_stopped(file)
}

unsafe extern "system" fn on_delete(file: usize, flags: u32) -> usize {
    STOPS.with_borrow_mut(|s| s.retain(|s| s.file != file));
    // SAFETY: the game's function with its own arguments.
    unsafe { transmute::<usize, unsafe extern "system" fn(usize, u32) -> usize>(ORIGINAL_DELETE.load(Relaxed))(file, flags) }
}
