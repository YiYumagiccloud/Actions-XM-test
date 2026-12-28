//! A file takes several frames until it can be used: once per frame the game looks how far each one is, and starts the next step. While
//! it loads a place, that is all it does, and it even waits between frames to keep its limit. So 2,900 files take as long as the frames
//! do, not as long as reading them. With this the game doesn't wait while it loads, and looks at the files more often.
use std::{
    cell::Cell,
    ffi::c_void,
    mem::transmute,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

use elden_common::{hook, log, pattern::find_function};

use crate::{files, limit, settings::LOADING, uploads};

/// `void wait(Flipper *flipper)`, which waits for the time of the next frame.
const WAIT_CODE: &str = "48 8B C4 55 53 56 57 41 54 41 55 41 56 41 57 48 8D 68 A1 48 81 EC C8 00 00 00 48 C7 44 24 20 FE FF FF FF 0F 29 70 A8 0F 29 78 98 \
                         44 0F 29 40 88 44 0F 29 88 78 FF FF FF";
/// In the flipper: don't wait this time.
const AT_ONCE: usize = 0x276;
/// It takes a frame without a wait for one that came too late: nothing is drawn, and the display isn't waited for.
const TOO_LATE: usize = 0x274;
/// How many refreshes of the display a picture stays at least.
const INTERVAL: usize = 0x18;

/// `update(FileRepository *files, Time *time)`, once per frame.
const UPDATE_CODE: &str = "48 89 54 24 10 53 55 56 57 41 54 41 55 41 56 41 57 48 83 EC 48 48 C7 44 24 28 FE FF FF FF 4C 8B F1 E8 ?? ?? ?? ?? \
                           B8 58 01 00 00 41 BD 44 01 00 00 41 80 BE 40 01 00 00 00";
/// What the game tells the files for one frame, which `update` forgets at its end.
const FOR_THIS_FRAME: usize = 0x138;
const FLAGS: [usize; 2] = [0x140, 0x1F0];
const QUEUES: usize = 0xE0;

/// So long in each frame, with this time in between.
const LOOKS: Duration = Duration::from_millis(6);
const PAUSE: Duration = Duration::from_micros(200);

/// Frames that are shorter use up the engine's memory for uploads, which it only gets back when the card is done with them.
const SHORTEST: Duration = Duration::from_millis(3);
/// Between two pictures of the loading screen. The frames between them aren't drawn. Without any picture the engine would never get
/// back the memory for what the frames have sent to the card.
const PICTURE: Duration = Duration::from_millis(12);
/// The main menu counts as loading too. But there no files arrive for a long time.
const STILL: Duration = Duration::from_secs(1);

thread_local! {
    /// When a file was on its way last.
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When the last frame began.
    static FRAME: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When the last picture was drawn.
    static DRAWN: Cell<Option<Instant>> = const { Cell::new(None) };
    static USUAL: Cell<u32> = const { Cell::new(1) };
}

static WAIT: AtomicUsize = AtomicUsize::new(0);
static UPDATE: AtomicUsize = AtomicUsize::new(0);

pub fn start() {
    let hooks = [("the wait between frames", WAIT_CODE, wait as *const () as usize, &WAIT), ("the look at files", UPDATE_CODE, update as *const () as usize, &UPDATE)];
    for (what, code, detour, original) in hooks {
        let Some(target) = find_function(what, code) else { continue };
        // SAFETY: the function with that code, and one that takes and returns the same.
        match unsafe { hook::function_into(target, detour, original) } {
            Ok(()) => log!("{what}: changed for loading"),
            Err(e) => log!("{what} stays the same while loading: {e}"),
        }
    }
}

unsafe extern "system" fn wait(flipper: *mut u8, b: usize, c: usize, d: usize) {
    uploads::main_thread();
    // SAFETY: the living flipper, and the game's function with its own arguments.
    unsafe {
        let original = transmute::<usize, unsafe extern "system" fn(*mut u8, usize, usize, usize)>(WAIT.load(Relaxed));
        let interval = flipper.add(INTERVAL).cast::<u32>();
        if LOADING.on() && files::loading() && LAST.get().is_some_and(|last| last.elapsed() < STILL) {
            if let Some(rest) = FRAME.get().and_then(|frame| SHORTEST.checked_sub(frame.elapsed())) {
                std::thread::sleep(rest);
            }
            *flipper.add(AT_ONCE) = 1;
            original(flipper, b, c, d);
            if DRAWN.get().is_none_or(|drawn| drawn.elapsed() >= PICTURE) {
                *flipper.add(TOO_LATE) = 0;
                *interval = USUAL.get();
                DRAWN.set(Some(Instant::now()));
            }
            limit::forget();
        } else if let Some(time) = limit::time(flipper) {
            limit::wait(time);
            *flipper.add(AT_ONCE) = 1;
            original(flipper, b, c, d);
            *flipper.add(TOO_LATE) = 0;
            *interval = USUAL.get();
            limit::tell(flipper, time);
        } else {
            limit::forget();
            original(flipper, b, c, d);
            if *interval != 0 {
                USUAL.set(*interval);
            }
        }
        FRAME.set(Some(Instant::now()));
    }
}

unsafe extern "system" fn update(repository: *mut u8, time: *mut c_void) -> usize {
    // SAFETY: the living repository, and the game's function with its own arguments, at the place where it is called anyway.
    unsafe {
        let original = transmute::<usize, unsafe extern "system" fn(*mut u8, *mut c_void) -> usize>(UPDATE.load(Relaxed));
        let (told, flags) = (repository.add(FOR_THIS_FRAME).cast::<u64>(), FLAGS.map(|at| repository.add(at)));
        let (word, switches) = (*told, flags.map(|at| *at));
        if waiting(repository) {
            LAST.set(Some(Instant::now()));
        }
        let mut result = original(repository, time);
        if LOADING.on() && files::loading() {
            let begin = Instant::now();
            while waiting(repository) && begin.elapsed() < LOOKS {
                std::thread::sleep(PAUSE);
                *told = word;
                for (at, switch) in flags.iter().zip(switches) {
                    **at = switch;
                }
                result = original(repository, time);
            }
        }
        result
    }
}

/// Whether any file is on its way.
///
/// # Safety
/// The living repository.
unsafe fn waiting(repository: *const u8) -> bool {
    // SAFETY: each of its five queues starts with a class and a lock, then come the places of the first and the last file.
    (0..5).any(|i| unsafe {
        let queue = *repository.add(QUEUES).cast::<*const u8>().add(i);
        let [first, last] = queue.add(0x30).cast::<[i32; 2]>().read_volatile();
        first != last
    })
}
