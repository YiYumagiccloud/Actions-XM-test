//! Sleeping until somebody changes a number in memory. The operating system only comes in when a thread really has to
//! wait or to be woken.
use std::{
    sync::atomic::AtomicU32,
    time::{Duration, Instant},
};

/// When to give up.
#[derive(Clone, Copy)]
pub enum Until {
    Never,
    Time(Instant),
}

impl Until {
    /// From the engine's way to say it: millionths of a second, or -1 for as long as it takes. It rounds to milliseconds.
    pub fn from_micros(time: i32) -> Self {
        if time == -1 { Self::Never } else { Self::Time(Instant::now() + Duration::from_millis((time / 1000).max(0) as u64)) }
    }

    pub fn over(self) -> bool {
        matches!(self, Self::Time(at) if Instant::now() >= at)
    }

    fn left(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::Time(at) => Some(at.saturating_duration_since(Instant::now())),
        }
    }
}

/// Sleeps while `word` holds `value`. Can also return for no reason.
#[cfg(windows)]
pub fn while_it_is(word: &AtomicU32, value: u32, until: Until) {
    use windows::Win32::System::Threading::WaitOnAddress;
    // Rounded up, or the last bit of the time would be spent in a loop.
    let ms = until.left().map_or(u32::MAX, |d| d.as_micros().div_ceil(1000).min(0x7FFF_FFFF) as u32);
    // SAFETY: both addresses are valid for four bytes. The result doesn't matter, the caller looks again.
    unsafe {
        let _ = WaitOnAddress(word.as_ptr().cast(), (&raw const value).cast(), 4, Some(ms));
    }
}

/// Only uses the address, so what is there may be gone already.
#[cfg(windows)]
pub fn wake_all(word: *const AtomicU32) {
    // SAFETY: the address is a key, nothing is read from it.
    unsafe { windows::Win32::System::Threading::WakeByAddressAll(word.cast()) }
}

#[cfg(windows)]
pub fn wake_one(word: *const AtomicU32) {
    // SAFETY: as above.
    unsafe { windows::Win32::System::Threading::WakeByAddressSingle(word.cast()) }
}

/// The number of this thread, never 0, a multiple of 4.
#[cfg(windows)]
pub fn thread() -> u32 {
    // SAFETY: a plain call.
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

// Only for the tests, which run on Linux.
#[cfg(not(windows))]
mod linux {
    use super::*;

    fn futex(word: *const AtomicU32, operation: usize, value: u32, time: *const [i64; 2]) {
        // SAFETY: the futex call with valid pointers.
        unsafe {
            std::arch::asm!("syscall", inlateout("rax") 202usize => _, in("rdi") word, in("rsi") operation | 128,
                in("rdx") value as usize, in("r10") time, in("r8") 0, in("r9") 0, out("rcx") _, out("r11") _)
        }
    }

    pub fn while_it_is(word: &AtomicU32, value: u32, until: Until) {
        let time = until.left().map(|d| [d.as_secs() as i64, d.subsec_nanos() as i64]);
        futex(word, 0, value, time.as_ref().map_or(std::ptr::null(), |t| t));
    }

    pub fn wake_all(word: *const AtomicU32) {
        futex(word, 1, i32::MAX as u32, std::ptr::null());
    }

    pub fn wake_one(word: *const AtomicU32) {
        futex(word, 1, 1, std::ptr::null());
    }

    pub fn thread() -> u32 {
        let id: u64;
        // SAFETY: gettid has no arguments.
        unsafe { std::arch::asm!("syscall", inlateout("rax") 186u64 => id, out("rcx") _, out("r11") _) }
        (id as u32) << 2
    }
}
#[cfg(not(windows))]
pub use linux::*;
