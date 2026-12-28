//! The game's library for effects (fire, spells, fog, rain, sparks) was built without optimisation and with the compiler's checks for
//! mistakes. Half of its time goes into filling the stack with a pattern before each of its 8,400 functions. This replaces
//! the fill by a few plain stores that write the same, and leaves out the check at the end.
use crate::{log, settings::EFFECTS};
use elden_common::{hook, module, pattern::{Pattern, find_function}};
use ersf_core::frames::{FILL, Filler, Frame, LENGTH};

/// The check that nobody wrote over the pattern between a function's variables.
const CHECK_CODE: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 48 83 EC 20 33 DB 48 8B F2 48 8B E9 39 1A 7E";
/// Longer functions don't matter, the fill is nothing against the rest of them.
const LONGEST: usize = 0x4000;
const ROOM: usize = 0x8000;

pub fn start() {
    if !EFFECTS.on() {
        return;
    }
    let game = module::game();
    let mut places = Pattern::new(FILL).find_all(&game);
    // All of them get writable together, so they have to be in one section.
    if let Some(first) = places.first()
        && let Some(section) = game.sections.iter().find(|s| (s.start..s.start + s.size).contains(first))
    {
        places.retain(|at| *at < section.start + section.size);
    }
    // A handful could be something else. The library has thousands.
    if places.len() < 1000 {
        return log!("only {} unoptimised functions, they stay as they are", places.len());
    }
    let Some(room) = hook::code_room(places[0], ROOM) else { return log!("no room for the code of the effects") };
    let mut filler = Filler::new(room);
    let mut pieces = Vec::with_capacity(places.len());
    for at in places {
        let left = (game.base + game.size - at).min(LONGEST);
        // SAFETY: within the game's code.
        let code = unsafe { std::slice::from_raw_parts(at as *const u8, left) };
        if let Some(piece) = Frame::read(code).and_then(|f| filler.piece(at, f)) {
            pieces.push((at, piece));
        }
    }
    if filler.code.len() > ROOM {
        return log!("the code for the effects is too long: {}", filler.code.len());
    }
    // SAFETY: our own room, which is large enough. Each piece does what was there before, see `ersf_core::frames`.
    let done = unsafe {
        std::ptr::copy_nonoverlapping(filler.code.as_ptr(), room as *mut u8, filler.code.len());
        hook::replace_all::<LENGTH>(&pieces)
    };
    match done {
        Ok(()) => log!("{} functions of the effects start faster", pieces.len()),
        Err(e) => return log!("the effects stay as they are: {e}"),
    }
    if let Some(check) = find_function("the check of the effects", CHECK_CODE) {
        // SAFETY: a function without a result, which only looks for mistakes. Now it returns at once.
        if let Err(e) = unsafe { hook::replace_all(&[(check, [0xC3])]) } {
            log!("the effects still check their stack: {e}");
        }
    }
}
