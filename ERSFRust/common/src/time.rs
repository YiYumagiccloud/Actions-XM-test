//! The performance counter, which costs nothing to read.
use std::sync::OnceLock;

#[cfg(windows)]
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

#[cfg(windows)]
pub fn ticks() -> i64 {
    let mut now = 0;
    // SAFETY: a valid pointer; the call can't fail since Windows XP.
    let _ = unsafe { QueryPerformanceCounter(&mut now) };
    now
}

#[cfg(windows)]
pub fn frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        // SAFETY: as above.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    })
}

#[cfg(not(windows))]
pub fn ticks() -> i64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64
}

#[cfg(not(windows))]
pub fn frequency() -> i64 {
    1_000_000_000
}

pub fn to_ms(ticks: i64) -> f64 {
    ticks as f64 * 1000.0 / frequency() as f64
}

/// Seconds since the first call.
pub fn since_start() -> f64 {
    static START: OnceLock<i64> = OnceLock::new();
    to_ms(ticks() - *START.get_or_init(ticks)) / 1000.0
}
