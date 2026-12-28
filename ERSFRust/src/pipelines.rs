//! To follow rays, the card needs one object with the shaders of all materials that a ray can hit. When something with a new material
//! arrives, the game makes a part for it and then the whole object anew, in the middle of a frame: 20 to 100 ms. Here a thread of its
//! own does that. The game looks up each material in the object that is there and leaves out what isn't in it yet, so a new one can
//! come a few frames later.
use std::{
    mem::{take, transmute},
    sync::{
        Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::{Sender, channel},
    },
    time::Duration,
};

use elden_common::{
    hook, log, module,
    pattern::{Pattern, find, relative},
};

use crate::settings::RAY_MATERIALS;

/// `void update(Builder *)`, once per frame, and what it calls.
const UPDATE_CODE: &str = "48 8B C4 57 41 54 41 55 41 56 41 57 48 83 EC 50 48 C7 40 A8 FE FF FF FF 48 89 58 10 48 89 68 18 48 89 70 20 48 8B F1 \
                           4C 8D 61 08 4C 89 60 C0 83 CA FF 49 8B CC E8 ?? ?? ?? ?? C6 44 24 40 01 48 8B 86 D0 00 00 00 48 2B 86 C8 00 00 00";
const LOCK_CALL: usize = 0x36;
const PART_CODE: &str = "48 8B 2B 48 8B 56 40 48 8B CD E8 ?? ?? ?? ?? 84 C0 74 ?? 48 8B 55 10 48 8B 4E 48 E8";
const PART_CALL: usize = 11;
const ADD_CALL: usize = 28;
const DESCRIBE_CODE: &str = "48 8B 4E 48 E8 ?? ?? ?? ?? 33 C0 48 89 44 24 28 48 89 44 24 30 C7 44 24 28 01 00 00 00 48 8B 4E 48 48 8B 41 28 48 89 44 24 30 \
                             8B 41 30 89 44 24 2C";
const DESCRIBE_CALL: usize = 5;
const FORGET_CODE: &str = "48 8B 8E 80 00 00 00 48 85 C9 74 ?? E8";
const FORGET_CALL: usize = 13;
const MAKE_CODE: &str = "48 8D 8E 80 00 00 00 E8";
const MAKE_CALL: usize = 8;
const UNLOCK_CODE: &str = "49 8B CC E8 ?? ?? ?? ?? 90 4C 8D 5C 24 50";
const UNLOCK_CALL: usize = 4;
/// `void end(Builder *)`
const END_CODE: &str = "40 57 48 83 EC 30 48 C7 44 24 20 FE FF FF FF 48 89 5C 24 48 48 89 74 24 50 48 8B F9 E8 ?? ?? ?? ?? 90 48 8B 97 C8 00 00 00";

/// Places in the builder: a lock, what all parts have in common, the description of the whole object, that object, and the
/// materials that wait (the first, and the end).
const LOCK: usize = 0x08;
const COMMON: usize = 0x40;
const WHOLE: usize = 0x48;
const OBJECT: usize = 0x80;
const WAITING: usize = 0xC8;
/// Places in a description: what it consists of, and of how many.
const PIECES: usize = 0x28;
const COUNT: usize = 0x30;

#[repr(C)]
#[derive(Clone, Copy)]
struct Material {
    memory: usize,
    shaders: usize,
    part: usize,
    state: u32,
}
/// Its part has been made.
const READY: u32 = 2;

#[repr(C)]
struct Description {
    kind: u32,
    count: u32,
    pieces: usize,
}
/// All parts together, ready for the card.
const COMPLETE: u32 = 1;

struct Engine {
    lock: unsafe extern "system" fn(*mut u8, u32) -> usize,
    unlock: unsafe extern "system" fn(*mut u8) -> usize,
    make_part: unsafe extern "system" fn(*mut Material, usize) -> bool,
    add: unsafe extern "system" fn(usize, usize),
    describe: unsafe extern "system" fn(usize),
    make: unsafe extern "system" fn(*mut usize, *const Description, usize, usize) -> u8,
    /// Deletes an object when the card is done with it.
    forget: unsafe extern "system" fn(usize) -> usize,
}
static ENGINE: OnceLock<Engine> = OnceLock::new();
static UPDATE: AtomicUsize = AtomicUsize::new(0);
static END: AtomicUsize = AtomicUsize::new(0);

/// Where each material is in the engine's memory, and a copy of it to work with. The engine sees what became of it in the end.
type Materials = Vec<(usize, Material)>;

enum Work {
    Parts { common: usize, materials: Materials },
    Whole { count: u32, pieces: usize, materials: Materials },
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Busy,
    Parts(Materials),
    Whole(usize, Materials),
}
static STAGE: Mutex<Stage> = Mutex::new(Stage::Idle);

fn stage() -> MutexGuard<'static, Stage> {
    STAGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hands over work to the thread. Returns what the stage is then.
fn begin(work: Work) -> Stage {
    static THREAD: OnceLock<Mutex<Sender<Work>>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (send, receive) = channel();
        std::thread::spawn(move || {
            while let Ok(work) = receive.recv() {
                // SAFETY: the builder waits with its end until this is done, and changes nothing of it until then.
                let done = unsafe { carry_out(work) };
                *stage() = done;
            }
        });
        Mutex::new(send)
    });
    let _ = thread.lock().unwrap_or_else(PoisonError::into_inner).send(work);
    Stage::Busy
}

unsafe fn carry_out(work: Work) -> Stage {
    let Some(engine) = ENGINE.get() else { return Stage::Idle };
    // SAFETY: the engine's functions with what it gives them itself. They work with memory that all threads may ask for.
    unsafe {
        match work {
            Work::Parts { common, mut materials } => {
                for (_, material) in &mut materials {
                    (engine.make_part)(material, common);
                }
                Stage::Parts(materials)
            }
            Work::Whole { count, pieces, materials } => {
                let mut object = 0;
                let failed = (engine.make)(&mut object, &Description { kind: COMPLETE, count, pieces }, 0, 0);
                if failed != 0 {
                    log!("shaders for rays: the engine says {failed}");
                }
                Stage::Whole(object, materials)
            }
        }
    }
}

unsafe extern "system" fn update(builder: *mut u8) {
    let Some(engine) = ENGINE.get() else { return };
    let mut stage = stage();
    // SAFETY: the living builder, on the thread that updates it.
    unsafe {
        let object = builder.add(OBJECT).cast::<usize>();
        if matches!(*stage, Stage::Idle) && (!RAY_MATERIALS.on() || *object == 0) {
            drop(stage);
            return transmute::<usize, unsafe extern "system" fn(*mut u8)>(UPDATE.load(Relaxed))(builder);
        }
        let whole = *builder.add(WHOLE).cast::<usize>();
        *stage = match take(&mut *stage) {
            Stage::Idle => {
                let materials = arrived(engine, builder);
                if materials.is_empty() { Stage::Idle } else { begin(Work::Parts { common: *builder.add(COMMON).cast(), materials }) }
            }
            Stage::Busy => Stage::Busy,
            Stage::Parts(materials) => {
                let mut any = false;
                for (_, material) in materials.iter().filter(|(_, m)| m.state == READY) {
                    (engine.add)(whole, material.part);
                    any = true;
                }
                if any {
                    (engine.describe)(whole);
                    begin(Work::Whole { count: *((whole + COUNT) as *const u32), pieces: *((whole + PIECES) as *const usize), materials })
                } else {
                    tell(&materials);
                    Stage::Idle
                }
            }
            Stage::Whole(new, materials) => {
                if new != 0 {
                    (engine.forget)(*object);
                    *object = new;
                }
                tell(&materials);
                Stage::Idle
            }
        };
    }
}

/// Takes the materials that wait.
unsafe fn arrived(engine: &Engine, builder: *mut u8) -> Materials {
    // SAFETY: the list is changed only with the engine's lock.
    unsafe {
        let [first, end] = [0, 1].map(|i| builder.add(WAITING).cast::<*const *mut Material>().add(i));
        if *first == *end {
            return Vec::new();
        }
        (engine.lock)(builder.add(LOCK), u32::MAX);
        let materials = (0..(*end).offset_from(*first)).map(|i| *(*first).offset(i)).map(|m| (m as usize, *m)).collect();
        end.cast_mut().write(*first);
        (engine.unlock)(builder.add(LOCK));
        materials
    }
}

/// Tells the engine what became of the materials.
unsafe fn tell(materials: &Materials) {
    for (at, material) in materials {
        // SAFETY: the engine keeps them for as long as the builder.
        unsafe {
            let known = *at as *mut Material;
            (*known).part = material.part;
            (*known).state = material.state;
        }
    }
}

unsafe extern "system" fn end(builder: *mut u8) {
    while matches!(*stage(), Stage::Busy) {
        std::thread::sleep(Duration::from_millis(1));
    }
    *stage() = Stage::Idle;
    // SAFETY: the game's function with its own argument.
    unsafe { transmute::<usize, unsafe extern "system" fn(*mut u8)>(END.load(Relaxed))(builder) };
}

fn replace() -> Result<(), String> {
    let update_at = find("shaders for rays", UPDATE_CODE).ok_or("the function isn't found")?;
    let end_at = find("the end of shaders for rays", END_CODE).ok_or("its end isn't found")?;
    // SAFETY: inside of the game's code.
    let code = unsafe { std::slice::from_raw_parts(update_at as *const u8, 0x180) };
    let call = |pattern: &str, at: usize| match Pattern::new(pattern).find_in(code)[..] {
        [one] => Some(relative(update_at + one + at, 4)).filter(|to| module::game().is_code(*to)).ok_or("it calls something else"),
        _ => Err("it looks different"),
    };
    // SAFETY: the functions that are called there, with the arguments that they get there.
    unsafe {
        let engine = Engine {
            lock: transmute::<usize, unsafe extern "system" fn(*mut u8, u32) -> usize>(relative(update_at + LOCK_CALL, 4)),
            unlock: transmute::<usize, unsafe extern "system" fn(*mut u8) -> usize>(call(UNLOCK_CODE, UNLOCK_CALL)?),
            make_part: transmute::<usize, unsafe extern "system" fn(*mut Material, usize) -> bool>(call(PART_CODE, PART_CALL)?),
            add: transmute::<usize, unsafe extern "system" fn(usize, usize)>(call(PART_CODE, ADD_CALL)?),
            describe: transmute::<usize, unsafe extern "system" fn(usize)>(call(DESCRIBE_CODE, DESCRIBE_CALL)?),
            make: transmute::<usize, unsafe extern "system" fn(*mut usize, *const Description, usize, usize) -> u8>(call(MAKE_CODE, MAKE_CALL)?),
            forget: transmute::<usize, unsafe extern "system" fn(usize) -> usize>(call(FORGET_CODE, FORGET_CALL)?),
        };
        let _ = ENGINE.set(engine);
        hook::function_into(end_at, end as *const () as usize, &END)?;
        hook::function_into(update_at, update as *const () as usize, &UPDATE)
    }
}

pub fn start() {
    match replace() {
        Ok(()) => log!("shaders for rays are made in the background"),
        Err(e) => log!("shaders for rays are made as before: {e}"),
    }
}
