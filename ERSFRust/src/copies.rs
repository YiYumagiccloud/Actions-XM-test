//! The far shadows of things that never move are kept in maps of their own. In every frame the engine copies them into the
//! shadow maps of that frame, 33 million pixels with fine shadows, though the camera sees less than half of them: a square
//! map belongs to a slice of the view, and that has the shape of a wedge. Here the copy is drawn in strips that hold the wedge.
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

use crate::{log, settings::SHADOW_COPIES};
use elden_common::{
    hook::{self, Registers},
    module,
    pattern::{self, Pattern},
};
use ersf_core::slice::{self, Camera, Matrix, Rect};
use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    core::{s, w},
};

/// The end of the loop over the maps: loads the arguments, draws, and goes on with the next one.
const DRAW: &str = "48 8B 54 24 ?? 45 33 C0 48 8B 4C 24 ?? 48 81 C2 70 05 00 00 E8 ?? ?? ?? ?? 41 FF C7 44 3B BE B0 00 00 00 0F 82";
/// In it: `add rdx, 570h`, and the call behind that.
const ADD: usize = 13;
const CALL: usize = 20;
/// Limits drawing to a rectangle: keeps it in the engine's own notes, then tells the driver.
const LIMIT: &str = "0F 11 87 90 01 00 00 48 8B 4F 08 E8";
const LIMIT_CALL: usize = 11;

/// In what the function works on: the maps of this frame, their places in the picture that holds all of them, how many.
const MAPS: usize = 0x10;
const PLACES: usize = 0x20;
const COUNT: usize = 0xB0;
/// In the maps of this frame: the distances of the slices, and the matrices from the world into the picture.
const DISTANCES: usize = 0x2320;
const MATRICES: usize = 0x23D0;
/// In the context: how the camera of the scene looks at the world, and its lens.
const VIEW: usize = 0x130;
const LENS: usize = 0x1B0;

static DRAWS: AtomicUsize = AtomicUsize::new(0);
static LIMITS: AtomicUsize = AtomicUsize::new(0);

/// Whether somebody looks at the shadow maps outside of what the camera sees. The rays of ERQL do.
fn whole_wanted() -> bool {
    type Ask = unsafe extern "C" fn() -> i32;
    static ASK: OnceLock<Option<Ask>> = OnceLock::new();
    // SAFETY: the function has no arguments and returns a number. The mods are never unloaded.
    unsafe {
        let ask = ASK.get_or_init(|| {
            let module = GetModuleHandleW(w!("ERQL.dll")).ok()?;
            GetProcAddress(module, s!("ERQL_NeedsWholeShadows")).map(|f| std::mem::transmute(f))
        });
        ask.is_some_and(|ask| ask() != 0)
    }
}

/// The strips for map `i`, or nothing if anything looks strange.
///
/// # Safety
/// The two are what the engine's function works with.
unsafe fn parts(context: usize, task: usize, i: usize) -> Option<([Rect; slice::STRIPS], usize)> {
    // SAFETY: offsets inside of the engine's structures, as the code that was compared says.
    unsafe {
        let count = *((task + COUNT) as *const u32) as usize;
        if !(1..=4).contains(&count) || i >= count {
            return None;
        }
        let places = *((task + PLACES) as *const [Rect; 4]);
        let size = places[..count].iter().fold([0; 2], |s, r| [s[0].max(r[2]), s[1].max(r[3])]).map(|v| v as f32);
        let maps = *((task + MAPS) as *const usize);
        let [first, last, more, a, b, c, soft_a, soft_b, soft_c] = *((maps + DISTANCES) as *const [f32; 9]);
        let (near, far) = [(first, a + soft_a), (a, b + soft_b), (b, c + soft_c), (c, last + more)][i];
        let lens = *((context + LENS) as *const Matrix);
        let camera = Camera { view: *((context + VIEW) as *const Matrix), half: [1.0 / lens[0][0], 1.0 / lens[1][1]] };
        if !camera.is_sane() || !(near >= 0.0 && far > near && far < 1e5) {
            return None;
        }
        let matrix = *((maps + MATRICES + i * 64) as *const Matrix);
        // A little more than the slice, for blurred borders and for smoke that is lit from outside of the picture.
        let points = slice::place(&camera.corners(near * 0.9, far * 1.05 + 1.0), &matrix, size);
        // The map was made to hold the slice. If it doesn't, something here is wrong.
        if slice::outside(&points, places[i]) > 0.1 {
            return None;
        }
        let (list, n) = slice::strips(&points, places[i], (places[i][2] - places[i][0]) as f32 * 0.02);
        (n != 0).then_some((list, n))
    }
}

unsafe extern "system" fn drawing(r: &mut Registers) {
    if !SHADOW_COPIES.on() || whole_wanted() {
        return;
    }
    let (this, context, device, task, i) = (r.rcx, r.rdx as usize, r.rdi as usize, r.rsi as usize, r.r15 as u32 as usize);
    // SAFETY: the engine's own values and functions. What it does right after this is the last of the draws.
    unsafe {
        let Some((list, n)) = parts(context, task, i) else {
            #[cfg(feature = "rig")]
            crate::stats::COPIES_WHOLE.add(1);
            return;
        };
        let limit = |part: &Rect| {
            *((device + 0x190) as *mut Rect) = *part;
            let tell: unsafe extern "system" fn(usize, u32, *const Rect) = std::mem::transmute(LIMITS.load(Relaxed));
            tell(*((device + 8) as *const usize), 1, part);
        };
        let draw: unsafe extern "system" fn(u64, usize, u32) = std::mem::transmute(DRAWS.load(Relaxed));
        for part in &list[..n - 1] {
            limit(part);
            draw(this, context + 0x570, 0);
        }
        limit(&list[n - 1]);
        #[cfg(feature = "rig")]
        {
            let area = |r: &Rect| i64::from(r[2] - r[0]) * i64::from(r[3] - r[1]);
            let whole = area(&(*((task + PLACES) as *const [Rect; 4]))[i]).max(1);
            crate::stats::COPIES.add(1);
            crate::stats::COPIED_PERCENT.add((list[..n].iter().map(area).sum::<i64>() * 100 / whole) as u64);
        }
    }
}

pub fn start() {
    let install = || -> Result<(), String> {
        let place = pattern::find("where shadows are copied", DRAW).ok_or("the place isn't found")?;
        let function = module::function_start(place).ok_or("its function isn't found")?;
        let limit = Pattern::new(LIMIT)
            .find_all(module::game())
            .into_iter()
            .find(|at| (function..place).contains(at))
            .ok_or("it isn't limited as expected")?;
        // SAFETY: calls inside of code that was just compared.
        let target = |call: usize| unsafe { (call + 5).wrapping_add_signed(((call + 1) as *const i32).read_unaligned() as isize) };
        DRAWS.store(target(place + CALL), Relaxed);
        LIMITS.store(target(limit + LIMIT_CALL), Relaxed);
        // SAFETY: the instruction is longer than a jump, and the loop begins somewhere else.
        unsafe { hook::place(place + ADD, drawing) }
    };
    match install() {
        Ok(()) => log!("shadow copies: ready"),
        Err(e) => log!("shadow copies stay as they are: {e}"),
    }
}
