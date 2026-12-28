//! Reading and writing the game's memory.
use std::ffi::c_void;

use windows::Win32::System::{
    Diagnostics::Debug::{FlushInstructionCache, ReadProcessMemory},
    Memory::*,
    Threading::GetCurrentProcess,
};

/// Reads memory that may not be there. Slower than a plain read; for looking around, not for every frame.
pub fn read<T: Copy>(address: usize) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    if address < 0x10000 {
        return None;
    }
    // SAFETY: the call checks the source; the target is large enough.
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const c_void,
            value.as_mut_ptr().cast(),
            size_of::<T>(),
            None,
        )
        .ok()?;
        Some(value.assume_init())
    }
}

/// Follows a chain of pointers: reads at `base`, adds the offset, reads there, and so on. The last offset is only
/// added.
pub fn follow(base: usize, offsets: &[usize]) -> Option<usize> {
    let mut at = base;
    for (i, offset) in offsets.iter().enumerate() {
        at = at.checked_add(*offset)?;
        if i + 1 < offsets.len() {
            at = read::<usize>(at)?;
        }
    }
    Some(at)
}

/// Writes over code or constants, whatever their protection is.
///
/// # Safety
/// The bytes must make sense where they go, and no thread may be running through them.
pub unsafe fn patch(address: usize, bytes: &[u8]) -> bool {
    unsafe {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        if VirtualProtect(address as *const c_void, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old).is_err() {
            return false;
        }
        // A single store where possible, so that a thread running there sees all or nothing.
        match bytes.len() {
            8 if address % 8 == 0 => {
                (address as *mut u64).write_volatile(u64::from_le_bytes(bytes.try_into().unwrap_or_default()))
            }
            _ => std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()),
        }
        let _ = VirtualProtect(address as *const c_void, bytes.len(), old, &mut old);
        let _ = FlushInstructionCache(GetCurrentProcess(), Some(address as *const c_void), bytes.len());
    }
    true
}

/// Writes many pieces within `start` to `start + size`, which must be one section of a module.
///
/// # Safety
/// As above.
pub unsafe fn patch_many<const N: usize>(start: usize, size: usize, pieces: &[(usize, [u8; N])]) -> bool {
    unsafe {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        if VirtualProtect(start as *const c_void, size, PAGE_EXECUTE_READWRITE, &mut old).is_err() {
            return false;
        }
        for (at, bytes) in pieces {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), *at as *mut u8, N);
        }
        let _ = VirtualProtect(start as *const c_void, size, old, &mut old);
        let _ = FlushInstructionCache(GetCurrentProcess(), Some(start as *const c_void), size);
    }
    true
}

/// Memory for code within reach of a 32-bit jump from `near`.
pub fn allocate_near(near: usize, size: usize) -> Option<usize> {
    const STEP: usize = 0x10000;
    let near = near & !(STEP - 1);
    let mut info = MEMORY_BASIC_INFORMATION::default();
    for distance in (STEP..0x7000_0000).step_by(STEP) {
        for address in [near.checked_sub(distance), near.checked_add(distance)].into_iter().flatten() {
            // SAFETY: only asks about and reserves free memory.
            unsafe {
                if VirtualQuery(Some(address as *const c_void), &mut info, size_of_val(&info)) == 0 || info.State != MEM_FREE {
                    continue;
                }
                let got = VirtualAlloc(
                    Some(address as *const c_void),
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                );
                if !got.is_null() {
                    return Some(got as usize);
                }
            }
        }
    }
    None
}
