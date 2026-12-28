//! Dungeons are wrapped in large invisible walls that only throw shadows. Their material may have holes, so the card runs a
//! shader for every pixel of every shadow map, which looks for them in a texture and also keeps the card from skipping what
//! is hidden. But that texture is a placeholder of 4 to 16 pixels without any hole. In the worst places this takes half of
//! the card's time.
//!
//! Here these walls are drawn like everything else without holes: without a shader for the pixels.
use std::{
    collections::HashMap,
    slice,
    sync::{
        RwLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

use elden_common::{hook, log, module, pattern, rtti};
use ersf_core::solid::{is_solid, rows};

use crate::settings::SHADOW_WALLS;

/// Larger textures are no placeholders.
const LARGEST: u32 = 64;
/// The shader that only looks at one texture and one colour.
const SHADER: &str = "m[a]_dpta.ppo";

const MATERIAL: &str = "GXFLV::GXFlverMaterial";
/// Where a material gets ready to be drawn.
const BEGIN: usize = 1;
/// Within that: the reasons why a material is drawn as one with holes.
const REASONS: &str = "8B 97 E0 02 00 00 8B CA C1 E9 16 80 E1 01 74 04 32 DB EB ?? F6 46 28 80 75 ?? C1 EA 14 F6 C2 01 75 ?? 85 C0 75 ?? \
                       0F B6 4E 24 BA 01 00 00 00 D3 E2 84 57 4E 75 ?? 38 87 36 04 00 00 74 04 32 DB EB ?? 41 83 7D 7C 00 77";
/// The function that all flat textures come from.
const TEXTURE: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 48 83 EC 70 F6 42 1E 17 49 8B F1 49 8B F8 48 8B DA 48 8B E9 74 07 \
                       B0 08 E9 ?? ?? ?? ?? 8B 42 24 83 E0 08 84 C0";

static BEGIN_THEIRS: AtomicUsize = AtomicUsize::new(0);
static TEXTURE_THEIRS: AtomicUsize = AtomicUsize::new(0);

/// Small textures without holes: the engine's object, with the card's object and the size, so that a new texture in the
/// same place isn't taken for the old one.
static SOLID: RwLock<Option<HashMap<usize, (usize, u64)>>> = RwLock::new(None);

/// One size of a texture, from the largest to the smallest. A row is one of pixels, or of blocks of 4 x 4 pixels.
#[repr(C)]
struct Level {
    data: *const u8,
    row: u32,
    _size: u32,
}

/// # Safety
/// `texture` is one of the engine's texture objects.
unsafe fn identity(texture: usize) -> (usize, u64) {
    unsafe { (*((texture + 0x20) as *const usize), *((texture + 0x40) as *const u64)) }
}

type Texture = unsafe extern "system" fn(*mut usize, *const [u32; 5], *const Level, usize, usize, usize, usize) -> u8;

/// The description starts with width, height, levels, count and format.
unsafe extern "system" fn texture(out: *mut usize, about: *const [u32; 5], levels: *const Level, a: usize, b: usize, c: usize, d: usize) -> u8 {
    // SAFETY: the game's own function and arguments; it says 0 when the texture was made.
    unsafe {
        let theirs: Texture = std::mem::transmute(TEXTURE_THEIRS.load(Relaxed));
        let result = theirs(out, about, levels, a, b, c, d);
        if result != 0 || out.is_null() || *out == 0 {
            return result;
        }
        let [width, height, n, count, format] = *about;
        let small = width <= LARGEST && height <= LARGEST && count <= 1 && (1..=7).contains(&n) && !levels.is_null();
        let solid = small && slice::from_raw_parts(levels, n as usize).iter().enumerate().all(|(i, level)| {
            let size = level.row as usize * rows(format, (height >> i).max(1)) as usize;
            !level.data.is_null() && size <= (LARGEST * LARGEST * 4) as usize && is_solid(format, slice::from_raw_parts(level.data, size))
        });
        let known = || SOLID.read().is_ok_and(|s| s.as_ref().is_some_and(|s| s.contains_key(&*out)));
        if (solid || known()) && let Ok(mut all) = SOLID.write() {
            let all = all.get_or_insert_default();
            if solid {
                all.insert(*out, identity(*out));
            } else {
                all.remove(&*out);
            }
        }
        result
    }
}

/// Whether the threshold for holes is the only reason for the shader that was just chosen, and it won't find any.
///
/// # Safety
/// A material and what it is drawn with, as the engine passes them to `begin`, after that.
unsafe fn needless(material: usize, context: usize) -> bool {
    unsafe {
        let word = |at: usize| *(at as *const usize);
        let number = |at: usize| *(at as *const u32);
        // Something with holes only has a shader for the pixels of a depth map.
        let state = word(word(context + 8));
        let shader = word(state + 0xC38);
        let threshold = number(word(material + 0xA8) + 0x7C);
        if shader == 0 || !(1..=0xFF).contains(&threshold) {
            return false;
        }
        // The other reasons: fading, and what the engine's own code asks for.
        let fades = number(context + 0x2E0) & (1 << 20 | 1 << 22 | 1 << 27) != 0;
        let kind = 1u32 << (*((material + 0x24) as *const u8) & 31);
        if fades || number(material + 0x28) & 0x80 != 0 || u32::from(*((context + 0x4E) as *const u8)) & kind != 0 {
            return false;
        }
        // One texture, and a colour that doesn't make it weaker.
        let (first, end) = (word(material + 0xC0), word(material + 0xC8));
        let (colours, colours_end) = (word(material + 0x490), word(material + 0x498));
        if end != first + 0x20 || number(first) != 0 || colours_end < colours + 16 || *((colours + 12) as *const f32) < 1.0 {
            return false;
        }
        let view = word(state + 0x870);
        let texture = if view == 0 { 0 } else { word(view + 8) };
        if texture == 0 || !SOLID.read().is_ok_and(|s| s.as_ref().and_then(|s| s.get(&texture)).is_some_and(|i| *i == identity(texture))) {
            return false;
        }
        let (name, length) = (word(shader + 0x30) as *const u16, number(shader + 0x38) as usize);
        length == SHADER.len() && !name.is_null() && slice::from_raw_parts(name, length).iter().copied().eq(SHADER.encode_utf16())
    }
}

unsafe extern "system" fn begin(material: usize, layout: usize, context: usize) -> usize {
    // SAFETY: the game's own function and arguments. The context belongs to this thread.
    unsafe {
        let theirs: unsafe extern "system" fn(usize, usize, usize) -> usize = std::mem::transmute(BEGIN_THEIRS.load(Relaxed));
        let result = theirs(material, layout, context);
        // 2: a depth map.
        if result as u8 == 0 || *((context + 0x20) as *const u32) != 2 || !SHADOW_WALLS.on() || !needless(material, context) {
            return result;
        }
        // Once more, with the engine's own switch against holes.
        let flags = (context + 0x2E0) as *mut u32;
        *flags |= 1 << 22;
        let result = theirs(material, layout, context);
        *flags &= !(1 << 22);
        #[cfg(feature = "rig")]
        crate::stats::WALLS.add(1);
        result
    }
}

pub fn start() {
    let install = || -> Result<(), String> {
        let table = rtti::vtable(MATERIAL).ok_or("the class of materials isn't there")?;
        // SAFETY: the table of a class with more functions than that.
        let theirs = unsafe { *((table + BEGIN * 8) as *const usize) };
        let reasons = pattern::find("how materials are drawn", REASONS).ok_or("its code looks different")?;
        if module::function_start(reasons) != Some(theirs) {
            return Err("its code is somewhere else".into());
        }
        let texture_theirs = pattern::find_function("where textures are made", TEXTURE).ok_or("where textures are made isn't found")?;
        // SAFETY: both functions have these arguments, as the code that was compared says.
        unsafe {
            hook::function_into(texture_theirs, texture as *const () as usize, &TEXTURE_THEIRS)?;
            BEGIN_THEIRS.store(theirs, Relaxed);
            hook::table_entry(table, BEGIN, begin as *const () as usize).ok_or("its table can't be changed")?;
        }
        Ok(())
    };
    match install() {
        Ok(()) => log!("shadow walls: ready"),
        Err(e) => log!("shadow walls stay as they are: {e}"),
    }
}
