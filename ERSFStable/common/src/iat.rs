//! Redirects entries in eldenring.exe's import table. Only calls made by the game's own code go
//! through it, so other mods, the driver and Wine are unaffected.

use std::{ffi::CStr, ffi::c_void, mem};

use windows::Win32::System::{
    LibraryLoader::GetModuleHandleW,
    Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect},
};

/// Replaces a pointer in protected memory and returns the old value.
pub unsafe fn write_pointer(slot: *mut usize, value: usize) -> Option<usize> {
    unsafe {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        VirtualProtect(slot.cast::<c_void>(), mem::size_of::<usize>(), PAGE_READWRITE, &mut old)
            .ok()?;
        let previous = slot.read();
        slot.write(value);
        let mut unused = PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(slot.cast::<c_void>(), mem::size_of::<usize>(), old, &mut unused);
        Some(previous)
    }
}

/// What an import is called: by name, or by ordinal in a named DLL.
#[derive(Clone, Copy)]
pub enum Import<'a> {
    Name(&'a str),
    Ordinal(&'a str, u16),
}

/// Calls `visit` with the DLL, name or ordinal, and table slot of each import of the exe.
fn for_each_import(mut visit: impl FnMut(&str, Result<&str, u16>, *mut usize)) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let base = module.0 as *const u8;
        let read_u32 = |offset: usize| base.add(offset).cast::<u32>().read_unaligned() as usize;

        let nt = read_u32(0x3c);
        // Optional header at +0x18; the import directory is data directory 1 in PE32+.
        let imports = read_u32(nt + 0x18 + 0x70 + 8);
        if imports == 0 {
            return;
        }

        let mut descriptor = imports;
        loop {
            let names = read_u32(descriptor);
            let dll_name = read_u32(descriptor + 12);
            let slots = read_u32(descriptor + 16);
            if names == 0 && slots == 0 {
                break;
            }
            let dll = CStr::from_ptr(base.add(dll_name).cast()).to_str().unwrap_or("");
            if names != 0 {
                let mut index = 0;
                loop {
                    let thunk = base.add(names + index * 8).cast::<u64>().read_unaligned();
                    if thunk == 0 {
                        break;
                    }
                    let slot = base.add(slots + index * 8).cast::<usize>().cast_mut();
                    // The top bit marks an import by ordinal, which has no name.
                    if thunk >> 63 != 0 {
                        visit(dll, Err(thunk as u16), slot);
                    } else if let Ok(name) = CStr::from_ptr(base.add(thunk as usize + 2).cast()).to_str() {
                        visit(dll, Ok(name), slot);
                    }
                    index += 1;
                }
            }
            descriptor += 20;
        }
    }
}

fn matches(import: Import, dll: &str, entry: Result<&str, u16>) -> bool {
    match (import, entry) {
        (Import::Name(wanted), Ok(name)) => wanted == name,
        (Import::Ordinal(wanted_dll, wanted), Err(ordinal)) => {
            wanted == ordinal && wanted_dll.eq_ignore_ascii_case(dll)
        }
        _ => false,
    }
}

/// The function an import currently points at.
pub fn read(import: Import) -> Option<usize> {
    let mut address = None;
    for_each_import(|dll, entry, slot| {
        if matches(import, dll, entry) {
            // SAFETY: slot is an entry of the exe's import table, which is always mapped.
            address.get_or_insert(unsafe { slot.read() });
        }
    });
    address
}

/// Points every matching import at `hook` and returns the original function.
pub fn hook(import: Import, hook: usize) -> Option<usize> {
    let mut original = None;
    for_each_import(|dll, entry, slot| {
        if matches(import, dll, entry) {
            // SAFETY: slot is an entry of the exe's import table, which is always mapped.
            if let Some(previous) = unsafe { write_pointer(slot, hook) } {
                original.get_or_insert(previous);
            }
        }
    });
    original
}
