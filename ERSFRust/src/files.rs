//! Files that have been read are taken over by the main thread: models, collision, effects, animations, sounds. It takes all that are
//! there at once, so the frame in which a new part of the world arrives takes several milliseconds longer. With this the game leaves the
//! rest to the next frames once it has spent enough time. While it loads, nothing changes.
use std::{
    cell::Cell,
    ffi::c_void,
    mem::transmute,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

use elden_common::{
    game,
    hook::{self, Registers},
    log, module,
    pattern::{Pattern, find_function},
};

use crate::settings::FILES;

/// `void take(FileRepository *files)`: goes through five queues, the most urgent one first, and takes files over as long as the first one
/// of the queue has been read.
const TAKE_CODE: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 48 89 7C 24 20 41 56 48 83 EC 20 FF 81 30 01 00 00 48 8D B1 E0 00 00 00 \
                         45 33 F6 41 8B EE 0F 1F 00 48 8B 1E 83 CA FF 48 8B CB 49 8B FE E8";
/// Where in it the next file has its turn.
const NEXT: usize = 0x30;
/// Its last instructions.
const END_CODE: &str = "48 8B 5C 24 30 48 8B 6C 24 38 48 8B 74 24 40 48 8B 7C 24 48 48 83 C4 20 41 5E C3";
const SIZE: usize = 0x300;

/// After this time no other file is begun in the same frame.
const ENOUGH: Duration = Duration::from_micros(500);

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static END: AtomicUsize = AtomicUsize::new(0);
/// The game can be asked whether it loads.
static READY: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub fn start() {
    let Some(take) = find_function("the taking over of files", TAKE_CODE) else { return };
    let end = Pattern::new(END_CODE).find_all(&module::game()).into_iter().find(|at| (take..take + SIZE).contains(at));
    let Some(end) = end else { return log!("the end of taking over files wasn't found") };
    END.store(end, Relaxed);
    // SAFETY: the function with that code. At the place in it all saved registers are on the stack, where its end looks for them, and
    // nobody jumps between the two instructions there.
    let done = unsafe {
        hook::branch(take + NEXT, on_next).and_then(|()| hook::function_into(take, on_take as *const () as usize, &ORIGINAL))
    };
    match done {
        Ok(()) => log!("files are taken over bit by bit"),
        Err(e) => return log!("files are taken over all at once: {e}"),
    }
    std::thread::spawn(|| {
        if game::wait_for_tasks().is_some() {
            game::loading();
            READY.store(true, Relaxed);
        }
    });
}

unsafe extern "system" fn on_take(files: *mut c_void) {
    #[cfg(feature = "rig")]
    watch::queues(files as usize);
    #[cfg(feature = "rig")]
    watch::follow(files as usize);
    SINCE.set(Some(Instant::now()));
    // SAFETY: the game's function with its own argument.
    unsafe { transmute::<usize, unsafe extern "system" fn(*mut c_void)>(ORIGINAL.load(Relaxed))(files) };
    SINCE.set(None);
    #[cfg(feature = "rig")]
    watch::end();
}

unsafe extern "system" fn on_next(_registers: &mut Registers) -> usize {
    let Some(since) = SINCE.get() else { return 0 };
    #[cfg(feature = "rig")]
    watch::next(_registers.rsi as usize);
    if passed(since) { END.load(Relaxed) } else { 0 }
}

fn passed(since: Instant) -> bool {
    since.elapsed() >= ENOUGH && FILES.on() && READY.load(Relaxed) && !game::loading()
}

/// Whether the game loads. False as well until that can be told.
pub fn loading() -> bool {
    READY.load(Relaxed) && game::loading()
}

/// Whether the time that this frame has for arriving files is over.
pub fn enough() -> bool {
    SINCE.get().is_some_and(passed)
}

/// Only in builds for the test rig: which files take long.
#[cfg(feature = "rig")]
mod watch {
    use std::{
        cell::{Cell, RefCell},
        time::Instant,
    };

    use elden_common::{log, memory, rtti};

    thread_local! {
        static SEEN: RefCell<Vec<(Instant, usize)>> = const { RefCell::new(Vec::new()) };
    }

    /// The file whose turn it is, if there is one.
    pub fn next(place: usize) {
        let head = || {
            let queue = memory::read::<usize>(place)?;
            let [first, last] = memory::read::<[i32; 2]>(queue + 0x30)?;
            (first != last).then_some(())?;
            memory::read::<usize>(memory::read::<usize>(queue + 0x40)? + first as usize * 8)
        };
        let table = head().and_then(memory::read::<usize>).unwrap_or(0);
        SEEN.with(|s| s.borrow_mut().push((Instant::now(), table)));
    }

    #[derive(Clone, Copy, Default)]
    struct Sum {
        count: u32,
        reads: f32,
        done: f32,
        longest: f32,
        frames: u32,
    }

    /// How long files are read and how long they wait for being taken over after that, while the game loads. By class.
    pub fn follow(files: usize) {
        use std::collections::{BTreeMap, HashMap};
        struct Seen {
            table: usize,
            began: Instant,
            done: Option<Instant>,
            frames: u32,
        }
        thread_local! {
            static SEEN: RefCell<(HashMap<usize, Seen>, BTreeMap<usize, Sum>, bool)> = RefCell::default();
        }
        if !super::READY.load(super::Relaxed) || std::env::var_os("ELDEN_FOLLOW").is_none() {
            return;
        }
        let loading = elden_common::game::loading();
        SEEN.with_borrow_mut(|(seen, sums, was)| {
            if !loading {
                if std::mem::take(was) {
                    for (table, s) in sums.iter() {
                        let name = rtti::class_names().find(|(_, tables)| tables.contains(table)).map_or("?", |(n, _)| n.as_str());
                        let n = s.count as f32;
                        log!(
                            "read: {} {} {:.1} ms in {:.1} frames, longest {:.1}, then waits {:.1} ms", s.count,
                            name.trim_start_matches(".?AV").trim_end_matches("@CS@@"), s.reads / n, s.frames as f32 / n, s.longest, s.done / n
                        );
                    }
                }
                seen.clear();
                sums.clear();
                return;
            }
            *was = true;
            let now = Instant::now();
            let mut there = std::collections::HashSet::new();
            for i in 0..5 {
                let mut look = || {
                    let queue = memory::read::<usize>(files + 0xE0 + i * 8)?;
                    let [first, last, size] = memory::read::<[i32; 3]>(queue + 0x30)?;
                    let items = memory::read::<usize>(queue + 0x40)?;
                    for n in 0..((last - first + size) % size).min(130) {
                        let item = memory::read::<usize>(items + ((first + n) % size) as usize * 8)?;
                        let state = memory::read::<u8>(item + 0x88)?;
                        if state == 0 {
                            continue;
                        }
                        there.insert(item);
                        let table = memory::read::<usize>(item)?;
                        let s = seen.entry(item).or_insert(Seen { table, began: now, done: None, frames: 0 });
                        s.frames += u32::from(state == 1);
                        if state > 1 && s.done.is_none() {
                            s.done = Some(now);
                        }
                    }
                    Some(())
                };
                look();
            }
            seen.retain(|item, s| {
                if there.contains(item) {
                    return true;
                }
                let sum = sums.entry(s.table).or_default();
                let done = s.done.unwrap_or(now);
                let reads = (done - s.began).as_secs_f32() * 1e3;
                sum.count += 1;
                sum.reads += reads;
                sum.longest = sum.longest.max(reads);
                sum.done += (now - done).as_secs_f32() * 1e3;
                sum.frames += s.frames;
                false
            });
        });
    }

    /// What waits, is being read and has been read in each queue, every 50 ms while the game loads.
    pub fn queues(files: usize) {
        thread_local! {
            static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
            static FRAMES: Cell<u32> = const { Cell::new(0) };
            static WAS: Cell<bool> = const { Cell::new(false) };
        }
        let ready = super::READY.load(super::Relaxed);
        let loading = ready && elden_common::game::loading();
        if ready && WAS.replace(loading) != loading {
            let numbers = memory::read::<[i32; 21]>(files + 0x140).unwrap_or_default();
            log!("loading {loading}, limits {numbers:?}");
        }
        FRAMES.set(FRAMES.get() + 1);
        if !loading || LAST.get().is_some_and(|t| t.elapsed().as_millis() < 50) {
            return;
        }
        LAST.set(Some(Instant::now()));
        let mut text = String::new();
        for i in 0..5 {
            let look = || {
                let queue = memory::read::<usize>(files + 0xE0 + i * 8)?;
                let [first, last, size] = memory::read::<[i32; 3]>(queue + 0x30)?;
                let items = memory::read::<usize>(queue + 0x40)?;
                let count = (last - first + size) % size;
                let mut states = [0; 5];
                for n in 0..count {
                    let item = memory::read::<usize>(items + ((first + n) % size) as usize * 8)?;
                    states[usize::from(memory::read::<u8>(item + 0x88)?).min(4)] += 1;
                }
                Some(states)
            };
            if let Some([waits, reads, done, ..]) = look().filter(|s| s.iter().sum::<i32>() > 0) {
                text += &format!(" | {i}: {waits} {reads} {done}");
            }
        }
        log!("queues after {} frames{text}", FRAMES.replace(0));
    }

    pub fn end() {
        let seen = SEEN.take();
        let Some((begin, _)) = seen.first().copied() else { return };
        if begin.elapsed().as_micros() < 1500 {
            return;
        }
        let ends = seen.iter().skip(1).map(|(t, _)| *t).chain([Instant::now()]);
        let parts: Vec<_> = seen.iter().zip(ends).map(|((t, table), end)| (end - *t, *table)).filter(|(t, _)| t.as_micros() > 150).collect();
        let names: Vec<_> = parts
            .iter()
            .map(|(t, table)| {
                let name = rtti::class_names().find(|(_, tables)| tables.contains(table)).map_or("?", |(n, _)| n.as_str());
                format!("{} {:.1}", name.trim_start_matches(".?AV").trim_end_matches("@CS@@"), t.as_secs_f32() * 1e3)
            })
            .collect();
        log!("files: {:.1} ms for {}: {}", begin.elapsed().as_secs_f32() * 1e3, seen.len(), names.join(", "));
    }
}
